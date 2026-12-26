/** What a list that draws diffs keeps for them, and what every diff on the page shares. */
import { createContext, useCallback, useContext, useEffect, useLayoutEffect, useRef, useState } from 'react';
import type { FocusEvent, KeyboardEvent, RefObject } from 'react';
import type { DecimalU64 } from '../../model/ids';
import { VIEWED_MAX_ENTRIES } from '../../model/panelView';
import type { LinePlace } from '../../model/panelView';
import type { BoundDiff, BoundItem, BoundNode } from './binder';
import { OPEN_URL_ATTRIBUTE } from '../links';
import type { FileCards } from './diffComments';
import { CHUNK_ROWS, displayRows, isLarge, lineCount, parseDiff, STEP_ROWS, viewedMark } from './diffModel';
import type { Columns, DiffFile, DiffLine, DisplayRow } from './diffModel';
import type { Reviews } from './reviewThreads';
import { ViewSitesContext } from './viewSites';
import type { FocusPlace } from './viewSites';

export const LINE_HEIGHT = 18;
export const HEADER_HEIGHT = 28;
export const RENAME_HEADER_HEIGHT = 46;
/** A file at least this wide has room for both paths of a rename on one header line. */
export const WIDE_WIDTH = 896;
const LABEL_LENGTH = 600;

export interface DiffFolds {
  /** Set by fold-all: how a file with no entry of its own starts. */
  all?: 'folded' | 'open';
  /** The steps a file has open, by path; 0 is folded. */
  files: ReadonlyMap<string, number>;
  /** The marks of the files viewed, oldest first. */
  viewed: ReadonlySet<string>;
}

export const NO_FOLDS: DiffFolds = { files: new Map(), viewed: new Set() };

/** The marks of lists that fill a panel with no stored state, as the detail modal does. Kept until the app quits. */
let unstoredMarks: ReadonlySet<string> = new Set();
export const readUnstoredMarks = (): ReadonlySet<string> => unstoredMarks;
export function writeUnstoredMarks(marks: ReadonlySet<string>): void {
  unstoredMarks = marks;
}

/** Which review threads are shown whole, in every panel. Never stored: until the app quits. */
export const openedThreads = new Set<string>();

/** The same for lists with no stored state, and whether they hide the threads. As long as the popup. */
export const unstoredReviews = { opened: new Set<string>(), hidden: false };
export function forgetUnstoredReviews(): void {
  unstoredReviews.opened = new Set();
  unstoredReviews.hidden = false;
}

/** Whether this diff of the file has been marked viewed. No mark is worked out while there are none. */
export function isViewed(viewed: ReadonlySet<string>, node: BoundDiff): boolean {
  return viewed.size > 0 && !!node.path && viewed.has(viewedMark(node));
}

/** The folds with the file marked, or not, whose own fold is under `key`. Its own fold goes, so it starts again: folded if viewed. */
export function withViewed(folds: DiffFolds, node: BoundDiff, key: string, on: boolean): DiffFolds {
  const mark = viewedMark(node);
  const viewed = new Set(folds.viewed);
  viewed.delete(mark);
  if (on) viewed.add(mark);
  for (const oldest of viewed) {
    if (viewed.size <= VIEWED_MAX_ENTRIES) break;
    viewed.delete(oldest);
  }
  const files = new Map(folds.files);
  files.delete(key);
  return { ...folds, files, viewed };
}

/** A span in pixels. */
export interface Near {
  from: number;
  to: number;
}

