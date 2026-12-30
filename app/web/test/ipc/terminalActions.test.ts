import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { createTauriTerminalActionPort } from '../../src/ipc/terminalActions';
import type { DecimalU64, HostId, TermId } from '../../src/model/ids';
import { type ItemAction, TerminalActionError } from '../../src/model/terminalActions';

const { invoke, listen } = vi.hoisted(() => ({ invoke: vi.fn(), listen: vi.fn() }));
vi.mock('@tauri-apps/api/core', () => ({ invoke }));
vi.mock('@tauri-apps/api/event', () => ({ listen }));

const fixture = JSON.parse(
  readFileSync(resolve(import.meta.dirname, '..', 'fixtures', 'terminal-actions-event.json'), 'utf8'),
) as Record<string, Record<string, unknown>>;
const hostId = 'host-1' as HostId;
const terminal = 'hc:t12' as TermId;
const SESSION = { connectionNumber: '1' as DecimalU64, instance: 'core-a' };
const args = JSON.parse(
  readFileSync(resolve(import.meta.dirname, '..', 'fixtures', 'terminal-action-args.json'), 'utf8'),
) as { commands: Record<string, { args: Record<string, unknown> }> };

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
  it('sends host, space, terminal and the expected session, and resolves on the reply', async () => {
    invoke.mockImplementation(async (command: string) => {
      queueMicrotask(() =>
        reply(command === 'end_terminal' ? { ...fixture['ended'], request: '3' } : { ...fixture['removed'], request: '4' }),
      );
      return command === 'end_terminal' ? '3' : '4';
    });
    const port = createTauriTerminalActionPort();
    await port.endTerminal(hostId, '/work', terminal, SESSION);
    await port.removeTerminal(hostId, '/work', terminal, SESSION);
    expect(invoke).toHaveBeenCalledWith('end_terminal', { hostId, space: '/work', terminal, expected: SESSION });
    expect(invoke).toHaveBeenCalledWith('remove_terminal', {
      hostId,
      space: '/work',
      terminal,
      expected: SESSION,
    });
    expect(listen).toHaveBeenCalledTimes(1);
    expect(listen).toHaveBeenCalledWith('terminal-actions', expect.any(Function));
  });

  it('sends exactly the arguments in terminal-action-args.json, which the Rust side is invoked with', async () => {
    invoke.mockImplementation(async (command: string) => {
      const kind =
        command === 'end_terminal'
          ? 'ended'
          : command === 'send_prompt'
            ? 'prompt_sent'
            : command === 'end_subscription'
              ? 'subscription_ended'
              : command === 'act_on_item'
                ? 'item_set'
                : command === 'answer_question'
                  ? 'question_answered'
                  : command === 'rename_terminal'
                    ? 'renamed'
                    : 'removed';
      queueMicrotask(() => reply({ ...fixture[kind], request: '6' }));
      return '6';
    });
    const port = createTauriTerminalActionPort();
    for (const [command, spec] of Object.entries(args.commands)) {
      if (command === 'send_prompt') {
        const a = spec.args as { hostId: HostId; terminal: TermId; text: string; expected: typeof SESSION };
        await port.sendPrompt(a.hostId, a.terminal, a.text, a.expected);
      } else if (command === 'end_subscription') {
        const a = spec.args as { hostId: HostId; space: string; terminal: TermId; expected: typeof SESSION };
        await port.endSubscription(a.hostId, a.space, a.terminal, a.expected);
      } else if (command === 'act_on_item') {
        const a = spec.args as { hostId: HostId; item: DecimalU64; action: ItemAction; expected: typeof SESSION };
        await port.actOnItem(a.hostId, a.item, a.action, a.expected);
      } else if (command === 'answer_question') {
        const a = spec.args as { hostId: HostId; space: string; panel: string; question: DecimalU64; asking: number; terminal: TermId; text: string; expected: typeof SESSION };
        await port.answerQuestion(a.hostId, a.space, a.panel, a.question, a.asking, a.terminal, a.text, a.expected);
      } else if (command === 'rename_terminal') {
        const a = spec.args as { hostId: HostId; space: string; terminal: TermId; name: string; expected: typeof SESSION };
        await port.renameTerminal(a.hostId, a.space, a.terminal, a.name, a.expected);
      } else {
        const a = spec.args as { hostId: HostId; space: string; terminal: TermId; expected: typeof SESSION };
        const call = command === 'end_terminal' ? port.endTerminal : port.removeTerminal;
        await call(a.hostId, a.space, a.terminal, a.expected);
      }
      expect(invoke).toHaveBeenLastCalledWith(command, spec.args);
    }
    expect(Object.keys(args.commands).sort()).toEqual([
      'act_on_item',
      'answer_question',
      'end_subscription',
      'end_terminal',
      'remove_terminal',
      'rename_terminal',
      'send_prompt',
    ]);
  });

  it('send_prompt_invokes_with_the_webview_arguments_and_resolves_the_outcome', async () => {
    invoke.mockImplementation(async () => {
      queueMicrotask(() => reply({ ...fixture['prompt_sent'], request: '8', outcome: 'held' }));
      return '8';
    });
    const port = createTauriTerminalActionPort();
    await expect(port.sendPrompt(hostId, terminal, 'do it', SESSION)).resolves.toBe('held');
    expect(invoke).toHaveBeenCalledWith('send_prompt', { hostId, terminal, text: 'do it', expected: SESSION });
  });

  it('a prompt error reply rejects with its code, and an unrelated reply is unexpected', async () => {
    invoke.mockImplementation(async () => {
      reply({ ...fixture['error'], code: 'terminal_busy', message: 'busy', request: '9' });
      return '9';
    });
    const port = createTauriTerminalActionPort();
    await expect(port.sendPrompt(hostId, terminal, 'x', SESSION)).rejects.toMatchObject({
      code: 'terminal_busy',
      message: 'busy',
    });
    invoke.mockImplementation(async () => {
      reply({ ...fixture['ended'], request: '10' });
      return '10';
    });
    await expect(port.sendPrompt(hostId, terminal, 'x', SESSION)).rejects.toMatchObject({
      code: null,
      message: 'Unexpected reply from the host.',
    });
  });

  it('end_subscription_invokes_with_the_webview_arguments_and_resolves_ended', async () => {
    invoke.mockImplementation(async () => {
      queueMicrotask(() => reply({ ...fixture['subscription_ended'], request: '12' }));
      return '12';
    });
    const port = createTauriTerminalActionPort();
    await expect(port.endSubscription(hostId, '/work', terminal, SESSION)).resolves.toBe(true);
    invoke.mockImplementation(async () => {
      queueMicrotask(() => reply({ ...fixture['subscription_ended'], ended: false, request: '12' }));
      return '12';
    });
    await expect(port.endSubscription(hostId, '/work', terminal, SESSION)).resolves.toBe(false);
    expect(invoke).toHaveBeenCalledWith('end_subscription', {
      hostId,
      space: '/work',
      terminal,
      session: null,
      expected: SESSION,
    });
  });

  it('end_subscription names a session in place of a terminal', async () => {
    invoke.mockImplementation(async () => {
      queueMicrotask(() =>
        reply({ ...fixture['subscription_ended'], terminal: null, session: 's12', request: '15' }),
      );
      return '15';
    });
    const port = createTauriTerminalActionPort();
    await expect(port.endSubscription(hostId, '/work', { session: 's12' }, SESSION)).resolves.toBe(true);
    expect(invoke).toHaveBeenCalledWith('end_subscription', {
      hostId,
      space: '/work',
      terminal: null,
      session: 's12',
      expected: SESSION,
    });
  });

  it('an end_subscription error rejects with its code, and an unrelated reply is unexpected', async () => {
    invoke.mockImplementation(async () => {
      reply({
        ...fixture['error'],
        code: 'unknown_terminal',
        message: 'the space lists no such terminal',
        request: '13',
      });
      return '13';
    });
    const port = createTauriTerminalActionPort();
    await expect(port.endSubscription(hostId, '/work', terminal, SESSION)).rejects.toMatchObject({
      code: 'unknown_terminal',
      message: 'the space lists no such terminal',
    });
    invoke.mockImplementation(async () => {
      reply({ ...fixture['ended'], request: '14' });
      return '14';
    });
    await expect(port.endSubscription(hostId, '/work', terminal, SESSION)).rejects.toMatchObject({
      code: null,
      message: 'Unexpected reply from the host.',
    });
  });

  it('act_on_item resolves on item_set, rejects with a refusal, and takes no other reply', async () => {
    const answer = (payload: Record<string, unknown> | undefined) =>
      invoke.mockImplementationOnce(async () => {
        reply({ ...payload, request: '16' });
        return '16';
      });
    const port = createTauriTerminalActionPort();
    const done = () => port.actOnItem(hostId, '41' as DecimalU64, { type: 'done' }, SESSION);
    answer(fixture['item_set']);
    await expect(done()).resolves.toBeUndefined();
    answer({ ...fixture['error'], code: 'invalid_request', message: "That item isn't on the list any more" });
    await expect(done()).rejects.toMatchObject({
      code: 'invalid_request',
      message: "That item isn't on the list any more",
    });
    answer(fixture['ended']);
    await expect(done()).rejects.toMatchObject({ code: null, message: 'Unexpected reply from the host.' });
  });

  it('answer_question resolves on question_answered, rejects with a refusal, and takes no other reply', async () => {
    const answer = (payload: Record<string, unknown> | undefined) =>
      invoke.mockImplementationOnce(async () => {
        reply({ ...payload, request: '18' });
        return '18';
      });
    const port = createTauriTerminalActionPort();
    const send = () => port.answerQuestion(hostId, '/work', 'plan', '4' as DecimalU64, 1, terminal, 'Five', SESSION);
    answer(fixture['question_answered']);
    await expect(send()).resolves.toBeUndefined();
    answer({ ...fixture['error'], code: 'invalid_request', message: 'That question was already answered' });
    await expect(send()).rejects.toMatchObject({ code: 'invalid_request', message: 'That question was already answered' });
    answer(fixture['item_set']);
    await expect(send()).rejects.toMatchObject({ code: null, message: 'Unexpected reply from the host.' });
  });

  it('a prompt waits 100 s for its reply and says so', async () => {
    vi.useFakeTimers();
    try {
      invoke.mockResolvedValue('11');
      const call = createTauriTerminalActionPort()
        .sendPrompt(hostId, terminal, 'x', SESSION)
        .catch((e: unknown) => e);
      await vi.advanceTimersByTimeAsync(99_999);
      let settled = false;
      void call.then(() => {
        settled = true;
      });
      await vi.advanceTimersByTimeAsync(0);
      expect(settled).toBe(false);
      await vi.advanceTimersByTimeAsync(1);
      expect(await call).toMatchObject({ message: 'No reply from the host within 100 s.' });
    } finally {
      vi.useRealTimers();
    }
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
      createTauriTerminalActionPort().endTerminal(hostId, '/work', terminal, SESSION),
    ).resolves.toBeUndefined();
  });

  it('an invoke a disconnect interrupts fails, and a reply from the next session can’t answer it', async () => {
    let returnId: (id: string) => void = () => undefined;
    invoke.mockImplementation(
      () =>
        new Promise<string>((resolve) => {
          returnId = resolve;
        }),
    );
    const call = createTauriTerminalActionPort()
      .endTerminal(hostId, '/work', terminal, SESSION)
      .catch((e: unknown) => e);
    await vi.waitFor(() => expect(invoke).toHaveBeenCalledTimes(1));
    reply(fixture['disconnected']);
    // The next session's refusal of another terminal's remove, under the same request ID.
    reply({ ...fixture['error'], request: '5' });
    returnId('5');
    const error = await call;
    expect(error).toBeInstanceOf(TerminalActionError);
    expect(error).toMatchObject({ code: null, message: 'The host disconnected.' });
  });

  it('an error reply rejects with its code and message', async () => {
    invoke.mockImplementation(async () => {
      reply(fixture['error']);
      return '18446744073709551615';
    });
    const error = await createTauriTerminalActionPort()
      .removeTerminal(hostId, '/work', terminal, SESSION)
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
      .endTerminal(hostId, '/work', terminal, SESSION)
      .catch((e: unknown) => e);
    expect(error).toMatchObject({ code: 'malformed' });
  });

  it('turns a rejected invoke into a TerminalActionError', async () => {
    invoke.mockRejectedValue('not connected');
    const error = await createTauriTerminalActionPort()
      .endTerminal(hostId, '/work', terminal, SESSION)
      .catch((e: unknown) => e);
    expect(error).toBeInstanceOf(TerminalActionError);
    expect(error).toMatchObject({ code: null, message: 'not connected' });
  });

  it('a failed listen rejects, and the next call listens again', async () => {
    listen.mockRejectedValueOnce('event.listen not allowed');
    const port = createTauriTerminalActionPort();
    const error = await port.endTerminal(hostId, '/work', terminal, SESSION).catch((e: unknown) => e);
    expect(error).toMatchObject({
      code: null,
      message: "Couldn't listen for the host's replies: event.listen not allowed",
    });
    invoke.mockImplementation(async () => {
      reply({ ...fixture['ended'], request: '8' });
      return '8';
    });
    await port.endTerminal(hostId, '/work', terminal, SESSION);
    expect(listen).toHaveBeenCalledTimes(2);
  });
});
