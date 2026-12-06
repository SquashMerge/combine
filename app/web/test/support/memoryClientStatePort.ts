import type { ClientStatePort } from '../../src/ipc/port';
import {
  type ClientSpaceState,
  type ClientState,
  defaultClientState,
  withCollapsed,
  withSpaceOrder,
} from '../../src/model/clientState';
import type { DecimalU64, HostId } from '../../src/model/ids';

export type ClientStateWrite =
  | { kind: 'space'; hostId: HostId; path: string; state: ClientSpaceState }
  | { kind: 'last'; hostId: HostId; spaceId: string; selectedAtMs: DecimalU64 }
  | { kind: 'order'; hostId: HostId; spaceOrder: readonly string[] }
  | { kind: 'collapsed'; hostId: HostId; collapsed: boolean };

export class MemoryClientStatePort implements ClientStatePort {
  readonly writes: ClientStateWrite[] = [];
  private readonly states = new Map<HostId, ClientState>();

  constructor(initial: ReadonlyMap<HostId, ClientState> = new Map()) {
    for (const [hostId, state] of initial) this.states.set(hostId, state);
  }

  load(hostId: HostId): Promise<ClientState> {
    return Promise.resolve(this.states.get(hostId) ?? defaultClientState());
  }

  /** What a restart would load for the host. */
  stored(hostId: HostId): ClientState {
    return this.states.get(hostId) ?? defaultClientState();
  }

  setSpaceState(hostId: HostId, path: string, state: ClientSpaceState): Promise<void> {
    this.writes.push({ kind: 'space', hostId, path, state });
    const current = this.states.get(hostId) ?? defaultClientState();
    this.states.set(hostId, { ...current, spaces: { ...current.spaces, [path]: state } });
    return Promise.resolve();
  }

  setLastSpace(hostId: HostId, spaceId: string, selectedAtMs: DecimalU64): Promise<void> {
    this.writes.push({ kind: 'last', hostId, spaceId, selectedAtMs });
    const current = this.states.get(hostId) ?? defaultClientState();
    this.states.set(hostId, { ...current, lastSpace: { spaceId, selectedAtMs } });
    return Promise.resolve();
  }

  setSpaceOrder(hostId: HostId, spaceOrder: readonly string[]): Promise<void> {
    this.writes.push({ kind: 'order', hostId, spaceOrder: [...spaceOrder] });
    this.states.set(hostId, withSpaceOrder(this.states.get(hostId) ?? defaultClientState(), spaceOrder));
    return Promise.resolve();
  }

  setCollapsed(hostId: HostId, collapsed: boolean): Promise<void> {
    this.writes.push({ kind: 'collapsed', hostId, collapsed });
    this.states.set(hostId, withCollapsed(this.states.get(hostId) ?? defaultClientState(), collapsed));
    return Promise.resolve();
  }
}
