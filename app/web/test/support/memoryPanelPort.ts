import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import type { DetailActivation, PanelPort, Unsubscribe } from '../../src/ipc/port';
import type { DecimalU64, HostId } from '../../src/model/ids';
import type { JsonObject } from '../../src/model/records';
import {
  type DetailScope,
  type DetailEvent,
  type DetailSource,
  type RelatedDetailSource,
  type RelatedSelectionMutation,
  type DetailView,
  type ExecutionManifest,
  type PageOutcome,
  type PanelContent,
  type PanelEmitOutcome,
  type PanelEmitRequest,
  type PanelRefreshOutcome,
  type PanelRefreshRequest,
  PanelRequestError,
  PanelFetchQueue,
  type PanelResultContent,
  type PanelsChanged,
  type PanelsEvent,
  type FileBase,
  type SnippetResult,
  type WorktreeCount,
  type WorktreeList,
  type ProjectFiles,
  type RenderReport,
  type ScalarValue,
  type SpacePlugins,
  type SelectionMutation,
  type SelectionReply,
} from '../../src/model/panels';
import type { NewPanelDraft, NewPanelRequest, StoredThreadEntry, ThreadAction } from '../../src/model/panelThreads';
import type { ActionSession } from '../../src/model/terminalActions';

type Listener = (event: PanelsEvent) => void;

export interface RawSend {
  hostId: HostId;
  space: string;
  panel: string;
  resolve: (content: PanelContent) => void;
  reject: (error: PanelRequestError) => void;
}

/** One `get_panel_result` send, left unanswered until the test settles it. */
export interface ResultSend {
  hostId: HostId;
  space: string;
  panel: string;
  resultId: DecimalU64;
  resolve: (content: PanelResultContent) => void;
  reject: (error: PanelRequestError) => void;
}

/** One `request_page` call, left unanswered until the test settles it. */
export interface PageRequestSend {
  hostId: HostId;
  space: string;
  panel: string;
  cursor: string;
  resolve: (outcome: PageOutcome) => void;
  reject: (error: PanelRequestError) => void;
}

export interface PanelRefreshSend extends PanelRefreshRequest {
  signal: AbortSignal;
  resolve: (outcome: PanelRefreshOutcome) => void;
  reject: (error: PanelRequestError) => void;
}

export interface PanelEmitSend extends PanelEmitRequest {
  signal: AbortSignal;
  isLive(): boolean;
  resolve: (outcome: PanelEmitOutcome) => void;
  reject: (error: PanelRequestError) => void;
}

/** One `get_kind` call, left unanswered until the test settles it. */
export interface KindSend {
  hostId: HostId;
  hash: string;
  signal?: AbortSignal;
  resolve: (definition: JsonObject) => void;
  reject: (error: PanelRequestError) => void;
}

/** One `get_execution_manifest` call, left unanswered until the test settles it. */
export interface ManifestSend {
  hostId: HostId;
  space: string;
  panel: string;
  resolve: (manifest: ExecutionManifest) => void;
  reject: (error: PanelRequestError) => void;
}

/** One `close_panel`, `pin_panel`, `reopen_panel` or `approve_panel` call, left unanswered until the test settles it. */
export interface PanelAction {
  kind: 'close' | 'pin' | 'reopen' | 'approve';
  hostId: HostId;
  space: string;
  panel: string;
  /** The revision a close carried. */
  revision?: DecimalU64;
  /** The tile a reopen named; null when it named none. */
  tile?: string | null;
  /** The hash an approval named. */
  manifestHash?: string;
  resolve: () => void;
  reject: (error: PanelRequestError) => void;
}

/** One `create_and_place` call, left unanswered until the test settles it. */
export interface CreateSend {
  hostId: HostId;
  space: string;
  plugin: string;
  params: Readonly<Record<string, ScalarValue>>;
  title: string | null;
  tile: string | null;
  /** Answers with the new panel's ID. */
  resolve: (panel: string) => void;
  reject: (error: PanelRequestError) => void;
}

/** One `open_file` call, left unanswered until the test settles it. */
export interface OpenSend {
  hostId: HostId;
  space: string;
  path: string;
  tile: string | null;
  /** Answers with the panel's ID. */
  resolve: (panel: string) => void;
  reject: (error: PanelRequestError) => void;
}

