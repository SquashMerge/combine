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

it('takes a picture apart into its number and the JPEG', async () => {
  const port = createTauriAgentTestPort();
  invoke.mockResolvedValue(new Uint8Array([0, 0, 1, 2, 7, 8]).buffer);
  expect(await port.picture(7, 3)).toEqual({ number: 258, jpeg: new Uint8Array([7, 8]) });
  expect(invoke).toHaveBeenCalledWith(contract.commands['lookAtTest'], { test: 7, seen: 3 });
  invoke.mockResolvedValue(new ArrayBuffer(0));
  expect(await port.picture(7, 258)).toBeNull();
});
