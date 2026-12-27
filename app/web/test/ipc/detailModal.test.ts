import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { createTauriPanelPort } from '../../src/ipc/panels';
import type { DetailActivation } from '../../src/ipc/port';
import { parseDecimalU64 } from '../../src/model/ids';
import { type DetailScope, type DetailSource, type SelectionMutation, parseDetailEvent } from '../../src/model/panels';

const { invoke, listen } = vi.hoisted(() => ({ invoke: vi.fn(), listen: vi.fn() }));
vi.mock('@tauri-apps/api/core', () => ({ invoke }));
vi.mock('@tauri-apps/api/event', () => ({ listen }));

const fixture = (name: string) => JSON.parse(readFileSync(resolve(import.meta.dirname, '../fixtures', name), 'utf8'));
type InvokeCase = { args: Record<string, unknown>; ack: string | null };
const ipcContract = fixture('ipc-contract.json');
const {
  detailSelectionInvoke: selection, detailModalCallInvokes: calls, commands,
} = ipcContract as {
  detailSelectionInvoke: { args: SelectionMutation & { detail: DetailSource & { token: string } }; ack: string };
  detailModalCallInvokes: Record<string, InvokeCase>;
  commands: Record<string, string>;
};
const events = { ...fixture('panels-event.json'), detailModal: ipcContract.detailModal };
const { detail: { token, ...source }, ...mutation } = selection.args;
const scope: DetailScope = { hostId: mutation.hostId, space: mutation.space, nativeSession: mutation.nativeSession };
let emit: (payload: unknown) => void;
const flush = () => vi.advanceTimersByTimeAsync(0);

beforeEach(() => {
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout', 'performance'] });
  listen.mockReset().mockImplementation(async (_name, handler) => {
    emit = (payload) => handler({ payload });
    return () => undefined;
  });
  vi.spyOn(crypto, 'getRandomValues').mockImplementation((bytes) => {
    (bytes as Uint8Array).set(token.match(/../g)!.map((byte) => parseInt(byte, 16)));
    return bytes;
  });
  invoke.mockReset().mockImplementation(async (command, args) =>
    command === commands.setSelection ? selection.ack : calls[args.call.type]?.ack);
});

afterEach(() => {
  vi.restoreAllMocks();
  vi.useRealTimers();
});

it('hands a failed detail view the plugin whose sources need approval', () => {
  expect(parseDetailEvent(events.detailModal.stateActive)).toMatchObject({
    event: { views: [{ plugin: { sourceApproval: { name: 'gh', scope: { type: 'host' } } } }] },
  });
});

it('adopts only after the ordinary selection receipt has reduced', async () => {
  const port = createTauriPanelPort();
  const changed = vi.fn();
  const owner = port.beginDetail!(scope, source, changed);
  const stop = await port.onPanelsEvent((event) => { if (event.kind === 'selection_reply') owner.receipt(event); });
  const opening = owner.adopt(() => true);
  await owner.enqueue(mutation, () => true);
  expect(invoke).toHaveBeenCalledExactlyOnceWith(commands.setSelection, selection.args);
  emit(events.detailModal.stateActive);
  emit(events.detailModal.admissionOpened);
  await flush();
  expect(invoke).not.toHaveBeenCalledWith(commands.detailModalCall, calls.adopt!.args);
  emit(events.selectionApplied);
  await expect(opening).resolves.toMatchObject([{ panel: '@detail/7/0', state: 'failed', title: 'Issue detail' }]);
  expect(owner.claim()).not.toBeNull();
  expect(invoke).toHaveBeenLastCalledWith(commands.detailModalCall, calls.adopt!.args);
  owner.retire();
  expect(invoke).toHaveBeenLastCalledWith(commands.detailModalCall, calls.retire!.args);
  expect(changed).toHaveBeenCalledExactlyOnceWith([]);
  stop();
});

async function openDetail(claim = true) {
  const port = createTauriPanelPort();
  const changed = vi.fn();
  const owner = port.beginDetail!(scope, source, changed);
  const ordinary = vi.fn();
  const stop = await port.onPanelsEvent((event) => {
    ordinary(event);
    if (event.kind === 'selection_reply') owner.receipt(event);
  });
  const opening = owner.adopt(() => true);
  const ack = owner.enqueue(mutation, () => true);
  // A state and an admission may precede the enqueue acknowledgement.
  await Promise.resolve();
  emit(events.detailModal.stateActive);
  emit(events.selectionApplied);
  emit(events.detailModal.admissionOpened);
  await ack;
  await opening;
  if (claim) expect(owner.claim()).not.toBeNull();
  return { owner, changed, ordinary, stop };
}

