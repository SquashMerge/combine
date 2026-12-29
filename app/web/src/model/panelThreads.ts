/**
 * A panel's request thread (#378): the shapes the app backend sends, their parser, and what each
 * request says about itself. What the user and the agent wrote is plain text, kept as written.
 */
import type { TerminalSummary } from './hosts';
import { type DecimalU64, type TermId, ModelError, asRecord, parseDecimalU64, parseTermId } from './ids';
import type { SpaceKey } from './space';
import type { ActionSession } from './terminalActions';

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

const DIFF_SIDES = ['old', 'new'] as const;
export type DiffSide = (typeof DIFF_SIDES)[number];

/** A line of the code a comment is about, as it was when the comment was made. */
export interface QuotedLine {
  text: string;
  changed: boolean;
  /** The text is only the line's start. */
  cut: boolean;
}

/** What a diff is of, such as a pull request. */
export interface DiffSubject {
  id: string;
  label: string;
  /** The git worktree it is of, when that isn't the space's own: an agent told of it works there. */
  worktree?: string;
}

/** What one reviewer wrote. */
export interface Said {
  author: string;
  text: string;
  /** The text is only the comment's start. */
  cut: boolean;
}

/** The review thread a comment is about, by what other people wrote in it. */
export interface AboutThread {
  url: string | null;
  /** The first comment, and the latest when there is another. */
  said: Said[];
  /** How many comments of the thread aren't in `said`. */
  left: number;
}

/** Where a comment on lines of a diff points. */
export interface DiffAnchor {
  type: 'diff';
  path: string;
  side: DiffSide;
  section: number;
  /** Line numbers on that side, both included. */
  start: number;
  end: number;
  /** That side's blob ID. Line numbers belong to it. */
  blob: string | null;
  /** From `start`; the limits may end it before `end`. */
  lines: QuotedLine[];
  subject: DiffSubject | null;
  /** Set at the send: the lines were looked for and not found. */
  lost: boolean;
  /** Set when the comment hands over a review thread. */
  about?: AboutThread;
}

const TEXT_PARTS = ['description', 'comment', 'review'] as const;

/** One of the texts of an issue or a pull request, as its source names it. */
export interface TextName {
  part: (typeof TEXT_PARTS)[number];
  /** The source's own ID of a comment or a review; `null` for the description. */
  id: string | null;
  /** Who wrote it, where that is known. */
  author: string | null;
  url: string | null;
}

/** The text of a record that a passage is in. */
export interface ItemText extends TextName {
  /** The selection the record was loaded for. */
  subject: DiffSubject;
}

/** A passage as it is drawn, with the source lines it comes from. */
export interface PassageAnchor {
  type: 'passage';
  /** The project file the panel shows; `null` for Markdown of the panel's own. */
  file: string | null;
  start: number;
  end: number;
  text: string;
  /** The text is only the start of what was picked. */
  cut: boolean;
  /** The drawn text around it. */
  before: string;
  after: string;
  /** What stood in one place only when it was picked. */
  only: Only;
  /** It wasn't found when the comment was sent. */
  lost: boolean;
  /** It was one or more whole blocks of prose. */
  whole?: true;
  /** Set when it is in a text of a record, whose lines `start` and `end` are. */
  of?: ItemText;
}

/**
 * The text, that text after `before`, that text before `after`, that text between the two, and the
 * `gap` between the two, whatever is in it. Of a text kept only by its start, `gap` says that `after`
 * stood once, right after its end.
 */
export interface Only {
  text: boolean;
  before: boolean;
  after: boolean;
  both: boolean;
  gap: boolean;
}

/** A part of a Mermaid diagram. */
export interface PartAnchor {
  type: 'part';
  kind: 'node' | 'group';
  /** Its ID in the diagram's source. */
  id: string;
  /** Its label, which may be empty. */
  text: string;
  cut: boolean;
  lost: boolean;
  /** The block of a Markdown document that draws the diagram; left out for a Mermaid panel's own. */
  note?: NoteBlockAnchor;
}

/** A Mermaid block of a Markdown document, and what tells it from the others. */
export interface NoteBlockAnchor {
  /** As a passage's. */
  file: string | null;
  /** The source lines of its code. */
  start: number;
  end: number;
  /** Of its source: 16 hex digits. */
  hash: string;
  /** The drawn text around it. */
  before: string;
  after: string;
  /** No other block had this source when the part was picked. */
  once: boolean;
  /** No other block stood between these two texts. */
  between: boolean;
  /** No other block had the part's ID. */
  alone: boolean;
  /** Set at the send: the part has another label since. */
  relabelled: boolean;
}

/** What a comment is on. */
export type CommentAnchor = DiffAnchor | PassageAnchor | PartAnchor;

/** A comment kept unsent. */
export interface PanelDraft {
  id: DecimalU64;
  text: string;
  anchor: CommentAnchor;
  createdMs: number;
  updatedMs: number;
}

/**
 * Where a draft's lines are as it is sent: found at these numbers, looked for and not found, or
 * not looked for. A passage has no section or blob there, nor has a part of a
 * note's diagram, whose numbers are its block's; a Mermaid panel's has none at all.
 */
