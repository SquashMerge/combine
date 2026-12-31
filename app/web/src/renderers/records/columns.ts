import { displayCell } from '../../model/records';
import type { Column } from '../../model/records';
import {
  COLUMN_DEFAULT_WIDTH,
  COLUMN_MAX_WIDTH,
  COLUMN_MIN_WIDTH,
  RESIZE_STEP,
  RESIZE_STEP_LARGE,
} from '../../model/tableView';
import { el, svgEl } from './dom';

/** The class of the filter button; a click inside it never sorts the header. */
export const FILTER_BUTTON_CLASS = 'records-header-filter';

/** The class of the resize separator; a click inside it never sorts the header. */
export const RESIZE_CLASS = 'records-resize';

/** The funnel's outline, in a 12 by 12 box. */
const FUNNEL = 'M1.5 2h9L7 6.25V10l-2 1V6.25Z';

/** The accessible name of a column's filter button; `name` is what the column is called in the view. */
export function filterName(name: string, filtered: boolean): string {
  const shown = displayCell(name);
  return filtered ? `Filter ${shown} (filtered)` : `Filter ${shown}`;
}

/** A column's filter button: a funnel, filled while the column is filtered. Its own events stay off the header. */
export function filterButton(column: Column, name: string, filtered: boolean): HTMLButtonElement {
  const button = el('button', FILTER_BUTTON_CLASS);
  button.type = 'button';
  button.dataset.focusId = `filter:${column.id}`;
  button.setAttribute('aria-haspopup', 'dialog');
  button.setAttribute('aria-expanded', 'false');
  const funnel = svgEl('svg', {
    width: 12,
    height: 12,
    viewBox: '0 0 12 12',
    stroke: 'currentColor',
    'aria-hidden': 'true',
    focusable: 'false',
  });
  funnel.append(svgEl('path', { d: FUNNEL }));
  button.append(funnel);
  for (const type of ['click', 'dblclick', 'pointerdown']) {
    button.addEventListener(type, (event) => event.stopPropagation());
  }
  markFiltered(button, name, filtered);
  return button;
}

/** Sets the button's name and funnel, and the header's class, to say whether the column is filtered. */
export function markFiltered(button: HTMLButtonElement, name: string, filtered: boolean): void {
  const label = filterName(name, filtered);
  if (button.getAttribute('aria-label') !== label) button.setAttribute('aria-label', label);
  if (button.title !== label) button.title = label;
  button.firstElementChild?.setAttribute('fill', filtered ? 'currentColor' : 'none');
  button.parentElement?.classList.toggle('records-header-filtered', filtered);
}

/** What a separator asks of the table. */
export interface ResizeHooks {
  /** The column's width in px now. */
  width: () => number;
  /** Shows `px` while a drag is under way without storing it; null shows the stored widths again. */
  preview: (px: number | null) => void;
  /** Stores the width. */
  commit: (px: number) => void;
  /** Stores the width that fits the column's header and loaded cells. */
  fit: () => void;
}

/** The accessible name of a column's separator; `name` is what the column is called in the view. */
export function resizeName(name: string): string {
  return `Resize ${displayCell(name)}`;
}

/** Shows the column's width on its separator. */
export function markWidth(handle: HTMLElement, px: number): void {
  handle.setAttribute('aria-valuenow', String(Math.round(px)));
}

/**
 * A column's separator, at the right edge of its header: it resizes the column to its left. A drag
 * only previews until the pointer is released; the arrow keys (8 px, 32 px with Shift) and Enter
 * (fit) store at once. Its own events stay off the header.
 */
export function resizeHandle(column: Column, name: string, hooks: ResizeHooks): HTMLElement {
  const handle = el('div', RESIZE_CLASS);
  handle.setAttribute('role', 'separator');
  handle.setAttribute('aria-orientation', 'vertical');
  handle.setAttribute('aria-label', resizeName(name));
  handle.setAttribute('aria-valuemin', String(COLUMN_MIN_WIDTH));
  handle.setAttribute('aria-valuemax', String(COLUMN_MAX_WIDTH));
  handle.tabIndex = 0;
  handle.dataset.focusId = `resize:${column.id}`;

  let drag: { startX: number; startWidth: number; width: number; moved: boolean } | null = null;

  for (const type of ['click', 'dblclick']) {
    handle.addEventListener(type, (event) => event.stopPropagation());
  }
  handle.addEventListener('pointerdown', (event) => {
    event.stopPropagation();
    const start = hooks.width();
    drag = { startX: event.clientX, startWidth: start, width: start, moved: false };
    handle.setPointerCapture?.(event.pointerId);
  });
  handle.addEventListener('pointermove', (event) => {
    if (drag === null) return;
    drag.width = drag.startWidth + event.clientX - drag.startX;
    drag.moved = true;
    hooks.preview(drag.width);
  });
  handle.addEventListener('pointerup', () => {
    if (drag === null) return;
    const { width, moved } = drag;
    drag = null;
    if (moved) hooks.commit(width);
  });
  handle.addEventListener('pointercancel', () => {
    if (drag === null) return;
    drag = null;
    hooks.preview(null);
  });
  handle.addEventListener('dblclick', hooks.fit);
  handle.addEventListener('keydown', (event) => {
    if (event.metaKey || event.ctrlKey || event.altKey) return;
    const step = event.shiftKey ? RESIZE_STEP_LARGE : RESIZE_STEP;
    if (event.key === 'ArrowLeft') hooks.commit(hooks.width() - step);
    else if (event.key === 'ArrowRight') hooks.commit(hooks.width() + step);
    else if (event.key === 'Enter') hooks.fit();
    else return;
    event.preventDefault();
  });
  return handle;
}

/** The width of a column that has none stored, measured from its header when it has a layout. */
export function measuredWidth(header: HTMLElement): number {
  const measured = Math.round(header.getBoundingClientRect().width);
  return measured > 0 ? measured : COLUMN_DEFAULT_WIDTH;
}

let canvas: HTMLCanvasElement | null = null;

/**
 * A function that gives a string's width in px in `root`'s font, from a canvas's `measureText`;
 * without a 2D context it counts 8 px a character. `sizePx` is for text that isn't in the root's size.
 */
export function textMeasurer(root: HTMLElement, sizePx?: number): (text: string) => number {
  canvas ??= document.createElement('canvas');
  const context = canvas.getContext('2d');
  if (context === null) return (text) => Array.from(text).length * (sizePx === undefined ? 8 : sizePx * 0.55);
  const style = getComputedStyle(root);
  context.font = sizePx === undefined ? style.font : `${sizePx}px ${style.fontFamily}`;
  return (text) => context.measureText(text).width;
}

/** The track list of `--records-template`: a column's width in px, else a share of the room. */
export function template(widths: readonly (number | undefined)[]): string {
  return widths.map((w) => (w === undefined ? 'minmax(8rem, 1fr)' : `${w}px`)).join(' ');
}
