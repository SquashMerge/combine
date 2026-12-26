/**
 * The Tracker's items in their groups (#381), for the rail and a tile. An item that arrives, changes or goes
 * takes no focus, opens nothing and leaves what the user points at or reads where it is; only the
 * user's own press moves anything. Titles are plain text; no ID is ever shown.
 */
import { type FocusEvent, type KeyboardEvent, type MouseEvent, type ReactNode, type RefObject, useCallback, useEffect, useId, useLayoutEffect, useMemo, useRef, useState } from 'react';
import type { OpenUrlPort, TerminalActionPort } from '../ipc/port';
import type { TermId } from '../model/ids';
import type { SpaceKey } from '../model/space';
import { POSTPONE_CHOICES, fieldRange, isPostponed, typedUntil } from '../model/postpone';
import type { ItemAction } from '../model/terminalActions';
import { type GroupKey, type ItemLinkView, type PlaceInSpace, type QuestionRow, type TrackerRow, type TrackerView, isQuestion, itemRows } from '../model/tracker';
import { TrackerDetail } from '../panels/TrackerDetail';
import { BeforeUpdate } from '../panels/BeforeUpdate';
import { type Places, type SectionBefore, hold, placeIn, placesOf, release, reveal, rowRead } from './trackerHold';

/** The groups the rail shows open until the user folds them. */
const OPEN_IN_RAIL: ReadonlySet<GroupKey> = new Set<GroupKey>(['waiting_on_operator', 'todo']);

type ActionName = ItemAction['type'];

/** A press on a row and what came of it. It counts for the status the item had then only. */
interface Press {
  statusMs: number;
  out: boolean;
  error: string | null;
  /** How the item's Start or its postponement stood when it was pressed: once that changes, the error is old. */
  stood?: string;
}

export interface TrackerListProps {
  view: TrackerView;
  /** Every item there is, when `view` shows only some: what is open in the others stays so. */
  all?: TrackerView;
  port: Pick<TerminalActionPort, 'actOnItem'>;
  openUrlPort: OpenUrlPort;
  onShowTerminal: (space: SpaceKey, terminal: TermId) => void;
  onShowSpace: (space: SpaceKey) => void;
  onShowQuestion: (row: QuestionRow) => void;
  /** The key of a question pressed whose panel turned out to be gone. */
  goneQuestion?: string | null | undefined;
  /** Shows a panel or a file of a space. Resolves to why it couldn't, for the row, or `null`. */
  onShowLink: (to: PlaceInSpace) => Promise<string | null>;
  /** The groups shown open until the user folds them; the rail's without it. */
  openAtFirst?: ReadonlySet<GroupKey>;
  /** The groups the user has opened or closed. */
  folds: ReadonlyMap<GroupKey, boolean>;
  onFold: (status: GroupKey, open: boolean) => void;
  now?: (() => number) | undefined;
  /** What scrolls the list. */
  scroller: RefObject<HTMLElement | null>;
  /** What holds the list, when it takes its height from it. */
  section?: ListSection;
  /** Where the focus goes when the row it was in has gone and no other is next. */
  header: RefObject<HTMLElement | null>;
}

/** The section around the list: its height is kept too when the list alone changes. */
export interface ListSection {
  before: () => SectionBefore | null;
  keep: (before: SectionBefore | null) => void;
  /** The user's own press made the list taller. */
  grow: () => void;
  /** Where the pointer is, also after the list was away. */
  pointer: () => { x: number; y: number } | null;
  /** Whether the pointer and the focus are in the rail, the list included. */
  within: () => { pointer: boolean; focus: boolean };
}

/** How long a press by pointer does nothing after an agent took away the row that was there: a hand that was on its way. */
const TAKEN_MS = 400;
/** And how near that place the press must be, in px: one on another row or a group's name counts. */
const TAKEN_NEAR = 12;

