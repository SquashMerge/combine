import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { createTauriPanelPort } from '../../src/ipc/panels';
import { parseDecimalU64, type HostId } from '../../src/model/ids';
import { type PanelEmitReply, type PanelEmitRequest, parsePanelEmitReply } from '../../src/model/panels';

const { invoke, listen } = vi.hoisted(() => ({ invoke: vi.fn(), listen: vi.fn() }));
vi.mock('@tauri-apps/api/core', () => ({ invoke }));
vi.mock('@tauri-apps/api/event', () => ({ listen }));

const contract = JSON.parse(readFileSync(resolve(import.meta.dirname, '../fixtures/ipc-contract.json'), 'utf8')) as {
  commands: { emitPanelEvent: string; requestPanelRefresh: string; requestPage: string };
  emitPanelEventInvoke: { args: PanelEmitRequest & { token: string }; ack: null };
  panelEventEmitted: Extract<PanelEmitReply, { kind: 'panel_event_emitted' }>;
  panelEventEmitError: Extract<PanelEmitReply, { kind: 'panel_event_emit_error' }>;
};
const { token: fixtureToken, ...request } = contract.emitPanelEventInvoke.args;
const command = contract.commands.emitPanelEvent;
const timeout = 'No event emit reply from the host within 5 s.';
const live = () => true;
type Handler = (event: { payload: unknown }) => void;
let handler: Handler;

function deferred<T>() {
  let release!: (value: T) => void;
  const promise = new Promise<T>((resolve) => { release = resolve; });
  return { promise, release };
}

const flush = () => vi.advanceTimersByTimeAsync(0);
const event = (payload: unknown) => handler({ payload });
const sent = (index = 0) => invoke.mock.calls[index]?.[1] as PanelEmitRequest & { token: string };

function answer(args: PanelEmitRequest & { token: string }, reply: PanelEmitReply = contract.panelEventEmitted) {
  const { token, hostId, nativeSession, space, panel } = args;
  event({ ...reply, token, hostId, nativeSession, space, panel });
}

beforeEach(() => {
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout', 'performance'] });
  invoke.mockReset().mockResolvedValue(contract.emitPanelEventInvoke.ack);
  listen.mockReset().mockImplementation(async (_name: string, receive: Handler) => {
    handler = receive;
    return () => undefined;
  });
});

afterEach(() => {
  vi.restoreAllMocks();
  vi.useRealTimers();
});

it('passes only the native contract, retains the raw payload bytes and delivers a receipt before invoke returns', async () => {
  vi.spyOn(crypto, 'getRandomValues').mockImplementation((bytes) => {
    (bytes as Uint8Array).set(fixtureToken.match(/../g)!.map((byte) => parseInt(byte, 16)));
    return bytes;
  });
  const invokeAck = deferred<null>();
  invoke.mockReturnValue(invokeAck.promise);
  const port = createTauriPanelPort();
  const settled = vi.fn();
  const untrustedExtra = { ...request, trustedInput: true, provenance: 'gesture', source: 'plugin' };
  const pending = port.emitPanelEvent(untrustedExtra, new AbortController().signal, live).then(settled);
  await flush();
  expect(invoke).toHaveBeenCalledExactlyOnceWith(command, contract.emitPanelEventInvoke.args);
  answer(sent());
  await pending;
  expect(settled).toHaveBeenCalledExactlyOnceWith({ cursor: contract.panelEventEmitted.cursor });
  invokeAck.release(null);
  await flush();
  expect(settled).toHaveBeenCalledTimes(1);
});

it('matches host, registration, space, panel and token and refuses an old or moved draw', async () => {
  const port = createTauriPanelPort();
  const signal = new AbortController().signal;
  let current = true;
  const rejection = port.emitPanelEvent(request, signal, () => current).catch((error: unknown) => error);
  const settled = vi.fn();
  void rejection.then(settled);
  await flush();
  const candidate = { ...contract.panelEventEmitted, token: sent().token };
  for (const wrong of [
    { hostId: 'other' }, { nativeSession: '2' }, { space: '/another' },
    { panel: 'other' }, { token: 'f'.repeat(32) },
    { kind: 'error', code: 'result_gone', message: 'Not a View reply' },
  ]) event({ ...candidate, ...wrong });
  await flush();
  expect(settled).not.toHaveBeenCalled();
  current = false;
  event(candidate);
  await expect(rejection).resolves.toMatchObject({ message: 'The panel event emit was cancelled.' });

  const nextReply = vi.fn();
  const next = port.emitPanelEvent(request, signal, live).then(nextReply, nextReply);
  await flush();
  event(candidate);
  await flush();
  expect(nextReply).not.toHaveBeenCalled();
  answer(sent(1), contract.panelEventEmitError);
  await next;
  expect(nextReply).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({
    code: contract.panelEventEmitError.code, message: contract.panelEventEmitError.message,
  }));
  expect(invoke).toHaveBeenCalledTimes(2);
});

