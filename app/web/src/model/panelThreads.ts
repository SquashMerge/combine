/**
 * A panel's request thread (#378): the shapes the app backend sends, their parser, and what each
 * request says about itself. What the user and the agent wrote is plain text, kept as written.
 */
import type { TerminalSummary } from './hosts';
import { type DecimalU64, type TermId, ModelError, asRecord, parseDecimalU64, parseTermId } from './ids';

const PHASES = ['open', 'working', 'waiting', 'done', 'error', 'closed'] as const;
const HOLDS = [
  'panel_unavailable',
  'no_agent',
  'gone',
  'other_program',
  'old',
  'blocked',
  'busy',
  'not_saved',
] as const;
const ORIGINS = ['user', 'panel'] as const;
const DELIVERIES = ['queued', 'sending', 'sent', 'unsure'] as const;
const REPLY_KINDS = ['reply', 'question', 'done', 'error'] as const;

export type ThreadPhase = (typeof PHASES)[number];
export type HoldReason = (typeof HOLDS)[number];

export interface ThreadAgent {
  terminal: TermId;
  app: string;
}

export type ThreadMessage =
  | { from: 'user'; text: string; atMs: number; queuedMs: number; delivery: (typeof DELIVERIES)[number] }
  | { from: 'agent'; text: string; atMs: number; kind: (typeof REPLY_KINDS)[number]; by: ThreadAgent | null };

export interface PanelRequest {
  id: DecimalU64;
  origin: (typeof ORIGINS)[number];
  /** Whether it ever reached an agent. */
  reached: boolean;
  phase: ThreadPhase;
  progress: string | null;
  messages: ThreadMessage[];
  createdMs: number;
  updatedMs: number;
}

export interface PanelThread {
  agent: ThreadAgent | null;
  /** Why queued messages wait. */
  hold: HoldReason | null;
  requests: PanelRequest[];
}

/** A new request, or with `replyTo` the answer to that request's question. `terminal` picks the agent. */
export interface NewPanelRequest {
  space: string;
  panel: string;
  text: string;
  terminal?: TermId;
  replyTo?: DecimalU64;
}

/** `send` picks the agent and queues again each listed request's last message. */
export type ThreadAction =
  | { type: 'send'; requests: DecimalU64[]; terminal: TermId }
  | { type: 'close'; id: DecimalU64 };

function str(value: unknown, what: string): string {
  if (typeof value !== 'string') throw new ModelError(`${what} must be a string`);
  return value;
}

function time(value: unknown, what: string): number {
  if (typeof value !== 'number' || !Number.isSafeInteger(value) || value < 0) {
    throw new ModelError(`${what} must be a time in milliseconds`);
  }
  return value;
}

function word<T extends string>(words: readonly T[], value: unknown, what: string): T {
  const found = words.find((entry) => entry === value);
  if (found === undefined) throw new ModelError(`${what} is not a known value`);
  return found;
}

function array(value: unknown, what: string): unknown[] {
  if (!Array.isArray(value)) throw new ModelError(`${what} must be an array`);
  return value;
}

function parseAgent(value: unknown, what: string): ThreadAgent | null {
  if (value === null) return null;
  const r = asRecord(value, what);
  return { terminal: parseTermId(r['terminal'], `${what}.terminal`), app: str(r['app'], `${what}.app`) };
}

function parseMessage(value: unknown): ThreadMessage {
  const r = asRecord(value, 'thread message');
  const text = str(r['text'], 'thread message.text');
  const atMs = time(r['atMs'], 'thread message.atMs');
  switch (r['from']) {
    case 'user':
      return {
        from: 'user',
        text,
        atMs,
        queuedMs: time(r['queuedMs'], 'thread message.queuedMs'),
        delivery: word(DELIVERIES, r['delivery'], 'thread message.delivery'),
      };
    case 'agent':
      return {
        from: 'agent',
        text,
        atMs,
        kind: word(REPLY_KINDS, r['kind'], 'thread message.kind'),
        by: parseAgent(r['by'], 'thread message.by'),
      };
    default:
      throw new ModelError('thread message.from must be "user" or "agent"');
  }
}