/** One `list_files` call, left unanswered until the test settles it. */
export interface ListSend {
  hostId: HostId;
  space: string;
  resolve: (files: ProjectFiles) => void;
  reject: (error: PanelRequestError) => void;
}

export interface SnippetSend {
  hostId: HostId;
  space: string;
  panel: string;
  url: string;
  resolve: (result: SnippetResult) => void;
  reject: (cause: unknown) => void;
}

/** One call about worktrees, left unanswered until the test settles it. */
export interface WorktreeSend<T> {
  hostId: HostId;
  space: string;
  panel: string;
  path: string | null;
  resolve: (result: T) => void;
  reject: (cause: unknown) => void;
}

/** One `get_file_base` call, left unanswered until the test settles it. */
export interface BaseSend {
  hostId: HostId;
  space: string;
  panel: string;
  known: string | null;
  signal: AbortSignal;
  resolve: (found: FileBase) => void;
  reject: (error: PanelRequestError) => void;
}

/** One `save_setting` call, left unanswered until the test settles it. */
export interface SaveSend {
  hostId: HostId;
  space: string;
  key: string;
  value: ScalarValue;
  expected: ScalarValue | null;
  resolve: (saved: { approved: boolean }) => void;
  reject: (error: PanelRequestError) => void;
}

export interface ThreadRequestSend {
  hostId: HostId;
  request: NewPanelRequest;
  expected: ActionSession;
  resolve: (id: DecimalU64, differs?: boolean) => void;
  reject: (error: Error) => void;
}

export interface ThreadDraftSend {
  hostId: HostId;
  draft: NewPanelDraft;
  expected: ActionSession;
  /** `differs` answers that it had been sent already with other words. */
  resolve: (id: DecimalU64, differs?: boolean) => void;
  reject: (error: Error) => void;
}

export interface ThreadActionSend {
  hostId: HostId;
  space: string;
  panel: string;
  action: ThreadAction;
  expected: ActionSession;
  resolve: () => void;
  reject: (error: Error) => void;
}

/** A panel port over a real PanelFetchQueue, with a raw `get_panel` send the test can answer. */
export class MemoryPanelPort implements PanelPort {
  beginDetail?: PanelPort['beginDetail'];
  nativeSession = '1' as DecimalU64;
  watchRequest: DecimalU64 | null = '1' as DecimalU64;

  /**
   * The watch the next list answers, or null when that one is pushed. The daemon answers a watch
   * once, with a list and then its threads: the app drops a second later those that don't come.
   */
  takeWatchRequest(): DecimalU64 | null {
    const request = this.watchRequest;
    this.watchRequest = null;
    return request;
  }
  readonly selections: SelectionMutation[] = [];
  onSelection: ((mutation: SelectionMutation) => void) | null = null;
  selectionError: Error | null = null;

  readonly threadRequests: ThreadRequestSend[] = [];
  readonly threadDrafts: ThreadDraftSend[] = [];
  readonly threadActions: ThreadActionSend[] = [];

  savePanelDraft(hostId: HostId, draft: NewPanelDraft, expected: ActionSession): Promise<StoredThreadEntry> {
    return new Promise((done, reject) => {
      const resolve = (id: DecimalU64, differs = false) => done({ id, differs });
      this.threadDrafts.push({ hostId, draft, expected, resolve, reject });
    });
  }

  sendPanelRequest(hostId: HostId, request: NewPanelRequest, expected: ActionSession): Promise<StoredThreadEntry> {
    return new Promise((done, reject) => {
      const resolve = (id: DecimalU64, differs = false) => done({ id, differs });
      this.threadRequests.push({ hostId, request, expected, resolve, reject });
    });
  }

  actOnPanelThread(
    hostId: HostId,
    space: string,
    panel: string,
    action: ThreadAction,
    expected: ActionSession,
  ): Promise<void> {
    return new Promise((resolve, reject) => {
      this.threadActions.push({ hostId, space, panel, action, expected, resolve, reject });
    });
  }

