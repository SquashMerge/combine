import { act } from '@testing-library/react';
import { vi } from 'vitest';

export const HEIGHT = 112;
export const ROW = 28;

/** jsdom lays nothing out: sizes for a View's scrollers, and boxes for list rows and diff chunks. */
/**
 * Where a diff's header, lines and chunks sit within their list row, stacked as the stylesheet
 * stacks them: a 28px header, 24px fold lines, 18px rows unless `line` says otherwise. A comment's
 * card has 90px, 30px when it is finished, and 40px more for each reply of a reviewer's it shows: 20px
 * for its head and 20px for its words.
 */
export function diffBox(element: HTMLElement, line: (row: HTMLElement) => number): { top: number; height: number } | null {
  const file = element.closest<HTMLElement>('.combine-view__diff');
  if (file === null) return null;
  const header = file.querySelector('h3') === null ? 0 : 28;
  if (element.tagName === 'H3') return { top: 0, height: header };
  const cardHeight = (card: Element) => ((card as HTMLElement).dataset.finished === undefined ? 90 : 30)
    + 40 * card.querySelectorAll('.combine-view__diff-thread-reply').length;
  const cards = (box: Element | null) => [...box?.children ?? []].reduce((sum, card) => sum + cardHeight(card), 0);
  const rowHeight = (row: Element) => row.classList.contains('combine-view__diff-fold') ? 24
    : row.classList.contains('combine-view__diff-comments') ? cards(row) : line(row as HTMLElement);
  const parent = element.parentElement;
  if (parent?.classList.contains('combine-view__diff-comments')) {
    const before = [...parent.children].slice(0, [...parent.children].indexOf(element));
    return { top: diffBox(parent, line)!.top + before.reduce((sum, card) => sum + cardHeight(card), 0), height: cardHeight(element) };
  }
  const reply = element.closest('.combine-view__diff-thread-reply');
  const card = reply?.closest('.combine-view__diff-thread');
  if (reply != null && card != null) {
    const top = diffBox(card as HTMLElement, line)!.top + 90
      + 40 * [...card.querySelectorAll('.combine-view__diff-thread-reply')].indexOf(reply);
    return element === reply ? { top, height: 40 } : { top: element.matches('.combine-view__diff-thread-head') ? top : top + 20, height: 20 };
  }
  const lost = file.querySelector(':scope > .combine-view__diff-comments');
  if (lost !== null && element === lost) return { top: header, height: cards(lost) };
  let top = header + cards(lost);
  const parts = [...file.querySelector('.combine-view__diff-lines')?.children ?? []];
  if (element === file) {
    const last = parts.at(-1) as HTMLElement | undefined;
    const box = last === undefined ? null : diffBox(last, line);
    const more = file.querySelector('.combine-view__diff-more') === null ? 0 : 36;
    return { top: 0, height: (box === null ? top : box.top + box.height) + more };
  }
  if (element.matches('.combine-view__diff-body')) return { top, height: diffBox(file, line)!.height - top };
  for (const part of parts) {
    const spacer = parseFloat((part as HTMLElement).style.height);
    const rows = Number.isFinite(spacer) ? [] : [...part.children];
    const height = Number.isFinite(spacer) ? spacer : rows.reduce((sum, row) => sum + rowHeight(row), 0);
    if (part === element) return { top, height };
    for (const row of rows) {
      if (row === element) return { top, height: rowHeight(row) };
      top += rowHeight(row);
    }
    if (rows.length === 0) top += height;
  }
  return null;
}

