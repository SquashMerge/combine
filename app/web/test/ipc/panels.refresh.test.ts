import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { createTauriPanelPort } from '../../src/ipc/panels';
import { parseDecimalU64, type HostId } from '../../src/model/ids';
import type { PanelRefreshRequest } from '../../src/model/panels';

const { invoke, listen } = vi.hoisted(() => ({ invoke: vi.fn(), listen: vi.fn() }));
vi.mock('@tauri-apps/api/core', () => ({ invoke }));
vi.mock('@tauri-apps/api/event', () => ({ listen }));

const { requestPanelRefreshInvoke: contract } = JSON.parse(
  readFileSync(resolve(import.meta.dirname, '../fixtures/ipc-contract.json'), 'utf8'),
) as { requestPanelRefreshInvoke: { args: PanelRefreshRequest & { token: string }; ack: null } };
const fixture = JSON.parse(readFileSync(resolve(import.meta.dirname, '../fixtures/refresh-event.json'), 'utf8')) as
  Record<'panelRefreshRequestedAdmitted' | 'panelRefreshRequestedIgnored' | 'panelRefreshError', Record<string, unknown>>;
const { token: fixtureToken, ...request } = contract.args;
const command = 'request_panel_refresh';
const timeout = 'No refresh reply from the host within 5 s.';
type Handler = (event: { payload: unknown }) => void;
let handler: Handler;

function installListener() {
  listen.mockImplementation(async (_name: string, receive: Handler) => {
    handler = receive;
    return () => undefined;
  });
}

const emit = (payload: unknown) => handler({ payload });
const flush = () => vi.advanceTimersByTimeAsync(0);
const answer = (args: PanelRefreshRequest & { token: string }, payload = fixture.panelRefreshRequestedAdmitted) =>
  emit({
    ...payload, token: args.token, hostId: args.hostId, nativeSession: args.nativeSession,
    space: args.space, panel: args.panel,
  });
const sent = (index = 0) => invoke.mock.calls[index]?.[1] as PanelRefreshRequest & { token: string };

function held<T>() {
  let resolve!: (value: T) => void;
  let reject!: (error: Error) => void;
  const promise = new Promise<T>((done, fail) => { resolve = done; reject = fail; });
  return { promise, resolve, reject };
}

beforeEach(() => {
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout', 'performance'] });
  invoke.mockReset().mockResolvedValue(contract.ack);
  listen.mockReset();
  installListener();
});

afterEach(() => {
  vi.restoreAllMocks();
  vi.useRealTimers();
});

it('settles an owned reply before invoke returns', async () => {
  const entropy = fixtureToken.match(/../g)!.map((byte) => parseInt(byte, 16));
  vi.spyOn(crypto, 'getRandomValues').mockImplementation((bytes) => {
    (bytes as Uint8Array).set(entropy);
    return bytes;
  });
  const receipt = held<null>();
  invoke.mockReturnValue(receipt.promise);
  const settled = vi.fn();
  const port = createTauriPanelPort();
  const refresh = port.requestPanelRefresh(request, new AbortController().signal).then(settled);
  await flush();
  expect(invoke).toHaveBeenCalledExactlyOnceWith(command, contract.args);
  answer(sent());
  await flush();
  expect(settled).toHaveBeenCalledExactlyOnceWith({ outcome: 'admitted' });
  receipt.resolve(contract.ack);
  await refresh;
});

it('refresh_events_settle_by_token_across_native_owner_turnover', async () => {
  const receipts: ReturnType<typeof held<null>>[] = [];
  invoke.mockImplementation(() => {
    const receipt = held<null>();
    receipts.push(receipt);
    return receipt.promise;
  });
  const port = createTauriPanelPort();
  const tokens = new Set<string>();
  const outcomes = ['admitted', 'ignored', 'error', 'abort', 'admitted', 'timeout', 'ignored', 'error'] as const;
  for (const [index, outcome] of outcomes.entries()) {
    const controller = new AbortController();
    const settled = vi.fn();
    const asked = port.requestPanelRefresh(request, controller.signal).then(settled, settled);
    await flush();
    expect(invoke).toHaveBeenCalledTimes(index + 1);
    const args = sent(index);
    expect(invoke).toHaveBeenNthCalledWith(index + 1, command, { ...request, token: expect.stringMatching(/^[0-9a-f]{32}$/) });
    expect(tokens.has(args.token)).toBe(false);
    tokens.add(args.token);
    if (index > 0) answer(sent(index - 1));
    await flush();
    expect(settled).not.toHaveBeenCalled();

    switch (outcome) {
      case 'admitted': answer(args); break;
      case 'ignored': answer(args, fixture.panelRefreshRequestedIgnored); break;
      case 'error': answer(args, fixture.panelRefreshError); break;
      case 'abort': controller.abort(); break;
      case 'timeout': await vi.advanceTimersByTimeAsync(5_000); break;
    }
    await flush();
    expect(settled, outcome).toHaveBeenCalledExactlyOnceWith(
      outcome === 'error' ? expect.objectContaining({
        code: fixture.panelRefreshError.code, message: fixture.panelRefreshError.message,
      }) : outcome === 'abort' ? expect.objectContaining({ message: 'The panel refresh was cancelled.' })
        : outcome === 'timeout' ? expect.objectContaining({ message: timeout })
          : { outcome },
    );
    await asked;
  }

  const settled = vi.fn();
  const replacement = port.requestPanelRefresh(request, new AbortController().signal).then(settled, settled);
  await flush();
  expect(invoke).toHaveBeenCalledTimes(outcomes.length + 1);
  for (const [index, receipt] of receipts.slice(0, outcomes.length).entries()) {
    if (index % 2 === 0) receipt.resolve(contract.ack);
    else receipt.reject(new Error('late invoke rejection'));
    answer(sent(index), fixture.panelRefreshError);
  }
  await flush();
  expect(settled).not.toHaveBeenCalled();
  answer(sent(outcomes.length));
  await replacement;
  expect(settled).toHaveBeenCalledExactlyOnceWith({ outcome: 'admitted' });
  expect(invoke).toHaveBeenCalledTimes(outcomes.length + 1);
});

