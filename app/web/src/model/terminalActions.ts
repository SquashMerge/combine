import { type DecimalU64, type HostId, ModelError, type TermId, asRecord, parseDecimalU64, parseTermId } from './ids';
import { type HostView, type TerminalSummary, isConnected } from './hosts';
import {
  EARLY_REPLY_LIMIT,
  MALFORMED_REPLY,
  MALFORMED_REPLY_MESSAGE,
  SPAWN_WAIT_TIMEOUT_MS,
} from './spawn';

/** What became of a prompt: the agent has it, it was held back, or it was typed and the agent didn't start. */
export type PromptOutcome = 'sent' | 'held' | 'unsubmitted';

/** How long a prompt's reply may take: the daemon's own send deadline is shorter. */
export const PROMPT_WAIT_TIMEOUT_MS = 100_000;

/** What a terminal row can do: end a running one, remove an exited one. */
export type TerminalActionKind = 'end' | 'remove';

/** The action a terminal in `state` offers, or `null` when it offers none. */
export function terminalActionFor(state: TerminalSummary['state']): TerminalActionKind | null {
  if (state === 'running') return 'end';
  if (state === 'exited') return 'remove';
  return null;
}

/**
 * The session an end or remove is bound to: the connection, and the backend instance, whose live
 * list showed the terminal. The host refuses the action once either has changed.
 */
export interface ActionSession {
  connectionNumber: DecimalU64;
  instance: string | null;
}

export function sameSession(a: ActionSession, b: ActionSession): boolean {
  return a.connectionNumber === b.connectionNumber && a.instance === b.instance;
}

/**
 * A key that changes exactly when the session does. A destructive control is keyed on it, so a
 * new session replaces the element and a press begun on the old one can't finish on the new.
 */
export function sessionKey(session: ActionSession): string {
  return JSON.stringify([session.connectionNumber, session.instance]);
}

/**
 * Whether a host's list may offer End and Remove: the host is connected and its list is a live
 * one from this connection, not the last connection's list kept until the first one arrives.
 */
export function actionsLive(host: HostView): boolean {
  return isConnected(host) && host.spacesLive && host.backend !== null;
}

/** The session of a host whose list is live, or `null`. */
export function actionSessionOf(host: HostView): ActionSession | null {
  if (!actionsLive(host) || host.backend === null) return null;
  return { connectionNumber: host.connectionNumber, instance: host.backend.instance };
}

/** The subscription to stop: a terminal's, or that of a session with no terminal. */
export type SubscriptionTarget = TermId | { session: string };

/** A Start or an answer as the row showed it. The host does nothing once it is another, or stands otherwise. */
export interface SentPress {
  request: DecimalU64;
  press: DecimalU64;
  delivery: 'queued' | 'sending' | 'sent' | 'unsure';
}

/**
 * What the user does to a tracker item. Start and an answer name the terminal the row showed as its
 * agent's, and a first Start the program too; `sent` is the Start or the answer that is sent again or dropped.
 */
export type ItemAction =
  | { type: 'start'; terminal: TermId; app: string; postponed_until_ms?: number }
  | { type: 'start_again'; terminal: TermId; sent: SentPress; postponed_until_ms?: number }
  | { type: 'drop_start'; sent: SentPress }
  | { type: 'answer'; terminal: TermId; wait: DecimalU64; text: string; replaces?: SentPress; postponed_until_ms?: number }
  | { type: 'send_answer_again'; terminal: TermId; sent: SentPress; postponed_until_ms?: number }
  | { type: 'drop_answer'; sent: SentPress }
  | { type: 'done' }
  | { type: 'reopen' }
  | { type: 'postpone'; until_ms: number }
  | { type: 'bring_back' };