  setSelection(mutation: SelectionMutation): Promise<DecimalU64> {
    this.selections.push(mutation);
    this.onSelection?.(mutation);
    return this.selectionError === null ? Promise.resolve(String(this.selections.length) as DecimalU64)
      : Promise.reject(this.selectionError);
  }
  readonly sends: RawSend[] = [];
  readonly resultSends: ResultSend[] = [];
  readonly kindSends: KindSend[] = [];
  readonly pageRequests: PageRequestSend[] = [];
  readonly refreshRequests: PanelRefreshSend[] = [];
  readonly emitRequests: PanelEmitSend[] = [];
  readonly manifestSends: ManifestSend[] = [];
  readonly actions: PanelAction[] = [];
  readonly creates: CreateSend[] = [];
  readonly opens: OpenSend[] = [];
  readonly lists: ListSend[] = [];
  readonly bases: BaseSend[] = [];
  readonly snippets: SnippetSend[] = [];
  readonly worktreeLists: WorktreeSend<WorktreeList>[] = [];
  readonly worktreeCounts: (WorktreeSend<WorktreeCount> & { files: boolean })[] = [];
  readonly worktreeChoices: WorktreeSend<void>[] = [];
  /** Answers every `fetchFileBase` at once. */
  autoBase: (() => FileBase) | null = null;
  readonly saves: SaveSend[] = [];
  readonly reports: { hostId: HostId; report: RenderReport }[] = [];
  reportResult = true;
  /** When set, `onPanelsEvent` registers its listener only once this resolves, as Tauri's async `listen` does. */
  listenGate: Promise<void> | null = null;
  /** The daemon drops a connection with more unflushed panel replies than this. */
  daemonLimit = 16;
  tripped = false;
  outstanding = 0;
  maxOutstanding = 0;
  private readonly listeners = new Set<Listener>();
  private readonly queue: PanelFetchQueue;
  private readonly resultQueue: PanelFetchQueue<PanelResultContent, DecimalU64>;
  private answers: ((panel: string) => PanelContent | undefined) | null = null;

  constructor(limit?: number) {
    this.queue = new PanelFetchQueue((hostId, space, panel) => this.rawSend(hostId, space, panel), limit, true);
    this.resultQueue = new PanelFetchQueue<PanelResultContent, DecimalU64>(
      (hostId, space, panel, resultId) =>
        new Promise<PanelResultContent>((resolve, reject) => {
          this.resultSends.push({ hostId, space, panel, resultId, resolve, reject });
        }),
      4,
    );
  }

  autoAnswer(answers: Record<string, PanelContent> | ((panel: string) => PanelContent | undefined)): void {
    this.answers = typeof answers === 'function' ? answers : (panel) => answers[panel];
  }

  onPanelsEvent(listener: Listener): Promise<Unsubscribe> {
    const register = (): Unsubscribe => {
      this.listeners.add(listener);
      return () => {
        this.listeners.delete(listener);
      };
    };
    return this.listenGate === null ? Promise.resolve(register()) : this.listenGate.then(register);
  }

  fetchPanel(
    hostId: HostId,
    space: string,
    panel: string,
    urgent: boolean,
    signal?: AbortSignal,
  ): Promise<PanelContent> {
    return this.queue.fetch(hostId, space, panel, urgent, undefined, signal);
  }

  fetchResult(
    hostId: HostId,
    space: string,
    panel: string,
    resultId: DecimalU64,
    urgent: boolean,
  ): Promise<PanelResultContent> {
    return this.resultQueue.fetch(hostId, space, panel, urgent, resultId);
  }

  fetchExecutionManifest(hostId: HostId, space: string, panel: string): Promise<ExecutionManifest> {
    return new Promise<ExecutionManifest>((resolve, reject) => {
      this.manifestSends.push({ hostId, space, panel, resolve, reject });
    });
  }

  requestPage(hostId: HostId, space: string, panel: string, cursor: string): Promise<PageOutcome> {
    return new Promise<PageOutcome>((resolve, reject) => {
      this.pageRequests.push({ hostId, space, panel, cursor, resolve, reject });
    });
  }

  requestPanelRefresh(
    request: PanelRefreshRequest, signal: AbortSignal, isLive?: () => boolean,
  ): Promise<PanelRefreshOutcome> {
    return new Promise<PanelRefreshOutcome>((resolve, reject) => {
      const abort = () => reject(new PanelRequestError(null, 'The panel refresh was cancelled.'));
      if (signal.aborted || isLive?.() === false) return abort();
      signal.addEventListener('abort', abort, { once: true });
      this.refreshRequests.push({
        ...request,
        signal,
        resolve(outcome) {
          signal.removeEventListener('abort', abort);
          resolve(outcome);
        },
        reject(error) {
          signal.removeEventListener('abort', abort);
          reject(error);
        },
      });
    });
  }

