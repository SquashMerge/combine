/** What comments draw over a document, a diagram or a record's texts: the button on what is picked, the marks beside it and their card. */
import {
  Fragment, type KeyboardEvent, type RefObject, useCallback, useEffect, useLayoutEffect, useRef, useState,
} from 'react';
import { flushSync } from 'react-dom';
import type { DecimalU64 } from '../model/ids';
import type { CardAction } from '../renderers/view/diffComments';
import { CommentBody } from '../renderers/view/CommentBody';
import { ignoreDoubleClick } from './doubleClick';
import { DiagramDrawing, type Parts, type PickedPart } from './diagramParts';
import { MarkdownDrawing } from './drawing';
import { endsWith } from '../renderers/view/viewTexts';
import { FIGURE_EVENT } from './figure';
import { offsetOf, rangeOf } from './findInText';
import { tint } from './highlights';
import { focusFallback, ownerOf, Quote } from './RequestThread';
import { TextsDrawing, viewOf } from './textsDrawing';
import type { DrawnAnchor, PassageComments, PlacedComment } from './usePassageComments';
import './panelComments.css';

/** The height of a mark: two that would lie over each other are one. */
const MARK = 20;
/** Between what a comment is on and its card, and around a card in the view. */
const GAP = 4;
/** The least room a card is put into beside its passage. Below that it covers the passage. */
const CARD_MIN = 120;
/** How long a card's buttons take no click after something else moved them. */
const SETTLE_MS = 500;
/** How long after a press the card's next change is taken for its answer. */
const OWN_MS = 2_000;
/** How long after that change the card may still move from it. */
const DRAWN_MS = 50;

/** Where the card is: its room is as it was found when the card was opened, so that scrolling moves only the page. */
interface CardPlace {
  side: 'below' | 'above' | 'over';
  room: number;
  top: number;
}

/** A box around a part of a diagram, or around one that hides text: there is none to tint. */
interface Outline {
  top: number;
  left: number;
  width: number;
  height: number;
  /** `picked`: the open box or card is on it. */
  look: 'comment' | 'picked' | 'over';
}

const outline = (box: DOMRect, page: DOMRect, look: Outline['look']): Outline => ({
  top: Math.round(box.top - page.top), left: Math.round(box.left - page.left),
  width: Math.round(box.width), height: Math.round(box.height), look,
});

const Outlines = ({ of }: { of: readonly Outline[] }) => of.map(({ look, ...style }, at) => (
  <div key={at} className="panel-comments-outline" data-look={look} aria-hidden="true" style={style} />
));

interface Layout {
  /** The marks from the top, each with its comments. */
  marks: readonly { top: number; ids: readonly DecimalU64[] }[];
  card: CardPlace | null;
  outlines: readonly Outline[];
}

const EMPTY: Layout = { marks: [], card: null, outlines: [] };

/** An Escape that nothing with the focus gets, as the focus is nowhere. */
const isLooseEscape = (event: globalThis.KeyboardEvent): boolean =>
  event.key === 'Escape' && !event.defaultPrevented && !event.isComposing && event.keyCode !== 229
  && event.target === document.body && document.querySelector('[role="dialog"], [role="alertdialog"]') === null;

/** The mark an open card belongs to: that of its first comment that still has one. */
function markOfCard<M extends { ids: readonly DecimalU64[] }>(marks: readonly M[], open: readonly DecimalU64[]): M | undefined {
  for (const id of open) {
    const found = marks.find(({ ids }) => ids.includes(id));
    if (found !== undefined) return found;
  }
  return undefined;
}

