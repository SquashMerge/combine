import {
  type DecimalU64,
  type HostId,
  ModelError,
  asRecord,
  type TermId,
  parseDecimalU64,
  parseHostId,
  parseTermId,
} from './ids';
import { type PanelThread, parsePanelThread } from './panelThreads';
import { type SpaceKey, spaceKeyId } from './space';

export type TerminalState = 'running' | 'waiting' | 'idle' | 'exited' | 'unknown';

export type ConnectionState =
  | { kind: 'connecting' }
  | { kind: 'connected' }
  | { kind: 'dropped'; reason: string; detail: string | null; retryInMs: number }
  | { kind: 'reconnecting'; attempt: number }
  | { kind: 'failed'; message: string; detail: string | null }
  /** Taken out of the app's list with a removal. */
  | { kind: 'removed' };

export type AgentState = 'idle' | 'working' | 'done' | 'blocked' | 'error' | 'unknown';
export type AgentKind = 'permission' | 'question' | 'auth';

/** A terminal program's own status report. `word` is the program's word for `unknown`. */
export interface AgentView {
  state: AgentState;
  word: string | null;
  kind: AgentKind | null;
  progress: number | null;
  msg: string | null;
  /** The program, as it reports itself. */
  app: string | null;
  turn: DecimalU64;
}

/** How an event subscription delivers to a terminal's agent. */
export type SubscriptionDelivery = 'prompt' | 'stream' | 'inbox';

export interface TerminalSummary {
  id: TermId;
  name: string;
  command: string;
  state: TerminalState;
  /** `null` when the program has made no report, so the row shows no agent badge. */
  agent: AgentView | null;
  /** The delivery of the subscription of the terminal's agent, `null` when it has none. */
  subscribed: SubscriptionDelivery | null;
  /** The daemon's reason Describe can't reach the terminal's agent, `null` when it can or there is no agent. */
  promptRefusal: string | null;
  /** The folder it runs in. */
  cwd?: string;
  /** The herdr space it says it is in, by that space's own ID. */
  herdrSpace?: string | null;
}

/** A subscribed agent session that is matched to no terminal. */
export interface SessionView {
  id: string;
  agent: string;
  title: string | null;
}

export interface SpaceView {
  key: SpaceKey;
  /** What the rail calls the space: the daemon's name for it (herdr's space name, else the folder's). */
  name: string;
  terminals: TerminalSummary[];
  sessions: SessionView[];
}

/** The backend that owns a host's terminals. `instance` tells one backend of that kind from another. */
export interface BackendView {
  id: string;
  instance: string | null;
  /** Its version, and that of the daemon that named it. For the user to read, and null when not told. */
  version?: string | null;
  daemonVersion?: string | null;
}

const ITEM_STATUSES = ['todo', 'in_progress', 'waiting_on_operator', 'blocked', 'done'] as const;
const PRESENCES = ['here', 'moved', 'other_program', 'gone'] as const;

export type ItemStatus = (typeof ITEM_STATUSES)[number];
/** Where an item's agent is: in its space, in another one, replaced in its terminal, or gone. */
export type OwnerPresence = (typeof PRESENCES)[number];

/** The agent that registered an item. `app` is empty when it named no program. */
export interface ItemOwner {
  terminal: TermId;
  app: string;
  presence: OwnerPresence;
}

/** Where an item leads: a web page, a panel of its space, or a Markdown file of its folder. */
export type ItemLink =
  | { url: string }
  /** The title as it was when the agent gave the link, one safe line. */
  | { panel: { id: string; title: string | null } }
  | { file: string };

