import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { type DecimalU64, type HostId, asRecord, compareDecimalU64, parseDecimalU64 } from '../model/ids';
import {
  type DetailCall,
  type DetailEvent,
  type DetailScope,
  type DetailOutcome,
  type DetailSource,
  type RelatedDetailSource,
  isRelatedSelectionKey,
  type DetailView,
  type ExecutionManifest,
  FILE_BASE_TIMEOUT_MS,
  type FileBase,
  noReply,
  PAGE_REQUEST_TIMEOUT_MS,
  PANEL_FETCH_TIMEOUT_MS,
  PANEL_FETCHES_IN_FLIGHT,
  PanelRequestError,
  PanelFetchQueue,
  PanelReplies,
  type PanelContent,
  type PanelEmitOutcome,
  type PanelEmitReply,
  type PanelRefreshOutcome,
  type PanelRefreshReply,
  type PanelRefreshRequest,
  type PanelResultContent,
  type PanelsEvent,
  type ScalarValue,
  superseded,
  parseDetailEvent,
  parsePanelEmitReply,
  parsePanelRefreshReply,
  parsePanelsChanged,
} from '../model/panels';
import {
  ACT_ON_PANEL_THREAD_COMMAND, SAVE_PANEL_DRAFT_COMMAND,
  APPROVE_PANEL_COMMAND,
  CLOSE_PANEL_COMMAND,
  CREATE_AND_PLACE_COMMAND,
  LIST_FILES_COMMAND,
  OPEN_FILE_COMMAND,
  DETAIL_MODAL_CALL_COMMAND,
  EMIT_PANEL_EVENT_COMMAND,
  GET_FILE_BASE_COMMAND,
  GET_SNIPPET_COMMAND,
  LIST_WORKTREES_COMMAND,
  COUNT_WORKTREE_COMMAND,
  CHOOSE_WORKTREE_COMMAND,
  GET_EXECUTION_MANIFEST_COMMAND,
  GET_KIND_COMMAND,
  GET_PANEL_COMMAND,
  GET_PANEL_RESULT_COMMAND,
  PANELS_EVENT,
  PIN_PANEL_COMMAND,
  REQUEST_PAGE_COMMAND,
  REQUEST_PANEL_REFRESH_COMMAND,
  SEND_PANEL_REQUEST_COMMAND,
  REOPEN_PANEL_COMMAND,
  REPORT_RENDER_COMMAND,
  SAVE_SETTING_COMMAND,
  SET_SELECTION_COMMAND,
} from './names';
import type { ProjectFiles } from '../model/panels';
import type { DetailActivation, DetailPanelPort, PanelPort } from './port';