export function PanelComments({ drawing, scroller, comments }: {
  drawing: MarkdownDrawing | DiagramDrawing | TextsDrawing;
  scroller: RefObject<HTMLElement | null>;
  comments: PassageComments;
}) {
  const { placed, picked, editing, pick, act, off, reach } = comments;
  const layer = useRef<HTMLDivElement>(null);
  const card = useRef<HTMLDivElement>(null);
  /** The comments whose card is open: those of one mark. */
  const [open, setOpen] = useState<readonly DecimalU64[]>([]);
  /** How often the user has opened a card. */
  const opened = useRef(0);
  const [layout, setLayout] = useState<Layout>(EMPTY);
  const view = useRef<{ width: number; height: number } | null>(null);
  const byId = new Map(placed.map((each) => [each.card.id, each]));
  const groups = layout.marks.map(({ top, ids }) => ({ top, ids, on: ids.flatMap((id) => byId.get(id) ?? []) }))
    .filter(({ on }) => on.length > 0);
  const openGroup = markOfCard(groups, open);
  const shown = openGroup?.on;

  /** Reads where everything is, unless the panel is hidden. It writes nothing to the page. */
  const measure = useCallback((): Layout | null => {
    const page = layer.current?.getBoundingClientRect();
    const around = scroller.current;
    if (page === undefined || around === null || around.clientHeight === 0) return null;
    const found = placed.flatMap((each) => {
      const box = each.spot.top();
      return box === null ? [] : [{ each, box, top: box.top - page.top }];
    }).sort((a, b) => a.top - b.top || Number(a.each.card.id) - Number(b.each.card.id));
    const marks: { top: number; ids: DecimalU64[]; on: typeof found }[] = [];
    for (const one of found) {
      const last = marks.at(-1);
      const { id } = one.each.card;
      if (last === undefined || one.top - last.top >= MARK) marks.push({ top: one.top, ids: [id], on: [one] });
      else {
        last.ids.push(id);
        last.on.push(one);
      }
    }
    const size = { width: around.clientWidth, height: around.clientHeight };
    const resized = view.current?.width !== size.width || view.current.height !== size.height;
    view.current = size;
    const of = markOfCard(marks, open);
    const near = [...(picked === null ? [] : [picked]), ...(of?.on ?? []).map(({ each }) => each.spot)];
    const outlined = [
      ...placed.filter(({ card: each, spot }) => !each.finished && !near.includes(spot)).map(({ spot }) => ({ spot, look: 'comment' as const })),
      ...near.map((spot) => ({ spot, look: 'picked' as const })),
    ];
    return {
      outlines: outlined.flatMap(({ spot, look }) => spot.boxes().map((box) => outline(box, page, look))),
      marks: marks.map(({ top, ids }) => ({ top: Math.round(top), ids })),
      card: of === undefined || card.current === null ? null : placeCard(of.on),
    };

    function placeCard(on: typeof found): CardPlace {
      const height = card.current!.scrollHeight + card.current!.offsetHeight - card.current!.clientHeight;
      const { top: viewTop } = around!.getBoundingClientRect();
      const [from, to] = [viewTop - page!.top, Math.min(viewTop - page!.top + size.height, page!.height)];
      const start = on[0]!.top;
      const end = (on[0]!.each.spot.bottom() ?? on[0]!.box.bottom) - page!.top;
      let now = layout.card;
      // Where the passage has been scrolled away the card stays with it, as it was.
      if (now === null || (resized && end > from && start < to)) {
        const [below, above] = [to - end - 2 * GAP, start - from - 2 * GAP];
        const side = Math.max(below, above) < Math.min(height, CARD_MIN) ? 'over' : below >= height || below >= above ? 'below' : 'above';
        now = { side, room: Math.floor(side === 'over' ? Math.max(to - from, Math.min(CARD_MIN, page!.height)) - 2 * GAP : side === 'below' ? below : above), top: 0 };
      }
      const drawn = Math.min(height, now.room);
      const top = now.side === 'below' ? end + GAP : now.side === 'above' ? start - GAP - drawn
        : Math.min(end + GAP, to - GAP - drawn);
      return { ...now, top: Math.round(Math.max(0, Math.min(top, page!.height - drawn))) };
    }
  }, [layout.card, open, picked, placed, scroller]);

  const settle = useRef(() => {});
  settle.current = () => {
    const found = measure();
    const next = found ?? EMPTY;
    if (JSON.stringify(next) !== JSON.stringify(layout)) setLayout(next);
    if (found === null || open.length === 0) return;
    // What came to share the mark is in its card, and what left it isn't. A card whose mark is gone stays closed.
    const ids = markOfCard(found.marks, open)?.ids ?? [];
    if (ids.join() !== open.join()) setOpen(ids);
  };
  // Before the page is painted, after each thing that can move a line or a card.
  useLayoutEffect(() => settle.current());
  useEffect(() => {
    if (typeof ResizeObserver === 'undefined' || scroller.current === null) return undefined;
    // The document grows with a late picture, and changes with the tile's width.
    const resized = new ResizeObserver(() => flushSync(() => settle.current()));
    resized.observe(drawing.root);
    resized.observe(scroller.current);
    return () => resized.disconnect();
  }, [drawing.root, scroller]);
  // A layout effect, as a figure can come right after the commit that shows the document.
  useLayoutEffect(() => {
    const changed = () => flushSync(() => settle.current());
    drawing.root.addEventListener(FIGURE_EVENT, changed);
    // A wide diagram scrolls sideways under its lines.
    drawing.root.addEventListener('scroll', changed, { capture: true, passive: true });
    return () => {
      drawing.root.removeEventListener(FIGURE_EVENT, changed);
      drawing.root.removeEventListener('scroll', changed, true);
    };
  }, [drawing.root]);

  /** How often rows of a record's lists came or went, or moved: a range of a text that left the page is lost. */
  const [rows, setRows] = useState(0);
  useLayoutEffect(() => {
    if (!(drawing instanceof TextsDrawing)) return undefined;
    // Told before the page is painted.
    const moved = new MutationObserver((changes) => {
      if (changes.some(({ target }) => layer.current?.contains(target) !== true)) flushSync(() => setRows((count) => count + 1));
    });
    moved.observe(drawing.root, { subtree: true, childList: true, attributes: true, attributeFilter: ['style', 'open', 'hidden'] });
    return () => moved.disconnect();
  }, [drawing]);

  // A wide table scrolls the whole document sideways. The marks stay at the view's edge.
  useLayoutEffect(() => {
    const around = scroller.current;
    if (around === null) return undefined;
    const follow = () => { if (layer.current !== null) layer.current.style.transform = around.scrollLeft === 0 ? '' : `translateX(${around.scrollLeft}px)`; };
    follow();
    around.addEventListener('scroll', follow, { passive: true });
    return () => around.removeEventListener('scroll', follow);
  }, [scroller]);

  // Tinted before the box takes the focus, which clears the selection.
  const owner = useRef({});
  const shownIds = (shown ?? []).map(({ card: each }) => each.id).join(' ');
  useLayoutEffect(() => {
    tint('comment', owner.current, placed.filter((each) => !each.card.finished).flatMap(({ spot }) => spot.ranges()));
  }, [placed, rows]);
  useLayoutEffect(() => {
    const ids = shownIds.split(' ');
    const near = [...(picked === null ? [] : [picked]), ...placed.filter(({ card: each }) => ids.includes(each.id)).map(({ spot }) => spot)];
    tint('picked', owner.current, near.flatMap((spot) => spot.ranges()));
  }, [picked, placed, rows, shownIds]);
  useEffect(() => {
    const own = owner.current;
    return () => {
      tint('comment', own, []);
      tint('picked', own, []);
    };
  }, []);

  useLayoutEffect(() => reach((anchor: DrawnAnchor) => {
    if (scroller.current !== null) drawing.find(anchor)?.reveal(scroller.current);
  }), [drawing, reach, scroller]);

  /** What the open card says. A change the user didn't make can move its buttons under the pointer. */
  const said = JSON.stringify(shown?.map(({ card: each, spot: { name, changed, now } }) => [each, name, changed, now]) ?? null);
  const drawnCard = useRef({ said, opened: 0, top: layout.card?.top });
  const movedAt = useRef(-SETTLE_MS);
  /** Until when a change is the user's own, from a button of the card. */
  const own = useRef(0);
  useLayoutEffect(() => {
    const before = drawnCard.current;
    const top = layout.card?.top;
    if (before.opened === opened.current && shown !== undefined
      && (before.said !== said || (before.top !== undefined && before.top !== top))) {
      const now = Date.now();
      if (now > own.current) movedAt.current = now;
      // The answer to one press is one change. The next one is somebody else's.
      else own.current = Math.min(own.current, now + DRAWN_MS);
    }
    drawnCard.current = { said, opened: opened.current, top };
  });

  // A push can take the button that has the focus, or the whole card. The browser sends no event then.
  const focused = useRef(false);
  const tile = useRef<Element | null>(null);
  const markOf = (id: DecimalU64) => layer.current?.querySelector<HTMLElement>(`[data-comment-mark~="${id}"]`) ?? null;
  const mark = (): HTMLElement | null => {
    for (const id of open) {
      const found = markOf(id);
      if (found !== null) return found;
    }
    return null;
  };
  useLayoutEffect(() => {
    tile.current = layer.current === null ? null : ownerOf(layer.current);
    const { activeElement } = document;
    if (!focused.current || (activeElement !== null && activeElement !== document.body)) return;
    focused.current = false;
    const next = mark();
    if (next !== null) next.focus({ preventScroll: true });
    else focusFallback(tile.current);
  });

  const close = (): void => {
    mark()?.focus({ preventScroll: true });
    setOpen([]);
  };
  const latest = useRef(close);
  latest.current = close;
  const cardOpen = shown !== undefined;
  useEffect(() => {
    if (!cardOpen) return undefined;
    const elsewhere = ({ target }: Event) => {
      if (target instanceof Element && layer.current?.contains(target) === true) return;
      setOpen([]);
    };
    // After a click in the document the focus is nowhere.
    const escape = (event: globalThis.KeyboardEvent) => {
      if (!isLooseEscape(event)) return;
      event.preventDefault();
      latest.current();
    };
    document.addEventListener('mousedown', elsewhere, true);
    window.addEventListener('keydown', escape);
    return () => {
      document.removeEventListener('mousedown', elsewhere, true);
      window.removeEventListener('keydown', escape);
    };
  }, [cardOpen]);
  const onKeyDown = (event: KeyboardEvent): void => {
    if (event.key !== 'Escape' || !cardOpen || event.nativeEvent.isComposing) return;
    event.preventDefault();
    event.stopPropagation();
    close();
  };

  const press = (id: DecimalU64, action: CardAction): void => {
    ignoreDoubleClick();
    // The box or the list takes over from the card.
    if (action === 'edit' || action === 'answer' || action === 'show') setOpen([]);
    // WebKit focuses no clicked button, so the focus is nowhere.
    else {
      own.current = Date.now() + OWN_MS;
      if (document.activeElement === document.body) mark()?.focus({ preventScroll: true });
    }
    act(id, action);
  };

  return (
    <div
      ref={layer}
      className="panel-comments"
      // Nothing to announce where there are no comments.
      {...(groups.length > 0 && { role: 'group', 'aria-label': `Comments on this ${drawing.what}` })}
      onKeyDown={onKeyDown}
      onFocus={() => { focused.current = true; }}
      onBlur={() => { focused.current = false; }}
    >
      <Outlines of={layout.outlines} />
      {groups.map((group) => {
        const { top, on } = group;
        const isOpen = group === openGroup;
        const cards = on.map((each) => each.card);
        const state = cards.some(({ waiting }) => waiting) ? 'asks' : cards.some(({ finished }) => !finished) ? 'open' : 'done';
        const urgent = cards.find((each) => (state === 'asks' ? each.waiting : state === 'open' ? !each.finished : true))!;
        return (
          <Fragment key={cards.map(({ id }) => id).sort((a, b) => Number(a) - Number(b))[0]}>
            <button
              type="button"
              className="panel-comments-mark"
              style={{ top }}
              data-comment-mark={cards.map(({ id }) => id).join(' ')}
              data-state={state}
              data-editing={cards.some(({ id }) => id === editing) ? '' : undefined}
              aria-expanded={isOpen}
              aria-label={`${cards.length === 1 ? 'Comment' : `${cards.length} comments`} on ${on[0]!.spot.name}, ${urgent.label}`}
              onClick={(event) => {
                event.currentTarget.focus({ preventScroll: true });
                // A second press would take the focus from the mark again.
                ignoreDoubleClick();
                opened.current += 1;
                setLayout((now) => ({ ...now, card: null }));
                setOpen(isOpen ? [] : cards.map(({ id }) => id));
              }}
            >
              <MarkIcon state={state} />
              {cards.length > 1 && <span aria-hidden="true">{cards.length}</span>}
            </button>
            {isOpen && (
              <div
                ref={card}
                className="panel-comments-card"
                role="group"
                aria-label={cards.length === 1 ? 'Comment' : `${cards.length} comments`}
                // Hidden until it has a place, which is before the page is painted.
                style={layout.card === null ? { visibility: 'hidden' } : { top: layout.card.top, maxHeight: layout.card.room }}
              >
                {on.map((each) => (
                  <Comment key={each.card.id} placed={each} off={off}
                    moved={() => Date.now() - movedAt.current < SETTLE_MS} act={(action) => press(each.card.id, action)} />
                ))}
              </div>
            )}
          </Fragment>
        );
      })}
      {pick !== undefined && !(drawing instanceof TextsDrawing) && <PartButton drawing={drawing} layer={layer} scroller={scroller} pick={pick} />}
      {pick !== undefined && !(drawing instanceof DiagramDrawing)
        && <SelectionButton drawing={drawing} layer={layer} scroller={scroller} pick={pick} />}
    </div>
  );
}