/** One thing an agent registered for the user. All text but the title may be anything it wrote. */
export interface TrackerItem {
  id: DecimalU64;
  /** The space's path on the item's host. */
  space: string;
  /** One line, safe to show. */
  title: string;
  status: ItemStatus;
  /** Markdown. */
  detail: string | null;
  links: ItemLink[];
  owner: ItemOwner | null;
  writtenMs: number;
  checkedMs: number;
  /** Since when it has its status. */
  statusMs: number;
  /** Which time it waited for the user last: an answer names it. Another each time an agent asks anew. */
  wait: DecimalU64 | null;
  doneBy: 'agent' | 'user' | null;
  /** Until when the user has put it off, also once that time has passed. */
  postponedUntilMs: number | null;
  /** The user's Start of the item, while it has one. */
  start: PanelThread | null;
  /** The user's answer to it, while it has one. */
  answer: PanelThread | null;
  /** The `wait` that `answer` is for: another than the item's once the item has asked anew. */
  answerTo: DecimalU64 | null;
  /** Which press `start` is of, and `answer`: another for each. */
  startPress: DecimalU64 | null;
  answerPress: DecimalU64 | null;
}

/** A request of a panel's thread that an agent answered with a question. The title is one safe line. */
export interface Question {
  /** The space's path on the question's host. */
  space: string;
  panel: string;
  request: DecimalU64;
  /** Which of the request's questions it is: an answer names both. */
  asking: number;
  title: string | null;
  /** The whole question, with its lines. */
  text: string;
  /** The host had no room for all of `text`. */
  cut: boolean;
  askedMs: number;
  /** The agent an answer goes to. */
  agent: ItemOwner | null;
  closed: boolean;
}

export interface HostView {
  name: string;
  hostId: HostId | null;
  connection: ConnectionState;
  thisMac?: boolean;
  /** How the host's Combine is to the app, where that is why it failed. */
  combine?: 'older' | 'newer';
  spaces: SpaceView[];
  /** The spaces came from a `terminals` snapshot of the current connection. */
  spacesLive: boolean;
  /** How many times the connection has become connected since the app started. */
  connectionNumber: DecimalU64;
  /** `null` until the host's first terminal list has arrived. */
  backend: BackendView | null;
  /** The host's Tracker, in the daemon's order; the last one of a host that dropped. None is empty. */
  tracker?: TrackerItem[];
  /** The newest Tracker was too large to be sent: `tracker` is the last one that was. */
  trackerUnsent?: boolean;
  /** The questions that wait for the user, the oldest first; the last ones of a host that dropped. None is empty. */
  questions?: Question[];
  /** All that wait, also those `questions` leaves out. */
  questionsTotal?: number;
}

export interface ConfigStatus {
  path: string;
  error: string | null;
}

export interface HostsSnapshot {
  revision: DecimalU64;
  config: ConfigStatus;
  hosts: HostView[];
}

const TERMINAL_STATES: readonly string[] = ['running', 'waiting', 'idle', 'exited', 'unknown'];
const AGENT_STATES: readonly string[] = ['idle', 'working', 'done', 'blocked', 'error', 'unknown'];
const AGENT_KINDS: readonly string[] = ['permission', 'question', 'auth'];
const U32_MAX = 4294967295;

function str(value: unknown, what: string): string {
  if (typeof value !== 'string') throw new ModelError(`${what} must be a string`);
  return value;
}

function nullableStr(value: unknown, what: string): string | null {
  return value === null ? null : str(value, what);
}

function u32(value: unknown, what: string): number {
  if (typeof value !== 'number' || !Number.isInteger(value) || value < 0 || value > U32_MAX) {
    throw new ModelError(`${what} must be an unsigned 32-bit integer`);
  }
  return value;
}

function bool(value: unknown, what: string): boolean {
  if (typeof value !== 'boolean') throw new ModelError(`${what} must be a boolean`);
  return value;
}

function array(value: unknown, what: string): unknown[] {
  if (!Array.isArray(value)) throw new ModelError(`${what} must be an array`);
  return value;
}

