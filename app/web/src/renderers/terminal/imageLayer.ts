import type { Terminal } from '@xterm/xterm';
import type { ImagePlaceholders, PlaceholderCell } from './imagePlaceholders';
import type { Crop, PlacedImage, Picture, Placement } from './terminalImages';

/** A placeholder cell with nothing left out: which part of which image it shows. */
export interface ImageCell {
  readonly id: number;
  readonly placement: number;
  readonly row: number;
  readonly col: number;
}

/**
 * Resolves a screen row's cells, left to right, by the protocol's rules: marks a cell leaves out
 * come from the placeholder to its left, if both have the same colours and the marks it does have
 * continue that one. Otherwise they are 0. It is done as the row is drawn, not as it is printed, so
 * a live screen and a fresh paint, which repeats only the printed marks, look the same.
 */
export function resolveCells(cells: readonly (PlaceholderCell | undefined)[]): (ImageCell | null)[] {
  let left: { image: number; placement: number; row: number; col: number; high: number } | null = null;
  return cells.map((cell) => {
    if (cell === undefined) {
      left = null;
      return null;
    }
    const { image, placement } = cell;
    const [row, col, high] = cell.marks;
    const continues: boolean =
      left !== null &&
      left.image === image &&
      left.placement === placement &&
      (row === undefined || row === left.row) &&
      (col === undefined || col === left.col + 1);
    const from: { row: number; col: number; high: number } =
      continues && left !== null ? left : { row: 0, col: -1, high: 0 };
    left = { image, placement, row: row ?? from.row, col: col ?? from.col + 1, high: high ?? from.high };
    return { id: left.high * 2 ** 24 + image, placement, row: left.row, col: left.col };
  });
}

interface Size {
  readonly width: number;
  readonly height: number;
}

/** The part of the picture a placement shows, or null when its crop is all outside the picture. */
export function shownPart({ crop }: Placement, picture: Size): Crop | null {
  if (crop === undefined) return { x: 0, y: 0, width: picture.width, height: picture.height };
  const { x, y } = crop;
  if (x >= picture.width || y >= picture.height) return null;
  const width = Math.min(crop.width || picture.width, picture.width - x);
  const height = Math.min(crop.height || picture.height, picture.height - y);
  return { x, y, width, height };
}

/** The grid of a placement, a side the program left out worked out from the shown part and the cell. */
export function gridOf({ cols, rows }: Placement, part: Size, cell: Size): { cols: number; rows: number } {
  if (cols > 0 && rows > 0) return { cols, rows };
  const { width, height } = part;
  if (cols > 0) return { cols, rows: Math.ceil((cols * cell.width * height) / width / cell.height) };
  if (rows > 0) return { cols: Math.ceil((rows * cell.height * width) / height / cell.width), rows };
  return { cols: Math.ceil(width / cell.width), rows: Math.ceil(height / cell.height) };
}

/** How strongly the selection's colour covers an image, which still shows through. */
const SELECTION_ALPHA = 0.5;

/** Where the layer reads images: a `TerminalImages`. */
export interface ImageSource {
  readonly drawable: boolean;
  find(id: number, placementId: number): PlacedImage<Picture> | null;
}

/** One picture on the screen, with the cells of it that are to be drawn. */
interface Drawing {
  readonly picture: Picture;
  readonly part: Crop;
  readonly grid: { cols: number; rows: number };
  /** The screen cell of its top left corner, which may be outside the screen. */
  readonly x: number;
  readonly y: number;
  readonly runs: { x: number; y: number; length: number }[];
}

/**
 * Draws a terminal's images over their placeholder cells, on one canvas inside xterm's
 * screen, so it is the same over the WebGL and the DOM renderer. A terminal with no image to draw
 * has no canvas, and its cells aren't read.
 */
export class ImageLayer {
  private canvas: HTMLCanvasElement | null = null;
  private context: CanvasRenderingContext2D | null = null;

  constructor(
    private readonly terminal: Terminal,
    private readonly placeholders: ImagePlaceholders,
    private readonly images: ImageSource,
  ) {}

  drawAll(): void {
    this.draw(0, this.terminal.rows - 1);
  }