export type DraftPlace =
  | { type: 'at'; start: number; end: number; section: number; blob: string | null }
  /** A part of a note's diagram, with another label now. */
  | { type: 'relabelled'; start: number; end: number }
  | { type: 'lost' }
  | { type: 'unchecked' };

/** A new comment on `anchor`, or with `id` new text for that draft, which keeps its anchor. */
export type NewPanelDraft = { space: string; panel: string; text: string } & (
  | { anchor: CommentAnchor; id?: never; key: string }
  | { id: DecimalU64; anchor?: never; key?: never }
);

/** What a save or send stored. `differs`: nothing, since it had been sent already with other words or lines. */
export interface StoredThreadEntry {
  id: DecimalU64;
  differs: boolean;
}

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
  /** Set for a comment. */
  anchor: CommentAnchor | null;
}

export interface PanelThread {
  agent: ThreadAgent | null;
  /** Why queued messages wait. */
  hold: HoldReason | null;
  /** The program now in the bound terminal where it is another one (`""` if unnamed), else `null`. */
  otherApp: string | null;
  requests: PanelRequest[];
  drafts: PanelDraft[];
}

/** The most UTF-8 bytes a request or an answer holds. */
export const REQUEST_MAX_BYTES = 8192;

/** A new request, or with `replyTo` the answer to that request's question. `terminal` picks the agent. */
export interface NewPanelRequest {
  space: string;
  panel: string;
  text: string;
  terminal?: TermId;
  replyTo?: DecimalU64;
  /** A new request's key: the host stores one request per key, so a send can be made again. */
  key?: string;
  /** The worktree whose changes a Local changes panel shows, unless that is the space's folder. */
  worktree?: string;
}

/**
 * `send` picks the agent and queues again each listed request's last message. `send_drafts` turns
 * drafts into requests, in this order, all or none. `remove` takes away a draft or a finished request.
 */
export type ThreadAction =
  | { type: 'send'; requests: DecimalU64[]; terminal: TermId }
  | { type: 'close'; id: DecimalU64 }
  | { type: 'send_drafts'; drafts: { id: DecimalU64; place: DraftPlace }[]; terminal?: TermId }
  | { type: 'remove'; id: DecimalU64 };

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

function flag(value: unknown, what: string): boolean {
  if (typeof value !== 'boolean') throw new ModelError(`${what} must be a boolean`);
  return value;
}

/** A line or section number. They cross as numbers, far below 2^53. */
function whole(value: unknown, what: string): number {
  if (typeof value !== 'number' || !Number.isSafeInteger(value) || value < 0) {
    throw new ModelError(`${what} must be a whole number`);
  }
  return value;
}

export function parseDiffSubject(value: unknown, what: string): DiffSubject {
  const r = asRecord(value, what);
  return {
    id: str(r['id'], `${what}.id`), label: str(r['label'], `${what}.label`),
    ...(r['worktree'] === undefined ? {} : { worktree: str(r['worktree'], `${what}.worktree`) }),
  };
}

function parseQuotedLine(value: unknown): QuotedLine {
  const r = asRecord(value, 'quoted line');
  return {
    text: str(r['text'], 'quoted line.text'),
    changed: flag(r['changed'], 'quoted line.changed'),
    cut: flag(r['cut'], 'quoted line.cut'),
  };
}

function parseSaid(value: unknown): Said {
  const r = asRecord(value, 'review comment');
  return {
    author: str(r['author'], 'review comment.author'),
    text: str(r['text'], 'review comment.text'),
    cut: flag(r['cut'], 'review comment.cut'),
  };
}

function parseAbout(value: unknown, what: string): AboutThread {
  const r = asRecord(value, what);
  return {
    url: r['url'] === null ? null : str(r['url'], `${what}.url`),
    said: array(r['said'], `${what}.said`).map(parseSaid),
    left: whole(r['left'], `${what}.left`),
  };
}

function parseOnly(value: unknown, what: string): Only {
  const r = asRecord(value, what);
  return {
    text: flag(r['text'], `${what}.text`),
    before: flag(r['before'], `${what}.before`),
    after: flag(r['after'], `${what}.after`),
    both: flag(r['both'], `${what}.both`),
    gap: flag(r['gap'], `${what}.gap`),
  };
}

function parseItemText(value: unknown, what: string): ItemText {
  const r = asRecord(value, what);
  const text = (name: string) => (r[name] === null ? null : str(r[name], `${what}.${name}`));
  return {
    subject: parseDiffSubject(r['subject'], `${what}.subject`),
    part: word(TEXT_PARTS, r['part'], `${what}.part`),
    id: text('id'),
    author: text('author'),
    url: text('url'),
  };
}

function parseNoteBlock(value: unknown, what: string): NoteBlockAnchor {
  const r = asRecord(value, what);
  return {
    file: r['file'] === null ? null : str(r['file'], `${what}.file`),
    start: whole(r['start'], `${what}.start`),
    end: whole(r['end'], `${what}.end`),
    hash: str(r['hash'], `${what}.hash`),
    before: str(r['before'], `${what}.before`),
    after: str(r['after'], `${what}.after`),
    once: flag(r['once'], `${what}.once`),
    between: flag(r['between'], `${what}.between`),
    alone: flag(r['alone'], `${what}.alone`),
    relabelled: flag(r['relabelled'], `${what}.relabelled`),
  };
}

