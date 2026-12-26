import { useCallback, useContext, useLayoutEffect, useMemo, useRef, useState } from 'react';
import type { ReactElement, ReactNode } from 'react';
import { flushSync } from 'react-dom';
import type { DecimalU64 } from '../../model/ids';
import { emptySite, resolvePlace, scrollCause, selectionReveal, withKeptTop } from '../../model/panelView';
import type { DiffView, LinePlace, RowPlace } from '../../model/panelView';
import { resolvePointer } from './binder';
import type { BoundDiff, BoundItem, BoundNode } from './binder';
import { cardFocus, cardMoved, cardOnScreen, focusedAgain, moved, placeNow } from './cardPlace';
import { createTypeAhead, firstCollectionText, matchesViewSelection, sameSelectionValue } from './collectionKeys';
import { useCopiedList } from './diffCopy';
import { cardsHeight, changedCards, commentsLabel, DiffCommentsContext, locate, placeCards } from './diffComments';
import type { DiffAnchor, DiffCard, FileCards, GoTo, Located } from './diffComments';
import {
  LINE_ROWS, columnsAt, DiffRowContext, DiffToolbar, diffRows, estimateHeight, fileLabel, fileNodeOf, findLine, headerHeight, isAbsent, isViewed, lastLine, lineIndex, LINE_HEIGHT,
  linesAreNext, lineOnScreen, nearWindow, NO_FOLDS, offsetWithin, openedThreads, openSteps, parsedFile, readUnstoredMarks,
  RENAME_HEADER_HEIGHT, rowsOf,
  repeatsIn, seenLine, stepsFor, tabTo, unstoredReviews, useSelectionEnds, withViewed, writeUnstoredMarks,
} from './diffList';
import type { DiffFolds, DiffRowValue, Near, Reading } from './diffList';
import type { Side } from './diffModel';
import { DiffTree, showsTree, TREE_WIDTH } from './DiffTree';
import { isPiece, pieceKey } from './pieces';
import { openThreads, placeThreads, reviewsLabel, reviewsOf, threadLinks, threadsHeight, threadStates } from './reviewThreads';
import { focusTooltip, useViewTooltipOn } from './tooltip';
import {
  claimViewEvent, dispatchViewEvent, giveBackFocus, offersRowDetail, plainViewKey, registerViewRows, updateViewVisibility, useViewBoundary,
  useViewEvents, useVisibilitySite, viewElementIsLive, viewPointerTrigger, ViewBindingContext, ViewInteractionContext,
} from './viewEvents';
import { normalizeViewKey } from './viewInteraction';
import type { SelectionValue } from './viewInteraction';
import { ViewSitesContext } from './viewSites';
import { ViewTextsContext } from './viewTexts';
import type { FocusPlace } from './viewSites';

const ESTIMATE = 28;
const OVERSCAN = 10;
const UNMEASURED_ROWS = 40;
/** A click this soon after cards changed was meant for what was there before. */
const CARDS_SETTLE_MS = 500;
/** How long after a press on a card, or after the box closed, what changes there is still the user's doing. */
const CARD_OWN_MS = 5_000;
/** The lines above one that was gone to. */
const LINES_ABOVE = 2;
const NO_COMMENTS: readonly DiffCard[] = [];
const NO_LINKS: ReadonlySet<string> = new Set();
const NO_FILE_CARDS: ReadonlyMap<BoundDiff, FileCards> = new Map();
const NO_SCROLL = { preventScroll: true };

/** Geometry follows what can change the displayed item, never a URL or action argument. */
function shows(node: BoundNode): unknown {
  if (isPiece(node)) return pieceKey(node);
  switch (node.node) {
    case 'stack':
    case 'row': return [node.node, node.children.map(shows)];
    case 'section': return [node.node, node.title, node.collapsible, node.children.map(shows)];
    case 'fields': return [node.node, node.fields.map(({ label, value }) => [label, shows(value)])];
    case 'list': return [node.node, node.items.map(({ item }) => shows(item))];
    case 'table': return [node.node, node.columns.map(({ label }) => label),
      node.rows.map(({ cells }) => cells.map(shows))];
    case 'diff': return ['diff', node.patch, node.truncated === true, node.path, node.old_path, node.status,
      node.additions, node.deletions, node.binary === true, threadStates(node)];
    default: return [node.node, node.text];
  }
}

function lowerBound(offsets: readonly number[], value: number): number {
  let left = 0;
  let right = offsets.length;
  while (left < right) {
    const middle = Math.floor((left + right) / 2);
    if (offsets[middle]! < value) left = middle + 1;
    else right = middle;
  }
  return left;
}

function rowAt(offsets: readonly number[], top: number): number {
  const at = lowerBound(offsets, top);
  return Math.max(0, Math.min(offsets.length - 2, offsets[at] === top ? at : at - 1));
}

interface Geometry {
  width: number;
  /** The border-box width, which a scrollbar doesn't change. */
  frame: number;
  height: number;
  top: number;
  measured: ReadonlyMap<string, { key: string; height: number }>;
}

function useGeometry(
  viewport: { current: HTMLDivElement | null }, keys: ReadonlyMap<string, string>,
) {
  const [geometry, setGeometry] = useState<Geometry>({ width: 0, frame: 0, height: 0, top: 0, measured: new Map() });
  const observer = useRef<ResizeObserver | null>(null);
  const observed = useRef(new Set<Element>());
  const measure = useRef<() => void>(() => {});

  useLayoutEffect(() => {
    measure.current = () => {
      const host = viewport.current;
      if (host === null) return;
      const { clientWidth: width, clientHeight: height, scrollTop: top } = host;
      const frame = host.offsetWidth || width;
      const boxes = new Map<string, { key: string; height: number }>();
      if (observer.current !== null && width > 0 && height > 0) {
        for (const row of observed.current) {
          if (row.parentElement !== host.firstElementChild || !(row instanceof HTMLElement)) continue;
          const at = row.dataset.viewAt;
          const key = at === undefined ? undefined : keys.get(at);
          const box = row.getBoundingClientRect().height;
          if (at !== undefined && key !== undefined && Number.isFinite(box) && box > 0) {
            boxes.set(at, { key, height: Math.max(ESTIMATE, box) });
          }
        }
      }
      setGeometry((old) => {
        const resized = width > 0 && old.width > 0 && width !== old.width;
        let measured: Map<string, { key: string; height: number }> | undefined = resized ? new Map() : undefined;
        if (!resized) {
          for (const [at, { key }] of old.measured) {
            if (keys.get(at) !== key) (measured ??= new Map(old.measured)).delete(at);
          }
        }
        for (const [at, box] of boxes) {
          const previous = (measured ?? old.measured).get(at);
          if (previous?.key !== box.key || previous.height !== box.height) {
            (measured ??= new Map(old.measured)).set(at, box);
          }
        }
        const knownWidth = width || old.width;
        const knownFrame = frame || old.frame;
        if (measured === undefined && old.width === knownWidth && old.frame === knownFrame && old.height === height
          && old.top === top) return old;
        return { width: knownWidth, frame: knownFrame, height, top, measured: measured ?? old.measured };
      });
    };
  }, [keys, viewport]);

  useLayoutEffect(() => {
    const host = viewport.current;
    if (host === null || typeof ResizeObserver === 'undefined') return;
    // At once: what is read is put back before rows of another height are painted.
    const resize = new ResizeObserver(() => flushSync(() => measure.current()));
    observer.current = resize;
    resize.observe(host);
    return () => {
      resize.disconnect();
      observer.current = null;
      observed.current.clear();
    };
  }, [viewport]);

  function measureAttached(): void {
    const host = viewport.current;
    const resize = observer.current;
    if (host !== null && resize !== null) {
      const mounted = new Set(host.firstElementChild?.children);
      for (const row of observed.current) if (!mounted.has(row)) resize.unobserve(row);
      for (const row of mounted) if (!observed.current.has(row)) resize.observe(row, { box: 'border-box' });
      observed.current = mounted;
    }
    measure.current();
  }

  const [readViewport] = useState(() => () => measure.current());
  return { geometry, measureAttached, readViewport };
}

/** The width of the box around a list that fills its panel and its tree, 0 until it is known. */
function useFrameWidth(frame: { current: HTMLDivElement | null }, enabled: boolean): number {
  const [width, setWidth] = useState(0);
  useLayoutEffect(() => {
    const element = frame.current;
    if (!enabled || element === null) return;
    // A hidden panel has no width, and keeps the one it had.
    const measure = () => setWidth((old) => element.offsetWidth || element.clientWidth || old);
    measure();
    if (typeof ResizeObserver === 'undefined') return;
    const resize = new ResizeObserver(measure);
    resize.observe(element);
    return () => resize.disconnect();
  }, [frame, enabled]);
  return width;
}

function directRow(track: HTMLElement, target: EventTarget | null): HTMLLIElement | null {
  let child = target instanceof Element ? target : target instanceof Node ? target.parentElement : null;
  while (child !== null && child !== track) {
    if (child.parentElement === track) return child instanceof HTMLLIElement ? child : null;
    child = child.parentElement;
  }
  return null;
}

function reveal(offsets: readonly number[], index: number, top: number, height: number): number {
  const start = offsets[index]!;
  const end = offsets[index + 1]! - height;
  if (height === 0) return top;
  return Math.max(Math.min(start, end), Math.min(top, Math.max(start, end)));
}