/** What the page was like before an update. */
interface Before {
  section: SectionBefore | null;
  /** The control that had the focus, by its row and what it does, and its group's rows then. */
  focus: { element: Element; row: string | null; act: string | null; group: string | null; rows: string[] } | null;
  places: Places | null;
  /** The part the pointer was on. */
  under: string | null;
  growing: number | undefined;
}

const rowsOf = (group: Element | null): HTMLElement[] => [...(group?.querySelectorAll<HTMLElement>('li[data-place]') ?? [])];
const groupOf = (list: HTMLElement, status: string | null): Element | null =>
  [...list.children].find((group) => status !== null && (group as HTMLElement).dataset['place'] === status) ?? null;
const placeAt = (target: EventTarget | null): string | null =>
  (target instanceof Element ? target.closest<HTMLElement>('[data-place]')?.dataset['place'] : null) ?? null;

const heightOf = (list: HTMLElement, place: string | null): number | undefined =>
  place === null ? undefined : [...list.querySelectorAll<HTMLElement>('[data-place]')].find((part) => part.dataset['place'] === place)?.offsetHeight;

/** The newest presses of a row by their number: an answer to an older one says nothing any more. */
interface Newest {
  act: number;
  /** Whether that Start, Done or Reopen has no answer yet. */
  out: boolean;
  page: number;
}

const canPostpone = ({ actionsOff, item, until }: TrackerRow): boolean =>
  actionsOff === null && item.status !== 'done' && until === null;

const stoodOf = ({ item }: TrackerRow): string => JSON.stringify([item.start, item.postponedUntilMs]);

/** Whether the item is where the press that takes its row to another group sends it. */
const arrived = (item: TrackerRow['item'], action: ItemAction, nowMs: number): boolean => {
  if (action.type === 'done') return item.status === 'done';
  if (action.type === 'reopen') return item.status !== 'done';
  // By the time itself: one only seconds ahead may be due again before the list comes.
  if (action.type === 'postpone') return item.postponedUntilMs === action.until_ms;
  return !isPostponed(item, nowMs);
};

/** The same set or map if it holds nothing but `keys`. */
const onlySet = (all: ReadonlySet<string>, keys: ReadonlySet<string>): ReadonlySet<string> =>
  [...all].every((key) => keys.has(key)) ? all : new Set([...all].filter((key) => keys.has(key)));
const onlyMap = <T,>(all: ReadonlyMap<string, T>, keys: ReadonlySet<string>): ReadonlyMap<string, T> =>
  [...all.keys()].every((key) => keys.has(key)) ? all : new Map([...all].filter(([key]) => keys.has(key)));