function parseAnchor(value: unknown, what: string): CommentAnchor {
  const r = asRecord(value, what);
  const type = word(['diff', 'passage', 'part'] as const, r['type'], `${what}.type`);
  if (type === 'diff') return parseDiffAnchor(r, what);
  const text = str(r['text'], `${what}.text`);
  const cut = flag(r['cut'], `${what}.cut`);
  const lost = flag(r['lost'], `${what}.lost`);
  if (type === 'part') {
    return {
      type, kind: word(['node', 'group'] as const, r['kind'], `${what}.kind`), id: str(r['id'], `${what}.id`), text, cut, lost,
      ...(r['note'] === undefined ? {} : { note: parseNoteBlock(r['note'], `${what}.note`) }),
    };
  }
  return {
    type,
    file: r['file'] === null ? null : str(r['file'], `${what}.file`),
    start: whole(r['start'], `${what}.start`),
    end: whole(r['end'], `${what}.end`),
    text,
    cut,
    before: str(r['before'], `${what}.before`),
    after: str(r['after'], `${what}.after`),
    only: parseOnly(r['only'], `${what}.only`),
    lost,
    ...(r['whole'] === undefined || !flag(r['whole'], `${what}.whole`) ? {} : { whole: true }),
    ...(r['of'] === undefined ? {} : { of: parseItemText(r['of'], `${what}.of`) }),
  };
}

function parseDiffAnchor(r: Record<string, unknown>, what: string): DiffAnchor {
  return {
    type: 'diff',
    path: str(r['path'], `${what}.path`),
    side: word(DIFF_SIDES, r['side'], `${what}.side`),
    section: whole(r['section'], `${what}.section`),
    start: whole(r['start'], `${what}.start`),
    end: whole(r['end'], `${what}.end`),
    blob: r['blob'] === null ? null : str(r['blob'], `${what}.blob`),
    lines: array(r['lines'], `${what}.lines`).map(parseQuotedLine),
    subject: r['subject'] === null ? null : parseDiffSubject(r['subject'], `${what}.subject`),
    lost: flag(r['lost'], `${what}.lost`),
    ...(r['about'] === undefined ? {} : { about: parseAbout(r['about'], `${what}.about`) }),
  };
}

function parseDraft(value: unknown): PanelDraft {
  const r = asRecord(value, 'thread draft');
  return {
    id: parseDecimalU64(r['id']),
    text: str(r['text'], 'thread draft.text'),
    anchor: parseAnchor(r['anchor'], 'thread draft.anchor'),
    createdMs: time(r['createdMs'], 'thread draft.createdMs'),
    updatedMs: time(r['updatedMs'], 'thread draft.updatedMs'),
  };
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
  return {
    id: parseDecimalU64(r['id']),
    origin: word(ORIGINS, r['origin'], 'thread request.origin'),
    reached: flag(r['reached'], 'thread request.reached'),
    phase: word(PHASES, r['phase'], 'thread request.phase'),
    progress: r['progress'] === null ? null : str(r['progress'], 'thread request.progress'),
    messages: array(r['messages'], 'thread request.messages').map(parseMessage),
    createdMs: time(r['createdMs'], 'thread request.createdMs'),
    updatedMs: time(r['updatedMs'], 'thread request.updatedMs'),
    anchor: r['anchor'] === null ? null : parseAnchor(r['anchor'], 'thread request.anchor'),
  };
}

export function parsePanelThread(value: unknown): PanelThread {
  const r = asRecord(value, 'panel thread');
  return {
    agent: parseAgent(r['agent'], 'panel thread.agent'),
    hold: r['hold'] === null ? null : word(HOLDS, r['hold'], 'panel thread.hold'),
    otherApp: r['otherApp'] === null ? null : str(r['otherApp'], 'panel thread.otherApp'),
    requests: array(r['requests'], 'panel thread.requests').map(parseRequest),
    drafts: array(r['drafts'], 'panel thread.drafts').map(parseDraft),
  };
}

/** How long an agent is idle before a request it was sent counts as unanswered. */
export const IDLE_UNANSWERED_MS = 30_000;

/** A terminal of the space. `idleSinceMs` is when the app first saw its agent idle or done. */
export type ThreadTerminal = Pick<TerminalSummary, 'id' | 'state' | 'agent'> & { idleSinceMs?: number };

export interface ThreadButton {
  action: 'answer' | 'send' | 'send_again' | 'close' | 'remove';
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
  urgency: Urgency;
}

/** Which request a collapsed thread shows first: a question, then a problem, then work under way. */
export const URGENCY = { question: 0, problem: 1, working: 2, quiet: 3 } as const;
export type Urgency = (typeof URGENCY)[keyof typeof URGENCY];

const ANSWER: ThreadButton = { action: 'answer', label: 'Answer' };
const SEND: ThreadButton = { action: 'send', label: 'Send' };
const SEND_AGAIN: ThreadButton = { action: 'send_again', label: 'Send again' };
const CLOSE: ThreadButton = { action: 'close', label: 'Drop request' };
const REMOVE: ThreadButton = { action: 'remove', label: 'Remove' };

