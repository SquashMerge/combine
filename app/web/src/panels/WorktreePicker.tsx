import { type KeyboardEvent, useEffect, useId, useLayoutEffect, useMemo, useRef, useState } from 'react';
import type { HostId } from '../model/ids';
import { type Worktree, type WorktreeCount, type WorktreeList } from '../model/panels';
import { agoText, displayCell } from '../model/records';
import { folderName } from '../model/space';
import { shownError } from './dataPanelView';
import './worktreePicker.css';

/** A terminal of the host and the folder it runs in. */
export interface Resident {
  name: string;
  cwd: string;
}

/** The worktrees a Local changes panel can show. */
export interface WorktreesOffer {
  /** The one the panel was made to show; null for the space's folder. */
  shown: string | null;
  /** What the panel's title calls it; null for the space's folder. */
  name: string | null;
  residents: readonly Resident[];
  list: () => Promise<WorktreeList>;
  /** Null stops the one under way. Without `files` only the time is looked up. */
  count: (path: string | null, files: boolean) => Promise<WorktreeCount>;
  choose: (path: string | null) => Promise<void>;
  now: () => number;
}

export interface WorktreePickerProps extends WorktreesOffer {
  hostId: HostId;
  space: string;
  panelId: string;
  connected: boolean;
  /** The menu opens: the bar's other ones close. */
  onOpen: () => void;
}

/** How often an open menu asks again, for a worktree made, removed or switched to another branch. */
export const LIST_AGAIN_MS = 5_000;
/** Rows scrolled past in less than this aren't counted. */
export const IN_SIGHT_MS = 150;
/** What a row in sight says is this old at most, and the time one look takes. */
export const LOOK_AGAIN_MS = 10_000;
/** After this many looks of the kind that goes first, one of the other kind has its turn. */
const LOOKS_FIRST = 3;
/** The most rows kept of worktrees the newest list hasn't: the first ones. */
export const MISSING_MAX = 50;
/** A list of more says how far the looks for its order are. */
const SAY_PROGRESS = 8;
const SHORT_FOLDER = 44;

const OWN_NAME = "Space's folder";

/** `/tmp` and `/var` are links into `/private`: a program may name its folder either way. */
const settled = (path: string): string => path.replace(/^\/private(?=\/(?:tmp|var)(?:\/|$))/, '').replace(/(?<=.)\/+$/, '');

/** A folder without what every one has in common with its neighbours: its end says which it is. */
export function shortFolder(path: string): string {
  const whole = displayCell(settled(path));
  if (whole.length <= SHORT_FOLDER) return whole;
  const parts = whole.split('/');
  const two = `…/${parts.slice(-2).join('/')}`;
  return two.length <= SHORT_FOLDER ? two : `…${whole.slice(1 - SHORT_FOLDER)}`;
}

export function branchName({ branch, commit }: Worktree): string {
  if (branch !== null) return displayCell(branch);
  return commit === null ? 'no commit yet' : `${displayCell(commit).slice(0, 7)} (no branch)`;
}

/** Who is in each worktree: a terminal belongs to the innermost one its folder is in. */
export function residentsOf(worktrees: readonly Worktree[], residents: readonly Resident[]): Map<string, string[]> {
  const roots = worktrees.map(({ path }) => ({ path, root: settled(path) }))
    .sort((a, b) => b.root.length - a.root.length);
  const found = new Map<string, string[]>();
  for (const { name, cwd } of residents) {
    const folder = settled(cwd);
    const home = roots.find(({ root }) => folder === root || folder.startsWith(`${root}/`));
    if (home !== undefined) found.set(home.path, [...(found.get(home.path) ?? []), displayCell(name)]);
  }
  return found;
}

/** Every word is somewhere in the name, the folder, the commit or the terminals' names. */
export function matching(worktrees: readonly Worktree[], people: ReadonlyMap<string, string[]>, typed: string): Worktree[] {
  const words = typed.toLowerCase().split(/\s+/).filter(Boolean);
  return worktrees.filter((each) => {
    const text = [each.branch, each.commit, each.path, settled(each.path), ...(people.get(each.path) ?? [])].join('\n').toLowerCase();
    return words.every((word) => text.includes(word));
  });
}

const reasonOf = (cause: unknown): string =>
  shownError(cause instanceof Error ? cause.message : String(cause)) || 'The host did not provide a reason.';

