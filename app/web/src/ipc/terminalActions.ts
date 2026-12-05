import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { parseDecimalU64 } from '../model/ids';
import { malformedReplyOf } from '../model/spawn';
import {
  type ActionSession,
  PROMPT_WAIT_TIMEOUT_MS,
  type PromptOutcome,
  TerminalActionError,
  type TerminalActionEvent,
  TerminalActionReplies,
  parseTerminalActionEvent,
} from '../model/terminalActions';
import {
  END_SUBSCRIPTION_COMMAND,
  END_TERMINAL_COMMAND,
  REMOVE_TERMINAL_COMMAND,
  SEND_PROMPT_COMMAND,
  TERMINAL_ACTIONS_EVENT,
} from './names';
import type { PromptPort, TerminalActionPort } from './port';

function failureText(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

export interface TerminalActionRequester {
  /**
   * Begins the call, runs `send`, which must resolve with the request ID, and waits for that
   * request's reply. A failure to listen, to send or to read the ID rejects with a
   * `TerminalActionError` without a code.
   */
  request(
    hostId: string,
    send: () => Promise<unknown>,
    timeoutMs?: number,
  ): Promise<TerminalActionEvent>;
}

/** Listens for `terminal-actions` once, when the first request needs it, and matches replies to calls. */
export function createTerminalActionRequester(): TerminalActionRequester {
  const replies = new TerminalActionReplies();
  let listening: Promise<unknown> | null = null;

  function onPayload(payload: unknown): void {
    let event;
    try {
      event = parseTerminalActionEvent(payload);
    } catch {
      // A reply that still names its host and request fails its call now, not at the timeout.
      const named = malformedReplyOf(payload);
      if (named !== null) replies.onMalformed(named.hostId, named.request);
      return;
    }
    replies.onEvent(event);
  }

  function ensureListening(): Promise<unknown> {
    if (listening === null) {
      const started = listen(TERMINAL_ACTIONS_EVENT, (event) => onPayload(event.payload));
      listening = started;
      started.catch(() => {
        if (listening === started) listening = null;
      });
    }
    return listening;
  }

  async function request(
    hostId: string,
    send: () => Promise<unknown>,
    timeoutMs?: number,
  ): Promise<TerminalActionEvent> {
    try {
      await ensureListening();
    } catch (error) {
      throw new TerminalActionError(
        null,
        `Couldn't listen for the host's replies: ${failureText(error)}`,
      );
    }
    // Begun before the send, so a disconnect while the ID is on its way fails this call.
    const call = replies.begin(hostId);
    let id;
    try {
      id = parseDecimalU64(await send());
    } catch (error) {
      throw new TerminalActionError(null, failureText(error));
    }
    return replies.wait(call, id, timeoutMs);
  }

  return { request };
}

export function createTauriTerminalActionPort(): TerminalActionPort & PromptPort {
  const requester = createTerminalActionRequester();

  function request(
    command: string,
    hostId: string,
    args: Record<string, unknown>,
    timeoutMs?: number,
  ): Promise<TerminalActionEvent> {
    return requester.request(hostId, () => invoke(command, args), timeoutMs);
  }

  async function act(
    command: string,
    hostId: string,
    space: string,
    terminal: string,
    expected: ActionSession,
  ) {
    const reply = await request(command, hostId, { hostId, space, terminal, expected });
    if (reply.kind === 'ended' || reply.kind === 'removed') return;
    if (reply.kind === 'error') throw new TerminalActionError(reply.code, reply.message);
    throw new TerminalActionError(null, 'Unexpected reply from the host.');
  }

  async function sendPrompt(
    hostId: string,
    terminal: string,
    text: string,
    expected: ActionSession,
  ): Promise<PromptOutcome> {
    const reply = await request(
      SEND_PROMPT_COMMAND,
      hostId,
      { hostId, terminal, text, expected },
      PROMPT_WAIT_TIMEOUT_MS,
    );
    if (reply.kind === 'prompt_sent') return reply.outcome;
    if (reply.kind === 'error') throw new TerminalActionError(reply.code, reply.message);
    throw new TerminalActionError(null, 'Unexpected reply from the host.');
  }

  async function endSubscription(
    hostId: string,
    space: string,
    terminal: string,
    expected: ActionSession,
  ): Promise<boolean> {
    const reply = await request(END_SUBSCRIPTION_COMMAND, hostId, {
      hostId,
      space,
      terminal,
      expected,
    });
    if (reply.kind === 'subscription_ended') return reply.ended;
    if (reply.kind === 'error') throw new TerminalActionError(reply.code, reply.message);
    throw new TerminalActionError(null, 'Unexpected reply from the host.');
  }

  return {
    sendPrompt,
    endSubscription,
    endTerminal: (hostId, space, terminal, expected) =>
      act(END_TERMINAL_COMMAND, hostId, space, terminal, expected),
    removeTerminal: (hostId, space, terminal, expected) =>
      act(REMOVE_TERMINAL_COMMAND, hostId, space, terminal, expected),
  };
}
