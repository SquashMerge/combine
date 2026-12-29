// The request box after a plugin's page filled it. The user didn't write what is in it, so it shows
// as much as the tile has room for, says how much it doesn't, and sends nothing before all of it was
// in sight.
import { type RefObject, useCallback, useEffect, useLayoutEffect, useRef, useState } from 'react';
import { lineStarts, SeenText } from './textLines';

/** A press or key this soon after a page filled the box was meant for the page, so it sends nothing. */
const FILLED_MS = 1_000;
/** The part of the tile that the thread may take then, as its style has it. */
const THREAD_SHARE = 0.75;
const LINE_HEIGHT = 18;
/** The line under the field, with the gap before it, until it is drawn and tells its own height. */
const NOTE_HEIGHT = 28;
const NOTE_GAP = 8;

export interface FilledBox {
  /** Lines out of sight. */
  above: number;
  below: number;
  /** Whether all of the text was in sight. */
  seen: boolean;
  /** Whether the text may be sent. */
  ready: () => boolean;
}

/** What was in sight of a fill, and where the lines of its text begin at the field's width. */
interface Reading { of: number; seen: SeenText; text: string; width: number; starts: number[] }

/** `filledAt` is null for a box that the user opened. `note` is the line under the field, when there is one. */
export function useFilledBox(
  field: RefObject<HTMLTextAreaElement | null>, note: RefObject<HTMLElement | null>, filledAt: number | null, draft: string,
): FilledBox {
  const [hidden, setHidden] = useState({ above: 0, below: 0 });
  // The text of which all was in sight, and the fill whose first moment is over.
  const [read, setRead] = useState<{ of: number; text: string } | null>(null);
  const [settled, setSettled] = useState<number | null>(null);
  const reading = useRef<Reading | null>(null);
  const drawn = useRef(0);
  const noteRoom = useRef(NOTE_HEIGHT);

  const measure = useCallback((): void => {
    const box = field.current;
    if (box === null || filledAt === null) return setHidden((now) => (now.above + now.below === 0 ? now : { above: 0, below: 0 }));
    drawn.current = box.scrollTop;
    const style = getComputedStyle(box);
    const line = parseFloat(style.lineHeight) || LINE_HEIGHT;
    const lines = (height: number) => (height < line / 2 ? 0 : Math.max(1, Math.round(height / line)));
    const height = box.scrollHeight;
    const [top, bottom] = inSight(box);
    const above = lines(top);
    const below = lines(height - bottom);
    setHidden((now) => (now.above === above && now.below === below ? now : { above, below }));
    const text = box.value;
    let now = reading.current;
    if (now?.of !== filledAt) now = { of: filledAt, seen: new SeenText(text), text: '', width: -1, starts: [] };
    now.seen.becomes(text);
    if (now.text !== text || now.width !== box.clientWidth) now = { ...now, text, width: box.clientWidth, starts: lineStarts(box, line) };
    reading.current = now;
    // Only lines that are whole in sight count, but for what is lost where pixels are rounded.
    const start = parseFloat(style.paddingTop) || 0;
    const from = Math.ceil((top - start - 1) / line);
    const to = Math.floor((bottom - start + 1) / line);
    if (to > from) now.seen.shows(now.starts[Math.max(0, from)] ?? text.length, now.starts[to] ?? text.length);
    if (now.seen.whole) setRead((last) => (last?.of === filledAt && last.text === text ? last : { of: filledAt, text }));
  }, [field, filledAt]);

  useLayoutEffect(() => {
    const box = field.current;
    const thread = box?.closest<HTMLElement>('.request-thread');
    const tile = thread?.parentElement;
    if (box === null || filledAt === null || thread == null || tile == null) return;
    let [high, wide, others] = [-1, -1, -1];
    const fit = (): void => {
      const line = note.current === null ? 0 : note.current.offsetHeight + NOTE_GAP;
      // What the rest of the thread takes, such as its buttons, which may need a second row.
      const rest = () => thread.scrollHeight - box.offsetHeight - line;
      if (tile.clientHeight !== high || tile.clientWidth !== wide || Math.abs(rest() - others) > 1 || line > noteRoom.current) {
        [high, wide] = [tile.clientHeight, tile.clientWidth];
        noteRoom.current = Math.max(noteRoom.current, line);
        grow(box, thread, high, line, noteRoom.current);
        others = rest();
      }
      measure();
    };
    fit();
    const wheel = (event: WheelEvent): void => turn(box, drawn.current, event);
    box.addEventListener('wheel', wheel, { passive: false });
    // Whatever scrolls around the field moves it too, and that scroll is told only on its way down.
    const within = (event: Event): void => { if (event.target instanceof Node && event.target.contains(box)) measure(); };
    document.addEventListener('scroll', within, true);
    const resize = typeof ResizeObserver === 'undefined' ? null : new ResizeObserver(fit);
    for (const one of [tile, thread, ...thread.children, box]) resize?.observe(one);
    return () => {
      document.removeEventListener('scroll', within, true);
      box.removeEventListener('wheel', wheel);
      resize?.disconnect();
      box.style.height = '';
    };
  }, [field, note, filledAt, measure]);

  useLayoutEffect(measure, [draft, measure]);

  useEffect(() => {
    if (filledAt === null) return;
    const timer = setTimeout(() => setSettled(filledAt), filledAt + FILLED_MS - Date.now());
    return () => clearTimeout(timer);
  }, [filledAt]);

  const all = filledAt === null || (read?.of === filledAt && read.text === draft);
  return { ...hidden, seen: all, ready: () => all && (filledAt === null || settled === filledAt) };
}