function Comment({ placed: { card, spot: { name, changed, now } }, off, moved, act }: {
  placed: PlacedComment;
  off: boolean;
  moved: () => boolean;
  act: (action: CardAction) => void;
}) {
  return (
    <div className="panel-comments-comment" role="group" aria-label={`Comment on ${name}, ${card.label}`}
      data-comment={card.id} data-waiting={card.waiting ? 'true' : undefined} data-finished={card.finished ? 'true' : undefined}>
      <p className="combine-view__diff-comment-head">
        <span>{`You · ${name}`}</span>
        {now !== null && <span>{now === '' ? 'Now without a label' : `Now "${now}"`}</span>}
        {changed && <span className="combine-view__diff-comment-lost">Changed since</span>}
        <strong>{card.label}</strong>
      </p>
      {changed && <Quote anchor={card.anchor} />}
      <CommentBody card={card} whole off={off} reachable moved={moved} act={act} />
    </div>
  );
}

function MarkIcon({ state }: { state: 'asks' | 'open' | 'done' }) {
  return (
    <svg aria-hidden="true" focusable="false" width="14" height="14" viewBox="0 0 14 14" fill="none"
      stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round">
      {state === 'done' ? <path d="m2.5 7.5 3 3 6-7" />
        : state === 'asks' ? <path d="M4.5 5a2.5 2.5 0 1 1 3.6 2.2C7.4 7.6 7 8 7 8.8M7 11.4v.1" />
          : <path d="M2.5 2.5h9a1 1 0 0 1 1 1v5a1 1 0 0 1-1 1H6L3 12V9.5h-.5a1 1 0 0 1-1-1v-5a1 1 0 0 1 1-1Z" />}
    </svg>
  );
}

