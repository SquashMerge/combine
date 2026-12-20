import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { createTauriPanelPort } from '../../src/ipc/panels';
import type { RelatedDetailSource, RelatedSelectionMutation } from '../../src/model/panels';

const { invoke, listen } = vi.hoisted(() => ({ invoke: vi.fn(), listen: vi.fn() }));
vi.mock('@tauri-apps/api/core', () => ({ invoke }));
vi.mock('@tauri-apps/api/event', () => ({ listen }));

const fixture = JSON.parse(readFileSync(resolve(import.meta.dirname, '../fixtures/related-ref-ipc.json'), 'utf8'));
const { selection, applied, sourceError, opened, unavailable, snapshot, adopt } = fixture;
const { detail: { token, ...source }, ...mutation } = selection.args as RelatedSelectionMutation & {
  detail: RelatedDetailSource & { token: string };
};
const { hostId, space, nativeSession } = mutation;
let emit: (payload: unknown) => void;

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
  invoke.mockReset().mockImplementation(async (command) => command === selection.command ? selection.ack : null);
});

afterEach(() => {
  vi.restoreAllMocks();
  vi.useRealTimers();
});

async function intake(sourceProof = source) {
  const port = createTauriPanelPort();
  const outcome = vi.fn();
  const state = vi.fn();
  const owner = port.beginDetail!({ hostId, space, nativeSession }, sourceProof, state, outcome);
  const receipts = vi.fn();
  await port.onPanelsEvent((event) => {
    if (event.kind !== 'selection_reply') return;
    receipts(event);
    owner.receipt(event);
  });
  return { owner, receipts, outcome, state };
}

it('uses the native private locator shape and adopts only the matching committed receipt and snapshot', async () => {
  const { owner, receipts } = await intake();
  const adoption = owner.adopt(() => true);
  const ack = owner.enqueue(mutation, () => true);
  await Promise.resolve();
  expect(invoke).toHaveBeenCalledExactlyOnceWith(selection.command, selection.args);
  // Native may push before invoke's acknowledgement. Neither another activation nor a
  // receipt for a different mutation can complete the proposal.
  emit({ ...snapshot, activation: '8' });
  emit({ ...applied, mutation: 'different' });
  emit(opened);
  await expect(ack).resolves.toBe('9');
  emit(snapshot);
  await vi.advanceTimersByTimeAsync(0);
  expect(invoke).toHaveBeenCalledTimes(1);
  emit(applied);
  await expect(adoption).resolves.toMatchObject([{ panel: '@detail/8/0', title: 'Pull request detail' }]);
  expect(invoke).toHaveBeenLastCalledWith(adopt.command, adopt.args);
  expect(receipts).toHaveBeenLastCalledWith(applied);
  expect(owner.activation).toBe('9');
  expect(owner.claim()).not.toBeNull();
  owner.retire();
});

it('sends a placed locator without private activation, generation or row fields', async () => {
  const placed = {
    sourcePanel: 'issues', firstResultId: source.firstResultId, related: { list: 'detail', index: 0 },
  } as const;
  const { owner } = await intake(placed);
  await expect(owner.enqueue(mutation, () => true)).resolves.toBe('9');
  expect(invoke).toHaveBeenCalledExactlyOnceWith(selection.command, { ...mutation, detail: { ...placed, token } });
  owner.retire();
});

it('consumes the native correlated error with an empty key without adoption or resend', async () => {
  const { owner, receipts, outcome } = await intake();
  const adoption = owner.adopt(() => true).catch((cause: unknown) => cause);
  await owner.enqueue(mutation, () => true);
  emit(sourceError);
  expect(await adoption).toBeInstanceOf(Error);
  emit(snapshot);
  expect(receipts).toHaveBeenCalledExactlyOnceWith(sourceError);
  expect(outcome).not.toHaveBeenCalled();
  expect(owner.claim()).toBeNull();
  expect(invoke.mock.calls).toEqual([
    [selection.command, selection.args],
    [adopt.command, { ...adopt.args, call: { type: 'retire' } }],
  ]);
});

it('disarmed related proof never falls back to ordinary selection', async () => {
  const { owner } = await intake();
  await expect(owner.enqueue(mutation, () => false)).rejects.toThrow('no longer available');
  expect(invoke).not.toHaveBeenCalled();
});

it('reports accepted unavailability but cannot adopt from an unrelated snapshot', async () => {
  const { owner, outcome, state } = await intake();
  const adoption = owner.adopt(() => true).catch((cause: unknown) => cause);
  await owner.enqueue(mutation, () => true);
  emit(applied);
  emit({ ...snapshot, activation: '8' });
  emit(unavailable);
  expect(await adoption).toBeInstanceOf(Error);
  expect(outcome).toHaveBeenCalledExactlyOnceWith('unavailable');
  expect(state).not.toHaveBeenCalled();
  expect(invoke).not.toHaveBeenCalledWith(adopt.command, adopt.args);
});
