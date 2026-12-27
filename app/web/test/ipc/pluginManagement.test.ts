import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { invoke } from '@tauri-apps/api/core';
import { listen, type Event } from '@tauri-apps/api/event';
import { createTauriPluginManagementPort } from '../../src/ipc/pluginManagement';
import { type DecimalU64, U64_MAX } from '../../src/model/ids';
import { type PluginOp, pluginHostTarget } from '../../src/model/pluginManagement';
import { HOST_A, HOST_B, host, snapshot } from '../support/snapshots';
import contract from '../fixtures/ipc-contract.json';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }));
vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn() }));

const local = host('local', HOST_A, { kind: 'connected' }, [], { id: 'herdr-core', instance: 'core-local' });
const remote = host('remote', HOST_B, { kind: 'connected' }, [], { id: 'fake', instance: null });
const reconnected = { ...remote, connectionNumber: '7' as DecimalU64 };
const target = pluginHostTarget(remote)!;

const list: PluginOp = { type: 'list' };
const confirm: PluginOp = { type: 'confirm', offer: U64_MAX };
const starter: PluginOp = {
  type: 'preview', of: { type: 'starter', target: { name: 'github', scope: { type: 'host' } } },
};
const folder = (path: string): PluginOp => ({ type: 'preview', of: { type: 'folder', folder: path } });

const listed = { type: 'listed', installed: [], starters: [], starters_missing: false, settings_unusable: false };
const done = { type: 'done', release: '1.0.0', guidance: null, needs_approval: false };
const busy = { type: 'refused', code: 'busy', message: null };

let receive: (event: Event<unknown>) => void;
const emit = (payload: unknown) => receive({ event: contract.pluginManagementEvent, id: 1, payload });
const receipt = (request: string, result: unknown, connectionNumber = '1') =>
  ({ hostId: HOST_B, connectionNumber, request, result });
const flush = () => new Promise((resolve) => setTimeout(resolve, 0));
const sent = () => vi.mocked(invoke).mock.calls.map(([, args]) => (args as { op: PluginOp }).op);

beforeEach(() => {
  vi.resetAllMocks();
  vi.mocked(listen).mockImplementation(async (name, listener) => {
    expect(name).toBe(contract.pluginManagementEvent);
    receive = listener as typeof receive;
    return () => undefined;
  });
  vi.mocked(invoke).mockImplementation(async () => String(vi.mocked(invoke).mock.calls.length));
});

afterEach(() => vi.useRealTimers());

function connectedPort() {
  const port = createTauriPluginManagementPort();
  port.hostsChanged(snapshot([local, remote]));
  return port;
}

it('invokes the shared command and reads every shared receipt', async () => {
  const port = connectedPort();
  const shared = contract.pluginManagementTarget;
  const named = { ...remote, hostId: shared.hostId as typeof HOST_B };
  port.hostsChanged(snapshot([named]));
  const from = pluginHostTarget(named)!;
  expect(from).toEqual(shared);
  for (const [index, { op, result }] of contract.pluginManagementCases.entries()) {
    const answer = port.request(from, op as PluginOp);
    const request = String(index + 1);
    await vi.waitFor(() => expect(invoke).toHaveBeenCalledTimes(index + 1));
    expect(invoke).toHaveBeenLastCalledWith(contract.commands.managePlugins, { ...shared, op });
    emit({ hostId: shared.hostId, connectionNumber: '1', request, result });
    await expect(answer).resolves.toEqual(result);
  }
});

it('matches a reply to its request, host and connection', async () => {
  const port = connectedPort();
  const answer = port.request(target, confirm);
  await flush();
  const other = { ...done, release: '9.9.9' };
  emit({ ...receipt('1', other), hostId: HOST_A });
  emit(receipt('1', other, '9'));
  emit(receipt('2', other));
  emit({ ...receipt('1', other), request: 1 });
  emit(receipt('1', done));
  await expect(answer).resolves.toEqual(done);
});

it('reports a failure or a malformed reply to its own request', async () => {
  const port = connectedPort();
  for (const [payload, code] of [
    [contract.pluginManagementFailure, 'internal'],
    [receipt('', done), 'malformed_reply'],
    [{ ...receipt('', listed), failure: contract.pluginManagementFailure.failure }, 'malformed_reply'],
  ] as const) {
    const call = port.request(target, list);
    await flush();
    emit({ ...payload, hostId: HOST_B, request: String(vi.mocked(invoke).mock.calls.length) });
    await expect(call).rejects.toMatchObject({ code, effect: 'unknown' });
  }
});

it('reports a commit whose connection is lost as unknown and never sends it again', async () => {
  const port = connectedPort();
  const commit = port.request(target, confirm);
  const lost = expect(commit).rejects.toMatchObject({ code: 'disconnected', effect: 'unknown' });
  await flush();
  const waiting = port.request(target, list);
  const unsent = expect(waiting).rejects.toMatchObject({ code: 'host_changed', effect: 'not_sent' });
  port.hostsChanged(snapshot([local, reconnected], '2'));
  await Promise.all([lost, unsent]);
  emit(receipt('1', done));
  const fresh = port.request(pluginHostTarget(reconnected)!, list);
  await flush();
  expect(sent()).toEqual([confirm, list]);
  emit(receipt('2', done, '1'));
  emit(receipt('2', listed, '7'));
  await expect(fresh).resolves.toEqual(listed);
});