function parseConnection(value: unknown, what: string): ConnectionState {
  const r = asRecord(value, what);
  switch (r['kind']) {
    case 'connecting':
      return { kind: 'connecting' };
    case 'connected':
      return { kind: 'connected' };
    case 'dropped':
      return {
        kind: 'dropped',
        reason: str(r['reason'], `${what}.reason`),
        detail: nullableStr(r['detail'], `${what}.detail`),
        retryInMs: u32(r['retryInMs'], `${what}.retryInMs`),
      };
    case 'reconnecting':
      return { kind: 'reconnecting', attempt: u32(r['attempt'], `${what}.attempt`) };
    case 'failed':
      return {
        kind: 'failed',
        message: str(r['message'], `${what}.message`),
        detail: nullableStr(r['detail'], `${what}.detail`),
      };
    case 'removed':
      return { kind: 'removed' };
    default:
      throw new ModelError(`${what}.kind is not a known connection state`);
  }
}

function parseAgent(value: unknown, what: string): AgentView | null {
  if (value === null) return null;
  const r = asRecord(value, what);
  const state = str(r['state'], `${what}.state`);
  if (!AGENT_STATES.includes(state)) {
    throw new ModelError(`${what}.state is not a known agent state`);
  }
  const kind = nullableStr(r['kind'], `${what}.kind`);
  if (kind !== null && !AGENT_KINDS.includes(kind)) {
    throw new ModelError(`${what}.kind is not a known agent kind`);
  }
  const progress = r['progress'];
  if (
    progress !== null &&
    (typeof progress !== 'number' || !Number.isInteger(progress) || progress < 0 || progress > 100)
  ) {
    throw new ModelError(`${what}.progress must be an integer from 0 to 100 or null`);
  }
  return {
    state: state as AgentState,
    word: nullableStr(r['word'], `${what}.word`),
    kind: kind as AgentKind | null,
    progress,
    msg: nullableStr(r['msg'], `${what}.msg`),
    app: nullableStr(r['app'], `${what}.app`),
    turn: parseDecimalU64(r['turn']),
  };
}

function parseSubscribed(value: unknown, what: string): SubscriptionDelivery | null {
  if (value === null || value === 'prompt' || value === 'stream' || value === 'inbox') return value;
  throw new ModelError(`${what} must be null, "prompt", "stream" or "inbox"`);
}

function parseTerminal(value: unknown, what: string): TerminalSummary {
  const r = asRecord(value, what);
  const state = str(r['state'], `${what}.state`);
  if (!TERMINAL_STATES.includes(state)) {
    throw new ModelError(`${what}.state is not a known terminal state`);
  }
  return {
    id: parseTermId(r['id'], `${what}.id`),
    name: str(r['name'], `${what}.name`),
    command: str(r['command'], `${what}.command`),
    state: state as TerminalState,
    agent: parseAgent(r['agent'], `${what}.agent`),
    subscribed: parseSubscribed(r['subscribed'], `${what}.subscribed`),
    promptRefusal: nullableStr(r['promptRefusal'], `${what}.promptRefusal`),
    ...(r['cwd'] === undefined ? {} : { cwd: str(r['cwd'], `${what}.cwd`) }),
    ...(r['herdrSpace'] === undefined ? {} : { herdrSpace: nullableStr(r['herdrSpace'], `${what}.herdrSpace`) }),
  };
}

function parseSession(value: unknown, what: string): SessionView {
  const r = asRecord(value, what);
  return {
    id: str(r['id'], `${what}.id`),
    agent: str(r['agent'], `${what}.agent`),
    title: nullableStr(r['title'], `${what}.title`),
  };
}

function parseSpace(value: unknown, what: string): SpaceView {
  const r = asRecord(value, what);
  const key = asRecord(r['key'], `${what}.key`);
  return {
    key: {
      hostId: parseHostId(key['hostId'], `${what}.key.hostId`),
      path: str(key['path'], `${what}.key.path`),
    },
    name: str(r['name'], `${what}.name`),
    terminals: array(r['terminals'], `${what}.terminals`).map((t, i) =>
      parseTerminal(t, `${what}.terminals[${i}]`),
    ),
    sessions: array(r['sessions'], `${what}.sessions`).map((s, i) => parseSession(s, `${what}.sessions[${i}]`)),
  };
}