function parseRequest(value: unknown): PanelRequest {
  const r = asRecord(value, 'thread request');
  const reached = r['reached'];
  if (typeof reached !== 'boolean') throw new ModelError('thread request.reached must be a boolean');
  return {
    id: parseDecimalU64(r['id']),
    origin: word(ORIGINS, r['origin'], 'thread request.origin'),
    reached,
    phase: word(PHASES, r['phase'], 'thread request.phase'),
    progress: r['progress'] === null ? null : str(r['progress'], 'thread request.progress'),
    messages: array(r['messages'], 'thread request.messages').map(parseMessage),
    createdMs: time(r['createdMs'], 'thread request.createdMs'),
    updatedMs: time(r['updatedMs'], 'thread request.updatedMs'),
  };
}

export function parsePanelThread(value: unknown): PanelThread {
  const r = asRecord(value, 'panel thread');
  return {
    agent: parseAgent(r['agent'], 'panel thread.agent'),
    hold: r['hold'] === null ? null : word(HOLDS, r['hold'], 'panel thread.hold'),
    requests: array(r['requests'], 'panel thread.requests').map(parseRequest),
  };
}

/** How long an agent is idle before a request it was sent counts as unanswered. */
export const IDLE_UNANSWERED_MS = 30_000;

/** A terminal of the space. `idleSinceMs` is when the app first saw its agent idle or done. */
export type ThreadTerminal = Pick<TerminalSummary, 'id' | 'state' | 'agent'> & { idleSinceMs?: number };

export interface ThreadButton {
  action: 'answer' | 'send' | 'send_again' | 'close';
  label: string;
}

/** What one request shows. With `disabled`, every button and the agent select are off. */
export interface RequestView {
  label: string;
  note: string | null;
  spinner: boolean;
  agentSelect: boolean;
  buttons: ThreadButton[];
  disabled: boolean;
}

const ANSWER: ThreadButton = { action: 'answer', label: 'Answer' };
const SEND: ThreadButton = { action: 'send', label: 'Send' };
const SEND_AGAIN: ThreadButton = { action: 'send_again', label: 'Send again' };
const CLOSE: ThreadButton = { action: 'close', label: 'Close' };

function view(
  label: string,
  note: string | null,
  buttons: ThreadButton[],
  extra: { spinner?: boolean; agentSelect?: boolean } = {},
): RequestView {
  return { label, note, buttons, spinner: false, agentSelect: false, disabled: false, ...extra };
}

/** The user's last message on a request, whose delivery says how far the request got. */
function lastAsked(request: PanelRequest) {
  return [...request.messages].reverse().find((message) => message.from === 'user');
}

const FINISHED_LABEL = { done: 'Done', error: "Couldn't do it", closed: 'Closed' } as const;

function finishedNote(request: PanelRequest): string | null {
  const asked = lastAsked(request);
  // A first message queued again by Send again had arrived already.
  if (!request.reached || (asked?.delivery === 'queued' && asked !== request.messages[0])) return 'Not sent';
  return request.messages.at(-1)?.text ?? null;
}

function queuedView(thread: PanelThread): RequestView {
  const agent = thread.agent?.app ?? 'The agent';
  switch (thread.hold) {
    case 'no_agent':
      return view('Waiting for an agent', 'Choose one to send it', [SEND, CLOSE], { agentSelect: true });
    case 'panel_unavailable':
      return view('Waiting to send', "Combine can't read this panel now", [CLOSE]);
    case 'blocked':
      return view('Waiting to send', `${agent} is waiting for an answer in its terminal`, [CLOSE]);
    case 'not_saved':
      return view('Waiting to send', "Combine can't save this request. It keeps trying.", [CLOSE]);
    case 'busy':
    case null:
      return view('Sending…', null, []);
    case 'gone':
      return view('Not sent', "The agent's terminal is gone. Choose another agent.", [SEND, CLOSE], {
        agentSelect: true,
      });
    case 'other_program':
      return view('Not sent', 'Another program runs in that terminal now', [SEND, CLOSE], { agentSelect: true });
    case 'old':
      return view('Not sent', 'Written over a day ago', [
        { action: 'send', label: thread.agent === null ? 'Send' : `Send to ${thread.agent.app}` },
        CLOSE,
      ]);
  }
}

