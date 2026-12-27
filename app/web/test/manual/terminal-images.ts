/**
 * Draws images in real terminals, over the WebGL and the DOM renderer, and reads the pixels back,
 * which jsdom can't: it has no canvas and no image decoder.
 */
import '../../src/renderers/terminal/terminalView.css';
import type { TerminalLook } from '../../src/model/look';
import { createXtermAdapter } from '../../src/renderers/terminal/xtermAdapter';

const COLS = 60;
const ROWS = 14;
const CELL = '\u{10eeee}';
/** The first of the protocol's marks. */
const MARKS = [0x305, 0x30d, 0x30e, 0x310, 0x312, 0x33d, 0x33e, 0x33f].map((code) => String.fromCodePoint(code));

const query = new URLSearchParams(location.search);
const light = query.get('theme') === 'light';
const look = {
  fontFamily: 'Menlo, monospace',
  fontSize: 13,
  faces: [],
  fontWeight: 400,
  fontWeightBold: 700,
  lineHeight: 1.2,
  letterSpacing: 0,
  minimumContrastRatio: 1,
  theme: light
    ? { background: '#fafafa', foreground: '#24292e', cursor: '#24292e', selectionBackground: '#b6d4fe' }
    : { background: '#1b1d23', foreground: '#d7dae0', cursor: '#d7dae0', selectionBackground: '#3a5f9e' },
} as unknown as TerminalLook;

/** A picture whose quarters are red, green, blue and yellow, with a circle to show its shape. */
async function picture(width: number, height: number): Promise<string> {
  const canvas = document.createElement('canvas');
  canvas.width = width;
  canvas.height = height;
  const context = canvas.getContext('2d')!;
  ['#d62828', '#2a9d3a', '#2456d6', '#e9c216'].forEach((colour, at) => {
    context.fillStyle = colour;
    context.fillRect((at % 2) * (width / 2), Math.floor(at / 2) * (height / 2), width / 2, height / 2);
  });
  context.strokeStyle = '#ffffff';
  context.lineWidth = height / 40;
  context.beginPath();
  context.arc(width / 2, height / 2, height * 0.42, 0, Math.PI * 2);
  context.stroke();
  return canvas.toDataURL('image/png').split(',')[1]!;
}

function transmit(id: number, cols: number, rows: number, data: string): string {
  let out = '';
  for (let at = 0; at < data.length; at += 4096) {
    const control = at === 0 ? `a=T,U=1,q=2,f=100,i=${id},c=${cols},r=${rows},` : '';
    out += `\x1b_G${control}m=${at + 4096 < data.length ? 1 : 0};${data.slice(at, at + 4096)}\x1b\\`;
  }
  return out;
}

/** The image's cells, a string per row, only the first of each marked. */
function cells(id: number, cols: number, rows: number): string[] {
  const colour = `\x1b[38;2;${id >> 16};${(id >> 8) & 255};${id & 255}m`;
  return MARKS.slice(0, rows).map((mark) => `${colour}${CELL}${mark}${CELL.repeat(cols - 1)}\x1b[39m`);
}

/** How an agent's transcript frames a preview: a tool line, then the image in a box. */
function transcript(id: number, cols: number, rows: number): string {
  const rule = '─'.repeat(cols + 2);
  return [
    '\x1b[32m⏺\x1b[39m \x1b[1mRead\x1b[22m(docs/chart.png)',
    '  ⎿  Read image (48 KB)',
    `     \x1b[90m╭${rule}╮\x1b[39m`,
    ...cells(id, cols, rows).map((row) => `     \x1b[90m│\x1b[39m ${row} \x1b[90m│\x1b[39m`),
    `     \x1b[90m╰${rule}╯\x1b[39m`,
    '\x1b[32m⏺\x1b[39m The chart has four quarters and a circle.',
    '\x1b[90m>\x1b[39m ',
  ].join('\r\n');
}

interface Stage {
  host: HTMLElement;
  adapter: ReturnType<typeof createXtermAdapter>;
  write: (text: string) => Promise<void>;
}