/** One the newest listing hasn't is gone, or, when that one left some out, maybe only not listed. */
type Row = Worktree & { gone?: true; unlisted?: true };

/** The rows keep their places: a later listing changes only what they say. */
export function kept(rows: readonly Row[], next: readonly Worktree[], leftOut: number): { rows: Row[]; fresh: Worktree[] } {
  const now = new Map(next.map((each) => [each.path, each]));
  const had = new Set(rows.map(({ path }) => path));
  let missing = 0;
  return {
    rows: rows.flatMap(({ gone: _gone, unlisted: _unlisted, ...row }) => {
      const listed = now.get(row.path);
      if (listed !== undefined) return [listed];
      missing += 1;
      return missing > MISSING_MAX ? [] : [{ ...row, ...(leftOut > 0 ? { unlisted: true } : { gone: true }) }];
    }),
    fresh: next.filter(({ path }) => !had.has(path)),
  };
}

/** What the looks at a worktree found while the menu is open. */
export interface Look {
  /** Null until they were counted. */
  files: number | null;
  /** Why they couldn't be. */
  problem: string | null;
  changedMs: number | null;
  /** Whether the files were asked for, whatever came of it. */
  asked: boolean;
  /** When the look ended. */
  at: number;
}

/** When a worktree last changed, by a look or by the list, whichever knows of a later change. */
export const changedAt = (row: Worktree, look: Look | undefined): number | null =>
  (look?.changedMs == null ? row.changedMs : Math.max(look.changedMs, row.changedMs ?? 0));

/** The space's own first, then the newest first. */
export function newestFirst<R extends Worktree>(rows: readonly R[], looks: ReadonlyMap<string, Look>): R[] {
  const time = (row: R) => changedAt(row, looks.get(row.path)) ?? -1;
  return [...rows].sort((a, b) => Number(b.own) - Number(a.own) || time(b) - time(a) || (a.path < b.path ? -1 : 1));
}

export interface LookFor {
  rows: readonly Row[];
  looks: ReadonlyMap<string, Look>;
  inSight: ReadonlySet<string>;
  people: ReadonlyMap<string, string[]>;
  /** The rows keep their places, so the ones in sight go first. */
  still: boolean;
  /** The rows are those that match what was typed: only the ones in sight are looked at. */
  filtered: boolean;
  /** How many looks were made since one of the other kind had its turn. */
  passed: number;
  now: number;
}

/**
 * The next worktree to look at. While the rows still move: the ones not looked at yet, those with an
 * agent first and then the newest known, and now and then one in sight that has no number or an old
 * one. Once they stay it is the other way round. Either way both get on.
 */
export function nextLook({ rows, looks, inSight, people, still, filtered, passed, now }: LookFor): { path: string; files: boolean } | null {
  const there = rows.filter((row) => row.gone !== true);
  const waiting = there.filter(({ path }) => {
    const look = looks.get(path);
    return inSight.has(path) && (look === undefined || !look.asked || now - look.at >= LOOK_AGAIN_MS);
  }).sort((a, b) => (looks.get(a.path)?.at ?? 0) - (looks.get(b.path)?.at ?? 0))[0];
  const seen = waiting === undefined ? null : { path: waiting.path, files: true };
  if (filtered) return seen;
  // The space's own is on top whatever its time.
  const agents = (row: Row) => (row.own ? -1 : Number(people.has(row.path)));
  const unknown = newestFirst(there.filter(({ path }) => !looks.has(path)), looks).sort((a, b) => agents(b) - agents(a))[0];
  const order = unknown === undefined ? null : { path: unknown.path, files: inSight.has(unknown.path) };
  return still === passed < LOOKS_FIRST ? seen ?? order : order ?? seen;
}

const countLabel = (look: Look | undefined): string => {
  if (look === undefined) return '';
  if (look.problem !== null) return '—';
  if (look.files === null) return '';
  return look.files === 0 ? 'no changes' : `${look.files.toLocaleString('en-US')} ${look.files === 1 ? 'file' : 'files'}`;
};

type Looking = Omit<LookFor, 'inSight' | 'passed' | 'now'> & { inSight: ReadonlySet<string> | null };