it('still checks the original deadline at the UI focus claim even if its timer has not run', async () => {
  const deadline = performance.now() + 5_000;
  const { owner, ordinary, stop } = await openDetail(false);
  // Simulate a delayed commit while the timer callback is still waiting in the event loop.
  vi.spyOn(performance, 'now').mockReturnValue(deadline);
  expect(owner.claim()).toBeNull();
  expect(invoke).toHaveBeenLastCalledWith(commands.detailModalCall, calls.retire!.args);
  expect(ordinary).toHaveBeenCalledExactlyOnceWith(events.selectionApplied);
  stop();
});

it('cannot claim after the same activation retires between adoption and focus', async () => {
  const { owner, changed, ordinary, stop } = await openDetail(false);
  emit(events.detailModal.stateRetired);
  expect(owner.claim()).toBeNull();
  expect(changed).toHaveBeenCalledExactlyOnceWith([]);
  expect(ordinary).toHaveBeenCalledExactlyOnceWith(events.selectionApplied);
  stop();
});

it.each([
  ['refused', events.selectionRefused, events.detailModal.admissionRefused],
  ['pinned', events.selectionApplied, {
    ...events.detailModal.admissionOpened, event: { ...events.detailModal.admissionOpened.event, detailOutcome: 'pinned' },
  }],
])('consumes the real %s admission shape without adopting or suppressing the selection receipt', async (_name, receipt, snapshot) => {
  const port = createTauriPanelPort();
  const changed = vi.fn();
  const ordinary = vi.fn();
  const owner = port.beginDetail!(scope, source, changed);
  const stop = await port.onPanelsEvent(ordinary);
  const opening = owner.adopt(() => true).catch((cause: unknown) => cause);
  await owner.enqueue(mutation, () => true);
  emit(events.detailModal.stateActive);
  emit(receipt);
  emit(snapshot);
  expect(await opening).toBeInstanceOf(Error);
  owner.receipt(ordinary.mock.calls[0]![0]);
  expect(owner.claim()).toBeNull();
  expect(invoke).not.toHaveBeenCalledWith(commands.detailModalCall, calls.adopt!.args);
  expect(changed).not.toHaveBeenCalled();
  expect(ordinary).toHaveBeenCalledExactlyOnceWith(receipt);
  stop();
});

const handle = '@detail/7/0';
const hash = 'ef'.repeat(32);
const manifest = 'cd'.repeat(32);
const resultId = parseDecimalU64('9007199254740993');
const targetGeneration = parseDecimalU64('18446744073709551614');
const requests = {
  get_panel_result: (port: DetailActivation['port']) => port.fetchResult(scope.hostId, scope.space, handle, resultId, true),
  get_kind: (port: DetailActivation['port']) => port.fetchKind(scope.hostId, hash),
  get_execution_manifest: (port: DetailActivation['port']) => port.fetchExecutionManifest(scope.hostId, scope.space, handle),
  approve_panel: (port: DetailActivation['port']) => port.approvePanel(scope.hostId, scope.space, handle, manifest),
  request_panel_refresh: (port: DetailActivation['port']) => port.requestPanelRefresh(
    { ...scope, panel: handle, resultId, targetGeneration, provenance: 'gesture' }, new AbortController().signal),
  request_page: (port: DetailActivation['port']) => port.requestPage(scope.hostId, scope.space, handle, 'next'),
};
type Operation = keyof typeof requests;
const operations = Object.keys(requests) as Operation[];

it.each([
  ['refreshAdmitted', { outcome: 'admitted' }, 'pagePublished', { outcome: 'published', resultId: '9007199254740995' }],
  ['refreshIgnored', { outcome: 'ignored' }, 'pageFailed', { outcome: 'failed', code: 'loader_failed', message: 'the loader exited with status 1' }],
  ['refreshIgnored', { outcome: 'ignored' }, 'pageSuperseded', { outcome: 'superseded' }],
  ['refreshIgnored', { outcome: 'ignored' }, 'pageRefused', { outcome: 'refused', code: 'not_offered',
    message: "the cursor isn't the panel's next page; the list has changed since it was shown" }],
] as const)('uses exact invoke and reply shapes for %s and %s', async (refresh, refreshOutcome, page, pageOutcome) => {
  const { owner, changed, ordinary, stop } = await openDetail();
  const answers = ['result', 'kind', 'manifest', 'approved', refresh, page];
  const expected = [
    expect.objectContaining({ resultId, panel: handle, space: scope.space }),
    JSON.parse(events.detailModal.kind.event.payload.definitionJson),
    expect.objectContaining({ panel: handle, manifestHash: manifest, unapprovedSettings: ['gh.state'] }),
    undefined,
    refreshOutcome,
    pageOutcome,
  ];
  for (const [i, operation] of operations.entries()) {
    const pending = requests[operation](owner.port);
    expect(invoke).toHaveBeenLastCalledWith(commands.detailModalCall, calls[operation]!.args);
    emit(events.detailModal[answers[i]!]);
    await expect(pending).resolves.toEqual(expected[i]);
  }
  emit(events.detailModal.stateRetired);
  expect(changed).toHaveBeenCalledExactlyOnceWith([]);
  expect(ordinary.mock.calls.map(([event]) => event.kind)).toEqual(['selection_reply']);
  stop();
});