interface PickProps<D> {
  drawing: D;
  layer: RefObject<HTMLElement | null>;
  scroller: RefObject<HTMLElement | null>;
  pick: NonNullable<PassageComments['pick']>;
}

/** What the button that opens the box is for, in the page's coordinates. */
interface Aim {
  /** Around all that is picked. */
  top: number;
  bottom: number;
  /** Its first character's left edge and its last one's right edge. */
  left: number;
  right: number;
  /** The part of the page that is in view. */
  view: { top: number; bottom: number };
  /** Where the pointer picked it. */
  pointer: Point | null;
}

interface Point {
  x: number;
  y: number;
}

interface AddSize {
  width: number;
  height: number;
  pageWidth: number;
  pageHeight: number;
}

/** `list` is what a list that scrolls on its own leaves of the page. */
function aimAt(
  box: DOMRect, left: number, right: number, page: DOMRect, scroller: HTMLElement, pointer: Point | null,
  list = { top: -Infinity, bottom: Infinity },
): Aim {
  const { top } = scroller.getBoundingClientRect();
  const view = { top: Math.max(top, list.top) - page.top, bottom: Math.min(top + scroller.clientHeight, list.bottom) - page.top };
  return {
    top: box.top - page.top, bottom: box.bottom - page.top, left: left - page.left, right: right - page.left, view, pointer,
  };
}

