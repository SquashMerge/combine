/**
 * The request threads of panels (#378) and what the user is doing with each: the draft, the chosen
 * agent, whether the box and the list are open, and what is out. All of it is kept here by host,
 * space and panel, outside the tiles, so switching a tab, moving a panel or losing the host loses
 * nothing typed.
 *
 * It is a store the drawn threads subscribe to, so that a keystroke redraws one thread and not the
 * window.
 */
import { useCallback, useEffect, useMemo, useState, useSyncExternalStore } from 'react';
import type { PanelPort } from '../ipc/port';
import type { HostsSnapshot, TerminalSummary } from '../model/hosts';
import type { DecimalU64, TermId } from '../model/ids';
import { type LastAgents, currentLastAgent } from '../model/lastAgent';
import type { PanelThread, ThreadAction, ThreadTerminal } from '../model/panelThreads';
import type { PanelsEvent } from '../model/panels';
import { type SpaceKey, sameSpace } from '../model/space';
import { type ActionSession, actionSessionOf } from '../model/terminalActions';

/** How long after a watch is answered a thread the host didn't push again is kept. */
export const THREAD_SWEEP_MS = 1_000;

/** The agent picked for a panel; a `null` terminal is the entry that names none. */
export interface ThreadChoice {
  terminal: TermId | null;
  /** The backend instance the terminal ID was picked from: another one may reuse it. */
  instance: string | null;
}

export interface ThreadEntry {
  thread: PanelThread | null;
  /** When the thread last changed here. */
  changedAt: number;
  /** Which arrival this thread is, for the sweep after a watch. */
  arrival: number;
  open: boolean;
  expanded: boolean;
  draft: string;
  /** The request whose question the box answers, or `null` for a new request. */
  replyTo: DecimalU64 | null;
  choice: ThreadChoice | null;
  /** A send or an action is out: the panel's thread buttons are off and the text is read-only. */
  out: boolean;
  error: string | null;
  /** The user asked for the box and it hasn't taken the focus yet. */
  wantsFocus: boolean;
}

const EMPTY: ThreadEntry = {
  thread: null,
  changedAt: 0,
  arrival: 0,
  open: false,
  expanded: false,
  draft: '',
  replyTo: null,
  choice: null,
  out: false,
  error: null,
  wantsFocus: false,
};

const keyOf = (space: SpaceKey, panel: string): string => JSON.stringify([space.hostId, space.path, panel]);
const spacePrefix = (space: SpaceKey): string => `${JSON.stringify([space.hostId, space.path]).slice(0, -1)},`;

export class ThreadStore {
  private readonly entries = new Map<string, ThreadEntry>();
  private readonly listeners = new Set<() => void>();
  private readonly sweeps = new Map<string, { hostId: string; timer: ReturnType<typeof setTimeout> }>();
  private arrivals = 0;

  constructor(private readonly port: PanelPort | undefined) {}

  subscribe = (listener: () => void): (() => void) => {
    this.listeners.add(listener);
    return () => {
      this.listeners.delete(listener);
    };
  };

  entry(space: SpaceKey, panel: string): ThreadEntry {
    return this.entries.get(keyOf(space, panel)) ?? EMPTY;
  }

  receive(event: PanelsEvent): void {
    if (event.kind === 'thread') {
      const space = { hostId: event.hostId as SpaceKey['hostId'], path: event.space };
      const held = this.entry(space, event.panel);
      const same = JSON.stringify(held.thread) === JSON.stringify(event.thread);
      this.arrivals += 1;
      this.write(keyOf(space, event.panel), {
        ...held,
        thread: event.thread,
        arrival: this.arrivals,
        changedAt: same ? held.changedAt : Date.now(),
      });
    } else if (event.kind === 'list' && event.request !== null) {
      this.sweepAfterWatch({ hostId: event.hostId as SpaceKey['hostId'], path: event.list.space });
    } else if (event.kind === 'disconnected') {
      for (const [prefix, sweep] of this.sweeps) {
        if (sweep.hostId !== event.hostId) continue;
        clearTimeout(sweep.timer);
        this.sweeps.delete(prefix);
      }
    }
  }

  /**
   * A watch is answered with the panel list and then every thread the space has, so one that
   * doesn't come again was removed while nobody watched. It is dropped a moment later, not at once,
   * so that a thread the host still has never leaves the screen in between.
   */
  private sweepAfterWatch(space: SpaceKey): void {
    const prefix = spacePrefix(space);
    const mark = this.arrivals;
    clearTimeout(this.sweeps.get(prefix)?.timer);
    const timer = setTimeout(() => {
      this.sweeps.delete(prefix);
      for (const [key, entry] of this.entries) {
        if (!key.startsWith(prefix) || entry.thread === null || entry.arrival > mark) continue;
        this.write(key, { ...entry, thread: null });
      }
    }, THREAD_SWEEP_MS);
    this.sweeps.set(prefix, { hostId: space.hostId, timer });
  }

  stop(): void {
    for (const { timer } of this.sweeps.values()) clearTimeout(timer);
    this.sweeps.clear();
  }

  /** Opens the box for a new request, or with `replyTo` for an answer. `choice` is where it starts. */
  open(space: SpaceKey, panel: string, choice: ThreadChoice, replyTo: DecimalU64 | null = null): void {
    this.change(space, panel, (entry) => ({
      open: true,
      replyTo,
      choice: entry.choice ?? choice,
      wantsFocus: true,
    }));
  }

  close(space: SpaceKey, panel: string): void {
    this.change(space, panel, () => ({ open: false, wantsFocus: false }));
  }

  focused(space: SpaceKey, panel: string): void {
    this.change(space, panel, () => ({ wantsFocus: false }));
  }

