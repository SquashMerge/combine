import type { TerminalLook } from '../../model/look';
import type { TerminalSize } from '../../model/terminal';
import type { TerminalImages } from './terminalImages';

/** CSS pixels; may be fractional. */
export interface CellSize {
  width: number;
  height: number;
}

export interface XtermCallbacks {
  /** Keys, paste, and mouse presses, releases and wheel (xterm's onData and onBinary). */
  onInput(bytes: Uint8Array): void;
  /** DECXCPR replies only. */
  onAutomaticReply(bytes: Uint8Array): void;
  /**
   * Mode-1004 focus in and out reports (CSI I, CSI O) for a DOM focus change of the instance.
   * Never the report xterm makes when output sets mode 1004 (that one is dropped), and never
   * pasted text, which is `onInput` whatever it reads like.
   */
  onFocusReport(bytes: Uint8Array): void;
  /**
   * A mouse report that only moves the pointer (its motion bit set, no button changed), while the
   * program has button-motion (1002) or any-motion (1003) tracking on: SGR from onData, X10 from
   * onBinary. Never pasted text.
   */
  onMouseMotion(bytes: Uint8Array): void;
  /** DOM focus entered the instance. */
  onFocus(): void;
  /** The measured cell changed; never zero. */
  onCellSize(cell: CellSize): void;
  /** The clipboard held an image and no text; xterm's own paste did not run. */
  onImagePaste(image: Blob): void;
  /**
   * Ctrl+V with no other modifier made its ^V, after anything xterm sent before it (such as a
   * finished composition), and the ^V was not sent. The panel checks the clipboard, then pastes an
   * image or sends the ^V. `repeat` is the keydown's: the key is being held down.
   */
  onControlV(repeat: boolean): void;
}

/** There is no clear method: the screen is never cleared, by structure. */
export interface XtermAdapter {
  readonly renderer: 'webgl' | 'dom';
  /** `done` runs in xterm's write callback, after parsing. */
  write(bytes: Uint8Array, done: () => void): void;
  resize(size: TerminalSize): void;
  focus(): void;
  /** xterm's paste: bracketed exactly while the application has set mode 2004. */
  paste(text: string): void;
  /** Applies the terminal look to the live instance: no reattach, no new instance. */
  applyLook(look: TerminalLook): void;
  hasFocus(): boolean;
  /** Disposes the WebGL addon first, then Unicode11, then the terminal, then its element. */
  dispose(): void;
}

export type XtermAdapterFactory = (
  host: HTMLElement,
  size: TerminalSize,
  callbacks: XtermCallbacks,
  look: TerminalLook,
  /** The terminal's images, kept past this instance; without them the instance has its own. */
  images?: TerminalImages,
) => XtermAdapter;