  emitPanelEvent(request: PanelEmitRequest, signal: AbortSignal, isLive: () => boolean): Promise<PanelEmitOutcome> {
    return new Promise((resolve, reject) => {
      const abort = () => reject(new PanelRequestError(null, 'The panel event emit was cancelled.'));
      if (signal.aborted || !isLive()) return abort();
      signal.addEventListener('abort', abort, { once: true });
      this.emitRequests.push({
        ...request, signal, isLive,
        resolve(outcome) {
          signal.removeEventListener('abort', abort);
          resolve(outcome);
        },
        reject(error) {
          signal.removeEventListener('abort', abort);
          reject(error);
        },
      });
    });
  }

  fetchKind(hostId: HostId, hash: string, signal?: AbortSignal): Promise<JsonObject> {
    return new Promise<JsonObject>((resolve, reject) => {
      this.kindSends.push({ hostId, hash, resolve, reject, ...(signal === undefined ? {} : { signal }) });
    });
  }

  approvePanel(hostId: HostId, space: string, panel: string, manifestHash: string): Promise<void> {
    return this.act({ kind: 'approve', hostId, space, panel, manifestHash });
  }

  closePanel(hostId: HostId, space: string, panel: string, revision: DecimalU64): Promise<void> {
    return this.act({ kind: 'close', hostId, space, panel, revision });
  }

  pinPanel(hostId: HostId, space: string, panel: string): Promise<void> {
    return this.act({ kind: 'pin', hostId, space, panel });
  }

  reopenPanel(hostId: HostId, space: string, panel: string, tile: string | null): Promise<void> {
    return this.act({ kind: 'reopen', hostId, space, panel, tile });
  }

  createAndPlace(
    hostId: HostId,
    space: string,
    plugin: string,
    params: Readonly<Record<string, ScalarValue>>,
    title: string | null,
    tile: string | null,
  ): Promise<string> {
    return new Promise<string>((resolve, reject) => {
      this.creates.push({ hostId, space, plugin, params, title, tile, resolve, reject });
    });
  }

  openFile(hostId: HostId, space: string, path: string, tile: string | null): Promise<string> {
    return new Promise<string>((resolve, reject) => {
      this.opens.push({ hostId, space, path, tile, resolve, reject });
    });
  }

  listFiles(hostId: HostId, space: string): Promise<ProjectFiles> {
    return new Promise<ProjectFiles>((resolve, reject) => {
      this.lists.push({ hostId, space, resolve, reject });
    });
  }

  fetchFileBase(
    hostId: HostId, space: string, panel: string, known: string | null, signal: AbortSignal,
  ): Promise<FileBase> {
    return new Promise<FileBase>((resolve, reject) => {
      this.bases.push({ hostId, space, panel, known, signal, resolve, reject });
      if (this.autoBase !== null) resolve(this.autoBase());
    });
  }

  fetchSnippet(hostId: HostId, space: string, panel: string, url: string): Promise<SnippetResult> {
    return new Promise<SnippetResult>((resolve, reject) => {
      this.snippets.push({ hostId, space, panel, url, resolve, reject });
    });
  }

  listWorktrees(hostId: HostId, space: string): Promise<WorktreeList> {
    return new Promise((resolve, reject) => {
      this.worktreeLists.push({ hostId, space, panel: '', path: null, resolve, reject });
    });
  }

  countWorktree(hostId: HostId, space: string, panel: string, path: string | null, files: boolean): Promise<WorktreeCount> {
    return new Promise((resolve, reject) => {
      this.worktreeCounts.push({ hostId, space, panel, path, files, resolve, reject });
    });
  }

  chooseWorktree(hostId: HostId, space: string, panel: string, path: string | null): Promise<void> {
    return new Promise((resolve, reject) => {
      this.worktreeChoices.push({ hostId, space, panel, path, resolve, reject });
    });
  }