export function TrackerList({ view, all = view, port, openUrlPort, onShowTerminal, onShowSpace, onShowQuestion, goneQuestion, onShowLink, openAtFirst = OPEN_IN_RAIL, now: clock = Date.now, folds, onFold, scroller, section, header }: TrackerListProps) {
  const [open, setOpen] = useState<ReadonlySet<string>>(new Set());
  const [presses, setPresses] = useState<ReadonlyMap<string, Press>>(new Map());
  // The row whose times to postpone to are shown, and what is typed for one of its own.
  const [choosing, setChoosing] = useState<{ key: string; typed: string; refused: string | null } | null>(null);
  const list = useRef<HTMLDivElement>(null);
  const calls = useRef(0);
  const newestOf = useRef<ReadonlyMap<string, Newest>>(new Map());
  // What the user opened or pressed goes with its item: an ID may come again for another one.
  const rowsByKey = useMemo(() => new Map(all.groups.flatMap(({ rows }) => itemRows(rows).map((row) => [row.key, row] as const))), [all]);
  const items = useMemo(() => new Map([...rowsByKey].map(([key, row]) => [key, row.item] as const)), [rowsByKey]);
  const keys = useMemo(() => new Set(items.keys()), [items]);
  const [known, setKnown] = useState(keys);
  if (known !== keys) {
    setKnown(keys);
    setOpen(onlySet(open, keys));
    setPresses(onlyMap(presses, keys));
  }
  // Choices that no longer apply go for good: they mustn't come back with the host or the item's time.
  const chosen = choosing === null ? undefined : rowsByKey.get(choosing.key);
  if (choosing !== null && (chosen === undefined || !canPostpone(chosen))) setChoosing(null);
  const now = useRef({ items, presses });
  useLayoutEffect(() => {
    now.current = { items, presses };
    newestOf.current = onlyMap(newestOf.current, keys);
  });
  // The part the pointer is on, and whether the pointer is in the list at all, with its empty room.
  const pointed = useRef<string | null>(null);
  const pointing = useRef(false);
  const position = useRef({ x: 0, y: 0 });
  // When and where an agent last took away the row the pointer was on.
  const taken = useRef({ at: -Infinity, x: 0, y: 0 });
  // Where the user's own press may change a height with the next update: the section grows with it and shows it.
  const growing = useRef<string | null>(null);
  // Set for a late answer while the user is elsewhere in the rail: its row is shown, and the section stays as it is.
  const staying = useRef(false);
  // The item whose detail the user opened, until it is on the page.
  const opening = useRef<string | null>(null);
  /** The press that is out and takes its row away: with `keyed` the focus moves on to the next one. */
  const leaving = useRef<{ row: string; action: ItemAction; keyed: boolean } | null>(null);

  const shownOpen = (status: GroupKey): boolean => folds.get(status) ?? openAtFirst.has(status);

  /** The place not to move: where the focus is, or the pointer or what is over it, or else an open item in sight. */
  const wantedPlace = (): string | null => {
    const element = list.current;
    const box = scroller.current;
    if (element === null || box === null) return null;
    if (element.contains(document.activeElement)) return placeAt(document.activeElement);
    if (pointing.current) return placeIn(box, pointed.current);
    return rowRead(box);
  };

  // What the page was like before the change under way: a detail is drawn after the list, or later.
  const previous = useRef<Before | null>(null);
  const read = (): Before => {
    const before = pageNow();
    previous.current = before;
    return before;
  };

  const pageNow = (): Before => {
    const element = list.current;
    const box = scroller.current;
    if (element === null || box === null) return { section: null, focus: null, places: null, under: null, growing: undefined };
    const active = document.activeElement;
    const group = active?.closest('[data-group]') ?? null;
    const wanted = wantedPlace();
    return {
      section: section?.before() ?? null,
      focus: active === null || !element.contains(active) ? null : {
        element: active,
        row: active.closest<HTMLElement>('li[data-place]')?.dataset['place'] ?? null,
        act: active.closest<HTMLElement>('[data-act]')?.dataset['act'] ?? null,
        group: group?.getAttribute('data-place') ?? null,
        rows: rowsOf(group).map((row) => row.dataset['place'] ?? ''),
      },
      places: wanted === null ? null : placesOf(box, wanted, wanted === leaving.current?.row),
      under: pointing.current && heightOf(element, pointed.current) !== undefined ? pointed.current : null,
      growing: heightOf(element, growing.current),
    };
  };

  /** Puts the focus back if the control that had it went with its row, and nothing else took it. */
  const refocus = (element: HTMLElement, { focus }: Before): void => {
    if (focus === null || focus.element.isConnected) return;
    if (document.activeElement !== null && document.activeElement !== document.body) return;
    const key = leaving.current?.keyed === true ? leaving.current : null;
    const rows = rowsOf(groupOf(element, focus.group));
    const still = rows.find((row) => row.dataset['place'] === focus.row);
    if (still !== undefined) {
      still.querySelector<HTMLElement>('.tracker-title, .tracker-question')?.focus();
      return;
    }
    const at = focus.rows.indexOf(focus.row ?? '');
    // Only the user's own press goes on to the next row's button: a key meant for an item that an
    // agent has just closed must not act on another one.
    const next = key === null || key.row !== focus.row || key.action.type !== focus.act ? undefined
      : [...focus.rows.slice(at + 1), ...focus.rows.slice(0, at).reverse()]
          .map((place) => rows.find((row) => row.dataset['place'] === place)?.querySelector<HTMLElement>(`[data-act="${key.action.type}"]`))
          .find((button) => button);
    (next ?? header.current)?.focus();
  };

  const after = (value: unknown): void => {
    const element = list.current;
    const box = scroller.current;
    if (element === null || box === null) return;
    const before = value as Before;
    refocus(element, before);
    // Once its row has gone where it was sent, the press is over.
    const sent = leaving.current;
    if (before.under !== null && before.under !== sent?.row && heightOf(element, before.under) === undefined) {
      taken.current = { at: performance.now(), ...position.current };
    }
    const item = sent === null ? undefined : items.get(sent.row);
    if (sent !== null && (item === undefined || arrived(item, sent.action, clock()))) leaving.current = null;
    const own = growing.current;
    growing.current = null;
    const grows = own !== null && heightOf(element, own) !== before.growing;
    const stays = staying.current;
    staying.current = false;
    if (grows && !stays) section?.grow();
    else section?.keep(before.section);
    if (grows) {
      release(box);
      reveal(box, own);
    } else if (before.places !== null) hold(box, before.places);
    else release(box);
  };

  /** The user has left the list: its rows go where they belong, unless an item is open. */
  const left = (): void => {
    if (scroller.current !== null && wantedPlace() === null) release(scroller.current);
  };

  // On what scrolls, not on the rows: when they go, the pointer rests on the room they leave.
  const leave = useRef(left);
  leave.current = left;
  const pointer = section?.pointer;
  useEffect(() => {
    const box = scroller.current;
    if (box === null) return;
    // The list may have come under a pointer that rests: no event says so.
    const at = pointer?.() ?? null;
    const found = at === null ? null : document.elementFromPoint(at.x, at.y);
    if (found !== null && box.contains(found)) {
      pointing.current = true;
      pointed.current = placeAt(found);
      position.current = at!;
    }
    const moved = ({ clientX, clientY }: PointerEvent) => { position.current = { x: clientX, y: clientY }; };
    const over = (event: PointerEvent) => {
      pointing.current = true;
      pointed.current = placeAt(event.target);
      moved(event);
    };
    const out = () => {
      pointing.current = false;
      pointed.current = null;
      leave.current();
    };
    box.addEventListener('pointerover', over);
    box.addEventListener('pointermove', moved);
    box.addEventListener('pointerleave', out);
    return () => {
      box.removeEventListener('pointerover', over);
      box.removeEventListener('pointermove', moved);
      box.removeEventListener('pointerleave', out);
    };
  }, [scroller, pointer]);

  const grow = useRef(section);
  grow.current = section;
  const newest = useRef(read);
  newest.current = read;
  const beforeDetail = useCallback(() => { newest.current(); }, []);
  const drawn = useCallback((place: string) => {
    if (scroller.current === null) return;
    if (opening.current !== place) {
      const before = previous.current;
      grow.current?.keep(before?.section ?? null);
      if (before !== null && before.places !== null) hold(scroller.current, before.places);
      return;
    }
    opening.current = null;
    grow.current?.grow();
    release(scroller.current);
    reveal(scroller.current, place);
  }, [scroller]);

  /** An answer may come late: its row is shown only while the user isn't at another one. */
  const showAnswer = (row: TrackerRow): void => {
    if (now.current.items.get(row.key)?.statusMs !== row.item.statusMs) return;
    const wanted = wantedPlace();
    if (wanted !== null && wanted !== row.key) return;
    growing.current = row.key;
    const within = section?.within();
    staying.current = within !== undefined
      && ((within.pointer && !pointing.current) || (within.focus && !list.current!.contains(document.activeElement)));
  };

  const settle = (row: TrackerRow, press: Omit<Press, 'statusMs'>): void => {
    setPresses((current) => new Map(current).set(row.key, { ...press, statusMs: row.item.statusMs }));
  };
  const pressOf = (row: TrackerRow): Press | null => {
    const press = presses.get(row.key);
    if (press === undefined || press.statusMs !== row.item.statusMs) return null;
    const old = press.stood !== undefined && press.stood !== stoodOf(row);
    return old && press.error !== null ? null : press;
  };

  const act = (row: TrackerRow, action: ItemAction, keyed: boolean): void => {
    if (row.session === null) return;
    growing.current = row.key;
    const moves = action.type !== 'start' && action.type !== 'drop_start';
    leaving.current = moves ? { row: row.key, action, keyed } : null;
    settle(row, { out: true, error: null });
    calls.current += 1;
    const call = calls.current;
    const note = (out: boolean) => {
      newestOf.current = new Map(newestOf.current).set(row.key, { page: 0, ...newestOf.current.get(row.key), act: call, out });
    };
    note(true);
    /** Whether this is still the row's newest press. */
    const answered = (): boolean => {
      if (newestOf.current.get(row.key)?.act !== call) return false;
      note(false);
      return true;
    };
    port.actOnItem(row.hostId, row.item.id, action, row.session).then(
      () => {
        if (answered()) settle(row, { out: false, error: null });
      },
      (cause: unknown) => {
        if (!answered()) return;
        showAnswer(row);
        if (leaving.current?.row === row.key) leaving.current = null;
        settle(row, {
          out: false,
          error: cause instanceof Error ? cause.message : String(cause),
          ...(action.type === 'done' || action.type === 'reopen' ? {} : { stood: stoodOf(row) }),
        });
      },
    );
  };

  const follow = async (row: TrackerRow, to: ItemLinkView['to']): Promise<void> => {
    calls.current += 1;
    const call = calls.current;
    newestOf.current = new Map(newestOf.current).set(row.key, { act: 0, out: false, ...newestOf.current.get(row.key), page: call });
    let failed: string | null;
    if (to.kind !== 'page') failed = await onShowLink(to);
    else failed = (await openUrlPort.openUrl(to.address)) === false ? "Couldn't open the page in the browser." : null;
    const newest = newestOf.current.get(row.key);
    if (newest?.page !== call || newest.out || newest.act > call) return;
    if (now.current.items.get(row.key)?.statusMs !== row.item.statusMs) return;
    if (failed === null && (now.current.presses.get(row.key)?.error ?? null) === null) return;
    showAnswer(row);
    settle(row, { out: false, error: failed });
  };

  return (
    <div
      ref={list}
      className="tracker-groups"
      // The second half of a double click would act on what the first one put under the pointer.
      // Nor does a press count that was meant for a row an agent has just taken away.
      onClickCapture={(event) => {
        const { at, x, y } = taken.current;
        const near = performance.now() - at <= TAKEN_MS && Math.hypot(event.clientX - x, event.clientY - y) <= TAKEN_NEAR;
        if (event.detail === 0 || (event.detail === 1 && !near)) return;
        event.preventDefault();
        event.stopPropagation();
      }}
      onBlur={(event: FocusEvent) => {
        if (!(event.relatedTarget instanceof Node) || !event.currentTarget.contains(event.relatedTarget)) queueMicrotask(left);
      }}
    >
      <BeforeUpdate read={read} after={after} />
      {view.groups.map(({ status, label, count, rows }) => (
        <Group
          key={status}
          status={status}
          label={label}
          count={count}
          open={shownOpen(status)}
          onToggle={() => {
            setChoosing(null);
            growing.current = status;
            onFold(status, !shownOpen(status));
          }}
        >
          {rows.map((row) => (isQuestion(row) ? (
            <Question key={row.key} row={row} gone={row.key === goneQuestion} onShow={() => onShowQuestion(row)} />
          ) : (
            <Row
              key={row.key}
              row={row}
              open={open.has(row.key)}
              press={pressOf(row)}
              onToggle={() => {
                growing.current = row.key;
                opening.current = open.has(row.key) || row.item.detail === null ? null : row.key;
                setOpen((current) => {
                  const next = new Set(current);
                  if (!next.delete(row.key)) next.add(row.key);
                  return next;
                });
              }}
              onShow={() => {
                if (row.place.kind === 'terminal') onShowTerminal(row.place.space, row.place.terminal);
                else if (row.place.kind === 'space') onShowSpace(row.place.space);
              }}
              onAct={(action, keyed) => {
                setChoosing(null);
                act(row, action, keyed);
              }}
              now={clock}
              choosing={choosing?.key === row.key ? choosing : null}
              onChoosing={(next) => {
                growing.current = row.key;
                setChoosing(next === null ? null : { key: row.key, ...next });
              }}
              onFollow={(to) => follow(row, to)}
              onBefore={beforeDetail}
              onDrawn={drawn}
            />
          )))}
        </Group>
      ))}
    </div>
  );
}

