import { vi } from 'vitest';

interface Observed {
  callback: ResizeObserverCallback;
  target: Element;
  observer: ResizeObserver;
}

/** A test may run the page's frames itself; the observer's are its own. */
const frame = window.requestAnimationFrame.bind(window);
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
        // After the callbacks of the next frame, as in a browser.
        frame(() => { setTimeout(first); });
      }
    }
    unobserve(): void { this.disconnect(); }
    disconnect(): void {
      for (const own of observed) if (own.observer === this) observed.delete(own);
    }
    constructor(private readonly callback: ResizeObserverCallback) {}
  });
}

/** What a browser does once in a frame, after the frame's callbacks. */
export function resizeCharts(width: number, height: number): void {
  setChartSize(width, height);
  tell();
}

/** The new size alone, of which the observers hear later. */
export function setChartSize(width: number, height: number): void {
  size = { width, height };
}

/** Lets a chart just put into the document draw now. */
export const drawCharts = tell;
