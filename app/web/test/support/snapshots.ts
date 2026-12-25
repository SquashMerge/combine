import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import {
  type AgentView,
  type BackendView,
  type ConnectionState,
  type HostView,
  type HostsSnapshot,
  type SessionView,
  type SpaceView,
  type SubscriptionDelivery,
  type TerminalSummary,
  parseHostsSnapshot,
} from '../../src/model/hosts';
import { type DecimalU64, type HostId, type TermId } from '../../src/model/ids';

export const HOST_A = '0f8c2a6e-4b1d-4c5e-9a7b-3d2e1f0a9b8c' as HostId;
export const HOST_B = '6a1d3c9e-2f4b-4e8a-b7c5-1d0e9f8a7b6c' as HostId;

export function loadFixtureSnapshot(): HostsSnapshot {
  const file = resolve(import.meta.dirname, '..', 'fixtures', 'hosts-snapshot.json');
  return parseHostsSnapshot(JSON.parse(readFileSync(file, 'utf8')));
}

export function terminal(
  id: string,
  name: string,
  command = name,
  state: TerminalSummary['state'] = 'idle',
  agent: AgentView | null = null,
  subscribed: SubscriptionDelivery | null = null,
  promptRefusal: string | null = null,
): TerminalSummary {
  return { id: id as TermId, name, command, state, agent, subscribed, promptRefusal };
}

export function agent(state: AgentView['state'], over: Partial<AgentView> = {}): AgentView {
  return { state, word: null, kind: null, progress: null, msg: null, app: null, turn: '1' as DecimalU64, ...over };
}

/** A space; its name is the folder's last part unless `name` is given, as the daemon names one without herdr's `where`. */
export function space(
  hostId: HostId,
  path: string,
  terminals: TerminalSummary[] = [],
  name: string = path.split('/').filter((part) => part !== '').pop() ?? '/',
  sessions: SessionView[] = [],
): SpaceView {
  return { key: { hostId, path }, name, terminals, sessions };
}

export function session(id: string, title: string | null = null, agent = 'OpenCode'): SessionView {
  return { id, agent, title };
}

export function host(
  name: string,
  hostId: HostId | null,
  connection: ConnectionState,
  spaces: SpaceView[] = [],
  backend: BackendView | null = null,
): HostView {
  return {
    name,
    hostId,
    connection,
    spaces,
    spacesLive: connection.kind === 'connected',
    connectionNumber: '1' as DecimalU64,
    backend,
  };
}

export function snapshot(hosts: HostView[], revision = '1', error: string | null = null): HostsSnapshot {
  return {
    revision: revision as DecimalU64,
    config: { path: '/cfg/hosts.json', error },
    hosts,
  };
}
