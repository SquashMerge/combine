import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { invoke } from '@tauri-apps/api/core';
import { listen, type Event } from '@tauri-apps/api/event';
import { createTauriSpaceManagementPort } from '../../src/ipc/spaceManagement';
import { type DecimalU64, U64_MAX } from '../../src/model/ids';
import { managementTarget } from '../../src/model/spaceManagement';
import { HOST_A, HOST_B, host, snapshot } from '../support/snapshots';
import contract from '../fixtures/ipc-contract.json';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }));
vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn() }));

const local = host('local', HOST_A, { kind: 'connected' }, [], { id: 'herdr-core', instance: 'core-local' });
const remote = host('remote', HOST_B, { kind: 'connected' }, [], { id: 'herdr-core', instance: 'core-a' });
const target = managementTarget(remote)!;
const close = { type: 'close', space: 'sp1', offer: U64_MAX } as const;

let receive: (event: Event<unknown>) => void;
const emit = (payload: unknown) => receive({ event: contract.spaceManagementEvent, id: 1, payload });

beforeEach(() => {
  vi.resetAllMocks();
  vi.mocked(listen).mockImplementation(async (name, listener) => {
    expect(name).toBe(contract.spaceManagementEvent);
    receive = listener as typeof receive;
    return () => undefined;
  });
});

afterEach(() => vi.useRealTimers());

function connectedPort() {
  const port = createTauriSpaceManagementPort();
  port.hostsChanged(snapshot([local, remote]));
  return port;
}

it('correlates_only_originating_session', async () => {
  vi.mocked(invoke).mockResolvedValue(contract.spaceManagementInvoke.ack);
  const port = connectedPort();
  const result = port.request(target, close);
  await vi.waitFor(() => expect(invoke).toHaveBeenCalledWith(
    contract.commands.manageHerdrSpaces, contract.spaceManagementInvoke.args,
  ));
  const receipt = contract.spaceManagementReceipt;
  const unrelated = { ...receipt.result, remaining: [], message: 'Wrong receipt' };
  emit({ ...receipt, hostId: HOST_A, result: unrelated });
  emit({ ...receipt, connectionNumber: '9', result: unrelated });
  emit({ ...receipt, request: 2, result: unrelated });
  emit({ ...receipt, request: '02', result: unrelated });
  emit(receipt);
  await expect(result).resolves.toEqual(receipt.result);

  vi.mocked(invoke).mockImplementationOnce(async () => {
    emit({ ...receipt, request: '3' });
    return '3';
  });
  await expect(port.request(target, close)).resolves.toEqual(receipt.result);
});

it('channels generic and matchable malformed replies to this waiter only', async () => {
  const port = connectedPort();
  for (const [payload, code] of [
    [contract.spaceManagementFailure, 'internal'],
    [{ ...contract.spaceManagementReceipt, result: { type: 'closed', space: { id: 'neighbor', name: 'Neighbor', folder: '/work' }, ended_count: 0 } }, 'malformed_reply'],
    [{ ...contract.spaceManagementReceipt, result: {
      ...contract.spaceManagementReceipt.result,
      remaining: [{ id: 'hc:t2', created_ms: 9007199254740992, name: 'Shell', outcome: 'unknown' }],
    } }, 'malformed_reply'],
  ] as const) {
    const request = String(3 + vi.mocked(invoke).mock.calls.length);
    vi.mocked(invoke).mockImplementationOnce(async () => {
      emit({ ...payload, request });
      return request;
    });
    await expect(port.request(target, close)).rejects.toMatchObject({ code, effect: 'unknown' });
  }
  vi.mocked(invoke).mockImplementationOnce(async () => {
    emit({ ...contract.spaceManagementReceipt, request: '6', result: { type: 'inventory', spaces: null } });
    return '6';
  });
  await expect(port.request(target, { type: 'inventory' })).rejects.toMatchObject({ code: 'malformed_reply' });
});