interface GroupProps {
  status: GroupKey;
  label: string;
  count: number;
  open: boolean;
  onToggle: () => void;
  children: ReactNode;
}

function Group({ status, label, count, open, onToggle, children }: GroupProps) {
  const id = useId();
  return (
    <section className="tracker-group" data-group={status} data-place={status}>
      <h3>
        <button type="button" aria-expanded={open} aria-controls={id} onClick={onToggle}>
          <span aria-hidden="true">{open ? '▾' : '▸'}</span>
          {label} ({count})
        </button>
      </h3>
      <ul id={id} aria-label={label} hidden={!open}>{open && children}</ul>
    </section>
  );
}

interface RowProps {
  row: TrackerRow;
  open: boolean;
  press: Press | null;
  onToggle: () => void;
  onShow: () => void;
  onAct: (action: ItemAction, keyed: boolean) => void;
  onFollow: (to: ItemLinkView['to']) => Promise<void>;
  onBefore: () => void;
  onDrawn: (place: string) => void;
  now: () => number;
  /** Set while the times to postpone to are shown. */
  choosing: Choosing | null;
  onChoosing: (next: Choosing | null) => void;
}

interface Choosing {
  typed: string;
  refused: string | null;
}

function Row({ row, open, press, onToggle, onShow, onAct, onFollow, onBefore, onDrawn, now, choosing, onChoosing }: RowProps) {
  const { item, started, actionsOff, offline } = row;
  const id = useId();
  const busy = press?.out === true;
  const terminal = item.owner?.terminal;
  // The newest of what a link in the detail needs, behind a port that stays the same.
  const newestFollow = useRef(onFollow);
  newestFollow.current = onFollow;
  const postponeButton = useRef<HTMLButtonElement>(null);
  const shown = canPostpone(row) ? choosing : null;
  // Only the press that opens the choices moves the focus to them, not a row drawn anew.
  const pressed = useRef(false);
  const linkPort = useMemo<OpenUrlPort>(() => ({ openUrl: (address) => newestFollow.current({ kind: 'page', address }) }), []);
  const key = row.key;
  const detailDrawn = useCallback(() => onDrawn(key), [key, onDrawn]);

  const action = (name: ActionName, label: string, off: string | null) => (
    <button
      key={label}
      type="button"
      data-act={name}
      // aria-disabled, not disabled: a button that goes off under the user's key keeps the focus.
      aria-disabled={off !== null || busy ? 'true' : undefined}
      aria-label={off === null ? undefined : `${label}: ${off}`}
      title={off ?? undefined}
      onKeyDown={noRepeat}
      onClick={(event: MouseEvent) => {
        if (off !== null || busy) return;
        if (name === 'postpone') return;
        if (name !== 'start') onAct({ type: name }, event.detail === 0);
        else if (terminal !== undefined) {
          const seen = item.postponedUntilMs ?? undefined;
          onAct({ type: 'start', terminal, ...(seen === undefined ? {} : { postponed_until_ms: seen }) }, event.detail === 0);
        }
      }}
    >
      {label}
    </button>
  );

  const line = <span>{row.line.slice(0, -1).join(' · ')} <span className="tracker-age">· {row.line.at(-1)}</span></span>;

  return (
    <li className="tracker-row" data-place={key} data-open={open ? '' : undefined} data-dimmed={offline === null ? undefined : 'true'} aria-busy={busy || undefined}>
      <button
        type="button"
        className="tracker-title"
        aria-expanded={open}
        aria-controls={open ? id : undefined}
        title={item.title}
        onClick={onToggle}
      >
        <span>{item.title}</span>
      </button>
      {row.place.kind === 'none' ? (
        <p className="tracker-line" title={`${row.place.reason}. ${row.times}`}>{line}</p>
      ) : (
        <button type="button" className="tracker-line" title={row.times} onClick={onShow}>{line}</button>
      )}
      {row.doneBy !== null && <p className="tracker-note">{row.doneBy}</p>}
      {row.until !== null && (
        <p className="tracker-note" title={new Date(item.postponedUntilMs!).toLocaleString()}>{row.until}</p>
      )}
      {started !== null && (
        <p className="tracker-note" data-dimmed={started.disabled ? 'true' : undefined}>
          {started.spinner && <span className="request-spinner" aria-hidden="true" />}
          <span className="tracker-label">{started.label}</span>
          {started.note !== null && <> {started.note}</>}
        </p>
      )}
      <div className="tracker-buttons">
        {row.links.map(({ text, title, to, off }, index) => (
          <button
            key={`${index} ${title}`}
            type="button"
            className="tracker-link"
            data-leads={to.kind === 'page' ? undefined : 'in'}
            aria-disabled={off === null ? undefined : 'true'}
            aria-label={off === null ? undefined : `${text}: ${off}`}
            title={off ?? title}
            onKeyDown={to.kind === 'page' ? undefined : noRepeat}
            onClick={() => {
              if (off === null) void onFollow(to);
            }}
          >
            {text}
          </button>
        ))}
        <span className="tracker-actions">
          {row.start !== null && action('start', 'Start', row.start.off)}
          {started?.buttons.map((button) => action(button.action, button.label, actionsOff))}
          {row.until !== null && action('bring_back', 'Bring back', actionsOff)}
          {item.status !== 'done' && row.until === null && (
            <button
              ref={postponeButton}
              type="button"
              data-act="postpone"
              aria-expanded={shown !== null}
              aria-controls={shown === null ? undefined : `${id}-times`}
              aria-disabled={actionsOff !== null || busy ? 'true' : undefined}
              aria-label={actionsOff === null ? undefined : `Postpone: ${actionsOff}`}
              title={actionsOff ?? undefined}
              onKeyDown={noRepeat}
              onClick={() => {
                if (actionsOff !== null || busy) return;
                pressed.current = shown === null;
                onChoosing(shown === null ? { typed: '', refused: null } : null);
              }}
            >
              Postpone
            </button>
          )}
          {item.status === 'done' ? action('reopen', 'Reopen', actionsOff) : action('done', 'Done', actionsOff)}
        </span>
      </div>
      {shown !== null && (
        <Times
          id={`${id}-times`}
          title={item.title}
          pressed={pressed}
          now={now}
          choosing={shown}
          onChoosing={onChoosing}
          onClose={() => {
            onChoosing(null);
            postponeButton.current?.focus();
          }}
          onChoose={(until, keyed) => {
            // The choices go: the focus stays in the row, to move on with it as after Done.
            postponeButton.current?.focus();
            onAct({ type: 'postpone', until_ms: until }, keyed);
          }}
        />
      )}
      {press?.error != null && <p className="tracker-error" role="alert">{press.error}</p>}
      {open && (
        <div id={id}>
          {item.detail !== null && <TrackerDetail text={item.detail} openUrlPort={linkPort} onBefore={onBefore} onDrawn={detailDrawn} />}
        </div>
      )}
    </li>
  );
}

