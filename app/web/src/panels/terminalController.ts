import type { Cursor, HostId, TermId } from '../model/ids';
import { DEFAULT_LOOK, displayColours, sameTerminalLook, type TerminalLook } from '../model/look';
import {
  CONTROL_V_CHECK_TIMEOUT_MS,
  PASTE_NOTICE_MS,
  oversizeRefusal,
  prepareImagePaste,
  type ClipboardImageRead,
  type ImageRefusal,
} from '../model/imagePaste';
import { sameSize, type TerminalSize, type TerminalStreamEvent } from '../model/terminal';
import type { TerminalPort, TerminalStream } from '../ipc/terminalPort';
import type {
  CellSize,
  XtermAdapter,
  XtermAdapterFactory,
  XtermCallbacks,
} from '../renderers/terminal/adapter';
import {
  AttachmentMachine,
  type MachineEffect,
  type MachineInput,
  type PanelView,
  type TimerName,
} from './attachmentMachine';

export interface TerminalControllerOptions {
  port: TerminalPort;
  hostId: HostId;
  termId: TermId;
  /** The backend instance a pinned panel's terminal belongs to; `null` or absent to follow the active terminal. */
  backendInstance?: string | null;
  createAdapter: XtermAdapterFactory;
  /** The terminal look; defaults to the default look's. `setLook` changes it later. */
  look?: TerminalLook;
  /** Re-encodes an image that isn't PNG or JPEG as PNG; rejects when it can't. */
  convertImage?: (image: Blob) => Promise<Blob>;
}

/** The byte Ctrl+V sends when it pastes no image. */
const CONTROL_V = 0x16;

const NO_CLIPBOARD_IMAGE: ClipboardImageRead = { kind: 'none' };

/**
 * Typed input, a pasted image or a Ctrl+V held behind a Ctrl+V's clipboard check, tagged with the
 * xterm instance it came from.
 */
type HeldInput =
  | { kind: 'input'; token: number; input: MachineInput }
  | { kind: 'image'; token: number; image: Blob }
  | { kind: 'controlV'; token: number };

const PASTE_TARGET_CHANGED =
  "Couldn't paste the image: the terminal was reattached, lost or hidden while it was pasting, so nothing was typed.";

function errorText(cause: unknown): string {
  return cause instanceof Error ? cause.message : String(cause);
}

function sameCell(a: CellSize, b: CellSize): boolean {
  return a.width === b.width && a.height === b.height;
}

function sameStatus(a: PanelView['status'], b: PanelView['status']): boolean {
  if (a === null || b === null) return a === b;
  if (a.kind === 'error') return b.kind === 'error' && a.code === b.code;
  if (a.kind === 'streamFailed') return b.kind === 'streamFailed' && a.message === b.message;
  if (a.kind === 'gone') return b.kind === 'gone' && a.why === b.why;
  return a.kind === b.kind;
}

function sameView(a: PanelView, b: PanelView): boolean {
  return (
    a.phase === b.phase &&
    a.connected === b.connected &&
    a.ownership === b.ownership &&
    (a.ptySize === null || b.ptySize === null
      ? a.ptySize === b.ptySize
      : sameSize(a.ptySize, b.ptySize)) &&
    sameCell(a.cell, b.cell) &&
    a.letterboxed === b.letterboxed &&
    a.stale === b.stale &&
    a.hasInstance === b.hasInstance &&
    sameStatus(a.status, b.status) &&
    a.fidelity === b.fidelity &&
    a.outputSkipped === b.outputSkipped &&
    a.unorderedResizes === b.unorderedResizes &&
    a.canTakeInput === b.canTakeInput &&
    a.canReattach === b.canReattach &&
    a.canRetry === b.canRetry
  );
}

