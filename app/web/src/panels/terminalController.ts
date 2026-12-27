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
  type FencedReport,
  type MachineEffect,
  type MachineInput,
  type PanelView,
  type TimerName,
} from './attachmentMachine';
import type { FocusRequest } from './focusRequest';
import { terminalImageMemory, type ImageLease, type TerminalImageMemory } from './terminalImageMemory';

const focusEpochs = new WeakMap<Document, number>();

/** A modal taking the keyboard ends any terminal refocus deferred to a future window focus. */
export function fenceTerminalRefocus(document: Document): void {
  focusEpochs.set(document, (focusEpochs.get(document) ?? 0) + 1);
}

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
  /** Where inline images outlive an xterm instance; defaults to the app's own. */
  imageMemory?: TerminalImageMemory;
}

/** The byte Ctrl+V sends when it pastes no image. */
const CONTROL_V = 0x16;

const NO_CLIPBOARD_IMAGE: ClipboardImageRead = { kind: 'none' };

/** What the user typed or pasted into the current xterm instance: held behind a Ctrl+V's check. */
type TypedInput =
  | { kind: 'input'; input: MachineInput }
  | { kind: 'image'; image: Blob }
  | { kind: 'controlV'; repeat: boolean };

/**
 * One Ctrl+V's clipboard check, for one xterm instance. While it is the controller's current check,
 * what that instance sends waits behind it. Its own identity, so an answer for a check that timed
 * out or was retired can't release a later one.
 */
