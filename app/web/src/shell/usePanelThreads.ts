/**
 * The request threads of panels (#378) and what the user is doing with each: the draft, the chosen
 * agent, whether the box and the list are open, and what is out. All of it is kept here by host,
 * space and panel, outside the tiles, so switching a tab, moving a panel or losing the host loses
 * nothing typed.
 *
 * It is a store the drawn threads subscribe to, so that a keystroke redraws one thread and not the
 * window.
 */
import { useEffect, useMemo, useState } from 'react';
import type { PanelPort } from '../ipc/port';
import type { HostsSnapshot, TerminalSummary } from '../model/hosts';
import type { DecimalU64, TermId } from '../model/ids';
import { type LastAgents, currentLastAgent } from '../model/lastAgent';
import {
  EMPTY_THREAD_ENTRY,
  type PanelThread,
  type PanelThreads,
  type RowChoice,
  type ThreadAction,
  type ThreadChoice,
  type ThreadControls,
  type ThreadEntry,
  type ThreadSpace,
  draftOf,
  draftTarget,
  isUnfinished,
  removedName,
} from '../model/panelThreads';
import { type PanelList, type PanelsEvent, isLoadingList } from '../model/panels';
import { type SpaceKey, sameSpace } from '../model/space';
import { type ActionSession, actionSessionOf } from '../model/terminalActions';
import { isMacPlatform, shortcutLabel } from './platform';

/** How long after a watch is answered a thread the host didn't push again is kept. */
export const THREAD_SWEEP_MS = 1_000;

/** The threads as the shell holds them, with the whole store. */
export type ShellThreads = PanelThreads<ThreadStore>;

/** What a request box says sends it. */
export function sendHint(): string {
  return `${isMacPlatform() ? shortcutLabel('↩') : 'Ctrl+Enter'} sends`;
}

const keyOf = (space: SpaceKey, panel: string): string => JSON.stringify([space.hostId, space.path, panel]);
const spacePrefix = (space: SpaceKey): string => `${JSON.stringify([space.hostId, space.path]).slice(0, -1)},`;

export class ThreadStore implements ThreadControls {
  private readonly entries = new Map<string, ThreadEntry>();
  private readonly listeners = new Set<() => void>();
  private readonly sweeps = new Map<string, { hostId: string; timer: ReturnType<typeof setTimeout> }>();
  private arrivals = 0;
  private removals = 0;
  private calls = 0;
  /** By panel, the newest call made: only its reply settles the entry. */
  private readonly calling = new Map<string, number>();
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
    return this.entries.get(keyOf(space, panel)) ?? EMPTY_THREAD_ENTRY;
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
      const key = keyOf(space, event.panel);
      this.write(key, {
        ...held, ...stillWanted(held, event.thread), thread: event.thread, arrival: this.arrivals, changed,
      });
      this.prune(key);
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
    // A persistent panel the user closed stays listed; what was typed about it goes all the same.
    for (const { id } of list.closedPanels) this.forgetTyped(keyOf(space, id));
    for (const panel of before ?? []) if (!named.has(panel)) this.remove(space, panel);
  }

  private forgetTyped(key: string): void {
    const entry = this.entries.get(key);
    if (!this.dismissed.delete(key) || entry === undefined) return;
    const { thread, arrival, changed } = entry;
    this.write(key, { ...EMPTY_THREAD_ENTRY, thread, arrival, changed });
    this.prune(key);
  }

  /** Lets go of an entry that says no more than none at all. */
  private prune(key: string): void {
    const entry = this.entries.get(key);
    if (
      entry !== undefined && entry.thread === null && !entry.open && !entry.expanded && !entry.gone && !entry.out
      && entry.error === null && Object.values(entry.drafts).every((draft) => draft === '')
    ) {
      this.entries.delete(key);
    }
  }

  /**
   * A removed panel's entry goes. Text the user didn't throw away is kept under another name, so
   * that a panel made again under the same ID starts clean.
   */
  private remove(space: SpaceKey, panel: string): void {
    const key = keyOf(space, panel);
    const entry = this.entries.get(key);
    if (entry === undefined) return;
    const target = draftOf(entry) !== ''
      ? draftTarget(entry)
      : Object.keys(entry.drafts).find((other) => entry.drafts[other] !== '');
    const text = target === undefined ? '' : (entry.drafts[target] ?? '');
    if (this.dismissed.has(key) || target === undefined || text === '') {
      this.discard(space, panel);
      return;
    }
    const replyTo = target === '' ? null : (target as DecimalU64);
    this.removals += 1;
    const kept = keyOf(space, removedName(panel, this.removals));
    const tile = this.tiles.get(key);
    if (tile !== undefined) this.tiles.set(kept, tile);
    this.tiles.delete(key);
    this.entries.delete(key);
    this.write(kept, { ...EMPTY_THREAD_ENTRY, open: true, replyTo, drafts: { [target]: text }, gone: true });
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
        this.prune(key);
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
    const key = keyOf(space, panel);
    const number = ++this.calls;
    this.calling.set(key, number);
    // Not current: the panel was removed meanwhile, or closed, and its entry is another.
    const current = (): boolean => {
      if (this.calling.get(key) !== number) return false;
      this.calling.delete(key);
      return this.entry(space, panel).out;
    };
    return call().then(
      (stored) => {
        if (current()) {
          this.change(space, panel, (entry) => ({ ...accepted(entry, stored), out: false }));
        }
        return true;
      },
      (cause: unknown) => {
        if (current()) {
          this.change(space, panel, () => ({ out: false, error: cause instanceof Error ? cause.message : String(cause) }));
        }
        return false;
      },
    );
  }

  private change(space: SpaceKey, panel: string, patch: (entry: ThreadEntry) => Partial<ThreadEntry>): void {
    const entry = this.entry(space, panel);
    const next = { ...entry, ...patch(entry) };
    this.write(keyOf(space, panel), { ...next, ...stillWanted(next, next.thread) });
  }

  private write(key: string, entry: ThreadEntry): void {
    this.entries.set(key, entry);
    for (const listener of [...this.listeners]) listener();
  }
}