/** Runs the machine's effects against a terminal stream and an xterm adapter. */
export class TerminalController {
  private readonly machine: AttachmentMachine;
  private readonly listeners = new Set<() => void>();
  private readonly timers = new Map<TimerName, ReturnType<typeof setTimeout>>();
  private readonly inFlight = new Set<Promise<void>>();
  private readonly inputs: MachineInput[] = [];
  private readonly early: TerminalStreamEvent[] = [];
  private view: PanelView;
  private stream: TerminalStream | null = null;
  private host: HTMLElement | null = null;
  private adapter: XtermAdapter | null = null;
  private instanceToken = 0;
  private requestSeq = 0;
  private pendingSeq: number | null = null;
  private draining = false;
  private stopped = false;
  private opening = false;
  private attempt = 0;
  private stopping: Promise<void> | null = null;
  private onHidden: (() => void) | null = null;
  private look: TerminalLook;
  private pasteNotice: string | null = null;
  private pasteBusy = false;
  private pasteTimer: ReturnType<typeof setTimeout> | null = null;
  private readonly held: HeldInput[] = [];
  private controlVCheck: ReturnType<typeof setTimeout> | null = null;

  constructor(private readonly options: TerminalControllerOptions) {
    this.look = options.look ?? DEFAULT_LOOK.terminal;
    this.machine = new AttachmentMachine(
      options.termId,
      options.backendInstance ?? null,
      displayColours(this.look),
    );
    this.view = this.machine.view();
  }

  /** Never rejects: a refused stream becomes the `streamFailed` status, and `retryStream` reopens it. */
  async start(host: HTMLElement): Promise<void> {
    this.host = host;
    await this.open();
  }

  retryStream(): void {
    if (this.stopped || this.opening || this.stream !== null) return;
    this.dispatch({ kind: 'retryStream' });
    void this.open();
  }

  /**
   * Hides the panel, which detaches from the webview, then closes the panel stream once
   * the detach has finished and the final event's ack has been accepted or rejected.
   */
  stop(): Promise<void> {
    this.stopping ??= this.shutDown();
    return this.stopping;
  }

  setFocused(focused: boolean): void {
    this.input({ kind: 'focused', focused });
  }

  setVisible(visible: boolean): void {
    this.input({ kind: visible ? 'show' : 'hide' });
  }

  setContainerSize(width: number, height: number): void {
    this.input({ kind: 'containerSize', width, height });
  }

  /** Applies a new look to the live instance and resends the display facts. */
  setLook(look: TerminalLook): void {
    if (sameTerminalLook(this.look, look)) return;
    this.look = look;
    this.adapter?.applyLook(look);
    this.input({ kind: 'displayColours', colours: displayColours(look) });
  }

  takeInput(): void {
    this.input({ kind: 'takeInput' });
  }

  reattach(): void {
    this.input({ kind: 'reattach' });
  }

  subscribe(listener: () => void): () => void {
    this.listeners.add(listener);
    return () => {
      this.listeners.delete(listener);
    };
  }

  getView(): PanelView {
    return this.view;
  }

  getPasteNotice(): string | null {
    return this.pasteNotice;
  }

  /** Opens the panel stream. Callbacks and results of an older attempt are dropped. */
  private async open(): Promise<void> {
    this.attempt += 1;
    const attempt = this.attempt;
    this.opening = true;
    this.early.length = 0;
    try {
      const stream = await this.options.port.openStream(this.options.hostId, (event) => {
        if (attempt !== this.attempt) return;
        if (this.stream === null) this.early.push(event);
        else this.dispatch({ kind: 'event', event });
      });
      if (this.stopped) {
        await stream.close().catch(() => undefined);
        return;
      }
      this.stream = stream;
      for (const event of this.early.splice(0)) this.dispatch({ kind: 'event', event });
    } catch (cause) {
      this.attempt += 1;
      this.early.length = 0;
      if (!this.stopped) this.dispatch({ kind: 'streamFailed', message: errorText(cause) });
    } finally {
      this.opening = false;
    }
  }