it('refresh_setup_timeout_or_abort_never_invokes', async () => {
  const setup = held<() => void>();
  listen.mockImplementation((_name: string, receive: Handler) => {
    handler = receive;
    return setup.promise;
  });
  const port = createTauriPanelPort();
  const cancelled = new AbortController();
  const end = new AbortController();
  let live = true;
  const asks = [
    port.requestPanelRefresh(request, cancelled.signal),
    port.requestPanelRefresh(request, end.signal, () => live),
    port.requestPanelRefresh(request, end.signal),
  ].map((asked) => asked.catch((error: unknown) => error));
  cancelled.abort();
  live = false;
  await vi.advanceTimersByTimeAsync(4_999);
  const stillWaiting = vi.fn();
  void asks[2]?.then(stillWaiting);
  expect(stillWaiting).not.toHaveBeenCalled();
  await vi.advanceTimersByTimeAsync(1);
  await expect(Promise.all(asks)).resolves.toMatchObject([
    { message: 'The panel refresh was cancelled.' }, { message: timeout }, { message: timeout },
  ]);

  const retiredWatch = port.requestPanelRefresh(request, end.signal, () => live).catch((error: unknown) => error);
  await expect(retiredWatch).resolves.toMatchObject({ message: 'The panel refresh was cancelled.' });
  live = true;
  const watchRetiresDuringSetup = port.requestPanelRefresh(request, end.signal, () => live).catch((error: unknown) => error);
  live = false;
  const disconnecting = { ...request, hostId: 'other' as HostId };
  const retiresDuringSetup = port.requestPanelRefresh(disconnecting, end.signal);
  const rejected = expect(retiresDuringSetup).rejects.toMatchObject({ message: 'The host disconnected.' });
  emit({ kind: 'disconnected', hostId: disconnecting.hostId, nativeSession: disconnecting.nativeSession });
  await rejected;

  const replacement = port.requestPanelRefresh(request, end.signal);
  setup.resolve(() => undefined);
  await flush();
  await expect(watchRetiresDuringSetup).resolves.toMatchObject({ message: 'The panel refresh was cancelled.' });
  expect(invoke).toHaveBeenCalledTimes(1);
  answer(sent());
  await expect(replacement).resolves.toEqual({ outcome: 'admitted' });
});

it('refresh_wait_cap_and_scoped_retirement', async () => {
  const setup = held<() => void>();
  listen.mockImplementation((_name: string, receive: Handler) => {
    handler = receive;
    return setup.promise;
  });
  const port = createTauriPanelPort();
  const signal = new AbortController().signal;
  const pending = Array.from({ length: 4 }, () => port.requestPanelRefresh(request, signal));
  const retired = pending.map((asked) => expect(asked).rejects.toMatchObject({ message: 'The host disconnected.' }));
  await expect(port.requestPanelRefresh(request, signal)).rejects.toMatchObject({ message: 'Too many panel refresh requests.' });
  expect(invoke).not.toHaveBeenCalled();

  const newer = { ...request, nativeSession: parseDecimalU64('9007199254740996'), provenance: 'gesture' } as const;
  const other = { ...request, hostId: 'other' as HostId };
  const stillLive = vi.fn();
  const current = [port.requestPanelRefresh(newer, signal), port.requestPanelRefresh(other, signal)]
    .map((asked) => asked.then(stillLive, stillLive));
  setup.resolve(() => undefined);
  await flush();
  expect(invoke).toHaveBeenCalledTimes(6);
  expect(stillLive).not.toHaveBeenCalled(); // A resolved null receipt is not admission.
  const correct = { ...fixture.panelRefreshRequestedAdmitted, ...sent(4) };
  for (const wrong of [
    { hostId: other.hostId }, { nativeSession: request.nativeSession }, { space: '/elsewhere' },
    { panel: 'elsewhere' }, { token: 'f'.repeat(32) },
  ]) emit({ ...correct, ...wrong });
  emit({ kind: 'disconnected', hostId: request.hostId });
  emit({ kind: 'disconnected', hostId: request.hostId, nativeSession: request.nativeSession });
  await Promise.all(retired);
  await flush();
  expect(stillLive).not.toHaveBeenCalled();
  await expect(port.requestPanelRefresh(request, signal)).rejects.toMatchObject({ message: 'The host disconnected.' });
  answer(sent(4), fixture.panelRefreshRequestedIgnored);
  answer(sent(5));
  await Promise.all(current);
  expect(stillLive.mock.calls).toEqual([[{ outcome: 'ignored' }], [{ outcome: 'admitted' }]]);
  expect(invoke).toHaveBeenCalledTimes(6);
});