export type TerminalActionEvent =
  | { kind: 'ended'; hostId: string; request: DecimalU64; space: string; terminal: TermId }
  | { kind: 'removed'; hostId: string; request: DecimalU64; space: string; terminal: TermId }
  | { kind: 'renamed'; hostId: string; request: DecimalU64; space: string; terminal: TermId }
  | { kind: 'prompt_sent'; hostId: string; request: DecimalU64; outcome: PromptOutcome }
  | { kind: 'image_pasted'; hostId: string; request: DecimalU64; path: string }
  | {
      kind: 'subscription_ended';
      hostId: string;
      request: DecimalU64;
      space: string;
      /** The terminal or the session the request named; the other is `null`. */
      terminal: TermId | null;
      session: string | null;
      ended: boolean;
    }
  | { kind: 'item_set'; hostId: string; request: DecimalU64; item: DecimalU64 }
  | { kind: 'question_answered'; hostId: string; request: DecimalU64 }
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
    case 'renamed':
      return {
        kind: r['kind'],
        hostId,
        request: parseDecimalU64(r['request']),
        space: str(r['space'], 'terminal action event.space'),
        terminal: parseTermId(r['terminal'], 'terminal action event.terminal'),
      };
    case 'prompt_sent': {
      const outcome = r['outcome'];
      if (outcome !== 'sent' && outcome !== 'held' && outcome !== 'unsubmitted') {
        throw new ModelError('terminal action event.outcome must be "sent", "held" or "unsubmitted"');
      }
      return { kind: 'prompt_sent', hostId, request: parseDecimalU64(r['request']), outcome };
    }
    case 'image_pasted':
      return {
        kind: 'image_pasted',
        hostId,
        request: parseDecimalU64(r['request']),
        path: str(r['path'], 'terminal action event.path'),
      };
    case 'subscription_ended': {
      const ended = r['ended'];
      if (typeof ended !== 'boolean') throw new ModelError('terminal action event.ended must be a boolean');
      const terminal = r['terminal'];
      const session = r['session'];
      return {
        kind: 'subscription_ended',
        hostId,
        request: parseDecimalU64(r['request']),
        space: str(r['space'], 'terminal action event.space'),
        terminal: terminal === null ? null : parseTermId(terminal, 'terminal action event.terminal'),
        session: session === null ? null : str(session, 'terminal action event.session'),
        ended,
      };
    }
    case 'item_set':
      return { kind: 'item_set', hostId, request: parseDecimalU64(r['request']), item: parseDecimalU64(r['item']) };
    case 'question_answered':
      return { kind: 'question_answered', hostId, request: parseDecimalU64(r['request']) };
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
        'terminal action event.kind must be "ended", "removed", "renamed", "prompt_sent", "image_pasted", "subscription_ended", "item_set", "question_answered", "error" or "disconnected"',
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
  epoch: number;
  resolve: (event: TerminalActionEvent) => void;
  reject: (error: TerminalActionError) => void;
  timer: ReturnType<typeof setTimeout>;
}

/** A call begun before its request ID is known: the host's session as the replies last heard of it. */
export interface StartedCall {
  hostId: string;
  epoch: number;
}

function replyKey(hostId: string, epoch: number, request: DecimalU64): string {
  return JSON.stringify([hostId, epoch, request]);
}

const DISCONNECTED = 'The host disconnected.';

/**
 * Matches each reply to the call that waits for it, whichever of the two comes first. It follows
 * the rules of the spawn replies (a 30 s wait, early replies kept up to a limit, a disconnect that
 * rejects the host's waits), and scopes both sides to a session: a call is begun before its
 * request ID is known, and a disconnect starts the host's next epoch. A reply matches only a call
 * of its own epoch, so a reply from the next session can't answer a call the old one took, and a
 * call whose session ended before its ID came back fails at once instead of waiting out 30 s.
 */
export class TerminalActionReplies {
  private readonly pending = new Map<string, PendingWait>();
  private readonly early = new Map<string, ReplyEvent>();
  private readonly epochs = new Map<string, number>();

  private epochOf(hostId: string): number {
    return this.epochs.get(hostId) ?? 0;
  }

  /** Called before the request goes out, so a disconnect while it is on its way counts. */
  begin(hostId: HostId | string): StartedCall {
    return { hostId, epoch: this.epochOf(hostId) };
  }

  wait(
    call: StartedCall,
    request: DecimalU64,
    timeoutMs: number = SPAWN_WAIT_TIMEOUT_MS,
  ): Promise<TerminalActionEvent> {
    const { hostId, epoch } = call;
    const key = replyKey(hostId, epoch, request);
    const buffered = this.early.get(key);
    if (buffered !== undefined) {
      this.early.delete(key);
      return Promise.resolve(buffered);
    }
    if (epoch !== this.epochOf(hostId)) {
      return Promise.reject(new TerminalActionError(null, DISCONNECTED));
    }
    return new Promise<TerminalActionEvent>((resolve, reject) => {
      const timer = setTimeout(() => {
        this.pending.delete(key);
        reject(new TerminalActionError(null, `No reply from the host within ${timeoutMs / 1000} s.`));
      }, timeoutMs);
      this.pending.set(key, { hostId, epoch, resolve, reject, timer });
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
        wait.reject(new TerminalActionError(null, DISCONNECTED));
      }
      // Early replies stay, under the epoch that heard them: a call of that epoch whose ID comes
      // back late still gets its answer, and no call of a later epoch can match them.
      this.epochs.set(event.hostId, this.epochOf(event.hostId) + 1);
      return;
    }
    const key = replyKey(event.hostId, this.epochOf(event.hostId), event.request);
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

const REFUSED = new Set(['unknown_terminal', 'invalid_request', 'not_supported', 'no_agent_status', 'terminal_busy', 'remote_terminal']);

/** Whether a prompt's failure says that the host typed nothing. After any other the agent may have it. */
export function typedNothing(cause: unknown): boolean {
  return cause instanceof TerminalActionError && REFUSED.has(cause.code ?? '');
}
