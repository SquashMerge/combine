import type {
  AgentKind,
  AgentState,
  AgentView,
  HostView,
  HostsSnapshot,
  SpaceView,
  TerminalSummary,
} from './hosts';
import { isLive } from './hosts';
import type { DecimalU64, HostId, TermId } from './ids';
import type { SpaceKey } from './space';

/** How many places the rail's notices take: all of them up to this many, else one less and `+N more` (a starting value). */
export const NOTICES_SHOWN = 3;

/** A terminal's identity across hosts. */
export function terminalKey(hostId: HostId, id: TermId): string {
  return `${hostId} ${id}`;
}

/** A viewed `done`: the turn it was viewed at, and the backend instance that reported it. */
export interface SeenMark {
  turn: DecimalU64;
  /** The host's backend instance when the mark was made, `null` when the backend names none. */
  instance: string | null;
}

/** The `done` agents this client has viewed, by terminal key. */
export type Seen = ReadonlyMap<string, SeenMark>;

export const NO_SEEN: Seen = new Map();

/** The turn at which this client viewed a terminal's `done`, if it has. */
export function seenTurn(seen: Seen, key: string): DecimalU64 | undefined {
  return seen.get(key)?.turn;
}

/** A `done` agent whose turn this client hasn't viewed. */
export function isDoneUnseen(agent: AgentView, seenTurn: DecimalU64 | undefined): boolean {
  return agent.state === 'done' && seenTurn !== agent.turn;
}

/** The live host and terminal a key names, or `null`. */
function findTerminal(
  snapshot: HostsSnapshot,
  key: string,
): { host: HostView; terminal: TerminalSummary } | null {
  for (const host of snapshot.hosts) {
    if (!isLive(host) || host.hostId === null) continue;
    for (const space of host.spaces) {
      for (const terminal of space.terminals) {
        if (terminalKey(host.hostId, terminal.id) === key) return { host, terminal };
      }
    }
  }
  return null;
}

function instanceOf(host: HostView): string | null {
  return host.backend?.instance ?? null;
}

/** Marks a `done` terminal as viewed at its current turn. Any other terminal changes nothing. */
export function markSeen(seen: Seen, snapshot: HostsSnapshot, key: string): Seen {
  const found = findTerminal(snapshot, key);
  const agent = found?.terminal.agent ?? null;
  if (found === null || agent === null || agent.state !== 'done') return seen;
  const instance = instanceOf(found.host);
  const mark = seen.get(key);
  if (mark !== undefined && mark.turn === agent.turn && mark.instance === instance) return seen;
  return new Map(seen).set(key, { turn: agent.turn, instance });
}

/** The host a terminal key names, if it is in the snapshot. */
function hostOf(snapshot: HostsSnapshot, key: string): HostView | undefined {
  return snapshot.hosts.find((host) => host.hostId !== null && key.startsWith(`${host.hostId} `));
}

/** Drops each mark whose terminal isn't `done` at that turn, under the same backend instance, on
 * a live host any more. A mark whose host is away (dropped, reconnecting, or connected before its
 * first terminal list) is kept, so a `done` viewed before a reconnect stays viewed after it if
 * the terminal and its turn are unchanged on the same core. A host that is no longer configured,
 * or whose first live list names another backend instance, loses its marks. */
export function pruneSeen(seen: Seen, snapshot: HostsSnapshot): Seen {
  let kept: Map<string, SeenMark> | null = null;
  for (const [key, mark] of seen) {
    const host = hostOf(snapshot, key);
    if (host !== undefined && !isLive(host)) continue;
    const found = findTerminal(snapshot, key);
    const agent = found?.terminal.agent ?? null;
    if (
      found !== null &&
      agent !== null &&
      agent.state === 'done' &&
      agent.turn === mark.turn &&
      instanceOf(found.host) === mark.instance
    ) {
      continue;
    }
    kept ??= new Map(seen);
    kept.delete(key);
  }
  return kept ?? seen;
}