it('mutation_disconnect_is_unknown', async () => {
  const port = connectedPort();
  vi.mocked(invoke).mockResolvedValueOnce('2').mockImplementationOnce(async () => {
    const receipt = contract.spaceManagementReceipt;
    emit(receipt);
    emit({ ...receipt, connectionNumber: '7', result: { type: 'inventory', spaces: [] } });
    return '2';
  });
  const write = port.request(target, close);
  const rejected = expect(write).rejects.toMatchObject({ code: 'disconnected', effect: 'unknown' });
  await vi.waitFor(() => expect(invoke).toHaveBeenCalledTimes(1));
  const reconnected = { ...remote, connectionNumber: '7' as DecimalU64 };
  port.hostsChanged(snapshot([local, reconnected], '2'));
  await rejected;
  await expect(port.request(managementTarget(reconnected)!, { type: 'inventory' })).resolves.toEqual({
    type: 'inventory', spaces: [],
  });
  expect(invoke).toHaveBeenCalledTimes(2);
});

it('keeps stored folders distinct from paths that can authorize a shell', async () => {
  const port = connectedPort();
  const badFolder = { id: 'sp1', name: 'Old entry', folder: 'relative/old' };
  const goodFolder = { id: 'sp2', name: 'Current entry', folder: '/work' };
  const inventory = { type: 'inventory', spaces: [badFolder, goodFolder] };
  function reply(result: object) {
    vi.mocked(invoke).mockImplementationOnce(async () => {
      const request = String(vi.mocked(invoke).mock.calls.length);
      emit({ ...contract.spaceManagementReceipt, request, result });
      return request;
    });
  }
  reply(inventory);
  await expect(port.request(target, { type: 'inventory' })).resolves.toEqual(inventory);
  const inspection = { type: 'space_inspection', space: badFolder, empty: true, offer: U64_MAX };
  reply(inspection);
  await expect(port.request(target, { type: 'inspect_space', space: badFolder.id }))
    .rejects.toMatchObject({ code: 'malformed_reply' });
  reply({ type: 'directory', path: badFolder.folder, parent: null, entries: [], truncated: false });
  await expect(port.request(target, { type: 'browse', path: badFolder.folder })).rejects.toMatchObject({ code: 'malformed_reply' });
  const closed = { type: 'closed', space: badFolder, ended_count: 0 };
  reply(closed);
  await expect(port.request(target, close)).resolves.toEqual(closed);
});

it('does not send before listening or after losing authority, and preserves native not_sent', async () => {
  let startListening!: () => void;
  vi.mocked(listen).mockReturnValueOnce(new Promise((resolve) => {
    startListening = () => resolve(() => undefined);
  }));
  const port = connectedPort();
  const cancel = new AbortController();
  const read = port.request(target, { type: 'inventory' }, { signal: cancel.signal });
  cancel.abort();
  await expect(read).rejects.toMatchObject({ effect: 'not_sent' });
  expect(invoke).not.toHaveBeenCalled();
  const changed = port.request(target, close);
  port.hostsChanged(snapshot([local, { ...remote, backend: { id: 'herdr-core', instance: null } }], '2'));
  startListening();
  await expect(changed).rejects.toMatchObject({ effect: 'not_sent' });
  expect(invoke).not.toHaveBeenCalled();
  port.hostsChanged(snapshot([local, remote], '3'));
  vi.mocked(invoke).mockRejectedValueOnce({ code: 'busy', effect: 'not_sent', message: 'Queue full' });
  await expect(port.request(target, close)).rejects.toMatchObject({ code: 'busy', effect: 'not_sent' });
});

it('does not replay a timed-out mutation, even if invoke itself has not acknowledged', async () => {
  vi.useFakeTimers();
  vi.mocked(invoke).mockReturnValueOnce(new Promise(() => undefined));
  const port = connectedPort();
  const write = port.request(target, close);
  const rejection = expect(write).rejects.toMatchObject({ code: 'timeout', effect: 'unknown' });
  await vi.advanceTimersByTimeAsync(29_999);
  expect(invoke).toHaveBeenCalledTimes(1);
  await vi.advanceTimersByTimeAsync(1);
  await rejection;
  emit(contract.spaceManagementReceipt);
  expect(invoke).toHaveBeenCalledTimes(1);
});