/**
 * Without the picks of requests gone, the drafts of finished ones, which take no answer any more,
 * and the empty drafts of questions not asked now. An unfinished request's typed text stays: the
 * agent may ask again.
 */
function stillWanted(entry: ThreadEntry, thread: PanelThread | null): Partial<ThreadEntry> {
  // A thread that went is for the panel's removal to deal with.
  if (thread === null) return {};
  const ids = new Set<string>(thread.requests.map((request) => request.id));
  const waiting = new Set<string>(
    thread.requests.filter((request) => request.phase === 'waiting').map((request) => request.id),
  );
  const unfinished = new Set<string>(thread.requests.filter(isUnfinished).map((request) => request.id));
  // The box keeps what it shows, and says the question was answered. So does a send that is out:
  // it may be refused.
  const shown = entry.open || entry.out ? entry.replyTo : null;
  return {
    rows: Object.fromEntries(Object.entries(entry.rows).filter(([id]) => ids.has(id))),
    drafts: Object.fromEntries(Object.entries(entry.drafts)
      .filter(([target, draft]) => target === '' || target === shown || waiting.has(target)
        || (draft !== '' && unfinished.has(target)))),
  };
}

type IdleSince = Map<string, { turn: DecimalU64; since: number }>;

/** By backend instance too: a restarted one may give a terminal's ID, and turn, to another. */
const idleKey = (hostId: string, instance: string | null, terminal: TermId): string =>
  `${hostId}\n${instance}\n${terminal}`;

/** Notes when each agent was first seen idle or done, over every host the snapshot lists. */
function noteIdle(idle: IdleSince, snapshot: HostsSnapshot): void {
  const listedNow = new Set<string>();
  for (const host of snapshot.hosts) {
    if (host.hostId === null) continue;
    for (const listed of host.spaces) {
      for (const terminal of listed.terminals) {
        const key = idleKey(host.hostId, host.backend?.instance ?? null, terminal.id);
        listedNow.add(key);
        const agent = terminal.agent;
        if (agent === null || (agent.state !== 'idle' && agent.state !== 'done')) idle.delete(key);
        else if (idle.get(key)?.turn !== agent.turn) idle.set(key, { turn: agent.turn, since: Date.now() });
      }
    }
  }
  for (const key of idle.keys()) if (!listedNow.has(key)) idle.delete(key);
}

const takesPrompts = (terminal: TerminalSummary): boolean =>
  terminal.agent !== null && terminal.state !== 'exited' && terminal.promptRefusal === null;

export function usePanelThreads(
  port: PanelPort | undefined,
  snapshot: HostsSnapshot | null,
  lastAgents: LastAgents,
): ShellThreads | undefined {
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
            const since = idle.get(idleKey(space.hostId, host?.backend?.instance ?? null, terminal.id))?.since;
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