function parseBackend(value: unknown, what: string): BackendView | null {
  if (value === null) return null;
  const r = asRecord(value, what);
  return {
    id: str(r['id'], `${what}.id`),
    instance: nullableStr(r['instance'], `${what}.instance`),
    version: nullableStr(r['version'], `${what}.version`),
    daemonVersion: nullableStr(r['daemonVersion'], `${what}.daemonVersion`),
  };
}

function oneOf<T extends string>(words: readonly T[], value: unknown, what: string): T {
  const word = words.find((known) => known === value);
  if (word === undefined) throw new ModelError(`${what} is not a known word`);
  return word;
}

/** A time a date can hold, or none: an odd one never costs the item its row. */
const shownTime = (value: unknown): number | null =>
  typeof value === 'number' && value >= 0 && value <= 8_640_000_000_000_000 ? value : null;

function timeMs(value: unknown, what: string): number {
  if (typeof value !== 'number' || !Number.isSafeInteger(value) || value < 0) {
    throw new ModelError(`${what} must be a time in milliseconds`);
  }
  return value;
}

function placeIn(value: unknown, what: string): number {
  if (typeof value !== 'number' || !Number.isSafeInteger(value) || value < 0) {
    throw new ModelError(`${what} must be a place in a list`);
  }
  return value;
}

function parseOwner(value: unknown, what = 'item.owner'): ItemOwner | null {
  if (value === null) return null;
  const r = asRecord(value, what);
  return {
    terminal: parseTermId(r['terminal'], `${what}.terminal`),
    app: str(r['app'], `${what}.app`),
    presence: oneOf(PRESENCES, r['presence'], `${what}.presence`),
  };
}

function parseItemLink(value: unknown): ItemLink {
  const link = asRecord(value, 'item.link');
  if (link['panel'] !== undefined) {
    const panel = asRecord(link['panel'], 'item.link.panel');
    return { panel: { id: str(panel['id'], 'item.link.panel.id'), title: nullableStr(panel['title'], 'item.link.panel.title') } };
  }
  if (link['file'] !== undefined) return { file: str(link['file'], 'item.link.file') };
  return { url: str(link['url'], 'item.link.url') };
}

function parseItem(value: unknown): TrackerItem {
  const r = asRecord(value, 'item');
  return {
    id: parseDecimalU64(r['id']),
    space: str(r['space'], 'item.space'),
    title: str(r['title'], 'item.title'),
    status: oneOf(ITEM_STATUSES, r['status'], 'item.status'),
    detail: nullableStr(r['detail'], 'item.detail'),
    links: array(r['links'], 'item.links').map(parseItemLink),
    owner: parseOwner(r['owner']),
    writtenMs: timeMs(r['writtenMs'], 'item.writtenMs'),
    checkedMs: timeMs(r['checkedMs'], 'item.checkedMs'),
    statusMs: timeMs(r['statusMs'], 'item.statusMs'),
    wait: r['wait'] === null ? null : parseDecimalU64(r['wait']),
    doneBy: r['doneBy'] === null ? null : oneOf(['agent', 'user'], r['doneBy'], 'item.doneBy'),
    postponedUntilMs: shownTime(r['postponedUntilMs']),
    start: r['start'] === null ? null : parsePanelThread(r['start']),
    answer: r['answer'] === null ? null : parsePanelThread(r['answer']),
    answerTo: r['answerTo'] === null ? null : parseDecimalU64(r['answerTo']),
    startPress: r['startPress'] === null ? null : parseDecimalU64(r['startPress']),
    answerPress: r['answerPress'] === null ? null : parseDecimalU64(r['answerPress']),
  };
}

/** The items that can be read. One that can't is left out: it must not cost the host its spaces. */
function parseTracker(value: unknown): TrackerItem[] {
  if (!Array.isArray(value)) return [];
  return value.flatMap((item: unknown) => {
    try {
      return [parseItem(item)];
    } catch {
      return [];
    }
  });
}

