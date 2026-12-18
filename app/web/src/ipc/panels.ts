import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { type DecimalU64, type HostId, asRecord, compareDecimalU64, parseDecimalU64 } from '../model/ids';
import {
  type ExecutionManifest,
  PanelRequestError,
  PanelFetchQueue,
  PanelReplies,
  type PanelEmitOutcome,
  type PanelEmitReply,
  type PanelRefreshOutcome,
  type PanelRefreshReply,
  type PanelRefreshRequest,
  type PanelResultContent,
  type PanelsEvent,
  type ScalarValue,
  parsePanelEmitReply,
  parsePanelRefreshReply,
  parsePanelsChanged,
} from '../model/panels';
import {
  APPROVE_PANEL_COMMAND,
  CLOSE_PANEL_COMMAND,
  CREATE_AND_PLACE_COMMAND,
  EMIT_PANEL_EVENT_COMMAND,
  GET_EXECUTION_MANIFEST_COMMAND,
  GET_KIND_COMMAND,
  GET_PANEL_COMMAND,
  GET_PANEL_RESULT_COMMAND,
  PANELS_EVENT,
  PIN_PANEL_COMMAND,
  REQUEST_PAGE_COMMAND,
  REQUEST_PANEL_REFRESH_COMMAND,
  REOPEN_PANEL_COMMAND,
  REPORT_RENDER_COMMAND,
  SAVE_SETTING_COMMAND,
  SET_SELECTION_COMMAND,
} from './names';
import type { PanelPort } from './port';

function failureText(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

/** The daemon tolerates 4 unanswered `get_panel_result` requests per connection. */
export const RESULT_FETCHES_IN_FLIGHT = 4;

const DRAW_REQUESTS_IN_FLIGHT = 4;
const DRAW_REQUEST_TIMEOUT_MS = 5_000;

function drawRequestToken(): string {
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

export function createTauriPanelPort(): PanelPort {
  const replies = new PanelReplies();
  const listeners = new Set<(event: PanelsEvent) => void>();
  let listening: Promise<unknown> | null = null;
  // An invoke that began before a disconnect must not register a wait or take a reply in the
  // next session, even if the same request ID appears there.
  const generations = new Map<string, number>();
  const generation = (hostId: string): number => generations.get(hostId) ?? 0;
  const refreshWaits = new Map<string, DrawWait<PanelRefreshReply>>();
  const emitWaits = new Map<string, DrawWait<PanelEmitReply>>();
  const retiredDrawSessions = new Map<string, DecimalU64>();

  const queue = new PanelFetchQueue(async (hostId, space, panel) => {
    await ensureListening();
    const started = generation(hostId);
    let id;
    try {
      id = parseDecimalU64(await invoke(GET_PANEL_COMMAND, { hostId, space, panel }));
    } catch (error) {
      throw new PanelRequestError(null, failureText(error));
    }
    if (generation(hostId) !== started) throw new PanelRequestError(null, 'The host disconnected.');
    return replies.wait(hostId, id);
  });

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
    do { token = drawRequestToken(); } while (waits.has(token));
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
          generations.set(parsed.hostId, generation(parsed.hostId) + 1);
          queue.disconnected(parsed.hostId as HostId);
          resultQueue.disconnected(parsed.hostId as HostId);
        }
        if (
          parsed.kind === 'list' ||
          parsed.kind === 'space_plugins' ||
          parsed.kind === 'disconnected' ||
          parsed.kind === 'append' ||
          parsed.kind === 'selection_reply' ||
          parsed.kind === 'selection_cleared'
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
    setSelection: (mutation) => send(SET_SELECTION_COMMAND, mutation.hostId, { ...mutation }),
    async onPanelsEvent(listener) {
      await ensureListening();
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
    fetchPanel: (hostId, space, panel, urgent) => queue.fetch(hostId, space, panel, urgent),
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
    async saveSetting(hostId, space, key, value, expected) {
      const id = await send(SAVE_SETTING_COMMAND, hostId, { hostId, space, key, value, expected });
      return replies.waitSettingSaved(hostId, id);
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
