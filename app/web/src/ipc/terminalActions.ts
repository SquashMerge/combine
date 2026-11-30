import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { parseDecimalU64 } from '../model/ids';
import { malformedReplyOf } from '../model/spawn';
import {
  type ActionSession,
  TerminalActionError,
  TerminalActionReplies,
  parseTerminalActionEvent,
} from '../model/terminalActions';
import { END_TERMINAL_COMMAND, REMOVE_TERMINAL_COMMAND, TERMINAL_ACTIONS_EVENT } from './names';
import type { TerminalActionPort } from './port';

function failureText(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

export function createTauriTerminalActionPort(): TerminalActionPort {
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

  async function act(
    command: string,
    hostId: string,
    space: string,
    terminal: string,
    expected: ActionSession,
  ) {
    try {
      await ensureListening();
    } catch (error) {
      throw new TerminalActionError(
        null,
        `Couldn't listen for the host's replies: ${failureText(error)}`,
      );
    }
    // Begun before the invoke, so a disconnect while the ID is on its way fails this call.
    const call = replies.begin(hostId);
    let id;
    try {
      id = parseDecimalU64(await invoke(command, { hostId, space, terminal, expected }));
    } catch (error) {
      throw new TerminalActionError(null, failureText(error));
    }
    const reply = await replies.wait(call, id);
    if (reply.kind === 'ended' || reply.kind === 'removed') return;
    if (reply.kind === 'error') throw new TerminalActionError(reply.code, reply.message);
    throw new TerminalActionError(null, 'Unexpected reply from the host.');
  }

  return {
    endTerminal: (hostId, space, terminal, expected) =>
      act(END_TERMINAL_COMMAND, hostId, space, terminal, expected),
    removeTerminal: (hostId, space, terminal, expected) =>
      act(REMOVE_TERMINAL_COMMAND, hostId, space, terminal, expected),
  };
}
