/**
 * The Tracker's items in their groups (#381), for the rail and a tile. An item that arrives, changes or goes
 * takes no focus, opens nothing and leaves what the user points at where it is; only the
 * user's own press moves anything. Titles are plain text; no ID is ever shown. What an item says in
 * full is in its popup (TrackerPopup.tsx).
 */
import { type FocusEvent, type ReactNode, type RefObject, useEffect, useId, useMemo, useRef, useState } from 'react';
import type { TermId } from '../model/ids';
import type { SpaceKey } from '../model/space';
import { isPostponed } from '../model/postpone';
import type { ItemAction } from '../model/terminalActions';
import { type GroupKey, type ItemLinkView, type QuestionRow, type TrackerEntry, type TrackerRow, type TrackerView, groupOf, isQuestion, itemRows } from '../model/tracker';
import { BeforeUpdate } from '../panels/BeforeUpdate';
import { StateGlyph } from '../panels/StateGlyph';
import { type Choosing, ItemControls, ItemNotes, STATUS_GLYPHS, canPostpone, noRepeat } from './trackerParts';
import { type Places, type SectionBefore, hold, placeIn, placesOf, release, reveal } from './trackerHold';
import type { ItemPress, ItemPresses } from './trackerPresses';

/** The groups the rail shows open until the user folds them. */
const OPEN_IN_RAIL: ReadonlySet<GroupKey> = new Set<GroupKey>(['waiting_on_operator', 'todo']);

