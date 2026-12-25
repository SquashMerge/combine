/**
 * A 2D context that remembers what is at the middle of each terminal cell, and an xterm screen with
 * a size: jsdom has neither. Cells are 10 × 20 CSS pixels.
 */
export const CELL = { width: 10, height: 20 };

interface Rect {
  x: number;
  y: number;
  width: number;
  height: number;
}

/** Where a cell's middle falls in the picture drawn there, as fractions of its size. */
export interface Drawn {
  picture: unknown;
  u: number;
  v: number;
  /** The colour drawn over it, for a selection. */
  tint?: string;
}

export class FakeContext {
  readonly cells = new Map<string, Drawn>();
  imageSmoothingQuality = 'low';
  globalCompositeOperation = 'source-over';
  globalAlpha = 1;
  fillStyle = '';
  drawCalls = 0;
  private path: Rect[] = [];
  private clipped: Rect[] | null = null;

  constructor(readonly canvas: HTMLCanvasElement) {}

  clearRect(x: number, y: number, width: number, height: number): void {
    for (const key of [...this.cells.keys()]) {
      if (this.covers({ x, y, width, height }, key)) this.cells.delete(key);
    }
  }
  save(): void {}
  restore(): void {
    this.globalCompositeOperation = 'source-over';
    this.globalAlpha = 1;
    this.clipped = null;
  }
  beginPath(): void {
    this.path = [];
  }
  rect(x: number, y: number, width: number, height: number): void {
    this.path.push({ x, y, width, height });
  }
  clip(): void {
    this.clipped = this.path;
  }
  /** Only `source-atop`, which colours what is already drawn. */
  fillRect(x: number, y: number, width: number, height: number): void {
    if (this.globalCompositeOperation !== 'source-atop' || this.globalAlpha >= 1) throw new Error('covers the image');
    for (const [key, drawn] of this.cells) {
      if (this.covers({ x, y, width, height }, key)) drawn.tint = this.fillStyle;
    }
  }
  drawImage(
    picture: { width: number; height: number },
    fromX: number,
    fromY: number,
    fromWidth: number,
    fromHeight: number,
    x: number,
    y: number,
    width: number,
    height: number,
  ): void {
    this.drawCalls += 1;
    const ratio = window.devicePixelRatio;
    for (let row = 0; row < 60; row += 1) {
      for (let col = 0; col < 120; col += 1) {
        const key = `${col},${row}`;
        if (this.clipped !== null && !this.clipped.some((rect) => this.covers(rect, key))) continue;
        const across = ((col + 0.5) * CELL.width * ratio - x) / width;
        const down = ((row + 0.5) * CELL.height * ratio - y) / height;
        if (across <= 0 || across >= 1 || down <= 0 || down >= 1) continue;
        this.cells.set(key, {
          picture,
          u: (fromX + across * fromWidth) / picture.width,
          v: (fromY + down * fromHeight) / picture.height,
        });
      }
    }
  }

  private covers(rect: Rect, key: string): boolean {
    const [col = 0, row = 0] = key.split(',').map(Number);
    const x = (col + 0.5) * CELL.width * window.devicePixelRatio;
    const y = (row + 0.5) * CELL.height * window.devicePixelRatio;
    return x > rect.x && x < rect.x + rect.width && y > rect.y && y < rect.y + rect.height;
  }
}

/** Gives every image canvas a `FakeContext`, and `.xterm-screen` the size of its terminal. */
export function installFakeScreen(size: () => { cols: number; rows: number }): { uninstall: () => void } {
  const getContext = HTMLCanvasElement.prototype.getContext;
  const getRect = Element.prototype.getBoundingClientRect;
  const contexts = new WeakMap<HTMLCanvasElement, FakeContext>();
  HTMLCanvasElement.prototype.getContext = function (this: HTMLCanvasElement) {
    // xterm's own canvases get none, as in the other tests.
    if (!this.classList.contains('terminal-view__images')) return null;
    const context = contexts.get(this) ?? new FakeContext(this);
    contexts.set(this, context);
    return context;
  } as unknown as typeof getContext;
  Element.prototype.getBoundingClientRect = function (this: Element) {
    if (!this.classList.contains('xterm-screen')) return getRect.call(this);
    const { cols, rows } = size();
    const [width, height] = [cols * CELL.width, rows * CELL.height];
    return { x: 0, y: 0, left: 0, top: 0, right: width, bottom: height, width, height } as DOMRect;
  };
  return {
    uninstall() {
      HTMLCanvasElement.prototype.getContext = getContext;
      Element.prototype.getBoundingClientRect = getRect;
    },
  };
}

/** The image canvas's context, or null when the terminal has none. */
export function imageContext(within: Element): FakeContext | null {
  const canvas = within.querySelector<HTMLCanvasElement>('canvas.terminal-view__images');
  return canvas === null ? null : (canvas.getContext('2d') as unknown as FakeContext);
}

/**
 * The picture's cells on the screen, a string per screen row: each drawn cell shows which cell of a
 * `cols` × `rows` picture it is, as `A` to `Z` counted along its rows, and `.` is none.
 */
export function screenMap(
  within: Element,
  grid: { cols: number; rows: number },
  cols: number,
  rows: number,
): string[] {
  const context = imageContext(within);
  return Array.from({ length: rows }, (_, y) =>
    Array.from({ length: cols }, (_unused, x) => {
      const drawn = context?.cells.get(`${x},${y}`);
      if (drawn === undefined) return '.';
      const part = Math.floor(drawn.v * grid.rows) * grid.cols + Math.floor(drawn.u * grid.cols);
      return String.fromCharCode(65 + part);
    }).join(''),
  );
}
