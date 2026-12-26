import { Unicode11Addon } from '@xterm/addon-unicode11';
import { WebglAddon } from '@xterm/addon-webgl';
import { Terminal } from '@xterm/xterm';
import '@xterm/xterm/css/xterm.css';
import type { CellSize, XtermAdapter, XtermAdapterFactory, XtermCallbacks } from './adapter';
import type { TerminalLook } from '../../model/look';
import {
  DISAMBIGUATE,
  encodeDisambiguated,
  applyKitty,
  C1Detector,
  KittyFlagStack,
  PaintStartScanner,
} from './kittyKeyboard';
import { ImageLayer } from './imageLayer';
import { keepImagePlaceholders } from './imagePlaceholders';
import { GraphicsScanner } from './kittyGraphics';
import { isSgrMotionReport, isX10MotionReport } from './mouseReport';
import { TERMINAL_HISTORY_LINES } from './settings';
import { decodeWithWebview, GraphicsCommands, TerminalImages } from './terminalImages';

const encoder = new TextEncoder();

function isFocusReport(data: string): boolean {
  return data === '\x1b[I' || data === '\x1b[O';
}

const CONTROL_V = '\x16';
/** How long a paint that doesn't go on keeps modified keys legacy (#397). */
const PAINT_MAIN_HALF_MS = 500;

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