export interface DiffRowValue {
  /** The row is the list's active one, whose controls are tab stops. */
  active: boolean;
  /** The row is a file the list folds by its keys, so its header button is no tab stop. */
  fileRow: boolean;
  /** The list's border-box width in a list that fills its panel; null where a diff measures its own box. */
  width: number | null;
  /** The part of this row near the viewport, or null while the list has no height. */
  near: Near | null;
  folds: DiffFolds;
  /** The list's files whose path isn't theirs alone. */
  repeats: Repeats;
  setSteps(key: string, steps: number, file: HTMLElement): void;
  /** Marks the file viewed, or not. Only in a list that fills its panel. */
  toggleViewed: ((file: HTMLElement) => void) | undefined;
  /** How far each file is scrolled sideways, for as long as the list is mounted. */
  sideways: Map<string, number>;
  wrap: boolean;
  /** The line being read, whose chunk stays mounted. */
  reading: RefObject<Reading | null>;
  /** The comments on the file. */
  cards: FileCards | undefined;
  /** Whether cards changed a moment ago, so that a click may have been meant for what was there before. */
  cardsMoved(): boolean;
  /** A button that changes the card, or opens the box on it, was pressed: what comes of that is the user's doing. */
  cardPressed(id: DecimalU64): void;
  /** The reviewers' threads aren't drawn, only counted. */
  reviewsHidden: boolean;
  /** The threads shown whole, by ID, which outlasts what draws them. */
  opened: Set<string>;
  /** Before the user makes a card taller or shorter: its top stays where it is. */
  holdCard(card: HTMLElement): void;
  /** The links of the reviewers' threads in the list. */
  threads: ReadonlySet<string>;
  /** Brings the thread with this link into view. */
  showThread(link: string): void;
  /** Where the focus is about to go in this row, whose chunk is mounted for it. */
  refocus: FocusPlace | undefined;
  /** A strip was scrolled, which changes what is kept of the place. */
  movedSideways(): void;
}

/** The line a list of diffs holds in place while heights change around it. */
export interface Reading extends LinePlace {
  /** The file's key in its list (`diffRows`), and the row it was in. */
  key: string;
  index: number;
  /** Where that row sat in the viewport. */
  rowOffset: number;
  /** The list's scroll when both offsets were taken. */
  at: number;
}

/** A line row as read off the screen. */
export type SeenLine = Omit<Reading, 'index' | 'rowOffset' | 'at'>;

/** Whether the record is a file that isn't in the diff, and is there only for its review threads. */
export const isAbsent = (node: BoundDiff): boolean =>
  Boolean(node.path) && node.patch === '' && (node.threads?.total ?? 0) > 0 && node.truncated !== true && node.binary !== true;

/** What the header of a file that is there only for its threads says in place of its counts. */
export const absentText = (node: BoundDiff): string => {
  const why = node.threads?.local?.absent;
  return why === 'unchanged' ? 'No changes here' : why === 'unseen' ? 'Not among the files shown' : 'Not in the diff any more';
};

const parsed = new WeakMap<BoundDiff, DiffFile>();

export function parsedFile(node: BoundDiff): DiffFile {
  let file = parsed.get(node);
  if (file === undefined) {
    file = parseDiff(node.patch, node.truncated === true);
    parsed.set(node, file);
  }
  return file;
}

/** The first row with the line, since a custom record's patch can repeat one. */
export function lineIndex(rows: readonly DisplayRow[], line: LinePlace): number {
  return rows.findIndex((row) => row.type === 'line' && row.section === line.section && row[line.side]?.n === line.n);
}

export const BINARY_NOTE = 'Binary file, contents not shown.';

/** All the rows of a file, those of steps not opened too. */
export function rowsOf(file: DiffFile, binary: boolean, columns: Columns): DisplayRow[] {
  const rows = displayRows(file, columns);
  if (binary && !file.sections.some((section) => section.binary)) {
    rows.unshift({ type: 'note', section: 0, side: null, text: BINARY_NOTE });
  }
  return rows;
}

export function columnsAt(width: number): Columns {
  return width >= WIDE_WIDTH ? 'two' : 'one';
}

/** The steps that draw the line, for a file in that many columns. */
export function stepsFor(node: BoundDiff, line: LinePlace, columns: Columns): number {
  const at = lineIndex(displayRows(parsedFile(node), columns), line);
  return at < 0 ? 0 : Math.floor(at / STEP_ROWS) + 1;
}

export const LINE_ROWS = '.combine-view__diff-row[data-old-line], .combine-view__diff-row[data-new-line]';

export function seenLine(file: HTMLElement, line: HTMLElement, hostTop: number): SeenLine | null {
  const { id, key } = file.dataset;
  if (!id || key === undefined) return null;
  const side = line.dataset.newLine === undefined ? 'old' : 'new';
  return {
    key, id, side, n: Number(side === 'new' ? line.dataset.newLine : line.dataset.oldLine),
    section: Number(line.dataset.section ?? 0), offset: line.getBoundingClientRect().top - hostTop,
  };
}

