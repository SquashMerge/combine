import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { beforeEach, expect, it, vi } from 'vitest';
import { createTauriAgentTestPort } from '../../src/ipc/agentTests';

const { invoke, listen } = vi.hoisted(() => ({ invoke: vi.fn(), listen: vi.fn() }));
vi.mock('@tauri-apps/api/core', () => ({ invoke }));
vi.mock('@tauri-apps/api/event', () => ({ listen }));

const contract = JSON.parse(
  readFileSync(resolve(import.meta.dirname, '..', 'fixtures', 'ipc-contract.json'), 'utf8'),
) as { commands: Record<string, string>; agentTestsEvent: string; agentTests: unknown };

beforeEach(() => {
  vi.clearAllMocks();
});

it('reads the tests of the shared ipc contract, and hears of each change', async () => {
  const port = createTauriAgentTestPort();
  invoke.mockResolvedValue(contract.agentTests);
  expect(await port.tests()).toEqual(contract.agentTests);
  expect(invoke).toHaveBeenCalledWith(contract.commands['agentTests']);
  const [hears, invalid] = [vi.fn(), vi.fn()];
  await port.onTests(hears, invalid);
  const [event, tell] = listen.mock.calls[0] as [string, (event: { payload: unknown }) => void];
  expect(event).toBe(contract.agentTestsEvent);
  tell({ payload: contract.agentTests });
  expect(hears).toHaveBeenCalledWith(contract.agentTests);
  tell({ payload: { number: 1, tests: [{}] } });
  expect([hears.mock.calls.length, invalid.mock.calls.length]).toEqual([1, 1]);
});

it('says where a test is to be shown', async () => {
  invoke.mockResolvedValue(null);
  const place = { x: 1, y: 2, width: 3, height: 4 };
  await createTauriAgentTestPort().watch(7, place);
  expect(invoke).toHaveBeenCalledWith(contract.commands['watchTest'], { test: 7, place });
});

it('reads what came of a look, and a picture with its number', async () => {
  const port = createTauriAgentTestPort();
  const look = (...bytes: number[]) => {
    invoke.mockResolvedValue(new Uint8Array(bytes).buffer);
    return port.look(7, 3);
  };
  expect(await look(1, 0, 0, 3, 132, 0, 0, 1, 2, 7, 8)).toEqual({ kind: 'picture', again: 900, picture: { number: 258, jpeg: new Uint8Array([7, 8]) } });
  expect(invoke).toHaveBeenCalledWith(contract.commands['lookAtTest'], { test: 7, seen: 3 });
  expect(await look(0, 0, 0, 3, 132)).toEqual({ kind: 'same', again: 900, picture: null });
  expect(await look(2, 0, 0, 0, 1)).toEqual({ kind: 'nothing', again: 1, picture: null });
  expect((await look(3, 0, 0, 0, 0)).kind).toBe('over');
  for (const wrong of [[], [0, 0, 0], [4, 0, 0, 0, 0], [1, 0, 0, 0, 0], [1, 0, 0, 0, 0, 0, 0, 0, 1]]) await expect(look(...wrong)).rejects.toThrow();
});
