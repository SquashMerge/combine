/**
 * One file of a diff: a header, and the lines near the viewport. Numbers and signs are drawn by
 * CSS from attributes, so the text of a diff is only its code.
 */
import { Fragment, memo, useCallback, useContext, useLayoutEffect, useMemo, useRef, useState } from 'react';
import type { CSSProperties, MouseEvent, ReactElement, ReactNode } from 'react';
import { flushSync } from 'react-dom';
import { loadDiffColour } from '../lazy';
import type { Colourer, Colours, Run } from '../markdown/diffColour';
import type { BoundDiff } from './binder';
import { cardKey, cardsHeight, commentsLabel, DiffCommentsContext } from './diffComments';
import type { DiffRange, PlacedCard } from './diffComments';
import { DiffComment } from './DiffComment';
import { BrowserLink, ReviewThread } from './ReviewThread';
import { inOrder, leftOut, openThreads, placedHeight, placeThreads, reviewsLabel, threadKey, threadsLabel } from './reviewThreads';
import type { PlacedThread } from './reviewThreads';
import { OPEN_URL_ATTRIBUTE } from '../links';
import { useDiffCopy } from './diffCopy';
import {
  absentText, BINARY_NOTE, CHEVRON_FOLDED, CHEVRON_OPEN, columnsAt, CommentCount, countsOf, DiffIcon, DiffRowContext, fileLabel, isAbsent, isRename, isUnsent, isViewed, LINE_HEIGHT, lineIndex, nearWindow, NO_FOLDS, patchLabel,
  offsetWithin, openSteps, parsedFile, rowsOf, sizeOf, UNSENT_NOTE, useControl, useLineKeys, useSelectionEnds, ReviewCount, ViewedIcon,
} from './diffList';
import type { DiffFolds } from './diffList';
import { usePicking } from './diffPick';
import { CHUNK_ROWS, displayRows, parseDiff, STEP_ROWS } from './diffModel';
import type { Columns, DiffFile, DiffLine, DisplayRow, LineRow, Side } from './diffModel';
import { wordMarks } from './diffWords';
import type { Mark, WordMarks } from './diffWords';
import './diff.css';

const FOLD_HEIGHT = 24;
/** The advance of the 12px mono face, for what is sized before it is laid out. */
const CHARACTER = 7.2;
const LABEL_LENGTH = 300;
const WIDE_CHARACTER =
  /[\u1100-\u115f\u2e80-\ua4cf\uac00-\ud7a3\uf900-\ufaff\ufe30-\ufe4f\uff00-\uff60\uffe0-\uffe6\u{1f300}-\u{1f64f}\u{1f900}-\u{1f9ff}\u{20000}-\u{3fffd}]/u;

/** The columns a line takes: a tab up to four, a wide character two. */
function columnsOf(text: string): number {
  let columns = 0;
  for (const character of text) {
    if (character === '\t') columns += 4 - (columns % 4);
    else columns += WIDE_CHARACTER.test(character) ? 2 : 1;
  }
  return columns;
}

/** Drops whole middle directories until the path fits, and never cuts the file's name. */
function shortPath(path: string, columns: number): string {
  if (columnsOf(path) <= columns) return path;
  const parts = path.split('/');
  if (parts.length < 3) return path;
  const [first, ...rest] = parts;
  for (let from = 1; from < rest.length; from += 1) {
    const short = `${first}/…/${rest.slice(from).join('/')}`;
    if (columnsOf(short) <= columns) return short;
  }
  return `…/${parts[parts.length - 1]}`;
}

const rowHeight = (row: DisplayRow): number => (row.type === 'fold' ? FOLD_HEIGHT : LINE_HEIGHT);

/** What a row's code cells hold: both sides of a pair in two columns. */
const rowTexts = (row: DisplayRow): string[] =>
  row.type === 'line' ? [row.old?.text ?? '', row.new?.text ?? ''] : row.type === 'plain' ? [row.text] : [];

function lineLabel(row: LineRow): string {
  const line = row.new ?? row.old;
  const chip = row.chip === null ? '' : `, ${row.chip}`;
  const room = LABEL_LENGTH - chip.length;
  if (row.kind === 'changed' && row.old && row.new) {
    const half = Math.floor(room / 2);
    const before = `Changed, old line ${row.old.n}: ${row.old.text}`.slice(0, half);
    return `${before}, ${`new line ${row.new.n}: ${row.new.text}`.slice(0, half - 2)}${chip}`;
  }
  const side = row.old && row.new ? '' : row.old ? 'old ' : 'new ';
  const what = row.kind === 'added' ? 'Added, line'
    : row.kind === 'removed' ? 'Removed, line'
    : row.kind === 'changed' ? `Changed, ${side}line`
    : 'Line';
  return `${`${what} ${line?.n}: ${line?.text}`.slice(0, room)}${chip}`;
}

function sign(row: LineRow): string | undefined {
  if (row.kind === 'added') return '+';
  if (row.kind === 'removed') return '−';
  if (row.kind === 'changed') return row.old ? '~−' : '~+';
  return undefined;
}

function foldText(skipped: number | null, heading: string): { label: string; name: string } {
  const lines = skipped === null ? null : `${skipped.toLocaleString('en-US')} unchanged ${skipped === 1 ? 'line' : 'lines'}`;
  return {
    label: [lines, heading].filter(Boolean).join(' · '),
    name: [`${lines ?? 'Unchanged lines'} not shown`, heading && `in ${heading}`].filter(Boolean).join(', ')
      .slice(0, LABEL_LENGTH),
  };
}