/**
 * Under what is picked, or above it when only that is in view, so never over it. `over` is for a picked
 * part that fills the view: the button is at the view's end then. It is beside the pointer, never under
 * it, as the next click there is meant for what is picked.
 */
function placeAdd({ top, bottom, left, right, view, pointer }: Aim, { width, height, pageWidth, pageHeight }: AddSize, over: boolean) {
  const [under, above] = [bottom + GAP, top - GAP - height];
  const inView = (y: number) => y >= Math.max(0, view.top) && y + height <= Math.min(pageHeight, view.bottom);
  const y = inView(under) ? under : inView(above) ? above : over ? view.bottom - GAP - height : under;
  const last = Math.max(0, pageWidth - width);
  let x = Math.max(0, Math.min(y === above ? left : right - width, last));
  if (pointer !== null && pointer.y > y - GAP && pointer.y < y + height + GAP && pointer.x > x - GAP && pointer.x < x + width + GAP) {
    x = pointer.x - 2 * GAP - width >= 0 ? pointer.x - 2 * GAP - width : Math.min(pointer.x + 2 * GAP, last);
  }
  return { top: Math.max(0, Math.min(y, pageHeight - height)), left: x };
}

/** The button that opens the box. */
function AddButton({ button, layer, aim, over = false, away = false, onPress }: {
  button?: RefObject<HTMLButtonElement | null>;
  layer: RefObject<HTMLElement | null>;
  aim: Aim;
  over?: boolean;
  away?: boolean;
  onPress: () => void;
}) {
  const own = useRef<HTMLButtonElement>(null);
  const ref = button ?? own;
  const [size, setSize] = useState<AddSize>({ width: 0, height: 0, pageWidth: 0, pageHeight: 0 });
  useLayoutEffect(() => {
    if (ref.current === null || layer.current === null) return;
    const next = {
      width: ref.current.offsetWidth, height: ref.current.offsetHeight,
      pageWidth: layer.current.offsetWidth, pageHeight: layer.current.offsetHeight,
    };
    setSize((now) => (JSON.stringify(now) === JSON.stringify(next) ? now : next));
  }, [aim, layer, ref]);
  return (
    <button
      ref={ref}
      type="button"
      className="panel-comments-add"
      data-away={away ? '' : undefined}
      style={placeAdd(aim, size, over)}
      // The selection stays, and the focus where it is.
      onMouseDown={(event) => event.preventDefault()}
      onClick={(event) => {
        // The rest of a double or triple click on what is picked.
        if (event.detail > 1) return;
        ignoreDoubleClick();
        onPress();
      }}
    >
      Comment
    </button>
  );
}