function failureText(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

/** The daemon tolerates 4 unanswered `get_panel_result` requests per connection. */
export const RESULT_FETCHES_IN_FLIGHT = 4;

const DRAW_REQUESTS_IN_FLIGHT = 4;
const DRAW_REQUEST_TIMEOUT_MS = 5_000;

function randomToken(): string {
  const bytes = crypto.getRandomValues(new Uint8Array(16));
  return Array.from(bytes, (byte) => byte.toString(16).padStart(2, '0')).join('');
}

type DrawOwner = Pick<PanelRefreshRequest, 'hostId' | 'nativeSession' | 'space' | 'panel'>;
type DrawReply = PanelRefreshReply | PanelEmitReply;

interface DrawWait<Reply> {
  request: DrawOwner;
  sent: boolean;
  reject(error: PanelRequestError): void;
  receive(reply: Reply): void;
}

function receiveDrawReply<Reply extends DrawReply>(waits: Map<string, DrawWait<Reply>>, reply: Reply): void {
  const wait = waits.get(reply.token);
  if (wait?.sent && wait.request.hostId === reply.hostId && wait.request.nativeSession === reply.nativeSession
    && wait.request.space === reply.space && wait.request.panel === reply.panel) wait.receive(reply);
}

/** What `work` comes to, or a rejection as soon as `signal` aborts. The work itself goes on. */
function untilAborted<T>(work: Promise<T>, signal: AbortSignal): Promise<T> {
  return new Promise((resolve, reject) => {
    const abort = () => reject(superseded());
    signal.addEventListener('abort', abort, { once: true });
    void work.then(resolve, reject).finally(() => signal.removeEventListener('abort', abort));
    if (signal.aborted) abort();
  });
}

export function createTauriPanelPort(): PanelPort {
  const replies = new PanelReplies();
  /** The last `list_files` of each host that hasn't ended. */
  const listings = new Map<HostId, { space: string; files: Promise<ProjectFiles> }>();
  /** The last `fetchFileBase` of each host that hasn't ended. */
  const bases = new Map<HostId, Promise<unknown>>();
  /** The last `fetchSnippet` of each host that hasn't ended. */
  const snippets = new Map<HostId, Promise<unknown>>();
  const listeners = new Set<(event: PanelsEvent) => void>();
  let listening: Promise<unknown> | null = null;
  // An invoke that began before a disconnect must not register a wait or take a reply in the
  // next session, even if the same request ID appears there.
  const generations = new Map<string, number>();
  const generation = (hostId: string): number => generations.get(hostId) ?? 0;
  const refreshWaits = new Map<string, DrawWait<PanelRefreshReply>>();
  const emitWaits = new Map<string, DrawWait<PanelEmitReply>>();
  const retiredDrawSessions = new Map<string, DecimalU64>();
  const detailOwners = new Map<string, DetailReceiver>();

  // A file panel's text comes in parts, one after another within the fetch's one place in the
  // queue and its one time limit. A part of another revision is that revision's first: start over.
  const queue = new PanelFetchQueue<PanelContent>(
    async (hostId, space, panel, _, stopped) => {
      await ensureListening();
      const started = generation(hostId);
      const deadline = performance.now() + PANEL_FETCH_TIMEOUT_MS;
      let source = '';
      let from: { revision: DecimalU64; offset: number } | null = null;
      for (;;) {
        if (generation(hostId) !== started) throw new PanelRequestError(null, 'The host disconnected.');
        if (from !== null && stopped()) throw superseded();
        if (performance.now() >= deadline) throw noReply(PANEL_FETCH_TIMEOUT_MS);
        let id;
        try {
          id = parseDecimalU64(
            await invoke(GET_PANEL_COMMAND, { hostId, space, panel, ...(from === null ? {} : { from }) }),
          );
        } catch (error) {
          throw new PanelRequestError(null, failureText(error));
        }
        if (generation(hostId) !== started) throw new PanelRequestError(null, 'The host disconnected.');
        const left = Math.max(0, deadline - performance.now());
        const { next, ...part }: PanelContent = await replies.wait(hostId, id, left, PANEL_FETCH_TIMEOUT_MS);
        const continues: boolean = from !== null && part.revision === from.revision;
        const offset: number = continues && from !== null ? from.offset : 0;
        source = continues ? source + part.source : part.source;
        if (next === undefined) return { ...part, source };
        if (next <= offset) throw new PanelRequestError(null, 'The host sent an unexpected reply.');
        from = { revision: part.revision, offset: next };
      }
    },
    PANEL_FETCHES_IN_FLIGHT,
    true,
  );

  const resultQueue = new PanelFetchQueue<PanelResultContent, DecimalU64>(
    async (hostId, space, panel, resultId) => {
      await ensureListening();
      const started = generation(hostId);
      let id;
      try {
        id = parseDecimalU64(
          await invoke(GET_PANEL_RESULT_COMMAND, { hostId, space, panel, resultId }),
        );
      } catch (error) {
        throw new PanelRequestError(null, failureText(error));
      }
      if (generation(hostId) !== started) throw new PanelRequestError(null, 'The host disconnected.');
      return replies.waitResult(hostId, id);
    },
    RESULT_FETCHES_IN_FLIGHT,
  );

  async function fetchManifest(hostId: HostId, space: string, panel: string): Promise<ExecutionManifest> {
    await ensureListening();
    const started = generation(hostId);
    let id;
    try {
      id = parseDecimalU64(await invoke(GET_EXECUTION_MANIFEST_COMMAND, { hostId, space, panel }));
    } catch (error) {
      throw new PanelRequestError(null, failureText(error));
    }
    if (generation(hostId) !== started) throw new PanelRequestError(null, 'The host disconnected.');
    return replies.waitManifest(hostId, id);
  }

  async function act(command: string, hostId: HostId, args: Record<string, unknown>): Promise<void> {
    await ensureListening();
    const started = generation(hostId);
    let id;
    try {
      id = parseDecimalU64(await invoke(command, args));
    } catch (error) {
      throw new PanelRequestError(null, failureText(error));
    }
    if (generation(hostId) !== started) throw new PanelRequestError(null, 'The host disconnected.');
    await replies.waitDone(hostId, id);
  }

  async function send(command: string, hostId: HostId, args: Record<string, unknown>): Promise<DecimalU64> {
    await ensureListening();
    const started = generation(hostId);
    let id;
    try {
      id = parseDecimalU64(await invoke(command, args));
    } catch (error) {
      throw new PanelRequestError(null, failureText(error));
    }
    if (generation(hostId) !== started) throw new PanelRequestError(null, 'The host disconnected.');
    return id;
  }

  /** The parts of a text come one after another. One of another blob is that blob's first: start over. */
  async function readFileBase(
    hostId: HostId, space: string, panel: string, known: string | null, signal: AbortSignal,
  ): Promise<FileBase> {
    const deadline = performance.now() + FILE_BASE_TIMEOUT_MS;
    let text = '';
    let from: { blob: string; offset: number } | null = null;
    for (;;) {
      if (signal.aborted) throw superseded();
      const left = deadline - performance.now();
      if (left <= 0) throw noReply(FILE_BASE_TIMEOUT_MS);
      const args = { hostId, space, panel, known: from === null ? known : null, from };
      const id: DecimalU64 = await send(GET_FILE_BASE_COMMAND, hostId, args);
      const { path, base, commit, result } = await replies.waitFileBase(hostId, id, left);
      if (result.type !== 'text') return { path, base, commit, version: result };
      const at: number = result.blob === from?.blob ? from.offset : 0;
      text = at === 0 ? result.part : text + result.part;
      if (result.next === null) return { path, base, commit, version: { type: 'text', blob: result.blob, text } };
      if (result.next <= at) throw new PanelRequestError(null, 'The host sent an unexpected reply.');
      from = { blob: result.blob, offset: result.next };
    }
  }

  async function requestDrawEffect<Reply extends DrawReply, Outcome>(
    operation: 'refresh' | 'event emit',
    command: string,
    waits: Map<string, DrawWait<Reply>>,
    outcome: (reply: Reply) => Outcome | PanelRequestError,
    request: DrawOwner,
    signal: AbortSignal,
    isLive?: () => boolean,
  ): Promise<Outcome> {
    const deadline = performance.now() + DRAW_REQUEST_TIMEOUT_MS;
    const { hostId, nativeSession } = request;
    const retired = () => {
      const last = retiredDrawSessions.get(hostId);
      return last !== undefined && compareDecimalU64(nativeSession, last) <= 0;
    };
    const cancelled = () => signal.aborted || isLive?.() === false;
    const cancelledError = new PanelRequestError(null, `The panel ${operation} was cancelled.`);
    const disconnectedError = new PanelRequestError(null, 'The host disconnected.');
    if (cancelled()) throw cancelledError;
    if (retired()) throw disconnectedError;
    let active = 0;
    for (const { request: pending } of waits.values()) {
      if (pending.hostId === hostId && pending.nativeSession === nativeSession) active++;
    }
    if (active >= DRAW_REQUESTS_IN_FLIGHT) throw new PanelRequestError(null, `Too many panel ${operation} requests.`);

    let token: string;
    do { token = randomToken(); } while (waits.has(token));
    const timeout = new PanelRequestError(null, `No ${operation} reply from the host within 5 s.`);
    return new Promise<Outcome>((resolve, reject) => {
      function release(): boolean {
        if (waits.get(token) !== wait) return false;
        waits.delete(token);
        clearTimeout(timer);
        signal.removeEventListener('abort', abort);
        return true;
      }
      const wait: DrawWait<Reply> = {
        request,
        sent: false,
        reject(error) {
          if (release()) reject(error);
        },
        receive(reply) {
          if (cancelled()) wait.reject(cancelledError);
          else if (performance.now() >= deadline) wait.reject(timeout);
          else if (release()) {
            const result = outcome(reply);
            if (result instanceof PanelRequestError) reject(result);
            else resolve(result);
          }
        },
      };
      const abort = () => wait.reject(cancelledError);
      const timer = setTimeout(() => wait.reject(timeout), Math.max(0, deadline - performance.now()));
      waits.set(token, wait);
      signal.addEventListener('abort', abort, { once: true });

      void enqueue();
      async function enqueue(): Promise<void> {
        try {
          await ensureListening();
          if (waits.get(token) !== wait) return;
          if (cancelled()) return wait.reject(cancelledError);
          if (retired()) return wait.reject(disconnectedError);
          if (performance.now() >= deadline) return wait.reject(timeout);
          // The reply can arrive during invoke. Native already matched the wire request ID.
          wait.sent = true;
          await invoke(command, { ...request, token });
        } catch (error) {
          wait.reject(new PanelRequestError(null, failureText(error)));
        }
      }
    });
  }

  function ensureListening(): Promise<unknown> {
    if (listening === null) {
      const started = listen(PANELS_EVENT, (event) => {
        const payload = asRecord(event.payload, 'panels event');
        if (payload.kind === 'detail_modal') {
          const owner = typeof payload.token === 'string' ? detailOwners.get(payload.token) : undefined;
          if (owner === undefined) return;
          try { owner.receive(parseDetailEvent(payload)); }
          catch { /* A malformed message cannot settle an activation or a private call. */ }
          return;
        }
        const refresh = parsePanelRefreshReply(payload);
        if (refresh !== null) {
          receiveDrawReply(refreshWaits, refresh);
          return;
        }
        const emitted = parsePanelEmitReply(payload);
        if (emitted !== null) {
          receiveDrawReply(emitWaits, emitted);
          return;
        }
        // A host without registration does not identify a disconnected draw owner.
        if (payload.kind === 'disconnected' && payload.nativeSession === undefined) return;
        const parsed = parsePanelsChanged(payload);
        replies.onEvent(parsed);
        if (parsed.kind === 'disconnected') {
          const { hostId, nativeSession } = parsed;
          const previous = retiredDrawSessions.get(hostId);
          if (previous === undefined || compareDecimalU64(nativeSession, previous) > 0) {
            retiredDrawSessions.set(hostId, nativeSession);
          }
          for (const waits of [refreshWaits, emitWaits]) {
            for (const wait of waits.values()) {
              if (wait.request.hostId === hostId && wait.request.nativeSession === nativeSession) {
                wait.reject(new PanelRequestError(null, 'The host disconnected.'));
              }
            }
          }
          for (const owner of detailOwners.values()) {
            if (owner.scope.hostId === hostId && owner.scope.nativeSession === nativeSession) owner.retire();
          }
          generations.set(parsed.hostId, generation(parsed.hostId) + 1);
          queue.disconnected(parsed.hostId as HostId);
          resultQueue.disconnected(parsed.hostId as HostId);
        }
        if (
          parsed.kind === 'list' ||
          parsed.kind === 'space_plugins' ||
          parsed.kind === 'changes_reviews' ||
          parsed.kind === 'disconnected' ||
          parsed.kind === 'append' ||
          parsed.kind === 'replace' ||
          parsed.kind === 'stream_state' ||
          parsed.kind === 'selection_reply' ||
          parsed.kind === 'selection_cleared' ||
          parsed.kind === 'thread'
        ) {
          for (const listener of [...listeners]) listener(parsed);
        }
      });
      listening = started;
      started.catch(() => {
        if (listening === started) listening = null;
      });
    }
    return listening;
  }

  return {
    beginDetail(scope, source, onState, onOutcome) {
      let token: string;
      do { token = randomToken(); } while (detailOwners.has(token));
      const owner = new NativeDetail(scope, source, token, ensureListening, onState, onOutcome, () => detailOwners.delete(token));
      detailOwners.set(token, owner);
      return owner;
    },
    setSelection: (mutation) => send(SET_SELECTION_COMMAND, mutation.hostId, { ...mutation }),
    async onPanelsEvent(listener) {
      await ensureListening();
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
    fetchPanel: (hostId, space, panel, urgent, signal) =>
      queue.fetch(hostId, space, panel, urgent, undefined, signal),
    fetchResult: (hostId, space, panel, resultId, urgent) =>
      resultQueue.fetch(hostId, space, panel, urgent, resultId),
    async fetchKind(hostId, hash) {
      await ensureListening();
      const started = generation(hostId);
      let id;
      try {
        id = parseDecimalU64(await invoke(GET_KIND_COMMAND, { hostId, hash }));
      } catch (error) {
        throw new PanelRequestError(null, failureText(error));
      }
      if (generation(hostId) !== started) throw new PanelRequestError(null, 'The host disconnected.');
      return replies.waitKind(hostId, id, hash);
    },
    async requestPage(hostId, space, panel, cursor) {
      const id = await send(REQUEST_PAGE_COMMAND, hostId, { hostId, space, panel, cursor });
      return replies.waitPage(hostId, id);
    },
    requestPanelRefresh(request, signal, isLive): Promise<PanelRefreshOutcome> {
      return requestDrawEffect(
        'refresh', REQUEST_PANEL_REFRESH_COMMAND, refreshWaits,
        (reply) => reply.kind === 'panel_refresh_error' ? new PanelRequestError(reply.code, reply.message) : { outcome: reply.outcome },
        request, signal, isLive,
      );
    },
    emitPanelEvent({ hostId, nativeSession, space, panel, resultId, targetGeneration, topic, payloadJson }, signal, isLive): Promise<PanelEmitOutcome> {
      const request = {
        hostId, nativeSession, space, panel, resultId, topic, payloadJson,
        ...(targetGeneration === undefined ? {} : { targetGeneration }),
      };
      return requestDrawEffect(
        'event emit', EMIT_PANEL_EVENT_COMMAND, emitWaits,
        (reply) => reply.kind === 'panel_event_emit_error' ? new PanelRequestError(reply.code, reply.message) : { cursor: reply.cursor },
        request, signal, isLive,
      );
    },
    fetchExecutionManifest: fetchManifest,
    approvePanel: (hostId, space, panel, manifestHash) =>
      act(APPROVE_PANEL_COMMAND, hostId, { hostId, space, panel, manifestHash }),
    closePanel: (hostId, space, panel, revision: DecimalU64) =>
      act(CLOSE_PANEL_COMMAND, hostId, { hostId, space, panel, revision }),
    pinPanel: (hostId, space, panel) => act(PIN_PANEL_COMMAND, hostId, { hostId, space, panel }),
    reopenPanel: (hostId, space, panel, tile) =>
      act(REOPEN_PANEL_COMMAND, hostId, { hostId, space, panel, tile }),
    async createAndPlace(hostId, space, plugin, params, title, tile) {
      const id = await send(CREATE_AND_PLACE_COMMAND, hostId, { hostId, space, plugin, params, title, tile });
      return replies.waitCreated(hostId, id);
    },
    async openFile(hostId, space, path, tile) {
      const id = await send(OPEN_FILE_COMMAND, hostId, { hostId, space, path, tile });
      return replies.waitCreated(hostId, id);
    },
    async listFiles(hostId, space) {
      // The daemon runs one listing per connection and refuses another meanwhile. A dialog closed
      // and opened again shares the one that runs; another space's waits for it to end.
      const running = listings.get(hostId);
      if (running?.space === space) return running.files;
      const files = (async () => {
        if (running !== undefined) await running.files.catch(() => undefined);
        return replies.waitFiles(hostId, await send(LIST_FILES_COMMAND, hostId, { hostId, space }));
      })();
      const listing = { space, files };
      listings.set(hostId, listing);
      try {
        return await files;
      } finally {
        if (listings.get(hostId) === listing) listings.delete(hostId);
      }
    },
    async fetchFileBase(hostId, space, panel, known, signal) {
      // The host looks at one file at a time, and refuses a connection that asks for many.
      const before = bases.get(hostId);
      const asked = (async () => {
        if (before !== undefined) await before.catch(() => undefined);
        return readFileBase(hostId, space, panel, known, signal);
      })();
      bases.set(hostId, asked);
      const ended = () => {
        if (bases.get(hostId) === asked) bases.delete(hostId);
      };
      asked.then(ended, ended);
      // The one behind waits for the host's answer also when this caller has stopped waiting.
      return untilAborted(asked, signal);
    },
    async fetchSnippet(hostId, space, panel, url) {
      // As `fetchFileBase`: one question at a time to a host, whatever the number of panels.
      const before = snippets.get(hostId);
      const asked = (async () => {
        if (before !== undefined) await before.catch(() => undefined);
        const id = await send(GET_SNIPPET_COMMAND, hostId, { hostId, space, panel, url });
        return replies.waitSnippet(hostId, id);
      })();
      snippets.set(hostId, asked);
      const ended = () => {
        if (snippets.get(hostId) === asked) snippets.delete(hostId);
      };
      asked.then(ended, ended);
      return asked;
    },
    async listWorktrees(hostId, space) {
      return replies.waitWorktrees(hostId, await send(LIST_WORKTREES_COMMAND, hostId, { hostId, space }));
    },
    async countWorktree(hostId, space, panel, path, files) {
      return replies.waitWorktreeCount(hostId, await send(COUNT_WORKTREE_COMMAND, hostId, { hostId, space, panel, path, files }));
    },
    async chooseWorktree(hostId, space, panel, path) {
      return replies.waitWorktreeChosen(hostId, await send(CHOOSE_WORKTREE_COMMAND, hostId, { hostId, space, panel, path }));
    },
    async saveSetting(hostId, space, key, value, expected) {
      const id = await send(SAVE_SETTING_COMMAND, hostId, { hostId, space, key, value, expected });
      return replies.waitSettingSaved(hostId, id);
    },
    async sendPanelRequest(hostId, { space, panel, text, terminal, replyTo, key, worktree }, expected) {
      const id = await send(SEND_PANEL_REQUEST_COMMAND, hostId, {
        hostId, space, panel, text, terminal: terminal ?? null, replyTo: replyTo ?? null, key: key ?? null,
        worktree: worktree ?? null, expected,
      });
      // An answer makes no new request: it stays the one it answers.
      const done = await replies.waitThreadDone(hostId, id);
      const stored = done.id ?? replyTo;
      if (stored === undefined) throw new PanelRequestError(null, 'The host sent an unexpected reply.');
      return { id: stored, differs: done.differs };
    },
    async savePanelDraft(hostId, { space, panel, id, anchor, text, key }, expected) {
      const request = await send(SAVE_PANEL_DRAFT_COMMAND, hostId, {
        hostId, space, panel, id: id ?? null, anchor: anchor ?? null, text, key: key ?? null, expected,
      });
      const done = await replies.waitThreadDone(hostId, request);
      const stored = done.id ?? id;
      if (stored === undefined) throw new PanelRequestError(null, 'The host sent an unexpected reply.');
      return { id: stored, differs: done.differs };
    },
    async actOnPanelThread(hostId, space, panel, action, expected) {
      const id = await send(ACT_ON_PANEL_THREAD_COMMAND, hostId, { hostId, space, panel, action, expected });
      await replies.waitThreadDone(hostId, id);
    },
    async reportRender(hostId, report) {
      try {
        await invoke(REPORT_RENDER_COMMAND, { hostId, report });
        return true;
      } catch {
        return false;
      }
    },
  };
}

type DetailEnvelope = ReturnType<typeof parseDetailEvent>;
type PrivateAnswer = Extract<DetailEvent, { type: 'reply' | 'error' }>;

interface DetailReceiver {
  scope: DetailScope;
  receive(event: DetailEnvelope): void;
  retire(): void;
}

interface DetailPending {
  receive(event: PrivateAnswer): void;
  reject(error: PanelRequestError): void;
}

const DETAIL_TIMEOUT_MS = 5_000;
const DETAIL_DRAW_WATCHDOG_MS = 60_000;
const DETAIL_ENDED = 'The detail view is no longer available.';

function sameDetailScope(a: Omit<DetailScope, 'hostId'> & { hostId: string }, b: DetailScope): boolean {
  return a.hostId === b.hostId && a.nativeSession === b.nativeSession && a.space === b.space;
}

/** The selection command remains the reducer's one flight; only the private owner is revocable. */
class NativeDetail implements DetailActivation, DetailReceiver {
  private live = true;
  private sent = false;
  private awaitingSelection = false;
  private selection: { mutation: string; key: string | undefined } | undefined;
  private request: DecimalU64 | undefined;
  private received = false;
  private opened = false;
  private views: readonly DetailView[] | undefined;
  private readonly early = new Map<DecimalU64, { state?: readonly DetailView[]; admission?: Extract<DetailEvent, { type: 'admission' }> }>();
  private readonly pending = new Map<number, DetailPending>();
  private callId = 0;
  private turn: Promise<void> | undefined;
  private adopted = false;
  private claimed = false;
  private notify: (() => void) | undefined;
  private readonly deadline = performance.now() + DETAIL_TIMEOUT_MS;
  private readonly timer = setTimeout(() => this.retire(), DETAIL_TIMEOUT_MS);

  constructor(
    readonly scope: DetailScope,
    private readonly source: DetailSource | RelatedDetailSource,
    private readonly token: string,
    private readonly listen: () => Promise<unknown>,
    private readonly onState: (views: readonly DetailView[]) => void,
    private readonly onOutcome: ((outcome: DetailOutcome) => void) | undefined,
    private readonly detach: () => void,
  ) {}

  get activation(): DecimalU64 | undefined { return this.request; }

  async enqueue(mutation: Parameters<DetailActivation['enqueue']>[0], admit: () => boolean): Promise<DecimalU64> {
    try {
      await this.listen();
      const related = 'related' in this.source;
      if (related !== (mutation.key === undefined)) throw new PanelRequestError(null, DETAIL_ENDED);
      if (!this.live || performance.now() >= this.deadline || !sameDetailScope(mutation, this.scope) || !admit()) {
        this.retire();
        if (related) throw new PanelRequestError(null, DETAIL_ENDED);
        return parseDecimalU64(await invoke(SET_SELECTION_COMMAND, { ...mutation }));
      }
      this.selection = { mutation: mutation.mutation, key: mutation.key };
      this.sent = true;
      this.awaitingSelection = true;
      const activation = parseDecimalU64(await invoke(SET_SELECTION_COMMAND, {
        ...mutation, detail: { ...this.source, token: this.token },
      }));
      if (this.live) {
        this.request = activation;
        const held = this.early.get(activation);
        this.early.clear();
        if (held?.admission !== undefined) this.admission(held.admission);
        if (held?.state !== undefined) this.state(held.state);
      }
      return activation;
    } catch (cause) {
      this.retire();
      throw new PanelRequestError(null, failureText(cause));
    } finally {
      if (!this.live && this.awaitingSelection) this.retireNative();
      this.awaitingSelection = false;
    }
  }

  receipt(reply: Parameters<DetailActivation['receipt']>[0]): void {
    if (!this.live || reply.hostId !== this.scope.hostId || reply.nativeSession !== this.scope.nativeSession
      || reply.space !== this.scope.space || reply.mutation !== this.selection?.mutation) return;
    const key = this.selection.key;
    if (key !== undefined ? reply.key !== key : reply.key !== '' && !isRelatedSelectionKey(reply.key)) return;
    if (reply.outcome !== 'applied' && reply.outcome !== 'ignored') return this.retire();
    if (reply.valueJson === null || (key === undefined && !isRelatedSelectionKey(reply.key))) return this.retire();
    this.received = true;
    this.notify?.();
  }

  receive({ event, ...owner }: DetailEnvelope): void {
    if (!this.live || !this.sent || owner.token !== this.token || !sameDetailScope(owner, this.scope)) return;
    const id = owner.activation;
    if (this.activation === undefined) {
      if (event.type !== 'state' && event.type !== 'admission') return;
      const held = this.early.get(id) ?? {};
      if (event.type === 'state') held.state = event.views;
      else if (event.mutation === this.selection?.mutation && event.request === id) held.admission = event;
      if (this.early.size >= 4 && !this.early.has(id)) return;
      this.early.set(id, held);
      return;
    }
    if (id !== this.activation) return;
    if (event.type === 'state') this.state(event.views);
    else if (event.type === 'admission') this.admission(event);
    else if (this.adopted) this.pending.get(event.callId)?.receive(event);
  }

  private admission(event: Extract<DetailEvent, { type: 'admission' }>): void {
    if (event.mutation !== this.selection?.mutation || event.request !== this.activation) return;
    if (this.received && event.detailOutcome !== null) this.onOutcome?.(event.detailOutcome);
    if (event.detailOutcome !== 'opened') return this.retire();
    this.opened = true;
    this.notify?.();
  }

  private state(views: readonly DetailView[]): void {
    if (!this.live) return;
    if (views.length === 0) return this.retire();
    this.views = views;
    if (this.adopted) this.onState(views);
    this.notify?.();
  }

  async adopt(isCurrent: () => boolean): Promise<readonly DetailView[]> {
    try {
      const current = () => this.live && performance.now() < this.deadline && isCurrent();
      await new Promise<void>((resolve, reject) => {
        this.notify = () => {
          if (!current()) reject(new PanelRequestError(null, DETAIL_ENDED));
          else if (this.received && this.opened && this.views !== undefined) resolve();
        };
        this.notify();
      });
      if (!current()) throw new PanelRequestError(null, DETAIL_ENDED);
      const ack = await new Promise<unknown>((resolve, reject) => {
        this.notify = () => { if (!current()) reject(new PanelRequestError(null, DETAIL_ENDED)); };
        void this.invoke({ type: 'adopt' }).then(resolve, reject);
      });
      this.notify = undefined;
      if (ack !== null || !current() || this.views === undefined) throw new PanelRequestError(null, DETAIL_ENDED);
      this.adopted = true;
      return this.views;
    } catch (cause) {
      this.retire();
      throw cause;
    }
  }

  claim(): readonly DetailView[] | null {
    if (!this.live || !this.adopted || this.claimed || this.views === undefined) return null;
    if (performance.now() >= this.deadline) {
      this.retire();
      return null;
    }
    this.claimed = true;
    clearTimeout(this.timer);
    return this.views;
  }

  isLive(): boolean {
    return this.live && this.claimed;
  }

  retire(): void {
    if (!this.live) return;
    this.live = false;
    clearTimeout(this.timer);
    this.detach();
    this.notify?.();
    this.notify = undefined;
    this.early.clear();
    for (const pending of this.pending.values()) pending.reject(new PanelRequestError(null, DETAIL_ENDED));
    if (this.sent) this.retireNative();
    if (this.adopted) this.onState([]);
  }

  private retireNative(): void {
    void this.invoke({ type: 'retire' }).catch(() => undefined);
  }

  private invoke(call: (DetailCall & { callId: number }) | { type: 'adopt' | 'retire' }): Promise<unknown> {
    return invoke(DETAIL_MODAL_CALL_COMMAND, { ...this.scope, token: this.token, call });
  }

  /**
   * Sends calls one after another, each once the app has taken the one before. The app refuses a
   * `callId` that isn't above the last, and nothing promises that two invokes arrive in order. The
   * daemon's answers aren't waited for. `wanted` is asked when its turn comes: a call whose
   * owner went away while it waited isn't sent.
   */
  private inTurn(call: DetailCall & { callId: number }, wanted: () => boolean): Promise<unknown> {
    const send = async () => (wanted() ? this.invoke(call) : undefined);
    const sent = this.turn === undefined ? send() : this.turn.then(send);
    const done = () => { if (this.turn === turn) this.turn = undefined; };
    const turn: Promise<void> = sent.then(done, done);
    this.turn = turn;
    return sent;
  }

  private call<T>(
    scope: { hostId: string; space?: string; nativeSession?: DecimalU64 },
    call: DetailCall,
    read: (reply: Extract<PrivateAnswer, { type: 'reply' }>) => T | undefined,
    signal?: AbortSignal,
    isLive?: () => boolean,
  ): Promise<T> {
    if (!this.isLive() || scope.hostId !== this.scope.hostId
      || (scope.space !== undefined && scope.space !== this.scope.space)
      || (scope.nativeSession !== undefined && scope.nativeSession !== this.scope.nativeSession)
      || signal?.aborted || isLive?.() === false || this.callId >= 0xffff_ffff) {
      return Promise.reject(new PanelRequestError(null, DETAIL_ENDED));
    }
    const callId = ++this.callId;
    const drawRead = call.type === 'get_panel_result' || call.type === 'get_kind';
    return new Promise<T>((resolve, reject) => {
      let request: DecimalU64 | undefined;
      const early = new Map<DecimalU64, PrivateAnswer>();
      let earlyError: PrivateAnswer | undefined;
      const complete = (result: T | PanelRequestError) => {
        if (!this.pending.delete(callId)) return;
        clearTimeout(timer);
        early.clear();
        earlyError = undefined;
        signal?.removeEventListener('abort', abort);
        if (result instanceof PanelRequestError) reject(result);
        else resolve(result);
      };
      const abort = () => complete(new PanelRequestError(null, DETAIL_ENDED));
      const timeout = call.type === 'request_page' ? PAGE_REQUEST_TIMEOUT_MS
        : call.type === 'request_panel_refresh' ? DRAW_REQUEST_TIMEOUT_MS : PANEL_FETCH_TIMEOUT_MS;
      const expire = () => {
        // An acknowledged draw read or cursor may still be deferred at the daemon.
        if (request !== undefined && (drawRead || call.type === 'request_page')) this.retire();
        else complete(new PanelRequestError(null, 'No reply from the detail view.'));
      };
      let timer = setTimeout(expire, timeout);
      const receive = (reply: PrivateAnswer) => {
        if (reply.operation !== call.type) return;
        const result = reply.type === 'reply' ? read(reply) : new PanelRequestError(reply.code, reply.message);
        if (result === undefined) return;
        if (request === undefined) {
          if (reply.type === 'error') earlyError = reply;
          else if (early.size < 4) early.set(reply.request, reply);
          return;
        }
        if (reply.type === 'reply' && reply.request !== request) return;
        if (isLive?.() === false) abort();
        else complete(result);
      };
      this.pending.set(callId, { receive, reject: complete });
      signal?.addEventListener('abort', abort, { once: true });
      const wanted = () => {
        if (isLive?.() === false) abort();
        return this.pending.has(callId);
      };
      void this.inTurn({ ...call, callId }, wanted).then((ack) => {
        if (!this.pending.has(callId)) return;
        request = parseDecimalU64(ack);
        const buffered = earlyError ?? early.get(request);
        early.clear();
        earlyError = undefined;
        if (buffered !== undefined) receive(buffered);
        // Results and their separate kind reads get a fresh wait after ack. Paging keeps
        // one deadline from invoke, covering both readiness and the loader's reply.
        if (drawRead && this.pending.has(callId)) {
          clearTimeout(timer);
          timer = setTimeout(expire, DETAIL_DRAW_WATCHDOG_MS);
        }
      }).catch((cause: unknown) => {
        if (this.pending.has(callId)) {
          complete(new PanelRequestError(null, failureText(cause)));
          this.retire();
        }
      });
    });
  }

  readonly port: DetailPanelPort = {
    fetchResult: (hostId, space, panel, resultId, _urgent, signal) =>
      this.call({ hostId, space }, { type: 'get_panel_result', panel, resultId }, (r) =>
        r.operation === 'get_panel_result' && r.result.space === space && r.result.panel === panel && r.result.resultId === resultId
          ? r.result : undefined, signal),
    fetchKind: (hostId, hash, signal) =>
      this.call({ hostId }, { type: 'get_kind', hash }, (r) =>
        r.operation === 'get_kind' && r.hash === hash ? r.definition : undefined, signal),
    fetchExecutionManifest: (hostId, space, panel, signal) =>
      this.call({ hostId, space }, { type: 'get_execution_manifest', panel }, (r) =>
        r.operation === 'get_execution_manifest' && r.manifest.space === space && r.manifest.panel === panel ? r.manifest : undefined, signal),
    approvePanel: (hostId, space, panel, manifestHash, signal) =>
      this.call({ hostId, space }, { type: 'approve_panel', panel, manifestHash }, (r) =>
        r.operation === 'approve_panel' && r.panel === panel && r.manifestHash === manifestHash ? true : undefined, signal).then(() => undefined),
    requestPanelRefresh: ({ hostId, space, nativeSession, ...call }, signal, isLive) =>
      this.call({ hostId, space, nativeSession }, { type: 'request_panel_refresh', ...call }, (r) =>
        r.operation === 'request_panel_refresh' && r.panel === call.panel ? r.refresh : undefined, signal, isLive),
    requestPage: (hostId, space, panel, cursor, signal) =>
      this.call({ hostId, space }, { type: 'request_page', panel, cursor }, (r) =>
        r.operation === 'request_page' && r.panel === panel ? r.page : undefined, signal),
  };
}
