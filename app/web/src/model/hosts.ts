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
import { type SpaceKey, spaceKeyId } from './space';

export type TerminalState = 'running' | 'waiting' | 'idle' | 'exited' | 'unknown';

export type ConnectionState =
  | { kind: 'connecting' }
  | { kind: 'connected' }
  | { kind: 'dropped'; reason: string; detail: string | null; retryInMs: number }
  | { kind: 'reconnecting'; attempt: number }
  | { kind: 'failed'; message: string; detail: string | null };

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
}

export interface HostView {
  name: string;
  hostId: HostId | null;
  connection: ConnectionState;
  spaces: SpaceView[];
  /** The spaces came from a `terminals` snapshot of the current connection. */
  spacesLive: boolean;
  /** How many times the connection has become connected since the app started. */
  connectionNumber: DecimalU64;
  /** `null` until the host's first terminal list has arrived. */
  backend: BackendView | null;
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
  };
}

function parseHost(value: unknown, what: string): HostView {
  const r = asRecord(value, what);
  const hostId = r['hostId'] === null ? null : parseHostId(r['hostId'], `${what}.hostId`);
  const host: HostView = {
    name: str(r['name'], `${what}.name`),
    hostId,
    connection: parseConnection(r['connection'], `${what}.connection`),
    spaces: array(r['spaces'], `${what}.spaces`).map((s, i) => parseSpace(s, `${what}.spaces[${i}]`)),
    spacesLive: bool(r['spacesLive'], `${what}.spacesLive`),
    connectionNumber: parseDecimalU64(r['connectionNumber']),
    backend: parseBackend(r['backend'], `${what}.backend`),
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

/** Connected and has sent its terminal list on this connection: the spaces can be trusted. */
export function isLive(host: HostView): boolean {
  return isConnected(host) && host.spacesLive;
}
