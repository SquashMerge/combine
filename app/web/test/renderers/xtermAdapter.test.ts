import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import { DEFAULT_LOOK, resolveLook, type TerminalLook } from '../../src/model/look';
import type { XtermAdapter, XtermCallbacks } from '../../src/renderers/terminal/adapter';
import { installTerminalDom } from '../support/terminalDom';

const webgl = vi.hoisted(() => ({
  events: [] as string[],
  failOnLoad: false,
  failOnConstruct: false,
  contextLoss: [] as Array<() => void>,
}));

const terminals = vi.hoisted(
  () =>
    [] as Array<{
      _core: {
        coreService: { triggerBinaryEvent(data: string): void };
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
  focus: ReturnType<typeof vi.fn>;
  images: Blob[];
  /** Each Ctrl+V: how many inputs had gone out before it. */
  controlVs: number[];
  repeats: boolean[];
  term: () => HTMLTextAreaElement;
}

function make(look: TerminalLook = DEFAULT_LOOK.terminal): Harness {
  const host = document.createElement('div');
  document.body.appendChild(host);
  const inputs: string[] = [];
  const binary: number[][] = [];
  const cells: Array<{ width: number; height: number }> = [];
  const replies: string[] = [];
  const focusReports: string[] = [];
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
    onFocus: focus,
    onCellSize: (c) => cells.push(c),
    onImagePaste: (image) => images.push(image),
    onControlV: (repeat) => {
      controlVs.push(inputs.length);
      repeats.push(repeat);
    },
  };
  const adapter = createXtermAdapter(host, { cols: 80, rows: 24 }, callbacks, look);
  return {
    adapter,
    host,
    inputs,
    binary,
    cells,
    replies,
    focusReports,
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

  it('routes focus in and out reports to onFocusReport', async () => {
    const h = make();
    await write(h.adapter, '\x1b[?1004h');
    h.focusReports.length = 0;
    h.term().dispatchEvent(new FocusEvent('focus'));
    h.term().dispatchEvent(new FocusEvent('blur'));
    expect(h.focusReports).toEqual(['\x1b[I', '\x1b[O']);
    expect(h.inputs).toEqual([]);
    h.adapter.dispose();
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