function view(
  label: string,
  note: string | null,
  buttons: ThreadButton[],
  extra: { spinner?: boolean; agentSelect?: boolean; urgency?: Urgency } = {},
): RequestView {
  const urgency = URGENCY.quiet;
  return { label, note, buttons, spinner: false, agentSelect: false, disabled: false, urgency, ...extra };
}

/** The user's last message on a request, whose delivery says how far the request got. */
export function lastAsked(request: PanelRequest) {
  return [...request.messages].reverse().find((message) => message.from === 'user');
}

const PROBLEM = { urgency: URGENCY.problem };

const FINISHED_LABEL = { done: 'Done', error: "Couldn't do it", closed: 'Closed' } as const;

function finishedNote(request: PanelRequest): string | null {
  const asked = lastAsked(request);
  // A first message queued again by Send again had arrived already.
  if (!request.reached || (asked?.delivery === 'queued' && asked !== request.messages[0])) return 'Not sent';
  return request.messages.at(-1)?.text ?? null;
}

/** A terminal that reports no program leaves the app's name empty. */
export const appName = (agent: ThreadAgent | null, unnamed = 'The agent'): string => agent?.app || unnamed;

/** What a row says where another program runs in the bound terminal, or `null`. */
const runsThere = ({ otherApp }: PanelThread): string | null =>
  otherApp === null ? null : `${otherApp || 'Another program'} runs there now`;

function queuedView(thread: PanelThread): RequestView {
  const agent = appName(thread.agent);
  const changed = thread.hold === 'no_agent' || thread.hold === 'gone' ? null : runsThere(thread);
  switch (changed === null ? thread.hold : 'other_program') {
    case 'no_agent':
      return view('Choose an agent', null, [SEND, CLOSE], { agentSelect: true, ...PROBLEM });
    case 'panel_unavailable':
      return view('Waiting to send', "Combine can't read this panel now", [CLOSE], PROBLEM);
    case 'blocked':
      return view('Waiting to send', `${agent} is waiting for an answer in its terminal`, [CLOSE], PROBLEM);
    case 'not_saved':
      return view('Waiting to send', "Combine can't save this request. It keeps trying.", [CLOSE], PROBLEM);
    case 'busy':
    case null:
      return view('Sending…', null, []);
    case 'gone':
      return view('Not sent', "The agent's terminal is gone. Choose another agent.", [SEND, CLOSE], {
        agentSelect: true,
        ...PROBLEM,
      });
    case 'other_program':
      return view('Not sent', changed ?? 'Another program runs in that terminal now', [SEND, CLOSE], {
        agentSelect: true,
        ...PROBLEM,
      });
    case 'old':
      return view('Not sent', 'Written over a day ago', [
        { action: 'send', label: thread.agent === null ? 'Send' : `Send to ${appName(thread.agent, 'the agent')}` },
        CLOSE,
      ], PROBLEM);
  }
}

function agentGone(agent: ThreadAgent | null, terminals: readonly ThreadTerminal[]): boolean {
  const terminal = terminals.find((entry) => entry.id === agent?.terminal);
  return terminal === undefined || terminal.state === 'exited';
}

function sentView(
  request: PanelRequest,
  thread: PanelThread,
  terminals: readonly ThreadTerminal[],
  nowMs: number,
): RequestView {
  const { agent } = thread;
  const terminal = terminals.find((entry) => entry.id === agent?.terminal);
  if (agent === null || terminal === undefined || agentGone(agent, terminals)) {
    return view('The agent is gone', null, [SEND_AGAIN, CLOSE], { agentSelect: true, ...PROBLEM });
  }
  // The label names no program: the one sent to has left.
  const changed = runsThere(thread);
  if (changed !== null) return view('Sent', changed, [SEND_AGAIN, CLOSE], { agentSelect: true, ...PROBLEM });
  const working = request.phase === 'working';
  const label = working ? 'Working' : `Sent to ${appName(agent, 'the agent')}`;
  const spinner = { spinner: working, urgency: working ? URGENCY.working : URGENCY.quiet };
  const problem = { spinner: working, ...PROBLEM };
  const status = terminal.agent?.state ?? 'unknown';
  switch (status) {
    case 'blocked':
      return view(label, `${appName(agent)} is waiting in its terminal`, [CLOSE], problem);
    case 'error':
      return view(label, `${appName(agent)} reports an error in its terminal`, [SEND_AGAIN, CLOSE], problem);
    case 'unknown':
      return view(label, `${appName(agent)}'s status is unknown: look at its terminal`, [SEND_AGAIN, CLOSE], problem);
    case 'idle':
    case 'done': {
      if (terminal.idleSinceMs === undefined || nowMs - terminal.idleSinceMs < IDLE_UNANSWERED_MS) break;
      const last = request.messages.at(-1);
      if (last?.from === 'agent' && last.kind === 'reply') return view('Replied', last.text, [CLOSE]);
      return view(
        'No answer yet',
        `${appName(agent)} is idle and hasn't answered. If this keeps happening, restart the agent.`,
        [SEND_AGAIN, CLOSE],
        PROBLEM,
      );
    }
    case 'working':
      break;
  }
  return view(label, working ? request.progress : null, [CLOSE], spinner);
}