interface Selected {
  /** The document or the text it is in, and its offsets there. */
  root: Element;
  start: number;
  end: number;
  words: string;
  anchor: () => DrawnAnchor | null;
  aim: Aim;
}

const sameWords = (a: Selected | null, b: Selected | null): boolean =>
  a?.root === b?.root && a?.start === b?.start && a?.end === b?.end && a?.words === b?.words;

/** Where the document's selection starts and ends, or `null` for none. */
type Ends = readonly [start: Node, from: number, end: Node, to: number];
function selectedEnds(): Ends | null {
  const selection = document.getSelection();
  if (selection === null || selection.rangeCount === 0 || selection.isCollapsed) return null;
  const { startContainer, startOffset, endContainer, endOffset } = selection.getRangeAt(0);
  return [startContainer, startOffset, endContainer, endOffset];
}

/** The button under the end of a selection in the document. */
function SelectionButton({ drawing, layer, scroller, pick }: PickProps<MarkdownDrawing | TextsDrawing>) {
  const [selected, setSelected] = useState<Selected | null>(null);
  const button = useRef<HTMLButtonElement>(null);
  /** The pointer is down: the selection is still being made. */
  const pressing = useRef(false);
  /** Where in the page the pointer was let go. A key that changes the selection forgets it. */
  const pointer = useRef<Point | null>(null);
  const read = useCallback((): Selected | null => {
    const selection = document.getSelection();
    if (pressing.current || selection === null || selection.rangeCount === 0 || selection.isCollapsed) return null;
    const range = selection.getRangeAt(0);
    const at = drawing instanceof TextsDrawing ? drawing.textAt(range.startContainer) : { document: drawing, anchor: null };
    if (at === null) return null;
    const { document: of, anchor } = at;
    const { root, text, drawn } = of;
    if (!root.contains(range.startContainer) || drawn === null) return null;
    const past = !root.contains(range.endContainer);
    // Past a panel's document comes the comments' layer or the thread, past a text the next one's fields.
    const around = anchor === null ? layer.current?.parentElement : root;
    if (past && (around == null || !endsWith(around, range))) return null;
    const [start, end] = of.selected(offsetOf(text, range.startContainer, range.startOffset),
      past ? drawn.text.length : offsetOf(text, range.endContainer, range.endOffset));
    const page = layer.current?.getBoundingClientRect();
    const view = scroller.current;
    const list = anchor === null ? undefined : viewOf(root);
    if (start >= end || page === undefined || view === null || list === null) return null;
    const [first, last] = [start, end - 1].map((at) => of.boxAt(at));
    // All of it: beside the last cell of a row, another one can go on further down.
    const box = rangeOf(text, start, end).getBoundingClientRect();
    if (first == null || last == null || (list !== undefined && (box.bottom <= list.top || box.top >= list.bottom))) return null;
    return {
      root, start, end, words: drawn.text.slice(start, end), anchor: () => (anchor === null ? of.anchor(start, end) : anchor(start, end)),
      aim: aimAt(box, first.left, last.right, page, view, pointer.current, list),
    };
  }, [drawing, layer, scroller]);
  /**
   * The selection as the user made it, with its words once they are known. When a new revision changes
   * them, it has no button any more, whatever they are later. Nor has one that stood before this was
   * here, as while offline, until an end of it moves. `undefined` until this has looked once.
   */
  const made = useRef<{ ends: Ends; words: string | null; off: boolean } | null | undefined>(undefined);
  const follow = useCallback((revised: boolean) => {
    const is = read();
    const ends = selectedEnds();
    if (ends === null) made.current = null;
    else if (made.current == null || (!revised && !ends.every((end, i) => end === made.current!.ends[i]))) {
      made.current = { ends, words: null, off: made.current === undefined };
    }
    const own = made.current;
    if (own != null) {
      // A revision can move the ends too.
      own.ends = ends!;
      own.words ??= is?.words ?? null;
      own.off ||= is !== null && is.words !== own.words;
    }
    const next = own?.off === true ? null : is;
    setSelected((now) => (sameWords(now, next) && JSON.stringify(now?.aim) === JSON.stringify(next?.aim) ? now : next));
  }, [read]);

  const update = useCallback(() => follow(false), [follow]);

  // A new revision leaves the selection where its blocks stayed, whatever is between them now.
  useLayoutEffect(() => follow(true), [follow]);
  useEffect(() => {
    const down = ({ target }: Event) => {
      if (button.current?.contains(target as Node) === true) return;
      pressing.current = true;
    };
    const up = (event: Event) => {
      if (!pressing.current) return;
      pressing.current = false;
      const page = layer.current?.getBoundingClientRect();
      pointer.current = event instanceof MouseEvent && page !== undefined
        ? { x: event.clientX - page.left, y: event.clientY - page.top } : null;
      // A click in the selection clears it after this event.
      setTimeout(update, 0);
    };
    const key = () => { pointer.current = null; };
    document.addEventListener('selectionchange', update);
    window.addEventListener('keydown', key, true);
    window.addEventListener('mousedown', down, true);
    window.addEventListener('mouseup', up, true);
    window.addEventListener('dragend', up, true);
    window.addEventListener('blur', up);
    return () => {
      document.removeEventListener('selectionchange', update);
      window.removeEventListener('keydown', key, true);
      window.removeEventListener('mousedown', down, true);
      window.removeEventListener('mouseup', up, true);
      window.removeEventListener('dragend', up, true);
      window.removeEventListener('blur', up);
    };
  }, [layer, update]);
  useEffect(() => {
    if (typeof ResizeObserver === 'undefined' || scroller.current === null) return undefined;
    const resized = new ResizeObserver(update);
    resized.observe(drawing.root);
    resized.observe(scroller.current);
    return () => resized.disconnect();
  }, [drawing.root, scroller, update]);
  useLayoutEffect(() => {
    drawing.root.addEventListener(FIGURE_EVENT, update);
    return () => drawing.root.removeEventListener(FIGURE_EVENT, update);
  }, [drawing.root, update]);
  // The button goes with a text that a list of its own scrolls.
  useEffect(() => {
    if (!(drawing instanceof TextsDrawing)) return undefined;
    drawing.root.addEventListener('scroll', update, { capture: true, passive: true });
    return () => drawing.root.removeEventListener('scroll', update, true);
  }, [drawing, update]);

  // With Shift the user extends the selection, to text that can lie under the button.
  const [extending, setExtending] = useState(false);
  useEffect(() => {
    const shift = (event: globalThis.KeyboardEvent) => setExtending(event.shiftKey);
    const none = () => setExtending(false);
    window.addEventListener('keydown', shift, true);
    window.addEventListener('keyup', shift, true);
    window.addEventListener('blur', none);
    return () => {
      window.removeEventListener('keydown', shift, true);
      window.removeEventListener('keyup', shift, true);
      window.removeEventListener('blur', none);
    };
  }, []);

  if (selected === null) return null;
  const press = () => {
    // The browser may not have said yet that something else is selected, or nothing.
    const now = read();
    if (now === null || !sameWords(now, selected)) {
      update();
      return;
    }
    pick(now.anchor(), 'pointer');
    document.getSelection()?.removeAllRanges();
    setSelected(null);
  };
  return <AddButton button={button} layer={layer} aim={selected.aim} away={extending} onPress={press} />;
}