/** What a row of a list that draws diffs passes down to them. */
interface RowDiffs {
  width: number | null;
  near: Near | null;
  folds: DiffFolds;
  repeats: DiffRowValue['repeats'];
  setSteps: DiffRowValue['setSteps'];
  toggleViewed: DiffRowValue['toggleViewed'];
  sideways: Map<string, number>;
  wrap: boolean;
  reading: DiffRowValue['reading'];
  refocus: DiffRowValue['refocus'];
  movedSideways: DiffRowValue['movedSideways'];
  cards: FileCards | undefined;
  cardsMoved: DiffRowValue['cardsMoved'];
  cardPressed: DiffRowValue['cardPressed'];
  reviewsHidden: boolean;
  opened: Set<string>;
  holdCard: DiffRowValue['holdCard'];
  threads: DiffRowValue['threads'];
  showThread: DiffRowValue['showThread'];
}

function ListRow({ item, record, index, count, active, selected, top, diffs, file, folded, viewed, children }: {
  item: BoundItem;
  record: unknown;
  index: number;
  count: number;
  active: boolean;
  selected: boolean;
  top: number;
  diffs: RowDiffs | undefined;
  /** The diff this row draws alone, when it has a path to be named by. */
  file: BoundDiff | undefined;
  folded: boolean;
  viewed: boolean;
  children: ReactNode;
}) {
  const interaction = useContext(ViewInteractionContext);
  const row = useRef<HTMLLIElement>(null);
  const visibility = useVisibilitySite();
  useViewTooltipOn(row, () => item.item.tooltip ?? '');
  useLayoutEffect(() => { updateViewVisibility(visibility, row.current, item.on, interaction, record); });
  const { width, near, folds, repeats, setSteps, toggleViewed, sideways, wrap, reading, refocus, movedSideways, cards, cardsMoved, cardPressed,
    reviewsHidden, opened, holdCard, threads, showThread } = diffs ?? {};
  const from = near?.from;
  const to = near?.to;
  const fileRow = file !== undefined;
  // Replaced only when something a diff draws from changes, so most scrolling redraws no file.
  const context = useMemo((): DiffRowValue | undefined => (
    width === undefined || folds === undefined || repeats === undefined || setSteps === undefined || sideways === undefined
      || wrap === undefined || reading === undefined || movedSideways === undefined
      || cardsMoved === undefined || cardPressed === undefined || reviewsHidden === undefined || opened === undefined
      || holdCard === undefined || threads === undefined || showThread === undefined ? undefined : {
      active, fileRow, width, folds, repeats, setSteps, toggleViewed, sideways, wrap, reading, refocus, movedSideways,
      cards, cardsMoved, cardPressed, reviewsHidden, opened, holdCard, threads, showThread,
      near: from === undefined || to === undefined ? null : { from, to },
    }
  ), [active, fileRow, width, from, to, folds, repeats, setSteps, toggleViewed, sideways, wrap, reading, refocus, movedSideways,
    cards, cardsMoved, cardPressed, reviewsHidden, opened, holdCard, threads, showThread]);
  return (
    <li
      ref={row}
      role="listitem"
      aria-posinset={index + 1}
      aria-setsize={count}
      className="combine-view__list-item"
      data-testid="view-list-row"
      data-view-index={index}
      data-view-at={item.at}
      aria-current={selected ? 'true' : undefined}
      tabIndex={active ? 0 : -1}
      style={{ top }}
      data-file={file === undefined ? undefined : 'true'}
      aria-label={file === undefined ? undefined : fileLabel(file, folded, viewed, file.path,
        [reviewsLabel(openThreads(file)), commentsLabel(cards?.count ?? 0, cards?.waiting)].filter(Boolean).join(', '))}
    >
      <ViewBindingContext.Provider value={record}>
        <DiffRowContext.Provider value={context}>{children}</DiffRowContext.Provider>
      </ViewBindingContext.Provider>
    </li>
  );
}

/** The key a diff's folds, sideways offset and reading line are kept under. */

const foldsFrom = (kept: DiffView | undefined): DiffFolds => ({
  ...(kept?.all === undefined ? {} : { all: kept.all }),
  files: new Map(kept?.folds),
  viewed: new Set(kept?.viewed),
});

const linePlace = ({ id, side, n, section, offset, card }: LinePlace): LinePlace =>
  ({ id, side, n, section, offset, ...(card === undefined ? {} : { card }) });

/** Whether a row draws a text that can be commented on. */
const hasText = (node: BoundNode): boolean => (node.node === 'markdown' ? node.about !== undefined
  : (node.node === 'stack' || node.node === 'row' || node.node === 'section') && node.children.some(hasText));