  toggle(space: SpaceKey, panel: string): void {
    this.change(space, panel, (entry) => ({ expanded: !entry.expanded }));
  }

  setDraft(space: SpaceKey, panel: string, draft: string): void {
    this.change(space, panel, () => ({ draft, error: null }));
  }

  choose(space: SpaceKey, panel: string, choice: ThreadChoice): void {
    this.change(space, panel, () => ({ choice }));
  }

  /** Sends the draft; it is cleared only once the host has stored it. */
  send(space: SpaceKey, panel: string, terminal: TermId | null, expected: ActionSession): void {
    const port = this.port;
    if (port === undefined) return;
    const { draft, replyTo } = this.entry(space, panel);
    this.run(
      space,
      panel,
      () => port.sendPanelRequest(
        space.hostId,
        {
          space: space.path,
          panel,
          text: draft,
          ...(terminal === null ? {} : { terminal }),
          ...(replyTo === null ? {} : { replyTo }),
        },
        expected,
      ),
      { draft: '', replyTo: null },
    );
  }

  act(space: SpaceKey, panel: string, action: ThreadAction, expected: ActionSession): void {
    const port = this.port;
    if (port === undefined) return;
    this.run(space, panel, () => port.actOnPanelThread(space.hostId, space.path, panel, action, expected), {});
  }

  /** One call at a time for a panel: a second press while it is out does nothing. */
  private run(
    space: SpaceKey,
    panel: string,
    call: () => Promise<unknown>,
    accepted: Partial<ThreadEntry>,
  ): void {
    if (this.entry(space, panel).out) return;
    this.change(space, panel, () => ({ out: true, error: null }));
    call().then(
      () => this.change(space, panel, () => ({ ...accepted, out: false })),
      (cause: unknown) =>
        this.change(space, panel, () => ({ out: false, error: cause instanceof Error ? cause.message : String(cause) })),
    );
  }

  private change(space: SpaceKey, panel: string, patch: (entry: ThreadEntry) => Partial<ThreadEntry>): void {
    const entry = this.entry(space, panel);
    this.write(keyOf(space, panel), { ...entry, ...patch(entry) });
  }

  private write(key: string, entry: ThreadEntry): void {
    this.entries.set(key, entry);
    for (const listener of [...this.listeners]) listener();
  }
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

export interface PanelThreads {
  store: ThreadStore;
  space: (space: SpaceKey) => ThreadSpace;
}

type IdleSince = Map<string, { turn: DecimalU64; since: number }>;

const idleKey = (hostId: string, terminal: TermId): string => `${hostId}\n${terminal}`;

/** Notes when each agent was first seen idle or done, over every host the snapshot lists. */
function noteIdle(idle: IdleSince, snapshot: HostsSnapshot): void {
  for (const host of snapshot.hosts) {
    if (host.hostId === null) continue;
    for (const listed of host.spaces) {
      for (const terminal of listed.terminals) {
        const key = idleKey(host.hostId, terminal.id);
        const agent = terminal.agent;
        if (agent === null || (agent.state !== 'idle' && agent.state !== 'done')) idle.delete(key);
        else if (idle.get(key)?.turn !== agent.turn) idle.set(key, { turn: agent.turn, since: Date.now() });
      }
    }
  }
}

const takesPrompts = (terminal: TerminalSummary): boolean =>
  terminal.agent !== null && terminal.state !== 'exited' && terminal.promptRefusal === null;

export function usePanelThreads(
  port: PanelPort | undefined,
  snapshot: HostsSnapshot | null,
  lastAgents: LastAgents,
): PanelThreads | undefined {
  const [store] = useState(() => new ThreadStore(port));
  const [idle] = useState<IdleSince>(() => new Map());

  useEffect(() => {
    if (port === undefined) return;
    let stop: (() => void) | null = null;
    let ended = false;
    port.onPanelsEvent((event) => {
      if (!ended) store.receive(event);
    }).then(
      (unsubscribe) => {
        if (ended) unsubscribe();
        else stop = unsubscribe;
      },
      (cause: unknown) => console.error('could not listen for panel threads', cause),
    );
    return () => {
      ended = true;
      stop?.();
      store.stop();
    };
  }, [port, store]);

  return useMemo(() => {
    if (port === undefined) return undefined;
    if (snapshot !== null) noteIdle(idle, snapshot);
    return {
      store,
      space(space: SpaceKey): ThreadSpace {
        const host = snapshot?.hosts.find((candidate) => candidate.hostId === space.hostId);
        const terminals = host?.spaces.find((candidate) => sameSpace(candidate.key, space))?.terminals ?? [];
        return {
          terminals: terminals.map((terminal) => {
            const since = idle.get(idleKey(space.hostId, terminal.id))?.since;
            return since === undefined ? terminal : { ...terminal, idleSinceMs: since };
          }),
          agents: terminals.filter(takesPrompts).map(({ id, name }) => ({ id, name })),
          session: host === undefined ? null : actionSessionOf(host),
          instance: host?.backend?.instance ?? null,
          lastAgent: host === undefined ? null : (currentLastAgent(lastAgents, space, host)?.terminal.id ?? null),
        };
      },
    };
  }, [idle, lastAgents, port, snapshot, store]);
}

/** A panel's entry, redrawing the caller when it changes. */
export function useThreadEntry(
  threads: PanelThreads | undefined,
  space: SpaceKey | null,
  panel: string | null,
): ThreadEntry {
  const read = useCallback(
    () => (threads === undefined || space === null || panel === null ? EMPTY : threads.store.entry(space, panel)),
    [panel, space, threads],
  );
  return useSyncExternalStore(threads?.store.subscribe ?? subscribeToNothing, read);
}

const subscribeToNothing = (): (() => void) => () => undefined;