  private async shutDown(): Promise<void> {
    this.stopped = true;
    this.dispatch({ kind: 'hide' });
    if (this.view.phase !== 'hidden') {
      await new Promise<void>((resolve) => {
        this.onHidden = resolve;
      });
    }
    await Promise.allSettled([...this.inFlight]);
    for (const timer of this.timers.values()) clearTimeout(timer);
    this.timers.clear();
    this.clearPasteTimer();
    this.held.length = 0;
    if (this.controlVCheck !== null) clearTimeout(this.controlVCheck);
    await this.stream?.close().catch(() => undefined);
  }

  /** UI input is ignored once the controller is stopping. */
  private input(input: MachineInput): void {
    if (!this.stopped) this.dispatch(input);
  }

  private dispatch(input: MachineInput): void {
    this.inputs.push(input);
    if (this.draining) return;
    this.draining = true;
    try {
      for (let next = this.inputs.shift(); next !== undefined; next = this.inputs.shift()) {
        if (next.kind === 'event' && !this.answersOutstandingRequest(next.event)) continue;
        for (const effect of this.machine.handle(next)) this.run(effect);
        this.refresh();
      }
    } finally {
      this.draining = false;
    }
  }

  /**
   * `attached`, `resumed`, `gap{request}` and `error{request}` answer an attach or resume. The
   * transport owns request ids, so the panel only checks that one is outstanding.
   */
  private answersOutstandingRequest(event: TerminalStreamEvent): boolean {
    if (
      event.type !== 'attached' &&
      event.type !== 'resumed' &&
      (event.type !== 'gap' || event.request === null) &&
      (event.type !== 'error' || event.request === null)
    ) {
      return true;
    }
    if (this.pendingSeq === null) return false;
    this.pendingSeq = null;
    return true;
  }

  private refresh(): void {
    const next = this.machine.view();
    if (!sameView(this.view, next)) {
      this.view = next;
      for (const listener of [...this.listeners]) listener();
    }
    if (next.phase === 'hidden' && this.onHidden !== null) {
      const resolve = this.onHidden;
      this.onHidden = null;
      resolve();
    }
  }

  private run(effect: MachineEffect): void {
    const stream = this.stream;
    switch (effect.kind) {
      case 'attach':
        return this.request(
          'attach',
          stream?.attach(effect.terminal, effect.options, effect.instance),
        );
      case 'resume':
        return this.request('resume', stream?.resume(effect.cursor, effect.instance));
      case 'detach':
        return this.send(stream?.detach(effect.attachment));
      case 'ack':
        return this.send(stream?.ack(effect.cursor));
      case 'input':
        return this.send(stream?.input(effect.attachment, effect.bytes));
      case 'automaticReply':
        return this.send(
          stream?.automaticReply(
            effect.attachment,
            effect.epoch,
            effect.ownershipGeneration,
            effect.bytes,
          ),
        );
      case 'resize':
        return this.send(
          stream?.resize(effect.attachment, effect.size, effect.ownershipGeneration),
        );
      case 'focus':
        return this.send(stream?.focus(effect.attachment));
      case 'setDisplay':
        return this.send(stream?.setDisplay(effect.attachment, effect.display));
      case 'requestOwnership':
        return this.send(stream?.requestOwnership(effect.attachment, effect.ifVacant));
      case 'createInstance':
        return this.createInstance(effect.size, effect.cursor);
      case 'disposeInstance':
        this.instanceToken += 1;
        this.adapter?.dispose();
        this.adapter = null;
        return;
      case 'write': {
        const token = this.instanceToken;
        this.adapter?.write(effect.bytes, () => {
          if (token === this.instanceToken) this.dispatch({ kind: 'applied', cursor: effect.cursor });
        });
        return;
      }
      case 'resizeInstance':
        this.adapter?.resize(effect.size);
        this.dispatch({ kind: 'applied', cursor: effect.cursor });
        return;
      case 'startTimer':
        this.startTimer(effect.timer, effect.ms);
        return;
      case 'cancelTimer':
        this.clearTimer(effect.timer);
        return;
    }
  }