/** The last line mounted of a file, which is the one above its button for more. */
export function lastLine(file: HTMLElement, hostTop: number): SeenLine | null {
  const lines = file.querySelectorAll<HTMLElement>(LINE_ROWS);
  const line = lines[lines.length - 1];
  return line === undefined ? null : seenLine(file, line, hostTop);
}

/** The first line of the row in sight under a file's header, if one is mounted. */
export function lineOnScreen(row: Element, hostTop: number, hostBottom: number): SeenLine | null {
  for (const file of row.querySelectorAll<HTMLElement>('.combine-view__diff')) {
    const header = file.querySelector('h3');
    const edge = hostTop + (header?.getBoundingClientRect().height ?? 0);
    const lines = file.querySelectorAll<HTMLElement>(LINE_ROWS);
    let low = 0;
    let high = lines.length;
    while (low < high) {
      const middle = Math.floor((low + high) / 2);
      if (lines[middle]!.getBoundingClientRect().bottom > edge + 0.5) high = middle;
      else low = middle + 1;
    }
    const line = lines[low];
    const seen = line === undefined ? null : seenLine(file, line, hostTop);
    if (seen === null) continue;
    return seen.offset >= hostBottom - hostTop ? null : seen;
  }
  return null;
}

export function findLine(row: Element, key: string, line: Pick<LinePlace, 'side' | 'n' | 'section'>): HTMLElement | null {
  const file = [...row.querySelectorAll<HTMLElement>('.combine-view__diff')].find((each) => each.dataset.key === key);
  const rows = file?.querySelectorAll<HTMLElement>(`.combine-view__diff-row[data-${line.side}-line="${line.n}"]`);
  return [...rows ?? []].find((each) => Number(each.dataset.section ?? 0) === line.section) ?? null;
}

export const DiffRowContext = createContext<DiffRowValue | undefined>(undefined);

const counts = new WeakMap<BoundDiff, { lines: number; large: boolean }>();

export function sizeOf(node: BoundDiff): { lines: number; large: boolean } {
  let size = counts.get(node);
  if (size === undefined) {
    size = { lines: lineCount(node.patch), large: isLarge(node.patch) };
    counts.set(node, size);
  }
  return size;
}

/** The steps a file has open. A file without a path has no header, so it can't be folded. */
export function openSteps(folds: DiffFolds, key: string, node: BoundDiff): number {
  const kept = folds.files.get(key);
  if (!node.path) return Math.max(1, kept ?? 1);
  if (kept !== undefined) return kept;
  if (isViewed(folds.viewed, node)) return 0;
  if (folds.all !== undefined) return folds.all === 'open' ? 1 : 0;
  return sizeOf(node).large ? 0 : 1;
}

export function isRename(node: BoundDiff): boolean {
  return !!node.path && !!node.old_path && node.old_path !== node.path;
}

export function headerHeight(node: BoundDiff, width: number): number {
  if (!node.path) return 0;
  return isRename(node) && width < WIDE_WIDTH ? RENAME_HEADER_HEIGHT : HEADER_HEIGHT;
}

/** The height of a file that isn't mounted: exact when folded, else from its line count. */
export function estimateHeight(node: BoundDiff, steps: number, width: number): number {
  const header = headerHeight(node, width);
  if (steps === 0 || isAbsent(node)) return header;
  return header + LINE_HEIGHT * Math.max(1, Math.min(sizeOf(node).lines, steps * STEP_ROWS));
}

/** The counts to show: none where no line changed, as in a binary, moved or empty file. */
export function countsOf(node: BoundDiff): { additions?: number | undefined; deletions?: number | undefined } {
  return node.binary || !((node.additions ?? 0) + (node.deletions ?? 0)) ? {} : node;
}

/** The name of a file's lines, so one file's region is told from another's. */
export function patchLabel(node: BoundDiff): string {
  return node.path ? `Patch: ${node.path}`.slice(0, LABEL_LENGTH) : 'Patch';
}

