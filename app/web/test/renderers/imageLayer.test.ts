import { Terminal } from '@xterm/xterm';
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import { gridOf, ImageLayer, resolveCells, shownPart } from '../../src/renderers/terminal/imageLayer';
import { keepImagePlaceholders, type PlaceholderCell } from '../../src/renderers/terminal/imagePlaceholders';
import type { PlacedImage, Picture } from '../../src/renderers/terminal/terminalImages';
import { CELL, imageContext, installFakeScreen, screenMap } from '../support/fakeScreen';
import { MARK, PLACEHOLDER as P } from '../support/kittyImages';
import { installTerminalDom } from '../support/terminalDom';

const [M0, M1, M2, M3] = MARK;
const GRID = { cols: 4, rows: 2 };
/** A picture of the shape of `GRID`, so it fills its cells. */
const picture = (scale = 1): Picture => ({ width: 40 * scale, height: 40 * scale, close() {} });

/** The whole 4 × 2 picture of ID 42, every cell with its marks. */
const FULL = [M0, M1]
  .map((row) => `\x1b[38;5;42m${[M0, M1, M2, M3].map((col) => P + row + col).join('')}\x1b[m`)
  .join('\r\n');
/** The same, with only the first cell of each row marked. */
const INHERITING = [M0, M1].map((row) => `\x1b[38;5;42m${P}${row}${P}${P}${P}\x1b[m`).join('\r\n');

describe('resolveCells (#441)', () => {
  const cell = (marks: number[], image = 42, placement = 0): PlaceholderCell => ({ image, placement, marks });
  const at = (...cells: (PlaceholderCell | undefined)[]) =>
    resolveCells(cells).map((part) => (part === null ? null : [part.id, part.row, part.col]));

  it('fills in missing marks from the left', () => {
    expect(at(cell([1, 2, 1]), cell([]), cell([1]), cell([1, 5]))).toEqual([
      [2 ** 24 + 42, 1, 2],
      [2 ** 24 + 42, 1, 3],
      [2 ** 24 + 42, 1, 4],
      [2 ** 24 + 42, 1, 5],
    ]);
  });

  it('takes nothing from a cell the marks do not continue', () => {
    const left = cell([1, 2, 1]);
    expect(at(left, cell([2]))[1]).toEqual([42, 2, 0]);
    expect(at(left, cell([1, 4]))[1]).toEqual([42, 1, 4]);
    expect(at(left, cell([1, 3, 0]))[1]).toEqual([42, 1, 3]);
    expect(at(left, cell([], 43))[1]).toEqual([43, 0, 0]);
    expect(at(left, cell([], 42, 5))[1]).toEqual([42, 0, 0]);
    expect(at(left, undefined, cell([]))).toEqual([[2 ** 24 + 42, 1, 2], null, [42, 0, 0]]);
  });
});

it('gridOf works out a side the program left out', () => {
  const image = { width: 100, height: 50 };
  expect(gridOf({ cols: 4, rows: 2 }, image, CELL)).toEqual({ cols: 4, rows: 2 });
  expect(gridOf({ cols: 0, rows: 0 }, image, CELL)).toEqual({ cols: 10, rows: 3 });
  expect(gridOf({ cols: 5, rows: 0 }, image, CELL)).toEqual({ cols: 5, rows: 2 });
  expect(gridOf({ cols: 0, rows: 2 }, image, CELL)).toEqual({ cols: 8, rows: 2 });
});

it('shownPart keeps a crop inside the picture', () => {
  const image = { width: 100, height: 50 };
  const part = (x: number, y: number, width: number, height: number) =>
    shownPart({ cols: 1, rows: 1, crop: { x, y, width, height } }, image);
  expect(shownPart({ cols: 1, rows: 1 }, image)).toEqual({ x: 0, y: 0, width: 100, height: 50 });
  expect(part(10, 20, 30, 10)).toEqual({ x: 10, y: 20, width: 30, height: 10 });
  expect(part(10, 20, 0, 0)).toEqual({ x: 10, y: 20, width: 90, height: 30 });
  expect(part(10, 20, 4294967295, 4294967295)).toEqual({ x: 10, y: 20, width: 90, height: 30 });
  expect(part(100, 0, 5, 5)).toBeNull();
  expect(part(0, 50, 5, 5)).toBeNull();
});