  /**
   * Sends an attach or resume. Each one is numbered, and only the outstanding one's rejection
   * counts: a late rejection of an earlier request must not undo a newer attach.
   */
  private request(
    op: 'attach' | 'resume',
    result: Promise<void> | undefined,
  ): void {
    if (result === undefined) return;
    this.requestSeq += 1;
    const seq = this.requestSeq;
    this.pendingSeq = seq;
    result.catch((error: unknown) => {
      if (seq !== this.pendingSeq) return;
      this.dispatch({
        kind: 'sendFailed',
        op,
        notConnected: error instanceof Error && error.message === 'not connected',
      });
    });
  }

  /** Other commands' rejections are ignored; the connection event reports a drop. */
  private send(result: Promise<void> | undefined): void {
    if (result === undefined) return;
    const settled = result.then(
      () => undefined,
      () => undefined,
    );
    this.inFlight.add(settled);
    void settled.then(() => this.inFlight.delete(settled));
  }

  private createInstance(size: TerminalSize, cursor: Cursor): void {
    this.instanceToken += 1;
    const token = this.instanceToken;
    queueMicrotask(() => {
      if (token !== this.instanceToken || this.stopped || this.host === null) return;
      const hadFocus = this.adapter?.hasFocus() ?? false;
      this.adapter?.dispose();
      this.adapter = this.options.createAdapter(this.host, size, this.callbacks(token), this.look);
      if (hadFocus) this.adapter.focus();
      this.dispatch({ kind: 'applied', cursor });
    });
  }

  private callbacks(token: number): XtermCallbacks {
    const forward = (input: MachineInput): void => {
      if (token === this.instanceToken) this.input(input);
    };
    // What the user typed or pasted waits behind a Ctrl+V whose clipboard check is running, so
    // nothing overtakes the ^V or the image paste it becomes.
    const typed = (item: HeldInput): void => {
      if (token !== this.instanceToken || this.stopped) return;
      this.held.push(item);
      this.releaseHeld();
    };
    return {
      onInput: (bytes) => typed({ kind: 'input', token, input: { kind: 'userInput', bytes } }),
      onAutomaticReply: (bytes) => forward({ kind: 'automaticReply', bytes }),
      onFocusReport: (bytes) =>
        typed({ kind: 'input', token, input: { kind: 'focusReport', bytes } }),
      onFocus: () => forward({ kind: 'domFocus' }),
      onCellSize: (cell) => forward({ kind: 'cellSize', cell }),
      onImagePaste: (image) => typed({ kind: 'image', token, image }),
      onControlV: () => typed({ kind: 'controlV', token }),
    };
  }

  /**
   * Runs what was held, in order, up to the next Ctrl+V, whose clipboard check holds the rest.
   * What an older xterm instance sent is dropped, as its input would be.
   */
  private releaseHeld(): void {
    while (this.controlVCheck === null && !this.stopped) {
      const next = this.held.shift();
      if (next === undefined) return;
      if (next.token !== this.instanceToken) continue;
      if (next.kind === 'input') this.input(next.input);
      else if (next.kind === 'image') void this.pasteImage(next.image, next.token);
      else this.checkControlV(next.token);
    }
  }

  /**
   * Ctrl+V: the app reads the clipboard natively. An image and no text is pasted as a pasted image
   * is; anything else, a failed read or no answer within `CONTROL_V_CHECK_TIMEOUT_MS`, sends ^V.
   */
  private checkControlV(token: number): void {
    let settled = false;
    const finish = (read: ClipboardImageRead): void => {
      if (settled) return;
      settled = true;
      if (this.controlVCheck !== null) clearTimeout(this.controlVCheck);
      this.controlVCheck = null;
      if (!this.stopped && token === this.instanceToken) this.applyControlV(read, token);
      this.releaseHeld();
    };
    this.controlVCheck = setTimeout(() => finish(NO_CLIPBOARD_IMAGE), CONTROL_V_CHECK_TIMEOUT_MS);
    const reading = (async () => this.options.port.readClipboardImage())();
    reading.then(finish, () => finish(NO_CLIPBOARD_IMAGE));
  }

