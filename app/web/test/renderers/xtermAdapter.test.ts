import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import { DEFAULT_LOOK, resolveLook, type TerminalLook } from '../../src/model/look';
import type { XtermAdapter, XtermCallbacks } from '../../src/renderers/terminal/adapter';
import { decodeWithWebview, TerminalImages } from '../../src/renderers/terminal/terminalImages';
import { imageContext, installFakeScreen, screenMap } from '../support/fakeScreen';
import { MARK, png, settle, transmit } from '../support/kittyImages';
import { installTerminalDom } from '../support/terminalDom';
import { renderHook } from '@testing-library/react';
import { useGlobalShortcut } from '../../src/shell/useGlobalShortcut';
import { LINUX_PLATFORM, setPlatform } from '../support/platform';

const webgl = vi.hoisted(() => ({
  events: [] as string[],
  failOnLoad: false,
  failOnConstruct: false,
  contextLoss: [] as Array<() => void>,
}));

/** xterm's own mouse event, which its mouse service encodes as the program's modes say. */
interface MouseReport {
  col: number;
  row: number;
  x: number;
  y: number;
  /** 0 left, 1 middle, 2 right, 3 none, 4 wheel. */
  button: number;
  /** 0 up, 1 down, 32 move. */
  action: number;
  ctrl: boolean;
  alt: boolean;
  shift: boolean;
}

const terminals = vi.hoisted(
  () =>
    [] as Array<{
      _core: {
        coreService: { triggerBinaryEvent(data: string): void; triggerDataEvent(data: string): void };
        coreMouseService: { triggerMouseEvent(event: MouseReport): boolean };
        _charSizeService: { measure(): void };
      };
      options: {
        fontFamily?: string;
        fontSize?: number;
        fontWeight?: unknown;
        fontWeightBold?: unknown;
        lineHeight?: number;
        letterSpacing?: number;
        minimumContrastRatio?: number;
        theme?: { background?: string };
      };
    }>,
);

vi.mock('@xterm/xterm', async (importOriginal) => {
  const actual = await importOriginal<typeof import('@xterm/xterm')>();
  return {
    ...actual,
    Terminal: class extends actual.Terminal {
      constructor(options?: ConstructorParameters<typeof actual.Terminal>[0]) {
        super(options);
        terminals.push(this as unknown as (typeof terminals)[number]);
      }
    },
  };
});

vi.mock('@xterm/addon-webgl', () => ({
  WebglAddon: class {
    constructor() {
      if (webgl.failOnConstruct) throw new Error('webgl constructor failed');
    }
    activate(): void {
      if (webgl.failOnLoad) throw new Error('webgl unavailable');
      const opened = document.querySelector('.terminal-view__xterm .xterm') !== null;
      webgl.events.push(opened ? 'webgl:activate:after-open' : 'webgl:activate:before-open');
    }
    dispose(): void {
      const live = document.querySelector('.terminal-view__xterm .xterm') !== null;
      webgl.events.push(live ? 'webgl:dispose:terminal-live' : 'webgl:dispose');
    }
    onContextLoss(listener: () => void): { dispose(): void } {
      webgl.contextLoss.push(listener);
      return { dispose() {} };
    }
  },
}));

const { createXtermAdapter } = await import('../../src/renderers/terminal/xtermAdapter');

const decoder = new TextDecoder();

interface Harness {
  adapter: XtermAdapter;
  host: HTMLElement;
  inputs: string[];
  binary: number[][];
  cells: Array<{ width: number; height: number }>;
  replies: string[];
  focusReports: string[];
  motions: string[];
  focus: ReturnType<typeof vi.fn>;
  images: Blob[];
  /** Each Ctrl+V: how many inputs had gone out before it. */
  controlVs: number[];
  repeats: boolean[];
  term: () => HTMLTextAreaElement;
}

function make(look: TerminalLook = DEFAULT_LOOK.terminal, kept?: TerminalImages): Harness {
  const host = document.createElement('div');
  document.body.appendChild(host);
  const inputs: string[] = [];
  const binary: number[][] = [];
  const cells: Array<{ width: number; height: number }> = [];
  const replies: string[] = [];
  const focusReports: string[] = [];
  const motions: string[] = [];
  const focus = vi.fn();
  const images: Blob[] = [];
  const controlVs: number[] = [];
  const repeats: boolean[] = [];
  const callbacks: XtermCallbacks = {
    onInput: (b) => {
      inputs.push(decoder.decode(b));
      binary.push([...b]);
    },
    onAutomaticReply: (b) => replies.push(decoder.decode(b)),
    onFocusReport: (b) => focusReports.push(decoder.decode(b)),
    onMouseMotion: (b) => motions.push(String.fromCharCode(...b)),
    onFocus: focus,
    onCellSize: (c) => cells.push(c),
    onImagePaste: (image) => images.push(image),
    onControlV: (repeat) => {
      controlVs.push(inputs.length);
      repeats.push(repeat);
    },
  };
  const adapter = createXtermAdapter(host, { cols: 80, rows: 24 }, callbacks, look, kept);
  return {
    adapter,
    host,
    inputs,
    binary,
    cells,
    replies,
    focusReports,
    motions,
    focus,
    images,
    controlVs,
    repeats,
    term: () => host.querySelector('textarea') as HTMLTextAreaElement,
  };
}

function write(adapter: XtermAdapter, text: string): Promise<void> {
  return new Promise((resolve) => adapter.write(new TextEncoder().encode(text), resolve));
}