export const createXtermAdapter: XtermAdapterFactory = (host, size, callbacks, initial, kept) => {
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

  // Inline images (#441): the kitty graphics commands in the output fill `images`, and the layer
  // draws them over the placeholder cells the program printed. RIS clears them; a paint doesn't,
  // since it repeats the cells and not the images.
  const images = kept ?? new TerminalImages(decodeWithWebview);
  const graphicsCommands = new GraphicsCommands(images);
  const imageLayer = new ImageLayer(terminal, keepImagePlaceholders(terminal), images);
  // Once a frame, however many commands the output holds.
  let imageFrame: number | null = null;
  const stopImages = images.subscribe(() => {
    imageFrame ??= requestAnimationFrame(() => {
      imageFrame = null;
      imageLayer.drawAll();
    });
  });
  terminal.onRender(({ start, end }) => imageLayer.draw(start, end));
  terminal.onSelectionChange(() => imageLayer.drawAll());
  terminal.parser.registerEscHandler({ final: 'c' }, () => {
    graphicsCommands.reset();
    return false;
  });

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

  // The kitty keyboard protocol (#393). xterm.js ignores its mode sequences, so the adapter keeps
  // the flags as Ghostty does: a ring of eight per screen, main and alternate, picked by the
  // screen active when the sequence is parsed, applied as Ghostty's parser and dispatch would
  // apply it; where xterm's parameters don't say what Ghostty read, only the flags every reading
  // leaves are kept (`applyKitty`). herdr-core relays push, pop and set unchanged, and answers
  // the `CSI ? u` query itself. Each handler returns false, so xterm's own handling of the
  // sequence (none) is unchanged. Like Ghostty, DECSTR leaves the flags alone and RIS clears both screens'.
  const kittyMain = new KittyFlagStack();
  const kittyAlternate = new KittyFlagStack();
  const kittyStack = (): KittyFlagStack =>
    terminal.buffer.active.type === 'alternate' ? kittyAlternate : kittyMain;
  const kittyReset = (): boolean => {
    kittyMain.reset();
    kittyAlternate.reset();
    return false;
  };
  terminal.parser.registerCsiHandler({ prefix: '>', final: 'u' }, (params) => {
    applyKitty(kittyStack(), '>', params);
    return false;
  });
  terminal.parser.registerCsiHandler({ prefix: '<', final: 'u' }, (params) => {
    applyKitty(kittyStack(), '<', params);
    return false;
  });
  terminal.parser.registerCsiHandler({ prefix: '=', final: 'u' }, (params) => {
    applyKitty(kittyStack(), '=', params);
    return false;
  });
  terminal.parser.registerEscHandler({ final: 'c' }, kittyReset);
  // A herdr-core paint (a first attach, a resize repaint, a viewer that fell behind) restores the
  // flags that aren't 0, and not the stack's depth. On 0.1.23 it begins with CAN and DECSTR, mode
  // resets including `CSI = 0 ; 1 u`, then `CSI ? 1049 l`, the main screen and its
  // `CSI = f ; 1 u`; when the program is on the alternate screen, `CSI ? 1049 h`, a second DECSTR,
  // that screen and its own `CSI = f ; 1 u`. The `= 0` lands on whichever screen this viewer was
  // showing, so a screen whose flags are 0 in the program could keep stale flags here. So the
  // paint's start, CAN then DECSTR, clears both screens' flags, once, as it is parsed. It is found
  // in the bytes themselves, however the core, the daemon or the panel split or joined them
  // (`PaintStartScanner`): each write is cut just after a paint start, and the cut's callback,
  // which xterm runs after parsing the bytes before it and before parsing those after,
  // clears the flags. The later DECSTR, without CAN, changes nothing, so the main screen's
  // restored flags stay. A program's own CAN and DECSTR clear them too: towards legacy keys.
  const paintStarts = new PaintStartScanner();
  // A UTF-8 C1 control (U+0080 to U+009F) in the output suspends the encoding: from that byte,
  // every key sends its legacy bytes, until a paint lifts it. Ghostty and xterm.js read these
  // controls differently (`C1Detector`), so after one the flags, or the screen they belong to,
  // may not match the core's. A paint start alone doesn't lift it: a program can send the same
  // CAN and DECSTR, which leave both screens where they were. It is lifted at the paint's own
  // `CSI ? 1049 l` after a paint start, the point where both parsers are on the main screen:
  // both screens' flags are cleared again there, and the paint then restores them. A fresh
  // attach always begins with a paint. The flags are still kept meanwhile, and the output
  // reaches xterm unchanged.
  const c1Controls = new C1Detector();
  let suspended = false;
  let paintPending = false;
  // A paint of the alternate screen restores the main screen and its flags first, and may arrive
  // in pieces (#397). So from its `CSI ? 1049 l` keys send their legacy bytes until the switch to
  // the alternate screen, or `CSI ? 9001 h/l`, which herdr-core writes last in every paint. That
  // is a mode and no promised end, so the wait has a limit too. No key is held back for it.
  let mainHalfUntil = 0;
  const paintStart = (): void => {
    kittyReset();
    mainHalfUntil = 0;
    graphicsCommands.dropUpload();
    paintPending = true;
  };
  const c1Control = (): void => {
    suspended = true;
    paintPending = false;
  };
  terminal.parser.registerCsiHandler({ prefix: '?', final: 'l' }, (params) => {
    if (paintPending && params.includes(1049)) {
      paintPending = false;
      suspended = false;
      kittyReset();
      mainHalfUntil = performance.now() + PAINT_MAIN_HALF_MS;
    }
    if (params.includes(9001)) mainHalfUntil = 0;
    return false;
  });
  terminal.parser.registerCsiHandler({ prefix: '?', final: 'h' }, (params) => {
    if (params.includes(1049) || params.includes(9001)) mainHalfUntil = 0;
    return false;
  });
  const graphics = new GraphicsScanner();
  const writeOutput = (bytes: Uint8Array, done?: () => void): void => {
    const cuts = [
      ...paintStarts.scan(bytes).map((at) => ({ at, apply: paintStart })),
      ...c1Controls.scan(bytes).map((at) => ({ at, apply: c1Control })),
      ...graphics.scan(bytes).map(({ at, command }) => ({
        at,
        apply: () => (command === null ? graphicsCommands.dropUpload() : graphicsCommands.apply(command)),
      })),
    ].sort((a, b) => a.at - b.at);
    let from = 0;
    for (const cut of cuts) {
      terminal.write(bytes.subarray(from, cut.at), cut.apply);
      from = cut.at;
    }
    terminal.write(cuts.length === 0 ? bytes : bytes.subarray(from), done);
  };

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
  // While the active screen's flags hold disambiguate, a key `encodeDisambiguated` names is still
  // xterm's to handle: it commits a pending composition first, scrolls to the bottom, cancels the
  // keydown and makes its legacy bytes, which `onKey` names. Only those bytes are swapped for the
  // kitty encoding, as they reach onData, so the key keeps its place after a committed
  // composition and goes out as typed input under the same rules. With no flags nothing changes.
  let keyKitty: { legacy: string; data: string } | null = null;
  // xterm's keypress fallback for a key swapped here: its keydown was cancelled, so a browser
  // sends no keypress, but one that did would get the legacy byte again from xterm.
  let swallowKeyPress = false;
  terminal.onKey(({ key, domEvent }) => {
    keyControlV = key === CONTROL_V && isControlV(domEvent) ? domEvent : null;
    const named = keyControlV;
    if (named !== null) {
      // xterm sends the named data at once, or not at all (with input disabled).
      queueMicrotask(() => {
        if (keyControlV === named) keyControlV = null;
      });
    }
    const kitty =
      domEvent.type === 'keydown' &&
      !domEvent.isComposing &&
      domEvent.keyCode !== 229 &&
      !domEvent.metaKey &&
      !suspended &&
      performance.now() >= mainHalfUntil &&
      (kittyStack().current() & DISAMBIGUATE) !== 0
        ? encodeDisambiguated(domEvent)
        : null;
    keyKitty = kitty === null ? null : { legacy: key, data: kitty };
    const swapped = keyKitty;
    if (swapped !== null) {
      swallowKeyPress = true;
      queueMicrotask(() => {
        if (keyKitty === swapped) keyKitty = null;
      });
    }
  });
  terminal.onData((data) => {
    const named = keyControlV;
    keyControlV = null;
    const kitty = keyKitty;
    keyKitty = null;
    const paste = pasted;
    pasted = null;
    if (capturing) {
      capturing = false;
      callbacks.onAutomaticReply(encoder.encode(data));
    } else if (paste !== null && data === paste) {
      callbacks.onInput(encoder.encode(data));
    } else if (named !== null && data === CONTROL_V) {
      callbacks.onControlV(named.repeat);
    } else if (kitty !== null && data === kitty.legacy) {
      callbacks.onInput(encoder.encode(kitty.data));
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
  terminal.attachCustomKeyEventHandler((event) => {
    if (event.type === 'keypress') {
      if (swallowKeyPress) return false;
    } else {
      swallowKeyPress = false;
    }
    return !event.metaKey;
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
      writeOutput(bytes, done);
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
      imageLayer.dispose();
      stopImages();
      if (imageFrame !== null) cancelAnimationFrame(imageFrame);
      graphicsCommands.end();
      if (kept === undefined) images.dispose();
      webgl?.dispose();
      webgl = null;
      unicode11.dispose();
      terminal.dispose();
      child.remove();
    },
  };
  return adapter;
};