export interface TrackerListProps {
  view: TrackerView;
  /** Every item there is, when `view` shows only some. */
  all?: TrackerView;
  presses: ItemPresses;
  /** Opens an entry's popup; `opener` is the button pressed. */
  onOpen: (entry: TrackerEntry, opener: HTMLElement) => void;
  /** The key of a question pressed whose panel turned out to be gone. */
  goneQuestion?: string | null | undefined;
  /** Why the user's answer wasn't sent, by the row's key: it may come once the popup is closed. */
  answerErrors?: ReadonlyMap<string, string> | undefined;
  /** Set for the rail: every row is one line that opens the popup, with its space's name when `spaces` is set. */
  lines?: { spaces: boolean };
  onShowTerminal?: (space: SpaceKey, terminal: TermId) => void;
  onShowSpace?: (space: SpaceKey) => void;
  onShowQuestion?: (row: QuestionRow) => void;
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
const groupElement = (list: HTMLElement, status: string | null): Element | null =>
  [...list.children].find((group) => status !== null && (group as HTMLElement).dataset['place'] === status) ?? null;
const placeAt = (target: EventTarget | null): string | null =>
  (target instanceof Element ? target.closest<HTMLElement>('[data-place]')?.dataset['place'] : null) ?? null;

const heightOf = (list: HTMLElement, place: string | null): number | undefined =>
  place === null ? undefined : [...list.querySelectorAll<HTMLElement>('[data-place]')].find((part) => part.dataset['place'] === place)?.offsetHeight;

/** Whether the item is where the press that takes its row to another group sends it. */
const arrived = (item: TrackerRow['item'], action: ItemAction, nowMs: number): boolean => {
  if (action.type === 'done') return item.status === 'done';
  if (action.type === 'reopen') return item.status !== 'done';
  // By the time itself: one only seconds ahead may be due again before the list comes.
  if (action.type === 'postpone') return item.postponedUntilMs === action.until_ms;
  return !isPostponed(item, nowMs);
};

export function TrackerList({ view, all = view, presses, onOpen, goneQuestion, answerErrors, lines, onShowTerminal, onShowSpace, onShowQuestion, openAtFirst = OPEN_IN_RAIL, now: clock = Date.now, folds, onFold, scroller, section, header }: TrackerListProps) {
  // The row whose times to postpone to are shown, and what is typed for one of its own.
  const [choosing, setChoosing] = useState<Choosing & { key: string } | null>(null);
  const list = useRef<HTMLDivElement>(null);
  const rowsByKey = useMemo(() => new Map(all.groups.flatMap(({ rows }) => itemRows(rows).map((row) => [row.key, row] as const))), [all]);
  // Choices that no longer apply go for good: they mustn't come back with the host or the item's time.
  const chosen = choosing === null ? undefined : rowsByKey.get(choosing.key);
  if (choosing !== null && (chosen === undefined || !canPostpone(chosen))) setChoosing(null);
  // The part the pointer is on, and whether the pointer is in the list at all, with its empty room.
  const pointed = useRef<string | null>(null);
  const pointing = useRef(false);
  const position = useRef({ x: 0, y: 0 });
  // When and where an agent last took away the row the pointer was on.
  const taken = useRef({ at: -Infinity, x: 0, y: 0 });
  // Where the user's own press may change a height with the next update: the section grows with it and shows it.
  const growing = useRef<string | null>(null);
  /** The press that is out and takes its row away: with `keyed` the focus moves on to the next one. */
  const leaving = useRef<{ row: string; action: ItemAction; keyed: boolean } | null>(null);

  const shownOpen = (status: GroupKey): boolean => folds.get(status) ?? openAtFirst.has(status);

  /** The place not to move: where the focus is, or the pointer or what is over it. */
  const wantedPlace = (): string | null => {
    const element = list.current;
    const box = scroller.current;
    if (element === null || box === null) return null;
    if (element.contains(document.activeElement)) return placeAt(document.activeElement);
    if (pointing.current) return placeIn(box, pointed.current);
    return null;
  };

  const read = (): Before => {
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
    const rows = rowsOf(groupElement(element, focus.group));
    const still = rows.find((row) => row.dataset['place'] === focus.row);
    if (still !== undefined) {
      still.querySelector<HTMLElement>('.tracker-title, .tracker-question, .tracker-open')?.focus();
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
    const item = sent === null ? undefined : rowsByKey.get(sent.row)?.item;
    if (sent !== null && (item === undefined || arrived(item, sent.action, clock()))) leaving.current = null;
    const own = growing.current;
    growing.current = null;
    const grows = own !== null && heightOf(element, own) !== before.growing;
    if (grows) section?.grow();
    else section?.keep(before.section);
    if (grows) {
      release(box);
      reveal(box, own);
    } else if (before.places !== null) hold(box, before.places);
    else release(box);
  };

  /** The user has left the list: its rows go where they belong. */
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

  /** An answer may come late: its row is shown only while the user isn't at another one. */
  const showAnswer = (key: string): void => {
    const wanted = wantedPlace();
    if (wanted === null || wanted === key) growing.current = key;
  };
  const newestShow = useRef(showAnswer);
  newestShow.current = showAnswer;

  const act = (row: TrackerRow, action: ItemAction, keyed: boolean): void => {
    if (row.session === null) return;
    growing.current = row.key;
    const moves = !['start', 'start_again', 'drop_start', 'send_answer_again', 'drop_answer'].includes(action.type);
    leaving.current = moves ? { row: row.key, action, keyed } : null;
    presses.act(row, action, () => {
      newestShow.current(row.key);
      if (leaving.current?.row === row.key) leaving.current = null;
    });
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
          {rows.map((row) => (lines !== undefined ? (
            <Line
              key={row.key}
              row={row}
              space={lines.spaces}
              error={(isQuestion(row) ? (row.key === goneQuestion ? PANEL_GONE : null) : presses.pressOf(row)?.error) ?? answerErrors?.get(row.key) ?? null}
              onOpen={(opener) => onOpen(row, opener)}
            />
          ) : isQuestion(row) ? (
            <Question key={row.key} row={row} error={row.key === goneQuestion ? PANEL_GONE : answerErrors?.get(row.key) ?? null} onShow={() => onShowQuestion?.(row)} />
          ) : (
            <Row
              key={row.key}
              row={row}
              press={presses.pressOf(row)}
              answerError={answerErrors?.get(row.key) ?? null}
              onOpen={(opener) => onOpen(row, opener)}
              onShow={() => {
                if (row.place.kind === 'terminal') onShowTerminal?.(row.place.space, row.place.terminal);
                else if (row.place.kind === 'space') onShowSpace?.(row.place.space);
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
              onFollow={(to) => void presses.follow(row, to, () => newestShow.current(row.key))}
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

interface LineProps {
  row: TrackerEntry;
  /** Whether its space is named. */
  space: boolean;
  error: string | null;
  onOpen: (opener: HTMLElement) => void;
}

/** One line for an item or a question: how it stands, its title and its age. What is cut is in the popup. */
function Line({ row, space, error, onOpen }: LineProps) {
  const { about, offline } = row;
  const title = isQuestion(row) ? row.brief : row.item.title;
  const stands = isQuestion(row) ? [] : [row.until, row.started?.label, row.answered?.label, row.doneBy];
  const more = [title, row.line.slice(0, -1).join(' · '), about.times, ...stands, offline].filter((part) => part != null).join('\n');
  return (
    <li className="tracker-row" data-place={row.key} data-dimmed={offline === null ? undefined : 'true'}>
      <button
        type="button"
        className="tracker-open"
        aria-haspopup="dialog"
        title={more}
        onKeyDown={noRepeat}
        onClick={(event) => onOpen(event.currentTarget)}
      >
        <StateGlyph shape={STATUS_GLYPHS[groupOf(row)]} />
        {isQuestion(row) && <><span className="visually-hidden">Question:</span>{' '}</>}
        <span className="tracker-open-title">{title}</span>
        {space && <> <span className="tracker-open-space">{about.space}</span></>}
        {' '}<span className="tracker-age">{about.age}</span>
        {offline !== null && <span className="visually-hidden"> {offline}</span>}
      </button>
      {error !== null && <p className="tracker-error" role="alert">{error}</p>}
    </li>
  );
}

interface RowProps {
  row: TrackerRow;
  press: ItemPress | null;
  answerError: string | null;
  onOpen: (opener: HTMLElement) => void;
  onShow: () => void;
  onAct: (action: ItemAction, keyed: boolean) => void;
  onFollow: (to: ItemLinkView['to']) => void;
  now: () => number;
  choosing: Choosing | null;
  onChoosing: (next: Choosing | null) => void;
}

/** An item in a tile: its title opens the popup, and what can be done with it is at hand. */
function Row({ row, answerError, onOpen, onShow, ...controls }: RowProps) {
  const { item, offline, about } = row;
  const line = <span>{row.line.slice(0, -1).join(' · ')} <span className="tracker-age">· {row.line.at(-1)}</span></span>;
  return (
    <li className="tracker-row" data-place={row.key} data-dimmed={offline === null ? undefined : 'true'} aria-busy={controls.press?.out === true || undefined}>
      <button type="button" className="tracker-title" aria-haspopup="dialog" title={item.title} onKeyDown={noRepeat} onClick={(event) => onOpen(event.currentTarget)}>
        <span>{item.title}</span>
      </button>
      {row.place.kind === 'none' ? (
        <p className="tracker-line" title={`${row.place.reason}. ${about.times}`}>{line}</p>
      ) : (
        <button type="button" className="tracker-line" title={about.times} onClick={onShow}>{line}</button>
      )}
      <ItemNotes row={row} />
      <ItemControls row={row} {...controls} />
      {answerError !== null && <p className="tracker-error" role="alert">{answerError}</p>}
    </li>
  );
}

const PANEL_GONE = "This panel isn't there any more";

/** A question an agent waits with (#503): the whole row goes to its panel. */
function Question({ row, error, onShow }: { row: QuestionRow; error: string | null; onShow: () => void }) {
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
        <span className="tracker-question-text">{row.brief}</span>
        <span className="tracker-line">
          <span className="tracker-question-panel">{row.line[0]}</span>
          {` · ${row.line.slice(1, -1).join(' · ')} `}<span className="tracker-age">· {row.line.at(-1)}</span>
        </span>
        {offline !== null && <span className="visually-hidden">{offline}</span>}
      </button>
      {error !== null && <p className="tracker-error" role="alert">{error}</p>}
    </li>
  );
}