/** Looks at one worktree after another while the menu is open. The host does everything else first. */
function useLooks(looking: Looking, count: WorktreesOffer['count'], found: (path: string, look: Partial<Look> & { asked: boolean }) => void) {
  const { rows, looks, inSight, people, still, filtered } = looking;
  /** The look under way: only the answer to this very one counts. */
  const running = useRef<{ path: string; files: boolean } | null>(null);
  const passed = useRef(0);
  const [, setWoken] = useState(0);
  const latest = useRef({ count, found });
  latest.current = { count, found };
  const open = useRef(true);
  const stop = useRef(() => {
    // Nobody waits for it: the host's git is free for others.
    if (running.current !== null) void latest.current.count(null, false).catch(() => undefined);
    running.current = null;
  }).current;
  useEffect(() => {
    open.current = true;
    return () => {
      open.current = false;
      stop();
    };
  }, [stop]);
  useEffect(() => {
    if (inSight === null) return;
    const now = Date.now();
    const under = running.current;
    if (under !== null && rows.some(({ path, gone }) => path === under.path && gone !== true)
      && (inSight.has(under.path) || (!under.files && !filtered))) return;
    const next = nextLook({ rows, looks, inSight, people, still, filtered, passed: passed.current, now });
    if (next === null) {
      stop();
      const times = rows.filter(({ path, gone }) => gone !== true && inSight.has(path)).map(({ path }) => looks.get(path)?.at ?? now);
      if (times.length === 0) return;
      const timer = setTimeout(() => setWoken((last) => last + 1), Math.max(0, Math.min(...times) + LOOK_AGAIN_MS - now));
      return () => clearTimeout(timer);
    }
    passed.current = passed.current >= LOOKS_FIRST ? 0 : passed.current + 1;
    running.current = next;
    const done = (result: WorktreeCount) => {
      if (!open.current || running.current !== next) return;
      running.current = null;
      latest.current.found(next.path, {
        asked: next.files,
        ...(result.type === 'count' ? { files: result.files, problem: null, changedMs: result.changedMs }
          : result.type === 'problem' ? { files: null, problem: result.message } : {}),
      });
    };
    latest.current.count(next.path, next.files)
      .then(done, (cause: unknown) => done({ type: 'problem', code: '', message: reasonOf(cause) }));
  });
}

/** The button that names the worktree a Local changes panel shows, and its menu of the others. */
export function WorktreePicker({ connected, onOpen, ...offer }: WorktreePickerProps) {
  const [open, setOpen] = useState(false);
  const button = useRef<HTMLButtonElement>(null);
  const root = useRef<HTMLSpanElement>(null);
  const { name, shown } = offer;

  /** The focus goes back to the button only if it was in the menu. */
  function close() {
    const inside = root.current?.querySelector('.worktree-menu')?.contains(document.activeElement) === true;
    setOpen(false);
    if (inside) button.current?.focus();
  }
  useLayoutEffect(() => {
    if (open && !connected) close();
  }, [open, connected]);
  useEffect(() => {
    if (!open) return;
    const onPointerDown = (event: PointerEvent) => {
      if (!(event.target instanceof Node && root.current?.contains(event.target) === true)) setOpen(false);
    };
    document.addEventListener('pointerdown', onPointerDown, true);
    return () => document.removeEventListener('pointerdown', onPointerDown, true);
  }, [open]);

  return (
    <span className="worktree-picker" ref={root}
      onKeyDown={(event) => {
        if (event.key !== 'Escape' || !open) return;
        event.preventDefault();
        event.stopPropagation();
        close();
      }}>
      <button ref={button} type="button" className="changes-worktree" aria-haspopup="dialog" aria-expanded={open}
        aria-disabled={connected ? undefined : 'true'}
        aria-label={name === null ? "Worktree: the space's folder" : `Worktree: ${name}`}
        title={!connected ? "This host isn't connected" : shown === null ? "The space's folder. Choose another worktree" : displayCell(shown)}
        onClick={() => {
          if (!connected) return;
          if (!open) onOpen();
          setOpen(!open);
        }}>
        <span className="changes-base-name">{name ?? OWN_NAME}</span>
        <svg aria-hidden="true" width="8" height="8" viewBox="0 0 8 8">
          <path d="M1 2.5l3 3 3-3" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" />
        </svg>
      </button>
      {open && <Menu {...offer} onClose={close} />}
    </span>
  );
}