export interface AgentBadge {
  state: AgentState;
  text: string;
  tooltip: string | null;
  /** Blocked, error, or a `done` this client hasn't viewed. */
  attention: boolean;
}

/** What a terminal row shows for its agent, or `null` when the program has made no report. */
export function agentBadge(agent: AgentView | null, seenTurn: DecimalU64 | undefined): AgentBadge | null {
  if (agent === null) return null;
  let text: string = agent.state;
  if (agent.state === 'unknown') text = agent.word ?? 'unknown';
  if (agent.state === 'blocked' && agent.kind !== null) text = `blocked (${agent.kind})`;
  const tooltip = [agent.progress !== null ? `${agent.progress}%` : null, agent.msg]
    .filter((part): part is string => part !== null && part !== '')
    .join(' · ');
  return {
    state: agent.state,
    text,
    tooltip: tooltip === '' ? null : tooltip,
    attention:
      agent.state === 'blocked' || agent.state === 'error' || isDoneUnseen(agent, seenTurn),
  };
}

export interface SpaceAttention {
  blocked: number;
  error: number;
  done: number;
}

/** A space's blocked and errored agents, and its `done` ones this client hasn't viewed. */
export function spaceAttention(space: SpaceView, seen: Seen, hostId: HostId): SpaceAttention {
  const counts: SpaceAttention = { blocked: 0, error: 0, done: 0 };
  for (const terminal of space.terminals) {
    const { agent } = terminal;
    if (agent === null) continue;
    if (agent.state === 'blocked') counts.blocked += 1;
    else if (agent.state === 'error') counts.error += 1;
    else if (isDoneUnseen(agent, seenTurn(seen, terminalKey(hostId, terminal.id)))) counts.done += 1;
  }
  return counts;
}

/** A host's attention: the sum over its spaces of what each space's row counts. */
export function hostAttention(spaces: readonly SpaceView[], seen: Seen, hostId: HostId): SpaceAttention {
  const total: SpaceAttention = { blocked: 0, error: 0, done: 0 };
  for (const space of spaces) {
    const counts = spaceAttention(space, seen, hostId);
    total.blocked += counts.blocked;
    total.error += counts.error;
    total.done += counts.done;
  }
  return total;
}

export interface AttentionPart {
  state: 'blocked' | 'error' | 'done';
  text: string;
}

/** The parts of a space badge that aren't zero, in the order blocked, error, done. */
export function attentionParts(attention: SpaceAttention): AttentionPart[] {
  const parts: AttentionPart[] = [];
  if (attention.blocked > 0) parts.push({ state: 'blocked', text: `${attention.blocked} blocked` });
  if (attention.error > 0) {
    parts.push({
      state: 'error',
      text: `${attention.error} ${attention.error === 1 ? 'error' : 'errors'}`,
    });
  }
  if (attention.done > 0) parts.push({ state: 'done', text: `${attention.done} done` });
  return parts;
}

export interface AgentNotice {
  key: string;
  hostId: HostId;
  /** The host connection the notice was raised in; a new connection expires it. */
  connection: DecimalU64;
  hostName: string;
  space: SpaceKey;
  terminalId: TermId;
  name: string;
  state: 'blocked' | 'error';
  kind: AgentKind | null;
}

/**
 * What each host's terminals were doing in the last live snapshot this window received from it,
 * on whichever connection, and the backend instance that reported them. A host keeps its entry
 * while it is disconnected, so a reconnect compares with what the window last knew.
 */
export type NoticeBaseline = ReadonlyMap<
  HostId,
  { instance: string | null; states: ReadonlyMap<TermId, AgentState | null> }
>;

export const NO_BASELINE: NoticeBaseline = new Map();

function* liveTerminals(
  host: HostView,
  orderSpaces: (host: HostView) => readonly SpaceView[] = (listed) => listed.spaces,
): Generator<{ hostId: HostId; space: SpaceView; terminal: TerminalSummary }> {
  if (!isLive(host) || host.hostId === null) return;
  for (const space of orderSpaces(host)) {
    for (const terminal of space.terminals) yield { hostId: host.hostId, space, terminal };
  }
}