export function isUnfinished(request: PanelRequest): boolean {
  return request.phase !== 'done' && request.phase !== 'error' && request.phase !== 'closed';
}

/** How many requests hold a message that the next send naming an agent takes with it. */
export function waitingRequests(requests: readonly PanelRequest[]): number {
  return requests.filter((request) => isUnfinished(request) && lastAsked(request)?.delivery === 'queued').length;
}

function onlineView(
  request: PanelRequest,
  thread: PanelThread,
  terminals: readonly ThreadTerminal[],
  nowMs: number,
): RequestView {
  if (request.phase === 'done' || request.phase === 'error' || request.phase === 'closed') {
    return view(FINISHED_LABEL[request.phase], finishedNote(request), request.anchor === null ? [] : [REMOVE]);
  }
  if (request.phase === 'waiting') {
    const question = [...request.messages]
      .reverse()
      .find((message) => message.from === 'agent' && message.kind === 'question');
    const by = question?.from === 'agent' ? question.by : null;
    const label = thread.otherApp === null ? `${appName(by)} asks` : 'Question';
    return view(label, question?.text ?? null, [ANSWER, CLOSE], { urgency: URGENCY.question });
  }
  const asked = lastAsked(request);
  switch (asked?.delivery) {
    case 'queued':
      return queuedView(thread);
    case 'sending':
      return view('Sending…', null, []);
    case 'unsure': {
      const changed = runsThere(thread);
      return view(
        'May not have arrived',
        changed === null
          ? "Check the agent's terminal first: it may have been typed"
          : `${changed}. It may have been typed before.`,
        [SEND_AGAIN, CLOSE],
        { agentSelect: changed !== null || thread.hold === 'gone' || agentGone(thread.agent, terminals), ...PROBLEM },
      );
    }
    default:
      return sentView(request, thread, terminals, nowMs);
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

/** A row's pick. `byUser` tells a pick from the default it was shown with. */
export interface RowChoice extends ThreadChoice {
  byUser: boolean;
}

/** The agent picked for a panel; a `null` terminal is the entry that names none. */
export interface ThreadChoice {
  terminal: TermId | null;
  /** The thread's `otherApp` as the pick was made: a pick of the bound terminal stands only for it. */
  seen: string | null;
  /** The backend instance the terminal ID was picked from: another one may reuse it. */
  instance: string | null;
}

/** A key for a new comment or request: 32 hex digits. */
export const newKey = (): string =>
  [...crypto.getRandomValues(new Uint8Array(16))].map((byte) => byte.toString(16).padStart(2, '0')).join('');

export interface ThreadEntry {
  thread: PanelThread | null;
  /** By request ID, when that request last changed here. */
  changed: Readonly<Record<string, { at: number; seen: string }>>;
  /** Which arrival this thread is, for the sweep after a watch. */
  arrival: number;
  open: boolean;
  expanded: boolean;
  /** The rows in the order they had when the list was opened. */
  order: readonly DecimalU64[];
  /** One draft for a new request and one for each question, by `draftTarget`. */
  drafts: Readonly<Record<string, string>>;
  /** The request whose question the box answers, or `null` for a new request. */
  replyTo: DecimalU64 | null;
  /** Set while the box is on a comment and not on a request. */
  comment: CommentBox | null;
  /** What the panel draws now that comments can be on, as `subjectOf` names it; `null` while it draws none. `change` counts its redraws. */
  shown: { subject: string; change: number } | null;
  /** The box's agent. */
  choice: ThreadChoice | null;
  /** By request ID, the agent of that row. */
  rows: Readonly<Record<string, RowChoice>>;
  /** The panel was removed while its box held text, which is all that is left of it. */
  gone: boolean;
  /** A send or an action is out: the panel's thread buttons are off and the text is read-only. */
  out: boolean;
  error: string | null;
  /** The user asked for the box and it hasn't taken the focus yet. */
  wantsFocus: boolean;
  /** The request the user's own send stored, until the open list has scrolled to it. */
  scrollTo: DecimalU64 | null;
  /** The request whose Answer takes the focus once the open list shows it, after the user's press in the Tracker. */
  focusAnswer: DecimalU64 | null;
  /** The key of the request being asked, kept until the host has it. */
  askKey: string | null;
  /** When a plugin's page filled the box. */
  filledAt?: number | undefined;
}

/** How lines were picked, which says where the focus goes back to once the box is done. */
export type PickedBy = 'pointer' | 'key';

/** The box's comment: on lines just picked, or with `id` new text for a saved draft. */
export interface CommentBox {
  anchor: CommentAnchor;
  id: DecimalU64 | null;
  by: PickedBy;
  /** Sent with every save of it as a new comment, so that the host stores it once. */
  key: string;
  /** The words the box opened with, if any. Left as they are, an edit changes nothing, and a new comment is one nobody wrote. */
  opened?: string;
}

/** The entry of a panel nothing is known about. */
export const EMPTY_THREAD_ENTRY: ThreadEntry = {
  thread: null,
  changed: {},
  arrival: 0,
  open: false,
  expanded: false,
  order: [],
  drafts: {},
  replyTo: null,
  comment: null,
  shown: null,
  choice: null,
  rows: {},
  gone: false,
  out: false,
  error: null,
  wantsFocus: false,
  scrollTo: null,
  focusAnswer: null,
  askKey: null,
};

/** The key of a comment's text among the drafts. */
export const COMMENT_TARGET = 'comment';

/** What the box is writing: a comment, the answer to a question, or a new request. */
export const draftTarget = (entry: ThreadEntry): string =>
  entry.comment !== null ? COMMENT_TARGET : (entry.replyTo ?? '');

export const draftOf = (entry: ThreadEntry): string => entry.drafts[draftTarget(entry)] ?? '';

/** What the user couldn't see in the box: all but line ends and tabs. */
const UNSEEN = /(?![\t\n])[\p{Cc}\p{Cf}\u2028\u2029\p{Default_Ignorable_Code_Point}]/gu;

/** A request about something in a plugin's page, for the user to go on with: its label, and its text quoted. Null without a label. */
export function requestAbout({ label, text }: { label: string; text: string }): string | null {
  const [name, words] = [label, text].map((part) => part.replace(UNSEEN, '').trimEnd()) as [string, string];
  if (name.trim() === '') return null;
  const quote = words === '' ? [] : ['', ...words.split('\n').map((line) => `> ${line}`.trimEnd())];
  return [name.trim(), ...quote, '', ''].join('\n');
}

/** A terminal of the space that a request can be sent to. */
export interface ThreadAgentOption {
  id: TermId;
  name: string;
}

/** What a space offers its threads now. */
export interface ThreadSpace {
  terminals: ThreadTerminal[];
  agents: ThreadAgentOption[];
  /** What a send is bound to, or `null` while the host's list isn't live. */
  session: ActionSession | null;
  instance: string | null;
  lastAgent: TermId | null;
}

/**
 * Where what a comment is on is in the panel as it is drawn now. `start` and `end` are there where
 * its lines are, which may be elsewhere than they were. A passage is `changed` when other words
 * stand between its neighbours, and a passage or a part `lost` when it isn't found. A part is `undrawn`
 * while the block it is in, which is another than it was, can't be drawn. `gone` and `unloaded` are said
 * of the file of a diff, or of the text of a record.
 */
export interface CommentPlace {
  at: 'here' | 'moved' | 'other' | 'unloaded' | 'gone' | 'hidden' | 'outdated' | 'changed' | 'lost' | 'undrawn';
  start?: number;
  end?: number;
  /** A part's label now, when it is another. */
  label?: string;
  /** The review thread the comment is about is there. */
  thread?: boolean;
}

/** What a drawn thread reads and does; the store that holds the entries is the shell's. */
export interface ThreadControls {
  subscribe: (listener: () => void) => () => void;
  entry: (space: SpaceKey, panel: string) => ThreadEntry;
  drawn: (space: SpaceKey, panel: string, tile: string | undefined) => void;
  discard: (space: SpaceKey, panel: string) => void;
  scrolled: (space: SpaceKey, panel: string) => void;
  answerFocused: (space: SpaceKey, panel: string) => void;
  open: (space: SpaceKey, panel: string, choice: ThreadChoice, replyTo?: DecimalU64 | null) => void;
  /** Opens the box for a new request with `text` in it. Says why not where that would touch anything of the user's. */
  prefill: (space: SpaceKey, panel: string, choice: ThreadChoice, text: string) => string | null;
  close: (space: SpaceKey, panel: string) => void;
  focused: (space: SpaceKey, panel: string) => void;
  toggle: (space: SpaceKey, panel: string, order: readonly DecimalU64[]) => void;
  setDraft: (space: SpaceKey, panel: string, draft: string) => void;
  choose: (space: SpaceKey, panel: string, choice: ThreadChoice) => void;
  chooseRow: (space: SpaceKey, panel: string, request: DecimalU64, choice: RowChoice) => void;
  send: (space: SpaceKey, panel: string, terminal: TermId | null, expected: ActionSession) => Promise<boolean>;
  act: (space: SpaceKey, panel: string, action: ThreadAction, expected: ActionSession) => Promise<boolean>;
  /** A thread is drawn until the returned call; a box on a comment is then saved as a draft. */
  mounted: (space: SpaceKey, panel: string, session: () => ActionSession | null) => () => void;
  /** The box goes to what was just picked in the panel. A new one starts with `text`. */
  pick: (
    space: SpaceKey, panel: string, anchor: CommentAnchor, by: PickedBy, extended: boolean, choice: ThreadChoice,
    expected: ActionSession | null, text?: string,
  ) => void;
  /** Opens the box on a draft's text. */
  edit: (space: SpaceKey, panel: string, draft: PanelDraft, choice: ThreadChoice, expected: ActionSession | null) => void;
  /** Leaves the box's comment, saving its text as a draft, and runs `then` once nothing is lost. */
  leave: (space: SpaceKey, panel: string, expected: ActionSession | null, then?: () => void) => void;
  /** Saves the box's comment, and with `send` sends it. */
  saveComment: (
    space: SpaceKey, panel: string, expected: ActionSession, send?: { terminal: TermId | null },
  ) => Promise<boolean>;
  sendDrafts: (
    space: SpaceKey, panel: string, ids: readonly DecimalU64[], terminal: TermId | null, expected: ActionSession,
  ) => Promise<boolean>;
  /** Where it comes in what the panel draws now, for listing comments in that order. */
  rank: (space: SpaceKey, panel: string, anchor: CommentAnchor) => number;
  /** Where it is in what the panel draws now; `null` while that is nothing to comment on. */
  place: (space: SpaceKey, panel: string, anchor: CommentAnchor) => CommentPlace | null;
  /** Has the panel go to it. */
  goTo: (space: SpaceKey, panel: string, anchor: CommentAnchor, to?: 'thread') => void;
  /** Opens the list, if it is closed with its plain requests in `order`, at one of its rows. */
  showRow: (space: SpaceKey, panel: string, id: DecimalU64, order: readonly DecimalU64[]) => void;
}

export interface PanelThreads<Store extends ThreadControls = ThreadControls> {
  store: Store;
  space: (space: SpaceKey) => ThreadSpace;
}

/**
 * The name a removed panel's kept text goes by: apart from the panel's ID, which a new panel may
 * take. A panel ID has no control character, so no panel is ever named this.
 */
export const removedName = (panel: string, removal: number): string => `${panel}\u0000${removal}`;

/** The panel ID in a name from `removedName`, or the ID given. */
export const panelOfName = (name: string): string => name.split('\u0000')[0]!;

/** A text of a record, as the user knows it. */
export const textName = ({ part, author }: Pick<TextName, 'part' | 'author'>): string =>
  (part === 'description' ? 'the description' : author === null ? `a ${part}` : `${author}'s ${part}`);

/** What a comment is on, as the box and the list name it. */
export function linesLabel(anchor: CommentAnchor): string {
  if (anchor.type === 'passage' && anchor.of !== undefined) {
    const name = textName(anchor.of);
    return anchor.of.part !== 'description' && anchor.of.author !== null ? name : name.replace(/^./, (first) => first.toUpperCase());
  }
  if (anchor.type === 'part') {
    const { kind, id, text } = anchor;
    return `${kind === 'node' ? 'Node' : 'Group'} ${id}${text === '' ? '' : `, "${text.replaceAll('\n', ' ')}"`}`;
  }
  const { start, end } = anchor;
  const lines = start === end ? `line ${start}` : `lines ${start}–${end}`;
  if (anchor.type === 'diff') return `${anchor.path}, ${anchor.side} ${lines}`;
  return anchor.file === null ? `L${lines.slice(1)} of this note` : `${anchor.file}, ${lines}`;
}

/** Goes to what a comment is on, or to the review thread it is about. */
export type CommentReach = (anchor: CommentAnchor, to?: 'thread') => void;

/** Names what a comment's anchor is in, so that comments on something else are told apart. */
export function subjectOf(anchor: DiffAnchor | Pick<PassageAnchor, 'type' | 'file' | 'of'> | Pick<PartAnchor, 'type' | 'note'>): string {
  switch (anchor.type) {
    case 'diff': return `diff:${anchor.subject?.id ?? ''}`;
    case 'passage':
      if (anchor.of !== undefined) return `text:${anchor.of.subject.id}`;
      return anchor.file === null ? 'note' : `file:${anchor.file}`;
    case 'part': return anchor.note === undefined ? 'diagram' : subjectOf({ type: 'passage', file: anchor.note.file });
  }
}

const fileLabel = (file: string | null): string => (file === null ? "In this panel's earlier text" : `In ${file}`);

/** What the list calls comments on something that isn't drawn now. */
export function subjectLabel(anchor: CommentAnchor): string {
  switch (anchor.type) {
    case 'diff': return anchor.subject?.label || 'Another diff';
    case 'passage': return anchor.of === undefined ? fileLabel(anchor.file) : anchor.of.subject.label || 'Another record';
    case 'part': return anchor.note === undefined ? 'In an earlier diagram' : fileLabel(anchor.note.file);
  }
}

/** What the box opens with for a review thread. */
export const ADDRESS_TEXT = 'Address this comment.';

/** Whose review thread a comment is about, or `null` for one on lines alone. */
export function aboutLabel(anchor: CommentAnchor): string | null {
  if (anchor.type !== 'diff' || anchor.about === undefined) return null;
  return `About ${anchor.about.said[0]?.author ?? 'a reviewer'}'s comment`;
}

export const lowerFirst = (text: string): string => text.replace(/^./, (first) => first.toLowerCase());

/** A box on lines, as screen readers name it. */
export const commentLabel = (anchor: CommentAnchor): string =>
  [`Comment on ${namesPath(anchor) ? linesLabel(anchor) : lowerFirst(linesLabel(anchor))}`, aboutLabel(anchor)?.replace('About', 'about')].filter(Boolean).join(', ');

const namesPath = (anchor: CommentAnchor): boolean =>
  anchor.type === 'diff' || (anchor.type === 'passage' && (anchor.of === undefined ? anchor.file !== null : anchor.of.author !== null));

/** Whether Shift-click leaves the box's lines as they are: a saved draft's, and those of a review thread. */
export const linesFixed = (box: Pick<CommentBox, 'id' | 'anchor'> | null | undefined): boolean =>
  box != null && (box.id !== null || box.anchor.type !== 'diff' || box.anchor.about !== undefined);

/**
 * Whether two comments are on the same lines, passage or part. Two passages are told apart by their
 * words and what stands around them, as the daemon does, since a send may change their lines.
 */
export function sameAnchor(a: CommentAnchor, b: CommentAnchor): boolean {
  if (a.type === 'diff') return b.type === 'diff' && sameLines(a, b);
  if (a.type === 'part') {
    return b.type === 'part' && a.kind === b.kind && a.id === b.id && a.text === b.text
      && a.note?.file === b.note?.file && a.note?.hash === b.note?.hash
      && a.note?.before === b.note?.before && a.note?.after === b.note?.after;
  }
  return b.type === 'passage' && a.file === b.file && a.text === b.text && a.before === b.before && a.after === b.after
    && a.of?.subject.id === b.of?.subject.id && sameText(a.of, b.of);
}

/** What a comment made in a detail popup is on: lines of the diff, or a passage of one of the record's texts. */
export type PopupAnchor = DiffAnchor | PassageAnchor;

/** Whether both name the same text of one record. Its author and its link say nothing about that. */
export const sameText = (a: Pick<TextName, 'part' | 'id'> | undefined, b: Pick<TextName, 'part' | 'id'> | undefined): boolean =>
  a?.part === b?.part && a?.id === b?.id;

/**
 * Two review threads on the same lines are told apart, and the user's own comment from both. The
 * same numbers in another version of the file, or without one against another base, are other lines.
 */
export const sameLines = (a: DiffAnchor, b: DiffAnchor): boolean =>
  a.path === b.path && a.side === b.side && a.section === b.section && a.start === b.start && a.end === b.end
  && a.subject?.id === b.subject?.id && (a.about === undefined) === (b.about === undefined)
  && a.about?.url === b.about?.url
  && (a.about !== undefined || (a.blob === b.blob && (a.blob !== null || a.subject?.label === b.subject?.label)));

/** The most bytes a path takes once quoted; a comment on a longer one is refused. */
export const PATH_QUOTED_MAX_BYTES = 1_024;

/** The most bytes a part's ID takes once quoted. */
export const PART_ID_QUOTED_MAX_BYTES = 512;

/** Every UTF-16 unit of the text as a `\u` escape. */
export const codeUnits = (text: string): string => Array.from({ length: text.length }, (_, at) =>
  `\\u${text.charCodeAt(at).toString(16).padStart(4, '0')}`).join('');

/**
 * What an agent program could read as a mention, as a pattern with the `u` flag: of a file, any `@`
 * but one that goes on a word; of a skill, a `$` before a name with a letter in it, which Codex takes
 * in the middle of a word too. `escapedFor` says which programs do.
 */
export const MENTION = String.raw`(?<![A-Za-z0-9])@|\$(?=[0-9_:\-]*[A-Za-z])`;

/** Whether a program that reports itself as `app` could read `$name` as a call of that skill: any but these. */
export const callsSkills = (app: string | null | undefined): boolean => app !== 'claude-code' && app !== 'opencode';

/** What an escape is to match, as it is typed for a program that does or doesn't call skills so. */
export const escapedFor = (character: string, skills: boolean): string =>
  (character === '$' && !skills ? character : codeUnits(character));

/** A character of a name. With the brackets, so that nothing in one reads as a marker of the daemon's frame. */
const NAME_CHARACTER = new RegExp(String.raw`(["\\])|([\p{Cc}\p{Cf}\u2028\u2029[\]]|${MENTION})|[^]`, 'gu');

/** The characters of a name, each as it is typed: what can't be seen is escaped too. */
export const typedCharacters = (name: string, skills: boolean): string[] =>
  [...name.matchAll(NAME_CHARACTER)].map(([character, quoted, escaped]) =>
    (quoted !== undefined ? `\\${character}` : escaped === undefined ? character : escapedFor(character, skills)));

/** A path as a JSON string that also escapes what can't be seen, as the daemon types it. */
export const quotedPath = (path: string, skills: boolean): string => `"${typedCharacters(path, skills).join('')}"`;

/** As the daemon counts at a save, where the agent isn't known: as written for one that calls skills by `$`. */
export const pathTooLong = (path: string): boolean => quotedBytes(path) > PATH_QUOTED_MAX_BYTES;

const quotedBytes = (name: string): number => new TextEncoder().encode(quotedPath(name, true)).length;

/** Whether the host would refuse a comment there for the length of a path or an ID. */
export function unquotable(anchor: CommentAnchor): boolean {
  switch (anchor.type) {
    case 'diff': return pathTooLong(anchor.path);
    case 'passage': return anchor.file !== null && pathTooLong(anchor.file);
    case 'part': return quotedBytes(anchor.id) > PART_ID_QUOTED_MAX_BYTES
      || (anchor.note != null && anchor.note.file !== null && pathTooLong(anchor.note.file));
  }
}