  saveSetting(
    hostId: HostId,
    space: string,
    key: string,
    value: ScalarValue,
    expected: ScalarValue | null,
  ): Promise<{ approved: boolean }> {
    return new Promise<{ approved: boolean }>((resolve, reject) => {
      this.saves.push({ hostId, space, key, value, expected, resolve, reject });
    });
  }

  /** Delivers a space's plugin listing to the listeners, as the host's `space_plugins` push does. */
  emitSpacePlugins(hostId: HostId, plugins: SpacePlugins, request: DecimalU64 | null = null): void {
    this.emit({ kind: 'space_plugins', hostId, request, plugins });
  }

  /** Delivers records a stream appended to a panel's result, as the host's `append` push does. */
  emitAppend(
    hostId: HostId,
    space: string,
    panel: string,
    resultId: DecimalU64,
    fromSeq: DecimalU64,
    records: JsonObject[],
    linesDropped: DecimalU64 = '0' as DecimalU64,
  ): void {
    this.emit({ kind: 'append', nativeSession: this.nativeSession, hostId, space, panel, resultId, fromSeq, records, linesDropped });
  }

  reportRender(hostId: HostId, report: RenderReport): Promise<boolean> {
    this.reports.push({ hostId, report });
    return Promise.resolve(this.reportResult);
  }

  emit(event: PanelsEvent): void {
    if (event.kind === 'disconnected') {
      this.nativeSession = (BigInt(event.nativeSession) + 1n).toString() as DecimalU64;
      this.queue.disconnected(event.hostId as HostId);
      this.resultQueue.disconnected(event.hostId as HostId);
      for (const send of this.resultSends.filter((s) => s.hostId === event.hostId)) {
        send.reject(new PanelRequestError(null, 'The host disconnected.'));
      }
      for (const send of this.pageRequests.filter((s) => s.hostId === event.hostId)) {
        send.reject(new PanelRequestError(null, 'The host disconnected.'));
      }
      for (const send of this.refreshRequests) {
        if (send.hostId === event.hostId && send.nativeSession === event.nativeSession) {
          send.reject(new PanelRequestError(null, 'The host disconnected.'));
        }
      }
      for (const send of this.kindSends.filter((s) => s.hostId === event.hostId)) {
        send.reject(new PanelRequestError(null, 'The host disconnected.'));
      }
      for (const send of this.sends.filter((s) => s.hostId === event.hostId)) {
        send.reject(new PanelRequestError(null, 'The host disconnected.'));
      }
    }
    for (const listener of [...this.listeners]) listener(event);
  }

  listenerCount(): number {
    return this.listeners.size;
  }

  private act(
    call: Pick<PanelAction, 'kind' | 'hostId' | 'space' | 'panel' | 'revision' | 'tile' | 'manifestHash'>,
  ): Promise<void> {
    return new Promise<void>((resolve, reject) => {
      this.actions.push({ ...call, resolve, reject });
    });
  }

  private rawSend(hostId: HostId, space: string, panel: string): Promise<PanelContent> {
    return new Promise<PanelContent>((resolve, reject) => {
      let settled = false;
      const settle = (): boolean => {
        if (settled) return false;
        settled = true;
        this.outstanding -= 1;
        return true;
      };
      const send: RawSend = {
        hostId,
        space,
        panel,
        resolve: (content) => {
          if (settle()) resolve(content);
        },
        reject: (error) => {
          if (settle()) reject(error);
        },
      };
      this.sends.push(send);
      this.outstanding += 1;
      this.maxOutstanding = Math.max(this.maxOutstanding, this.outstanding);
      if (this.outstanding > this.daemonLimit) {
        this.tripped = true;
        this.emit({ kind: 'disconnected', nativeSession: '1' as DecimalU64, hostId });
        return;
      }
      const answer = this.answers?.(panel);
      if (answer !== undefined) queueMicrotask(() => send.resolve(answer));
    });
  }
}

/** Holds admission and the adopt acknowledgement independently of the ordinary selection stream. */
export class HeldDetail implements DetailActivation {
  readonly port = new MemoryPanelPort();
  activation: DecimalU64 | undefined;
  mutation: SelectionMutation | undefined;
  relatedMutation: RelatedSelectionMutation | undefined;
  retired = false;
  receiptDelivered = false;
  adoption: (() => void) | undefined;
  refuse: (() => void) | undefined;
  private views: readonly DetailView[] = [];
  private adopted = false;
  private claimed = false;
  private readonly deadline = performance.now() + 5_000;