export function fileLabel(node: BoundDiff, folded: boolean, viewed = false, name = node.path, comments?: string): string {
  const { additions, deletions } = countsOf(node);
  const parts = isAbsent(node) ? [name, absentText(node).toLowerCase(), comments, folded ? 'folded' : undefined] : [
    name,
    [node.status?.toLowerCase(), isRename(node) ? `from ${node.old_path}` : undefined].filter(Boolean).join(' '),
    additions === undefined ? undefined : `${additions} added`,
    deletions === undefined ? undefined : `${deletions} removed`,
    node.truncated ? 'partly loaded' : undefined,
    comments,
    viewed ? 'viewed' : undefined,
    folded ? 'folded' : undefined,
  ];
  return parts.filter(Boolean).join(', ').slice(0, LABEL_LENGTH);
}

/** The diff a list item draws alone, bare or as the only child of a section. */
export function fileNodeOf(node: BoundNode): BoundDiff | null {
  if (node.node === 'diff') return node;
  const only = node.node === 'section' && node.children.length === 1 ? node.children[0] : undefined;
  return only?.node === 'diff' ? only : null;
}

/** The diffs a list item draws itself, with their node paths. A list inside it keeps its own. */
export function diffsIn(node: BoundNode, path: string): { node: BoundDiff; path: string }[] {
  if (node.node === 'diff') return [{ node, path }];
  if (node.node !== 'stack' && node.node !== 'row' && node.node !== 'section') return [];
  return node.children.flatMap((child, index) => diffsIn(child, `${path}/children/${index}`));
}

/** A diff in a list's row, by the path of its node, and the key its fold, place and strip are kept by. */
export interface RowDiff {
  node: BoundDiff;
  path: string;
  key: string;
}

/**
 * The diffs of each row. A file's key is its path; a custom record can repeat one, and a later file
 * with it has its position among them behind a NUL, which no path can hold. One without a path has
 * its node's.
 */
export function diffRows(items: readonly BoundItem[], path: string): RowDiff[][] {
  const seen = new Map<string, number>();
  return items.map(({ item }, index) => diffsIn(item, `${path}/items/${index}/item`).map((diff) => {
    const own = diff.node.path;
    if (!own) return { ...diff, key: diff.path };
    const nth = (seen.get(own) ?? 0) + 1;
    seen.set(own, nth);
    return { ...diff, key: nth === 1 ? own : `${own}\0${nth}` };
  }));
}

/** What a diff can't tell from its own path: the key of a later file with that path, and all that have it. */
export interface Repeats {
  /** By the path of the node. */
  keys: ReadonlyMap<string, string>;
  files: ReadonlyMap<BoundDiff, readonly BoundDiff[]>;
}
const NO_REPEATS: Repeats = { keys: new Map(), files: new Map() };

export function repeatsIn(rows: readonly (readonly RowDiff[])[]): Repeats {
  const all = rows.flat();
  const later = all.filter(({ node, key }) => node.path && key !== node.path);
  if (later.length === 0) return NO_REPEATS;
  const paths = new Set(later.map(({ node }) => node.path!));
  const equal = new Map<string, BoundDiff[]>();
  for (const { node } of all) {
    if (node.path && paths.has(node.path) && !isAbsent(node)) equal.set(node.path, [...equal.get(node.path) ?? [], node]);
  }
  return {
    keys: new Map(later.map(({ path, key }) => [path, key])),
    files: new Map([...equal.values()].flatMap((nodes) => nodes.map((node) => [node, nodes]))),
  };
}

const isNode = (value: unknown): value is { node?: unknown; item?: unknown; children?: unknown } =>
  value !== null && typeof value === 'object';

/** Whether the View's root is a list of files, which fills its panel and has the toolbar. */
export function fillsPanel(view: unknown): boolean {
  if (!isNode(view) || view.node !== 'list') return false;
  let item = view.item;
  if (isNode(item) && item.node === 'section') {
    item = Array.isArray(item.children) && item.children.length === 1 ? (item.children[0] as unknown) : null;
  }
  return isNode(item) && item.node === 'diff';
}

/**
 * The part of a row within one viewport of the screen, in whole chunks, so most scroll events
 * change nothing. Null without a height, and empty for a row further off.
 */
export function nearWindow(top: number, height: number, rowTop: number, rowHeight: number): Near | null {
  if (height <= 0) return null;
  const from = top - height - rowTop;
  const to = top + 2 * height - rowTop;
  if (to <= 0 || from >= rowHeight) return { from: 0, to: 0 };
  const step = CHUNK_ROWS * LINE_HEIGHT;
  return { from: Math.max(0, Math.floor(from / step) * step), to: Math.ceil(to / step) * step };
}

