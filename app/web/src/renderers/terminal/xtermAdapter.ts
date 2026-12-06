import { Unicode11Addon } from '@xterm/addon-unicode11';
import { WebglAddon } from '@xterm/addon-webgl';
import { Terminal } from '@xterm/xterm';
import '@xterm/xterm/css/xterm.css';
import type { CellSize, XtermAdapter, XtermAdapterFactory, XtermCallbacks } from './adapter';
import type { TerminalLook } from '../../model/look';
import { isSgrMotionReport, isX10MotionReport } from './mouseReport';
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

  // xterm answers every DECSET 1004 with a focus report, through onData, synchronously, once
  // per 1004 in the sequence, right after this handler returns false. That report answers
  // output, not the user: the program set the mode, or herdr-core set it again in a paint (it
  // does in every paint, a first paint and a replay included). It is dropped, never sent: the
  // program gets the next real focus change.
  let paintedFocusReports = 0;
  terminal.parser.registerCsiHandler({ prefix: '?', final: 'h' }, (params) => {
    const count = params.filter((param) => param === 1004).length;
    if (count > 0) {
      paintedFocusReports += count;
      queueMicrotask(() => {
        paintedFocusReports = 0;
      });
    }
    return false;
  });

  // Motion reports exist only under button-motion (1002) and any-motion (1003) tracking.
  const motionTracking = (): boolean => {
    const mode = terminal.modes.mouseTrackingMode;
    return mode === 'drag' || mode === 'any';
  };

  // Pasted text is text, even text shaped like a focus or mouse report. xterm sends a paste
  // through onData synchronously, as one piece: its lines end in CR, and it is bracketed while
  // the program has mode 2004. `pasted` holds the data a paste is about to make; the next onData
  // takes it, and a paste xterm doesn't send (input disabled) is forgotten after this task.
  let pasted: string | null = null;
  const expectPaste = (text: string): void => {
    const prepared = text.replace(/\r?\n/g, '\r');
    const data = terminal.modes.bracketedPasteMode ? `\x1b[200~${prepared}\x1b[201~` : prepared;
    pasted = data;
    setTimeout(() => {
      if (pasted === data) pasted = null;
    }, 0);
  };

  // Ctrl+V is xterm's to handle, as any key: it commits a pending composition first, scrolls to the
  // bottom and makes its ^V. xterm names the data a keydown makes in `onKey`, just before it sends
  // that data, so only the ^V that onKey names for a Ctrl+V keydown goes to the panel; what xterm
  // sends before it, such as a committed composition, even one holding a ^V, stays input. The
  // panel sends the ^V, or pastes an image, once the clipboard check answers.
  let keyControlV: KeyboardEvent | null = null;
  terminal.onKey(({ key, domEvent }) => {
    keyControlV = key === CONTROL_V && isControlV(domEvent) ? domEvent : null;
    const named = keyControlV;
    if (named !== null) {
      // xterm sends the named data at once, or not at all (with input disabled).
      queueMicrotask(() => {
        if (keyControlV === named) keyControlV = null;
      });
    }
  });
  terminal.onData((data) => {
    const named = keyControlV;
    keyControlV = null;
    const paste = pasted;
    pasted = null;
    if (capturing) {
      capturing = false;
      callbacks.onAutomaticReply(encoder.encode(data));
    } else if (paste !== null && data === paste) {
      callbacks.onInput(encoder.encode(data));
    } else if (named !== null && data === CONTROL_V) {
      callbacks.onControlV(named.repeat);
    } else if (isFocusReport(data)) {
      if (paintedFocusReports > 0) paintedFocusReports -= 1;
      else callbacks.onFocusReport(encoder.encode(data));
    } else if (motionTracking() && isSgrMotionReport(data)) {
      callbacks.onMouseMotion(encoder.encode(data));
    } else {
      callbacks.onInput(encoder.encode(data));
    }
  });
  // xterm sends only X10 mouse reports through onBinary.
  terminal.onBinary((data) => {
    const bytes = Uint8Array.from(data, (c) => c.charCodeAt(0) & 0xff);
    if (motionTracking() && isX10MotionReport(data)) callbacks.onMouseMotion(bytes);
    else callbacks.onInput(bytes);
  });
  // Cmd combinations are the app's.
  terminal.attachCustomKeyEventHandler((event) => !event.metaKey);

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
  // empty clipboards go on to xterm unchanged, and the text it sends for them is input.
  const onPaste = (event: ClipboardEvent): void => {
    const data = event.clipboardData;
    if (!data) return;
    const text = data.getData('text/plain');
    if (text !== '') {
      expectPaste(text);
      return;
    }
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
      expectPaste(text);
      terminal.paste(text);
      pasted = null;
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
