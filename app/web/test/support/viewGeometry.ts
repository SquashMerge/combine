import { act } from '@testing-library/react';
import { vi } from 'vitest';

export const HEIGHT = 112;
export const ROW = 28;

/** jsdom lays nothing out: sizes for a View's scrollers, and boxes for list rows and diff chunks. */
export function geometry({ observe = true, height = HEIGHT, width = 640, size = () => ROW, chunk, clamp = false }: {
  observe?: boolean;
  height?: number;
  width?: number;
  size?: (index: number, row: HTMLElement) => number;
  chunk?: (index: number, element: HTMLElement) => number;
  /** Keep a list's scroll within its rows, as a browser does when they shrink. */
  clamp?: boolean;
} = {}) {
  const dimensions = { height, width };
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
    || (element.classList.contains('combine-view__diff-body') && element.dataset.own === 'true');
  const clientSize = (name: 'clientHeight' | 'clientWidth', dimension: 'height' | 'width') => {
    const fallback = Object.getOwnPropertyDescriptor(HTMLElement.prototype, name)
      ?? Object.getOwnPropertyDescriptor(Element.prototype, name);
    vi.spyOn(HTMLElement.prototype, name, 'get').mockImplementation(function (this: HTMLElement) {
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
        const entries = [...targets].map((target) => ({ target })) as ResizeObserverEntry[];
        notify(entries, {} as ResizeObserver);
      }
    }),
  };
}