/** How far down `ancestor` the element is laid out. */
export function offsetWithin(element: HTMLElement, ancestor: Element): number {
  let top = 0;
  for (let at: Element | null = element; at instanceof HTMLElement && at !== ancestor; at = at.offsetParent) {
    top += at.offsetTop || 0;
  }
  return top;
}

/** A button of a diff: its clicks and keys reach neither the row nor the View, except Escape and shortcuts. */
export function useControl(press: (event: globalThis.MouseEvent) => void) {
  const latest = useRef(press);
  useLayoutEffect(() => { latest.current = press; });
  return useCallback((button: HTMLButtonElement | null) => {
    if (button === null) return;
    const events = new AbortController();
    const { signal } = events;
    for (const type of ['click', 'dblclick']) {
      button.addEventListener(type, (event) => event.stopPropagation(), { signal });
    }
    button.addEventListener('keydown', (event) => {
      // Shortcuts of the panel and the window are for them, wherever the focus is.
      if (event.key !== 'Escape' && !event.metaKey && !event.ctrlKey) event.stopPropagation();
    }, { signal });
    button.addEventListener('click', (event) => latest.current(event), { signal });
    return () => events.abort();
  }, []);
}

const NONE: readonly number[] = [];

/**
 * The numbers `attribute` gives the elements that hold the selection's two ends inside the host, so
 * they stay mounted while text is selected. What lies between the ends isn't kept.
 */
export function useSelectionEnds(
  host: RefObject<HTMLElement | null>, attribute: string, enabled: boolean,
): readonly number[] {
  const [held, setHeld] = useState(NONE);
  useEffect(() => {
    if (!enabled) return;
    const read = () => {
      const selection = document.getSelection();
      const element = host.current;
      const ends: number[] = [];
      if (selection !== null && element !== null && !selection.isCollapsed) {
        for (const node of [selection.anchorNode, selection.focusNode]) {
          let at = node instanceof Element ? node : node?.parentElement;
          // The outermost match is the host's own; a list inside a row numbers its rows too.
          let found: Element | null = null;
          while (at != null && at !== element) {
            if (at.hasAttribute(attribute)) found = at;
            at = at.parentElement;
          }
          if (at === element && found !== null) ends.push(Number(found.getAttribute(attribute)));
        }
      }
      setHeld((old) => {
        if (ends.length === 0) return old.length === 0 ? old : NONE;
        return old.length === ends.length && old.every((value, i) => value === ends[i]) ? old : ends;
      });
    };
    document.addEventListener('selectionchange', read);
    return () => document.removeEventListener('selectionchange', read);
  }, [host, attribute, enabled]);
  // With nothing to read, such as a folded file, nothing is held.
  return enabled ? held : NONE;
}

/** The rows of a mounted chunk, without the cards between them. */
export const rowsIn = (chunk: Element): HTMLElement[] =>
  ([...chunk.children] as HTMLElement[]).filter((child) => child.dataset.cards === undefined);

/** Which of the file's rows a mounted line is. */
export function shownIndex(line: HTMLElement): number {
  const chunk = line.parentElement!;
  return Number(chunk.dataset.chunk) * CHUNK_ROWS + rowsIn(chunk).indexOf(line);
}

function lineAt(lines: HTMLElement | null, index: number): HTMLElement | undefined {
  const chunk = lines?.querySelector(`:scope > [data-chunk="${Math.floor(index / CHUNK_ROWS)}"]`);
  return chunk == null ? undefined : rowsIn(chunk)[index % CHUNK_ROWS];
}

/** Whether the first Tab from a list's row goes into its file's lines, with no other stop between. */
export function linesAreNext(row: Element, lines: Element): boolean {
  return row.querySelector('button:not([tabindex="-1"]), a[href], summary, input, select, textarea, [tabindex="0"]') === lines;
}

/**
 * Focuses what Tab would, without the browser scrolling to its start. False when it is out of
 * sight: the browser brings it in then.
 */