/** By the old line, which every row of a pair shares. */
const marked = new WeakMap<DiffLine, WordMarks>();
const NO_MARKS: readonly Mark[] = [];

function marksOf(row: LineRow, side: Side): readonly Mark[] {
  if (row.pair === null) return NO_MARKS;
  let marks = marked.get(row.pair.old);
  if (marks === undefined) {
    marks = wordMarks(row.pair.old.text, row.pair.new.text);
    marked.set(row.pair.old, marks);
  }
  return marks[side];
}

/** A line's text, cut where its colour or its marks change. Plain text stays one string. */
function code(line: DiffLine, marks: readonly Mark[], runs: readonly Run[] | undefined): ReactNode {
  if (marks.length === 0 && (runs === undefined || runs.every((run) => run.classes === ''))) return line.text;
  const parts: ReactElement[] = [];
  let from = 0;
  let mark = 0;
  for (const run of runs ?? [{ text: line.text, classes: '' }]) {
    const end = from + run.text.length;
    for (let at = from; at < end;) {
      while (mark < marks.length && marks[mark]!.end <= at) mark += 1;
      const next = marks[mark];
      const inside = next !== undefined && next.start <= at;
      const to = next === undefined ? end : Math.min(end, inside ? next.end : next.start);
      const classes = [inside ? 'combine-view__diff-mark' : '', run.classes].filter(Boolean).join(' ');
      parts.push(<span key={at} className={classes || undefined}>{line.text.slice(at, to)}</span>);
      at = to;
    }
    from = end;
  }
  return parts;
}

/** What a line's number says and does where it picks the line. It is no tab stop: C is the keys' way. */
const control = (line: DiffLine | null, side: Side) => (line === null ? { 'aria-hidden': 'true' as const }
  : { role: 'button', 'aria-label': `Comment on ${side} line ${line.n}` });

/** One side of a two-column line, or its filler: code, sign and number, outward from the code. */
function cells(row: LineRow, side: Side, colours: Colours | undefined, pickable: boolean, picked: Side | undefined): ReactElement[] {
  const line = row[side];
  const filler = line === null ? true : undefined;
  const cell = (
    <span key={`${side}-code`} className="combine-view__diff-code" data-side={side} data-filler={filler}>
      <span className="combine-view__diff-text">{line && code(line, marksOf(row, side), colours?.get(line))}</span>
    </span>
  );
  const mark = !line || row.kind === 'context' ? undefined
    : row.kind === 'changed' ? '~' : side === 'old' ? '−' : '+';
  const signCell = <span key={`${side}-sign`} className="combine-view__diff-sign" data-side={side}
    data-filler={filler} data-s={mark} data-picked={picked === side ? 'true' : undefined} aria-hidden="true" />;
  const number = <span key={`${side}-num`} className="combine-view__diff-num" data-side={side} data-filler={filler}
    data-n={line?.n ?? undefined} data-picked={picked === side ? 'true' : undefined}
    {...(pickable ? control(line, side) : { 'aria-hidden': 'true' as const })} />;
  return side === 'old' ? [cell, signCell, number] : [number, signCell, cell];
}

function Row({ row, columns, first, colours, pickable = false, picked, comments = 0, threads = 0 }: {
  row: DisplayRow;
  columns: Columns;
  first: boolean;
  colours?: Colours | undefined;
  pickable?: boolean;
  /** The side of this line that is picked. */
  picked?: Side | undefined;
  /** How many comments are under the line. */
  comments?: number;
  /** How many of the reviewers' threads are. */
  threads?: number;
}): ReactElement {
  switch (row.type) {
    case 'line':
    case 'plain': {
      const line = row.type === 'line' ? row : null;
      const drawn = line === null ? null : line.new ?? line.old;
      /** The side a press on a number takes in one column. */
      const main: Side = line?.new ? 'new' : 'old';
      const number = (side: Side) => (
        <span className="combine-view__diff-num" data-n={line?.[side]?.n ?? undefined} data-picked={picked === side ? 'true' : undefined}
          {...(pickable && line !== null && side === main ? control(line[side], side) : { 'aria-hidden': 'true' as const })} />
      );
      const under = [threadsLabel(threads), commentsLabel(comments)].filter(Boolean).join(', ');
      const state = picked === undefined ? '' : line?.old && line.new ? `, ${picked} line selected` : ', selected';
      return (
        <div
          className="combine-view__diff-row"
          role={line ? 'group' : undefined}
          tabIndex={line ? -1 : undefined}
          aria-label={line ? `${lineLabel(line)}${under === '' ? '' : `, ${under}`}${state}` : undefined}
          data-kind={line ? line.kind : 'plain'}
          data-old-line={line?.old?.n ?? undefined}
          data-new-line={line?.new?.n ?? undefined}
          data-section={row.section === 0 ? undefined : row.section}
          data-first={first ? 'true' : undefined}
          // The room the chip takes: its text in the lines' font, and 16px of padding and margin.
          style={line?.chip == null ? undefined : { '--chip': `calc(${line.chip.length}ch + 16px)` } as CSSProperties}
        >
          {columns === 'two' ? (line ? (['old', 'new'] as const).flatMap((side) => cells(line, side, colours, pickable, picked)) : (
            <span className="combine-view__diff-code"><span className="combine-view__diff-text">{rowTexts(row)[0]}</span></span>
          )) : (
          <>
          {number('old')}
          {number('new')}
          <span className="combine-view__diff-sign" data-s={line ? sign(line) : undefined}
            data-picked={picked === undefined ? undefined : 'true'} aria-hidden="true" />
          <span className="combine-view__diff-code">
            <span className="combine-view__diff-text">
              {line && drawn ? code(drawn, marksOf(line, line.new ? 'new' : 'old'), colours?.get(drawn)) : rowTexts(row)[0]}
            </span>
          </span>
          </>
          )}
          {line?.chip != null && <span className="combine-view__diff-chip" aria-hidden="true">{line.chip}</span>}
        </div>
      );
    }
    case 'fold': {
      const { label, name } = foldText(row.skipped, row.heading);
      return (
        <div className="combine-view__diff-fold" role="group" aria-label={name}>
          <span className="combine-view__diff-fold-label">{label}</span>
        </div>
      );
    }
    case 'note':
      return (
        <div className="combine-view__diff-note">
          <span data-side={columns === 'two' ? row.side ?? undefined : undefined}>{row.text}</span>
          {columns === 'two' && row.side !== null && (
            <span className="combine-view__diff-filler" data-side={row.side === 'old' ? 'new' : 'old'} aria-hidden="true" />
          )}
        </div>
      );
    case 'cut':
      return <div className="combine-view__diff-cut"><span>{row.text}</span></div>;
  }
}