function Menu({
  shown, name, residents, list, count, choose, now, onClose,
}: Omit<WorktreePickerProps, 'connected' | 'onOpen'> & { onClose: () => void }) {
  const id = useId();
  const menu = useRef<HTMLDivElement>(null);
  const field = useRef<HTMLInputElement>(null);
  const scroller = useRef<HTMLDivElement>(null);
  const [held, setHeld] = useState<{ rows: Row[]; fresh: Worktree[]; leftOut: number } | null>(null);
  const [problem, setProblem] = useState<string | null>(null);
  const [refused, setRefused] = useState<string | null>(null);
  const [typed, setTyped] = useState('');
  const [active, setActive] = useState<string | null>(null);
  const [choosing, setChoosing] = useState<string | null>(null);
  const [attempt, setAttempt] = useState(0);
  const mounted = useRef(true);
  const [looks, setLooks] = useState<ReadonlyMap<string, Look>>(new Map());
  const [inSight, setInSight] = useState<ReadonlySet<string> | null>(null);
  // The rows go where their times put them until the user turns to them.
  const [still, setStill] = useState(false);
  const rows = useMemo(() => (held === null ? [] : still ? held.rows : newestFirst(held.rows, looks)), [held, still, looks]);
  const pointer = useRef<{ x: number; y: number } | null>(null);
  const latest = useRef({ list, held, still });
  latest.current = { list, held, still };

  function hold() {
    if (still) return;
    if (held !== null) setHeld({ ...held, rows });
    setStill(true);
  }

  useEffect(() => {
    mounted.current = true;
    field.current?.focus();
    return () => {
      mounted.current = false;
    };
  }, []);

  // Listed at once, and again a while after each answer.
  useEffect(() => {
    let wanted = true;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const ask = () => {
      latest.current.list().then(({ worktrees, leftOut }) => {
        if (!wanted) return;
        const before = latest.current.held;
        const next = kept(before?.rows ?? [], worktrees, leftOut);
        const there = new Set([...next.rows, ...next.fresh].map(({ path }) => path));
        setLooks((now) => new Map([...now].filter(([path]) => there.has(path))));
        setHeld(before !== null && latest.current.still ? { ...next, leftOut }
          : { rows: [...next.rows, ...next.fresh], fresh: [], leftOut });
        setProblem(null);
      }, (cause: unknown) => {
        if (wanted) setProblem(reasonOf(cause));
      }).finally(() => {
        if (wanted) timer = setTimeout(ask, LIST_AGAIN_MS);
      });
    };
    ask();
    return () => {
      wanted = false;
      clearTimeout(timer);
    };
  }, [attempt]);

  const people = useMemo(() => residentsOf(held?.rows ?? [], residents), [held, residents]);
  const matches = useMemo(() => matching(rows, people, typed) as Row[], [rows, people, typed]);
  // One past the list's limit can still be shown by its whole path.
  const wholePath = typed.trim();
  const byPath = held !== null && matches.length === 0 && /^\/./.test(wholePath) ? wholePath : null;
  // The very path when it is listed: on Linux `/tmp/x` and `/private/tmp/x` can be two worktrees.
  const exact = shown !== null && [...rows, ...held?.fresh ?? []].some(({ path }) => path === shown);
  const isShown = (row: { path: string; own: boolean }) =>
    (shown === null ? row.own : exact ? row.path === shown : settled(row.path) === settled(shown));
  const current = matches.find(({ path }) => path === active)
    ?? (typed === '' ? matches.find(isShown) : undefined) ?? matches.find((row) => row.gone !== true);

  // As tall as the panel has room for under the bar.
  useLayoutEffect(() => {
    const element = menu.current;
    const panel = element?.closest('.data-panel');
    if (element == null || panel == null) return;
    const fit = () => {
      const room = panel.getBoundingClientRect().bottom - element.getBoundingClientRect().top - 8;
      element.style.maxHeight = `${Math.max(160, Math.min(440, room))}px`;
    };
    fit();
    const observer = typeof ResizeObserver === 'undefined' ? null : new ResizeObserver(fit);
    observer?.observe(panel);
    return () => observer?.disconnect();
  }, []);

  // A row that only moves is told of by the observer itself.
  const drawnRows = matches.map(({ path }) => path).sort().join('\0');
  const listed = held !== null;
  useEffect(() => {
    const root = scroller.current;
    if (root === null || !listed) return;
    const options = [...root.querySelectorAll<HTMLElement>('[data-worktree]')];
    if (typeof IntersectionObserver === 'undefined') {
      setInSight(new Set(options.map((option) => option.dataset.worktree!)));
      return;
    }
    const visible = new Set<string>();
    let timer: ReturnType<typeof setTimeout> | undefined;
    let first = true;
    const observer = new IntersectionObserver((entries) => {
      for (const { target, isIntersecting } of entries) {
        const path = (target as HTMLElement).dataset.worktree!;
        if (isIntersecting) visible.add(path);
        else visible.delete(path);
      }
      clearTimeout(timer);
      timer = setTimeout(() => setInSight(new Set(visible)), first ? 0 : IN_SIGHT_MS);
      first = false;
    }, { root });
    for (const option of options) observer.observe(option);
    return () => {
      clearTimeout(timer);
      observer.disconnect();
    };
  }, [drawnRows, listed]);

  const filtered = typed.trim() !== '';
  useLooks({ rows: matches, looks, inSight, people, still, filtered }, count, (path, found) => {
    setLooks((now) => new Map(now).set(path, { files: null, problem: null, changedMs: null, ...now.get(path), ...found, at: Date.now() }));
  });

  async function pick(path: string, own: boolean) {
    if (choosing !== null) return;
    if (own ? shown === null : shown !== null && isShown({ path, own })) return onClose();
    setChoosing(path);
    setRefused(null);
    try {
      await choose(own ? null : path);
      if (mounted.current) onClose();
    } catch (cause) {
      if (!mounted.current) return;
      setChoosing(null);
      setRefused(reasonOf(cause));
      // The list may be what is out of date.
      setAttempt((last) => last + 1);
    }
  }

  function onKey(event: KeyboardEvent<HTMLInputElement>) {
    if (event.nativeEvent.isComposing) return;
    if (event.key === 'Enter') {
      event.preventDefault();
      if (byPath !== null) void pick(byPath, false);
      else if (current !== undefined && current.gone !== true) void pick(current.path, current.own);
      return;
    }
    const there = matches.filter((row) => row.gone !== true);
    const at = current === undefined ? -1 : there.indexOf(current);
    const next = event.key === 'ArrowDown' ? Math.min(at + 1, there.length - 1)
      : event.key === 'ArrowUp' ? Math.max(at - 1, 0)
        : event.key === 'PageDown' ? Math.min(at + 8, there.length - 1)
          : event.key === 'PageUp' ? Math.max(at - 8, 0) : null;
    if (next === null) return;
    event.preventDefault();
    hold();
    const row = there[next];
    if (row === undefined) return;
    setActive(row.path);
    [...scroller.current?.querySelectorAll<HTMLElement>('[data-worktree]') ?? []]
      .find(({ dataset }) => dataset.worktree === row.path)?.scrollIntoView?.({ block: 'nearest' });
  }

  // Of the worktree, not its place: a row that moves is still the same one to a screen reader.
  const optionId = (path: string) => `${id}-${encodeURIComponent(path)}`;
  const lost = held !== null && shown !== null && !held.fresh.some(isShown) && !rows.some((row) => isShown(row) && row.gone !== true);
  const nowMs = now();
  // Some that the list left out are still here, tagged.
  const leftOut = held === null ? 0 : held.leftOut - rows.filter((row) => row.unlisted === true).length;
  const present = rows.filter((row) => row.gone !== true);
  const known = present.filter(({ path }) => looks.has(path)).length;
  return (
    <div ref={menu} className="changes-popover worktree-menu" role="dialog" aria-label="Show the changes in">
      <input ref={field} type="text" className="worktree-filter" role="combobox" aria-expanded="true" aria-autocomplete="list"
        aria-controls={`${id}-list`} aria-label="Find a worktree" placeholder="Find a worktree by branch, folder or agent"
        aria-activedescendant={current === undefined ? undefined : optionId(current.path)}
        value={typed} readOnly={choosing !== null} spellCheck={false} autoCapitalize="off" autoCorrect="off" autoComplete="off"
        onChange={(event) => {
          hold();
          setTyped(event.target.value);
          setActive(null);
          setRefused(null);
        }}
        onKeyDown={onKey} />
      {refused !== null && <p className="data-panel-error" role="alert">{refused}</p>}
      {lost && (
        <p className="data-panel-status" role="status">
          {held.leftOut > 0 ? `${name ?? folderName(shown)}, shown now, isn't among those listed.`
            : `${name ?? folderName(shown)}, shown now, is gone. Choose another one.`}
        </p>
      )}
      {problem !== null && (
        <p className={held === null ? 'data-panel-error' : 'data-panel-status'} role={held === null ? 'alert' : 'status'}>
          {held === null ? problem : `This list may be out of date: ${problem}`}
        </p>
      )}
      {held === null && problem === null && <p className="data-panel-status" role="status">Reading the worktrees…</p>}
      {held === null && problem !== null && (
        <div className="worktree-actions">
          <button type="button" onClick={() => {
            setProblem(null);
            setAttempt((last) => last + 1);
            field.current?.focus();
          }}>Try again</button>
          {shown !== null && <button type="button" onClick={() => void pick('', true)}>Show the space's folder</button>}
        </div>
      )}
      {held !== null && held.fresh.length > 0 && (
        <button type="button" className="worktree-fresh" onClick={() => {
          setHeld({ ...held, rows: [...rows.filter(({ own }) => own), ...held.fresh, ...rows.filter(({ own }) => !own)], fresh: [] });
          scroller.current?.scrollTo?.({ top: 0 });
          field.current?.focus();
        }}>
          {held.fresh.length === 1 ? 'Show 1 new worktree' : `Show ${held.fresh.length} new worktrees`}
        </button>
      )}
      <div ref={scroller} id={`${id}-list`} className="worktree-list" role="listbox" aria-label="Worktrees" aria-busy={held === null}
        onPointerDown={hold}
        onScroll={(event) => {
          if (event.currentTarget.scrollTop > 0) hold();
        }}
        onPointerMove={({ clientX: x, clientY: y }) => {
          // A browser also tells of rows that move under a pointer at rest.
          const at = pointer.current;
          pointer.current = { x, y };
          if (at !== null && (at.x !== x || at.y !== y)) hold();
        }}>
        {matches.map((row) => {
          const look = looks.get(row.path);
          const clean = look?.files === 0;
          const who = people.get(row.path) ?? [];
          const changedMs = changedAt(row, look);
          return (
            <div key={row.path} id={optionId(row.path)} role="option" className="worktree-row" data-worktree={row.path}
              aria-selected={isShown(row)} aria-disabled={row.gone === true || choosing !== null ? 'true' : undefined}
              data-active={row === current ? 'true' : undefined} data-clean={clean || row.gone === true ? 'true' : undefined}
              title={`${displayCell(row.path)}${who.length === 0 ? '' : `\n${who.join(', ')}`}`}
              onPointerDown={(event) => event.preventDefault()}
              onClick={() => {
                if (row.gone !== true) void pick(row.path, row.own);
              }}>
              <span className="worktree-line">
                <span className="worktree-name">{branchName(row)}</span>
                {row.own && <span className="worktree-tag">space's folder</span>}
                {row.locked && <span className="worktree-tag">locked</span>}
                {row.unlisted === true && <span className="worktree-tag">not listed</span>}
                <span className="worktree-count" title={look?.problem ?? undefined}>
                  {row.gone === true ? 'gone' : choosing === row.path ? 'opening…' : countLabel(look)}
                </span>
              </span>
              <span className="worktree-line worktree-where">
                <span className="worktree-folder">{shortFolder(row.path)}</span>
                {who.length > 0 && (
                  <span className="worktree-who">{who.slice(0, 2).join(', ')}{who.length > 2 ? ` +${who.length - 2}` : ''}</span>
                )}
                {changedMs !== null && <span className="worktree-age">{agoText(changedMs, nowMs)}</span>}
              </span>
            </div>
          );
        })}
        {byPath !== null && (
          <div role="option" className="worktree-row" aria-selected={false} data-active="true"
            onPointerDown={(event) => event.preventDefault()} onClick={() => void pick(byPath, false)}>
            <span className="worktree-line"><span className="worktree-name">Show {displayCell(byPath)}</span></span>
          </div>
        )}
      </div>
      {held !== null && matches.length === 0 && byPath === null && <p className="data-panel-status" role="status">No worktree matches.</p>}
      {held !== null && typed === '' && rows.length === 1 && (
        <p className="data-panel-status">This repository has no other worktrees.</p>
      )}
      {!filtered && known < present.length && present.length > SAY_PROGRESS && (
        <p className="data-panel-status worktree-progress">Looking for the newest changes: {known} of {present.length}</p>
      )}
      {leftOut > 0 && (
        <p className="data-panel-status">
          {leftOut.toLocaleString('en-US')} older {leftOut === 1 ? "worktree isn't" : "worktrees aren't"} listed. Type a whole path to show one.
        </p>
      )}
    </div>
  );
}