export function tabTo(target: HTMLElement): boolean {
  const scroller = target.closest('.combine-view__list-scroll');
  if (scroller === null) return false;
  const [box, view] = [target.getBoundingClientRect(), scroller.getBoundingClientRect()];
  if (box.bottom <= view.top || box.top >= view.bottom) return false;
  target.focus({ preventScroll: true });
  return true;
}

/** Focus without the browser's own centring: the line's scroll margins keep it clear of the header. */
function focusLine(line: HTMLElement): void {
  line.focus({ preventScroll: true });
  line.scrollIntoView?.({ block: 'nearest', inline: 'nearest' });
}

/** The first mounted line in sight: below the file's header, or the top of what scrolls it. */
function firstLineInSight(lines: HTMLElement): HTMLElement | undefined {
  const edge = Math.max(...[
    lines.closest('.combine-view__diff')?.querySelector('h3')?.getBoundingClientRect().bottom,
    lines.closest('.combine-view__diff-body[data-own], .combine-view__list-scroll')?.getBoundingClientRect().top,
  ].map((at) => at ?? 0));
  return [...lines.querySelectorAll<HTMLElement>(LINE_ROWS)]
    .find((line) => line.getBoundingClientRect().bottom > edge + 0.5);
}

/** Eight characters of the lines: the sign column is two. */
function eightColumns(lines: HTMLElement): number {
  const sign = lines.querySelector('.combine-view__diff-sign')?.getBoundingClientRect().width;
  return sign ? sign * 4 : 58;
}

/** Whether a display row draws the line. */
const draws = (row: DisplayRow | undefined, line: DiffLine) => row?.type === 'line' && (row.old === line || row.new === line);

/**
 * The keys of a diff's lines, which are focusable but not tab stops. `chunks` must stay mounted:
 * the one with the focused line, and the one with a line about to be focused.
 */
export function useLineKeys({ lines, strip, shown, toRow }: {
  lines: RefObject<HTMLElement | null>;
  strip: RefObject<HTMLElement | null>;
  shown: readonly DisplayRow[];
  /** Takes the focus back from the lines. */
  toRow: () => void;
}) {
  /** The focused line, and the row it was in when focused. */
  const [held, setHeld] = useState<{ line: DiffLine; index: number } | null>(null);
  const [wanted, setWanted] = useState<number | null>(null);
  const holding = useRef<Element | null>(null);
  // The other layout puts the line in another row; a replaced file has it in none.
  const found = held === null ? -1 : shown.findIndex((row) => draws(row, held.line));
  const focused = held === null ? null : found < 0 ? held.index : found;

  useLayoutEffect(() => {
    if (wanted !== null) {
      const line = lineAt(lines.current, wanted);
      setWanted(null);
      if (line) focusLine(line);
      return;
    }
    const element = holding.current;
    if (element === null) return;
    const now = found < 0 ? undefined : lineAt(lines.current, found);
    if (now && now !== element && (document.activeElement === element || document.activeElement === document.body)) {
      // No scrolling: the list is keeping the line being read where it was.
      now.focus({ preventScroll: true });
      return;
    }
    if (element.isConnected) return;
    holding.current = null;
    setHeld(null);
    if (document.activeElement === null || document.activeElement === document.body) toRow();
  });

  const onFocus = (event: FocusEvent<HTMLElement>) => {
    const line = event.target;
    if (!line.matches(LINE_ROWS) || line.parentElement?.dataset.chunk === undefined) return;
    holding.current = line;
    const index = shownIndex(line);
    const row = shown[index];
    if (row?.type !== 'line') return;
    // A row with both sides keeps the one that was focused, for the way back to one column.
    setHeld((old) => ({ line: old !== null && draws(row, old.line) ? old.line : (row.new ?? row.old)!, index }));
  };
  const onBlur = (event: FocusEvent<HTMLElement>) => {
    // An element removed while focused isn't a blur of anyone's.
    if (event.target !== holding.current || !event.target.isConnected) return;
    holding.current = null;
    setHeld(null);
  };

  const onKeyDown = (event: KeyboardEvent<HTMLElement>) => {
    const { key, target, currentTarget } = event;
    if (key === 'Tab' && event.shiftKey && !event.defaultPrevented && !event.ctrlKey && !event.altKey && !event.metaKey) {
      const row = currentTarget.closest<HTMLElement>('li.combine-view__list-item');
      const back = target !== currentTarget ? (target as Element).matches(LINE_ROWS) ? currentTarget : null
        : row !== null && linesAreNext(row, currentTarget) ? row : null;
      if (back !== null && tabTo(back)) {
        event.preventDefault();
        event.stopPropagation();
      }
      return;
    }
    if (event.defaultPrevented || event.ctrlKey || event.altKey || event.shiftKey || event.metaKey
      || event.nativeEvent.isComposing || !(target instanceof HTMLElement) || lines.current === null) return;
    const region = target === currentTarget;
    if (!region && !target.matches(LINE_ROWS)) return;
    const claim = () => {
      event.preventDefault();
      event.stopPropagation();
    };
    if (key === 'ArrowLeft' || key === 'ArrowRight') {
      claim();
      if (strip.current) strip.current.scrollLeft += (key === 'ArrowLeft' ? -1 : 1) * eightColumns(lines.current);
      return;
    }
    if (region) {
      if (key !== 'ArrowDown' && key !== 'ArrowUp') return;
      claim();
      const line = firstLineInSight(lines.current);
      if (line) focusLine(line);
      return;
    }
    if (key === 'Escape') {
      claim();
      toRow();
      return;
    }
    const step = key === 'ArrowDown' || key === 'Home' ? 1 : key === 'ArrowUp' || key === 'End' ? -1 : 0;
    if (step === 0 || focused === null) return;
    claim();
    let at = key === 'Home' ? 0 : key === 'End' ? shown.length - 1 : focused + step;
    while (at >= 0 && at < shown.length && shown[at]!.type !== 'line') at += step;
    if (at < 0 || at >= shown.length) return;
    const line = lineAt(lines.current, at);
    if (line) focusLine(line);
    else setWanted(at);
  };

  const chunks = [focused, wanted].flatMap((at) => (at === null ? [] : [Math.floor(at / CHUNK_ROWS)]));
  return { chunks, onKeyDown, onFocus, onBlur };
}