interface Chunk {
  rows: DisplayRow[];
  top: number;
  height: number;
}

function chunksOf(rows: DisplayRow[]): Chunk[] {
  const chunks: Chunk[] = [];
  let top = 0;
  for (let from = 0; from < rows.length; from += CHUNK_ROWS) {
    const part = rows.slice(from, from + CHUNK_ROWS);
    const height = part.reduce((sum, row) => sum + rowHeight(row), 0);
    chunks.push({ rows: part, top, height });
    top += height;
  }
  return chunks;
}

/** The cards of a chunk, by the place of their row in it. */
interface ChunkCards {
  key: string;
  height: number;
  rows: ReadonlyMap<number, UnderLine>;
}

/** What is under one line: the reviewers' threads, then the user's own comments. */
interface UnderLine {
  threads: readonly PlacedThread[];
  cards: readonly PlacedCard[];
}

/** The cards by chunk, each under the last line it is on. One on a line past `count` isn't drawn. */
function cardsByChunk(
  rows: readonly DisplayRow[], threads: readonly PlacedThread[], cards: readonly PlacedCard[],
): ReadonlyMap<number, ChunkCards> {
  const at = new Map<number, Map<number, { threads: PlacedThread[]; cards: PlacedCard[] }>>();
  const under = ({ side, section, end }: PlacedThread | PlacedCard) => {
    const index = lineIndex(rows, { id: '', side, n: end, section, offset: 0 });
    if (index < 0) return undefined;
    const chunk = Math.floor(index / CHUNK_ROWS);
    const inside = at.get(chunk) ?? new Map<number, { threads: PlacedThread[]; cards: PlacedCard[] }>();
    const line = inside.get(index % CHUNK_ROWS) ?? { threads: [], cards: [] };
    at.set(chunk, inside.set(index % CHUNK_ROWS, line));
    return line;
  };
  for (const thread of threads) under(thread)?.threads.push(thread);
  for (const card of cards) under(card)?.cards.push(card);
  return new Map([...at].map(([chunk, inside]) => {
    const all = [...inside.values()];
    return [chunk, {
      key: all.map((line) => [...line.threads.map(threadKey), ...line.cards.map(cardKey)].join()).join(';'),
      height: all.reduce((sum, line) => sum + placedHeight(line.threads) + cardsHeight(line.cards), 0),
      rows: inside,
    }];
  }));
}

const NO_CARDS: readonly PlacedCard[] = [];
const NO_THREADS: readonly PlacedThread[] = [];
const NO_CHUNKS: ReadonlyMap<number, ChunkCards> = new Map();

const kindOf = (row: DisplayRow | undefined): string | undefined => (row?.type === 'line' ? row.kind : undefined);

interface ChunkProps {
  rows: DisplayRow[];
  index: number;
  columns: Columns;
  /** The kind of the row above the chunk, which says whether a run starts at its first. */
  before: string | undefined;
  colours: Colours | undefined;
  /** The numbers pick their lines. */
  pickable: boolean;
  /** The picked range, cut to the chunk's own lines. */
  picked: DiffRange | null;
  cards: ChunkCards | undefined;
  /** Not compared: the rows are of it, and others where it is another. */
  node: BoundDiff;
}

/** The part of the range that is in these rows. */
function pickedIn(rows: readonly DisplayRow[], range: DiffRange | null): DiffRange | null {
  if (range === null) return null;
  const inside = rows.flatMap((row) => (row.type === 'line' && row.section === range.section ? [row[range.side]?.n ?? 0] : []))
    .filter((n) => n >= range.start && n <= range.end);
  return inside.length === 0 ? null : { ...range, start: inside[0]!, end: inside.at(-1)! };
}