  constructor(
    private readonly ordinary: MemoryPanelPort,
    readonly scope: DetailScope,
    readonly source: DetailSource | RelatedDetailSource,
    private readonly onState: (views: readonly DetailView[]) => void,
    private readonly onOutcome: Parameters<NonNullable<PanelPort['beginDetail']>>[3],
    private readonly request: DecimalU64,
  ) {}

  enqueue(mutation: SelectionMutation | RelatedSelectionMutation, current: () => boolean): Promise<DecimalU64> {
    if (mutation.key === undefined) {
      if (this.retired || !current()) return Promise.reject(new PanelRequestError(null, 'Stale related proof'));
      this.relatedMutation = mutation;
      this.activation = this.request;
      return Promise.resolve(this.request);
    }
    if (!this.retired && current()) {
      this.mutation = mutation;
      this.activation = this.request;
    }
    return this.ordinary.setSelection(mutation);
  }

  receipt(reply: SelectionReply): void {
    this.receiptDelivered = !this.retired && reply.mutation === (this.relatedMutation ?? this.mutation)?.mutation;
  }

  adopt(current: () => boolean): Promise<readonly DetailView[]> {
    return new Promise((resolve, reject) => {
      const unavailable = () => reject(new PanelRequestError(null, 'No detail was adopted'));
      this.refuse = unavailable;
      this.adoption = () => {
        if (this.retired || !current() || !this.receiptDelivered || this.views.length === 0) return unavailable();
        this.adopted = true;
        resolve(this.views);
      };
    });
  }

  update(views: readonly DetailView[]): void {
    if (views.length === 0) {
      this.retire();
      return;
    }
    this.views = views;
    if (this.adopted && !this.retired) this.onState(views);
  }

  admit(outcome: Extract<DetailEvent, { type: 'admission' }>['detailOutcome']): void {
    if (!this.retired && this.receiptDelivered && outcome !== null) this.onOutcome?.(outcome);
    if (outcome === 'opened') this.adoption?.();
    else this.retire();
  }

  claim(): readonly DetailView[] | null {
    if (!this.adopted || this.retired || this.claimed || performance.now() >= this.deadline) return null;
    this.claimed = true;
    return this.views;
  }

  isLive(): boolean {
    return this.claimed && !this.retired;
  }

  retire(): void {
    if (this.retired) return;
    this.retired = true;
    this.refuse?.();
    if (this.adopted) this.onState([]);
  }
}

export function holdDetailActivations(port: MemoryPanelPort): HeldDetail[] {
  const owners: HeldDetail[] = [];
  port.beginDetail = (scope, source, onState, onOutcome) => {
    const owner = new HeldDetail(port, scope, source, onState, onOutcome, String(owners.length + 2) as DecimalU64);
    owners.push(owner);
    return owner;
  };
  return owners;
}

export type PanelsFixture = Record<
  | 'selectionApplied'
  | 'selectionIgnored'
  | 'selectionRefused'
  | 'selectionUnavailable'
  | 'selectionCleared'
  | 'changesReviews'
  | 'list'
  | 'push'
  | 'plugins'
  | 'loading'
  | 'panel'
  | 'result'
  | 'kindResult'
  | 'kind'
  | 'kindError'
  | 'manifest'
  | 'approved'
  | 'closed'
  | 'pinned'
  | 'reopened'
  | 'created'
  | 'files'
  | 'fileBase'
  | 'fileBaseProblem'
  | 'snippet'
  | 'snippetReview'
  | 'worktrees'
  | 'worktreeCount'
  | 'worktreeChosen'
  | 'settingSaved'
  | 'spacePlugins'
  | 'append'
  | 'chartAppend'
  | 'chartResult'
  | 'replace'
  | 'streamState'
  | 'error'
  | 'disconnected',
  Record<string, unknown>
>;

export function loadPanelsEventFixture(): PanelsFixture {
  const file = resolve(import.meta.dirname, '..', 'fixtures', 'panels-event.json');
  return JSON.parse(readFileSync(file, 'utf8')) as PanelsFixture;
}

export type { PanelsChanged };