it('revalidates before enqueue, aborts on disposal, and waits only until the original deadline', async () => {
  const ready = deferred<() => void>();
  listen.mockImplementation((_name: string, receive: Handler) => {
    handler = receive;
    return ready.promise;
  });
  const port = createTauriPanelPort();
  const disposal = new AbortController();
  const signal = new AbortController().signal;
  let current = true;
  const retiring = port.emitPanelEvent(request, signal, () => current).catch((error: unknown) => error);
  const disposed = port.emitPanelEvent(request, disposal.signal, live).catch((error: unknown) => error);
  const slow = port.emitPanelEvent(request, signal, live).catch((error: unknown) => error);
  const received = vi.fn();
  void slow.then(received);

  current = false;
  disposal.abort();
  await expect(disposed).resolves.toMatchObject({ message: 'The panel event emit was cancelled.' });
  await vi.advanceTimersByTimeAsync(4_999);
  expect(received).not.toHaveBeenCalled();
  // Give the moved draw a chance to reach the enqueue fence before its deadline.
  ready.release(() => undefined);
  await flush();
  await expect(retiring).resolves.toMatchObject({ message: 'The panel event emit was cancelled.' });
  expect(invoke).toHaveBeenCalledTimes(1);
  expect(received).not.toHaveBeenCalled(); // Invoke acknowledgement is not a receipt.
  await vi.advanceTimersByTimeAsync(1);
  await expect(slow).resolves.toMatchObject({ message: timeout });
  answer(sent());
  await flush();
  expect(invoke).toHaveBeenCalledTimes(1);
});

it('counts waiting setup against the timeout and never enqueues after it expires', async () => {
  const ready = deferred<() => void>();
  listen.mockReturnValue(ready.promise);
  const port = createTauriPanelPort();
  const pending = port.emitPanelEvent(request, new AbortController().signal, live);
  const timedOut = expect(pending).rejects.toMatchObject({ message: timeout });
  await vi.advanceTimersByTimeAsync(5_000);
  await timedOut;
  ready.release(() => undefined);
  await flush();
  expect(invoke).not.toHaveBeenCalled();
});

it('allows four pending emits per registration and releases owners on abort, disconnect and invoke failure', async () => {
  const port = createTauriPanelPort();
  const controllers = Array.from({ length: 4 }, () => new AbortController());
  const pending = controllers.map(({ signal }) =>
    port.emitPanelEvent(request, signal, live).catch((error: unknown) => error));
  const signal = new AbortController().signal;
  await expect(port.emitPanelEvent({ ...request, panel: 'another' }, signal, live))
    .rejects.toMatchObject({ message: 'Too many panel event emit requests.' });

  const newer = { ...request, nativeSession: parseDecimalU64('2') };
  const other = { ...request, hostId: 'other' as HostId };
  const independent = [newer, other].map((args) => port.emitPanelEvent(args, signal, live));
  await flush();
  expect(invoke).toHaveBeenCalledTimes(6);

  controllers[0]?.abort();
  await expect(pending[0]).resolves.toMatchObject({ message: 'The panel event emit was cancelled.' });
  invoke.mockRejectedValueOnce('native enqueue failed');
  await expect(port.emitPanelEvent(request, signal, live)).rejects.toMatchObject({ message: 'native enqueue failed' });
  const replacement = port.emitPanelEvent(request, signal, live).catch((error: unknown) => error);
  await flush();
  expect(invoke).toHaveBeenCalledTimes(8);
  event({ kind: 'disconnected', hostId: request.hostId, nativeSession: request.nativeSession });
  await expect(Promise.all([...pending.slice(1), replacement])).resolves.toMatchObject(
    Array.from({ length: 4 }, () => ({ message: 'The host disconnected.' })),
  );
  await expect(port.emitPanelEvent(request, signal, live)).rejects.toMatchObject({ message: 'The host disconnected.' });
  answer(sent(4));
  answer(sent(5));
  await expect(Promise.all(independent)).resolves.toEqual(
    Array.from({ length: 2 }, () => ({ cursor: contract.panelEventEmitted.cursor })),
  );
  expect(invoke).toHaveBeenCalledTimes(8);
});

it('does not route a receipt or error through the refresh, paging or listing owners', async () => {
  const requestId = contract.panelEventEmitted.request;
  invoke.mockImplementation(async (name: string) => name === contract.commands.requestPage ? requestId : null);
  const port = createTauriPanelPort();
  const broadcast = vi.fn();
  await port.onPanelsEvent(broadcast);
  const signal = new AbortController().signal;
  const emit = vi.fn();
  const refresh = vi.fn();
  const page = vi.fn();
  const ownEmit = port.emitPanelEvent(request, signal, live).then(emit, emit);
  const { topic: _topic, payloadJson: _payload, ...draw } = request;
  const ownRefresh = port.requestPanelRefresh({ ...draw, provenance: 'gesture' }, signal).then(refresh);
  const ownPage = port.requestPage(request.hostId, request.space, request.panel, 'next').then(page);
  await flush();

  const { hostId, nativeSession, space, panel } = request;
  const reply = { hostId, nativeSession, space, panel, request: requestId };
  event({ ...reply, kind: 'panel_refresh_requested', token: sent(1).token, outcome: 'admitted' });
  event({ ...reply, kind: 'page_requested', outcome: 'superseded' });
  await Promise.all([ownRefresh, ownPage]);
  expect(emit).not.toHaveBeenCalled();
  answer(sent(), contract.panelEventEmitError);
  await ownEmit;
  expect(emit).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ code: 'result_gone' }));
  expect(refresh).toHaveBeenCalledExactlyOnceWith({ outcome: 'admitted' });
  expect(page).toHaveBeenCalledExactlyOnceWith({ outcome: 'superseded' });
  expect(broadcast).not.toHaveBeenCalled();
});

it('parses append receipt IDs as decimal strings without accepting numbers or a negative cursor', () => {
  expect(parsePanelEmitReply({ ...contract.panelEventEmitted })).toEqual(contract.panelEventEmitted);
  expect(parsePanelEmitReply({ ...contract.panelEventEmitError })).toEqual(contract.panelEventEmitError);
  expect(() => parsePanelEmitReply({ ...contract.panelEventEmitted, request: 1 })).toThrow();
  expect(() => parsePanelEmitReply({
    ...contract.panelEventEmitted, cursor: { ...contract.panelEventEmitted.cursor, seq: '-1' },
  })).toThrow();
});
