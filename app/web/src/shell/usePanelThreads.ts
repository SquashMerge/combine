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
import { type PanelList, type PanelsEvent, isLoadingList } from '../model/panels';
import { type SpaceKey, sameSpace } from '../model/space';
import { type ActionSession, actionSessionOf } from '../model/terminalActions';

/** How long after a watch is answered a thread the host didn't push again is kept. */
export const THREAD_SWEEP_MS = 1_000;

/** A row's pick. `byUser` tells a pick from the default it was shown with. */
export interface RowChoice extends ThreadChoice {
  byUser: boolean;
}

/** The agent picked for a panel; a `null` terminal is the entry that names none. */
export interface ThreadChoice {
  terminal: TermId | null;
  /** The backend instance the terminal ID was picked from: another one may reuse it. */
  instance: string | null;
}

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
}

const EMPTY: ThreadEntry = {
  thread: null,
  changed: {},
  arrival: 0,
  open: false,
  expanded: false,
  order: [],
  drafts: {},
  replyTo: null,
  choice: null,
  rows: {},
  gone: false,
  out: false,
  error: null,
  wantsFocus: false,
  scrollTo: null,
};

/** What the box is writing: the answer to a question, or a new request. */
export const draftTarget = (entry: ThreadEntry): string => entry.replyTo ?? '';

export const draftOf = (entry: ThreadEntry): string => entry.drafts[draftTarget(entry)] ?? '';

const keyOf = (space: SpaceKey, panel: string): string => JSON.stringify([space.hostId, space.path, panel]);
const spacePrefix = (space: SpaceKey): string => `${JSON.stringify([space.hostId, space.path]).slice(0, -1)},`;