/** The part of the field's text that is in sight, from where to where: what the field shows, less what anything around it cuts off. */
function inSight(box: HTMLElement): [number, number] {
  const start = box.getBoundingClientRect().top + box.clientTop;
  let [top, bottom] = [start, start + box.clientHeight];
  for (let around = box.parentElement; around !== null && around !== document.body; around = around.parentElement) {
    const { overflowY } = getComputedStyle(around);
    if (overflowY === 'visible' || overflowY === '') continue;
    const edge = around.getBoundingClientRect().top + around.clientTop;
    top = Math.max(top, edge);
    bottom = Math.min(bottom, edge + around.clientHeight);
  }
  top = Math.max(top, 0);
  bottom = Math.max(top, Math.min(bottom, window.innerHeight));
  return [box.scrollTop + top - start, box.scrollTop + bottom - start];
}

/**
 * Turns the field no further from where it was last drawn than it shows, less a line, so that a wheel
 * goes over nothing that wasn't in sight, however large or many its steps are.
 */
function turn(box: HTMLTextAreaElement, drawn: number, event: WheelEvent): void {
  const line = parseFloat(getComputedStyle(box).lineHeight) || LINE_HEIGHT;
  const [top, bottom] = inSight(box);
  const most = bottom - top - line;
  const by = event.deltaY * (event.deltaMode === 0 ? 1 : event.deltaMode === 1 ? line : box.clientHeight);
  const left = by < 0 ? box.scrollTop : box.scrollHeight - box.clientHeight - box.scrollTop;
  // The engine lets no later step of a gesture be taken whose first one wasn't, so small ones are too.
  if (event.ctrlKey || !event.cancelable || by === 0 || most < line || left < 1) return;
  event.preventDefault();
  box.scrollTop = Math.max(drawn - most, Math.min(drawn + most, box.scrollTop + by));
}

/**
 * Makes the field as high as its text, as far as its thread stays within its share of the tile. Where
 * it isn't enough, the line that says so has its room too; it takes `line` now, and may take `most`.
 */
function grow(box: HTMLTextAreaElement, thread: HTMLElement, tile: number, line: number, most: number): void {
  const at = thread.scrollTop;
  // At its least height, so that what is left is what the rest of the thread doesn't need.
  box.style.height = '0';
  const least = box.offsetHeight;
  const whole = box.scrollHeight + least - box.clientHeight;
  const rest = thread.scrollHeight + thread.offsetHeight - thread.clientHeight - line;
  const room = least + tile * THREAD_SHARE - rest;
  box.style.height = `${Math.floor(Math.max(least, whole <= room ? whole : room - most))}px`;
  thread.scrollTop = at;
}

/** Whether the user went on to a terminal or a field outside the tile that `place` is in: it has the focus. */
export function isElsewhere(place: Element): boolean {
  const has = document.activeElement;
  return has !== null && has !== document.body && place.closest('.tile')?.contains(has) === false;
}

/** What had the focus of this document when a page filled a box that isn't drawn yet. */
let filling: { focused: Element | null } | null = null;

/** To be called as a page fills a box, which is drawn a moment later. */
export function fillsNow(): void {
  filling = { focused: document.activeElement };
}

/** Focuses the field with the caret after its text, and its start in sight, unless the user went on meanwhile. */
export function focusFilled(box: HTMLTextAreaElement): void {
  const [by, has] = [filling, document.activeElement];
  filling = null;
  // Otherwise the user opened it again.
  if (by !== null && has !== null && has !== document.body && has !== by.focused) return;
  box.focus({ preventScroll: true });
  box.setSelectionRange(box.value.length, box.value.length);
  box.scrollTop = 0;
}