function agentGone(agent: ThreadAgent | null, terminals: readonly ThreadTerminal[]): boolean {
  const terminal = terminals.find((entry) => entry.id === agent?.terminal);
  return terminal === undefined || terminal.state === 'exited';
}

function sentView(
  request: PanelRequest,
  agent: ThreadAgent | null,
  terminals: readonly ThreadTerminal[],
  nowMs: number,
): RequestView {
  const terminal = terminals.find((entry) => entry.id === agent?.terminal);
  if (agent === null || terminal === undefined || agentGone(agent, terminals)) {
    return view('The agent is gone', null, [SEND_AGAIN, CLOSE], { agentSelect: true });
  }
  const working = request.phase === 'working';
  const label = working ? 'Working' : `Sent to ${agent.app}`;
  const spinner = { spinner: working };
  const status = terminal.agent?.state ?? 'unknown';
  switch (status) {
    case 'blocked':
      return view(label, `${agent.app} is waiting in its terminal`, [CLOSE], spinner);
    case 'error':
      return view(label, `${agent.app} reports an error in its terminal`, [SEND_AGAIN, CLOSE], spinner);
    case 'unknown':
      return view(label, `${agent.app}'s status is unknown: look at its terminal`, [SEND_AGAIN, CLOSE], spinner);
    case 'idle':
    case 'done': {
      if (terminal.idleSinceMs === undefined || nowMs - terminal.idleSinceMs < IDLE_UNANSWERED_MS) break;
      const last = request.messages.at(-1);
      if (last?.from === 'agent' && last.kind === 'reply') return view('Answered', last.text, [CLOSE]);
      return view(
        'No answer yet',
        `${agent.app} is idle. If its Combine tools stopped working, restart its Combine MCP server.`,
        [SEND_AGAIN, CLOSE],
      );
    }
    case 'working':
      break;
  }
  return view(label, working ? request.progress : null, [CLOSE], spinner);
}

function onlineView(
  request: PanelRequest,
  thread: PanelThread,
  terminals: readonly ThreadTerminal[],
  nowMs: number,
): RequestView {
  if (request.phase === 'done' || request.phase === 'error' || request.phase === 'closed') {
    return view(FINISHED_LABEL[request.phase], finishedNote(request), []);
  }
  if (request.phase === 'waiting') {
    const question = [...request.messages]
      .reverse()
      .find((message) => message.from === 'agent' && message.kind === 'question');
    const by = question?.from === 'agent' ? question.by : null;
    return view(`${by?.app ?? 'The agent'} asks`, question?.text ?? null, [ANSWER, CLOSE]);
  }
  const asked = lastAsked(request);
  switch (asked?.delivery) {
    case 'queued':
      return queuedView(thread);
    case 'sending':
      return view('Sending…', null, []);
    case 'unsure':
      return view(
        'May not have arrived',
        "Check the agent's terminal first: it may have been typed",
        [SEND_AGAIN, CLOSE],
        { agentSelect: thread.hold === 'gone' || agentGone(thread.agent, terminals) },
      );
    default:
      return sentView(request, thread.agent, terminals, nowMs);
  }
}

/**
 * The label, note and buttons of a request: the first that fits of finished, a question, how far
 * its last user message got, and what its agent's terminal says. `offline` is why the host can't
 * be reached now, which takes the note's place and turns everything off.
 */
export function requestView(
  request: PanelRequest,
  thread: PanelThread,
  terminals: readonly ThreadTerminal[],
  nowMs: number,
  offline: string | null = null,
): RequestView {
  const shown = onlineView(request, thread, terminals, nowMs);
  return offline === null ? shown : { ...shown, note: offline, disabled: true };
}
