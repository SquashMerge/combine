import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { beforeEach, expect, it, vi } from 'vitest';
import { createTauriSetupPort } from '../../src/ipc/setup';
import { parseSetupState } from '../../src/model/setup';

const { invoke, listen } = vi.hoisted(() => ({ invoke: vi.fn(), listen: vi.fn() }));
vi.mock('@tauri-apps/api/core', () => ({ invoke }));
vi.mock('@tauri-apps/api/event', () => ({ listen }));

interface Sent { revision: number; task?: string; now: Record<string, unknown> }
const contract = JSON.parse(readFileSync(resolve(import.meta.dirname, '..', 'fixtures', 'ipc-contract.json'), 'utf8')) as {
  commands: Record<string, string>;
  setupEvent: string;
  setupRequestedEvent: string;
  planSetupInvokes: { thisMac: unknown; removal: unknown };
  setupStates: Sent[];
};
const sent = (kind: string): Sent => contract.setupStates.find((state) => state.now['kind'] === kind)!;

beforeEach(() => {
  invoke.mockReset();
  listen.mockReset();
});

it('sends the commands of the shared ipc contract fixture', async () => {
  const port = createTauriSetupPort();
  invoke.mockResolvedValueOnce(sent('idle')).mockResolvedValue(null);
  expect(await port.state()).toEqual({ revision: 2, task: 'set_up', now: { kind: 'idle' } });
  await port.look('this_mac');
  await port.look('removal');
  await port.run('p1');
  expect(invoke.mock.calls).toEqual([
    [contract.commands['setupState']],
    [contract.commands['planSetup'], contract.planSetupInvokes.thisMac],
    [contract.commands['planSetup'], contract.planSetupInvokes.removal],
    [contract.commands['runSetup'], { id: 'p1' }],
  ]);
});

it('reads every state of the fixture from the event, and hands on one it can’t read', async () => {
  const heard = vi.fn();
  const invalid = vi.fn();
  await createTauriSetupPort().onState(heard, invalid);
  expect(listen.mock.calls[0]![0]).toBe(contract.setupEvent);
  const say = listen.mock.calls[0]![1] as (event: unknown) => void;
  for (const payload of contract.setupStates) say({ payload });
  expect(invalid).not.toHaveBeenCalled();
  expect(heard.mock.calls.map(([state]) => (state as { now: { kind: string } }).now.kind)).toEqual([
    'unavailable', 'idle', 'looking', 'is_set_up', 'planned', 'running', 'added', 'not_added', 'failed', 'failed',
    'planned', 'updated', 'planned', 'removed',
  ]);
  expect(heard.mock.calls[4]![0]).toEqual({
    revision: 5,
    task: 'set_up',
    now: {
      kind: 'planned', changed: false,
      plan: {
        id: 'p1', plan: 'set_up', version: '0.3.0', installed: null, entries: [], steps: ['programs', 'host'], found: [],
        herdrCore: { path: '/opt/hc', version: '0.9.1' }, log: ['started'],
      },
    },
  });
  expect(heard.mock.calls[8]![0]).toEqual({ task: 'set_up', ...contract.setupStates[8] });
  expect(heard.mock.calls[9]![0]).toEqual({ task: 'set_up', ...contract.setupStates[9] });
  expect(heard.mock.calls[10]![0]).toMatchObject({ task: 'update', now: { plan: { version: '0.4.0', installed: '0.3.0', entries: [] } } });
  expect(heard.mock.calls[11]![0]).toEqual(contract.setupStates[11]);
  expect(heard.mock.calls[12]![0]).toMatchObject({ task: 'remove', now: { plan: { herdrCore: null, entries: ['Studio'] } } });
  expect(heard.mock.calls[13]![0]).toEqual(contract.setupStates[13]);
  say({ payload: { revision: 15, now: { kind: 'planned', changed: false, plan: { id: 'p2' } } } });
  expect(invalid).toHaveBeenCalledOnce();
  expect(heard).toHaveBeenCalledTimes(14);
});

it('hears the app menu', async () => {
  const heard = vi.fn();
  await createTauriSetupPort().onRequested(heard);
  expect(listen.mock.calls[0]![0]).toBe(contract.setupRequestedEvent);
  (listen.mock.calls[0]![1] as (event: unknown) => void)({ payload: null });
  expect(heard).toHaveBeenCalledOnce();
});

it.each([
  ['a revision that is no count', { revision: -1, now: { kind: 'idle' } }],
  ['a state it doesn’t know', { revision: 1, now: { kind: 'resting' } }],
  ['a task it doesn’t know', { revision: 1, task: 'repair', now: { kind: 'idle' } }],
  ['a step it doesn’t know', { revision: 1, now: { kind: 'failed', during: 'run', step: 'dance', steps: [], found: [], log: [] } }],
  ['a finding without a text', { revision: 1, now: { kind: 'failed', during: 'look', step: null, steps: [], found: [{ code: 'x' }], log: [] } }],
])('refuses %s', (_, value) => {
  expect(() => parseSetupState(value)).toThrow();
});