export const CHEVRON_FOLDED = 'M5 3.5L8.5 7 5 10.5';
export const CHEVRON_OPEN = 'M3.5 5L7 8.5 10.5 5';
const TREE = 'M1.5 2.5h5M4.5 7h8M4.5 11.5h8M2 2.5v9M2 7h2.5M2 11.5h2.5';
const NOT_VIEWED = 'M7 7h.01M7 5.5a1.5 1.5 0 1 1 0 3a1.5 1.5 0 1 1 0-3';
const VIEWED = 'M2.5 7.5L5.5 10.5 11.5 4';
const WRAP = 'M1.5 3h11M1.5 7h8.5a2 2 0 0 1 0 4H7.5M9 9.5L7.5 11 9 12.5';
const FOLD_ALL = 'M1.5 7h11M4.5 1.75L7 4.25l2.5-2.5M4.5 12.25L7 9.75l2.5 2.5';
const UNFOLD_ALL = 'M1.5 7h11M4.5 4.25L7 1.75l2.5 2.5M4.5 9.75L7 12.25l2.5-2.5';

export function DiffIcon({ d }: { d: string }) {
  return (
    <svg width="14" height="14" viewBox="0 0 14 14" fill="none" stroke="currentColor" strokeWidth="1.5"
      strokeLinecap="round" strokeLinejoin="round" aria-hidden="true" focusable="false">
      <path d={d} />
    </svg>
  );
}

/** A dot for a file not viewed, a tick for one that is. */
export const ViewedIcon = ({ viewed }: { viewed: boolean }) => <DiffIcon d={viewed ? VIEWED : NOT_VIEWED} />;

const COMMENT = 'M2.5 2.5h9a1 1 0 0 1 1 1v5a1 1 0 0 1-1 1H6L3 12V9.5h-.5a1 1 0 0 1-1-1v-5a1 1 0 0 1 1-1Z';

/** How many comments a file has, with a mark when one waits for the user's answer. */
export const CommentCount = ({ count, waiting }: { count: number; waiting: boolean }) => (
  <span className="combine-view__diff-commented" data-waiting={waiting ? 'true' : undefined}
    title={`${count} ${count === 1 ? 'comment' : 'comments'}${waiting ? ', one waits for your answer' : ''}`}>
    <DiffIcon d={COMMENT} />
    {waiting ? `${count}?` : count}
  </span>
);

