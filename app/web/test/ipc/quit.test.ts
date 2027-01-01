import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { beforeEach, expect, it, vi } from 'vitest';
import { ANSWER_QUIT_COMMAND, QUIT_APP_COMMAND, QUIT_REQUESTED_EVENT, SET_UNSENT_COMMENTS_COMMAND } from '../../src/ipc/names';
import { createTauriQuitPort } from '../../src/ipc/quit';

const { invoke, listen } = vi.hoisted(() => ({ invoke: vi.fn(), listen: vi.fn() }));
vi.mock('@tauri-apps/api/core', () => ({ invoke }));
vi.mock('@tauri-apps/api/event', () => ({ listen }));

const contract = JSON.parse(readFileSync(resolve(import.meta.dirname, '..', 'fixtures', 'ipc-contract.json'), 'utf8')) as {
  quitRequestedEvent: string;
  quitRequested: { quit: unknown; reload: unknown };
  setUnsentCommentsInvoke: { count: number };
  answerQuitInvokes: { shown: unknown; leave: unknown };
  commands: { setUnsentComments: string; answerQuit: string; quitApp: string };
};

beforeEach(() => {
  vi.clearAllMocks();
  invoke.mockResolvedValue(null);
});

it('matches the shared ipc contract fixture', async () => {
  expect([SET_UNSENT_COMMENTS_COMMAND, ANSWER_QUIT_COMMAND, QUIT_APP_COMMAND, QUIT_REQUESTED_EVENT])
    .toEqual([contract.commands.setUnsentComments, contract.commands.answerQuit, contract.commands.quitApp, contract.quitRequestedEvent]);
  const port = createTauriQuitPort();
  await port.setUnsentComments(contract.setUnsentCommentsInvoke.count);
  await port.answerQuit('shown');
  await port.answerQuit('leave');
  await port.quit();
  expect(invoke.mock.calls).toEqual([
    [SET_UNSENT_COMMENTS_COMMAND, contract.setUnsentCommentsInvoke],
    [ANSWER_QUIT_COMMAND, contract.answerQuitInvokes.shown],
    [ANSWER_QUIT_COMMAND, contract.answerQuitInvokes.leave],
    [QUIT_APP_COMMAND],
  ]);
});

it('hands on a quit and a reload, and nothing it can’t read', async () => {
  const unlisten = vi.fn();
  listen.mockResolvedValue(unlisten);
  const error = vi.spyOn(console, 'error').mockImplementation(() => undefined);
  const heard = vi.fn();
  expect(await createTauriQuitPort().onQuitRequested(heard)).toBe(unlisten);
  expect(listen.mock.calls[0]![0]).toBe(QUIT_REQUESTED_EVENT);
  const event = listen.mock.calls[0]![1] as (event: { payload: unknown }) => void;
  for (const payload of [contract.quitRequested.quit, contract.quitRequested.reload, null, 'quit', { leave: 'close' }]) event({ payload });
  expect(heard.mock.calls).toEqual([['quit'], ['reload']]);
  expect(error).toHaveBeenCalledTimes(3);
  error.mockRestore();
});