it('rejects all six operation-specific diagnostics without falling through to public listeners', async () => {
  const { owner, ordinary, stop } = await openDetail();
  for (const operation of operations) {
    const result = requests[operation](owner.port);
    const fixture = events.detailModal.errors[operation];
    emit(fixture);
    await expect(result).rejects.toMatchObject({ code: fixture.event.code, message: fixture.event.message });
  }
  expect(ordinary).toHaveBeenCalledTimes(1);
  owner.retire();
  stop();
});

it('does not settle across owner, activation, call, operation, kind hash or enqueue acknowledgement', async () => {
  const { owner, stop } = await openDetail();
  const result = requests.get_panel_result(owner.port);
  emit(events.detailModal.result);
  await result;
  const kind = events.detailModal.kind;
  const done = vi.fn();
  const pending = requests.get_kind(owner.port).then(done);
  for (const patch of [{ hostId: 'wrong' }, { space: '/elsewhere' }, { nativeSession: '2' }, { activation: '1' }, { token: 'a'.repeat(32) }]) {
    emit({ ...kind, ...patch });
  }
  for (const patch of [{ callId: 3 }, { operation: 'get_panel_result' }]) {
    emit({ ...kind, event: { ...kind.event, ...patch } });
  }
  for (const patch of [{ hash: 'ab'.repeat(32) }, { request: '34' }, { request: 9223372036854775812 }]) {
    emit({ ...kind, event: { ...kind.event, payload: { ...kind.event.payload, ...patch } } });
  }
  await flush();
  expect(done).not.toHaveBeenCalled();
  emit(kind);
  await pending;
  expect(done).toHaveBeenCalledTimes(1);
  owner.retire();
  stop();
});

it('retires an in-flight selection immediately and again after acknowledgement without losing its receipt', async () => {
  let queued!: (ack: string) => void;
  invoke.mockImplementation((command) => command === commands.setSelection
    ? new Promise<string>((resolve) => { queued = resolve; }) : Promise.resolve(null));
  const port = createTauriPanelPort();
  const state = vi.fn();
  const owner = port.beginDetail!(scope, source, state);
  const ordinary = vi.fn();
  const stop = await port.onPanelsEvent(ordinary);
  const opening = owner.adopt(() => true).catch((error: unknown) => error);
  const selectionAck = owner.enqueue(mutation, () => true);
  await flush();
  owner.retire();
  expect(invoke).toHaveBeenLastCalledWith(commands.detailModalCall, calls.retire!.args);
  emit(events.detailModal.admissionOpened);
  emit(events.detailModal.stateActive);
  emit(events.selectionApplied);
  queued(selection.ack);
  await expect(selectionAck).resolves.toBe(selection.ack);
  expect(invoke.mock.calls).toEqual([
    [commands.setSelection, selection.args],
    [commands.detailModalCall, calls.retire!.args],
    [commands.detailModalCall, calls.retire!.args],
  ]);
  expect(ordinary).toHaveBeenCalledExactlyOnceWith(events.selectionApplied);
  expect(state).not.toHaveBeenCalled();
  expect(await opening).toBeInstanceOf(Error);
  stop();
});

it('strips detail when disarmed before native invoke, and never opens behind readiness', async () => {
  let ready!: () => void;
  listen.mockImplementation(() => new Promise<void>((resolve) => { ready = resolve; }));
  const port = createTauriPanelPort();
  const owner = port.beginDetail!(scope, source, vi.fn());
  const wait = owner.enqueue(mutation, () => true);
  owner.retire();
  ready();
  await expect(wait).resolves.toBe(selection.ack);
  expect(invoke).toHaveBeenCalledExactlyOnceWith(commands.setSelection, mutation);
});