describe('createXtermAdapter', () => {
  beforeAll(() => {
    installTerminalDom();
  });

  beforeEach(() => {
    webgl.events.length = 0;
    webgl.failOnLoad = false;
    webgl.failOnConstruct = false;
    webgl.contextLoss.length = 0;
    document.body.innerHTML = '';
  });

  it('loads the Unicode 11 addon and uses Unicode 11 widths', async () => {
    const h = make();
    await write(h.adapter, '\u{1F600}\x1b[?6n');
    await Promise.resolve();
    expect(h.replies).toEqual(['\x1b[?1;3R']);
    h.adapter.dispose();
  });

  it('loads the WebGL addon after open', () => {
    const h = make();
    expect(webgl.events).toEqual(['webgl:activate:after-open']);
    expect(h.adapter.renderer).toBe('webgl');
    expect(h.host.querySelector('.terminal-view__xterm .xterm')).not.toBeNull();
    h.adapter.dispose();
  });

  it('falls back to the DOM renderer when the WebGL addon fails to load', () => {
    webgl.failOnLoad = true;
    const h = make();
    expect(h.adapter.renderer).toBe('dom');
    h.adapter.dispose();
  });

  it('falls back to the DOM renderer when the WebGL addon constructor throws', () => {
    webgl.failOnConstruct = true;
    const h = make();
    expect(h.adapter.renderer).toBe('dom');
    h.adapter.dispose();
  });

  it('disposes the WebGL addon and keeps the DOM renderer on context loss', () => {
    const h = make();
    expect(h.adapter.renderer).toBe('webgl');
    webgl.contextLoss[0]?.();
    expect(webgl.events).toContain('webgl:dispose:terminal-live');
    expect(h.adapter.renderer).toBe('dom');
    h.adapter.dispose();
  });

  it('disposes the addon before the terminal', () => {
    const h = make();
    h.adapter.dispose();
    expect(webgl.events).toEqual(['webgl:activate:after-open', 'webgl:dispose:terminal-live']);
    expect(h.host.querySelector('.terminal-view__xterm')).toBeNull();
  });

  it('constructs from the look', () => {
    const h = make();
    const terminal = terminals.at(-1);
    const look = DEFAULT_LOOK.terminal;
    expect(terminal?.options).toMatchObject({
      fontFamily: look.fontFamily,
      fontSize: look.fontSize,
      fontWeight: look.fontWeight,
      fontWeightBold: look.fontWeightBold,
      lineHeight: 1,
      minimumContrastRatio: look.minimumContrastRatio,
      theme: { background: look.theme.background },
    });
    h.adapter.dispose();
  });

  it('exposes no clear method', () => {
    const h = make();
    expect(Object.keys(h.adapter).sort()).toEqual(
      ['applyLook', 'dispose', 'focus', 'hasFocus', 'paste', 'renderer', 'resize', 'write'].sort(),
    );
    h.adapter.dispose();
  });

  describe('image placeholders (#441)', () => {
    const CELL = '\u{10eeee}';
    const bytes = (text: string) => Array.from(new TextEncoder().encode(text));
    /** What a fresh terminal shows on its first row, its cursor column and the OSC 8 data it read. */
    async function show(...writes: number[][]) {
      const h = make();
      const term = terminals.at(-1) as unknown as import('@xterm/xterm').Terminal;
      const links: string[] = [];
      term.parser.registerOscHandler(8, (data) => {
        links.push(data);
        return true;
      });
      for (const write of writes) {
        await new Promise<void>((resolve) => h.adapter.write(Uint8Array.from(write), resolve));
      }
      const buffer = term.buffer.active;
      const shown = { row: buffer.getLine(0)?.translateToString(true), column: buffer.cursorX, links };
      h.adapter.dispose();
      return shown;
    }

    it('shows each with its marks as one blank cell', async () => {
      const row = bytes(`|\x1b[38;5;42m${CELL}\u0305\u0305${CELL}\u0305\u030d\u030e${CELL}\x1b[0m|`);
      expect(await show(row)).toEqual({ row: '|   |', column: 5, links: [] });
    });

    it('shows the same wherever the output is split', async () => {
      const text = bytes(`|${CELL}\u0305\u{1d185}${CELL}|`);
      for (let at = 1; at < text.length; at += 1) {
        expect(await show(text.slice(0, at), text.slice(at))).toEqual({ row: '|  |', column: 4, links: [] });
      }
      expect(await show(...text.map((byte) => [byte]))).toEqual({ row: '|  |', column: 4, links: [] });
    });

    it.each([
      ['a line break', '\r\n'],
      ['a cursor move', '\x1b[1;9H'],
      ['a colour change', '\x1b[31m'],
    ])('treats a mark after %s as xterm does after a space', async (_name, between) => {
      const rest = `${between}\u0305X`;
      const expected = await show(bytes(` ${rest}`));
      expect(await show(bytes(`${CELL}${rest}`))).toEqual(expected);
      expect(await show(bytes(CELL), bytes(between), bytes('\u0305X'))).toEqual(expected);
      expect((await show(bytes(`${CELL}${between}X`))).column).toBeLessThan(expected.column);
    });

    it('keeps a mark the protocol does not use, and a fourth mark', async () => {
      expect(await show(bytes(`|${CELL}\u0903|`))).toMatchObject({ row: '| \u0903|', column: 4 });
      expect(await show(bytes(`${CELL}${'\u0305'.repeat(4)}|`))).toMatchObject({ row: ' \u0305|' });
      expect(await show(bytes('e\u0305|'))).toMatchObject({ row: 'e\u0305|' });
    });

    it.each([
      ['a plain opener', []],
      ['a stray continuation byte after ESC', [0xbb]],
      ['a byte order mark after ESC', [0xef, 0xbb, 0xbf]],
    ])("leaves a hyperlink's URL alone: %s", async (_name, stray) => {
      const url = `;https://example.com/${CELL}\u0305`;
      const text = [0x1b, ...stray, ...bytes(`]8;${url}\x07link`)];
      expect(await show(text)).toEqual({ row: 'link', column: 4, links: [url] });
      for (let at = 1; at < text.length; at += 1) {
        expect((await show(text.slice(0, at), text.slice(at))).links).toEqual([url]);
      }
    });

    it('leaves a malformed control sequence as xterm reads it', async () => {
      expect(await show(bytes(`X\x1b[5${CELL}qY`))).toMatchObject({ row: 'XqY', column: 3 });
    });
  });

  describe('inline images (#441)', () => {
    const CELL = '\u{10eeee}';
    const [M0, M1] = MARK;
    const GRID = { cols: 4, rows: 2 };
    const IMAGE = transmit('a=T,U=1,q=2,f=100,i=42,c=4,r=2', png(40, 40), 32);
    const CELLS = [M0, M1].map((row) => `\x1b[38;5;42m${CELL}${row}${CELL.repeat(3)}\x1b[m`).join('\r\n');
    /** What herdr-core 0.1.23 starts a paint with. */
    const PAINT = '\x18\x1b[!p\x1b[?1049l\x1b[H\x1b[2J';
    interface Bitmap {
      width: number;
      height: number;
      closed: boolean;
      close: () => void;
    }
    let bitmaps: Bitmap[];
    let decode: ReturnType<typeof vi.fn>;
    let screen: { uninstall: () => void };

    beforeEach(() => {
      bitmaps = [];
      decode = vi.fn((blob: Blob) => {
        void blob;
        const bitmap: Bitmap = {
          width: 40,
          height: 40,
          closed: false,
          close() {
            this.closed = true;
          },
        };
        bitmaps.push(bitmap);
        return Promise.resolve(bitmap);
      });
      vi.stubGlobal('createImageBitmap', decode);
      screen = installFakeScreen(() => terminals.at(-1) as unknown as { cols: number; rows: number });
    });

    afterEach(() => {
      vi.unstubAllGlobals();
      screen.uninstall();
    });

    const drawn = async (h: Harness) => {
      await new Promise((resolve) => setTimeout(resolve, 40));
      return screenMap(h.host, GRID, 6, 3);
    };
    const NOTHING = ['......', '......', '......'];
    const WHOLE = ['ABCD..', 'EFGH..', '......'];

    it('draws an image from the output, with the cells before or after it', async () => {
      for (const output of [IMAGE + CELLS, CELLS + IMAGE]) {
        const h = make();
        await write(h.adapter, output);
        expect(await drawn(h)).toEqual(WHOLE);
        h.adapter.dispose();
      }
    });

    it('draws once a frame, however many commands the output holds', async () => {
      const h = make();
      await write(h.adapter, IMAGE + CELLS);
      await drawn(h);
      const context = imageContext(h.host);
      if (context === null) throw new Error('no canvas');
      const before = context.drawCalls;
      await write(h.adapter, '\x1b_Ga=p,U=1,i=42,c=4,r=2\x1b\\'.repeat(200));
      expect(await drawn(h)).toEqual(WHOLE);
      expect(context.drawCalls - before).toBeGreaterThan(0);
      expect(context.drawCalls - before).toBeLessThan(20);
      // Each later image is drawn when it is decoded, with no output to bring it about.
      for (const size of [1, 2]) {
        let decoded = (): void => {};
        decode.mockImplementationOnce(
          () => new Promise((resolve) => (decoded = () => resolve({ width: 40, height: 40, close() {} }))),
        );
        await write(h.adapter, transmit('a=T,U=1,f=100,i=42,c=4,r=2', png(40, 40, new Uint8Array(size))));
        await drawn(h);
        const calls = context.drawCalls;
        decoded();
        await drawn(h);
        expect(context.drawCalls).toBeGreaterThan(calls);
      }
      h.adapter.dispose();
    });

    it('decodes the image once however the output is split', async () => {
      const small = transmit('a=T,U=1,f=100,i=42,c=4,r=2', png(40, 40, new Uint8Array(1)), 44);
      const bytes = new TextEncoder().encode(`${small}${CELLS}`);
      const h = make();
      // Every byte is GraphicsScanner's test; here the parts work together.
      for (let at = 1; at < bytes.length; at += 3) {
        decode.mockClear();
        // RIS: nothing is left of the last round.
        h.adapter.write(new TextEncoder().encode('\x1bc'), () => {});
        h.adapter.write(bytes.slice(0, at), () => {});
        await new Promise<void>((resolve) => h.adapter.write(bytes.slice(at), resolve));
        await settle();
        expect([at, decode.mock.calls.length]).toEqual([at, 1]);
      }
      expect(await drawn(h)).toEqual(WHOLE);
      h.adapter.dispose();
    });

    it('with the DOM renderer, and after the WebGL context is lost', async () => {
      const lost = make();
      await write(lost.adapter, IMAGE + CELLS);
      webgl.contextLoss[0]?.();
      await write(lost.adapter, '\x1b[H\x1b[L');
      expect(lost.adapter.renderer).toBe('dom');
      expect(await drawn(lost)).toEqual(['......', 'ABCD..', 'EFGH..']);
      lost.adapter.dispose();
      webgl.failOnLoad = true;
      const dom = make();
      await write(dom.adapter, IMAGE + CELLS);
      expect(await drawn(dom)).toEqual(WHOLE);
      dom.adapter.dispose();
    });

    it('a paint keeps the images and draws them in its cells', async () => {
      const h = make();
      await write(h.adapter, IMAGE + CELLS);
      await write(h.adapter, `${PAINT}\r\n${CELLS}`);
      expect(await drawn(h)).toEqual(['......', 'ABCD..', 'EFGH..']);
      h.adapter.dispose();
    });

    describe('a paint that brings the images, as herdr-core PR #237 writes it', () => {
      const START = '\x1b_Gq=2,m=0;\x1b\\\x1b_Ga=d,d=R,x=1,y=4294967295,q=2\x1b\\\x1b]8;;\x1b\\\x1b[H\x1b[2J';
      /** Its chunks repeat `q=2`: `a=t,f=100,i=…,q=2,m=1` and then `q=2,m=…`. */
      const data = (id: number) =>
        transmit(`a=t,f=100,i=${id},q=2`, png(40, 40), 32).replaceAll('\x1b_Gm=', '\x1b_Gq=2,m=');

      it('draws the images that come after the text', async () => {
        const h = make();
        await write(h.adapter, `${START}${CELLS}\x1b]2;title\x1b\\`);
        expect(await drawn(h)).toEqual(NOTHING);
        await write(h.adapter, data(42));
        expect(await drawn(h)).toEqual(NOTHING);
        await write(h.adapter, '\x1b_Ga=p,U=1,i=42,c=4,r=2,q=2\x1b\\');
        expect(await drawn(h)).toEqual(WHOLE);
        h.adapter.dispose();
      });

      it('clears the images it does not bring, and an unfinished upload', async () => {
        const h = make();
        await write(h.adapter, IMAGE + CELLS + IMAGE.slice(0, IMAGE.indexOf('\x1b\\') + 2));
        await write(h.adapter, START + CELLS);
        expect(await drawn(h)).toEqual(NOTHING);
        expect(bitmaps.every(({ closed }) => closed)).toBe(true);
        await write(h.adapter, `${data(42)}\x1b_Ga=p,U=1,i=42,q=2\x1b\\`);
        expect(await drawn(h)).toEqual(WHOLE);
        h.adapter.dispose();
      });

      it('shows the part a placement crops, and no direct placement', async () => {
        const h = make();
        await write(
          h.adapter,
          `${START}${data(1)}\x1b[1;1H\x1b_Ga=p,i=1,x=0,y=0,w=40,h=40,X=0,Y=0,c=4,r=2,z=0,C=1,q=2\x1b\\\x1b[H\x1b[J` +
            `\x1b[38;5;42m\x1b[58;5;7m${CELL}${CELL}\x1b[m` +
            `${data(42)}\x1b_Ga=p,U=1,i=42,p=7,c=2,r=1,x=20,y=20,w=20,h=20,z=-3,q=2\x1b\\`,
        );
        expect(await drawn(h)).toEqual(['GH....', '......', '......']);
        h.adapter.dispose();
      });
    });

    it('a resize, and the paint that follows it', async () => {
      const h = make();
      await write(h.adapter, IMAGE + CELLS);
      h.adapter.resize({ cols: 40, rows: 10 });
      await write(h.adapter, PAINT + CELLS);
      expect(await drawn(h)).toEqual(WHOLE);
      expect(imageContext(h.host)?.canvas.width).toBe(400);
      h.adapter.dispose();
    });

    it('a paint in the middle of an upload ends it, and a later image is drawn', async () => {
      const chunks = IMAGE.split(/(?<=\x1b\\)/);
      for (const cut of [chunks[0] ?? '', IMAGE.slice(0, 60)]) {
        const h = make();
        await write(h.adapter, cut + PAINT + chunks.slice(1).join('') + CELLS);
        expect(await drawn(h)).toEqual(NOTHING);
        await write(h.adapter, IMAGE);
        expect(await drawn(h)).toEqual(WHOLE);
        h.adapter.dispose();
      }
    });

    it('RIS clears the images, and DECSTR keeps them', async () => {
      const h = make();
      await write(h.adapter, `${IMAGE}\x1b[!p${CELLS}`);
      expect(await drawn(h)).toEqual(WHOLE);
      await write(h.adapter, `\x1bc${CELLS}`);
      expect(await drawn(h)).toEqual(NOTHING);
      expect(bitmaps.map(({ closed }) => closed)).toEqual([true]);
      h.adapter.dispose();
    });

    it('sends the program nothing, whatever it asks', async () => {
      const h = make();
      await write(
        h.adapter,
        '\x1b_Gi=31,s=1,v=1,a=q,t=d,f=24;AAAA\x1b\\\x1b_Gi=32,s=1,v=1,a=q,t=f,f=32;L3RtcC94\x1b\\' +
          `\x1b_Ga=T,U=1,i=42,f=100,c=4,r=2,t=f;L3RtcC94LnBuZw==\x1b\\${CELLS}${IMAGE.replace('q=2,', '')}`,
      );
      await drawn(h);
      expect([...h.inputs, ...h.replies, ...h.focusReports, ...h.motions]).toEqual([]);
      expect(decode).toHaveBeenCalledTimes(1);
      h.adapter.dispose();
    });

    it('copies a selection across a picture as spaces', async () => {
      const h = make();
      await write(h.adapter, `${IMAGE}|\r\n${CELLS.replaceAll('\x1b[m', '\x1b[m|')}`);
      const term = terminals.at(-1) as unknown as import('@xterm/xterm').Terminal;
      term.select(0, 0, term.cols * 3);
      expect(term.getSelection().split('\n').map((line) => line.trimEnd())).toEqual(['|', '    |', '    |']);
      h.adapter.dispose();
    });

    it('disposed while decoding: draws nothing and frees the image', async () => {
      const h = make();
      let finish = () => {};
      const bitmap: Bitmap = { width: 40, height: 40, closed: false, close: () => (bitmap.closed = true) };
      decode.mockImplementation(() => new Promise((resolve) => (finish = () => resolve(bitmap))));
      await write(h.adapter, IMAGE + CELLS);
      h.adapter.dispose();
      finish();
      await settle();
      expect(bitmap.closed).toBe(true);
      expect(document.querySelector('.terminal-view__images')).toBeNull();
    });

    it('draws an image whose decoding ends after its cells were drawn', async () => {
      const h = make();
      let finish = () => {};
      const bitmap: Bitmap = { width: 40, height: 40, closed: false, close: () => {} };
      decode.mockImplementation(() => new Promise((resolve) => (finish = () => resolve(bitmap))));
      await write(h.adapter, IMAGE + CELLS);
      expect(await drawn(h)).toEqual(NOTHING);
      finish();
      expect(await drawn(h)).toEqual(WHOLE);
      h.adapter.dispose();
    });

    it("draws a terminal's kept images in a later instance, from its first paint", async () => {
      const kept = new TerminalImages(decodeWithWebview);
      const first = make(undefined, kept);
      // The last upload is unfinished: it ends with its instance.
      await write(first.adapter, `${IMAGE}${CELLS}${IMAGE.slice(0, IMAGE.indexOf('\x1b\\') + 2)}`);
      expect(await drawn(first)).toEqual(WHOLE);
      first.adapter.dispose();
      expect(bitmaps.map(({ closed }) => closed)).toEqual([false]);
      const second = make(undefined, kept);
      await write(second.adapter, `${PAINT}${CELLS}\x1b_Gm=0;QUJD\x1b\\`);
      expect(await drawn(second)).toEqual(WHOLE);
      expect(decode).toHaveBeenCalledTimes(1);
      // Another view of the terminal draws them too, and goes on when this one is gone.
      const third = make(undefined, kept);
      await write(third.adapter, CELLS);
      second.adapter.dispose();
      // The kept images hold on to nothing of an instance that is gone.
      expect((kept as unknown as { listeners: Set<unknown> }).listeners.size).toBe(1);
      await write(third.adapter, '\x1b[H\x1b[L');
      expect(await drawn(third)).toEqual(['......', 'ABCD..', 'EFGH..']);
      third.adapter.dispose();
      kept.dispose();
      expect(bitmaps.map(({ closed }) => closed)).toEqual([true]);
    });

    it('shades a selected image', async () => {
      const h = make();
      await write(h.adapter, IMAGE + CELLS);
      await drawn(h);
      (terminals.at(-1) as unknown as import('@xterm/xterm').Terminal).select(0, 0, 2);
      const tinted = [...(imageContext(h.host)?.cells ?? [])].filter(([, { tint }]) => tint !== undefined);
      expect(tinted.map(([key]) => key)).toEqual(['0,0', '1,0']);
      h.adapter.dispose();
    });

    it('has no canvas without an image', async () => {
      const h = make();
      await write(h.adapter, `text ${CELLS}`);
      expect(await drawn(h)).toEqual(NOTHING);
      expect(imageContext(h.host)).toBeNull();
      h.adapter.dispose();
    });
  });

  it('routes a DECXCPR reply to onAutomaticReply, not onInput', async () => {
    const h = make();
    await write(h.adapter, '\x1b[?6n');
    await Promise.resolve();
    expect(h.replies).toEqual(['\x1b[?1;1R']);
    expect(h.inputs).toEqual([]);
    h.adapter.dispose();
  });

  it('routes typed Enter to onInput', () => {
    const h = make();
    h.term().dispatchEvent(
      new KeyboardEvent('keydown', { key: 'Enter', code: 'Enter', keyCode: 13, bubbles: true }),
    );
    expect(h.inputs).toEqual(['\r']);
    expect(h.replies).toEqual([]);
    h.adapter.dispose();
  });

  describe('focus reports (#293)', () => {
    /** Everything the adapter handed on, of any kind. */
    function sent(h: Harness): string[] {
      return [...h.inputs, ...h.replies, ...h.focusReports, ...h.motions];
    }

    it('the report xterm makes for DECSET 1004 in output goes nowhere', async () => {
      const h = make();
      await write(h.adapter, '\x1b[?1004h');
      await Promise.resolve();
      expect(sent(h)).toEqual([]);
      h.term().dispatchEvent(new FocusEvent('focus'));
      expect(h.focusReports).toEqual(['\x1b[I']);
      h.focusReports.length = 0;
      // Focused now: xterm makes a focus-in report for each 1004 below.
      await write(h.adapter, '\x1b[?1004h\x1b[?1000;1004;1006h\x1b[?1004;1004h');
      await Promise.resolve();
      expect(sent(h)).toEqual([]);
      h.adapter.dispose();
    });

    it('a first paint, a replay or a repaint that sets 1004 sends nothing, focused or not', async () => {
      const h = make();
      // A herdr-core paint: CAN, the screen, then the modes, 1004 among them.
      const paint = '\x18\x1b[H\x1b[2J$ agent\r\n\x1b[?1003h\x1b[?1006h\x1b[?2004h\x1b[?1004h\x1b[?25h';
      await write(h.adapter, paint);
      h.term().dispatchEvent(new FocusEvent('focus'));
      h.focusReports.length = 0;
      for (let i = 0; i < 3; i++) await write(h.adapter, paint);
      await Promise.resolve();
      expect(sent(h)).toEqual([]);
      h.adapter.dispose();
    });

    it('a DOM focus and blur while 1004 is on go to onFocusReport, never onInput', async () => {
      const h = make();
      await write(h.adapter, '\x1b[?1004h');
      h.term().dispatchEvent(new FocusEvent('focus'));
      h.term().dispatchEvent(new FocusEvent('blur'));
      expect(h.focusReports).toEqual(['\x1b[I', '\x1b[O']);
      expect(h.inputs).toEqual([]);
      expect(h.replies).toEqual([]);
      h.adapter.dispose();
    });

    it('a real focus change right after a DECSET 1004 is still reported', async () => {
      const h = make();
      await write(h.adapter, '\x1b[?1004h');
      h.term().dispatchEvent(new FocusEvent('focus'));
      await write(h.adapter, '\x1b[?1004h');
      h.term().dispatchEvent(new FocusEvent('blur'));
      expect(h.focusReports).toEqual(['\x1b[I', '\x1b[O']);
      h.adapter.dispose();
    });

    it('pasted text shaped like a focus report stays input', async () => {
      const h = make();
      await write(h.adapter, '\x1b[?1004h');
      const event = new Event('paste', { bubbles: true, cancelable: true }) as ClipboardEvent;
      Object.defineProperty(event, 'clipboardData', {
        value: { getData: (type: string) => (type === 'text/plain' ? '\x1b[I' : ''), items: [], files: [] },
      });
      h.term().dispatchEvent(event);
      h.adapter.paste('\x1b[O');
      expect(h.focusReports).toEqual([]);
      expect(h.inputs).toEqual(['\x1b[I', '\x1b[O']);
      h.adapter.dispose();
    });

    it('nothing is reported once the program turns 1004 off', async () => {
      const h = make();
      await write(h.adapter, '\x1b[?1004h\x1b[?1004l');
      h.term().dispatchEvent(new FocusEvent('focus'));
      h.term().dispatchEvent(new FocusEvent('blur'));
      expect(sent(h)).toEqual([]);
      h.adapter.dispose();
    });
  });

  describe('mouse motion (#293)', () => {
    const LEFT = 0;
    const NONE = 3;
    const WHEEL = 4;
    const UP = 0;
    const DOWN = 1;
    const MOVE = 32;

    /** A mouse event at 0-based `col`, `row`, encoded by xterm's own mouse service. */
    function mouse(button: number, action: number, col: number, row: number): void {
      const report = { col, row, x: 0, y: 0, button, action, ctrl: false, alt: false, shift: false };
      terminals.at(-1)?._core.coreMouseService.triggerMouseEvent(report);
    }

    const latin1 = (bytes: number[]): string => String.fromCharCode(...bytes);

    it('SGR, any-motion: motion goes to onMouseMotion; press, release and wheel stay input', async () => {
      const h = make();
      await write(h.adapter, '\x1b[?1003h\x1b[?1006h');
      mouse(NONE, MOVE, 4, 2);
      mouse(LEFT, DOWN, 4, 2);
      mouse(LEFT, MOVE, 6, 2);
      mouse(LEFT, UP, 6, 2);
      mouse(WHEEL, UP, 6, 2);
      mouse(WHEEL, DOWN, 6, 2);
      expect(h.motions).toEqual(['\x1b[<35;5;3M', '\x1b[<32;7;3M']);
      expect(h.inputs).toEqual(['\x1b[<0;5;3M', '\x1b[<0;7;3m', '\x1b[<64;7;3M', '\x1b[<65;7;3M']);
      h.adapter.dispose();
    });

    it('SGR, button-motion: a drag goes to onMouseMotion', async () => {
      const h = make();
      await write(h.adapter, '\x1b[?1002h\x1b[?1006h');
      mouse(LEFT, DOWN, 4, 2);
      mouse(LEFT, MOVE, 5, 2);
      mouse(LEFT, UP, 5, 2);
      expect(h.motions).toEqual(['\x1b[<32;6;3M']);
      expect(h.inputs).toEqual(['\x1b[<0;5;3M', '\x1b[<0;6;3m']);
      h.adapter.dispose();
    });

    it('X10, button-motion: a drag goes to onMouseMotion; press, release and wheel stay input', async () => {
      const h = make();
      await write(h.adapter, '\x1b[?1002h');
      mouse(LEFT, DOWN, 4, 2);
      mouse(LEFT, MOVE, 6, 2);
      mouse(LEFT, UP, 6, 2);
      mouse(WHEEL, UP, 6, 2);
      // CSI M, then the button code, column and row (1-based), each plus 32.
      expect(h.motions).toEqual(["\x1b[M@'#"]);
      expect(h.binary.map(latin1)).toEqual(['\x1b[M %#', "\x1b[M#'#", "\x1b[M`'#"]);
      h.adapter.dispose();
    });

    it('X10, any-motion: a move with no button held goes to onMouseMotion', async () => {
      const h = make();
      await write(h.adapter, '\x1b[?1003h');
      mouse(NONE, MOVE, 4, 2);
      expect(h.motions).toEqual(['\x1b[MC%#']);
      expect(h.binary).toEqual([]);
      h.adapter.dispose();
    });

    /** A DOM paste of `text`, which xterm pastes itself. */
    function domPaste(h: Harness, text: string): void {
      const event = new Event('paste', { bubbles: true, cancelable: true }) as ClipboardEvent;
      Object.defineProperty(event, 'clipboardData', {
        value: { getData: (type: string) => (type === 'text/plain' ? text : ''), items: [], files: [] },
      });
      h.term().dispatchEvent(event);
    }

    it('pasted text shaped like a motion report stays input, by DOM paste or adapter.paste', async () => {
      const h = make();
      await write(h.adapter, '\x1b[?1003h\x1b[?1006h');
      domPaste(h, '\x1b[<35;5;3M');
      domPaste(h, '\x1b[MC%#');
      h.adapter.paste('\x1b[<35;5;3M');
      h.adapter.paste('\x1b[MC%#');
      expect(h.motions).toEqual([]);
      expect(h.inputs).toEqual(['\x1b[<35;5;3M', '\x1b[MC%#', '\x1b[<35;5;3M', '\x1b[MC%#']);
      // A real move right after a paste is still motion.
      mouse(NONE, MOVE, 4, 2);
      expect(h.motions).toEqual(['\x1b[<35;5;3M']);
      h.adapter.dispose();
    });

    it('a bracketed paste is input', async () => {
      const h = make();
      await write(h.adapter, '\x1b[?1003h\x1b[?1006h\x1b[?2004h');
      domPaste(h, '\x1b[<35;5;3M');
      expect(h.motions).toEqual([]);
      expect(h.inputs).toEqual(['\x1b[200~\x1b[<35;5;3M\x1b[201~']);
      h.adapter.dispose();
    });

    it('the X10 shape is read only from onBinary: the same text through onData is input', async () => {
      const h = make();
      await write(h.adapter, '\x1b[?1003h');
      terminals.at(-1)?._core.coreService.triggerDataEvent('\x1b[MC%#');
      expect(h.motions).toEqual([]);
      expect(h.inputs).toEqual(['\x1b[MC%#']);
      terminals.at(-1)?._core.coreService.triggerBinaryEvent('\x1b[MC%#');
      expect(h.motions).toEqual(['\x1b[MC%#']);
      h.adapter.dispose();
    });

    it('without motion tracking, text that looks like a motion report is input', async () => {
      const h = make();
      await write(h.adapter, '\x1b[?1000h\x1b[?1006h');
      h.adapter.paste('\x1b[<35;5;3M');
      mouse(LEFT, DOWN, 4, 2);
      expect(h.motions).toEqual([]);
      expect(h.inputs).toEqual(['\x1b[<35;5;3M', '\x1b[<0;5;3M']);
      h.adapter.dispose();
    });
  });

  it('does not consume Cmd key combinations', () => {
    const h = make();
    for (const [key, code, keyCode] of [
      ['Enter', 'Enter', 13],
      ['Backspace', 'Backspace', 8],
    ] as const) {
      const event = new KeyboardEvent('keydown', {
        key,
        code,
        keyCode,
        metaKey: true,
        bubbles: true,
        cancelable: true,
      });
      h.term().dispatchEvent(event);
      expect(event.defaultPrevented).toBe(false);
    }
    expect(h.inputs).toEqual([]);
    h.adapter.dispose();
  });

  it('on Linux keeps Ctrl+K for the program, so the palette shortcut never sees it (#414)', () => {
    setPlatform(LINUX_PLATFORM);
    const onPalette = vi.fn();
    const onSettings = vi.fn();
    const palette = renderHook(() => useGlobalShortcut('k', onPalette));
    const settings = renderHook(() => useGlobalShortcut(',', onSettings));
    const h = make();
    const ctrlK = new KeyboardEvent('keydown', {
      key: 'k',
      code: 'KeyK',
      keyCode: 75,
      ctrlKey: true,
      bubbles: true,
      cancelable: true,
    });
    h.term().dispatchEvent(ctrlK);
    expect(h.inputs).toEqual(['\x0b']);
    expect(onPalette).not.toHaveBeenCalled();
    // xterm types nothing for Ctrl+,, so it bubbles to the window and opens Settings.
    const ctrlComma = new KeyboardEvent('keydown', {
      key: ',',
      code: 'Comma',
      keyCode: 188,
      ctrlKey: true,
      bubbles: true,
      cancelable: true,
    });
    h.term().dispatchEvent(ctrlComma);
    expect(onSettings).toHaveBeenCalledOnce();
    expect(h.inputs).toEqual(['\x0b']);
    palette.unmount();
    settings.unmount();
    h.adapter.dispose();
  });

  describe('kitty keyboard, disambiguate (#393)', () => {
    function key(init: KeyboardEventInit & { keyCode?: number }): KeyboardEvent {
      return new KeyboardEvent('keydown', { bubbles: true, cancelable: true, ...init });
    }

    /** Each key [name, init] the table covers. */
    const KEYS: Array<[string, KeyboardEventInit & { keyCode: number }]> = [
      ['Enter', { key: 'Enter', code: 'Enter', keyCode: 13 }],
      ['Shift+Enter', { key: 'Enter', code: 'Enter', keyCode: 13, shiftKey: true }],
      ['Alt+Enter', { key: 'Enter', code: 'Enter', keyCode: 13, altKey: true }],
      ['Ctrl+Enter', { key: 'Enter', code: 'Enter', keyCode: 13, ctrlKey: true }],
      ['Ctrl+Shift+Enter', { key: 'Enter', code: 'Enter', keyCode: 13, ctrlKey: true, shiftKey: true }],
      ['Tab', { key: 'Tab', code: 'Tab', keyCode: 9 }],
      ['Shift+Tab', { key: 'Tab', code: 'Tab', keyCode: 9, shiftKey: true }],
      ['Ctrl+Tab', { key: 'Tab', code: 'Tab', keyCode: 9, ctrlKey: true }],
      ['Backspace', { key: 'Backspace', code: 'Backspace', keyCode: 8 }],
      ['Alt+Backspace', { key: 'Backspace', code: 'Backspace', keyCode: 8, altKey: true }],
      ['Ctrl+Backspace', { key: 'Backspace', code: 'Backspace', keyCode: 8, ctrlKey: true }],
      ['Escape', { key: 'Escape', code: 'Escape', keyCode: 27 }],
      ['Alt+Escape', { key: 'Escape', code: 'Escape', keyCode: 27, altKey: true }],
      ['Ctrl+Escape', { key: 'Escape', code: 'Escape', keyCode: 27, ctrlKey: true }],
    ];
    /** What xterm sends for each with no flags: what Combine always sent. */
    const LEGACY = [
      '\r', '\r', '\x1b\r', '\r', '\r',
      '\t', '\x1b[Z', '\t',
      '\x7f', '\x1b\x7f', '\b',
      '\x1b', '\x1b\x1b', '\x1b',
    ];
    /** Ghostty's encoding of each under flag 1. */
    const KITTY = [
      '\r', '\x1b[13;2u', '\x1b[13;3u', '\x1b[13;5u', '\x1b[13;6u',
      '\t', '\x1b[9;2u', '\x1b[9;5u',
      '\x7f', '\x1b[127;3u', '\x1b[127;5u',
      '\x1b[27u', '\x1b[27;3u', '\x1b[27;5u',
    ];

    function typeAll(h: Harness): void {
      for (const [, init] of KEYS) h.term().dispatchEvent(key(init));
    }

    /** Ctrl+Enter's bytes: the probe for "is disambiguate on for the screen shown". */
    function ctrlEnter(h: Harness): string | undefined {
      const before = h.inputs.length;
      h.term().dispatchEvent(key({ key: 'Enter', code: 'Enter', keyCode: 13, ctrlKey: true }));
      expect(h.inputs.length).toBe(before + 1);
      return h.inputs[before];
    }
    const ON = '\x1b[13;5u';
    const OFF = '\r';

    it('with no flags every key sends the legacy bytes it always did', async () => {
      const h = make();
      typeAll(h);
      expect(h.inputs).toEqual(LEGACY);
      // Flags that never include disambiguate change nothing either.
      await write(h.adapter, '\x1b[>2u');
      h.inputs.length = 0;
      typeAll(h);
      expect(h.inputs).toEqual(LEGACY);
      h.adapter.dispose();
    });

    it('a push of flag 1 encodes the table, and each key is cancelled and sent once', async () => {
      const h = make();
      await write(h.adapter, '\x1b[>1u');
      const events: KeyboardEvent[] = [];
      for (const [, init] of KEYS) {
        const event = key(init);
        events.push(event);
        h.term().dispatchEvent(event);
      }
      expect(h.inputs).toEqual(KITTY);
      expect(events.every((event) => event.defaultPrevented)).toBe(true);
      expect(h.replies).toEqual([]);
      h.adapter.dispose();
    });

    it('xterm\'s keypress fallback sends nothing more for a key swapped', async () => {
      const h = make();
      await write(h.adapter, '\x1b[>1u');
      for (const init of [
        { key: 'Enter', code: 'Enter', keyCode: 13, shiftKey: true },
        { key: 'Enter', code: 'Enter', keyCode: 13, ctrlKey: true },
      ]) {
        h.term().dispatchEvent(key(init));
        h.term().dispatchEvent(
          new KeyboardEvent('keypress', { ...init, charCode: 13, bubbles: true, cancelable: true }),
        );
        h.term().dispatchEvent(new KeyboardEvent('keyup', { ...init, bubbles: true }));
      }
      expect(h.inputs).toEqual(['\x1b[13;2u', '\x1b[13;5u']);
      // The next key's keypress is xterm's again.
      h.term().dispatchEvent(
        new KeyboardEvent('keypress', { key: 'a', charCode: 97, bubbles: true, cancelable: true }),
      );
      expect(h.inputs).toEqual(['\x1b[13;2u', '\x1b[13;5u', 'a']);
      h.adapter.dispose();
    });

    it('pop restores the flags beneath', async () => {
      const h = make();
      await write(h.adapter, '\x1b[>1u\x1b[>0u');
      expect(ctrlEnter(h)).toBe(OFF);
      await write(h.adapter, '\x1b[<1u');
      expect(ctrlEnter(h)).toBe(ON);
      await write(h.adapter, '\x1b[<1u');
      expect(ctrlEnter(h)).toBe(OFF);
      await write(h.adapter, '\x1b[>1u\x1b[>1u\x1b[<8u');
      expect(ctrlEnter(h)).toBe(OFF);
      h.adapter.dispose();
    });

    it('a pop with no count, which xterm reads as `CSI < 0 u`, never uncovers flags the core may not have', async () => {
      const h = make();
      // Ghostty pops one for `CSI < u` and none for `CSI < 0 u`.
      await write(h.adapter, '\x1b[>1u\x1b[<u');
      expect(ctrlEnter(h)).toBe(OFF);
      await write(h.adapter, '\x1b[>1u\x1b[>0u\x1b[<0u');
      expect(ctrlEnter(h)).toBe(OFF);
      await write(h.adapter, '\x1bc\x1b[>1u\x1b[>1u\x1b[<u');
      expect(ctrlEnter(h)).toBe(ON);
      h.adapter.dispose();
    });

    it('a trailing empty field, which Ghostty drops and xterm reads as 0, never leaves flags on', async () => {
      const h = make();
      // Ghostty reads `CSI = 0 ; u` as `[0]`: replace with 0.
      await write(h.adapter, '\x1b[>1u\x1b[=0;u');
      expect(ctrlEnter(h)).toBe(OFF);
      // Ghostty reads `CSI < 2 ; u` as `[2]`: both pushes popped.
      await write(h.adapter, '\x1bc\x1b[>1u\x1b[>0u\x1b[<2;u');
      expect(ctrlEnter(h)).toBe(OFF);
      // An explicit final 0 that both readings agree on still applies.
      await write(h.adapter, '\x1bc\x1b[=1;0u');
      expect(ctrlEnter(h)).toBe(OFF);
      await write(h.adapter, '\x1bc\x1b[>0u\x1b[=1;1u');
      expect(ctrlEnter(h)).toBe(ON);
      h.adapter.dispose();
    });

    it('a CSI with 24 separators or more, which Ghostty ignores, changes nothing', async () => {
      const h = make();
      await write(h.adapter, `\x1b[=1;1${';0'.repeat(24)}u`);
      expect(ctrlEnter(h)).toBe(OFF);
      await write(h.adapter, `\x1b[>1u\x1b[<1${';0'.repeat(24)}u`);
      expect(ctrlEnter(h)).toBe(ON);
      h.adapter.dispose();
    });

    it('through xterm, every small parameter list leaves Ctrl+Enter encoded only when the core has flag 1', async () => {
      // The core's flag 1 after `start` pushes and one sequence, from Ghostty's parser (digits
      // and `;`; the last field kept only with digits; 24 separators or more ignored) and
      // dispatch, kept apart from the adapter's model.
      const core = (start: number[], operation: string, raw: string): boolean => {
        const stack = [0, ...start];
        const fields = raw.split(';');
        let params: number[] | null = fields.slice(0, -1).map((f) => (f === '' ? 0 : Number(f)));
        const last = fields[fields.length - 1] ?? '';
        if (last !== '') params.push(Number(last));
        if (fields.length - 1 >= 24) params = null;
        if (params !== null) {
          if (operation === '>') {
            if (params.length !== 1) stack.push(0);
            else if ((params[0] ?? 0) <= 31) stack.push(params[0] ?? 0);
          } else if (operation === '<') {
            const count = params.length === 1 ? (params[0] ?? 0) : 1;
            if (count >= 8) stack.splice(0, stack.length, 0);
            else for (let n = 0; n < count; n += 1) stack.length > 1 ? stack.pop() : (stack[0] = 0);
          } else {
            const flags = params[0] ?? 0;
            const mode = params.length >= 2 ? params[1] : 1;
            const top = stack.length - 1;
            const now = stack[top] ?? 0;
            if (flags <= 31 && mode === 1) stack[top] = flags;
            else if (flags <= 31 && mode === 2) stack[top] = now | flags;
            else if (flags <= 31 && mode === 3) stack[top] = now & ~flags;
          }
        }
        return ((stack[stack.length - 1] ?? 0) & 1) !== 0;
      };
      const h = make();
      const fields = ['', '0', '1', '2', '33'];
      let lists = fields.map((field) => [field]);
      const raws: string[] = [];
      for (let count = 1; count <= 3; count += 1) {
        raws.push(...lists.map((list) => list.join(';')));
        lists = lists.flatMap((list) => fields.map((field) => [...list, field]));
      }
      const wrong: string[] = [];
      for (const start of [[1], [1, 0], [0, 1], [1, 1]]) {
        const prefix = start.map((f) => `\x1b[>${f}u`).join('');
        for (const operation of ['>', '<', '=']) {
          for (const raw of raws) {
            await write(h.adapter, `\x1bc${prefix}\x1b[${operation}${raw}u`);
            if (ctrlEnter(h) === ON && !core(start, operation, raw)) {
              wrong.push(`${start} ${operation}${raw}`);
            }
          }
        }
      }
      expect(wrong).toEqual([]);
      h.adapter.dispose();
    });

    it('out-of-range flags and unsupported set modes change nothing', async () => {
      const h = make();
      await write(h.adapter, '\x1b[>33u\x1b[=33u\x1b[=1;0u\x1b[=1;4u');
      expect(ctrlEnter(h)).toBe(OFF);
      await write(h.adapter, '\x1b[>1u\x1b[=0;4u\x1b[=32;1u');
      expect(ctrlEnter(h)).toBe(ON);
      h.adapter.dispose();
    });

    it('set replaces (1, the default), ORs (2) or clears (3)', async () => {
      const h = make();
      await write(h.adapter, '\x1b[=1u');
      expect(ctrlEnter(h)).toBe(ON);
      await write(h.adapter, '\x1b[=0;1u');
      expect(ctrlEnter(h)).toBe(OFF);
      await write(h.adapter, '\x1b[=2u\x1b[=1;2u');
      expect(ctrlEnter(h)).toBe(ON);
      await write(h.adapter, '\x1b[=2;3u');
      expect(ctrlEnter(h)).toBe(ON);
      await write(h.adapter, '\x1b[=1;3u');
      expect(ctrlEnter(h)).toBe(OFF);
      await write(h.adapter, '\x1b[=3u\x1b[=2;1u');
      expect(ctrlEnter(h)).toBe(OFF);
      h.adapter.dispose();
    });

    it('the main and alternate screens keep flags of their own', async () => {
      const h = make();
      await write(h.adapter, '\x1b[>1u');
      expect(ctrlEnter(h)).toBe(ON);
      await write(h.adapter, '\x1b[?1049h');
      expect(ctrlEnter(h)).toBe(OFF);
      await write(h.adapter, '\x1b[>1u');
      expect(ctrlEnter(h)).toBe(ON);
      await write(h.adapter, '\x1b[?1049l');
      expect(ctrlEnter(h)).toBe(ON);
      await write(h.adapter, '\x1b[<u');
      expect(ctrlEnter(h)).toBe(OFF);
      await write(h.adapter, '\x1b[?1049h');
      expect(ctrlEnter(h)).toBe(ON);
      await write(h.adapter, '\x1b[<u\x1b[?1049l\x1b[>1u');
      expect(ctrlEnter(h)).toBe(ON);
      await write(h.adapter, '\x1b[?1049h');
      expect(ctrlEnter(h)).toBe(OFF);
      h.adapter.dispose();
    });

    it('RIS clears both screens', async () => {
      const h = make();
      await write(h.adapter, '\x1b[>1u\x1b[?1049h\x1b[>1u\x1bc');
      expect(ctrlEnter(h)).toBe(OFF);
      await write(h.adapter, '\x1b[?1049h');
      expect(ctrlEnter(h)).toBe(OFF);
      await write(h.adapter, '\x1b[?1049l\x1b[>1u');
      expect(ctrlEnter(h)).toBe(ON);
      h.adapter.dispose();
    });

    /**
     * How a herdr-core paint begins, as herdr-core 0.1.23 sends it (shortened: the real one
     * turns off more modes and sets the tab stops).
     */
    const PAINT_START =
      '\x18\x1b[!p\x1b[?2026l\x1b[?1004l\x1b[?2004l\x1b[=0;1u\x1b[?1049l\x1b[?1047l\x1b[?47l\x1b[H\x1b[2J';
    /** The main screen with its flags, then the alternate screen with its own, if the program is there. */
    function paint(main: number, alternate?: number): string {
      const flags = (f: number): string => (f === 0 ? '' : `\x1b[=${f};1u`);
      const alt =
        alternate === undefined ? '' : `\x1b[?1049h\x1b[!p     ALT\x1b[0m${flags(alternate)}`;
      return `${PAINT_START}MAIN\x1b[0m${flags(main)}${alt}\x1b[?9001l`;
    }

    it('a paint of the main screen restores its flags and clears the alternate screen\'s', async () => {
      const h = make();
      await write(h.adapter, '\x1b[?1049h\x1b[>1u');
      expect(ctrlEnter(h)).toBe(ON);
      await write(h.adapter, paint(1));
      expect(ctrlEnter(h)).toBe(ON);
      await write(h.adapter, '\x1b[?1049h');
      expect(ctrlEnter(h)).toBe(OFF);
      h.adapter.dispose();
    });

    it('a paint of the alternate screen restores both screens\' flags', async () => {
      const h = make();
      await write(h.adapter, paint(1, 3));
      expect(ctrlEnter(h)).toBe(ON);
      await write(h.adapter, '\x1b[<u');
      expect(ctrlEnter(h)).toBe(OFF);
      // The second DECSTR, on the switch to the alternate screen, left the main flags alone.
      await write(h.adapter, '\x1b[?1049l');
      expect(ctrlEnter(h)).toBe(ON);
      h.adapter.dispose();
    });

    it('a paint leaves no stale main flags when this viewer was on the alternate screen', async () => {
      const h = make();
      // The viewer saw the program push flag 1 on the main screen and switch to the alternate
      // screen, then fell behind while the program popped it.
      await write(h.adapter, '\x1b[>1u\x1b[?1049h');
      expect(ctrlEnter(h)).toBe(OFF);
      await write(h.adapter, paint(0, 1));
      expect(ctrlEnter(h)).toBe(ON);
      await write(h.adapter, '\x1b[?1049l');
      expect(ctrlEnter(h)).toBe(OFF);
      h.adapter.dispose();
    });

    it('a paint with no flags turns the encoding off on both screens', async () => {
      const h = make();
      await write(h.adapter, '\x1b[>1u\x1b[?1049h\x1b[>1u');
      await write(h.adapter, paint(0));
      expect(ctrlEnter(h)).toBe(OFF);
      await write(h.adapter, '\x1b[?1049h');
      expect(ctrlEnter(h)).toBe(OFF);
      await write(h.adapter, '\x1b[>1u\x1b[?1049l');
      await write(h.adapter, paint(0, 0));
      expect(ctrlEnter(h)).toBe(OFF);
      await write(h.adapter, '\x1b[?1049l');
      expect(ctrlEnter(h)).toBe(OFF);
      h.adapter.dispose();
    });

    it('a program\'s own DECSTR leaves the flags, as in Ghostty; its own CAN and DECSTR clear them', async () => {
      const h = make();
      await write(h.adapter, '\x1b[>1u\x1b[!p');
      expect(ctrlEnter(h)).toBe(ON);
      await write(h.adapter, '\x1b[?1049h\x1b[>1u\x1b[!p');
      expect(ctrlEnter(h)).toBe(ON);
      await write(h.adapter, '\x18\x1b[!p');
      expect(ctrlEnter(h)).toBe(OFF);
      await write(h.adapter, '\x1b[?1049l');
      expect(ctrlEnter(h)).toBe(OFF);
      h.adapter.dispose();
    });

    /** Writes `text` as two writes, cut at byte `cut` (the text is ASCII). */
    async function writeCut(h: Harness, text: string, cut: number): Promise<void> {
      await write(h.adapter, text.slice(0, cut));
      await write(h.adapter, text.slice(cut));
    }

    /** Whether Ctrl+Enter is encoded on the screen the program is on, then on the other one. */
    async function screens(h: Harness, onAlternate: boolean): Promise<[string?, string?]> {
      const here = ctrlEnter(h);
      await write(h.adapter, onAlternate ? '\x1b[?1049l' : '\x1b[?1049h');
      const there = ctrlEnter(h);
      return [here, there];
    }

    /**
     * Each case: what the viewer saw before, then a paint (with any live output joined to it),
     * whether the program ends on the alternate screen, and Ctrl+Enter's bytes there and on the
     * other screen.
     */
    const SPLIT_CASES: Array<[string, string, string, boolean, [string, string]]> = [
      ['alternate paint after main 1, alt 3', '', paint(1, 3), true, [ON, ON]],
      ['alternate paint, main flags 0', '\x1b[>1u\x1b[?1049h', paint(0, 1), true, [ON, OFF]],
      ['main paint, no flags', '\x1b[>1u\x1b[?1049h\x1b[>1u', paint(0), false, [OFF, OFF]],
      // A live switch to the alternate screen joined to the paint that follows it.
      ['live switch, then a main paint', '\x1b[>1u', `\x1b[?1049h\x1b[>1u${paint(0)}`, false, [OFF, OFF]],
      ['live switch, then an alternate paint', '\x1b[>1u', `\x1b[?1049h${paint(0, 1)}`, true, [ON, OFF]],
      ['live switch, then an alternate paint restoring main', '', `\x1b[?1049h${paint(1, 1)}`, true, [ON, ON]],
    ];

    for (const [name, before, stream, onAlternate, expected] of SPLIT_CASES) {
      it(`a paint split at every byte gives the same flags: ${name}`, async () => {
        const h = make();
        for (let cut = 0; cut <= stream.length; cut += 1) {
          // RIS: a fresh viewer on the main screen, for each cut.
          await write(h.adapter, `\x1bc${before}`);
          await writeCut(h, stream, cut);
          expect([cut, await screens(h, onAlternate)]).toEqual([cut, expected]);
        }
        h.adapter.dispose();
      });
    }

    it('a key pressed inside a split paint never gets the main screen\'s flags on the alternate one (#397)', async () => {
      const h = make();
      const stream = paint(1, 0);
      for (let cut = 0; cut <= stream.length; cut += 1) {
        await write(h.adapter, '\x1bc\x1b[>1u\x1b[?1049h');
        await write(h.adapter, stream.slice(0, cut));
        expect([cut, ctrlEnter(h)]).toEqual([cut, OFF]);
        await write(h.adapter, stream.slice(cut));
        expect([cut, ctrlEnter(h)]).toEqual([cut, OFF]);
      }
      // Nor on a first paint, where nothing says which screen the program is on.
      const fresh = make();
      await write(fresh.adapter, stream.slice(0, stream.indexOf('\x1b[?1049h')));
      expect(ctrlEnter(fresh)).toBe(OFF);
      h.adapter.dispose();
      fresh.adapter.dispose();
    });

    it('typing goes on inside a paint, which ends the wait or runs into its limit (#397)', async () => {
      const now = vi.spyOn(performance, 'now').mockReturnValue(1_000);
      try {
        const h = make();
        const half = paint(1).replace('\x1b[?9001l', '');
        await write(h.adapter, half);
        h.inputs.length = 0;
        for (const [, init] of KEYS) h.term().dispatchEvent(key(init));
        expect(h.inputs).toEqual(LEGACY);
        for (const end of ['\x1b[?9001l', '\x1b[?9001h']) {
          await write(h.adapter, half);
          expect(ctrlEnter(h)).toBe(OFF);
          await write(h.adapter, end);
          expect(ctrlEnter(h)).toBe(ON);
        }
        // Without an end, and with output that keeps coming.
        await write(h.adapter, half);
        for (const [time, sent] of [[1_499, OFF], [1_500, ON]] as const) {
          now.mockReturnValue(time);
          await write(h.adapter, 'more');
          expect(ctrlEnter(h)).toBe(sent);
        }
        h.adapter.dispose();
      } finally {
        now.mockRestore();
      }
    });

    interface RawTerminal {
      write(data: string, done: () => void): void;
      buffer: { active: { getLine(y: number): { translateToString(trim: boolean): string } } };
    }

    /** The xterm terminal the last `make()` created. */
    function lastTerminal(): RawTerminal {
      return terminals[terminals.length - 1] as unknown as RawTerminal;
    }

    /** The text on the first row of a terminal's screen. */
    function row(terminal: RawTerminal): string {
      return terminal.buffer.active.getLine(0).translateToString(true);
    }

    function writeBytes(h: Harness, ...chunks: number[][]): Promise<void> {
      return chunks.reduce<Promise<void>>(
        (previous, chunk) =>
          previous.then(() => new Promise((resolve) => h.adapter.write(Uint8Array.from(chunk), resolve))),
        Promise.resolve(),
      );
    }

    /** U+009B, the C1 CSI, then `>1u`, in UTF-8. */
    const C1_PUSH = [0xc2, 0x9b, 0x3e, 0x31, 0x75];

    it('a UTF-8 C1 CSI pushes nothing that reaches the keys, alone, split or among text', async () => {
      const h = make();
      await writeBytes(h, C1_PUSH);
      expect(ctrlEnter(h)).toBe(OFF);
      for (let cut = 1; cut < C1_PUSH.length; cut += 1) {
        await write(h.adapter, '\x1bc');
        await writeBytes(h, C1_PUSH.slice(0, cut), C1_PUSH.slice(cut));
        expect([cut, ctrlEnter(h)]).toEqual([cut, OFF]);
      }
      await write(h.adapter, '\x1bc');
      await writeBytes(h, [...new TextEncoder().encode('\x1b[>1uhi'), ...C1_PUSH, 0x21]);
      expect(ctrlEnter(h)).toBe(OFF);
      h.adapter.dispose();
    });

    it('after a UTF-8 C1 control every key is legacy until the next paint start', async () => {
      const h = make();
      // Review 431: ESC, U+009B, ?1049h, then a push and a return to main. Ghostty switched
      // to the alternate screen and pushed there; xterm may not have.
      await writeBytes(h, [0x1b, 0xc2, 0x9b, ...new TextEncoder().encode('?1049h\x1b[>1u\x1b[?1049l')]);
      expect(ctrlEnter(h)).toBe(OFF);
      for (const [, init] of KEYS) h.term().dispatchEvent(key(init));
      expect(h.inputs.slice(-LEGACY.length)).toEqual(LEGACY);
      await write(h.adapter, '\x1b[>1u');
      expect(ctrlEnter(h)).toBe(OFF);
      // The next paint lifts it, and its flags apply.
      await write(h.adapter, paint(1));
      expect(ctrlEnter(h)).toBe(ON);
      h.adapter.dispose();
    });

    it('the paint start that lifts it may be split anywhere', async () => {
      const h = make();
      const stream = paint(1);
      for (let cut = 0; cut <= stream.length; cut += 1) {
        await write(h.adapter, '\x1bc');
        await writeBytes(h, [0x61, 0xc2], [0x85]);
        expect([cut, ctrlEnter(h)]).toEqual([cut, OFF]);
        await writeCut(h, stream, cut);
        expect([cut, ctrlEnter(h)]).toEqual([cut, ON]);
      }
      h.adapter.dispose();
    });

    it('an alternate-screen paint split anywhere lifts it too, with both screens\' flags', async () => {
      const h = make();
      const stream = paint(1, 3);
      for (let cut = 0; cut <= stream.length; cut += 1) {
        await write(h.adapter, '\x1bc\u009b?1049h');
        expect([cut, ctrlEnter(h)]).toEqual([cut, OFF]);
        await writeCut(h, stream, cut);
        expect([cut, await screens(h, true)]).toEqual([cut, [ON, ON]]);
      }
      h.adapter.dispose();
    });

    it('a program\'s own CAN and DECSTR don\'t lift it (review 432)', async () => {
      const h = make();
      // Ghostty ignores the C1 and stays on main; xterm goes to the alternate screen.
      await write(h.adapter, '\u009b?1049h');
      await write(h.adapter, '\x18\x1b[!p\x1b[>1u\x1b[?1049h');
      expect(ctrlEnter(h)).toBe(OFF);
      // A later switch to main puts both parsers on main: lifted, with both screens cleared.
      await write(h.adapter, '\x1b[?1049l');
      expect(ctrlEnter(h)).toBe(OFF);
      await write(h.adapter, '\x1b[?1049h');
      expect(ctrlEnter(h)).toBe(OFF);
      await write(h.adapter, '\x1b[>1u');
      expect(ctrlEnter(h)).toBe(ON);
      h.adapter.dispose();
    });

    it('a UTF-8 C1 control between a paint start and its switch to main keeps it suspended', async () => {
      const h = make();
      await write(h.adapter, '\u0085');
      const reset = '\x18\x1b[!p';
      await write(h.adapter, paint(1).replace(reset, `${reset}\u0085`));
      expect(ctrlEnter(h)).toBe(OFF);
      await write(h.adapter, paint(1));
      expect(ctrlEnter(h)).toBe(ON);
      h.adapter.dispose();
    });

    it('a UTF-8 C1 control after a paint start suspends again', async () => {
      const h = make();
      await write(h.adapter, `${paint(1)}\u0085`);
      expect(ctrlEnter(h)).toBe(OFF);
      await write(h.adapter, '\x1b[>1u\x1b[!p');
      // A bare DECSTR is not a paint start.
      expect(ctrlEnter(h)).toBe(OFF);
      h.adapter.dispose();
    });

    it('output with UTF-8 C1 controls reaches xterm unchanged', async () => {
      const h = make();
      const viaAdapter = lastTerminal();
      const plain = make();
      const direct = lastTerminal();
      // Review 431's OSC case, and C1 controls in ground state.
      for (const text of ['\x1b]2;before\u009dafter\x07X', 'a\u0085b\u009bc\u009dd\x07e']) {
        await write(h.adapter, `\x1bc${text}`);
        await write(plain.adapter, '\x1bc');
        await new Promise<void>((resolve) => direct.write(text, resolve));
        expect([text, row(viaAdapter)]).toEqual([text, row(direct)]);
      }
      expect(row(viaAdapter)).not.toBe('');
      h.adapter.dispose();
      plain.adapter.dispose();
    });

    it('Cmd combinations stay the app\'s', async () => {
      const h = make();
      await write(h.adapter, '\x1b[>1u');
      for (const [, init] of KEYS) {
        const event = key({ ...init, metaKey: true });
        h.term().dispatchEvent(event);
        expect(event.defaultPrevented).toBe(false);
      }
      expect(h.inputs).toEqual([]);
      h.adapter.dispose();
    });

    it('a key the IME is composing stays the IME\'s', async () => {
      const h = make();
      await write(h.adapter, '\x1b[>1u');
      h.term().dispatchEvent(key({ key: 'Process', keyCode: 229, isComposing: true }));
      h.term().dispatchEvent(
        key({ key: 'Enter', code: 'Enter', keyCode: 229, ctrlKey: true, isComposing: true }),
      );
      expect(h.inputs).toEqual([]);
      // A keydown marked composing that xterm still types keeps its legacy bytes.
      h.term().dispatchEvent(
        key({ key: 'Enter', code: 'Enter', keyCode: 13, ctrlKey: true, isComposing: true }),
      );
      expect(h.inputs).toEqual(['\r']);
      h.adapter.dispose();
    });

    it('comes after a composition xterm commits on that keydown', async () => {
      const h = make();
      await write(h.adapter, '\x1b[>1u');
      const term = h.term();
      term.dispatchEvent(new CompositionEvent('compositionstart', { data: '' }));
      term.value = 'あ';
      term.dispatchEvent(new CompositionEvent('compositionupdate', { data: 'あ' }));
      await new Promise((resolve) => setTimeout(resolve, 0));
      term.dispatchEvent(new CompositionEvent('compositionend', { data: 'あ' }));
      // Before xterm's commit timer runs.
      term.dispatchEvent(key({ key: 'Enter', code: 'Enter', keyCode: 13, ctrlKey: true }));
      await new Promise((resolve) => setTimeout(resolve, 0));
      expect(h.inputs).toEqual(['あ', '\x1b[13;5u']);
      h.adapter.dispose();
    });

    it('Ctrl+V still goes to onControlV, and nothing is sent with input disabled', async () => {
      const h = make();
      await write(h.adapter, '\x1b[>1u');
      h.term().dispatchEvent(key({ key: 'v', code: 'KeyV', keyCode: 86, ctrlKey: true }));
      expect(h.controlVs).toEqual([0]);
      const terminal = terminals[terminals.length - 1] as unknown as {
        options: { disableStdin?: boolean };
      };
      terminal.options.disableStdin = true;
      h.term().dispatchEvent(key({ key: 'Enter', code: 'Enter', keyCode: 13, ctrlKey: true }));
      terminal.options.disableStdin = false;
      await Promise.resolve();
      h.adapter.paste('\r');
      expect(h.inputs).toEqual(['\r']);
      h.adapter.dispose();
    });
  });

  describe('Ctrl+V', () => {
    function key(init: KeyboardEventInit & { keyCode?: number }): KeyboardEvent {
      return new KeyboardEvent('keydown', { bubbles: true, cancelable: true, ...init });
    }

    it('goes to onControlV, is prevented and sends no ^V', () => {
      const h = make();
      const event = key({ key: 'v', code: 'KeyV', keyCode: 86, ctrlKey: true });
      h.term().dispatchEvent(event);
      h.term().dispatchEvent(
        new KeyboardEvent('keyup', { key: 'v', code: 'KeyV', keyCode: 86, ctrlKey: true, bubbles: true }),
      );
      expect(h.controlVs).toEqual([0]);
      expect(event.defaultPrevented).toBe(true);
      expect(h.inputs).toEqual([]);
      h.adapter.dispose();
    });

    it('keeps the order of the keys around it', () => {
      const h = make();
      h.term().dispatchEvent(key({ key: 'Enter', code: 'Enter', keyCode: 13 }));
      h.term().dispatchEvent(key({ key: 'v', code: 'KeyV', keyCode: 86, ctrlKey: true }));
      h.term().dispatchEvent(key({ key: 'a', code: 'KeyA', keyCode: 65, ctrlKey: true }));
      expect(h.inputs).toEqual(['\r', '\x01']);
      expect(h.controlVs).toEqual([1]);
      h.adapter.dispose();
    });

    it('passes on whether the keydown is a key repeat', () => {
      const h = make();
      h.term().dispatchEvent(key({ key: 'v', code: 'KeyV', keyCode: 86, ctrlKey: true }));
      h.term().dispatchEvent(
        key({ key: 'v', code: 'KeyV', keyCode: 86, ctrlKey: true, repeat: true }),
      );
      expect(h.repeats).toEqual([false, true]);
      expect(h.inputs).toEqual([]);
      h.adapter.dispose();
    });

    it('comes after a composition xterm commits on that keydown, as its ^V would', async () => {
      const h = make();
      const term = h.term();
      term.dispatchEvent(new CompositionEvent('compositionstart', { data: '' }));
      term.value = 'あ';
      term.dispatchEvent(new CompositionEvent('compositionupdate', { data: 'あ' }));
      await new Promise((resolve) => setTimeout(resolve, 0));
      term.dispatchEvent(new CompositionEvent('compositionend', { data: 'あ' }));
      // Before xterm's commit timer runs.
      term.dispatchEvent(key({ key: 'v', code: 'KeyV', keyCode: 86, ctrlKey: true }));
      expect(h.inputs).toEqual(['あ']);
      expect(h.controlVs).toEqual([1]);
      await new Promise((resolve) => setTimeout(resolve, 0));
      expect(h.inputs).toEqual(['あ']);
      expect(h.controlVs).toEqual([1]);
      h.adapter.dispose();
    });

    it("a committed composition that holds a ^V stays input, and only the key's own ^V is taken", async () => {
      const h = make();
      const term = h.term();
      term.dispatchEvent(new CompositionEvent('compositionstart', { data: '' }));
      term.value = 'a\x16b';
      term.dispatchEvent(new CompositionEvent('compositionupdate', { data: 'a\x16b' }));
      await new Promise((resolve) => setTimeout(resolve, 0));
      term.dispatchEvent(new CompositionEvent('compositionend', { data: 'a\x16b' }));
      term.dispatchEvent(key({ key: 'v', code: 'KeyV', keyCode: 86, ctrlKey: true }));
      expect(h.inputs).toEqual(['a\x16b']);
      expect(h.controlVs).toEqual([1]);

      term.dispatchEvent(new CompositionEvent('compositionstart', { data: '' }));
      term.value = 'a\x16b\x16';
      term.dispatchEvent(new CompositionEvent('compositionupdate', { data: '\x16' }));
      await new Promise((resolve) => setTimeout(resolve, 0));
      term.dispatchEvent(new CompositionEvent('compositionend', { data: '\x16' }));
      term.dispatchEvent(key({ key: 'v', code: 'KeyV', keyCode: 86, ctrlKey: true }));
      expect(h.inputs).toEqual(['a\x16b', '\x16']);
      expect(h.controlVs).toEqual([1, 2]);
      await new Promise((resolve) => setTimeout(resolve, 0));
      expect(h.inputs).toEqual(['a\x16b', '\x16']);
      expect(h.controlVs).toEqual([1, 2]);
      h.adapter.dispose();
    });

    it('a ^V that no Ctrl+V keydown made is input', () => {
      const h = make();
      h.adapter.paste('\x16');
      h.term().dispatchEvent(key({ key: 'v', code: 'KeyV', keyCode: 86, ctrlKey: true }));
      expect(h.inputs).toEqual(['\x16']);
      expect(h.controlVs).toEqual([1]);
      h.adapter.dispose();
    });

    it('the mark ends with its keydown, even when xterm made no ^V for it', async () => {
      const h = make();
      const terminal = terminals[terminals.length - 1] as unknown as {
        options: { disableStdin?: boolean };
      };
      terminal.options.disableStdin = true;
      h.term().dispatchEvent(key({ key: 'v', code: 'KeyV', keyCode: 86, ctrlKey: true }));
      terminal.options.disableStdin = false;
      await Promise.resolve();
      h.adapter.paste('\x16');
      expect(h.inputs).toEqual(['\x16']);
      expect(h.controlVs).toEqual([]);
      h.adapter.dispose();
    });

    it('with another modifier stays xterm\'s', () => {
      const h = make();
      h.term().dispatchEvent(
        key({ key: 'V', code: 'KeyV', keyCode: 86, ctrlKey: true, shiftKey: true }),
      );
      h.term().dispatchEvent(
        key({ key: '√', code: 'KeyV', keyCode: 86, ctrlKey: true, altKey: true }),
      );
      const cmd = key({ key: 'v', code: 'KeyV', keyCode: 86, ctrlKey: true, metaKey: true });
      h.term().dispatchEvent(cmd);
      expect(h.controlVs).toEqual([]);
      expect(cmd.defaultPrevented).toBe(false);
      h.adapter.dispose();
    });

    it('plain v and other Ctrl keys are typed as before', () => {
      const h = make();
      h.term().dispatchEvent(key({ key: 'c', code: 'KeyC', keyCode: 67, ctrlKey: true }));
      h.term().dispatchEvent(key({ key: 'v', code: 'KeyV', keyCode: 86 }));
      expect(h.controlVs).toEqual([]);
      expect(h.inputs).toEqual(['\x03', 'v']);
      h.adapter.dispose();
    });

    it('stops after dispose', () => {
      const h = make();
      const term = h.term();
      h.adapter.dispose();
      term.dispatchEvent(key({ key: 'v', code: 'KeyV', keyCode: 86, ctrlKey: true }));
      expect(h.controlVs).toEqual([]);
    });
  });

  it('routes onBinary data to onInput as bytes', () => {
    const h = make();
    terminals[terminals.length - 1]?._core.coreService.triggerBinaryEvent('\xff\x01\x80');
    expect(h.binary).toEqual([[0xff, 0x01, 0x80]]);
    h.adapter.dispose();
  });

  it('calls onFocus on focusin', () => {
    const h = make();
    h.term().dispatchEvent(new FocusEvent('focusin', { bubbles: true }));
    expect(h.focus).toHaveBeenCalledTimes(1);
    h.adapter.dispose();
  });

  it('reports a measured cell size only when it is non-zero and changed', async () => {
    const h = make();
    const screen = h.host.querySelector('.xterm-screen') as HTMLElement;
    const rect = { width: 0, height: 0 };
    screen.getBoundingClientRect = () => rect as DOMRect;
    const rendered = async () => {
      await write(h.adapter, 'x');
      await new Promise((resolve) => setTimeout(resolve, 50));
    };
    await rendered();
    expect(h.cells).toEqual([]);
    rect.width = 640;
    rect.height = 480;
    await rendered();
    await rendered();
    expect(h.cells).toEqual([{ width: 8, height: 20 }]);
    h.adapter.dispose();
  });

  describe('a terminal face that loads after the terminal opened', () => {
    function fakeFontSet(ready: boolean) {
      const pending: Array<{ resolve: (faces: FontFace[]) => void; reject: (error: Error) => void }> = [];
      const fonts = {
        check: vi.fn(() => ready),
        load: vi.fn(
          (_spec: string) => new Promise<FontFace[]>((resolve, reject) => pending.push({ resolve, reject })),
        ),
      };
      Object.defineProperty(document, 'fonts', { configurable: true, value: fonts });
      return { fonts, pending, settle: (faces: FontFace[]) => pending.forEach((entry) => entry.resolve(faces)) };
    }

    function measured() {
      const terminal = terminals.at(-1);
      if (!terminal) throw new Error('no terminal');
      const families: string[] = [];
      const measure = vi.spyOn(terminal._core._charSizeService, 'measure').mockImplementation(() => {
        families.push(String(terminal.options.fontFamily));
      });
      return { terminal, measure, families };
    }

    afterEach(() => {
      Reflect.deleteProperty(document, 'fonts');
    });

    it('measures the cell again once the face arrives, and keeps the configured family', async () => {
      const { fonts, settle } = fakeFontSet(false);
      const h = make();
      const { terminal, families } = measured();
      expect(fonts.load.mock.calls.map(([spec]) => spec)).toEqual([
        "500 15px 'JetBrains Mono'",
        "700 15px 'JetBrains Mono'",
      ]);
      expect(families).toEqual([]);
      settle([{} as FontFace]);
      await new Promise((resolve) => setTimeout(resolve, 0));
      // Once per face: the bold face's set also rebuilds glyphs drawn in a fallback bold.
      expect(families).toEqual([
        '"JetBrains Mono", Menlo, monospace',
        "'JetBrains Mono', Menlo, monospace",
        '"JetBrains Mono", Menlo, monospace',
        "'JetBrains Mono', Menlo, monospace",
      ]);
      expect(terminal.options.fontFamily).toBe("'JetBrains Mono', Menlo, monospace");
      h.adapter.dispose();
    });

    it('a failed bold face does not stop a late regular face from measuring', async () => {
      const { pending } = fakeFontSet(false);
      const h = make();
      const { terminal, families } = measured();
      pending[1]?.reject(new Error('404'));
      await new Promise((resolve) => setTimeout(resolve, 0));
      expect(families).toEqual([]);
      pending[0]?.resolve([{} as FontFace]);
      await new Promise((resolve) => setTimeout(resolve, 0));
      expect(families).toEqual([
        '"JetBrains Mono", Menlo, monospace',
        "'JetBrains Mono', Menlo, monospace",
      ]);
      expect(terminal.options.fontFamily).toBe("'JetBrains Mono', Menlo, monospace");
      h.adapter.dispose();
    });

    it('does nothing when the face was ready at open, missing, or arrives after dispose', async () => {
      fakeFontSet(true);
      const ready = make();
      expect((document.fonts as unknown as { load: ReturnType<typeof vi.fn> }).load).not.toHaveBeenCalled();
      ready.adapter.dispose();

      const missing = fakeFontSet(false);
      const h = make();
      const { measure } = measured();
      missing.settle([]);
      await new Promise((resolve) => setTimeout(resolve, 0));
      expect(measure).not.toHaveBeenCalled();
      h.adapter.dispose();

      const late = fakeFontSet(false);
      const gone = make();
      const goneMeasure = measured().measure;
      gone.adapter.dispose();
      late.settle([{} as FontFace]);
      await new Promise((resolve) => setTimeout(resolve, 0));
      expect(goneMeasure).not.toHaveBeenCalled();
    });
  });

  describe('applyLook', () => {
    const paper = resolveLook({
      settings: { version: 1, theme: 'paper' },
      herdr: null,
      systemDark: false,
      isFontAvailable: () => false,
    }).terminal;

    it('applyLook updates a live terminal\'s options without recreating it', async () => {
      const h = make();
      const terminal = terminals.at(-1);
      const count = terminals.length;
      h.adapter.applyLook(paper);
      expect(terminals).toHaveLength(count);
      expect(terminal?.options.theme?.background).toBe(paper.theme.background);
      expect(h.host.querySelectorAll('.terminal-view__xterm')).toHaveLength(1);
      await write(h.adapter, 'still alive');
      h.adapter.dispose();
    });

    it('applies weights, lineHeight (>=1) and letterSpacing', () => {
      const h = make();
      const terminal = terminals.at(-1);
      h.adapter.applyLook({
        ...DEFAULT_LOOK.terminal,
        fontWeight: 300,
        fontWeightBold: 800,
        lineHeight: 0.8,
        letterSpacing: 1.5,
        minimumContrastRatio: 4.5,
      });
      expect(terminal?.options).toMatchObject({
        fontWeight: 300,
        fontWeightBold: 800,
        lineHeight: 1,
        letterSpacing: 1.5,
        minimumContrastRatio: 4.5,
      });
      h.adapter.applyLook({ ...DEFAULT_LOOK.terminal, lineHeight: 1.4 });
      expect(terminal?.options.lineHeight).toBe(1.4);
      h.adapter.dispose();
    });

    it('a theme change leaves the font options alone', () => {
      const h = make();
      const terminal = terminals.at(-1);
      const { _charSizeService } = terminal?._core ?? {};
      const measure = vi.spyOn(_charSizeService as { measure(): void }, 'measure');
      h.adapter.applyLook(paper);
      expect(measure).not.toHaveBeenCalled();
      h.adapter.dispose();
    });

    it('a font change sets the font options and re-measures when the face loads', async () => {
      const fonts = {
        check: vi.fn(() => false),
        load: vi.fn(() => Promise.resolve([{} as FontFace])),
      };
      Object.defineProperty(document, 'fonts', { configurable: true, value: fonts });
      try {
        const h = make();
        const terminal = terminals.at(-1);
        const families: string[] = [];
        vi.spyOn(terminal?._core._charSizeService as { measure(): void }, 'measure').mockImplementation(() => {
          families.push(String(terminal?.options.fontFamily));
        });
        await new Promise((resolve) => setTimeout(resolve, 0));
        families.length = 0;
        fonts.load.mockClear();
        const next: TerminalLook = {
          ...DEFAULT_LOOK.terminal,
          fontFamily: "'Other', monospace",
          fontSize: 18,
          faces: ["500 18px 'Other'"],
        };
        h.adapter.applyLook(next);
        expect(terminal?.options.fontSize).toBe(18);
        expect(fonts.load).toHaveBeenCalledWith("500 18px 'Other'");
        await new Promise((resolve) => setTimeout(resolve, 0));
        expect(families).toContain('"Other", monospace');
        expect(terminal?.options.fontFamily).toBe("'Other', monospace");
        h.adapter.dispose();
      } finally {
        Reflect.deleteProperty(document, 'fonts');
      }
    });

    it('a face that arrives for a replaced look measures nothing', async () => {
      let resolveLoad: (faces: FontFace[]) => void = () => {};
      const fonts = {
        check: vi.fn(() => false),
        load: vi.fn(() => new Promise<FontFace[]>((resolve) => (resolveLoad = resolve))),
      };
      Object.defineProperty(document, 'fonts', { configurable: true, value: fonts });
      try {
        const h = make();
        const terminal = terminals.at(-1);
        h.adapter.applyLook({ ...DEFAULT_LOOK.terminal, faces: [] });
        const measure = vi.spyOn(terminal?._core._charSizeService as { measure(): void }, 'measure');
        resolveLoad([{} as FontFace]);
        await new Promise((resolve) => setTimeout(resolve, 0));
        expect(measure).not.toHaveBeenCalled();
        h.adapter.dispose();
      } finally {
        Reflect.deleteProperty(document, 'fonts');
      }
    });
  });

  it('calls done after the write is parsed', async () => {
    const h = make();
    const order: string[] = [];
    const finished = new Promise<void>((resolve) =>
      h.adapter.write(new TextEncoder().encode('\x1b[?6n'), () => {
        order.push(`done:${h.replies.length}`);
        resolve();
      }),
    );
    order.push('queued');
    await finished;
    expect(order[0]).toBe('queued');
    expect(order[1]).toBe('done:1');
    h.adapter.dispose();
  });

  describe('paste', () => {
    function pasteEvent(data: { text?: string; files?: File[] }): ClipboardEvent {
      const event = new Event('paste', { bubbles: true, cancelable: true }) as ClipboardEvent;
      const files = data.files ?? [];
      Object.defineProperty(event, 'clipboardData', {
        value: {
          getData: (type: string) => (type === 'text/plain' ? (data.text ?? '') : ''),
          items: files.map((file) => ({ kind: 'file', type: file.type, getAsFile: () => file })),
          files,
        },
      });
      return event;
    }

    it('an image-only paste goes to onImagePaste, is prevented and is never input', () => {
      const h = make();
      const png = new File([new Uint8Array([1])], 'a.png', { type: 'image/png' });
      const event = pasteEvent({ files: [png] });
      h.term().dispatchEvent(event);
      expect(h.images).toEqual([png]);
      expect(event.defaultPrevented).toBe(true);
      expect(h.inputs).toEqual([]);
      h.adapter.dispose();
    });

    it('a text-only paste is left to xterm', () => {
      const h = make();
      const event = pasteEvent({ text: 'hello' });
      h.term().dispatchEvent(event);
      expect(h.images).toEqual([]);
      expect(event.defaultPrevented).toBe(false);
      expect(h.inputs).toEqual(['hello']);
      h.adapter.dispose();
    });

    it('a mixed text and image paste is left to xterm', () => {
      const h = make();
      const png = new File([new Uint8Array([1])], 'a.png', { type: 'image/png' });
      const event = pasteEvent({ text: 'hello', files: [png] });
      h.term().dispatchEvent(event);
      expect(h.images).toEqual([]);
      expect(event.defaultPrevented).toBe(false);
      h.adapter.dispose();
    });

    it('stops listening after dispose', () => {
      const h = make();
      const term = h.term();
      h.adapter.dispose();
      const png = new File([new Uint8Array([1])], 'a.png', { type: 'image/png' });
      term.dispatchEvent(pasteEvent({ files: [png] }));
      expect(h.images).toEqual([]);
    });

    it('paste(text) goes through xterm as input', () => {
      const h = make();
      h.adapter.paste('/tmp/a.png');
      expect(h.inputs).toEqual(['/tmp/a.png']);
      h.adapter.dispose();
    });
  });
});