const pause = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));

function open(renderer: 'webgl' | 'dom'): Stage {
  const host = document.createElement('div');
  host.className = 'terminal-view';
  host.style.cssText = `width: 560px; height: 270px; position: relative; margin: 8px; background: ${light ? '#fafafa' : '#1b1d23'}`;
  document.getElementById('root')!.appendChild(host);
  const getContext = HTMLCanvasElement.prototype.getContext;
  if (renderer === 'dom') {
    HTMLCanvasElement.prototype.getContext = function (this: HTMLCanvasElement, kind: string, options?: unknown) {
      return kind === 'webgl2' ? null : (getContext as (k: string, o?: unknown) => unknown).call(this, kind, options);
    } as typeof getContext;
  }
  const none = () => {};
  const adapter = createXtermAdapter(
    host,
    { cols: COLS, rows: ROWS },
    {
      onInput: none,
      onAutomaticReply: none,
      onFocusReport: none,
      onMouseMotion: none,
      onFocus: none,
      onCellSize: none,
      onImagePaste: none,
      onControlV: none,
    },
    look,
  );
  HTMLCanvasElement.prototype.getContext = getContext;
  return {
    host,
    adapter,
    write: async (text) => {
      await new Promise<void>((resolve) => adapter.write(new TextEncoder().encode(text), resolve));
      await pause(250);
    },
  };
}

/** The image canvas's colour in the middle of a cell, as `r`, `g`, `b`, `y`, or `.` for none. */
function at({ host }: Stage, col: number, row: number, cols = COLS, rows = ROWS): string {
  const canvas = host.querySelector<HTMLCanvasElement>('.terminal-view__images');
  if (canvas === null) return '.';
  const x = Math.floor(((col + 0.5) * canvas.width) / cols);
  const y = Math.floor(((row + 0.5) * canvas.height) / rows);
  const [r = 0, g = 0, b = 0, a = 0] = canvas.getContext('2d')!.getImageData(x, y, 1, 1).data;
  if (a < 128) return '.';
  if (r > 200 && g > 150) return 'y';
  return r > 150 ? 'r' : g > 120 ? 'g' : 'b';
}

/** Drags with the mouse from the middle of one cell to the middle of another. */
async function drag({ host }: Stage, from: [number, number], to: [number, number]): Promise<void> {
  const box = host.querySelector('.xterm-screen')!.getBoundingClientRect();
  const event = (type: string, [col, row]: [number, number]) =>
    new MouseEvent(type, {
      bubbles: true,
      cancelable: true,
      detail: 1,
      button: 0,
      buttons: type === 'mouseup' ? 0 : 1,
      clientX: box.left + ((col + 0.5) * box.width) / COLS,
      clientY: box.top + ((row + 0.5) * box.height) / ROWS,
    });
  host.querySelector('.xterm-screen')!.dispatchEvent(event('mousedown', from));
  document.dispatchEvent(event('mousemove', to));
  await pause(100);
  document.dispatchEvent(event('mouseup', to));
  await pause(250);
}

/** The bytes of the image canvas in the middle of a cell. */
function pixel({ host }: Stage, col: number, row: number): string {
  const canvas = host.querySelector<HTMLCanvasElement>('.terminal-view__images')!;
  const x = Math.floor(((col + 0.5) * canvas.width) / COLS);
  const y = Math.floor(((row + 0.5) * canvas.height) / ROWS);
  return [...canvas.getContext('2d')!.getImageData(x, y, 1, 1).data].join();
}

const checks: { name: string; pass: boolean; measured: unknown }[] = [];