/** Outlines the part of a diagram under the pointer, and has the button beside the one that was clicked. */
function PartButton({ drawing, layer, scroller, pick }: PickProps<Parts>) {
  const [over, setOver] = useState<PickedPart | null>(null);
  const [picked, setPicked] = useState<PickedPart | null>(null);
  const button = useRef<HTMLButtonElement>(null);
  const pointer = useRef<Point | null>(null);
  const [drawn, setDrawn] = useState<{ outlines: readonly Outline[]; button: Aim | null }>({ outlines: [], button: null });
  const update = useCallback(() => {
    const page = layer.current?.getBoundingClientRect();
    const around = scroller.current;
    if (page === undefined || around === null) return;
    const [at, under] = [picked, over].map((part) => (part === null ? null : drawing.boxOf(part)));
    const next = {
      outlines: [...(under == null ? [] : [outline(under, page, 'over')]), ...(at == null ? [] : [outline(at, page, 'picked')])],
      button: at == null ? null : aimAt(at, at.left, at.right, page, around, pointer.current),
    };
    setDrawn((now) => (JSON.stringify(now) === JSON.stringify(next) ? now : next));
  }, [drawing, layer, over, picked, scroller]);
  useLayoutEffect(update, [update]);
  useEffect(() => {
    if (typeof ResizeObserver === 'undefined' || scroller.current === null) return undefined;
    const resized = new ResizeObserver(update);
    resized.observe(drawing.root);
    resized.observe(scroller.current);
    return () => resized.disconnect();
  }, [drawing.root, scroller, update]);
  useLayoutEffect(() => {
    const { root } = drawing;
    root.addEventListener(FIGURE_EVENT, update);
    root.addEventListener('scroll', update, { capture: true, passive: true });
    return () => {
      root.removeEventListener(FIGURE_EVENT, update);
      root.removeEventListener('scroll', update, true);
    };
  }, [drawing, update]);

  useEffect(() => {
    const { root } = drawing;
    // A press in a document's drawing, whose labels can't be selected, leaves the page's selection.
    const down = ({ target }: Event) => {
      if (drawing instanceof MarkdownDrawing && drawing.holds(target)) document.getSelection()?.removeAllRanges();
    };
    const point = ({ target }: Event) => setOver(drawing.partAt(target));
    const leave = () => setOver(null);
    const click = (event: Event) => {
      const { target, clientX, clientY } = event as MouseEvent;
      // The end of a selection of a label's text.
      if (document.getSelection()?.isCollapsed === false) return;
      const page = layer.current?.getBoundingClientRect();
      pointer.current = page === undefined ? null : { x: clientX - page.left, y: clientY - page.top };
      setPicked(drawing.partAt(target));
    };
    root.addEventListener('mousedown', down);
    root.addEventListener('mouseover', point);
    root.addEventListener('mouseleave', leave);
    root.addEventListener('click', click);
    return () => {
      root.removeEventListener('mousedown', down);
      root.removeEventListener('mouseover', point);
      root.removeEventListener('mouseleave', leave);
      root.removeEventListener('click', click);
    };
  }, [drawing, layer]);
  useEffect(() => {
    if (picked === null) return undefined;
    const elsewhere = ({ target }: Event) => {
      if (target instanceof Node && (drawing.holds(target) || button.current?.contains(target) === true)) return;
      setPicked(null);
    };
    // After a click in the diagram the focus is nowhere.
    const escape = (event: globalThis.KeyboardEvent) => {
      if (!isLooseEscape(event)) return;
      event.preventDefault();
      setPicked(null);
    };
    document.addEventListener('mousedown', elsewhere, true);
    window.addEventListener('keydown', escape);
    return () => {
      document.removeEventListener('mousedown', elsewhere, true);
      window.removeEventListener('keydown', escape);
    };
  }, [drawing, picked]);

  return (
    <>
      <Outlines of={drawn.outlines} />
      {picked !== null && drawn.button !== null && (
        <AddButton button={button} layer={layer} aim={drawn.button} over onPress={() => {
          pick(drawing.anchorOf(picked), 'pointer');
          setPicked(null);
        }} />
      )}
    </>
  );
}
