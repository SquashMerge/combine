import { Unicode11Addon } from '@xterm/addon-unicode11';
import { WebglAddon } from '@xterm/addon-webgl';
import { Terminal } from '@xterm/xterm';
import '@xterm/xterm/css/xterm.css';
import type { CellSize, XtermAdapter, XtermAdapterFactory, XtermCallbacks } from './adapter';
import type { TerminalLook } from '../../model/look';
import { TERMINAL_HISTORY_LINES } from './settings';

const encoder = new TextEncoder();

function isFocusReport(data: string): boolean {
  return data === '\x1b[I' || data === '\x1b[O';
}

const CONTROL_V = '\x16';

/** A Ctrl+V keydown with no other modifier: the key xterm turns into ^V, read from its key code. */
function isControlV(event: KeyboardEvent): boolean {
  return (
    event.type === 'keydown' &&
    event.ctrlKey &&
    !event.altKey &&
    !event.shiftKey &&
    !event.metaKey &&
    event.keyCode === 86
  );
}

export const createXtermAdapter: XtermAdapterFactory = (host, size, callbacks, initial) => {
  const child = document.createElement('div');
  child.className = 'terminal-view__xterm';
  host.appendChild(child);

  const terminal = new Terminal({
    cols: size.cols,
    rows: size.rows,
    allowProposedApi: true,
    scrollback: TERMINAL_HISTORY_LINES,
    fontFamily: initial.fontFamily,
    fontSize: initial.fontSize,
    fontWeight: initial.fontWeight as never,
    fontWeightBold: initial.fontWeightBold as never,
    lineHeight: Math.max(1, initial.lineHeight),
    letterSpacing: initial.letterSpacing,
    minimumContrastRatio: initial.minimumContrastRatio,
    theme: { ...initial.theme },
    cursorBlink: false,
  });

  const unicode11 = new Unicode11Addon();
  terminal.loadAddon(unicode11);
  terminal.unicode.activeVersion = '11';

  // xterm answers DECXCPR through onData synchronously, right after this handler returns false.
  let capturing = false;
  terminal.parser.registerCsiHandler({ prefix: '?', final: 'n' }, (params) => {
    if (params[0] === 6) {
      capturing = true;
      queueMicrotask(() => {
        capturing = false;
      });
    }
    return false;
  });

  // Ctrl+V is xterm's to handle, as any key: it finishes a composition first (sending the
  // committed text), scrolls to the bottom and makes its ^V. The ^V that this keydown makes goes to
  // the panel instead of out, and the panel sends it, or pastes an image, once the clipboard check
  // answers. The mark lasts only while xterm handles the keydown, which it does synchronously.
  let controlVKey: KeyboardEvent | null = null;
  terminal.onData((data) => {
    if (capturing) {
      capturing = false;
      callbacks.onAutomaticReply(encoder.encode(data));
    } else if (controlVKey !== null && data === CONTROL_V) {
      const key = controlVKey;
      controlVKey = null;
      callbacks.onControlV(key.repeat);
    } else if (isFocusReport(data)) {
      callbacks.onFocusReport(encoder.encode(data));
    } else {
      callbacks.onInput(encoder.encode(data));
    }
  });
  terminal.onBinary((data) => {
    callbacks.onInput(Uint8Array.from(data, (c) => c.charCodeAt(0) & 0xff));
  });
  // Cmd combinations are the app's.
  terminal.attachCustomKeyEventHandler((event) => {
    if (event.metaKey) return false;
    controlVKey = isControlV(event) ? event : null;
    if (controlVKey !== null) {
      const key = controlVKey;
      queueMicrotask(() => {
        if (controlVKey === key) controlVKey = null;
      });
    }
    return true;
  });

  terminal.open(child);

  let webgl: WebglAddon | null = null;
  let addon: WebglAddon | undefined;
  try {
    const loading = new WebglAddon();
    addon = loading;
    loading.onContextLoss(() => {
      loading.dispose();
      webgl = null;
    });
    terminal.loadAddon(loading);
    webgl = loading;
  } catch {
    try {
      addon?.dispose();
    } catch {
      // The addon never finished loading; the DOM renderer stays.
    }
  }

  child.addEventListener('focusin', callbacks.onFocus);

  // Capture phase, so this runs before xterm's own listener on its textarea. Text, mixed and
  // empty clipboards go on to xterm unchanged.
  const onPaste = (event: ClipboardEvent): void => {
    const data = event.clipboardData;
    if (!data || data.getData('text/plain') !== '') return;
    let image: File | null = null;
    for (const item of Array.from(data.items ?? [])) {
      if (item.kind === 'file' && item.type.startsWith('image/')) {
        image = item.getAsFile();
        if (image) break;
      }
    }
    image ??= Array.from(data.files ?? []).find((file) => file.type.startsWith('image/')) ?? null;
    if (!image) return;
    event.preventDefault();
    event.stopPropagation();
    callbacks.onImagePaste(image);
  };
  child.addEventListener('paste', onPaste, true);

  // A terminal opened before its face arrived (the first render goes ahead after 3 s) measured a
  // fallback cell. xterm measures again only when a font option changes, so once a face loads,
  // set an equivalent family and then the real one: each set measures, and a changed cell reaches
  // onCellSize through the next render, which refits the owner and resends the display facts.
  // A look applied while a face loads makes that load stale.
  let disposed = false;
  let current = initial;
  const fonts = typeof document === 'undefined' ? undefined : document.fonts;
  const ensureFaces = (look: TerminalLook): void => {
    if (!fonts || look.faces.every((spec) => fonts.check(spec))) return;
    // Each face that arrives measures on its own, so a bold face that fails can't stop the
    // regular face from correcting the cell. A face that never arrives changes nothing.
    for (const spec of look.faces) {
      fonts.load(spec).then(
        (faces) => {
          if (disposed || current !== look || faces.length === 0) return;
          terminal.options.fontFamily = look.fontFamily.replace(/'/g, '"');
          terminal.options.fontFamily = look.fontFamily;
        },
        () => {},
      );
    }
  };
  ensureFaces(initial);

  let lastCell: CellSize | null = null;
  terminal.onRender(() => {
    const screen = child.querySelector('.xterm-screen');
    if (!screen) return;
    const rect = screen.getBoundingClientRect();
    const width = rect.width / terminal.cols;
    const height = rect.height / terminal.rows;
    if (!(width > 0) || !(height > 0)) return;
    if (lastCell && lastCell.width === width && lastCell.height === height) return;
    lastCell = { width, height };
    callbacks.onCellSize(lastCell);
  });

  const adapter: XtermAdapter = {
    get renderer() {
      return webgl ? 'webgl' : 'dom';
    },
    write(bytes, done) {
      terminal.write(bytes, done);
    },
    resize(next) {
      terminal.resize(next.cols, next.rows);
    },
    focus() {
      terminal.focus();
    },
    paste(text) {
      terminal.paste(text);
    },
    applyLook(next) {
      if (disposed) return;
      const previous = current;
      current = next;
      if (next.theme !== previous.theme) terminal.options.theme = { ...next.theme };
      const fontChanged =
        next.fontFamily !== previous.fontFamily ||
        next.fontSize !== previous.fontSize ||
        next.fontWeight !== previous.fontWeight ||
        next.fontWeightBold !== previous.fontWeightBold ||
        next.lineHeight !== previous.lineHeight ||
        next.letterSpacing !== previous.letterSpacing;
      if (fontChanged) {
        terminal.options.fontFamily = next.fontFamily;
        terminal.options.fontSize = next.fontSize;
        terminal.options.fontWeight = next.fontWeight as never;
        terminal.options.fontWeightBold = next.fontWeightBold as never;
        terminal.options.lineHeight = Math.max(1, next.lineHeight);
        terminal.options.letterSpacing = next.letterSpacing;
        ensureFaces(next);
      }
      if (next.minimumContrastRatio !== previous.minimumContrastRatio) {
        terminal.options.minimumContrastRatio = next.minimumContrastRatio;
      }
    },
    hasFocus() {
      return child.contains(document.activeElement);
    },
    dispose() {
      disposed = true;
      child.removeEventListener('focusin', callbacks.onFocus);
      child.removeEventListener('paste', onPaste, true);
      webgl?.dispose();
      webgl = null;
      unicode11.dispose();
      terminal.dispose();
      child.remove();
    },
  };
  return adapter;
};