export function ViewList({ path = '', items, records, tooltip, drawItem, pageEnd }: {
  /** The list's node path in the View, which names what the panel keeps for it. */
  path?: string;
  items: readonly BoundItem[];
  records: readonly unknown[];
  tooltip?: string | undefined;
  /** The View's DrawNode for an item, carrying its authored path through the bound tree. */
  drawItem(item: BoundNode, index: number): ReactElement<{ path: string }>;
  pageEnd?: ReactNode;
}) {
  const interaction = useContext(ViewInteractionContext);
  const selection = interaction?.selection;
  const viewport = useViewBoundary<HTMLDivElement>();
  useViewTooltipOn(viewport, () => tooltip ?? '');
  const diffs = useMemo(
    () => diffRows(items, path), [items, path],
  );
  const texts = useContext(ViewTextsContext);
  const drawsTexts = useMemo(() => texts !== undefined && items.some(({ item }) => hasText(item)), [items, texts]);
  const repeats = useMemo(() => repeatsIn(diffs), [diffs]);
  const drawsDiffs = diffs.some((found) => found.length > 0);
  const files = useMemo(() => items.map(({ item }) => fileNodeOf(item)), [items]);
  /** A root list of files fills its panel, under a toolbar. */
  const fill = path === '' && items.length > 0 && files.every((file) => file !== null);
  const context = useContext(ViewSitesContext);
  // A list inside a list item keeps nothing: its path names a row by its position.
  const memory = path.includes('/items/') ? undefined : context?.sites.site(path);
  const comments = useContext(DiffCommentsContext);
  const report = comments?.report;
  const subject = comments?.subject ?? null;
  // Asked of the panel: one that keeps no places has pages as well.
  const complete = context === undefined || context.sites.pending() === null;
  /** The files of the diff itself: a comment on one that is there only for its threads has no place. */
  const inDiff = useMemo(() => files.filter((file) => file !== null && !isAbsent(file)) as BoundDiff[], [files]);
  const reviews = useMemo(() => (fill ? reviewsOf(files, complete) : undefined), [complete, files, fill]);
  const linksBefore = useRef(NO_LINKS);
  const threads = useMemo(() => threadLinks(files, linksBefore.current), [files]);
  useLayoutEffect(() => { linksBefore.current = threads; }, [threads]);
  // Apart from the reports, so that the next one replaces the last.
  useLayoutEffect(() => (fill && report !== undefined ? () => report(null) : undefined), [fill, report]);
  useLayoutEffect(() => {
    if (fill) report?.({ files: inDiff, subject, complete, threads });
  }, [complete, fill, inDiff, report, subject, threads]);
  // The files with comments alone are parsed for them, and each comment is looked for once in a diff.
  const places = useMemo(() => new WeakMap<DiffAnchor, Located>(), [complete, files, subject]);
  const placedBefore = useRef(NO_FILE_CARDS);
  const drawnCards = fill ? comments?.cards ?? NO_COMMENTS : NO_COMMENTS;
  const placed = useMemo(() => placeCards(
    drawnCards, { files: inDiff, subject, complete }, places, placedBefore.current,
  ), [complete, drawnCards, inDiff, places, subject]);
  const cardsChanged = useRef(-Infinity);
  /** The cards the user pressed a button of and whose change hasn't come. */
  const pressed = useRef(new Map<DecimalU64, number>());
  const known = useRef<ReadonlySet<DecimalU64>>(new Set());
  const boxOpen = comments?.picked != null;
  const boxAt = useRef(-Infinity);
  useLayoutEffect(() => (boxOpen ? () => { boxAt.current = Date.now(); } : undefined), [boxOpen]);
  useLayoutEffect(() => {
    const before = placedBefore.current;
    if (before === placed) return;
    placedBefore.current = placed;
    const changed = changedCards(before, placed);
    const now = Date.now();
    // The box makes new comments, and changes the one it was opened on.
    const written = boxOpen ? now : boxAt.current;
    const own = changed.length > 0 && changed.every((id) => (pressed.current.has(id) || !known.current.has(id))
      && now - Math.max(pressed.current.get(id) ?? -Infinity, written) < CARD_OWN_MS);
    for (const id of changed) pressed.current.delete(id);
    known.current = new Set(drawnCards.map(({ id }) => id));
    if (!own) cardsChanged.current = now;
  }, [boxOpen, drawnCards, placed]);
  const cardPressed = useCallback((id: DecimalU64) => void pressed.current.set(id, Date.now()), []);
  const cardsMoved = useCallback(() => Date.now() - cardsChanged.current < CARDS_SETTLE_MS, []);
  // Folds and wrap are stored for a list that fills its panel; elsewhere they last while it is mounted.
  const [ownFolds, setFolds] = useState((): DiffFolds => (path === '' && memory === undefined
    ? { ...NO_FOLDS, viewed: readUnstoredMarks() } : foldsFrom(memory?.read()?.diff)));
  /** Only a list that fills its panel has viewed marks. */
  const folds = useMemo(() => (fill || ownFolds.viewed.size === 0 ? ownFolds
    : { ...ownFolds, viewed: NO_FOLDS.viewed }), [fill, ownFolds]);
  const [wrap, setWrap] = useState(() => memory?.read()?.diff?.wrap === true);
  const [tree, setTree] = useState(() => memory?.read()?.diff?.tree);
  /** A popup's diff keeps this for as long as the popup, as it does the threads shown whole. */
  const popup = path === '' && memory === undefined;
  const [reviewsHidden, setReviewsHidden] = useState(() => (popup ? unstoredReviews.hidden
    : memory?.read()?.diff?.reviews === 'hidden'));
  const opened = popup ? unstoredReviews.opened : openedThreads;
  const [collapsed, setCollapsed] = useState<ReadonlySet<string>>(() => new Set());
  const frame = useRef<HTMLDivElement>(null);
  const frameWidth = useFrameWidth(frame, fill);
  const treeOffered = fill && frameWidth >= TREE_WIDTH && files.filter((file) => file?.path).length > 1;
  const treeShown = treeOffered && showsTree(tree, frameWidth);
  const treeFocus = useRef(false);
  const [sideways] = useState(() => new Map<string, number>());
  /** The line in sight, held where it is while heights change. */
  const reading = useRef<Reading | null>(null);
  /** The line wasn't mounted when it was to be held, so it is held at the next draw too. */
  const owed = useRef(false);
  const keys = useMemo(() => new Map(items.map(({ at, item }, index) => {
    const steps = diffs[index]!.map((diff) => openSteps(folds, diff.key, diff.node));
    const on = files[index] == null ? undefined : placed.get(files[index])?.key;
    return [at, JSON.stringify(steps.length === 0 ? shows(item)
      : [shows(item), steps, wrap, reviewsHidden, ...(on === undefined ? [] : [on])])];
  })), [items, diffs, files, folds, placed, reviewsHidden, wrap]);
  const positions = useMemo(() => new Map(items.map(({ at }, index) => [at, index])), [items]);
  const { geometry, measureAttached, readViewport } = useGeometry(viewport, keys);
  const offsets = useMemo(() => {
    const next = [0];
    items.forEach(({ at }, index) => {
      const box = geometry.measured.get(at);
      const file = files[index];
      const steps = file == null ? 0 : openSteps(folds, diffs[index]![0]!.key, file);
      const on = file == null || steps === 0 ? undefined : placed.get(file);
      next.push(next[index]! + (box !== undefined && box.key === keys.get(at) ? box.height
        : file == null ? ESTIMATE : estimateHeight(file, steps, geometry.frame)
          + (steps === 0 || reviewsHidden ? 0 : threadsHeight(file))
          + (on === undefined ? 0 : cardsHeight(on.placed) + cardsHeight(on.lost))));
    });
    return next;
  }, [geometry.measured, geometry.frame, items, keys, files, diffs, folds, placed, reviewsHidden]);
  const selected = useMemo(
    () => items.findIndex(({ at }) => matchesViewSelection(records, selection, at)), [items, records, selection],
  );
  const [active, setActive] = useState<{ at?: string; index: number }>({ index: 0 });
  const activeIndex = (active.at === undefined ? undefined : positions.get(active.at))
    ?? Math.max(0, Math.min(active.index, items.length - 1));
  const total = offsets[items.length]!;
  const top = Math.min(geometry.top, Math.max(0, total - geometry.height));
  const from = geometry.height === 0 ? 0 : Math.max(0, rowAt(offsets, top) - OVERSCAN);
  const to = Math.min(items.length, geometry.height === 0 ? UNMEASURED_ROWS
    : lowerBound(offsets, top + geometry.height) + OVERSCAN);
  const mounted = Array.from({ length: to - from }, (_, index) => from + index);
  // Rows outside the window that stay mounted: the active one, and those holding a selection's ends.
  const held = useSelectionEnds(viewport, 'data-view-index', drawsDiffs || drawsTexts);
  useCopiedList(viewport, items);
  for (const index of [activeIndex, ...held]) {
    if (index < items.length && (index < from || index >= to) && !mounted.includes(index)) mounted.push(index);
  }
  mounted.sort((a, b) => a - b);
  const drawnItems = mounted.map((index) => ({ index, child: drawItem(items[index]!.item, index) }));
  // DrawNode already names a child by the View path, not by its position in the DOM.
  // Remove the variable item segment to recover the same collection site in later draws.
  const firstItem = drawnItems[0];
  const itemSuffix = firstItem === undefined ? undefined : `/items/${firstItem.index}/item`;
  const itemPath = firstItem?.child.props.path;
  const rowsKey = itemSuffix !== undefined && typeof itemPath === 'string' && itemPath.endsWith(itemSuffix)
    ? `list:${itemPath.slice(0, -itemSuffix.length)}` : undefined;

  const typeAhead = useMemo(createTypeAhead, [records, items[0]?.at, items.length]);
  const lastFocus = useRef<Element | null>(null);
  const focusPending = useRef(false);
  const keyboardReveal = useRef<{ at: string; top: number } | null>(null);
  const restore = useRef<{
    held: SelectionValue; current: () => boolean; fallback: () => void; frame: number | null;
  } | null>(null);
  const finishRestore = useRef(() => {});
  const heldReveals = useRef(0);
  const rowKeys = useMemo(
    () => items.map(({ at }) => context?.root === path ? context.sites.keyAt(at) : null), [items, context, path],
  );
  /** Where the focus was in the list this one replaces, until it is given back. */
  const [refocus, setRefocus] = useState<FocusPlace | null>(null);
  const refocusIndex = refocus === null || refocus.tree !== undefined ? -1
    : refocus.key !== null ? rowKeys.indexOf(refocus.key)
    : refocus.file !== undefined ? diffs.findIndex((found) => found.some((diff) => diff.key === refocus.file))
    : refocus.index < items.length ? refocus.index : -1;
  /** What the list knows of its position, in the words a table uses. */
  const [position] = useState(() => {
    const kept = memory?.read();
    return {
      spot: kept?.place ?? null,
      moved: kept?.moved ?? false,
      /** The sites object the list last took its state from. */
      seeded: context?.sites,
      /** Where this list last put or accepted its scroll, which tells the user's scrolls from its own. */
      seen: 0,
      /** It has a height, so its scroll can be compared with `seen`. */
      sized: false,
      /** It has been laid out with rows, so its kept position has been applied. */
      placed: false,
      /** The rows or the scroll changed since the position was last recorded. */
      dirty: false,
      /** A new selection, to reveal once a page brings its row. */
      reveal: { wanted: false, fresh: false },
    };
  });
  /** The row placed at a kept offset, held there until the user or a new input moves the list. */
  const hold = useRef<{
    at: string; offset: number; line?: LinePlace | undefined; left?: number;
    /** A new width took the hold, not a kept place or a file chosen in the tree. */
    resized?: true;
  } | null>(null);
  /** The file being read, for the tree: the held one, since a short last file can't reach the top. */
  const fileRead = () => (hold.current === null ? undefined : positions.get(hold.current.at)) ?? rowAt(offsets, top);
  const drawnRead = treeShown ? fileRead() : 0;
  const [, redraw] = useState({});
  /** After the user moved something: draws again if that ended a hold and nothing else will. */
  function releaseHold(): void {
    if (hold.current === null) return;
    hold.current = null;
    if (treeShown) redraw({});
  }
  const previous = useRef<{
    offsets: number[]; items: readonly BoundItem[]; height: number; frame: number; rowKeys: readonly (string | null)[];
    selected: number; selection: typeof selection; records: typeof records;
  } | null>(null);

  /** A row to put back under the top edge once its height has changed, this far into it. */
  const pinned = useRef<{ at: string; delta: number } | null>(null);
  const changeSteps = useRef<DiffRowValue['setSteps']>(() => {});
  const setSteps = useCallback<DiffRowValue['setSteps']>(
    (key, steps, file) => changeSteps.current(key, steps, file), [],
  );
  const changeViewed = useRef<(file: HTMLElement) => void>(() => {});
  const toggleViewed = useCallback((file: HTMLElement) => changeViewed.current(file), []);
  const stripMoved = useRef<DiffRowValue['movedSideways']>(() => {});
  const movedSideways = useCallback(() => stripMoved.current(), []);
  const cardHeld = useRef<DiffRowValue['holdCard']>(() => {});
  const holdCard = useCallback((card: HTMLElement) => cardHeld.current(card), []);

  /** A file folded with its header at the top edge, stuck there or not, keeps it there. */
  function pinStuck(index: number, file: HTMLElement): void {
    const host = viewport.current;
    const row = file.closest('li');
    const at = items[index]?.at;
    if (host === null || row === null || at === undefined) return;
    const delta = offsetWithin(file, row);
    // One wholly above the view is only taken out from over the line being read.
    if (host.scrollTop >= offsets[index]! + delta && host.scrollTop < offsets[index + 1]!) pinned.current = { at, delta };
  }

  function folding(): void {
    releaseHold();
    keyboardReveal.current = null;
    act();
  }

  /** Stores the folds that differ from how a file starts, the viewed marks, the wrap, the tree and whether threads are hidden. */
  function keepDiffs(next: DiffFolds, wrapped: boolean, shown = tree, unreviewed = reviewsHidden): void {
    if (!fill) return;
    if (memory === undefined) {
      writeUnstoredMarks(next.viewed);
      return;
    }
    const base: DiffFolds = { ...next, files: new Map() };
    const nodes = new Map(diffs.flat().map((diff) => [diff.key, diff.node]));
    const kept = [...next.files].filter(([key, steps]) => {
      const node = nodes.get(key);
      return node === undefined || steps !== openSteps(base, key, node);
    });
    const diff: DiffView = {
      ...(wrapped ? { wrap: true as const } : {}),
      ...(next.all === undefined ? {} : { all: next.all }),
      ...(kept.length === 0 ? {} : { folds: kept }),
      ...(next.viewed.size === 0 ? {} : { viewed: [...next.viewed] }),
      ...(shown === undefined ? {} : { tree: shown }),
      ...(unreviewed ? { reviews: 'hidden' as const } : {}),
    };
    const { diff: _old, ...site } = memory.read() ?? emptySite();
    memory.write(Object.keys(diff).length === 0 ? site : { ...site, diff }, null);
  }

  function toggleWrap(): void {
    folding();
    setWrap(!wrap);
    keepDiffs(folds, !wrap);
  }

  function toggleTree(): void {
    const next = treeShown ? 'hidden' : 'shown';
    setTree(next);
    keepDiffs(folds, wrap, next);
  }

  function toggleReviews(): void {
    folding();
    if (popup) unstoredReviews.hidden = !reviewsHidden;
    setReviewsHidden(!reviewsHidden);
    keepDiffs(folds, wrap, tree, !reviewsHidden);
  }

  const foldable = diffs.some((found) => found.some(({ node }) => node.path));
  const anyOpen = diffs.some((found) => found.some(({ node, key }) => node.path && openSteps(folds, key, node) > 0));

  function foldAll(): void {
    const host = viewport.current;
    if (host === null) return;
    folding();
    // The first visible file stays: its header at the top, or as much of its title as was in view.
    const first = rowAt(offsets, host.scrollTop);
    const row = host.querySelector<HTMLElement>(`:scope > ul > li[data-view-index="${first}"]`);
    const file = row?.querySelector<HTMLElement>('.combine-view__diff');
    const at = items[first]?.at;
    if (row && file && at !== undefined) {
      pinned.current = { at, delta: Math.min(offsetWithin(file, row), Math.max(0, host.scrollTop - offsets[first]!)) };
    }
    // A viewed file starts folded whatever fold-all says, so unfolding it is its own.
    const files = anyOpen ? [] : diffs.flat().filter(({ node }) => isViewed(folds.viewed, node));
    const next: DiffFolds = {
      all: anyOpen ? 'folded' : 'open', files: new Map(files.map((diff) => [diff.key, 1])), viewed: folds.viewed,
    };
    reading.current = null;
    setFolds(next);
    keepDiffs(next, wrap);
  }

  function adopt(index: number): void {
    const at = items[index]?.at;
    if (at !== undefined && (active.index !== index || active.at !== at)) setActive({ at, index });
  }

  function focusRow(index: number): boolean {
    const row = viewport.current?.querySelector<HTMLLIElement>(`:scope > ul > li[data-view-index="${index}"]`);
    if (row == null || !viewElementIsLive(row)) return false;
    row.focus(NO_SCROLL);
    return document.activeElement === row;
  }

  /** The focus in this list, for the list that replaces it. */
  function focusPlace(): FocusPlace | null {
    const host = viewport.current;
    const focused = host?.ownerDocument.activeElement;
    if (host === null || !(focused instanceof HTMLElement)) return null;
    const none = { key: null, file: undefined, index: 0, lines: false, line: undefined, tree: undefined, tooltip: focusTooltip(focused) };
    const tree = frame.current?.contains(focused) ? focused.dataset.treeKey : undefined;
    if (tree !== undefined) return { ...none, tree };
    const row = directRow(host.firstElementChild as HTMLElement, focused);
    if (row === null) return null;
    const index = Number(row.dataset.viewIndex);
    const file = focused.closest<HTMLElement>('.combine-view__diff') ?? row.querySelector<HTMLElement>('.combine-view__diff');
    const region = focused.closest('.combine-view__diff-body');
    const line = region === null || file === null || !focused.matches('.combine-view__diff-row') ? null
      : seenLine(file, focused, 0);
    const onCard = file === null ? null : cardFocus(focused, file);
    return {
      ...none, key: previous.current?.rowKeys[index] ?? null, file: file?.dataset.key, index,
      lines: focused === region || line !== null, line: line === null ? onCard?.line : linePlace(line),
      ...(onCard === null ? {} : { card: onCard.card }),
    };
  }

  /**
   * Gives the focus to what had it in the list before this one, scrolling nothing. When its row is
   * gone, the row at `other` has it.
   */
  function giveFocusBack(host: HTMLElement, place: FocusPlace, other: number): void {
    if (host.ownerDocument.activeElement !== host.ownerDocument.body) {
      setRefocus(null);
      return;
    }
    if (place.tree !== undefined) {
      // The tree is drawn once the width is known, and takes the focus itself.
      if (fill && frameWidth === 0) return;
      if (treeShown) {
        setRefocus(null);
        return;
      }
    }
    const index = refocusIndex === -1 ? other : refocusIndex;
    // The active row is mounted, and in the same draw the block with the line.
    if (activeIndex !== index && index < items.length) {
      adopt(index);
      return;
    }
    const row = host.querySelector<HTMLElement>(`:scope > ul > li[data-view-index="${index}"]`);
    const file = [...row?.querySelectorAll<HTMLElement>('.combine-view__diff') ?? []]
      .find((each) => each.dataset.key === place.file);
    const { line } = place;
    // The row that stands in for one that is gone has the focus itself.
    const target = refocusIndex === -1 ? null
      : place.card !== undefined ? focusedAgain(row, place.file!, place.card)
      : line === undefined ? place.lines ? file?.querySelector<HTMLElement>('.combine-view__diff-body') : null
      : file?.dataset.id === line.id ? findLine(row!, place.file!, line) : null;
    const to = target ?? row;
    if (to !== null) giveBackFocus(to, refocusIndex === -1 ? undefined : place.tooltip);
    setRefocus(null);
  }

  function matchingRef(held: SelectionValue): number {
    return selection === undefined ? -1 : items.findIndex(({ at }) => /^\/\d+$/.test(at)
      && matchesViewSelection(records, { ...selection, held }, at));
  }

  /** Every scroll the list makes goes through here, so it isn't taken for the user's. */
  function scrollTo(host: HTMLElement, top: number): void {
    if (host.scrollTop !== top) {
      host.scrollTop = top;
      position.dirty = true;
    }
    position.seen = host.scrollTop;
  }

  const contentHeight = (host: HTMLElement) => Math.max(total, host.scrollHeight);

  /**
   * The scroll a browser clamping to the content's end leaves, the one nearest to where the list is:
   * a last row taller than it is placed by may hang over the end by now, or have done so then.
   */
  function endOf(host: HTMLElement): number {
    const after = pageEnd == null ? undefined : host.lastElementChild?.getBoundingClientRect();
    const rows = host.firstElementChild!.getBoundingClientRect().top;
    const ends = [after === undefined ? total : Math.max(total, after.bottom - rows), contentHeight(host)]
      .map((end) => Math.max(0, end - host.clientHeight));
    return Math.abs(host.scrollTop - ends[0]!) <= Math.abs(host.scrollTop - ends[1]!) ? ends[0]! : ends[1]!;
  }

  /**
   * A drawn row of a list of diffs isn't the height it is placed by: it has just mounted more, and
   * may overlap the next until it is measured. No line is read off the screen then.
   */
  function unmeasured(): boolean {
    const host = viewport.current;
    const drawn = previous.current;
    if (!drawsDiffs || host === null || drawn === null || typeof ResizeObserver === 'undefined') return false;
    return [...host.querySelectorAll<HTMLElement>(':scope > ul > li')].some((row) => {
      const index = Number(row.dataset.viewIndex);
      const height = row.getBoundingClientRect().height;
      return height > 0 && index < items.length
        && Math.abs(Math.max(ESTIMATE, height) - (offsets[index + 1]! - offsets[index]!)) > 0.5;
    });
  }

  /**
   * The first line in sight and the row it is in, or the first card where there is only cards. None at
   * the very top, which stays the top.
   */
  function lineInSight(): Reading | null {
    const host = viewport.current;
    if (!drawsDiffs || host === null || previous.current === null || host.scrollTop < 1 || unmeasured()) return null;
    const { top, height } = host.getBoundingClientRect();
    const rows = [...host.querySelectorAll<HTMLElement>(':scope > ul > li')].filter((row) => {
      const box = row.getBoundingClientRect();
      return box.bottom > top && box.top < top + height;
    });
    for (const seen of [lineOnScreen, cardOnScreen]) {
      for (const row of rows) {
        const line = seen(row, top, top + height);
        if (line === null) continue;
        return { ...line, index: Number(row.dataset.viewIndex), rowOffset: row.getBoundingClientRect().top - top, at: host.scrollTop };
      }
    }
    return null;
  }

  /** The row being read, as last laid out: the selected row if it is in view, else the first with a key. A
   * list of diffs reads the file its first line in sight is in. */
  function onScreen(): RowPlace | null {
    const host = viewport.current;
    const drawn = previous.current;
    if (host === null || drawn === null || drawn.items.length === 0) return null;
    const height = host.clientHeight;
    // A rubber-band bounce reads past either end of the content.
    const top = Math.max(0, Math.min(host.scrollTop, contentHeight(host) - height));
    const inView = (at: number) => drawn.offsets[at]! < top + height && drawn.offsets[at + 1]! > top;
    const shownRows = drawn.selected !== -1 && inView(drawn.selected) ? [drawn.selected] : [];
    const first = rowAt(drawn.offsets, top);
    for (let at = first; at < drawn.items.length && inView(at); at += 1) shownRows.push(at);
    // A folded file with its header at the top is the one read, as the tree says, not the next one's line.
    const file = fill ? files[first] : null;
    const folded = file != null && openSteps(folds, diffs[first]![0]!.key, file) === 0;
    const line = folded ? null : lineInSight();
    const index = folded ? first : line !== null && line.index < drawn.items.length ? line.index
      : shownRows.find((at) => drawn.rowKeys[at] !== null) ?? shownRows[0] ?? first;
    return {
      key: drawn.rowKeys[index] ?? null, index, offset: drawn.offsets[index]! - top, order: drawn.rowKeys,
      left: line === null ? 0 : sideways.get(line.key) ?? 0,
      ...(line === null ? {} : { line: linePlace(line) }),
      ...(top < 1 ? { top: true as const } : {}),
    };
  }

  /**
   * The held row at the offset it is held at, which a short list may not have let it reach. None for
   * a row held only through a new width: what is on screen is the place then, as before it.
   */
  function heldPlace(): RowPlace | null {
    const held = hold.current?.resized ? null : hold.current;
    const index = held === null ? undefined : positions.get(held.at);
    if (held === null || index === undefined) return null;
    return {
      key: rowKeys[index] ?? null, index, offset: held.offset, left: held.left ?? 0, order: rowKeys,
      ...(held.line === undefined ? {} : { line: held.line }),
    };
  }

  function record(place: RowPlace | null): void {
    position.spot = place;
    position.dirty = false;
    memory?.write({ ...emptySite(), ...memory.read(), place, moved: position.moved }, null);
  }

  /**
   * The user scrolled, pressed or clicked: what is on screen is now the position. A list returning
   * to one is back, unless rows are still arriving around the user's row. With `keepLine`, the
   * heights have just changed, so the line read before them stays, unless the scroll went far.
   */
  function act(keepLine = false): void {
    const host = viewport.current;
    if (host === null || !host.isConnected || host.clientHeight === 0) return;
    // Kept by the list itself, so a list with nothing to store, as in the records modal, has it too.
    const line = reading.current;
    const far = line !== null && Math.abs(host.scrollTop - line.at) >= host.clientHeight;
    if (!keepLine || line === null || far) {
      // Unmeasured rows give no line: the one read before them stays, unless it was left behind.
      if (!unmeasured()) reading.current = lineInSight();
      else if (far) reading.current = null;
    }
    if (memory === undefined) return;
    position.moved = true;
    position.placed = true;
    if (memory.returning() && !(memory.pending() === 'arriving' && previous.current?.items.length !== 0)) memory.back();
    record(onScreen());
  }

  /** Compares the scroll with where this list left it: a scroll of the user's ends a hold and is an act. */
  function readScroll(keepLine = false): void {
    const host = viewport.current;
    if (host === null || !host.isConnected || host.clientHeight === 0) return;
    const top = host.scrollTop;
    // A browser may drop the scroll of a hidden list: what it has when it shows is no one's act.
    const cause = !position.sized ? 'clamp' : scrollCause(
      { top: position.seen, left: 0 },
      { top, left: 0, maxTop: endOf(host), maxLeft: 0 },
    );
    position.sized = true;
    // A row held in place would undo even one pixel. The end of shorter content is the browser's.
    const atEnd = top < position.seen && top >= endOf(host);
    const small = hold.current !== null && !atEnd && Math.abs(top - position.seen) >= 1;
    if (cause === 'same' && !small && !atEnd) return;
    position.seen = top;
    if (cause === 'user' || (cause === 'same' && small)) {
      hold.current = null;
      act(keepLine);
    }
  }

  /**
   * Before a file's steps change. A file whose header is in sight keeps it where it is, so no
   * line in or below that file is held. Lines added at a button keep the line above the button,
   * unless a line above them is being read.
   */
  function holdFile(index: number, key: string, more: boolean, file: HTMLElement): void {
    const host = viewport.current;
    const line = reading.current;
    if (host === null) return;
    const { top, height } = host.getBoundingClientRect();
    if (more) {
      if (line !== null && (line.index < index || line.key === key)) return;
      const above = lastLine(file, top);
      reading.current = above === null ? null : {
        ...above, index, at: host.scrollTop,
        rowOffset: file.closest('li')!.getBoundingClientRect().top - top,
      };
    } else {
      const box = file.getBoundingClientRect();
      if (line !== null && line.index >= index && box.bottom > top && box.top < top + height) reading.current = null;
    }
  }

  /**
   * Before the user makes a reviewer's card taller or shorter: its top stays, by the line above it.
   * One whose top is out of sight, as at its lower end when it closes, comes under the file's header.
   */
  function holdHeight(card: HTMLElement): void {
    const host = viewport.current;
    const file = card.closest<HTMLElement>('.combine-view__diff');
    const row = card.closest('li');
    if (host === null || file === null || row === null || row.parentElement?.parentElement !== host) return;
    folding();
    const { top } = host.getBoundingClientRect();
    const edge = file.querySelector('h3')?.getBoundingClientRect().height ?? 0;
    const hidden = Math.max(0, top + edge - card.getBoundingClientRect().top);
    const index = Number(row.dataset.viewIndex);
    const line = [...file.querySelectorAll<HTMLElement>(LINE_ROWS)]
      .filter((each) => (each.compareDocumentPosition(card) & Node.DOCUMENT_POSITION_FOLLOWING) !== 0).at(-1);
    const above = line === undefined ? null : seenLine(file, line, top);
    // A card at the top of its file has no line above it: its file is held, or the card's own top.
    reading.current = above === null ? null : { ...above, offset: above.offset + hidden, index, at: host.scrollTop,
      rowOffset: row.getBoundingClientRect().top - top + hidden };
    if (above === null && hidden > 0) pinned.current = { at: items[index]!.at, delta: offsetWithin(card, row) - edge };
  }

  /** Opens a folded file; it is the last one opened, and a mark on it stays. Returns the folds from then on. */
  function unfold(file: BoundDiff, key: string): DiffFolds {
    if (openSteps(folds, key, file) > 0) return folds;
    const changed = new Map(folds.files);
    changed.delete(key);
    const next = { ...folds, files: changed.set(key, 1) };
    setFolds(next);
    keepDiffs(next, wrap);
    return next;
  }

  /** The file chosen in the tree, at the top of the list. Its row is held there while heights settle. */
  function showFile(index: number): void {
    const host = viewport.current;
    const item = items[index];
    const file = files[index];
    if (host === null || item === undefined || !file?.path) return;
    unfold(file, diffs[index]![0]!.key);
    // A new object, so a draw follows even when the row was the active one.
    setActive({ at: item.at, index });
    keyboardReveal.current = null;
    scrollTo(host, offsets[index]!);
    // Ends a return to an older place, and reads a line, which must not be held over the file.
    act();
    reading.current = null;
    hold.current = { at: item.at, offset: 0 };
    // Now, not at the next draw: a list with pages still arriving takes its place from the memory.
    record(heldPlace());
    readViewport();
  }

  /**
   * Goes to a comment: its first line under the header, with the file opened as far as that takes,
   * or the file's top when the lines are lost. It is held there as a file chosen in the tree is.
   */
  function showLine(anchor: DiffAnchor): void {
    const { place, node } = locate(anchor, { files: inDiff, subject, complete });
    if (node === undefined) return;
    const index = files.indexOf(node);
    if (place.at === 'here' || place.at === 'moved') showAt(index, place.side, place.section, place.start);
    else if (place.at === 'outdated' || place.at === 'hidden') showFile(index);
  }

  /** Goes to a reviewer's thread: to its line, or to its card where it is at the top of its file. */
  function showThread(link: string): void {
    const index = files.findIndex((file) => file?.threads?.items.some(({ url }) => url === link));
    const file = files[index];
    if (!file?.path) return;
    const { placed: under, listed } = placeThreads(file);
    const at = under.find(({ thread }) => thread.url === link);
    if (at !== undefined) showAt(index, at.side, at.section, at.end);
    else {
      // Held by the card, as one that is read is: those over it take their height as their texts are drawn.
      const { id } = listed.find(({ thread }) => thread.url === link)!.thread;
      showPlace(index, {
        id: parsedFile(file).id, side: 'new', n: 0, section: 0, offset: 0,
        card: { id: `thread:${id}`, offset: headerHeight(file, geometry.frame) },
      }, 0);
    }
    if (!reviewsHidden) return;
    if (popup) unstoredReviews.hidden = false;
    setReviewsHidden(false);
    // Last, since unfolding the file stores them as hidden.
    keepDiffs(unfold(file, diffs[index]![0]!.key), wrap, tree, false);
  }

  function showAt(index: number, side: Side, section: number, n: number): void {
    const file = files[index];
    if (file == null) return;
    const at = { id: parsedFile(file).id, side, n, section, offset: 0 };
    const columns = columnsAt(geometry.frame);
    const above = lineIndex(rowsOf(parsedFile(file), file.binary === true, columns), at);
    const line: LinePlace = { ...at,
      offset: headerHeight(file, geometry.frame) + LINE_HEIGHT * Math.min(above, LINES_ABOVE) };
    // By the lines alone. Once the line is mounted it is put where it belongs.
    showPlace(index, line, line.offset - headerHeight(file, geometry.frame) - LINE_HEIGHT * above);
  }

  /** Scrolls the row there and holds the line, or the card, at its place in the viewport. */
  function showPlace(index: number, line: LinePlace, rowOffset: number): void {
    const host = viewport.current;
    const item = items[index];
    const file = files[index];
    if (host === null || item === undefined || file == null) return;
    const key = diffs[index]![0]!.key;
    // As many steps as the line needs come with its hold.
    unfold(file, key);
    setActive({ at: item.at, index });
    keyboardReveal.current = null;
    scrollTo(host, offsets[index]! - rowOffset);
    act();
    reading.current = { ...line, key, index, rowOffset, at: host.scrollTop };
    hold.current = { at: item.at, offset: rowOffset, line, left: sideways.get(key) ?? 0 };
    record(heldPlace());
    readViewport();
  }

  function revealRow(host: HTMLElement, index: number): void {
    releaseHold();
    adopt(index);
    scrollTo(host, reveal(offsets, index, host.scrollTop, host.clientHeight));
    // Focus given back to a row counts as a key on it.
    act();
    readViewport();
  }

  function move(index: number, origin: 'keyboard' | 'pointer'): void {
    const host = viewport.current;
    if (host === null) return;
    const next = Math.min(items.length - 1, Math.max(0, index));
    const item = items[next];
    if (item === undefined) return;
    releaseHold();
    if (origin === 'keyboard') adopt(next);
    // A click in a list of files adopts its row and leaves the reader where they are.
    if (!fill || origin === 'keyboard') scrollTo(host, reveal(offsets, next, host.scrollTop, host.clientHeight));
    keyboardReveal.current = origin === 'keyboard' ? { at: item.at, top: host.scrollTop } : null;
    if (origin === 'keyboard') act();
    readViewport();
    focusPending.current = !focusRow(next);
  }

  /** Takes up folds that change one file, null where it isn't mounted, without moving what is read. */
  function changeFile(index: number, key: string, next: DiffFolds, file: HTMLElement | null): void {
    folding();
    const node = diffs[index]?.find((diff) => diff.key === key)?.node;
    const before = node === undefined ? 0 : openSteps(folds, key, node);
    const steps = node === undefined ? next.files.get(key) ?? 0 : openSteps(next, key, node);
    if (file !== null) holdFile(index, key, before > 0 && steps > before, file);
    if (steps === 0) {
      if (file !== null) pinStuck(index, file);
      if (reading.current?.key === key) reading.current = null;
    }
    // What is in sight after this is where the user reads, though the scroll may not move.
    position.dirty = true;
    setFolds(next);
    keepDiffs(next, wrap);
  }

  function markFile(index: number, file: HTMLElement | null): void {
    const node = files[index];
    if (!fill || !node?.path || isAbsent(node)) return;
    // Another list without stored state may have added marks to the ones they share.
    const base = memory === undefined ? { ...folds, viewed: readUnstoredMarks() } : folds;
    const { key } = diffs[index]![0]!;
    changeFile(index, key, withViewed(base, node, key, !isViewed(folds.viewed, node)), file);
  }

  function markFromTree(index: number): void {
    markFile(index, viewport.current?.querySelector<HTMLElement>(
      `:scope > ul > li[data-view-index="${index}"] .combine-view__diff`,
    ) ?? null);
  }

  useLayoutEffect(() => {
    changeSteps.current = (key, steps, file) => {
      const row = file.closest('li');
      if (row === null) return;
      const index = Number(row.dataset.viewIndex);
      const node = diffs[index]?.find((diff) => diff.key === key)?.node;
      const changed = new Map(folds.files);
      // The newest fold is last, so the oldest is what a full store drops. A viewed file starts
      // folded, so folding it stores nothing that would outlast its mark.
      changed.delete(key);
      if (steps > 0 || node === undefined || !isViewed(folds.viewed, node)) changed.set(key, steps);
      changeFile(index, key, { ...folds, files: changed }, file);
    };
    changeViewed.current = (file) => {
      const row = file.closest('li');
      if (row !== null) markFile(Number(row.dataset.viewIndex), file);
    };
    cardHeld.current = holdHeight;
    stripMoved.current = () => {
      releaseHold();
      act();
    };
  });

  /** Left and Right fold and unfold a file row, as Enter and Space do where the row has no click. V marks it viewed. */
  function fileKey(event: KeyboardEvent, index: number, row: HTMLElement): boolean {
    const item = items[index]!;
    const file = files[index];
    const name = normalizeViewKey(event);
    if (file == null || !file.path || name === null || Object.hasOwn(item.on?.key ?? {}, name)) return false;
    if (name === 'Tab') {
      const lines = row.querySelector<HTMLElement>('.combine-view__diff-body');
      if (lines === null || !linesAreNext(row, lines) || !tabTo(lines)) return false;
      typeAhead.reset();
      claimViewEvent(event);
      return true;
    }
    if (name === 'v' && fill) {
      typeAhead.reset();
      claimViewEvent(event);
      markFile(index, row.querySelector<HTMLElement>('.combine-view__diff'));
      return true;
    }
    const { key } = diffs[index]![0]!;
    const steps = openSteps(folds, key, file);
    const clicks = item.on?.click !== undefined || file.on?.click !== undefined;
    const next = name === 'ArrowLeft' ? 0
      : name === 'ArrowRight' ? Math.max(1, steps)
      : (name === 'Enter' || name === 'Space') && !clicks ? Number(steps === 0)
      : null;
    if (next === null) return false;
    typeAhead.reset();
    claimViewEvent(event);
    const drawn = row.querySelector<HTMLElement>('.combine-view__diff');
    if (next !== steps && drawn !== null) setSteps(key, next, drawn);
    return true;
  }

  const track = useViewEvents<HTMLUListElement>((event) => {
    const list = viewport.current?.firstElementChild;
    if (!(list instanceof HTMLElement)) return;
    const row = directRow(list, event.target);
    if (row === null) return;
    const index = Number(row.dataset.viewIndex);
    const item = items[index];
    if (item === undefined || item.at !== row.dataset.viewAt) return;
    // Folding changes only what is shown, so it works on greyed content too, as the header button does.
    if (event instanceof KeyboardEvent && event.target === row && plainViewKey(event)
      && fileKey(event, index, row)) return;
    if (interaction?.enabled() === false) return;
    if (event instanceof MouseEvent) {
      const trigger = viewPointerTrigger(event);
      if (trigger === null) return;
      releaseHold();
      const before = heldReveals.current;
      const focusFirst = trigger.kind === 'click' && offersRowDetail(interaction, item.on, item.at);
      if (trigger.kind === 'click') adopt(index);
      if (focusFirst) row.focus(NO_SCROLL);
      dispatchViewEvent(interaction, item.on, event, 'authored',
        focusFirst ? { at: item.at, element: row, record: resolvePointer(records, item.at) } : undefined);
      if (trigger.kind === 'click' && row.parentElement === list && row.dataset.viewIndex === String(index)
        && row.dataset.viewAt === item.at && viewElementIsLive(row)) {
        typeAhead.reset();
        if (focusFirst) {
          if (!fill && heldReveals.current === before && viewport.current !== null) {
            const host = viewport.current;
            scrollTo(host, reveal(offsets, index, host.scrollTop, host.clientHeight));
            readViewport();
          }
        } else if (heldReveals.current === before) move(index, 'pointer');
        else {
          // Intake revealed a new held match during dispatch. Focus the clicked row without undoing it.
          focusPending.current = false;
          row.focus(NO_SCROLL);
        }
      }
      // After any reveal, so the position is the row as the click left it.
      if (trigger.kind === 'click') act();
      return;
    }
    if (event.isComposing) return;
    const onRow = event.target === row;
    if (plainViewKey(event)) {
      let next: number | undefined;
      switch (event.key) {
        case 'ArrowUp': next = index - 1; break;
        case 'ArrowDown': next = index + 1; break;
        case 'Home': next = 0; break;
        case 'End': next = items.length - 1; break;
        case 'PageUp':
        case 'PageDown': {
          const sign = event.key === 'PageUp' ? -1 : 1;
          const page = rowAt(offsets, offsets[index]! + sign * geometry.height);
          next = geometry.height === 0 ? index + sign * 10
            : sign < 0 ? Math.min(page, index - 1) : Math.max(page, index + 1);
          break;
        }
        case 'Enter':
        case 'Escape':
          if (onRow && !event.repeat) {
            typeAhead.reset();
            act();
            dispatchViewEvent(interaction, item.on, event, event.key === 'Enter' ? 'activate' : 'clear',
              { at: item.at, element: row, record: resolvePointer(records, item.at) });
          }
          return;
      }
      if (next !== undefined) {
        if (!onRow) return;
        typeAhead.reset();
        claimViewEvent(event);
        move(next, 'keyboard');
        return;
      }
    }
    if (dispatchViewEvent(interaction, item.on, event) || !onRow) return;
    const match = typeAhead.find(event, index, items.length, (i) => firstCollectionText(items[i]!.item));
    if (match !== -1) {
      claimViewEvent(event);
      move(match, 'keyboard');
    }
  });

  const placeIn = (file: BoundDiff, line: LinePlace) =>
    placeNow(file, line, placed.get(file), reviewsHidden, headerHeight(file, geometry.frame));

  /**
   * A stored line is looked for in the diff it was read in; any other starts at its top. False when
   * the file is shown from its top instead of where the place says.
   */
  function restoreLine(index: number, own: boolean, place: RowPlace, restored: DiffFolds): boolean {
    const file = files[index]!;
    const key = diffs[index]![0]!.key;
    const line = own && place.line !== undefined ? placeIn(file, place.line) : null;
    const steps = openSteps(restored, key, file);
    // With no line there is no telling whether the file changed, so only a place in its header holds.
    if (own && place.line === undefined && place.offset > -RENAME_HEADER_HEIGHT) return true;
    if (line === null || steps === 0) {
      reading.current = null;
      hold.current!.offset = 0;
      return false;
    }
    reading.current = { ...line, key, index, rowOffset: place.offset, at: viewport.current!.scrollTop };
    hold.current = { ...hold.current!, line, left: place.left };
    sideways.set(key, place.left);
    // A file already drawn has read its strip before this; one drawn later reads the map.
    const strip = viewport.current!.querySelector<HTMLElement>(
      `:scope > ul > li[data-view-index="${index}"] .combine-view__diff-scroll`,
    );
    if (strip !== null) strip.scrollLeft = place.left;
    return true;
  }

  /**
   * The scroll that puts the line being read back where it was, less what was scrolled since it
   * was read. A file whose diff changed, or that is gone, is shown from its top. `restored` are the
   * folds as this draw leaves them.
   */
  function holdLine(host: HTMLElement, top: number, refreshed: boolean, restored: DiffFolds): number {
    let line = reading.current;
    owed.current = false;
    if (line === null || geometry.height === 0 || items.length === 0) return top;
    // A browser clamping to shorter content isn't a scroll of anyone's.
    const end = endOf(host);
    const scrolled = host.scrollTop < line.at && Math.abs(host.scrollTop - end) <= 1 ? 0 : host.scrollTop - line.at;
    line = { ...line, ...moved(line, -scrolled), rowOffset: line.rowOffset - scrolled, at: host.scrollTop };
    reading.current = line;
    const { key } = line;
    // Its own row first: a custom View can list one path twice.
    const drawsIt = (found: typeof diffs[number] | undefined) => found?.some((diff) => diff.key === key) === true;
    const index = drawsIt(diffs[line.index]) ? line.index : diffs.findIndex(drawsIt);
    const gone = () => {
      reading.current = null;
      hold.current = null;
      return offsets[Math.min(index === -1 ? line!.index : index, items.length - 1)]!;
    };
    if (index === -1) return refreshed ? gone() : top;
    const node = diffs[index]!.find((diff) => diff.key === key)!.node;
    const steps = openSteps(restored, line.key, node);
    const now = steps === 0 ? null : placeIn(node, line);
    if (now === null) {
      if (refreshed) return gone();
      // The card read is hidden, and it was at the top of its file.
      if (steps > 0) reading.current = null;
      return top;
    }
    line = { key, index, rowOffset: line.rowOffset, at: line.at, ...now };
    reading.current = line;
    const row = host.querySelector(`:scope > ul > li[data-view-index="${index}"]`);
    const width = fill ? geometry.frame : row?.querySelector<HTMLElement>('.combine-view__diff')?.offsetWidth ?? 0;
    const needed = stepsFor(node, line, columnsAt(width));
    if (needed > steps) setFolds({ ...restored, files: new Map(restored.files).set(line.key, needed) });
    const hostTop = host.getBoundingClientRect().top;
    const element = row === null || line.card !== undefined ? null : findLine(row, key, line);
    const by = row !== null && line.card !== undefined ? cardMoved(row, key, line.card, hostTop)
      : element === null ? null : element.getBoundingClientRect().top - hostTop - line.offset;
    owed.current = by === null;
    if (by === null) return refreshed ? offsets[index]! - line.rowOffset : top;
    return Math.abs(by) < 1 ? host.scrollTop : host.scrollTop + by;
  }

  useLayoutEffect(() => {
    const host = viewport.current;
    if (host === null) return;
    const before = previous.current;
    if (memory !== undefined && host.isConnected && host.clientHeight === 0 && position.sized) {
      memory.leave();
      position.sized = false;
    }
    const refreshed = before !== null && before.records !== records;
    /** Rows, their heights or the panel changed; any other draw is a scroll, or nothing. */
    const changed = refreshed
      || (before !== null && (before.offsets !== offsets || before.height !== geometry.height));
    const loose = unmeasured();
    readScroll(changed || loose);
    const returning = memory?.returning() === true;
    const returned = memory?.returned() === true;
    /** The folds to restore a line by: late stored ones aren't drawn yet. */
    let drawnFolds = folds;
    // What the user moved is what the memory holds, moved here or in the records modal. A list
    // returning takes it, and one handed a new sites object, which brings stored state that arrived
    // late.
    if (returning || position.seeded !== context?.sites) {
      const late = position.seeded !== context?.sites;
      position.seeded = context?.sites;
      const now = memory?.read();
      if (late && now?.diff !== undefined) {
        drawnFolds = foldsFrom(now.diff);
        setFolds(drawnFolds);
        setWrap(now.diff.wrap === true);
        setTree(now.diff.tree);
        setReviewsHidden(now.diff.reviews === 'hidden');
      }
      if (now?.moved === true) {
        position.spot = now.place;
        position.moved = true;
      }
    }
    const scrollTop = host.scrollTop;
    // Rows whose new height isn't known yet can make the content so short that the browser moved the
    // scroll. The rows are kept from where it was before.
    const clamped = before !== null && before.offsets !== offsets && position.sized && scrollTop < geometry.top
      && scrollTop >= endOf(host) - 1;
    const readTop = clamped ? geometry.top : scrollTop;
    const keyboard = keyboardReveal.current;
    const destination = keyboard?.top === readTop ? positions.get(keyboard.at) : undefined;
    if (destination === undefined) keyboardReveal.current = null;
    let nextTop = readTop;
    // Keep the same first visible item at the same point in the viewport as estimates settle.
    if (before !== null && before.offsets !== offsets && before.height > 0) {
      const first = rowAt(before.offsets, readTop);
      const at = before.items[first]?.at;
      const next = at === undefined ? undefined : positions.get(at);
      if (next !== undefined) nextTop += offsets[next]! - before.offsets[first]!;
      // Another width gives every row another height, and most are measured only once they are near.
      // The row at the top is held until they are; a scrollbar that came or went isn't a new width.
      // A line being read is held by itself.
      const offset = before.offsets[first]! - readTop;
      if (at !== undefined && before.frame > 0 && before.frame !== geometry.frame && reading.current === null
        && (!drawsDiffs || offset > -RENAME_HEADER_HEIGHT)) {
        hold.current ??= { at, offset, resized: true };
      }
    }
    const changedData = (selected !== -1 || hold.current !== null) && before !== null && before.records !== records
      && (before.items.length !== items.length || items.some(({ at }, index) =>
        before.items[index]?.at !== at
        || !sameSelectionValue(resolvePointer(before.records, at), resolvePointer(records, at)),
      ));
    const heldChanged = !sameSelectionValue(before?.selection?.held, selection?.held);
    if (changedData || heldChanged) hold.current = null;
    const appeared = before !== null && heldChanged;
    const resent = selection?.resent === true;
    const chosen = appeared && !resent && before.selection !== undefined && selection?.held !== undefined;
    // A list has no wait for layout of its own: without a height it is returning again.
    const { quiet, ...pending } = selectionReveal(position.reveal, {
      returning, returned, appeared, chosen, resent, shownAgain: false,
    });
    position.reveal = pending;
    const seek = pending.wanted && selected !== -1 && geometry.height > 0;
    const laidOut = memory !== undefined && geometry.height > 0 && host.clientHeight > 0;
    position.dirty ||= before === null || (before.rowKeys !== rowKeys && (before.items.length !== items.length
      || items.some(({ at }, index) => before.items[index]?.at !== at || before.rowKeys[index] !== rowKeys[index])));
    /** The row a returning list found its file in, which becomes the active one. */
    let readRow: number | undefined;
    /** A stored line was just taken up. */
    let restored = false;
    /** The file arrived at is shown from its top: the stored place isn't what is on screen. */
    let fromTop = false;
    /** The row a returning list is back at, once no more rows are arriving. */
    let arrived: ReturnType<typeof resolvePlace> = null;
    if (laidOut && items.length > 0 && !seek && position.spot !== null && (returning || !position.placed)) {
      const pending = returning ? memory.pending() : null;
      const found = resolvePlace(position.spot, rowKeys, pending, returning);
      if (found === null) {
        hold.current = null;
        if (pending === 'more') nextTop = 0;
      } else if (returning || found.by !== 'index' || (position.spot.key === null && position.moved)) {
        // A newer draw where no row survived, or that nobody moved, starts as any new list does.
        hold.current = { at: items[found.index]!.at, offset: found.by === 'top' ? 0 : position.spot.offset };
        if (files[found.index] != null && found.by !== 'top') {
          readRow = found.index;
          fromTop = !restoreLine(found.index, found.by === 'key' || position.spot.key === null, position.spot, drawnFolds);
          restored = true;
        }
        if (returning && pending !== 'arriving') arrived = found;
      }
    }
    let revealHeld = false;
    if (selected !== -1 && !quiet) {
      if (heldChanged) heldReveals.current += 1;
      const boxChanged = before?.offsets[selected] !== offsets[selected]
        || before?.offsets[selected + 1] !== offsets[selected + 1] || before?.height !== geometry.height;
      const wasVisible = before !== null && before.offsets[selected]! < readTop + before.height
        && before.offsets[selected + 1]! > readTop;
      // An ordinary scroll may measure more rows. Treat that as a selection reveal only if the
      // selected row was already visible and its geometry changed.
      revealHeld = seek || before?.selected !== selected || before.selection?.pointer !== selection?.pointer
        || heldChanged || changedData
        || (destination === undefined && boxChanged && (wasVisible || before?.height === 0));
    }
    if (seek) hold.current = null;
    const held = hold.current;
    if (held !== null) {
      // Rows measured above it move the held row; follow it instead of revealing the selection.
      const at = positions.get(held.at)!;
      nextTop = offsets[at]! - held.offset;
      // A row now too short to reach the view from there keeps its end in sight.
      if (files[at] == null && nextTop >= offsets[at + 1]!) nextTop = offsets[at + 1]! - ESTIMATE;
      keyboardReveal.current = null;
    } else if (revealHeld && !(fill && offsets[selected]! < nextTop + geometry.height
      && offsets[selected + 1]! > nextTop)) {
      // A list of files never moves for a row already in view: a file is taller than the panel.
      nextTop = reveal(offsets, selected, nextTop, geometry.height);
      keyboardReveal.current = null;
    } else if (destination !== undefined && (before?.offsets !== offsets || before.height !== geometry.height)) {
      // A keyboard jump can mount previously estimated rows. Keep the destination in view
      // while they settle, unless the viewport has since moved away from our own scroll.
      nextTop = reveal(offsets, destination, nextTop, geometry.height);
    }
    const pin = pinned.current;
    pinned.current = null;
    // A selection just shown, a key's move and a pinned header each say where the list is.
    if (pin !== null || revealHeld || destination !== undefined) reading.current = null;
    // Held only when something moved under it: a scroll the list didn't make is never undone.
    const holding = changed || loose || restored || owed.current || hold.current?.line !== undefined;
    if (holding) nextTop = holdLine(host, nextTop, refreshed, drawnFolds);
    const pinnedIndex = pin === null ? undefined : positions.get(pin.at);
    if (pin !== null && pinnedIndex !== undefined) nextTop = offsets[pinnedIndex]! + pin.delta;
    const scrollHeight = pageEnd == null ? total : Math.max(total, host.scrollHeight);
    nextTop = Math.max(0, Math.min(nextTop, scrollHeight - geometry.height));
    if (nextTop !== scrollTop) scrollTo(host, nextTop);
    if (keyboardReveal.current !== null) keyboardReveal.current.top = host.scrollTop;
    previous.current = { offsets, items, height: geometry.height, frame: geometry.frame, rowKeys, selected, selection, records };
    if (revealHeld) position.dirty = true;
    if (laidOut && items.length === 0) {
      // The rows that come back get the position again.
      position.placed = false;
    } else if (laidOut) {
      position.placed = true;
      const freshlyShown = pending.fresh && revealHeld;
      if (revealHeld) pending.fresh = false;
      if (seek) {
        pending.wanted = false;
        // A new selection shown to a list still returning is where the user now reads.
        if (returning) act();
      }
      if (arrived !== null) {
        memory.back();
        // A row returned to keeps its own offset, which this height may not have let it reach.
        record(arrived.by === 'top' || position.spot === null ? onScreen()
          : fromTop ? heldPlace()
          : { ...position.spot, key: rowKeys[arrived.index] ?? null, index: arrived.index, order: rowKeys });
      } else if (!returning && position.dirty && !loose) {
        // A new selection shown is where the user now reads.
        record(freshlyShown ? onScreen() : withKeptTop(heldPlace() ?? onScreen(), memory.read()));
      }
    }
    // The line is read again after any other draw, but not while a place is being held: its rows
    // may not have settled.
    if (hold.current === null && !loose) {
      if (holding) reading.current ??= lineInSight();
      else reading.current = lineInSight();
    }
    if (reading.current !== null) reading.current.at = host.scrollTop;
    // A jump is recorded before the lines it lands on are mounted.
    if (laidOut && !returning && hold.current === null && reading.current !== null && position.moved
      && position.spot !== null && position.spot.line === undefined) record(onScreen());
    // The row the focus goes to is the active one, whatever is being read.
    if (items.length > 0) adopt(refocusIndex === -1 ? readRow ?? activeIndex : activeIndex);
    if (refocus !== null) giveFocusBack(host, refocus, readRow ?? activeIndex);
    else if (before === null) {
      const left = context?.sites.focused?.get(path);
      if (left !== undefined) setRefocus(left);
    }
    const focused = lastFocus.current;
    if (focused !== null && !host.contains(focused)) {
      lastFocus.current = null;
      if (host.ownerDocument.activeElement === host.ownerDocument.body && focusRow(activeIndex)) {
        focusPending.current = false;
      }
    }
    if (treeFocus.current && !treeShown) {
      treeFocus.current = false;
      if (host.ownerDocument.activeElement === host.ownerDocument.body) focusRow(activeIndex);
    }
    if (focusPending.current && focusRow(activeIndex)) focusPending.current = false;
    finishRestore.current = () => {
      if (restore.current === null || restore.current.frame !== null) return;
      const { held, current, fallback } = restore.current;
      const index = matchingRef(held);
      if (!current() || (index !== -1 && focusRow(index))) restore.current = null;
      else if (index === -1 || index === activeIndex) {
        restore.current = null;
        fallback();
      } else {
        revealRow(host, index);
      }
    };
    finishRestore.current();
    measureAttached();
    // This draw took up a hold, or ended one, after the tree was drawn.
    if (treeShown && fileRead() !== drawnRead) redraw({});
  });

  // A panel draws a newer result as a new list, which takes the focus in the same commit or not at all.
  const leaveFocus = useRef(() => {});
  useLayoutEffect(() => {
    leaveFocus.current = () => {
      const kept = path.includes('/items/') ? undefined : context?.sites.focused;
      const place = kept === undefined ? null : focusPlace();
      if (kept === undefined || place === null) return;
      kept.set(path, place);
      queueMicrotask(() => kept.delete(path));
    };
  });
  useLayoutEffect(() => () => leaveFocus.current(), []);

  useLayoutEffect(() => {
    const host = viewport.current;
    if (host === null || selection === undefined || rowsKey === undefined) return;
    return registerViewRows(host, {
      key: rowsKey,
      restore(held, current, fallback) {
        const index = matchingRef(held);
        if (index === -1 || !current()) return false;
        revealRow(host, index);
        if (!focusRow(index)) {
          // Let the newly revealed virtual row commit. Resolve its Ref again before focusing.
          const frame = requestAnimationFrame(() => {
            if (restore.current?.frame !== frame) return;
            restore.current.frame = null;
            finishRestore.current();
          });
          restore.current = { held, current, fallback, frame };
        }
        return true;
      },
    });
  });
  useLayoutEffect(() => () => {
    const request = restore.current;
    restore.current = null;
    if (request !== null) {
      if (request.frame !== null) cancelAnimationFrame(request.frame);
      queueMicrotask(request.fallback);
    }
  }, []);

  const goTo: GoTo = (anchor, to) => {
    if (to !== 'thread') showLine(anchor);
    else if (anchor.about?.url != null) showThread(anchor.about.url);
  };
  const reach = useRef(goTo);
  useLayoutEffect(() => { reach.current = goTo; });
  const toThread = useRef(showThread);
  useLayoutEffect(() => { toThread.current = showThread; });
  const bringThread = useCallback((link: string) => toThread.current(link), []);
  const offerReach = fill ? comments?.reach : undefined;
  useLayoutEffect(() => offerReach?.((anchor, to) => reach.current(anchor, to)), [offerReach]);

  const toRow = useRef((_index: number) => {});
  useLayoutEffect(() => {
    toRow.current = (index) => {
      if (viewport.current !== null) revealRow(viewport.current, index);
    };
  });
  useLayoutEffect(() => (drawsTexts ? texts?.list(path, (index) => toRow.current(index)) : undefined), [drawsTexts, path, texts]);

  // One set of functions, so a draw that changes nothing the tree shows doesn't draw it.
  const treeActs = useRef({ show: showFile, view: markFromTree });
  useLayoutEffect(() => { treeActs.current = { show: showFile, view: markFromTree }; });
  const [onTree] = useState(() => ({
    show: (index: number) => treeActs.current.show(index),
    view: (index: number) => treeActs.current.view(index),
    collapse: (folder: string, on: boolean) => setCollapsed((old) => {
      const next = new Set(old);
      if (on) next.add(folder);
      else next.delete(folder);
      return next;
    }),
  }));

  const scroller = (
    <div className="combine-view__list-scroll" data-testid="view-list" data-view-rows="" data-fill={fill || undefined}
      ref={viewport} onScroll={(event) => {
      if (event.target !== event.currentTarget) return;
      readScroll();
      if (keyboardReveal.current?.top !== event.currentTarget.scrollTop) keyboardReveal.current = null;
      readViewport();
    }}>
      <ul
        className="combine-view__list"
        role="list"
        ref={track}
        style={{ height: total }}
        onFocus={(event) => {
          const row = directRow(event.currentTarget, event.target);
          if (row === null) return;
          if (event.nativeEvent.target !== row || row.dataset.viewAt !== keyboardReveal.current?.at) {
            keyboardReveal.current = null;
          }
          lastFocus.current = event.target;
          adopt(Number(row.dataset.viewIndex));
        }}
        onBlur={(event) => {
          if (!event.currentTarget.contains(event.relatedTarget) && event.target.isConnected) {
            lastFocus.current = null;
            keyboardReveal.current = null;
          }
        }}
      >
        {drawnItems.map(({ index, child }) => {
          const item = items[index]!;
          const file = files[index];
          const named = file?.path ? file : undefined;
          return (
            <ListRow
              key={item.at}
              item={item}
              record={resolvePointer(records, item.at)}
              index={index}
              count={items.length}
              selected={index === selected}
              active={index === activeIndex}
              top={offsets[index]!}
              diffs={diffs[index]!.length === 0 ? undefined : {
                width: fill ? geometry.frame : null,
                near: nearWindow(top, geometry.height, offsets[index]!, offsets[index + 1]! - offsets[index]!),
                folds, repeats, setSteps, toggleViewed: fill ? toggleViewed : undefined, sideways, wrap, reading, movedSideways,
                refocus: index === refocusIndex ? refocus! : undefined,
                cards: file == null ? undefined : placed.get(file), cardsMoved, cardPressed,
                reviewsHidden, opened, holdCard, threads, showThread: bringThread,
              }}
              file={named}
              folded={named !== undefined && openSteps(folds, diffs[index]![0]!.key, named) === 0}
              viewed={named !== undefined && isViewed(folds.viewed, named)}
            >
              {child}
            </ListRow>
          );
        })}
      </ul>
      {pageEnd}
    </div>
  );
  // Only the root list can fill its panel. Its box is there from the start, since adding it when the
  // files arrive would mount the scroller again.
  if (path !== '') return scroller;
  return (
    <>
      {fill && (
        <DiffToolbar path={path} count={inDiff.length} reviews={reviews} reviewsHidden={reviewsHidden} onReviews={toggleReviews} open={anyOpen} wrap={wrap} tree={treeOffered ? treeShown : undefined}
          onTree={toggleTree} onWrap={toggleWrap} onFoldAll={foldable ? foldAll : undefined} />
      )}
      <div className="combine-view__diff-frame" data-fill={fill || undefined} ref={frame}>
        {treeShown && (
          <DiffTree files={files} cards={placed} viewed={folds.viewed} collapsed={collapsed} current={drawnRead} held={treeFocus}
            refocus={refocus?.tree} onCollapse={onTree.collapse} onShow={onTree.show} onView={onTree.view} />
        )}
        {scroller}
      </div>
    </>
  );
}