interface ControlVCheck {
  readonly token: number;
  readonly timer: ReturnType<typeof setTimeout>;
}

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
    a.held === b.held &&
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
  /** The live instance's use of the terminal's remembered images. */
  private images: ImageLease | null = null;
  /** The backend instance the last connection named; null when it named none. */
  private served: string | null = null;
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
  /** What waits behind `check`, in order. Empty whenever `check` is null. */
  private readonly held: TypedInput[] = [];
  private check: ControlVCheck | null = null;
  /** A native clipboard read is unanswered; there is never more than one. */
  private clipboardReading = false;
  /** What the last answered Ctrl+V did, which its key repeats do too. */
  private lastControlV: 'controlV' | 'image' = 'controlV';
  /** Removes the window focus listener of a re-focus that waits for the window. */
  private pendingRefocus: (() => void) | null = null;
  /** A user action's request for the focus, waiting for an instance (#295). */
  private focusRequest: FocusRequest | null = null;
  /** How many attaches this panel has sent. */
  private attaches = 0;
  /** The attach a waiting focus request is for: the one in flight when it came, else the next one. */
  private focusAttach = 0;
  /**
   * The request whose choice the machine holds to take input at its attach's first `ownership`
   * (#311). It outlives the focus claim, which may come first, and is checked again as each
   * `ownership` arrives.
   */
  private selectRequest: FocusRequest | null = null;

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

  /**
   * A user action asked for the keyboard focus here (#295). The live instance takes it at once.
   * With none yet, it waits for one attach: the one in flight, else the next one the panel sends.
   * That attach's first instance takes it, once, as it is created; any other attach drops it (see
   * `run`). A panel that is stopped, ended with no instance, or whose open stream says
   * the host isn't connected takes none, so no later reattach or reconnect does: an instance kept
   * through a drop would carry DOM focus into the reconnect's instance (see `refocus`). A newer request
   * replaces an older one, which is cancelled.
   *
   * The same choice takes input (#311) for the same attach, at its first `ownership`, if another
   * viewer has it then, while the request still stands or took the focus. A live instance's choice
   * takes input only once it has taken the focus.
   *
   * A request that takes no input (#289) waits to learn who owns the terminal (see
   * `focusIfOwned`), and ends the earlier choice this panel holds.
   */
  requestFocus(request: FocusRequest): void {
    if (this.focusRequest !== request) this.focusRequest?.cancel();
    const { phase, connected } = this.view;
    if (this.focusBlocked() || this.stopped || (this.stream !== null && !connected) || (this.adapter === null && phase === 'ended')) {
      this.focusRequest = null;
      this.dropSelection();
      request.cancel();
      return;
    }
    this.focusRequest = request;
    if (!request.takesInput) {
      this.dropSelection();
      if (phase === 'ended') {
        this.abandonFocusRequest();
        return;
      }
      const attached = phase === 'attaching' || phase === 'live' || phase === 'resuming';
      this.focusAttach = attached ? this.attaches : this.attaches + 1;
      this.focusIfOwned();
      return;
    }
    if (this.adapter !== null) {
      this.dropSelection();
      if (this.takeRequestedFocus()) this.selectInput(request);
      return;
    }
    const inFlight = phase === 'attaching' || phase === 'live' || phase === 'resuming';
    this.focusAttach = inFlight ? this.attaches : this.attaches + 1;
    this.selectInput(request);
  }

  /**
   * Withdraws a request this panel holds or held: its panel no longer shows the terminal it was
   * for. Its choice takes no input.
   */
  dropFocusRequest(request: FocusRequest): void {
    if (this.focusRequest === request) this.focusRequest = null;
    if (this.selectRequest === request) this.dropSelection();
    request.cancel();
  }

  /**
   * The panel is no longer handed `request`. One that took the focus here completed, and the App
   * stops handing it on for that reason alone, so its choice still takes input at its attach's
   * first `ownership` (#311); that choice still ends with the attach, a hide, a stop or a newer
   * request. Any other request is withdrawn (`dropFocusRequest`).
   */
  releaseFocusRequest(request: FocusRequest): void {
    if (request.tookFocus) {
      if (this.focusRequest === request) this.focusRequest = null;
      return;
    }
    this.dropFocusRequest(request);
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
    this.retireControlV();
    this.cancelRefocus();
    this.abandonFocusRequest();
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
        if (next.kind === 'event' && next.event.type === 'ownership') this.checkSelection();
        if (next.kind === 'event' && next.event.type === 'connection' && next.event.connected) {
          this.served = next.event.instance;
          if (this.served !== null) this.imageMemory().serves(this.options.hostId, this.served);
        }
        for (const effect of this.machine.handle(next)) this.run(effect);
        this.refresh();
        this.keepFocusRequest(next);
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
        // An attach after the one a waiting request is for retires that one, even when the
        // machine attaches again in the same step (a gap before the first `started`).
        this.attaches += 1;
        if (this.attaches > this.focusAttach) this.abandonFocusRequest();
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
        this.retireControlV();
        this.cancelRefocus();
        this.adapter?.dispose();
        this.adapter = null;
        this.swapImages(null);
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
    this.retireControlV();
    this.cancelRefocus();
    const token = this.instanceToken;
    const epoch = focusEpochs.get(document);
    queueMicrotask(() => {
      if (token !== this.instanceToken || this.stopped || this.host === null) return;
      const hadFocus = this.adapter?.hasFocus() ?? false;
      this.adapter?.dispose();
      this.swapImages(this.openImages());
      this.adapter = this.options.createAdapter(
        this.host,
        size,
        this.callbacks(token),
        this.look,
        this.images?.images,
      );
      if (hadFocus && !this.focusBlocked() && epoch === focusEpochs.get(document)) this.refocus(token, epoch);
      if (this.focusRequest?.takesInput === false) this.focusIfOwned();
      else this.takeRequestedFocus();
      this.dispatch({ kind: 'applied', cursor });
    });
  }

  private imageMemory(): TerminalImageMemory {
    return this.options.imageMemory ?? terminalImageMemory;
  }

  /**
   * The terminal's remembered images. A terminal ID means nothing without its backend instance, so
   * with none named there are none, and the xterm instance keeps its own.
   */
  private openImages(): ImageLease | null {
    const instance = this.options.backendInstance ?? this.served;
    if (instance === null) return null;
    return this.imageMemory().open(this.options.hostId, instance, this.options.termId);
  }

  /** The next lease is open before the last one closes, so a replaced instance's images stay. */
  private swapImages(next: ImageLease | null): void {
    const last = this.images;
    this.images = next;
    const kind = this.view.status?.kind;
    last?.close(kind === 'exited' || kind === 'gone');
  }

  /**
   * The instance that had DOM focus was replaced. DOM focus sends `focus`, which makes this
   * viewer herdr-core's active one and takes the PTY size, so the new instance takes the focus
   * at once only while the window has it. Otherwise it waits for the window to get the focus
   * back, as the old instance would have, and takes it then if nothing else has it.
   */
  private focusBlocked(): boolean {
    return this.host?.closest('[inert]') != null;
  }

  private refocus(token: number, epoch: number | undefined): void {
    if (this.focusBlocked()) return;
    if (document.hasFocus()) {
      this.adapter?.focus();
      return;
    }
    const onWindowFocus = (): void => {
      this.cancelRefocus();
      if (token !== this.instanceToken || this.stopped || this.focusBlocked() || epoch !== focusEpochs.get(document)) return;
      const active = document.activeElement;
      if (active === null || active === document.body) this.adapter?.focus();
    };
    window.addEventListener('focus', onWindowFocus);
    this.pendingRefocus = () => window.removeEventListener('focus', onWindowFocus);
  }

  private cancelRefocus(): void {
    this.pendingRefocus?.();
    this.pendingRefocus = null;
  }

  /**
   * The instance takes a requested focus if the request may still take it (see `FocusRequest`).
   * The request ends either way. DOM focus sends `focus`, which makes this viewer herdr-core's
   * active one and takes the PTY size: right after the user's own action.
   */
  private takeRequestedFocus(): boolean {
    const request = this.focusRequest;
    if (request === null) return false;
    this.focusRequest = null;
    if (this.adapter !== null && this.host !== null && !this.focusBlocked() && request.claim(this.host)) {
      this.adapter.focus();
      return true;
    }
    request.cancel();
    if (this.selectRequest === request) this.dropSelection();
    return false;
  }

  /**
   * For a request that takes no input: the instance takes the focus once this viewer owns the
   * terminal, and the request ends when another viewer does. DOM focus on another viewer's
   * terminal would take it. With no owner yet it waits, for the focused tile's conditional claim.
   */
  private focusIfOwned(): void {
    if (this.focusRequest === null || this.focusRequest.takesInput) return;
    if (this.view.ownership === 'other') this.abandonFocusRequest();
    else if (this.view.ownership === 'self' && this.adapter !== null) this.takeRequestedFocus();
  }

  /** The machine holds the user's choice to take input at its attach's first `ownership` (#311). */
  private selectInput(request: FocusRequest): void {
    this.selectRequest = request;
    this.dispatch({ kind: 'selectInput' });
  }

  private dropSelection(): void {
    if (this.selectRequest === null) return;
    this.selectRequest = null;
    this.dispatch({ kind: 'dropSelectInput' });
  }

  /**
   * Before an `ownership` reaches the machine, a choice whose request has since lapsed, or no
   * longer stands by the newest events, is withdrawn: the user may have moved on.
   */
  private checkSelection(): void {
    const request = this.selectRequest;
    if (request === null || request.chosen) return;
    this.selectRequest = null;
    for (const effect of this.machine.handle({ kind: 'dropSelectInput' })) this.run(effect);
  }

  /**
   * A request waits only for the attach it was made for: another attach drops it (see `run`), and
   * so do the stream saying the host isn't connected (or serves another backend instance), a
   * stream that couldn't open, an attachment that ended, or the panel hiding. So an automatic
   * reattach, a reconnect, a Retry, a Reattach or a later show never takes the focus.
   */
  private keepFocusRequest(input: MachineInput): void {
    if (this.focusRequest === null) return;
    const dropped = input.kind === 'event' && input.event.type === 'connection' && !this.view.connected;
    if (dropped || input.kind === 'streamFailed' || input.kind === 'hide' || this.view.phase === 'ended') {
      this.abandonFocusRequest();
      return;
    }
    this.focusIfOwned();
  }

  private abandonFocusRequest(): void {
    const request = this.focusRequest;
    this.focusRequest = null;
    if (request !== null && this.selectRequest === request) this.dropSelection();
    request?.cancel();
  }

  private callbacks(token: number): XtermCallbacks {
    const forward = (input: MachineInput): void => {
      if (token === this.instanceToken) this.input(input);
    };
    // What the user typed or pasted waits behind a Ctrl+V whose clipboard check is running, so
    // nothing overtakes the ^V or the image paste it becomes.
    const typed = (item: TypedInput): void => {
      if (token !== this.instanceToken || this.stopped) return;
      if (this.check !== null) this.held.push(item);
      else this.runTyped(item, token);
    };
    // A focus or motion report is fenced when xterm makes it, not when it leaves: one the panel
    // may not send then is dropped at once, and one held behind a check goes only under the
    // attachment, epoch and ownership generation it was made under.
    const fenced = (report: FencedReport, bytes: Uint8Array): void => {
      if (token !== this.instanceToken || this.stopped) return;
      const fence = this.machine.replyFence(report);
      if (fence !== null) typed({ kind: 'input', input: { kind: 'fencedReply', fence, bytes } });
    };
    return {
      onInput: (bytes) => typed({ kind: 'input', input: { kind: 'userInput', bytes } }),
      onAutomaticReply: (bytes) => forward({ kind: 'automaticReply', bytes }),
      onFocusReport: (bytes) => fenced('focusReport', bytes),
      onMouseMotion: (bytes) => fenced('mouseMotion', bytes),
      onFocus: () => forward({ kind: 'domFocus' }),
      onCellSize: (cell) => forward({ kind: 'cellSize', cell }),
      onImagePaste: (image) => typed({ kind: 'image', image }),
      onControlV: (repeat) => typed({ kind: 'controlV', repeat }),
    };
  }

  private runTyped(item: TypedInput, token: number): void {
    switch (item.kind) {
      case 'input':
        this.input(item.input);
        return;
      case 'image':
        void this.pasteImage(item.image, token);
        return;
      case 'controlV':
        this.controlV(item.repeat, token);
        return;
    }
  }

  /**
   * A Ctrl+V with no check running. A key repeat never reads the clipboard: it does what the press
   * it repeats did. A press while an earlier native read is still unanswered sends ^V at once, so
   * there is never more than one read. Otherwise the press starts a check.
   */
  private controlV(repeat: boolean, token: number): void {
    if (repeat) {
      if (this.lastControlV === 'controlV') this.sendControlV();
      return;
    }
    if (this.clipboardReading) {
      this.lastControlV = 'controlV';
      this.sendControlV();
      return;
    }
    this.startCheck(token);
  }

  /**
   * The app reads the clipboard natively. What the instance sends meanwhile waits, at most
   * `CONTROL_V_CHECK_TIMEOUT_MS` from the press, since nothing held starts another check.
   */
  private startCheck(token: number): void {
    const check: ControlVCheck = {
      token,
      timer: setTimeout(() => this.answerCheck(check, NO_CLIPBOARD_IMAGE), CONTROL_V_CHECK_TIMEOUT_MS),
    };
    this.check = check;
    this.clipboardReading = true;
    const reading = (async () => this.options.port.readClipboardImage())();
    reading
      .then(
        (read) => this.answerCheck(check, read),
        () => this.answerCheck(check, NO_CLIPBOARD_IMAGE),
      )
      .finally(() => {
        this.clipboardReading = false;
      });
  }

  /**
   * An image and no text is pasted as a pasted image is; anything else, a failed read or no answer
   * in time sends ^V. Every Ctrl+V held behind the check takes the same answer: with no image each
   * sends its ^V in its place, and with an image only the first pastes it. Then what was held goes
   * on, in order. An answer for a check that is no longer current is dropped.
   */
  private answerCheck(check: ControlVCheck, read: ClipboardImageRead): void {
    if (this.check !== check) return;
    clearTimeout(check.timer);
    this.check = null;
    const held = this.held.splice(0);
    if (this.stopped || check.token !== this.instanceToken) return;
    this.lastControlV = read.kind === 'none' ? 'controlV' : 'image';
    this.applyControlV(read, check.token);
    for (const item of held) {
      if (item.kind !== 'controlV') this.runTyped(item, check.token);
      else if (this.lastControlV === 'controlV') this.sendControlV();
    }
  }

  /** The instance ended or the panel stopped: its check and what it held go, unanswered. */
  private retireControlV(): void {
    if (this.check !== null) clearTimeout(this.check.timer);
    this.check = null;
    this.held.length = 0;
    this.lastControlV = 'controlV';
  }

  private sendControlV(): void {
    this.input({ kind: 'userInput', bytes: new Uint8Array([CONTROL_V]) });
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
        this.sendControlV();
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