const REVIEWER = 'M7 6.5a2.25 2.25 0 1 0 0-4.5 2.25 2.25 0 0 0 0 4.5ZM2.5 12.25c0-2.4 1.9-3.5 4.5-3.5s4.5 1.1 4.5 3.5';

/** How many of its reviewers' threads a file has open. */
export const ReviewCount = ({ open }: { open: number }) => (
  <span className="combine-view__diff-reviewed" title={`${open} open review ${open === 1 ? 'thread' : 'threads'}`}>
    <DiffIcon d={REVIEWER} />
    {open}
  </span>
);

/** The numbers of a diff's review threads, on the button that hides them. */
function ReviewsTool({ reviews, hidden, onToggle }: { reviews: Reviews; hidden: boolean; onToggle: () => void }) {
  const { open, loaded, total, partial, url } = reviews;
  const some = loaded < total;
  const text = some ? `${loaded} of ${total} loaded`
    : partial ? `${open} open in the files loaded` : `${open} open of ${total}`;
  return (
    <>
      <button type="button" className="combine-view__diff-reviews" aria-pressed={!hidden}
        title={hidden ? 'Show the reviewers’ comments' : 'Hide the reviewers’ comments'} onClick={onToggle}>
        <DiffIcon d={REVIEWER} />
        <span><span className="combine-view__diff-reviews-word">Reviews </span>{text}</span>
      </button>
      {some && url !== undefined && (
        <a role="link" tabIndex={0} title="See all of them in the browser" {...{ [OPEN_URL_ATTRIBUTE]: url }}>See all</a>
      )}
    </>
  );
}

/** The line above a list that fills its panel. The panel's status, if it has one, sits on it. */
export function DiffToolbar({ path, count, open, wrap, tree, reviews, reviewsHidden, onReviews, onTree, onWrap, onFoldAll }: {
  path: string;
  count: number;
  /** A file is open, so the button folds. */
  open: boolean;
  wrap: boolean;
  /** Whether the tree of files is shown; undefined where there is none to show. */
  tree: boolean | undefined;
  /** Undefined where there are no review threads. */
  reviews: Reviews | undefined;
  reviewsHidden: boolean;
  onReviews(): void;
  onTree(): void;
  onWrap(): void;
  /** Undefined where no file can be folded. */
  onFoldAll: (() => void) | undefined;
}) {
  const context = useContext(ViewSitesContext);
  const status = context?.root === path ? context.sites.status : undefined;
  const slot = useRef<HTMLSpanElement>(null);
  useLayoutEffect(() => {
    if (slot.current !== null) return status?.attach(slot.current);
  }, [status]);
  const label = open ? 'Fold all files' : 'Unfold all files';
  return (
    <div className="combine-view__diff-toolbar">
      {tree !== undefined && (
        <button type="button" className="combine-view__diff-tool" aria-label="Changed files" aria-pressed={tree}
          title={tree ? 'Hide the changed files' : 'Show the changed files'} onClick={(event) => {
            // WebKit gives a pressed button no focus, and the tree may be about to take its own away.
            event.currentTarget.focus({ preventScroll: true });
            onTree();
          }}>
          <DiffIcon d={TREE} />
        </button>
      )}
      <span className="combine-view__diff-tally">
        <span className="combine-view__diff-count">{count === 1 ? '1 file' : `${count} files`}</span>
        <span className="combine-view__diff-status" ref={slot} data-loaded-copy="More files can be loaded." />
      </span>
      {reviews !== undefined && <ReviewsTool reviews={reviews} hidden={reviewsHidden} onToggle={onReviews} />}
      <button type="button" className="combine-view__diff-tool" aria-label="Wrap long lines" aria-pressed={wrap}
        title={wrap ? 'Scroll long lines sideways' : 'Wrap long lines'} onClick={onWrap}>
        <DiffIcon d={WRAP} />
      </button>
      {onFoldAll !== undefined && (
        <button type="button" className="combine-view__diff-tool" aria-label={label} title={label} onClick={onFoldAll}>
          <DiffIcon d={open ? FOLD_ALL : UNFOLD_ALL} />
        </button>
      )}
    </div>
  );
}