export function geometry({ observe = true, height = HEIGHT, width = 640, size = () => ROW, chunk, clamp = false, line, box }: {
  observe?: boolean;
  height?: number;
  width?: number;
  size?: (index: number, row: HTMLElement) => number;
  chunk?: (index: number, element: HTMLElement) => number;
  /** Keep a list's scroll within its rows, as a browser does when they shrink. */
  clamp?: boolean;
  /** Lay out a list's diffs, giving each line row this height. */
  line?: (row: HTMLElement) => number;
  /** The width of the box around a list that fills its panel. The list has what a tree beside it leaves. */
  box?: number;
} = {}) {
  let panel = box;
  const treeWidth = (all: number) => (document.querySelector('.combine-view__diff-tree') === null ? 0
    : Math.min(360, Math.max(240, all * 0.22)));
  const dimensions = {
    height,
    get width() { return panel === undefined ? width : Math.round(panel - treeWidth(panel)); },
    set width(value: number) { width = value; },
    get box() { return panel ?? width; },
    set box(value: number) { panel = value; },
  };
  const observers = new Map<ResizeObserverCallback, Set<Element>>();
  const disconnect = vi.fn();
  vi.stubGlobal('ResizeObserver', observe ? class {
    private targets = new Set<Element>();
    constructor(private notify: ResizeObserverCallback) { observers.set(notify, this.targets); }
    observe(element: Element) { this.targets.add(element); }
    unobserve(element: Element) { this.targets.delete(element); }
    disconnect() { disconnect(); observers.delete(this.notify); }
  } : undefined);

  const sized = (element: HTMLElement) => element.classList.contains('combine-view__list-scroll')
    || element.classList.contains('combine-view__table') || element.classList.contains('records-scroller')
    || element.classList.contains('combine-view__diff-tree')
    || (element.classList.contains('combine-view__diff-body') && element.dataset.own === 'true');
  const clientSize = (name: 'clientHeight' | 'clientWidth', dimension: 'height' | 'width') => {
    const fallback = Object.getOwnPropertyDescriptor(HTMLElement.prototype, name)
      ?? Object.getOwnPropertyDescriptor(Element.prototype, name);
    vi.spyOn(HTMLElement.prototype, name, 'get').mockImplementation(function (this: HTMLElement) {
      if (dimension === 'width' && this.isConnected && this.matches('.combine-view__diff-frame[data-fill]')) return dimensions.box;
      // A diff measures its own width where no list gives it one.
      const measured = sized(this) || (dimension === 'width' && this.classList.contains('combine-view__diff'));
      return this.isConnected && measured ? dimensions[dimension] : fallback?.get?.call(this);
    });
  };
  clientSize('clientHeight', 'height');
  clientSize('clientWidth', 'width');
  // A table's body has its rows' height inline; its header adds one more row.
  const scrollHeight = Object.getOwnPropertyDescriptor(Element.prototype, 'scrollHeight')!;
  vi.spyOn(Element.prototype, 'scrollHeight', 'get').mockImplementation(function (this: Element) {
    const rows = this.classList.contains('records-scroller') ? this.querySelector<HTMLElement>('.records-body') : null;
    return rows === null ? scrollHeight.get!.call(this) : parseFloat(rows.style.height) + ROW;
  });
  if (clamp) {
    // One spy, on the reader: two on one property aren't restored in order.
    const scrollTop = Object.getOwnPropertyDescriptor(Element.prototype, 'scrollTop')!;
    vi.spyOn(Element.prototype, 'scrollTop', 'get').mockImplementation(function (this: Element) {
      const top = scrollTop.get!.call(this) as number;
      const rows = this.classList.contains('combine-view__list-scroll')
        ? this.firstElementChild as HTMLElement | null : null;
      if (rows === null) return top;
      const kept = Math.max(0, Math.min(top, parseFloat(rows.style.height) - dimensions.height));
      if (kept !== top) scrollTop.set!.call(this, kept);
      return kept;
    });
  }
  const rect = HTMLElement.prototype.getBoundingClientRect;
  vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockImplementation(function (this: HTMLElement) {
    if (this.isConnected) {
      if (this.classList.contains('combine-view__list-scroll')) {
        return new DOMRect(0, 0, dimensions.width, dimensions.height);
      }
      if (this.classList.contains('combine-view__list-item')) {
        const host = this.parentElement!.parentElement!;
        return new DOMRect(0, parseFloat(this.style.top) - host.scrollTop, dimensions.width,
          size(Number(this.dataset.viewIndex), this));
      }
      const item = line === undefined ? null : this.closest<HTMLElement>('li.combine-view__list-item');
      if (line !== undefined && item !== null) {
        const box = this === item ? null : diffBox(this, line);
        if (box !== null) {
          const host = item.parentElement!.parentElement!;
          return new DOMRect(0, parseFloat(item.style.top) - host.scrollTop + box.top, dimensions.width, box.height);
        }
      }
      if (chunk !== undefined && this.classList.contains('combine-view__diff-chunk')) {
        return new DOMRect(0, 0, dimensions.width, chunk(Number(this.dataset.chunk), this));
      }
    }
    return rect.call(this);
  });
  return {
    dimensions, observers, disconnect,
    notify: () => act(() => {
      for (const [notify, targets] of observers) {
        const entries = [...targets].map((target) => ({ target, contentRect: target.getBoundingClientRect() })) as ResizeObserverEntry[];
        notify(entries, {} as ResizeObserver);
      }
    }),
  };
}