/** Colour arrives a side at a time, so only a chunk whose own lines got some is drawn again. */
function sameChunk(before: ChunkProps, after: ChunkProps): boolean {
  const same = (line: DiffLine | null) => line === null || before.colours?.get(line) === after.colours?.get(line);
  return before.rows === after.rows && before.index === after.index && before.columns === after.columns
    && before.before === after.before && before.pickable === after.pickable && before.picked?.side === after.picked?.side
    && before.picked?.section === after.picked?.section && before.picked?.start === after.picked?.start
    && before.picked?.end === after.picked?.end && before.cards?.key === after.cards?.key && (before.colours === after.colours
      || after.rows.every((row) => row.type !== 'line' || (same(row.old) && same(row.new))));
}

const ChunkRows = memo(function ChunkRows({ rows, index, columns, before, colours, pickable, picked, cards, node }: ChunkProps) {
  const sideOf = (row: DisplayRow): Side | undefined => {
    const n = picked !== null && row.type === 'line' && row.section === picked.section ? row[picked.side]?.n : undefined;
    return n != null && n >= picked!.start && n <= picked!.end ? picked!.side : undefined;
  };
  return (
    <div className="combine-view__diff-chunk" data-chunk={index}>
      {/* By position: a custom record's patch can repeat an address. */}
      {rows.map((row, at) => {
        const under = cards?.rows.get(at);
        const drawn = (
          <Row key={at} row={row} columns={columns} colours={colours} pickable={pickable} picked={sideOf(row)}
            comments={under?.cards.length} threads={under?.threads.length} first={kindOf(row) !== (at === 0 ? before : kindOf(rows[at - 1]))} />
        );
        return under === undefined ? drawn : (
          <Fragment key={at}>
            {drawn}
            {/* No row: what counts a chunk's rows skips it. */}
            <div className="combine-view__diff-comments" data-cards="">
              {inOrder(under.threads, under.cards).flat().map((each) => ('card' in each ? <DiffComment key={each.card.id} placed={each} />
                : <ReviewThread key={`review:${each.thread.id}`} thread={each.thread} node={node} section={each.section} />))}
            </div>
          </Fragment>
        );
      })}
    </div>
  );
}, sameChunk);

/** Kept once loaded, so a refreshed file's remembered colours are on its first paint. */
let colouring: typeof import('../markdown/diffColour').colourFile | undefined;

/**
 * The colours of a file's lines, as they arrive, for the lines `wanted` gives after each draw. None
 * is put on while the lines are pressed or hold a selection, which new text nodes would drop.
 */
function useColours(
  file: DiffFile | null, path: string | undefined, oldPath: string | undefined,
  lines: { current: HTMLDivElement | null }, wanted: () => DiffLine[],
): Colours | undefined {
  // Keyed by line, so what a replaced file left here matches none of the new one's.
  const [shown, setShown] = useState<Colours>();
  const colourer = useRef<Colourer | undefined>(undefined);
  const latest = useRef(wanted);
  useLayoutEffect(() => {
    latest.current = wanted;
    colourer.current?.near(wanted());
  });
  useLayoutEffect(() => {
    if (file === null || !path) return;
    let stopped = false;
    let waiting: Colours | undefined;
    let pressed = false;
    const put = () => {
      const element = lines.current;
      const selection = document.getSelection();
      if (waiting === undefined || pressed || (element !== null && selection !== null && !selection.isCollapsed
        && selection.rangeCount > 0 && selection.getRangeAt(0).intersectsNode(element))) return;
      setShown(waiting);
      waiting = undefined;
    };
    const press = (event: Event) => {
      pressed = event.target instanceof Node && lines.current?.contains(event.target) === true;
    };
    const release = () => {
      pressed = false;
      put();
    };
    document.addEventListener('mousedown', press, true);
    document.addEventListener('mouseup', release, true);
    document.addEventListener('selectionchange', put);
    const start = (colourFile: NonNullable<typeof colouring>) => {
      const started = colourFile(file, { old: oldPath || path, new: path }, (colours) => {
        waiting = colours;
        put();
      });
      colourer.current = started;
      started.near(latest.current());
    };
    if (colouring !== undefined) start(colouring);
    else {
      loadDiffColour().then(({ colourFile }) => {
        colouring = colourFile;
        if (!stopped) start(colourFile);
      }, () => {
        // Without the highlighter the diff stays plain.
      });
    }
    return () => {
      stopped = true;
      colourer.current?.stop();
      colourer.current = undefined;
      document.removeEventListener('mousedown', press, true);
      document.removeEventListener('mouseup', release, true);
      document.removeEventListener('selectionchange', put);
    };
  }, [file, path, oldPath, lines]);
  return shown;
}