describe('ImageLayer (#441)', () => {
  let terminal: Terminal;
  let host: HTMLElement;
  let layer: ImageLayer;
  let images: Map<string, PlacedImage<Picture>>;
  let screen: { uninstall: () => void };

  beforeAll(() => {
    installTerminalDom();
  });

  beforeEach(() => {
    host = document.createElement('div');
    document.body.appendChild(host);
    terminal = new Terminal({ cols: 12, rows: 6, allowProposedApi: true, scrollback: 20, theme: { selectionBackground: '#123456' } });
    screen = installFakeScreen(() => terminal);
    images = new Map([['42/0', { picture: picture(), placement: GRID }]]);
    layer = new ImageLayer(terminal, keepImagePlaceholders(terminal), {
      get drawable() {
        return images.size > 0;
      },
      find: (id, placement) => images.get(`${id}/${placement}`) ?? null,
    });
    terminal.open(host);
    terminal.onRender(({ start, end }) => layer.draw(start, end));
  });

  afterEach(() => {
    terminal.dispose();
    host.remove();
    screen.uninstall();
    vi.unstubAllGlobals();
  });

  const rendered = () => new Promise((resolve) => setTimeout(resolve, 40));
  const write = async (text: string) => {
    await new Promise<void>((resolve) => terminal.write(text, resolve));
    await rendered();
  };
  /** jsdom has no layout, so xterm's viewport can't scroll: this moves the buffer as it would. */
  const scrollBy = async (lines: number) => {
    const core = (terminal as unknown as { _core: { _bufferService: { scrollLines: (n: number) => void } } })._core;
    core._bufferService.scrollLines(lines);
    terminal.refresh(0, terminal.rows - 1);
    await rendered();
  };
  const shown = () => screenMap(host, GRID, terminal.cols, terminal.rows).map((row) => row.replace(/\.+$/, ''));

  it.each([
    ['every cell marked', FULL],
    ['marks inherited', INHERITING],
  ])('draws each cell its part of the picture: %s', async (_name, cells) => {
    await write(`ab\r\n  ${cells.replace('\r\n', '\r\n  ')}`);
    expect(shown()).toEqual(['', '..ABCD', '..EFGH', '', '', '']);
    expect(imageContext(host)?.drawCalls).toBeGreaterThan(0);
  });

  it('draws once the image is there, and has no canvas when it is gone', async () => {
    images.clear();
    await write(FULL);
    expect(imageContext(host)).toBeNull();
    images.set('42/0', { picture: picture(), placement: GRID });
    layer.drawAll();
    expect(shown().slice(0, 2)).toEqual(['ABCD', 'EFGH']);
    expect(imageContext(host)?.drawCalls).toBe(1);
    images.clear();
    layer.drawAll();
    expect(imageContext(host)).toBeNull();
  });

  it('reads no cell while there is no image to draw', async () => {
    const active = Object.getPrototypeOf(terminal.buffer.active) as { getLine: (y: number) => unknown };
    const read = vi.spyOn(active, 'getLine');
    layer.drawAll();
    expect(read).toHaveBeenCalled();
    images.clear();
    read.mockClear();
    await write(FULL);
    layer.drawAll();
    expect(read).not.toHaveBeenCalled();
    read.mockRestore();
  });

  it.each([
    ['a palette colour', '\x1b[38;5;42m', '', '42/0'],
    ['one of the 16 colours', '\x1b[33m', '', '3/0'],
    ['a bright colour', '\x1b[93m', '', '11/0'],
    ['a palette colour after one of 24 bits', '\x1b[38;2;1;2;3m\x1b[38;5;42m', '', '42/0'],
    ['24 bits', '\x1b[38;2;1;2;3m', '', `${0x010203}/0`],
    ['24 bits and the high byte', '\x1b[38;2;1;2;3m', M2, `${0x02010203}/0`],
    ['a placement in the underline colour', '\x1b[38;5;42m\x1b[58;5;7m', '', '42/7'],
    ['no placement, once the underline colour is reset', '\x1b[38;5;42m\x1b[58;5;7m\x1b[59m', '', '42/0'],
    ['a 24-bit placement', '\x1b[38;5;42m\x1b[58;2;0;1;0m', '', '42/256'],
  ])('reads the ID from %s', async (_name, colour, high, key) => {
    images = new Map([[key, { picture: picture(), placement: GRID }]]);
    await write(`${colour}${P}${M0}${M1}${high}\x1b[mx`);
    expect(shown()[0]).toBe('B');
  });

  it('draws nothing for the default colour, another ID or placement, or a cell outside the placement', async () => {
    await write(
      `${P}${M0}${M0}\x1b[38;5;41m${P}${M0}${M0}\x1b[38;5;42m\x1b[58;5;9m${P}${M0}${M0}\x1b[59m` +
        `${P}${M2}${M0}${P}${M0}${MARK[4]}`,
    );
    expect(shown()[0]).toBe('');
    expect(imageContext(host)?.drawCalls).toBe(0);
  });

  it('a restored cursor has the placement it was saved with, not the one used since', async () => {
    const cell = (col: string) => `${P}${M0}${col}`;
    // Saved without a placement; the colours in between name one there isn't.
    await write(`\x1b[38;5;42m\x1b7\x1b[4;58;5;3mx\x1b8${cell(M0)}\x1b[m\r\n`);
    expect(shown()[0]).toBe('A');
    // Saved with one, which only the cell after the restore has.
    images = new Map([['42/7', { picture: picture(), placement: GRID }]]);
    await write(`\x1b[38;5;42;58;5;7m\x1b[s\x1b[58;5;3mx\x1b[u${cell(M1)}\x1b[58;5;3m${cell(M1)}\x1b[m`);
    expect(shown()[1]).toBe('B');
    // And the cell isn't underlined, as the text around it isn't.
    const { extended } = terminal.buffer.active.getLine(0)?.getCell(0) as unknown as {
      extended: { underlineStyle: number };
    };
    expect(extended.underlineStyle).toBe(0);
  });

  it('a mark that comes after its cell was drawn moves it', async () => {
    await write(`\x1b[38;5;42m${P}`);
    expect(shown()[0]).toBe('A');
    await write(M1);
    expect(shown()[0]).toBe('E');
    await write(M2);
    expect(shown()[0]).toBe('G');
  });

  it('fits a picture of another shape in the middle of its cells', async () => {
    images.set('42/0', { picture: { width: 40, height: 10, close() {} }, placement: { cols: 4, rows: 3 } });
    await write([M0, M1, M2].map((row) => `\x1b[38;5;42m${P}${row}${P}${P}${P}`).join('\r\n'));
    const drawn = imageContext(host)?.cells;
    expect([...(drawn?.keys() ?? [])]).toEqual(['0,1', '1,1', '2,1', '3,1']);
    expect(drawn?.get('0,1')).toMatchObject({ u: 0.125, v: 0.5 });
  });

  it('draws only the cropped part', async () => {
    // The right half of the lower row, one cell high.
    const crop = { x: 20, y: 20, width: 0, height: 20 };
    images.set('42/0', { picture: picture(), placement: { cols: 2, rows: 1, crop } });
    await write(`\x1b[38;5;42m${P}${P}`);
    expect(shown()[0]).toBe('GH');
    images.set('42/0', { picture: picture(), placement: { cols: 2, rows: 1, crop: { ...crop, x: 40 } } });
    layer.drawAll();
    expect(shown()[0]).toBe('');
  });

  it('keeps only the cells that are left: text over one, erased, cut off, moved', async () => {
    await write(`${FULL}\x1b[1;2HX\x1b[2;3H\x1b[K`);
    expect(shown().slice(0, 2)).toEqual(['A.CD', 'EF']);
    await write('\x1b[1;1H\x1b[L');
    expect(shown().slice(0, 3)).toEqual(['', 'A.CD', 'EF']);
    await write('\x1b[2;1H\x1b[P');
    expect(shown().slice(0, 3)).toEqual(['', '.CD', 'EF']);
    await write('\x1b[2J');
    expect(shown()).toEqual(['', '', '', '', '', '']);
  });

  it('text over the first of inheriting cells shifts the rest, as in a fresh paint', async () => {
    await write(`${INHERITING}\x1b[1;1HX`);
    expect(shown().slice(0, 2)).toEqual(['.ABC', 'EFGH']);
  });

  it('scrolls with the text, into the history and back, and leaves with it', async () => {
    await write(`${FULL}\r\n\r\n\r\n\r\n\r\n`);
    expect(shown()[0]).toBe('EFGH');
    await write('\r\n\r\n');
    expect(shown().join('')).toBe('');
    await scrollBy(-20);
    expect(shown().slice(0, 2)).toEqual(['ABCD', 'EFGH']);
    await scrollBy(20);
    await write('\r\n'.repeat(40));
    await scrollBy(-20);
    expect(shown().join('')).toBe('');
  });

  it('follows the screen the program is on', async () => {
    await write(FULL);
    await write('\x1b[?1049h');
    expect(shown().join('')).toBe('');
    await write(`\x1b[4;1H${FULL}`);
    expect(shown().slice(3, 5)).toEqual(['ABCD', 'EFGH']);
    await write('\x1b[?1049l');
    expect(shown()).toEqual(['ABCD', 'EFGH', '', '', '', '']);
  });

  it('keeps each cell its part through a reflow to fewer columns and back', async () => {
    await write(`${FULL}\r\n`);
    terminal.resize(3, 6);
    await rendered();
    expect(shown().slice(0, 4)).toEqual(['ABC', 'D', 'EFG', 'H']);
    terminal.resize(12, 6);
    await rendered();
    expect(shown().slice(0, 2)).toEqual(['ABCD', 'EFGH']);
  });

  it('draws again at the new size when the screen or the pixel ratio changes', async () => {
    await write(FULL);
    const canvas = imageContext(host)?.canvas;
    expect([canvas?.width, canvas?.height]).toEqual([120, 120]);
    terminal.resize(20, 8);
    await rendered();
    expect([canvas?.width, canvas?.height, canvas?.style.width]).toEqual([200, 160, '200px']);
    expect(shown().slice(0, 2)).toEqual(['ABCD', 'EFGH']);
    vi.stubGlobal('devicePixelRatio', 2);
    imageContext(host)?.cells.clear();
    // One row is enough to notice, and all of them are drawn.
    layer.draw(7, 7);
    expect([canvas?.width, canvas?.height, canvas?.style.width]).toEqual([400, 320, '200px']);
    expect(shown().slice(0, 2)).toEqual(['ABCD', 'EFGH']);
  });

  it('draws two pictures, and the same one twice', async () => {
    images.set('43/0', { picture: picture(2), placement: GRID });
    const other = INHERITING.replaceAll('5;42', '5;43').replace('\r\n', '\x1b[5;6H');
    await write(`${INHERITING}\x1b[4;1H${INHERITING}\x1b[4;6H${other}`);
    expect(shown()).toEqual(['ABCD', 'EFGH', '', 'ABCD.ABCD', 'EFGH.EFGH', '']);
    const cells = imageContext(host)?.cells;
    expect(cells?.get('0,3')?.picture).toBe(images.get('42/0')?.picture);
    expect(cells?.get('5,3')?.picture).toBe(images.get('43/0')?.picture);
  });

  it('shades the images under a selection, and only there', async () => {
    const shaded = () =>
      [...(imageContext(host)?.cells ?? [])].filter(([, drawn]) => drawn.tint === '#123456').map(([key]) => key);
    await write(`\r\n\r\n\r\n\r\n\r\n\r\n${FULL}`);
    layer.drawAll();
    expect(shaded()).toEqual([]);
    const { viewportY } = terminal.buffer.active;
    expect(viewportY).toBeGreaterThan(0);
    // From the second cell of the picture's first row to the second of its last.
    terminal.select(1, viewportY + 4, terminal.cols + 1);
    layer.drawAll();
    expect(shaded()).toEqual(['1,4', '2,4', '3,4', '0,5', '1,5']);
    terminal.clearSelection();
    layer.drawAll();
    expect(shaded()).toEqual([]);
  });

  it('is gone after dispose', async () => {
    await write(FULL);
    expect(imageContext(host)).not.toBeNull();
    layer.dispose();
    expect(imageContext(host)).toBeNull();
  });
});

describe('keepImagePlaceholders without the xterm it knows (#441)', () => {
  it('leaves the terminal alone without its input handler or parser', () => {
    expect(() => keepImagePlaceholders({} as Terminal)).not.toThrow();
    const handler = { print: vi.fn() };
    const { print } = handler;
    keepImagePlaceholders({ _core: { _inputHandler: handler } } as unknown as Terminal);
    expect(handler.print).toBe(print);
  });

  it('shows blank cells without its attributes', () => {
    const printed: number[] = [];
    const handler = {
      _parser: { precedingJoinState: 1 },
      print: (data: Uint32Array, start: number, end: number) => void printed.push(...data.slice(start, end)),
    };
    keepImagePlaceholders({ _core: { _inputHandler: handler } } as unknown as Terminal);
    const data = Uint32Array.from([0x41, 0x10eeee, 0x305, 0x305, 0x42]);
    handler.print(data, 0, data.length);
    expect(printed).toEqual([0x41, 0x20, 0x42]);
  });
});