  /** Draws the screen rows from `start` to `end`, both included, again. */
  draw(start: number, end: number): void {
    if (!this.images.drawable) {
      this.dispose();
      return;
    }
    const screen = this.terminal.element?.querySelector('.xterm-screen');
    if (!screen) return;
    const box = screen.getBoundingClientRect();
    if (!(box.width > 0) || !(box.height > 0)) return;
    const { cols, rows } = this.terminal;
    if (this.canvas === null) {
      this.canvas = document.createElement('canvas');
      this.canvas.className = 'terminal-view__images';
      this.context = this.canvas.getContext('2d');
      this.canvas.width = 0;
      screen.appendChild(this.canvas);
    }
    const { canvas, context } = this;
    if (context === null) return;
    const width = Math.round(box.width * window.devicePixelRatio);
    const height = Math.round(box.height * window.devicePixelRatio);
    let first = Math.max(start, 0);
    let last = Math.min(end, rows - 1);
    if (canvas.width !== width || canvas.height !== height) {
      // Setting the size clears the canvas.
      canvas.width = width;
      canvas.height = height;
      canvas.style.width = `${box.width}px`;
      canvas.style.height = `${box.height}px`;
      first = 0;
      last = rows - 1;
    }
    // Cell edges on whole device pixels, so neighbouring cells neither overlap nor leave a seam.
    const left = (x: number): number => Math.round((x * width) / cols);
    const top = (y: number): number => Math.round((y * height) / rows);
    context.clearRect(0, top(first), width, top(last + 1) - top(first));
    context.imageSmoothingQuality = 'high';
    const cell = { width: box.width / cols, height: box.height / rows };
    for (const { picture, part, grid, x, y, runs } of this.drawings(first, last, cell)) {
      const boxWidth = (grid.cols * width) / cols;
      const boxHeight = (grid.rows * height) / rows;
      const scale = Math.min(boxWidth / part.width, boxHeight / part.height);
      const drawnWidth = part.width * scale;
      const drawnHeight = part.height * scale;
      context.save();
      context.beginPath();
      for (const run of runs) {
        context.rect(
          left(run.x),
          top(run.y),
          left(run.x + run.length) - left(run.x),
          top(run.y + 1) - top(run.y),
        );
      }
      context.clip();
      context.drawImage(
        picture as unknown as CanvasImageSource,
        part.x,
        part.y,
        part.width,
        part.height,
        (x * width) / cols + (boxWidth - drawnWidth) / 2,
        (y * height) / rows + (boxHeight - drawnHeight) / 2,
        drawnWidth,
        drawnHeight,
      );
      context.restore();
    }
    this.tintSelection(context, first, last, left, top);
  }

  /**
   * Shades the images under the selection, whose highlight they cover: only pixels already drawn
   * take the colour. An Alt-drag's column selection shades the whole of the rows between its ends.
   */
  private tintSelection(
    context: CanvasRenderingContext2D,
    first: number,
    last: number,
    left: (x: number) => number,
    top: (y: number) => number,
  ): void {
    const selection = this.terminal.getSelectionPosition();
    const colour = this.terminal.options.theme?.selectionBackground;
    if (selection === undefined || colour === undefined) return;
    const { start, end } = selection;
    const { cols } = this.terminal;
    const scrolled = this.terminal.buffer.active.viewportY;
    context.save();
    context.globalCompositeOperation = 'source-atop';
    context.globalAlpha = SELECTION_ALPHA;
    context.fillStyle = colour;
    for (let y = Math.max(first, start.y - scrolled); y <= Math.min(last, end.y - scrolled); y += 1) {
      const from = left(y === start.y - scrolled ? start.x : 0);
      const to = left(y === end.y - scrolled ? Math.min(end.x, cols) : cols);
      context.fillRect(from, top(y), to - from, top(y + 1) - top(y));
    }
    context.restore();
  }

  dispose(): void {
    this.canvas?.remove();
    this.canvas = null;
    this.context = null;
  }

  private drawings(first: number, last: number, cell: Size): Iterable<Drawing> {
    const drawings = new Map<string, Drawing>();
    const buffer = this.terminal.buffer.active;
    const { cols } = this.terminal;
    const scratch = buffer.getNullCell();
    for (let y = first; y <= last; y += 1) {
      const line = buffer.getLine(buffer.viewportY + y);
      if (line === undefined) continue;
      let any = false;
      const cells: (PlaceholderCell | undefined)[] = [];
      for (let x = 0; x < cols; x += 1) {
        const read = line.getCell(x, scratch);
        const placeholder = read === undefined ? undefined : this.placeholders.read(read);
        cells.push(placeholder);
        any ||= placeholder !== undefined;
      }
      if (!any) continue;
      resolveCells(cells).forEach((at, x) => {
        if (at === null) return;
        const key = `${at.id}/${at.placement}/${x - at.col}/${y - at.row}`;
        let drawing = drawings.get(key);
        if (drawing === undefined) {
          const placed = this.images.find(at.id, at.placement);
          if (placed === null) return;
          const { picture, placement } = placed;
          const part = shownPart(placement, picture);
          if (part === null) return;
          const grid = gridOf(placement, part, cell);
          drawing = { picture, part, grid, x: x - at.col, y: y - at.row, runs: [] };
          drawings.set(key, drawing);
        }
        if (at.row >= drawing.grid.rows || at.col >= drawing.grid.cols) return;
        const run = drawing.runs.at(-1);
        if (run !== undefined && run.y === y && run.x + run.length === x) run.length += 1;
        else drawing.runs.push({ x, y, length: 1 });
      });
    }
    return [...drawings.values()].filter(({ runs }) => runs.length > 0);
  }
}