  private applyControlV(read: ClipboardImageRead, token: number): void {
    switch (read.kind) {
      case 'image':
        void this.pasteImage(new Blob([read.bytes], { type: read.type }), token);
        return;
      case 'tooLarge':
        void this.pasteImage(oversizeRefusal(read.size), token);
        return;
      case 'none':
        this.input({ kind: 'userInput', bytes: new Uint8Array([CONTROL_V]) });
        return;
    }
  }

  /**
   * One paste at a time. The path is typed through xterm only after the host has written the
   * file, and only into the attachment and the xterm instance the paste started on: a paste
   * whose attachment was lost, reattached or hidden meanwhile sends nothing, or types nothing.
   * A Ctrl+V image over the cap arrives already refused, so it gets the panel's checks first,
   * as a pasted one does, and then its size notice.
   */
  private async pasteImage(image: Blob | ImageRefusal, token: number): Promise<void> {
    if (this.stopped) return;
    if (this.pasteBusy) {
      this.showPasteNotice("Can't paste an image: another image is still being pasted.", true);
      return;
    }
    const target = this.machine.pasteTarget();
    if ('refused' in target) {
      this.showPasteNotice(
        target.refused === 'notAttached'
          ? "Can't paste an image: the terminal isn't attached."
          : "Can't paste an image: this panel doesn't have input. Take input first.",
        true,
      );
      return;
    }
    const stream = this.stream;
    if (stream === null) {
      this.showPasteNotice("Can't paste an image: the terminal isn't attached.", true);
      return;
    }
    const attachment = target.attachment;
    const stillCurrent = (): boolean =>
      token === this.instanceToken &&
      this.stream === stream &&
      this.machine.liveAttachment() === attachment;
    this.pasteBusy = true;
    this.showPasteNotice('Pasting image…', false);
    try {
      const prepared =
        'refused' in image
          ? image
          : await prepareImagePaste(
              image,
              this.options.convertImage ?? (() => Promise.reject(new Error('no converter'))),
            );
      if (this.stopped) return;
      if ('refused' in prepared) {
        this.showPasteNotice(prepared.refused, true);
        return;
      }
      if (!stillCurrent()) {
        this.showPasteNotice(PASTE_TARGET_CHANGED, true);
        return;
      }
      const path = await stream.pasteImage(attachment, prepared.format, prepared.bytes);
      if (this.stopped) return;
      if (!stillCurrent()) {
        this.showPasteNotice(PASTE_TARGET_CHANGED, true);
        return;
      }
      this.adapter?.paste(path);
      this.showPasteNotice(null, false);
    } catch (cause) {
      if (!this.stopped) {
        this.showPasteNotice(`Couldn't paste the image: ${errorText(cause)}`, true);
      }
    } finally {
      this.pasteBusy = false;
    }
  }

  private showPasteNotice(notice: string | null, clears: boolean): void {
    this.clearPasteTimer();
    this.pasteNotice = notice;
    if (clears && notice !== null) {
      this.pasteTimer = setTimeout(() => {
        this.pasteTimer = null;
        this.pasteNotice = null;
        this.notify();
      }, PASTE_NOTICE_MS);
    }
    this.notify();
  }

  private clearPasteTimer(): void {
    if (this.pasteTimer === null) return;
    clearTimeout(this.pasteTimer);
    this.pasteTimer = null;
  }

  private notify(): void {
    for (const listener of [...this.listeners]) listener();
  }

  private startTimer(timer: TimerName, ms: number): void {
    this.clearTimer(timer);
    this.timers.set(
      timer,
      setTimeout(() => {
        this.timers.delete(timer);
        this.dispatch({ kind: 'timer', timer });
      }, ms),
    );
  }

  private clearTimer(timer: TimerName): void {
    const pending = this.timers.get(timer);
    if (pending === undefined) return;
    clearTimeout(pending);
    this.timers.delete(timer);
  }
}