it('expires at five seconds even when the adopt invoke has not come back', async () => {
  let resolveAdoption!: (ack: null) => void;
  invoke.mockImplementation((command, args) => command === commands.setSelection
    ? Promise.resolve(selection.ack) : args.call.type === 'adopt'
      ? new Promise<null>((resolve) => { resolveAdoption = resolve; }) : Promise.resolve(null));
  const port = createTauriPanelPort();
  const onState = vi.fn();
  const owner = port.beginDetail!(scope, source, onState);
  const opened = vi.fn();
  const failed = vi.fn();
  const opening = owner.adopt(() => true).then(opened, failed);
  await owner.enqueue(mutation, () => true);
  owner.receipt(events.selectionApplied);
  emit(events.detailModal.stateActive);
  emit(events.detailModal.admissionOpened);
  await vi.advanceTimersByTimeAsync(4_999);
  expect(invoke).toHaveBeenLastCalledWith(commands.detailModalCall, calls.adopt!.args);
  expect(failed).not.toHaveBeenCalled();
  await vi.advanceTimersByTimeAsync(1);
  expect(failed).toHaveBeenCalledTimes(1);
  expect(invoke).toHaveBeenLastCalledWith(commands.detailModalCall, calls.retire!.args);
  resolveAdoption(null);
  await opening;
  expect(opened).not.toHaveBeenCalled();
  expect(onState).not.toHaveBeenCalled();
});

it('sends each call once the app has taken the one before, in the order of their IDs', async () => {
  const { owner, stop } = await openDetail();
  const { hostId, space } = scope;
  const taken: ((ack: string) => void)[] = [];
  invoke.mockClear().mockImplementation(() => new Promise((resolve) => { taken.push(resolve); }));
  const sent = () => invoke.mock.calls.map(([, { call }]) => [call.callId, call.panel]);
  const approve = (at: number) => owner.port.approvePanel(hostId, space, `@detail/7/${at}`, 'a'.repeat(64));
  const given = new AbortController();
  const first = [approve(0), approve(1)];
  const dropped = owner.port.fetchKind(hostId, 'b'.repeat(64), given.signal).catch((cause: unknown) => cause);
  const settled = Promise.allSettled([...first, approve(2)]);
  await flush();
  expect(sent()).toEqual([[1, '@detail/7/0']]);
  taken[0]!('9223372036854775811');
  await flush();
  // The daemon hasn't answered the first; the app has only taken it.
  expect(sent()).toEqual([[1, '@detail/7/0'], [2, '@detail/7/1']]);
  given.abort();
  expect(await dropped).toBeInstanceOf(Error);
  taken[1]!('9223372036854775812');
  await flush();
  expect(sent()).toEqual([[1, '@detail/7/0'], [2, '@detail/7/1'], [4, '@detail/7/2']]);
  owner.retire();
  expect((await settled).map(({ status }) => status)).toEqual(['rejected', 'rejected', 'rejected']);
  stop();
});

it('sends nothing that still waited when the popup ends', async () => {
  const { owner, stop } = await openDetail();
  let take!: (ack: string) => void;
  invoke.mockClear().mockImplementationOnce(() => new Promise((resolve) => { take = resolve; }));
  const settled = Promise.allSettled([0, 1].map((at) =>
    owner.port.approvePanel(scope.hostId, scope.space, `@detail/7/${at}`, 'a'.repeat(64))));
  owner.retire();
  take('9223372036854775811');
  await settled;
  await flush();
  expect(invoke.mock.calls.map(([, { call }]) => call.type)).toEqual(['approve_panel', 'retire']);
  stop();
});

it('only exact disconnects end outstanding private waits; tagged late replies are not public', async () => {
  const { owner, changed, ordinary, stop } = await openDetail();
  const settled = vi.fn();
  const result = requests.get_panel_result(owner.port).then(settled, settled);
  emit({ kind: 'disconnected', hostId: scope.hostId, nativeSession: '0' });
  await flush();
  expect(settled).not.toHaveBeenCalled();
  emit({ kind: 'disconnected', ...scope });
  await result;
  expect(settled.mock.calls[0]?.[0]).toBeInstanceOf(Error);
  expect(changed).toHaveBeenCalledExactlyOnceWith([]);
  emit(events.detailModal.result);
  expect(ordinary.mock.calls.map(([event]) => event.kind)).toEqual(['selection_reply', 'disconnected', 'disconnected']);
  stop();
});

it('sends a private Retry (#425) with no result ID, naming the failed run, over the detail modal call', async () => {
  const { owner, stop } = await openDetail();
  const pending = owner.port.requestPanelRefresh(
    { ...scope, panel: handle, targetGeneration, provenance: 'gesture' }, new AbortController().signal);
  const { resultId: _resultId, ...retry } = calls.request_panel_refresh!.args.call as Record<string, unknown>;
  expect(invoke).toHaveBeenLastCalledWith(commands.detailModalCall, {
    ...calls.request_panel_refresh!.args, call: { ...retry, callId: 1 },
  });
  expect(Object.keys(invoke.mock.lastCall![1].call)).not.toContain('resultId');
  const admitted = events.detailModal.refreshAdmitted;
  emit({ ...admitted, event: { ...admitted.event, callId: 1 } });
  await expect(pending).resolves.toEqual({ outcome: 'admitted' });
  stop();
});