export const ViewDiff = memo(function ViewDiff({ node, path: at }: { node: BoundDiff; path: string }) {
  const listed = useContext(DiffRowContext);
  const root = useRef<HTMLDivElement>(null);
  const body = useRef<HTMLDivElement>(null);
  const lines = useRef<HTMLDivElement | null>(null);
  const strip = useRef<HTMLDivElement>(null);
  const [own, setOwn] = useState<DiffFolds>(NO_FOLDS);
  const key = listed?.repeats.keys.get(at) ?? (node.path || at);
  const steps = openSteps(listed?.folds ?? own, key, node);
  const folded = steps === 0;

  /** Where the body starts in its row, the region a diff outside a list scrolls, and its own width. */
  const [box, setBox] = useState({ bodyTop: 0, width: 0, top: 0, height: 0 });
  const alone = listed === undefined;
  const width = listed?.width ?? box.width;
  const columns = columnsAt(width);
  const two = columns === 'two';
  const wrap = listed?.wrap === true;
  const reading = listed?.reading.current;
  const read = reading?.key === key ? reading : null;
  const measure = useCallback(() => {
    const element = root.current;
    if (element === null) return;
    const region = body.current;
    const row = element.closest('li.combine-view__list-item');
    setBox((old) => {
      const next = {
        bodyTop: row !== null && region !== null ? offsetWithin(region, row) : old.bodyTop,
        width: element.offsetWidth || element.clientWidth,
        top: alone ? region?.scrollTop ?? 0 : 0,
        height: alone ? region?.clientHeight ?? 0 : 0,
      };
      return next.bodyTop === old.bodyTop && next.width === old.width && next.top === old.top
        && next.height === old.height ? old : next;
    });
  }, [alone]);
  useLayoutEffect(measure);
  useLayoutEffect(() => {
    if (typeof ResizeObserver === 'undefined') return;
    const resize = new ResizeObserver(measure);
    if (root.current !== null) resize.observe(root.current);
    if (alone && body.current !== null) resize.observe(body.current);
    return () => resize.disconnect();
  }, [measure, folded, alone]);

  const bodyTop = listed === undefined ? 0 : box.bodyTop;
  const near = listed === undefined ? nearWindow(box.top, box.height, 0, Infinity) : listed.near;
  const estimate = LINE_HEIGHT * Math.max(1, Math.min(sizeOf(node).lines, steps * STEP_ROWS));
  // Nothing is parsed until the file first comes near the viewport.
  const entered = useRef(false);
  if (!folded && near !== null && near.to > near.from && near.to > bodyTop) entered.current ||= near.from < bodyTop + estimate;
  const wanted = listed?.refocus?.file === key ? listed.refocus.line : undefined;
  if (!folded && (read !== null || wanted !== undefined)) entered.current = true;
  const parse = entered.current && !folded && node.patch !== '';
  const file = useMemo(() => (parse ? parsedFile(node) : null), [parse, node]);
  const rows = useMemo(
    () => (file === null ? null : rowsOf(file, node.binary === true, columns)), [file, node.binary, columns],
  );
  const count = rows === null ? 0 : Math.min(rows.length, steps * STEP_ROWS);
  const shown = useMemo(() => rows?.slice(0, count) ?? null, [rows, count]);
  const parts = useMemo(() => (shown === null ? [] : chunksOf(shown)), [shown]);
  const cards = folded ? undefined : listed?.cards;
  const placed = cards?.placed ?? NO_CARDS;
  const absent = isAbsent(node);
  const unsent = isUnsent(node);
  // A file that has no lines to come near has its threads at once.
  const threads = !folded && listed?.reviewsHidden !== true && node.threads !== undefined && (file !== null || node.patch === '')
    ? placeThreads(node) : null;
  const reviewed = threads?.placed ?? NO_THREADS;
  const under = useMemo(() => (shown === null || placed.length + reviewed.length === 0 ? NO_CHUNKS
    : cardsByChunk(shown, reviewed, placed)), [shown, placed, reviewed]);
  // Wrapped lines and cards take what they take: a mounted chunk is measured, any other counts one
  // line a row and a usual card's height.
  const [sizes, setSizes] = useState<{
    of: unknown; width: number; wrap: boolean; heights: ReadonlyMap<number, { height: number; cards: string }>;
  }>({ of: null, width: 0, wrap: false, heights: new Map() });
  const heights = sizes.of === rows && sizes.width === width && sizes.wrap === wrap ? sizes.heights : undefined;
  const cardsOf = (index: number) => under.get(index)?.key ?? '';
  const varies = (index: number) => wrap || under.has(index);
  let below = 0;
  const chunks = !wrap && under.size === 0 ? parts : parts.map((part, index) => {
    const known = varies(index) ? heights?.get(index) : undefined;
    const chunk = { ...part, top: below,
      height: known?.cards === cardsOf(index) ? known.height : part.height + (under.get(index)?.height ?? 0) };
    below += chunk.height;
    return chunk;
  });
  const measureChunks = () => {
    if (!wrap && under.size === 0) return;
    let next: Map<number, { height: number; cards: string }> | undefined;
    for (const element of lines.current?.querySelectorAll<HTMLElement>('.combine-view__diff-chunk') ?? []) {
      const index = Number(element.dataset.chunk);
      if (!varies(index)) continue;
      const { height } = element.getBoundingClientRect();
      const known = heights?.get(index);
      if (height > 0 && (known?.height !== height || known.cards !== cardsOf(index))) {
        (next ??= new Map(heights)).set(index, { height, cards: cardsOf(index) });
      }
    }
    if (next !== undefined) setSizes({ of: rows, width, wrap, heights: next });
  };
  useLayoutEffect(measureChunks);
  // A card that gets another button may get another line, and draws nothing here.
  const remeasure = useRef(measureChunks);
  useLayoutEffect(() => { remeasure.current = measureChunks; });
  const carded = under.size > 0;
  useLayoutEffect(() => {
    if (!carded || lines.current === null || typeof ResizeObserver === 'undefined') return;
    // At once, so the line being read is put back before a card of another height is painted.
    const resize = new ResizeObserver(() => flushSync(() => remeasure.current()));
    resize.observe(lines.current);
    return () => resize.disconnect();
  }, [carded]);
  const held = useSelectionEnds(lines, 'data-chunk', !folded);
  useDiffCopy(root, node, count);
  const offered = useContext(DiffCommentsContext);
  // Only in a list that fills its panel, and for a file with a path to name.
  const comments = listed?.toggleViewed !== undefined && node.path ? offered : undefined;
  const pickable = comments?.pick !== undefined;
  const { marked: picked, listen: listenToPicks, onKeyDown: pickByKey } = usePicking({
    node, equals: listed?.repeats.files.get(node), file, rows, comments,
  });
  // Filled in below, once the mounted chunks are known.
  const mounts: Chunk[] = [];
  const colours = useColours(folded ? null : file, node.path, node.old_path, lines, () => {
    const middle = near === null ? 0 : (near.from + near.to) / 2 - bodyTop;
    const away = (chunk: Chunk) => Math.abs(chunk.top + chunk.height / 2 - middle);
    return [...mounts].sort((a, b) => away(a) - away(b)).flatMap((chunk) => chunk.rows)
      .flatMap((row) => (row.type === 'line' ? [row.old, row.new].filter((line) => line !== null) : []));
  });
  const keys = useLineKeys({
    lines, strip, shown: shown ?? [],
    // Outside a list the diff has no row, so its own box takes the focus back.
    toRow: () => (alone ? body.current?.focus({ preventScroll: true }) : focusRow()),
  });
  const readAt = read !== null && shown !== null ? lineIndex(shown, read) : -1;
  const wantedAt = wanted !== undefined && shown !== null && file?.id === wanted.id ? lineIndex(shown, wanted) : -1;
  const wantedChunk = wantedAt < 0 ? -1 : Math.floor(wantedAt / CHUNK_ROWS);
  const readChunk = readAt < 0 ? -1 : Math.floor(readAt / CHUNK_ROWS);

  const content: ReactElement[] = [];
  let gap = 0;
  chunks.forEach((chunk, index) => {
    const mounted = index === readChunk || index === wantedChunk || keys.chunks.includes(index) || held.includes(index) || (near !== null && near.to > near.from
      && chunk.top < near.to - bodyTop && chunk.top + chunk.height > near.from - bodyTop);
    if (!mounted) {
      gap += chunk.height;
      return;
    }
    mounts.push(chunk);
    if (gap > 0) content.push(<div key={`gap-${index}`} style={{ height: gap }} />);
    gap = 0;
    content.push(<ChunkRows key={index} index={index} rows={chunk.rows} columns={columns} colours={colours}
      pickable={pickable} picked={pickedIn(chunk.rows, picked)} cards={under.get(index)} node={node} before={kindOf(shown?.[index * CHUNK_ROWS - 1])} />);
  });
  if (gap > 0) content.push(<div key="gap-end" style={{ height: gap }} />);
  const left = rows === null ? 0 : rows.length - count;

  // The longest line by its columns, raised by what has been measured of the mounted ones.
  // A chip takes room from the line that draws it, about three columns more than its text.
  const longest = useMemo(() => shown?.reduce((most, row) => {
    const chip = row.type === 'line' && row.chip !== null ? row.chip.length + 3 : 0;
    // Its line is the new one.
    return rowTexts(row).reduce((longer, text) => Math.max(longer, columnsOf(text)),
      Math.max(most, chip === 0 || row.type !== 'line' ? 0 : columnsOf(row.new?.text ?? '') + chip));
  }, 0) ?? 0, [shown]);
  // The widest mounted line seen of these rows.
  const [measured, setMeasured] = useState<{ rows: DisplayRow[] | null; width: number }>({ rows: null, width: 0 });
  const widest = measured.rows === rows ? measured.width : 0;
  const digits = file?.digits ?? 1;
  // The list's width counts its scrollbar; the lines have the file's own.
  const room1 = (box.width || width) - 2 * (digits * CHARACTER + 8);
  const visible = two ? (room1 - 4 * CHARACTER) / 2 - 8 : room1 - 2 * CHARACTER - 8;
  const overflow = !wrap && width > 0 && shown !== null
    ? Math.max(0, Math.ceil(Math.max(longest * CHARACTER, widest) + 8 - visible)) : 0;

  const scrolled = useCallback(() => {
    const offset = strip.current?.scrollLeft ?? 0;
    root.current?.style.setProperty('--diff-x', `${-offset}px`);
    listed?.sideways.set(key, offset);
  }, [listed?.sideways, key]);
  useLayoutEffect(() => {
    let seen = 0;
    for (const text of lines.current?.querySelectorAll<HTMLElement>('.combine-view__diff-text') ?? []) {
      seen = Math.max(seen, text.scrollWidth);
    }
    for (const chip of lines.current?.querySelectorAll<HTMLElement>('.combine-view__diff-chip') ?? []) {
      const text = chip.parentElement?.querySelector<HTMLElement>(
        '.combine-view__diff-code:not([data-side="old"]) > .combine-view__diff-text');
      if (text) seen = Math.max(seen, text.scrollWidth + chip.offsetWidth + 8);
    }
    if (measured.rows !== rows || seen > widest) setMeasured({ rows, width: Math.max(seen, widest) });
  });
  const stripScrolled = () => {
    const moved = listed !== undefined && (strip.current?.scrollLeft ?? 0) !== (listed.sideways.get(key) ?? 0);
    scrolled();
    if (moved) listed.movedSideways();
  };
  useLayoutEffect(() => {
    if (strip.current === null) {
      root.current?.style.removeProperty('--diff-x');
      return;
    }
    strip.current.scrollLeft = listed?.sideways.get(key) ?? strip.current.scrollLeft;
    scrolled();
  }, [overflow > 0, key]);

  // A click that ends a selection of code is not a click on the row. A drag from a line to the
  // header clicks the file itself, so the file listens.
  useLayoutEffect(() => {
    const element = root.current;
    if (element === null) return;
    const events = new AbortController();
    element.addEventListener('click', (event) => {
      // A link in a reviewer's text opens whatever is selected.
      if (event.target instanceof Element && event.target.closest(`a[${OPEN_URL_ATTRIBUTE}]`) !== null) return;
      const selection = document.getSelection();
      if (lines.current !== null && selection !== null && !selection.isCollapsed && selection.rangeCount > 0
        && selection.getRangeAt(0).intersectsNode(lines.current)) event.stopPropagation();
    }, { signal: events.signal });
    return () => events.abort();
  }, []);

  const listen = useCallback((element: HTMLDivElement | null) => {
    lines.current = element;
    if (element === null) return;
    const events = new AbortController();
    const { signal } = events;
    element.addEventListener('wheel', (event) => {
      if (strip.current === null || Math.abs(event.deltaX) <= Math.abs(event.deltaY)) return;
      strip.current.scrollLeft += event.deltaX;
      event.preventDefault();
    }, { signal, passive: false });
    listenToPicks(element, signal);
    return () => {
      lines.current = null;
      events.abort();
    };
  }, [listenToPicks]);

  const fileRow = listed?.fileRow === true;
  const rowElement = () => root.current?.closest<HTMLElement>('li.combine-view__list-item');
  const focusRow = () => rowElement()?.focus({ preventScroll: true });

  // A press on the strip's scrollbar focuses it and sends no click, and it is hidden from readers.
  const stripFocused = () => {
    if (rowElement()) focusRow();
    else strip.current?.blur();
  };

  // A drag out of the lines ends in no click here, and leaves the focus on the region.
  const pressedRegion = (press: MouseEvent) => {
    // One on a number picks its line, and the focus stays where it is.
    if (!fileRow || press.defaultPrevented) return;
    document.addEventListener('mouseup', () => {
      const element = rowElement();
      const selection = document.getSelection();
      // Focusing the row would drop a selection that starts outside it.
      const outside = selection !== null && !selection.isCollapsed && selection.rangeCount > 0
        && element?.contains(selection.getRangeAt(0).startContainer) === false;
      if (!outside && body.current?.contains(document.activeElement)) focusRow();
    }, { once: true });
  };
  // A press focuses what has a tabindex, where a file row's keys don't work, so the row takes it.
  useLayoutEffect(() => {
    const element = root.current;
    if (element === null || !fileRow) return;
    const events = new AbortController();
    // In capture, as the buttons stop their clicks. A click made by keys counts no presses.
    element.addEventListener('click', (event) => {
      if (event.detail > 0 && element.contains(document.activeElement)) focusRow();
    }, { capture: true, signal: events.signal });
    return () => events.abort();
  }, [fileRow]);

  const toggle = useControl(() => {
    const next = folded ? 1 : 0;
    if (listed !== undefined && root.current !== null) {
      // Elsewhere the focus stays on a button that has it, or WebKit would have none after a click.
      if (fileRow || document.activeElement !== root.current.querySelector('h3 > button')) focusRow();
      listed.setSteps(key, next, root.current);
    } else setOwn({ ...own, files: new Map([[key, next]]) });
  });
  const showMore = useControl(() => {
    if (listed !== undefined && root.current !== null) {
      // The last step takes the button away, and the focus with it.
      if (fileRow && left <= STEP_ROWS) focusRow();
      listed.setSteps(key, steps + 1, root.current);
    } else setOwn({ ...own, files: new Map([[key, steps + 1]]) });
  });
  const markable = listed?.toggleViewed !== undefined && !absent && !unsent;
  const viewed = markable && isViewed(listed.folds.viewed, node);
  const mark = useControl(() => {
    if (root.current === null) return;
    focusRow();
    listed?.toggleViewed?.(root.current);
  });
  const tabIndex = listed === undefined || listed.active ? undefined : -1;
  // A file row is folded by its own keys; elsewhere in a list only the button can do it.
  const headerTabIndex = listed?.fileRow ? -1 : tabIndex;

  const rename = isRename(node);
  const changed = countsOf(node);
  const counted = absent ? [absentText(node)] : [
    node.status,
    changed.additions === undefined ? undefined : `+${changed.additions}`,
    changed.deletions === undefined ? undefined : `−${changed.deletions}`,
    node.truncated ? unsent ? 'not loaded' : 'partly loaded' : undefined,
  ];
  const commented = listed?.cards?.count ?? 0;
  const open = openThreads(node);
  const taken = (commented > 0 ? 40 : 0) + (open > 0 ? 40 : 0) + counted.reduce((sum, text) => sum + (text ? text.length * CHARACTER + 8 : 0), markable ? 80 : 38);
  const room = width > 0 ? Math.floor((width - taken) / CHARACTER / (rename && two ? 2 : 1)) : Infinity;
  const [status, additions, deletions, partly] = counted;
  const section = file?.sections[0];
  const missing = leftOut(node);
  const [ofThreads, others] = inOrder(threads?.listed ?? [], cards?.lost ?? NO_CARDS);
  const listings = threads === null ? 0 : threads.listed.length + missing;

  return (
    <div
      className="combine-view__diff"
      ref={root}
      data-layout={columns}
      data-wrap={wrap ? 'true' : undefined}
      data-key={key}
      data-id={file?.id}
      data-path={node.path || undefined}
      data-old-id={section?.oldId ?? undefined}
      data-new-id={section?.newId ?? undefined}
    >
      {node.path && (
        <h3 className="combine-view__diff-header" data-tall={rename && !two ? 'true' : undefined}>
          <button ref={toggle} type="button" aria-expanded={!folded} aria-label={fileLabel(node, false, false, node.path,
            [reviewsLabel(open), commentsLabel(commented, listed?.cards?.waiting)].filter(Boolean).join(', '))}
            tabIndex={headerTabIndex}>
            <DiffIcon d={folded ? CHEVRON_FOLDED : CHEVRON_OPEN} />
            <span className="combine-view__diff-names">
              <span className="combine-view__diff-name">
                {rename && two && (
                  <>
                    <span className="combine-view__diff-path" title={node.old_path}>
                      {shortPath(node.old_path!, room)}
                    </span>
                    <span className="combine-view__diff-arrow">→</span>
                  </>
                )}
                <span className="combine-view__diff-path" title={node.path}>{shortPath(node.path, room)}</span>
              </span>
              {rename && !two && <span className="combine-view__diff-renamed" title={node.old_path}>{`from ${node.old_path}`}</span>}
            </span>
            {status && <span className="combine-view__diff-type">{status}</span>}
            {additions && <span className="combine-view__diff-additions">{additions}</span>}
            {deletions && <span className="combine-view__diff-deletions">{deletions}</span>}
            {partly && <span className="combine-view__diff-type">{partly}</span>}
            {open > 0 && <ReviewCount open={open} />}
            {commented > 0 && <CommentCount count={commented} waiting={listed?.cards?.waiting === true} />}
          </button>
          {markable && (
            <button ref={mark} type="button" className="combine-view__diff-viewed" aria-label="Viewed"
              aria-pressed={viewed} title={viewed ? 'Mark as not viewed' : 'Mark as viewed'} tabIndex={-1}>
              <ViewedIcon viewed={viewed} />
            </button>
          )}
        </h3>
      )}
      {!folded && (listings > 0 || (cards !== undefined && cards.lost.length > 0)) && (
        <div className="combine-view__diff-comments">
          {ofThreads.map((each) => ('card' in each ? <DiffComment key={each.card.id} placed={each} />
            : <ReviewThread key={`review:${each.thread.id}`} thread={each.thread} node={node} section={null} why={each.why} absent={absent} />))}
          {threads !== null && missing > 0 && (
            <p className="combine-view__diff-thread-note">
              {`${missing} more review ${missing === 1 ? 'thread isn’t' : 'threads aren’t'} loaded.`}
            </p>
          )}
          {others.map((each) => <DiffComment key={each.card.id} placed={each} />)}
        </div>
      )}
      {!folded && absent && listed?.reviewsHidden === true && (
        <p className="combine-view__empty">The reviewers’ comments are hidden.</p>
      )}
      {!folded && !absent && (
        <div
          ref={body}
          className="combine-view__diff-body"
          role="region"
          aria-label={patchLabel(node)}
          aria-description={pickable ? 'C on a line comments on it.' : undefined}
          tabIndex={listed === undefined || listed.active ? 0 : -1}
          data-own={listed === undefined ? 'true' : undefined}
          onScroll={listed === undefined ? measure : undefined}
          onMouseDown={pressedRegion}
          onKeyDown={(event) => {
            pickByKey(event);
            keys.onKeyDown(event);
          }}
          onFocus={keys.onFocus}
          onBlur={keys.onBlur}
        >
          {unsent ? (
            <p className="combine-view__empty">{UNSENT_NOTE} <BrowserLink url={node.url!}>Open in browser</BrowserLink></p>
          ) : node.patch === '' ? (
            <>
              {node.binary ? <div className="combine-view__diff-note"><span>{BINARY_NOTE}</span></div>
                : <p className="combine-view__empty">No patch text.</p>}
              {node.truncated && displayRows(parseDiff('', true), columns).map((row, i) => (
                <Row key={i} row={row} columns={columns} first={false} />
              ))}
            </>
          ) : (
            <div className="combine-view__diff-lines" ref={listen} data-pickable={pickable ? 'true' : undefined} style={{ '--diff-digits': digits } as CSSProperties}>
              {shown === null ? <div style={{ height: estimate }} /> : content}
            </div>
          )}
          {left > 0 && (
            <button ref={showMore} type="button" tabIndex={tabIndex}
              className="combine-view__load-more combine-view__diff-more">
              {`Show ${Math.min(STEP_ROWS, left).toLocaleString('en-US')} more ${left === 1 ? 'line' : 'lines'} (${left.toLocaleString('en-US')} left)`}
            </button>
          )}
        </div>
      )}
      {!folded && overflow > 0 && (
        <div className="combine-view__diff-scroll" ref={strip} tabIndex={-1} aria-hidden="true" onScroll={stripScrolled}
          onFocus={stripFocused}>
          <div style={{ width: `calc(100% + ${overflow}px)` }} />
        </div>
      )}
    </div>
  );
});