function parseQuestion(value: unknown): Question {
  const r = asRecord(value, 'question');
  return {
    space: str(r['space'], 'question.space'),
    panel: str(r['panel'], 'question.panel'),
    request: parseDecimalU64(r['request']),
    asking: placeIn(r['asking'], 'question.asking'),
    title: nullableStr(r['title'], 'question.title'),
    text: str(r['text'], 'question.text'),
    cut: bool(r['cut'], 'question.cut'),
    askedMs: timeMs(r['askedMs'], 'question.askedMs'),
    agent: parseOwner(r['agent'], 'question.agent'),
    closed: bool(r['closed'], 'question.closed'),
  };
}

const parseCount = (value: unknown): number => (Number.isSafeInteger(value) && (value as number) >= 0 ? (value as number) : 0);

/** As `parseTracker`: one question that can't be read is left out. */
function parseQuestions(value: unknown): Question[] {
  if (!Array.isArray(value)) return [];
  return value.flatMap((question: unknown) => {
    try {
      return [parseQuestion(question)];
    } catch {
      return [];
    }
  });
}

function parseHost(value: unknown, what: string): HostView {
  const r = asRecord(value, what);
  const hostId = r['hostId'] === null ? null : parseHostId(r['hostId'], `${what}.hostId`);
  const host: HostView = {
    name: str(r['name'], `${what}.name`),
    hostId,
    connection: parseConnection(r['connection'], `${what}.connection`),
    ...(r['thisMac'] === true ? { thisMac: true } : {}),
    ...(r['combine'] === undefined ? {} : { combine: combineAge(r['combine'], `${what}.combine`) }),
    spaces: array(r['spaces'], `${what}.spaces`).map((s, i) => parseSpace(s, `${what}.spaces[${i}]`)),
    spacesLive: bool(r['spacesLive'], `${what}.spacesLive`),
    connectionNumber: parseDecimalU64(r['connectionNumber']),
    backend: parseBackend(r['backend'], `${what}.backend`),
    tracker: parseTracker(r['tracker']),
    trackerUnsent: r['trackerUnsent'] === true,
    questions: parseQuestions(r['questions']),
    questionsTotal: parseCount(r['questionsTotal']),
  };
  if (host.hostId === null && host.spaces.length > 0) {
    throw new ModelError(`${what} has spaces but no hostId`);
  }
  for (const space of host.spaces) {
    if (space.key.hostId !== host.hostId) {
      throw new ModelError(`${what} has a space keyed by another host: ${spaceKeyId(space.key)}`);
    }
  }
  return host;
}

function combineAge(value: unknown, what: string): 'older' | 'newer' {
  if (value === 'older' || value === 'newer') return value;
  throw new ModelError(`${what} is not older or newer`);
}

export function parseHostsSnapshot(json: unknown): HostsSnapshot {
  const r = asRecord(json, 'snapshot');
  const config = asRecord(r['config'], 'snapshot.config');
  const hosts = array(r['hosts'], 'snapshot.hosts').map((h, i) =>
    parseHost(h, `snapshot.hosts[${i}]`),
  );
  const seen = new Set<string>();
  for (const host of hosts) {
    if (host.hostId === null) continue;
    if (seen.has(host.hostId)) throw new ModelError(`two hosts share hostId ${host.hostId}`);
    seen.add(host.hostId);
  }
  return {
    revision: parseDecimalU64(r['revision']),
    config: {
      path: str(config['path'], 'snapshot.config.path'),
      error: nullableStr(config['error'], 'snapshot.config.error'),
    },
    hosts,
  };
}

export function isConnected(host: HostView): boolean {
  return host.connection.kind === 'connected';
}

/** Whether the host was taken out of the app's list. One that is back has a row of its own. */
export function isRemoved({ hosts }: HostsSnapshot, hostId: HostId): boolean {
  const rows = hosts.filter((host) => host.hostId === hostId);
  return rows.length > 0 && rows.every((host) => host.connection.kind === 'removed');
}

/** Connected and has sent its terminal list on this connection: the spaces can be trusted. */
export function isLive(host: HostView): boolean {
  return isConnected(host) && host.spacesLive;
}