async function check(renderer: 'webgl' | 'dom', data: string): Promise<void> {
  const stage = open(renderer);
  const { adapter, host, write } = stage;
  const expectAt = (name: string, expected: string, places: [number, number][], cols = COLS, rows = ROWS) => {
    const measured = places.map(([col, row]) => at(stage, col, row, cols, rows)).join('');
    checks.push({ name: `${renderer}: ${name}`, pass: measured === expected, measured });
  };
  checks.push({ name: `${renderer} is the renderer`, pass: adapter.renderer === renderer, measured: adapter.renderer });
  // The square is a little lower than its cells, so its first and last row are partly empty.
  const corners: [number, number][] = [[0, 2], [15, 2], [0, 5], [15, 5]];
  await write(cells(0x123456, 16, 8).join('\r\n'));
  expectAt('nothing without its data', '....', corners);
  await write(transmit(0x123456, 16, 8, data));
  expectAt('the image, once its data came', 'rgby', corners);
  const canvas = host.querySelector<HTMLCanvasElement>('.terminal-view__images')!;
  const box = host.querySelector('.xterm-screen')!.getBoundingClientRect();
  const sharp = canvas.width === Math.round(box.width * devicePixelRatio);
  checks.push({ name: `${renderer}: a pixel per device pixel`, pass: sharp, measured: [canvas.width, devicePixelRatio] });
  // The last cell of its row: the first carries the row's mark.
  await write('\x1b[3;16HX');
  await write('\x1b[6;1H\x1b[K');
  expectAt('gone where text or an erase came', 'r...', corners);
  await write(`\x1b[2J\x1b[3;1H${cells(0x123456, 16, 8).join('\r\n')}`);
  expectAt('moved with its cells', 'rgby', corners.map(([col, row]) => [col, row + 2]));
  const places: [number, number][] = [[12, 5], [2, 6], [2, 7], [12, 7]];
  const before = places.map(([col, row]) => pixel(stage, col, row));
  await drag(stage, [8, 5], [8, 7]);
  const shaded = places.map(([col, row], n) => (pixel(stage, col, row) === before[n] ? 'n' : 'y')).join('');
  checks.push({ name: `${renderer}: shaded under a selection`, pass: shaded === 'yyyn', measured: shaded });
  await drag(stage, [30, 9], [30, 9]);
  const clear = places.every(([col, row], n) => pixel(stage, col, row) === before[n]);
  checks.push({ name: `${renderer}: clear after it`, pass: clear, measured: clear });
  adapter.resize({ cols: 40, rows: 12 });
  await pause(250);
  expectAt('after a resize', 'rgby', corners.map(([col, row]) => [col, row + 2]), 40, 12);
  adapter.applyLook({ ...look, fontSize: 9 });
  await pause(250);
  expectAt('after a font change', 'rgby', corners.map(([col, row]) => [col, row + 2]), 40, 12);
  adapter.dispose();
  host.remove();
}

async function main(): Promise<void> {
  const data = await picture(640, 640);
  const only = query.get('renderer') as 'webgl' | 'dom' | null;
  if (query.get('scene') === null) for (const renderer of ['webgl', 'dom'] as const) await check(renderer, data);
  // Left on the page to look at.
  for (const renderer of only === null ? (['webgl', 'dom'] as const) : [only]) {
    const stage = open(renderer);
    const { write } = stage;
    await write(
      query.get('scene') === 'transcript'
        ? transmit(0x2a0007, 14, 6, data) + transcript(0x2a0007, 14, 6)
        : transmit(7, 16, 8, data) + transmit(8, 24, 5, await picture(900, 300)) +
            `Text above, and an image beside another:\r\n\r\n${cells(7, 16, 8).join('\r\n')}\r\n\r\nText below.` +
            cells(8, 24, 5).map((row, y) => `\x1b[${y + 4};22H${row}`).join(''),
    );
    if (query.get('scene') === 'selection') await drag(stage, [5, 4], [30, 6]);
  }
  const failed = checks.filter(({ pass }) => !pass);
  const text = JSON.stringify({ passed: checks.length - failed.length, failed }, null, 2);
  document.getElementById('result')!.textContent = text;
  (window as unknown as { RESULT: string }).RESULT = text;
}

main().catch((error: unknown) => {
  document.getElementById('result')!.textContent = String(error);
  (window as unknown as { RESULT: string }).RESULT = `error ${String(error)}`;
});