it('regenerates a colliding live token and releases only the failed invoke', async () => {
  const draws = [1, 1, 2, 3];
  const random = vi.spyOn(crypto, 'getRandomValues').mockImplementation((bytes) => {
    (bytes as Uint8Array).fill(draws.shift()!);
    return bytes;
  });
  invoke.mockResolvedValueOnce(null).mockRejectedValueOnce('native enqueue failed');
  const port = createTauriPanelPort();
  const signal = new AbortController().signal;
  const first = port.requestPanelRefresh(request, signal);
  await expect(port.requestPanelRefresh(request, signal)).rejects.toMatchObject({ message: 'native enqueue failed' });
  const { targetGeneration: _omitted, ...gesture } = request;
  const third = port.requestPanelRefresh({ ...gesture, provenance: 'gesture' }, signal);
  await flush();
  expect(random).toHaveBeenCalledTimes(4);
  expect(sent().token).toBe('01'.repeat(16));
  expect(sent(1).token).toBe('02'.repeat(16));
  expect(invoke).toHaveBeenNthCalledWith(3, command, { ...gesture, provenance: 'gesture', token: '03'.repeat(16) });
  answer(sent());
  answer(sent(2), fixture.panelRefreshRequestedIgnored);
  await expect(Promise.all([first, third])).resolves.toEqual([{ outcome: 'admitted' }, { outcome: 'ignored' }]);
});

it('does not share the legacy request-ID inbox with paging or generic errors', async () => {
  invoke.mockImplementation(async (name: string) =>
    name === 'request_page' ? fixture.panelRefreshRequestedAdmitted.request : null);
  const port = createTauriPanelPort();
  const refresh = port.requestPanelRefresh(request, new AbortController().signal);
  const page = vi.fn();
  const paged = port.requestPage(request.hostId, request.space, request.panel, 'cursor').then(page);
  await flush();
  answer(sent(invoke.mock.calls.findIndex(([name]) => name === command)));
  await expect(refresh).resolves.toEqual({ outcome: 'admitted' });
  expect(page).not.toHaveBeenCalled();
  emit({
    kind: 'page_requested', hostId: request.hostId, nativeSession: request.nativeSession,
    request: fixture.panelRefreshRequestedAdmitted.request, space: request.space, panel: request.panel,
    outcome: 'superseded',
  });
  await paged;
  expect(page).toHaveBeenCalledExactlyOnceWith({ outcome: 'superseded' });

  const state = vi.fn();
  const next = port.requestPanelRefresh(request, new AbortController().signal).then(state, state);
  await flush();
  const error = fixture.panelRefreshError;
  emit({ kind: 'error', hostId: request.hostId, request: error.request, code: error.code, message: error.message });
  await flush();
  expect(state).not.toHaveBeenCalled();
  answer(sent(2), error);
  await next;
  expect(state).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ code: error.code, message: error.message }));
});

it('sends a Retry (#425) with no result ID, naming the failed run and revision, in the exact contract shape', async () => {
  const { requestPanelRefreshRetryInvoke: retry } = JSON.parse(
    readFileSync(resolve(import.meta.dirname, '../fixtures/ipc-contract.json'), 'utf8'),
  ) as { requestPanelRefreshRetryInvoke: { args: PanelRefreshRequest & { token: string }; ack: null } };
  const { token, ...request } = retry.args;
  expect(request).not.toHaveProperty('resultId');
  expect(request).toHaveProperty('targetGeneration');
  expect(request).toHaveProperty('revision');
  vi.spyOn(crypto, 'getRandomValues').mockImplementation((bytes) => {
    (bytes as Uint8Array).set(token.match(/../g)!.map((byte) => parseInt(byte, 16)));
    return bytes;
  });
  const port = createTauriPanelPort();
  const pending = port.requestPanelRefresh(request, new AbortController().signal);
  await flush();
  expect(invoke).toHaveBeenCalledExactlyOnceWith(command, retry.args);
  answer(sent());
  await expect(pending).resolves.toEqual({ outcome: 'admitted' });
});