interface TimesProps {
  id: string;
  title: string;
  pressed: RefObject<boolean>;
  now: () => number;
  choosing: Choosing;
  onChoosing: (next: Choosing) => void;
  onClose: () => void;
  onChoose: (untilMs: number, keyed: boolean) => void;
}

/** The times a row can be postponed to, under its buttons: they move no other window over it. */
function Times({ id, title, pressed, now, choosing, onChoosing, onClose, onChoose }: TimesProps) {
  const first = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    if (pressed.current) first.current?.focus();
    pressed.current = false;
  }, [pressed]);
  const own = (keyed: boolean) => {
    const typed = typedUntil(choosing.typed, now());
    if ('until' in typed) onChoose(typed.until, keyed);
    else onChoosing({ ...choosing, refused: typed.refused });
  };
  return (
    <div
      id={id}
      className="tracker-times"
      role="group"
      aria-label={`Postpone ${title}`}
      onKeyDown={(event) => {
        if (event.key !== 'Escape') return;
        event.preventDefault();
        event.stopPropagation();
        onClose();
      }}
    >
      {POSTPONE_CHOICES.map(({ label, until }, index) => (
        <button
          key={label}
          ref={index === 0 ? first : undefined}
          type="button"
          onKeyDown={noRepeat}
          onClick={(event) => onChoose(until(now()), event.detail === 0)}
        >
          {label}
        </button>
      ))}
      <form
        onSubmit={(event) => {
          event.preventDefault();
          own(true);
        }}
      >
        <input
          type="datetime-local"
          aria-label="Date and time"
          {...fieldRange(now())}
          value={choosing.typed}
          // WebKit submits nothing for Enter in the AM/PM part: every part's Enter is taken here.
          onKeyDown={(event) => {
            if (event.key !== 'Enter') return;
            event.preventDefault();
            if (!event.repeat) own(true);
          }}
          onChange={(event) => onChoosing({ typed: event.target.value, refused: null })}
        />
        <button type="submit" onClick={(event) => { event.preventDefault(); own(event.detail === 0); }}>Set</button>
      </form>
      {choosing.refused !== null && <p className="tracker-error" role="alert">{choosing.refused}</p>}
    </div>
  );
}

