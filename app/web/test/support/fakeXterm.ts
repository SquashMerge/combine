import type {
  CellSize,
  XtermAdapter,
  XtermAdapterFactory,
  XtermCallbacks,
} from '../../src/renderers/terminal/adapter';
import type { TerminalImages } from '../../src/renderers/terminal/terminalImages';
import type { TerminalLook } from '../../src/model/look';
import type { TerminalSize } from '../../src/model/terminal';

export interface FakeWrite {
  bytes: Uint8Array;
  done: () => void;
  completed: boolean;
}

const encoder = new TextEncoder();

export class FakeXterm implements XtermAdapter {
  readonly renderer = 'dom' as const;
  readonly writes: FakeWrite[] = [];
  readonly resizes: TerminalSize[] = [];
  readonly looks: TerminalLook[] = [];
  readonly pastes: string[] = [];
  size: TerminalSize;
  disposed = false;
  focused = false;

  constructor(
    readonly host: HTMLElement,
    size: TerminalSize,
    readonly callbacks: XtermCallbacks,
    private readonly log: string[],
    readonly index: number,
    readonly look: TerminalLook,
    /** The terminal's kept images, which outlive the instance (#441). */
    readonly images?: TerminalImages,
  ) {
    this.size = size;
    this.log.push(`create ${index}`);
  }

  write(bytes: Uint8Array, done: () => void): void {
    this.writes.push({ bytes, done, completed: false });
  }

  resize(size: TerminalSize): void {
    this.size = size;
    this.resizes.push(size);
  }

  /** As the real adapter's: DOM focus entering the instance calls `onFocus`. */
  focus(): void {
    if (this.focused) return;
    this.focused = true;
    this.callbacks.onFocus();
  }

  paste(text: string): void {
    this.pastes.push(text);
  }

  applyLook(look: TerminalLook): void {
    this.looks.push(look);
    this.log.push(`applyLook ${this.index}`);
  }

  hasFocus(): boolean {
    return this.focused;
  }

  dispose(): void {
    this.disposed = true;
    this.log.push(`dispose ${this.index}`);
  }

  /** Writes issued and not yet completed. */
  pendingWrites(): FakeWrite[] {
    return this.writes.filter((write) => !write.completed);
  }

  /** Runs the oldest outstanding write's done callback. Returns false when none is outstanding. */
  completeWrite(): boolean {
    const write = this.pendingWrites()[0];
    if (write === undefined) return false;
    write.completed = true;
    write.done();
    return true;
  }

  /** Completes writes, including ones issued from inside a done callback, until none is outstanding. */
  completeAll(): void {
    while (this.completeWrite()) {
      // Each completion may issue the next write.
    }
  }

  emitInput(text: string): void {
    this.callbacks.onInput(encoder.encode(text));
  }

  emitAutomaticReply(text: string): void {
    this.callbacks.onAutomaticReply(encoder.encode(text));
  }

  emitFocusReport(text: string): void {
    this.callbacks.onFocusReport(encoder.encode(text));
  }

  /** A motion-only mouse report, which the real adapter tells apart from other input. */
  emitMouseMotion(text: string): void {
    this.callbacks.onMouseMotion(encoder.encode(text));
  }

  emitFocus(): void {
    this.focused = true;
    this.callbacks.onFocus();
  }

  emitImagePaste(image: Blob): void {
    this.callbacks.onImagePaste(image);
  }

  /** Ctrl+V's ^V, which the real adapter hands to the panel instead of sending it. */
  emitControlV(repeat = false): void {
    this.callbacks.onControlV(repeat);
  }

  emitCellSize(cell: CellSize): void {
    this.callbacks.onCellSize(cell);
  }
}

export interface FakeXtermFactory {
  factory: XtermAdapterFactory;
  instances: FakeXterm[];
  /** `create N`, `applyLook N` and `dispose N`, in the order they happened. */
  log: string[];
}

export function fakeXtermFactory(): FakeXtermFactory {
  const instances: FakeXterm[] = [];
  const log: string[] = [];
  const factory: XtermAdapterFactory = (host, size, callbacks, look, images) => {
    const instance = new FakeXterm(host, size, callbacks, log, instances.length, look, images);
    instances.push(instance);
    return instance;
  };
  return { factory, instances, log };
}
