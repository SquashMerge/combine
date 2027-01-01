import type { Rect } from './tileDrop';

/** The popups whose place is kept in a file (popups.rs). */
export type StoredPopup = 'detail' | 'records';
/** The popups that can be moved and resized. The Tracker's and a test's stay where they were left until the app quits. */
export type PopupKind = StoredPopup | 'tracker' | 'test';

/**
 * Where the user left a popup, in CSS pixels from the window's top left corner. An axis the user
 * never resized is null: the popup keeps its own size there, which follows what it shows.
 */
export interface PopupBox {
  left: number;
  top: number;
  width: number | null;
  height: number | null;
}

/** A popup that was never moved, or was put back, has none. */
export type PopupBoxes = Readonly<Partial<Record<StoredPopup, PopupBox>>>;

export interface Size {
  width: number;
  height: number;
}

/** What a resize pulls on, named by compass point. */
export const POPUP_EDGES = ['n', 's', 'w', 'e', 'nw', 'ne', 'sw', 'se'] as const;
export type PopupEdge = (typeof POPUP_EDGES)[number];

/** What stays free between a popup and the window's edges. */
export const POPUP_MARGIN = 12;

/** The least size at which the header, the tabs and the buttons still fit. A smaller window goes below it. */
export const POPUP_MIN: Readonly<Record<PopupKind, Size>> = {
  detail: { width: 360, height: 300 },
  records: { width: 400, height: 400 },
  tracker: { width: 560, height: 400 },
  test: { width: 280, height: 240 },
};

/** How far an arrow key moves or resizes, and with Shift. */
export const POPUP_STEP = 10;
export const POPUP_STEP_LARGE = 50;

const MAX_STORED = 100_000;

const whole = (value: unknown, least: number): value is number =>
  Number.isInteger(value) && (value as number) >= least && (value as number) <= MAX_STORED;

/** A stored box, or null when it can't be used. */
export function parsePopupBox(value: unknown): PopupBox | null {
  if (typeof value !== 'object' || value === null) return null;
  const { left, top, width = null, height = null } = value as Record<string, unknown>;
  if (!whole(left, 0) || !whole(top, 0)) return null;
  if ((width !== null && !whole(width, 1)) || (height !== null && !whole(height, 1))) return null;
  return { left, top, width, height };
}

/** The stored boxes. A bad one is left out, so its popup has the standard size and place. */
export function parsePopupBoxes(value: unknown): PopupBoxes {
  const boxes: Partial<Record<StoredPopup, PopupBox>> = {};
  if (typeof value !== 'object' || value === null) return boxes;
  for (const popup of ['detail', 'records'] as const) {
    const box = parsePopupBox((value as Record<string, unknown>)[popup]);
    if (box !== null) boxes[popup] = box;
  }
  return boxes;
}

/** The low limit wins over the high one. */
const clamp = (value: number, low: number, high: number): number => Math.max(low, Math.min(value, high));

/** The start and length of one axis, inside the window: the length gives way first, then the start. */
function fitAxis(start: number, length: number, room: number, least: number): [number, number] {
  const most = Math.max(0, room - 2 * POPUP_MARGIN);
  const fitted = clamp(length, Math.min(least, most), most);
  return [clamp(start, POPUP_MARGIN, room - POPUP_MARGIN - fitted), fitted];
}

/** The rectangle, no smaller than `min` and wholly inside the window. */
export function fitPopup(rect: Rect, room: Size, min: Size): Rect {
  const [left, width] = fitAxis(rect.left, rect.width, room.width, min.width);
  const [top, height] = fitAxis(rect.top, rect.height, room.height, min.height);
  return { left, top, width, height };
}

/**
 * Where a stored box is drawn in this window. `own` is the size the popup has by itself, for the axes
 * the user never resized; those keep it, however small. The box itself isn't changed, so it comes back
 * when the window grows again.
 */
export function placePopup(box: PopupBox, own: Size, room: Size, min: Size): Rect {
  return fitPopup(
    { left: box.left, top: box.top, width: box.width ?? own.width, height: box.height ?? own.height },
    room,
    { width: box.width === null ? 0 : min.width, height: box.height === null ? 0 : min.height },
  );
}

/** `start` moved by (dx, dy), stopping at the window's edges. */
export function movePopup(start: Rect, dx: number, dy: number, room: Size): Rect {
  const { left, top } = fitPopup({ ...start, left: start.left + dx, top: start.top + dy }, room, { width: 0, height: 0 });
  return { ...start, left, top };
}

/** One axis with its far (`end`) or near side pulled by `by`; the other side stays. */
function pull(start: number, length: number, by: number, end: boolean, room: number, least: number): [number, number] {
  const most = end ? room - POPUP_MARGIN - start : start + length - POPUP_MARGIN;
  const pulled = clamp(end ? length + by : length - by, Math.min(least, most), most);
  return [end ? start : start + length - pulled, pulled];
}

/** `start` with one edge or corner pulled by (dx, dy). The opposite one stays where it is. */
export function resizePopup(start: Rect, edge: PopupEdge, dx: number, dy: number, room: Size, min: Size): Rect {
  let { left, top, width, height } = start;
  if (/[we]/.test(edge)) [left, width] = pull(left, width, dx, edge.includes('e'), room.width, min.width);
  if (/[ns]/.test(edge)) [top, height] = pull(top, height, dy, edge.includes('s'), room.height, min.height);
  return { left, top, width, height };
}

/**
 * `start` after an arrow key, or null for another key: it resizes, and moves with `move`. Where the
 * window's edge is in the way, growing goes on to the other side.
 */
export function nudgePopup(start: Rect, key: string, move: boolean, large: boolean, room: Size, min: Size): Rect | null {
  const by = large ? POPUP_STEP_LARGE : POPUP_STEP;
  const dx = key === 'ArrowRight' ? by : key === 'ArrowLeft' ? -by : 0;
  const dy = key === 'ArrowDown' ? by : key === 'ArrowUp' ? -by : 0;
  if (dx === 0 && dy === 0) return null;
  if (move) return movePopup(start, dx, dy, room);
  const grown = fitPopup({ ...start, width: start.width + dx, height: start.height + dy }, room, min);
  // The other axis is as it was, also where the popup's own size is under the least one.
  return dx === 0 ? { ...grown, left: start.left, width: start.width } : { ...grown, top: start.top, height: start.height };
}

type Axis = readonly [start: number, length: number | null];

function keepAxis([start, length]: Axis, before: [number, number], after: [number, number]): Axis {
  if (after[1] !== before[1]) return [Math.round(after[0]), Math.round(after[1])];
  return after[0] === before[0] ? [start, length] : [Math.round(after[0]), length];
}

/**
 * The box to keep once the user took the popup from `before` to `after`, as they saw it. An axis they
 * didn't touch keeps what was stored, also where a small window shows less of it, and a move keeps the
 * stored size. A popup wider than a very small window begins left of it, which isn't kept: no place is
 * negative. Null when nothing changed.
 */
export function keepPopup(stored: PopupBox | null, before: Rect, after: Rect): PopupBox | null {
  const from: PopupBox = stored ?? {
    left: Math.round(before.left), top: Math.round(before.top), width: null, height: null,
  };
  if (after.left === before.left && after.top === before.top
    && after.width === before.width && after.height === before.height) return stored;
  const [left, width] = keepAxis([from.left, from.width], [before.left, before.width], [after.left, after.width]);
  const [top, height] = keepAxis([from.top, from.height], [before.top, before.height], [after.top, after.height]);
  return { left: Math.max(0, left), top: Math.max(0, top), width, height };
}