/** A question an agent waits with (#503): the whole row goes to its panel. */
function Question({ row, gone, onShow }: { row: QuestionRow; gone: boolean; onShow: () => void }) {
  const { offline } = row;
  return (
    <li className="tracker-row" data-place={row.key} data-dimmed={offline === null ? undefined : 'true'}>
      <button
        type="button"
        className="tracker-question"
        // aria-disabled, so that the row under the user's key keeps the focus as its host drops.
        aria-disabled={offline === null ? undefined : 'true'}
        title={offline ?? undefined}
        onKeyDown={noRepeat}
        // The second half of a double click would take the focus off Answer again.
        onMouseDown={(event) => {
          if (event.detail > 1) event.preventDefault();
        }}
        onClick={() => {
          if (offline === null) onShow();
        }}
      >
        <span className="tracker-question-text">{row.question.text}</span>
        <span className="tracker-line">
          <span className="tracker-question-panel">{row.line[0]}</span>
          {` · ${row.line.slice(1, -1).join(' · ')} `}<span className="tracker-age">· {row.line.at(-1)}</span>
        </span>
        {offline !== null && <span className="visually-hidden">{offline}</span>}
      </button>
      {gone && <p className="tracker-error" role="alert">This panel isn't there any more</p>}
    </li>
  );
}

/** A key held down presses once: the focus moves on to the next row's button under it. */
function noRepeat(event: KeyboardEvent): void {
  if (event.repeat && (event.key === 'Enter' || event.key === ' ')) event.preventDefault();
}
