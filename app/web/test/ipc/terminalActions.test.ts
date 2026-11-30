import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { createTauriTerminalActionPort } from '../../src/ipc/terminalActions';
import type { HostId, TermId } from '../../src/model/ids';
import { TerminalActionError } from '../../src/model/terminalActions';

const { invoke, listen } = vi.hoisted(() => ({ invoke: vi.fn(), listen: vi.fn() }));
vi.mock('@tauri-apps/api/core', () => ({ invoke }));
vi.mock('@tauri-apps/api/event', () => ({ listen }));

const fixture = JSON.parse(
  readFileSync(resolve(import.meta.dirname, '..', 'fixtures', 'terminal-actions-event.json'), 'utf8'),
) as Record<string, Record<string, unknown>>;
const hostId = 'host-1' as HostId;
const terminal = 'hc:t12' as TermId;

type Handler = (event: { payload: unknown }) => void;
let handler: Handler | null;

beforeEach(() => {
  invoke.mockReset();
  listen.mockReset();
  handler = null;
  listen.mockImplementation(async (_name: string, h: Handler) => {
    handler = h;
    return () => {};
  });
});

function reply(payload: unknown): void {
  if (handler === null) throw new Error('no listener');
  handler({ payload });
}

describe('createTauriTerminalActionPort', () => {
  it('sends host, space and terminal, and resolves on the reply', async () => {
    invoke.mockImplementation(async (command: string) => {
      queueMicrotask(() =>
        reply(command === 'end_terminal' ? { ...fixture['ended'], request: '3' } : { ...fixture['removed'], request: '4' }),
      );
      return command === 'end_terminal' ? '3' : '4';
    });
    const port = createTauriTerminalActionPort();
    await port.endTerminal(hostId, '/work', terminal);
    await port.removeTerminal(hostId, '/work', terminal);
    expect(invoke).toHaveBeenCalledWith('end_terminal', { hostId, space: '/work', terminal });
    expect(invoke).toHaveBeenCalledWith('remove_terminal', { hostId, space: '/work', terminal });
    expect(listen).toHaveBeenCalledTimes(1);
    expect(listen).toHaveBeenCalledWith('terminal-actions', expect.any(Function));
  });

  it('matches a reply to its call by the exact request ID, above 2^53', async () => {
    // 9007199254740992 is what 9007199254740993 reads as through a JS number: a refusal for it must
    // not answer the call.
    invoke.mockImplementation(async () => {
      queueMicrotask(() => {
        reply({ ...fixture['error'], request: '9007199254740992' });
        reply(fixture['ended']);
      });
      return '9007199254740993';
    });
    await expect(
      createTauriTerminalActionPort().endTerminal(hostId, '/work', terminal),
    ).resolves.toBeUndefined();
  });

  it('an error reply rejects with its code and message', async () => {
    invoke.mockImplementation(async () => {
      reply(fixture['error']);
      return '18446744073709551615';
    });
    const error = await createTauriTerminalActionPort()
      .removeTerminal(hostId, '/work', terminal)
      .catch((e: unknown) => e);
    expect(error).toBeInstanceOf(TerminalActionError);
    expect(error).toMatchObject({
      code: 'still_running',
      message: 'the terminal is still running; end it first',
    });
  });

  it('a malformed reply that names its request fails the call at once', async () => {
    invoke.mockImplementation(async () => {
      reply({ kind: 'ended', hostId: 'host-1', request: '5' });
      return '5';
    });
    const error = await createTauriTerminalActionPort()
      .endTerminal(hostId, '/work', terminal)
      .catch((e: unknown) => e);
    expect(error).toMatchObject({ code: 'malformed' });
  });

  it('turns a rejected invoke into a TerminalActionError', async () => {
    invoke.mockRejectedValue('not connected');
    const error = await createTauriTerminalActionPort()
      .endTerminal(hostId, '/work', terminal)
      .catch((e: unknown) => e);
    expect(error).toBeInstanceOf(TerminalActionError);
    expect(error).toMatchObject({ code: null, message: 'not connected' });
  });

  it('a failed listen rejects, and the next call listens again', async () => {
    listen.mockRejectedValueOnce('event.listen not allowed');
    const port = createTauriTerminalActionPort();
    const error = await port.endTerminal(hostId, '/work', terminal).catch((e: unknown) => e);
    expect(error).toMatchObject({
      code: null,
      message: "Couldn't listen for the host's replies: event.listen not allowed",
    });
    invoke.mockImplementation(async () => {
      reply({ ...fixture['ended'], request: '8' });
      return '8';
    });
    await port.endTerminal(hostId, '/work', terminal);
    expect(listen).toHaveBeenCalledTimes(2);
  });
});