it('keeps a sent commit through an abort and times it out as unknown', async () => {
  vi.useFakeTimers();
  const port = connectedPort();
  const cancel = new AbortController();
  const commit = port.request(target, confirm, { signal: cancel.signal });
  const timedOut = expect(commit).rejects.toMatchObject({ code: 'timeout', effect: 'unknown' });
  await vi.advanceTimersByTimeAsync(0);
  cancel.abort();
  await vi.advanceTimersByTimeAsync(30_000);
  await timedOut;
  expect(sent()).toEqual([confirm]);
});

it('sends nothing when a commit is given up before the listener is ready', async () => {
  let startListening!: () => void;
  vi.mocked(listen).mockReturnValueOnce(new Promise((resolve) => {
    startListening = () => resolve(() => undefined);
  }));
  const port = connectedPort();
  const cancel = new AbortController();
  const commit = port.request(target, confirm, { signal: cancel.signal });
  const given = expect(commit).rejects.toMatchObject({ code: 'host_changed', effect: 'not_sent' });
  cancel.abort();
  startListening();
  await given;
  expect(invoke).not.toHaveBeenCalled();
});

it('abandoned preview', async () => {
  const port = connectedPort();
  const closed = new AbortController();
  const slow = port.request(target, starter, { signal: closed.signal });
  const given = expect(slow).rejects.toMatchObject({ effect: 'not_sent' });
  await flush();
  closed.abort();
  await given;
  const reopened = port.request(target, list);
  await flush();
  expect(sent()).toEqual([starter]);
  emit(receipt('1', busy));
  await flush();
  expect(sent()).toEqual([starter, list]);
  emit(receipt('2', listed));
  await expect(reopened).resolves.toEqual(listed);
});

it('keeps one waiting read, the newest, behind a waiting commit', async () => {
  const port = connectedPort();
  const first = port.request(target, list);
  await flush();
  const older = port.request(target, starter);
  const superseded = expect(older).rejects.toMatchObject({ code: 'superseded', effect: 'not_sent' });
  const commit = port.request(target, confirm);
  const newest = port.request(target, folder('/work'));
  const second = port.request(target, confirm);
  await superseded;
  await expect(second).rejects.toMatchObject({ code: 'busy', effect: 'not_sent' });
  emit(receipt('1', listed));
  await expect(first).resolves.toEqual(listed);
  await flush();
  await expect(port.request(target, confirm)).rejects.toMatchObject({ code: 'busy' });
  emit(receipt('2', done));
  await expect(commit).resolves.toEqual(done);
  await flush();
  expect(sent()).toEqual([list, confirm, folder('/work')]);
  emit(receipt('3', busy));
  await expect(newest).resolves.toEqual(busy);
});

it('takes a panel approval as the next change, as soon as the commit is answered', async () => {
  const port = connectedPort();
  const approve: PluginOp = { type: 'approve_panels', panels: [{ space: '/work', panel: 'p', manifest_hash: 'aa', approved_hash: 'bb' }] };
  const approved = port.request(target, confirm).then(() => port.request(target, approve));
  await flush();
  await expect(port.request(target, approve)).rejects.toMatchObject({ code: 'busy', effect: 'not_sent' });
  emit(receipt('1', done));
  await flush();
  expect(sent()).toEqual([confirm, approve]);
  await expect(port.request(target, confirm)).rejects.toMatchObject({ code: 'busy' });
  emit(receipt('2', { type: 'panels_approved', not_approved: [] }));
  await expect(approved).resolves.toEqual({ type: 'panels_approved', not_approved: [] });
});

it('gives each host connection its own turn', async () => {
  const port = connectedPort();
  void port.request(target, list);
  void port.request(pluginHostTarget(local)!, list);
  await flush();
  expect(invoke).toHaveBeenCalledTimes(2);
});

it('starts a waiting request’s 30 seconds when it is sent', async () => {
  vi.useFakeTimers();
  const port = connectedPort();
  const first = port.request(target, list);
  const firstTimedOut = expect(first).rejects.toMatchObject({ code: 'timeout' });
  await vi.advanceTimersByTimeAsync(20_000);
  const second = port.request(target, starter);
  const settled = vi.fn();
  second.then(settled, settled);
  await vi.advanceTimersByTimeAsync(10_000);
  await firstTimedOut;
  expect(sent()).toEqual([list, starter]);
  await vi.advanceTimersByTimeAsync(29_999);
  expect(settled).not.toHaveBeenCalled();
  await vi.advanceTimersByTimeAsync(1);
  expect(settled).toHaveBeenCalled();
});

it('gives up a waiting commit or read before it is sent', async () => {
  const port = connectedPort();
  const first = port.request(target, list);
  await flush();
  for (const op of [confirm, starter]) {
    const cancel = new AbortController();
    const waiting = port.request(target, op, { signal: cancel.signal });
    const given = expect(waiting).rejects.toMatchObject({ code: 'host_changed', effect: 'not_sent' });
    cancel.abort();
    await given;
  }
  await expect(port.request(target, list, { signal: AbortSignal.abort() })).rejects.toMatchObject({ effect: 'not_sent' });
  const fenced = port.request(target, confirm, { isCurrent: () => false });
  const refused = expect(fenced).rejects.toMatchObject({ effect: 'not_sent' });
  emit(receipt('1', listed));
  await first;
  await refused;
  expect(sent()).toEqual([list]);
});

it('refuses a folder over 4,096 bytes without sending it', async () => {
  const port = connectedPort();
  for (const path of [`/${'a'.repeat(4096)}`, `/${'é'.repeat(2048)}`]) {
    await expect(port.request(target, folder(path))).rejects.toMatchObject({
      code: 'invalid_request', effect: 'not_sent',
    });
  }
  void port.request(target, folder(`/${'a'.repeat(4095)}`));
  await flush();
  expect(invoke).toHaveBeenCalledTimes(1);
});
