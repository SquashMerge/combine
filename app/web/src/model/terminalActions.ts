import { type DecimalU64, type HostId, ModelError, type TermId, asRecord, parseDecimalU64, parseTermId } from './ids';
import type { TerminalSummary } from './hosts';
import {
  EARLY_REPLY_LIMIT,
  MALFORMED_REPLY,
  MALFORMED_REPLY_MESSAGE,
  SPAWN_WAIT_TIMEOUT_MS,
} from './spawn';

/** What a terminal row can do: end a running one, remove an exited one. */
export type TerminalActionKind = 'end' | 'remove';

/** The action a terminal in `state` offers, or `null` when it offers none. */
export function terminalActionFor(state: TerminalSummary['state']): TerminalActionKind | null {
  if (state === 'running') return 'end';
  if (state === 'exited') return 'remove';
  return null;
}

export type TerminalActionEvent =
  | { kind: 'ended'; hostId: string; request: DecimalU64; space: string; terminal: TermId }
  | { kind: 'removed'; hostId: string; request: DecimalU64; space: string; terminal: TermId }
  | { kind: 'error'; hostId: string; request: DecimalU64; code: string; message: string }
  | { kind: 'disconnected'; hostId: string };

function str(value: unknown, what: string): string {
  if (typeof value !== 'string') throw new ModelError(`${what} must be a string`);
  return value;
}

export function parseTerminalActionEvent(json: unknown): TerminalActionEvent {
  const r = asRecord(json, 'terminal action event');
  const hostId = str(r['hostId'], 'terminal action event.hostId');
  switch (r['kind']) {
    case 'ended':
    case 'removed':
      return {
        kind: r['kind'],
        hostId,
        request: parseDecimalU64(r['request']),
        space: str(r['space'], 'terminal action event.space'),
        terminal: parseTermId(r['terminal'], 'terminal action event.terminal'),
      };
    case 'error':
      return {
        kind: 'error',
        hostId,
        request: parseDecimalU64(r['request']),
        code: str(r['code'], 'terminal action event.code'),
        message: str(r['message'], 'terminal action event.message'),
      };
    case 'disconnected':
      return { kind: 'disconnected', hostId };
    default:
      throw new ModelError(
        'terminal action event.kind must be "ended", "removed", "error" or "disconnected"',
      );
  }
}

/** A host's refusal of an end or remove, or a failure to ask or to hear back. */
export class TerminalActionError extends Error {
  readonly code: string | null;

  constructor(code: string | null, message: string) {
    super(message);
    this.name = 'TerminalActionError';
    this.code = code;
  }
}

type ReplyEvent = Exclude<TerminalActionEvent, { kind: 'disconnected' }>;

interface PendingWait {
  hostId: string;
  resolve: (event: TerminalActionEvent) => void;
  reject: (error: TerminalActionError) => void;
  timer: ReturnType<typeof setTimeout>;
}

function replyKey(hostId: string, request: DecimalU64): string {
  return JSON.stringify([hostId, request]);
}

/**
 * Matches each reply to the call that waits for it, whichever of the two comes first. It follows
 * the rules of the spawn replies: a 30 s wait, early replies kept up to a limit, and a disconnect
 * that rejects the host's waits.
 */
export class TerminalActionReplies {
  private readonly pending = new Map<string, PendingWait>();
  private readonly early = new Map<string, ReplyEvent>();

  wait(hostId: HostId | string, request: DecimalU64): Promise<TerminalActionEvent> {
    const key = replyKey(hostId, request);
    const buffered = this.early.get(key);
    if (buffered !== undefined) {
      this.early.delete(key);
      return Promise.resolve(buffered);
    }
    return new Promise<TerminalActionEvent>((resolve, reject) => {
      const timer = setTimeout(() => {
        this.pending.delete(key);
        reject(new TerminalActionError(null, 'No reply from the host within 30 s.'));
      }, SPAWN_WAIT_TIMEOUT_MS);
      this.pending.set(key, { hostId, resolve, reject, timer });
    });
  }

  /** A reply for `request` arrived but couldn't be read: its call fails now, as a refusal. */
  onMalformed(hostId: string, request: DecimalU64): void {
    this.onEvent({
      kind: 'error',
      hostId,
      request,
      code: MALFORMED_REPLY,
      message: MALFORMED_REPLY_MESSAGE,
    });
  }

  onEvent(event: TerminalActionEvent): void {
    if (event.kind === 'disconnected') {
      for (const [key, wait] of [...this.pending]) {
        if (wait.hostId !== event.hostId) continue;
        clearTimeout(wait.timer);
        this.pending.delete(key);
        wait.reject(new TerminalActionError(null, 'The host disconnected.'));
      }
      for (const [key, buffered] of [...this.early]) {
        if (buffered.hostId === event.hostId) this.early.delete(key);
      }
      return;
    }
    const key = replyKey(event.hostId, event.request);
    const wait = this.pending.get(key);
    if (wait !== undefined) {
      clearTimeout(wait.timer);
      this.pending.delete(key);
      wait.resolve(event);
      return;
    }
    this.early.delete(key);
    this.early.set(key, event);
    while (this.early.size > EARLY_REPLY_LIMIT) {
      const oldest = this.early.keys().next();
      if (oldest.done === true) break;
      this.early.delete(oldest.value);
    }
  }
}