export class ThreadStore {
  private readonly entries = new Map<string, ThreadEntry>();
  private readonly listeners = new Set<() => void>();
  private readonly sweeps = new Map<string, { hostId: string; timer: ReturnType<typeof setTimeout> }>();
  private arrivals = 0;
  /** By space, the panels its newest full list named. */
  private readonly listed = new Map<string, ReadonlySet<string>>();
  /** The tile each thread was last drawn in; a thread drawn in the modal has none. */
  private readonly tiles = new Map<string, string>();
  /** Panels the user closed: their text goes with them. */
  private readonly dismissed = new Set<string>();
  /** By space, the closed panels its newest full list named. */
  private readonly closed = new Map<string, ReadonlySet<string>>();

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
      const changed = Object.fromEntries((event.thread?.requests ?? []).map((request) => {
        const seen = JSON.stringify(request);
        const before = held.changed[request.id];
        return [request.id, before?.seen === seen ? before : { at: Date.now(), seen }];
      }));
      this.arrivals += 1;
      this.write(keyOf(space, event.panel), { ...held, thread: event.thread, arrival: this.arrivals, changed });
    } else if (event.kind === 'list') {
      const space = { hostId: event.hostId as SpaceKey['hostId'], path: event.list.space };
      this.noteList(space, event.list);
      if (event.request !== null) this.sweepAfterWatch(space);
    } else if (event.kind === 'disconnected') {
      for (const [prefix, sweep] of this.sweeps) {
        if (sweep.hostId !== event.hostId) continue;
        clearTimeout(sweep.timer);
        this.sweeps.delete(prefix);
      }
    }
  }

  /** Forgets the panels the last full list named and this one doesn't: they were removed. */
  private noteList(space: SpaceKey, list: PanelList): void {
    if (list.error !== null || isLoadingList(list)) return;
    const prefix = spacePrefix(space);
    const named = new Set([
      ...list.panels.filter((panel) => panel.state !== 'removed').map((panel) => panel.id),
      ...list.closedPanels.map((panel) => panel.id),
      ...list.skipped.map((skipped) => skipped.panel),
    ]);
    const before = this.listed.get(prefix);
    this.listed.set(prefix, named);
    // A closed panel that is open again is no longer one the user threw away.
    const closed = this.closed.get(prefix);
    for (const { id } of list.panels) if (closed?.has(id) === true) this.keep(space, id);
    this.closed.set(prefix, new Set(list.closedPanels.map((panel) => panel.id)));
    for (const panel of before ?? []) if (!named.has(panel)) this.remove(space, panel);
  }

  /** A removed panel's entry goes, unless it holds text the user didn't throw away. */
  private remove(space: SpaceKey, panel: string): void {
    const key = keyOf(space, panel);
    const entry = this.entries.get(key);
    if (entry === undefined || entry.gone) return;
    const target = draftOf(entry) !== ''
      ? draftTarget(entry)
      : Object.keys(entry.drafts).find((other) => entry.drafts[other] !== '');
    const text = target === undefined ? '' : (entry.drafts[target] ?? '');
    if (this.dismissed.has(key) || target === undefined || text === '') {
      this.discard(space, panel);
      return;
    }
    const replyTo = target === '' ? null : (target as DecimalU64);
    this.write(key, { ...EMPTY, open: true, replyTo, drafts: { [target]: text }, gone: true });
  }

  drawn(space: SpaceKey, panel: string, tile: string | undefined): void {
    if (tile === undefined) this.tiles.delete(keyOf(space, panel));
    else this.tiles.set(keyOf(space, panel), tile);
  }

  /** The user is closing the panel. */
  dismiss(space: SpaceKey, panel: string): void {
    this.dismissed.add(keyOf(space, panel));
  }

  /** The close didn't happen, or was undone. */
  keep(space: SpaceKey, panel: string): void {
    this.dismissed.delete(keyOf(space, panel));
  }

  /** Whether the panel's thread has its box or its list open. */
  busy(space: SpaceKey, panel: string): boolean {
    const entry = this.entry(space, panel);
    return entry.open || entry.expanded;
  }

  /** The removed panel whose text is kept in `tile`, if any. */
  goneIn(space: SpaceKey, tile: string): string | null {
    return this.gone(space, (drawn) => drawn === tile);
  }

  /** A removed panel whose text has no tile among `tiles` to stay in. */
  goneHomeless(space: SpaceKey, tiles: ReadonlySet<string>): string | null {
    return this.gone(space, (drawn) => drawn === undefined || !tiles.has(drawn));
  }

  private gone(space: SpaceKey, where: (tile: string | undefined) => boolean): string | null {
    const prefix = spacePrefix(space);
    for (const [key, entry] of this.entries) {
      if (entry.gone && key.startsWith(prefix) && where(this.tiles.get(key))) {
        return (JSON.parse(key) as string[])[2] ?? null;
      }
    }
    return null;
  }

  discard(space: SpaceKey, panel: string): void {
    const key = keyOf(space, panel);
    this.dismissed.delete(key);
    this.tiles.delete(key);
    if (!this.entries.delete(key)) return;
    for (const listener of [...this.listeners]) listener();
  }

  scrolled(space: SpaceKey, panel: string): void {
    this.change(space, panel, () => ({ scrollTo: null }));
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

  /** Opens the list with its rows in `order`, or closes it. */
  toggle(space: SpaceKey, panel: string, order: readonly DecimalU64[]): void {
    this.change(space, panel, (entry) => (entry.expanded ? { expanded: false } : { expanded: true, order }));
  }

  setDraft(space: SpaceKey, panel: string, draft: string): void {
    this.dismissed.delete(keyOf(space, panel));
    this.change(space, panel, (entry) => ({ drafts: { ...entry.drafts, [draftTarget(entry)]: draft }, error: null }));
  }

  choose(space: SpaceKey, panel: string, choice: ThreadChoice): void {
    this.change(space, panel, () => ({ choice }));
  }

  chooseRow(space: SpaceKey, panel: string, request: DecimalU64, choice: RowChoice): void {
    this.change(space, panel, (entry) => ({ rows: { ...entry.rows, [request]: choice } }));
  }

  /** Sends the draft; it is cleared only once the host has stored it. Resolves whether it was taken. */
  send(space: SpaceKey, panel: string, terminal: TermId | null, expected: ActionSession): Promise<boolean> {
    const port = this.port;
    if (port === undefined) return Promise.resolve(false);
    const entry = this.entry(space, panel);
    const { replyTo } = entry;
    const target = draftTarget(entry);
    return this.run(
      space,
      panel,
      () => port.sendPanelRequest(
        space.hostId,
        {
          space: space.path,
          panel,
          text: draftOf(entry),
          ...(terminal === null ? {} : { terminal }),
          ...(replyTo === null ? {} : { replyTo }),
        },
        expected,
      ),
      // A sent answer closes the box; a box since turned to something else stays open.
      (now, stored) => {
        const { [target]: _sent, ...drafts } = now.drafts;
        const scrollTo = now.expanded ? (stored as DecimalU64) : null;
        return replyTo !== null && now.replyTo === replyTo
          ? { drafts, scrollTo, open: false, replyTo: null }
          : { drafts, scrollTo };
      },
    );
  }

  act(space: SpaceKey, panel: string, action: ThreadAction, expected: ActionSession): Promise<boolean> {
    const port = this.port;
    if (port === undefined) return Promise.resolve(false);
    return this.run(space, panel, () => port.actOnPanelThread(space.hostId, space.path, panel, action, expected), () => ({}));
  }

  /** One call at a time for a panel: a second press while it is out does nothing. */
  private run(
    space: SpaceKey,
    panel: string,
    call: () => Promise<unknown>,
    accepted: (entry: ThreadEntry, stored: unknown) => Partial<ThreadEntry>,
  ): Promise<boolean> {
    if (this.entry(space, panel).out) return Promise.resolve(false);
    this.change(space, panel, () => ({ out: true, error: null }));
    return call().then(
      (stored) => {
        this.change(space, panel, (entry) => ({ ...accepted(entry, stored), out: false }));
        return true;
      },
      (cause: unknown) => {
        this.change(space, panel, () => ({ out: false, error: cause instanceof Error ? cause.message : String(cause) }));
        return false;
      },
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