/**
 * Returns a notice for each terminal that is blocked or error now and wasn't in that state in
 * the last live snapshot this window had of its host, on any connection to the same backend
 * instance. So a host's first live snapshot raises one for each agent already blocked or error,
 * and a reconnect raises one only for an agent whose state changed while the host was away; a
 * replacement backend counts as a first snapshot, since its terminal IDs are new. `skip` names
 * terminals the viewer is already looking at: they raise nothing, but their state is still
 * recorded.
 */
export function observeAgents(
  baseline: NoticeBaseline,
  snapshot: HostsSnapshot,
  skip: (key: string) => boolean,
): { baseline: NoticeBaseline; fired: AgentNotice[] } {
  const next = new Map<HostId, { instance: string | null; states: ReadonlyMap<TermId, AgentState | null> }>();
  const fired: AgentNotice[] = [];
  for (const host of snapshot.hosts) {
    if (host.hostId === null) continue;
    const before = baseline.get(host.hostId);
    if (!isLive(host)) {
      if (before !== undefined) next.set(host.hostId, before);
      continue;
    }
    const instance = instanceOf(host);
    const known = before !== undefined && before.instance === instance ? before.states : undefined;
    const states = new Map<TermId, AgentState | null>();
    for (const { hostId, space, terminal } of liveTerminals(host)) {
      const state = terminal.agent?.state ?? null;
      states.set(terminal.id, state);
      if (state !== 'blocked' && state !== 'error') continue;
      if ((known?.get(terminal.id) ?? null) === state) continue;
      const key = terminalKey(hostId, terminal.id);
      if (skip(key)) continue;
      fired.push({
        key,
        hostId,
        connection: host.connectionNumber,
        hostName: host.name,
        space: space.key,
        terminalId: terminal.id,
        name: terminal.name,
        state,
        kind: terminal.agent?.kind ?? null,
      });
    }
    next.set(host.hostId, { instance, states });
  }
  return { baseline: next, fired };
}

/** Keeps the notices whose terminal is still in that state on a live host, in the connection that raised them. */
export function keepLiveNotices(
  notices: readonly AgentNotice[],
  snapshot: HostsSnapshot,
): AgentNotice[] {
  return notices.filter((notice) => {
    const host = snapshot.hosts.find((h) => h.hostId === notice.hostId);
    if (host === undefined || host.connectionNumber !== notice.connection) return false;
    for (const { terminal } of liveTerminals(host)) {
      if (terminal.id === notice.terminalId) return terminal.agent?.state === notice.state;
    }
    return false;
  });
}

/**
 * Newest first, one per terminal. Nothing is dropped here: a notice goes only by
 * [`keepLiveNotices`], a view or a dismissal, so one past [`NOTICES_SHOWN`] waits under `+N more`.
 */
export function addNotices(
  current: readonly AgentNotice[],
  fired: readonly AgentNotice[],
): AgentNotice[] {
  const newest = [...fired].reverse();
  const replaced = new Set(newest.map((notice) => notice.key));
  return [...newest, ...current.filter((notice) => !replaced.has(notice.key))];
}

export interface BlockedTerminal {
  host: HostView;
  space: SpaceView;
  terminal: TerminalSummary;
  kind: AgentKind | null;
}

/** Blocked terminals of live hosts, hosts in snapshot order and each host's spaces in `orderSpaces` order. */
export function blockedTerminals(
  snapshot: HostsSnapshot,
  orderSpaces?: (host: HostView) => readonly SpaceView[],
): BlockedTerminal[] {
  const blocked: BlockedTerminal[] = [];
  for (const host of snapshot.hosts) {
    for (const { space, terminal } of liveTerminals(host, orderSpaces)) {
      if (terminal.agent?.state === 'blocked') {
        blocked.push({ host, space, terminal, kind: terminal.agent.kind });
      }
    }
  }
  return blocked;
}
