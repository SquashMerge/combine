import { vi } from 'vitest';

interface Observed {
  callback: ResizeObserverCallback;
  target: Element;
  observer: ResizeObserver;
}

let size = { width: 640, height: 260 };
const observed = new Set<Observed>();

/** Tells every observer of what is in the document that its size may have changed. */
function tell(): void {
  for (const { callback, target, observer } of [...observed]) if (target.isConnected) callback([], observer);
}

/** Gives a chart in the document a size, as a browser does: jsdom lays nothing out. Undone by `vi.unstubAllGlobals()`. */
export function sizeCharts(width = 640, height = 260): void {
  observed.clear();
  size = { width, height };
  vi.stubGlobal('ResizeObserver', class implements ResizeObserver {
    observe(target: Element): void {
      const own: Observed = { callback: this.callback, target, observer: this };
      const plot = target.querySelector('.records-chart-plot');
      if (plot !== null) {
        plot.getBoundingClientRect = () => new DOMRect(0, 0, target.isConnected ? size.width : 0, size.height);
        observed.add(own);
        const first = (): void => {
          if (target.isConnected) this.callback([], this);
          else if (observed.has(own)) setTimeout(first, 5);
        };
        setTimeout(first);
      }
    }
    unobserve(): void { this.disconnect(); }
    disconnect(): void {
      for (const own of observed) if (own.observer === this) observed.delete(own);
    }
    constructor(private readonly callback: ResizeObserverCallback) {}
  });
}

export function resizeCharts(width: number, height: number): void {
  size = { width, height };
  tell();
}

/** Lets a chart just put into the document draw now. */
export const drawCharts = tell;
