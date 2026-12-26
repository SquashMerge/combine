import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import type { LayoutPort, PanelPort } from '../ipc/port';
import { type HostsSnapshot, isConnected } from '../model/hosts';
import { type DecimalU64, type HostId, compareDecimalU64 } from '../model/ids';
import { type LayoutEvent, type LayoutSnapshot, type SplitDirection } from '../model/layout';
import { type IntentOutcome, LayoutQueue, type Replan, STALE_NOTICE, type TabOutcome } from '../model/layoutQueue';
import {
  type PanelList,
  type PanelsEvent,
  type SpacePanelsView,
  type ChangesReviews,
  type SpacePlugins,
  isLoadingList,
} from '../model/panels';
import { type SpaceKey, spaceKeyId } from '../model/space';
import {
  type DragSource,
  type DropTarget,
  MOVE_TOO_LARGE_NOTICE,
  type MoveOutcome,
  type MovePlan,
  planMove,
} from '../model/tileDrop';
import { createPageAttempts, type PageAttempts } from '../panels/laterPages';

const NOT_CONNECTED = 'not connected';

export interface MoveResult {
  /** Runs once the daemon has applied the move, with the tab its destination tile now shows. */
  onApplied?: (shows: MovePlan['shows']) => void;
  onRefused?: (why: string | null) => void;
}

export interface SelectionLifecycle {
  onEvent(event: PanelsEvent): void;
  onWatch(space: SpaceKey | null): void;
  onAuthority(space: SpaceKey, nativeSession: DecimalU64, list: PanelList | null): void;
}

export interface SpaceLayoutView {
  snapshot: LayoutSnapshot | null;
  notice: string | null;
  error: string | null;
  /** The selected space's panels; null without a panel port. */
  panels: SpacePanelsView | null;
  /** Per-panel slots for the selected space's accepted watch. Paging history starts with an authoritative list. */
  pageAttempts: ReadonlyMap<string, PageAttempts> | null;
  readOnlySpaces: ReadonlySet<string>;
  /**
   * Goes up each time the layout watch loses its connection: a `disconnected` event, or the watch
   * ending because its host isn't connected. It survives React batching, so a disconnect and the
   * next layout delivered together still show as a change.
   */
  layoutSession: number;
  /** `layoutSession` as the newest event left it, even one React hasn't rendered yet. */
  currentLayoutSession: () => number;
  /** A capability for the exact answered watch, not just a space with the same name. */
  capturePanelWatch: (space: SpaceKey, nativeSession: DecimalU64) => (() => boolean) | null;
  /**
   * Splits the tile and returns the new tile's ID, or null when there is no watch to send it on.
   * `onRefused` runs if the split is given up on.
   */
  split: (tile: string, dir: SplitDirection, onRefused?: () => void) => string | null;
  close: (tile: string) => void;
  /**
   * Appends a layout tab and returns its ID, or null when there is no watch to send it on. This and
   * the next three report their refusal through `outcome`, with no notice.
   */
  addTab: (outcome: TabOutcome) => string | null;
  renameTab: (tab: string, name: string | null, outcome: TabOutcome) => void;
  /** Closes the layout tab while it holds exactly the panels in `holds`. */
  closeTab: (tab: string, holds: readonly string[], outcome: TabOutcome) => void;
  /** Moves the layout tab to the index while the tabs are in `order`. */
  moveTab: (tab: string, index: number, order: readonly string[], outcome: TabOutcome) => void;
  /** Takes the panel out of the named tile only. */
  removePanel: (panel: string, tile: string) => void;
  /**
   * Puts the panel in the named tile. `outcome.onApplied` runs once the daemon has applied it, and
   * `outcome.onRefused` if it is given up on, discarded on a disconnect, or can't be sent.
   */
  addPanelTo: (panel: string, tile: string, outcome?: IntentOutcome) => void;
  /** Splits the tile to the right and puts the panel in the new tile, as one batch. */
  openBeside: (tile: string, panel: string, outcome?: IntentOutcome) => void;
  /**
   * Adds `next` to the tile, then removes `previous`. `outcome.onApplied` runs once the daemon has
   * applied it, and `outcome.onRefused` if it is given up on, discarded on a disconnect, or can't be sent.
   */
  replacePanel: (previous: string, next: string, tile: string, outcome?: IntentOutcome) => void;
  /** Sets the ratio of the split over the tiles; `onRefused` runs if the change is given up on. */
  setRatio: (leaves: string[], ratio: number, onRefused?: () => void) => void;
  /** Brings the tab to the tile, from the tile of its layout tab that holds it, else as a new one. */
  showPanelIn: (panel: string, tile: string, outcome?: IntentOutcome) => void;
  /**
   * Drops a tab or a tile on a target, as one batch planned against the newest layout received, and
   * returns what the plan came to. A stale or too large plan sends nothing and says why. With no
   * watch or no layout to plan against, `outcome.onRefused` runs.
   */
  move: (source: DragSource, target: DropTarget, outcome?: MoveResult) => MoveOutcome['kind'];
  /**
   * The newest panel list received for the space, even one that arrived since the last render, or
   * null while the space isn't the watched one, the host isn't connected or no list has come.
   */
  currentPanels: (space: SpaceKey) => PanelList | null;
  /** The selected space's plugin listing; null without a panel port, while the host is not connected or before one has come. */
  plugins: SpacePlugins | null;
  /** The view behind Reviews in the selected space's Local changes; null while the host has named none. */
  reviews: ChangesReviews | null;
  /** The newest plugin listing received for the space, under the same conditions as `currentPanels`. */
  currentPlugins: (space: SpaceKey) => SpacePlugins | null;
  /** The newest layout received for the space, under the same conditions as `currentPanels`. */
  currentSnapshot: (space: SpaceKey) => LayoutSnapshot | null;
}

interface Held {
  hostId: HostId;
  snapshot: LayoutSnapshot;
}

interface PanelsHeld {
  hostId: HostId;
  space: string;
  /** The list shown: the newest one received, kept through a loading list after a reconnect. */
  list: PanelList | null;
  connected: boolean;
  /**
   * Whether `list` may be trusted to say which panels are gone: it is the newest list received, not
   * one kept through a disconnect or a loading list, and it is complete and error-free.
   */
  authoritative: boolean;
  nativeSession?: DecimalU64;
  pageAttempts?: ReadonlyMap<string, PageAttempts> | undefined;
}

interface PluginsHeld {
  hostId: HostId;
  space: string;
  listing: SpacePlugins | null;
  connected: boolean;
}

interface PanelWatch {
  request: DecimalU64 | null;
  nativeSession: DecimalU64 | null;
  early: Extract<PanelsEvent, { kind: 'list' }>[];
  pageAttempts: ReadonlyMap<string, PageAttempts>;
  partialSlots: Map<string, { slot: PageAttempts; readOnly: PageAttempts }>;
}

function newPanelWatch(): PanelWatch {
  return { request: null, nativeSession: null, early: [], pageAttempts: new Map(), partialSlots: new Map() };
}

function errorText(cause: unknown): string {
  return cause instanceof Error ? cause.message : String(cause);
}

function hostConnected(hosts: HostsSnapshot | null, hostId: HostId): boolean {
  return (hosts?.hosts ?? []).some((host) => host.hostId === hostId && isConnected(host));
}

/**
 * Keeps one layout watch on the selected space while its host is connected, and routes the
 * host's layout events to the snapshot and to that space's mutation queue. The watch is sent only
 * after the layout-event listener is registered, as `useHostsSnapshot` subscribes before it fetches.
 */
export function useSpaceLayout(
  port: LayoutPort,
  hosts: HostsSnapshot | null,
  selected: SpaceKey | null,
  newTileId?: () => string,
  panelPort?: PanelPort,
  selection?: SelectionLifecycle,
): SpaceLayoutView {
  const selectionRef = useRef(selection);
  selectionRef.current = selection;
  const panelWatch = useRef<PanelWatch>(newPanelWatch());
  const routeLists = useRef<(events: readonly Extract<PanelsEvent, { kind: 'list' }>[]) => void>(() => undefined);
  const nativeSessions = useRef(new Map<string, DecimalU64>());
  const retiredSessions = useRef(new Map<string, DecimalU64>());
  const [reconnect, setReconnect] = useState(0);
  const watchedReconnect = useRef(0);
  const [held, setHeld] = useState<Held | null>(null);
  // Mirrors of `held` and `panelsHeld`, written in the event handlers before the state is set, so a
  // click handler sees what has been received even before React renders it.
  const heldRef = useRef<Held | null>(null);
  const panelsHeldRef = useRef<PanelsHeld | null>(null);
  const committedPanelSlots = useRef<ReadonlyMap<string, PageAttempts> | undefined>(undefined);
  const pluginsHeldRef = useRef<PluginsHeld | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [readOnly, setReadOnly] = useState<ReadonlySet<string>>(new Set());
  // The port whose layout-event listener is registered. No watch is sent before then: a quick
  // reply to it would arrive with no listener and be lost.
  const [listening, setListening] = useState<LayoutPort | null>(null);
  const [panelsListening, setPanelsListening] = useState<PanelPort | null>(null);
  const [panelsHeld, setPanelsHeld] = useState<PanelsHeld | null>(null);
  const [pluginsHeld, setPluginsHeld] = useState<PluginsHeld | null>(null);
  // The host says nothing to a watch of a space without a view, so each new watch starts with none.
  const [reviewsHeld, setReviewsHeld] = useState<{ hostId: HostId; reviews: ChangesReviews } | null>(null);
  const updateHeld = useCallback((change: (current: Held | null) => Held | null) => {
    heldRef.current = change(heldRef.current);
    setHeld(heldRef.current);
  }, []);
  const prunePartialSlots = useCallback(() => {
    const received = panelsHeldRef.current?.pageAttempts;
    const painted = committedPanelSlots.current;
    const slots = panelWatch.current.partialSlots;
    for (const [id, { readOnly }] of slots) {
      if (received?.get(id) !== readOnly && painted?.get(id) !== readOnly) slots.delete(id);
    }
  }, []);
  useLayoutEffect(() => {
    // A partial omission can arrive and be superseded before React retires the old draw.
    committedPanelSlots.current = panelsHeld?.pageAttempts;
    prunePartialSlots();
  }, [panelsHeld, prunePartialSlots]);
  const updatePanelsHeld = useCallback((change: (current: PanelsHeld | null) => PanelsHeld | null) => {
    panelsHeldRef.current = change(panelsHeldRef.current);
    prunePartialSlots();
    setPanelsHeld(panelsHeldRef.current);
  }, [prunePartialSlots]);
  const updatePluginsHeld = useCallback((change: (current: PluginsHeld | null) => PluginsHeld | null) => {
    pluginsHeldRef.current = change(pluginsHeldRef.current);
    setPluginsHeld(pluginsHeldRef.current);
  }, []);
  // Goes up each time the watched host's connection ends; the view panel hosts report again on it.
  const [panelsSession, setPanelsSession] = useState(0);
  const panelsSessionRef = useRef(0);
  const watched = useRef<SpaceKey | null>(null);
  const watchRequest = useRef<DecimalU64 | null>(null);
  // Errors that arrive before the watch's request ID is known, by request, so only the watch's
  // own error is shown once it is.
  const earlyErrors = useRef(new Map<DecimalU64, string>());
  // Bumped whenever the watch is replaced, dropped or unmounted, so a late watch reply from an
  // older watch is ignored.
  const watchGeneration = useRef(0);
  const queue = useRef<LayoutQueue | null>(null);
  const [layoutSession, setLayoutSession] = useState(0);
  const layoutSessionRef = useRef(0);
  const endLayoutSession = useCallback(() => {
    layoutSessionRef.current += 1;
    setLayoutSession(layoutSessionRef.current);
  }, []);
  const currentLayoutSession = useCallback(() => layoutSessionRef.current, []);
  const capturePanelWatch = useCallback((space: SpaceKey, nativeSession: DecimalU64) => {
    const slot = panelWatch.current;
    const session = panelsSessionRef.current;
    const current = () => {
      const target = watched.current;
      return target?.hostId === space.hostId && target.path === space.path && panelWatch.current === slot
        && slot.request !== null && slot.nativeSession === nativeSession && panelsSessionRef.current === session
        && nativeSessions.current.get(space.hostId) === nativeSession
        && panelsHeldRef.current?.connected === true;
    };
    return current() ? current : null;
  }, []);

  const ready = listening === port && (panelPort === undefined || panelsListening === panelPort);
  const watchHost =
    ready && selected !== null && hostConnected(hosts, selected.hostId) ? selected.hostId : null;
  const watchPath = watchHost === null ? null : (selected?.path ?? null);

  useEffect(() => {
    const prev = watched.current;
    const next = watchHost !== null && watchPath !== null ? { hostId: watchHost, path: watchPath } : null;
    if (prev !== null && (next === null || next.hostId !== prev.hostId)) {
      port.unwatchLayout(prev.hostId).catch((cause: unknown) => {
        if (errorText(cause) !== NOT_CONNECTED) setError(errorText(cause));
      });
    }
    // Set before the watch goes out, so a reply that comes back at once is routed to it.
    watched.current = next;
    if (next !== null && (prev === null || prev.hostId !== next.hostId || prev.path !== next.path || watchedReconnect.current !== reconnect)) {
      watchedReconnect.current = reconnect;
      selectionRef.current?.onWatch(next);
      panelWatch.current = newPanelWatch();
      setReviewsHeld(null);
      queue.current?.onDisconnected();
      updatePanelsHeld((current) =>
        current !== null && current.hostId === next.hostId && current.space === next.path
          ? current.connected
            ? { ...current, connected: false, authoritative: false }
            : current
          : { hostId: next.hostId, space: next.path, list: null, connected: false, authoritative: false },
      );
      updatePluginsHeld((current) =>
        current !== null && current.hostId === next.hostId && current.space === next.path
          ? current.connected
            ? { ...current, connected: false }
            : current
          : { hostId: next.hostId, space: next.path, listing: null, connected: false },
      );
      queue.current = new LayoutQueue({
        send: (base, ops) => port.mutateLayout(next.hostId, next.path, base, ops),
        onNotice: setNotice,
        ...(newTileId === undefined ? {} : { newTileId }),
      });
      watchRequest.current = null;
      earlyErrors.current.clear();
      updateHeld(() => null);
      setNotice(null);
      setError(null);
      watchGeneration.current += 1;
      const generation = watchGeneration.current;
      port.watchLayout(next.hostId, next.path).then(
        (request) => {
          if (watchGeneration.current !== generation) return;
          watchRequest.current = request;
          panelWatch.current.request = request;
          const lists = panelWatch.current.early;
          panelWatch.current.early = [];
          routeLists.current(lists);
          const early = earlyErrors.current.get(request);
          earlyErrors.current.clear();
          if (early !== undefined) setError(early);
        },
        (cause: unknown) => {
          if (watchGeneration.current === generation) setError(errorText(cause));
        },
      );
    }
    if (next === null) {
      selectionRef.current?.onWatch(null);
      panelWatch.current = newPanelWatch();
      setReviewsHeld(null);
      watchGeneration.current += 1;
      if (prev !== null) endLayoutSession();
      queue.current?.onDisconnected();
      queue.current = null;
      updateHeld(() => null);
      updatePanelsHeld((current) =>
        current === null || !current.connected ? current : { ...current, connected: false },
      );
      updatePluginsHeld((current) =>
        current === null || !current.connected ? current : { ...current, connected: false },
      );
    }
  }, [port, watchHost, watchPath, reconnect, newTileId, updateHeld, updatePanelsHeld, updatePluginsHeld, endLayoutSession]);

  useEffect(
    () => () => {
      const prev = watched.current;
      watched.current = null;
      panelWatch.current = newPanelWatch();
      selectionRef.current?.onWatch(null);
      watchGeneration.current += 1;
      if (prev !== null) port.unwatchLayout(prev.hostId).catch(() => undefined);
    },
    [port],
  );

  useEffect(() => {
    let active = true;
    let unsubscribe: (() => void) | null = null;

    const handle = (event: LayoutEvent): void => {
      const target = watched.current;
      if (!active || target === null || event.hostId !== target.hostId) return;
      switch (event.kind) {
        case 'snapshot': {
          const { snapshot } = event;
          if (snapshot.space !== target.path) return;
          updateHeld((current) =>
            current === null ||
            compareDecimalU64(snapshot.layoutRevision, current.snapshot.layoutRevision) >= 0
              ? { hostId: target.hostId, snapshot }
              : current,
          );
          const id = spaceKeyId(target);
          setReadOnly((current) => {
            if (current.has(id) === snapshot.readOnly) return current;
            const next = new Set(current);
            if (snapshot.readOnly) next.add(id);
            else next.delete(id);
            return next;
          });
          queue.current?.onSnapshot(event.request, snapshot);
          return;
        }
        case 'error':
          queue.current?.onError(event.request, event.code, event.message);
          if (watchRequest.current === null) earlyErrors.current.set(event.request, event.message);
          else if (event.request === watchRequest.current) setError(event.message);
          return;
        case 'disconnected':
          endLayoutSession();
          queue.current?.onDisconnected();
          updateHeld(() => null);
      }
    };

    port.onLayoutEvent(handle).then(
      (stop) => {
        if (!active) {
          stop();
          return;
        }
        unsubscribe = stop;
        setListening(port);
      },
      (cause: unknown) => {
        if (active) setError(errorText(cause));
      },
    );
    return () => {
      active = false;
      unsubscribe?.();
    };
  }, [port, updateHeld, endLayoutSession]);

  useEffect(() => {
    if (panelPort === undefined) return undefined;
    let active = true;
    let unsubscribe: (() => void) | null = null;

    const handle = (event: PanelsEvent): void => {
      if (!active) return;
      selectionRef.current?.onEvent(event);
      if ('nativeSession' in event) {
        const retired = retiredSessions.current.get(event.hostId);
        const live = nativeSessions.current.get(event.hostId);
        if ((retired !== undefined && compareDecimalU64(event.nativeSession, retired) <= 0)
            || (live !== undefined && compareDecimalU64(event.nativeSession, live) < 0)) return;
        nativeSessions.current.set(event.hostId, event.nativeSession);
        if (event.kind === 'disconnected') retiredSessions.current.set(event.hostId, event.nativeSession);
      }
      const target = watched.current;
      if (target === null || event.hostId !== target.hostId) return;
      if (event.kind === 'disconnected') {
        panelWatch.current = newPanelWatch();
        setReviewsHeld(null);
        selectionRef.current?.onAuthority(target, event.nativeSession, null);
        setReconnect((value) => value + 1);
        panelsSessionRef.current += 1;
        setPanelsSession(panelsSessionRef.current);
        updatePanelsHeld((current) =>
          current !== null && current.hostId === target.hostId && current.connected
            ? { ...current, connected: false, authoritative: false }
            : current,
        );
        updatePluginsHeld((current) =>
          current !== null && current.hostId === target.hostId && current.connected
            ? { ...current, connected: false }
            : current,
        );
        return;
      }
      if (event.kind === 'space_plugins') {
        if (event.plugins.space !== target.path) return;
        updatePluginsHeld(() => ({
          hostId: target.hostId,
          space: target.path,
          listing: event.plugins,
          connected: true,
        }));
        return;
      }
      if (event.kind === 'changes_reviews') {
        const { reviews } = event;
        if (reviews.space !== target.path) return;
        setReviewsHeld({ hostId: target.hostId, reviews });
        return;
      }
      if (event.kind !== 'list') return;
      if (panelWatch.current.request === null) {
        panelWatch.current.early.push(event);
        return;
      }
      routeLists.current([event]);
    };

    routeLists.current = (events): void => {
      const target = watched.current;
      if (!active || target === null) return;
      let latest: { nativeSession: DecimalU64; list: PanelList | null } | null = null;
      for (const event of events) {
        if (event.hostId !== target.hostId) continue;
        const retired = retiredSessions.current.get(event.hostId);
        if ((retired !== undefined && compareDecimalU64(event.nativeSession, retired) <= 0)
            || nativeSessions.current.get(event.hostId) !== event.nativeSession) continue;
        if (event.list.space !== target.path) continue;
        const watch = panelWatch.current;
        if (event.request !== null && event.request !== watch.request) continue;
        const { nativeSession } = event;
        if (event.request === watch.request && watch.nativeSession !== nativeSession) {
          watch.nativeSession = nativeSession;
          watch.pageAttempts = new Map();
          watch.partialSlots.clear();
        }
        const correlated = watch.nativeSession === nativeSession;
        const loading = isLoadingList(event.list);
        const list = loading ? null : event.list;
        const authoritative = correlated && list?.error === null;
        let pageAttempts = watch.pageAttempts;
        if (correlated && list !== null) {
          const listedSlots = new Map<string, PageAttempts>();
          const session = panelsSessionRef.current;
          for (const { id, renderer, state, plugin } of list.panels) {
            if (renderer !== 'records' || state === 'removed' || plugin == null) continue;
            if (!authoritative && watch.pageAttempts.has(id)) continue;
            const reserved = watch.partialSlots.get(id);
            const slot: PageAttempts = watch.pageAttempts.get(id) ?? reserved?.slot ?? createPageAttempts(
              () => active && panelWatch.current === watch && watch.nativeSession === nativeSession
                && nativeSessions.current.get(target.hostId) === nativeSession && panelsSessionRef.current === session
                && (watch.pageAttempts.get(id) === slot || watch.partialSlots.get(id)?.slot === slot),
              (offer) => {
                const held = panelsHeldRef.current;
                if (!held?.connected || !held.authoritative) return false;
                const summary = held.list?.panels.find((panel) => panel.id === id);
                const announcement = summary?.plugin?.announcement;
                return summary?.state !== 'untrusted' && announcement?.resultId === offer.base
                  && (announcement.laterPages?.at(-1) ?? announcement.resultId) === offer.tail;
              },
              () => {
                const current = watched.current;
                const held = panelsHeldRef.current;
                if (current?.hostId !== target.hostId || current.path !== target.path
                  || held?.hostId !== target.hostId || held.space !== target.path || held.nativeSession !== nativeSession
                  || !held.connected || !held.authoritative || held.pageAttempts?.get(id) !== slot) return null;
                const summary = held.list?.panels.find((panel) => panel.id === id);
                if (summary?.renderer !== 'records' || summary.state === 'untrusted' || summary.state === 'removed') return null;
                return summary.plugin?.announcement ?? null;
              },
            );
            if (authoritative) {
              listedSlots.set(id, slot);
            } else {
              // A partial list can draw a first page, but cannot start that panel's paging history.
              // Even actions from the still-painted partial tile must not record an attempt.
              const readOnly = reserved?.readOnly ?? {
                isLive: slot.isLive, currentFirstPage: slot.currentFirstPage,
                canAuto: () => false, record: () => undefined,
              };
              if (reserved === undefined) watch.partialSlots.set(id, { slot, readOnly });
              listedSlots.set(id, readOnly);
            }
          }
          if (authoritative) {
            watch.pageAttempts = listedSlots;
            watch.partialSlots.clear();
            pageAttempts = listedSlots;
          } else if (listedSlots.size > 0) {
            pageAttempts = new Map([...watch.pageAttempts, ...listedSlots]);
          }
        }
        latest = { nativeSession, list: authoritative ? list : null };
        // A listing error also marks a partial list: a failed scratch or project listing, or panels
        // trimmed to fit one frame.
        updatePanelsHeld((current) =>
          loading && current !== null && current.hostId === target.hostId && current.space === target.path && current.list !== null
            ? { ...current, authoritative: false }
            : { hostId: target.hostId, space: target.path, list, nativeSession, connected: true, authoritative,
                pageAttempts: correlated ? pageAttempts : undefined },
        );
      }
      // Settle the entire received backlog before a send (or its synchronous reply) can drain
      // selection. No intermediate list is current authority or evidence received since that send.
      if (latest !== null) selectionRef.current?.onAuthority(target, latest.nativeSession, latest.list);
    };

    panelPort.onPanelsEvent(handle).then(
      (stop) => {
        if (!active) {
          stop();
          return;
        }
        unsubscribe = stop;
        setPanelsListening(panelPort);
      },
      (cause: unknown) => {
        if (active) setError(errorText(cause));
      },
    );
    return () => {
      active = false;
      unsubscribe?.();
    };
  }, [panelPort, updatePanelsHeld, updatePluginsHeld]);

  const split = useCallback(
    (tile: string, dir: SplitDirection, onRefused?: () => void): string | null =>
      queue.current?.split(tile, dir, null, onRefused) ?? null,
    [],
  );
  const close = useCallback((tile: string) => queue.current?.close(tile), []);
  const addTab = useCallback((outcome: TabOutcome): string | null => {
    const current = queue.current;
    if (current !== null) return current.addTab(outcome);
    outcome.onRefused?.(null);
    return null;
  }, []);
  const renameTab = useCallback((tab: string, name: string | null, outcome: TabOutcome) => {
    const current = queue.current;
    if (current === null) outcome.onRefused?.(null);
    else current.renameTab(tab, name, outcome);
  }, []);
  const closeTab = useCallback((tab: string, holds: readonly string[], outcome: TabOutcome) => {
    const current = queue.current;
    if (current === null) outcome.onRefused?.(null);
    else current.closeTab(tab, holds, outcome);
  }, []);
  const moveTab = useCallback((tab: string, index: number, order: readonly string[], outcome: TabOutcome) => {
    const current = queue.current;
    if (current === null) outcome.onRefused?.(null);
    else current.moveTab(tab, index, order, outcome);
  }, []);
  const removePanel = useCallback((panel: string, tile: string) => queue.current?.removePanel(panel, tile), []);
  const addPanelTo = useCallback((panel: string, tile: string, outcome: IntentOutcome = {}) => {
    const current = queue.current;
    if (current === null) outcome.onRefused?.(null);
    else current.addPanelTo(panel, tile, outcome);
  }, []);
  const openBeside = useCallback(
    (tile: string, panel: string, outcome: IntentOutcome = {}) => {
      const current = queue.current;
      if (current === null) outcome.onRefused?.(null);
      else current.openBeside(tile, panel, outcome);
    },
    [],
  );
  const replacePanel = useCallback((previous: string, next: string, tile: string, outcome: IntentOutcome = {}) => {
    const current = queue.current;
    if (current === null) outcome.onRefused?.(null);
    else current.replacePanel(previous, next, tile, outcome);
  }, []);
  const setRatio = useCallback(
    (leaves: string[], ratio: number, onRefused?: () => void) => queue.current?.setRatio(leaves, ratio, onRefused),
    [],
  );
  const showPanelIn = useCallback((panel: string, tile: string, outcome: IntentOutcome = {}) => {
    const current = queue.current;
    if (current === null) outcome.onRefused?.(null);
    else current.showPanelIn(panel, tile, outcome);
  }, []);

  const move = useCallback(
    (source: DragSource, target: DropTarget, outcome: MoveResult = {}): MoveOutcome['kind'] => {
      const current = queue.current;
      const snapshot = heldRef.current?.snapshot;
      if (current === null || snapshot === undefined) {
        outcome.onRefused?.(null);
        return 'none';
      }
      const newTile = current.nextTileId();
      // Planned over every layout tab: the user may have switched since the drag or the pick began.
      const planIn = (held: LayoutSnapshot): MoveOutcome => planMove(held.tabs, source, target, newTile);
      const plan = planIn(snapshot);
      if (plan.kind === 'move') {
        let { shows } = plan;
        // Changes queued ahead of this one can empty the source or lengthen the destination, so
        // the ops are planned again against the layout they are sent with. The daemon takes a
        // change to a read-only layout, so a move checks that here.
        const replan: Replan = (sentAgainst) => {
          if (sentAgainst.readOnly) return 'stale';
          const again = planIn(sentAgainst);
          if (again.kind !== 'move') return again.kind === 'none' ? 'none' : 'stale';
          // What the destination shows depends on what it already holds.
          shows = again.shows;
          return again.ops;
        };
        current.enqueue(plan.ops, plan.requires, outcome.onRefused, () => outcome.onApplied?.(shows), replan);
      } else if (plan.kind === 'stale') {
        setNotice(STALE_NOTICE);
      } else if (plan.kind === 'too-large') {
        setNotice(MOVE_TOO_LARGE_NOTICE);
      }
      return plan.kind;
    },
    [],
  );

  const currentSnapshot = useCallback((space: SpaceKey): LayoutSnapshot | null => {
    const current = heldRef.current;
    const target = watched.current;
    return current !== null &&
      target !== null &&
      current.hostId === space.hostId &&
      target.hostId === space.hostId &&
      target.path === space.path &&
      current.snapshot.space === space.path
      ? current.snapshot
      : null;
  }, []);

  const currentPanels = useCallback((space: SpaceKey): PanelList | null => {
    const current = panelsHeldRef.current;
    return current !== null &&
      current.connected &&
      current.hostId === space.hostId &&
      current.space === space.path
      ? current.list
      : null;
  }, []);

  const currentPlugins = useCallback((space: SpaceKey): SpacePlugins | null => {
    const current = pluginsHeldRef.current;
    return current !== null &&
      current.connected &&
      current.hostId === space.hostId &&
      current.space === space.path
      ? current.listing
      : null;
  }, []);

  const snapshot =
    held !== null && selected !== null && held.hostId === selected.hostId && held.snapshot.space === selected.path
      ? held.snapshot
      : null;

  const panels = useMemo<SpacePanelsView | null>(() => {
    if (panelPort === undefined || selected === null) return null;
    const held =
      panelsHeld !== null && panelsHeld.hostId === selected.hostId && panelsHeld.space === selected.path
        ? panelsHeld
        : null;
    const connected = held?.connected ?? false;
    return {
      session: panelsSession,
      connected,
      list: held?.list ?? null,
      authoritative: connected && (held?.authoritative ?? false),
      ...(held?.nativeSession === undefined ? {} : { nativeSession: held.nativeSession }),
    };
  }, [panelPort, selected, panelsHeld, panelsSession]);

  const pageAttempts = selected !== null && panelsHeld?.connected && panelsHeld.hostId === selected.hostId
    && panelsHeld.space === selected.path ? panelsHeld.pageAttempts ?? null : null;

  const plugins = useMemo<SpacePlugins | null>(() => {
    if (panelPort === undefined || selected === null) return null;
    return pluginsHeld !== null &&
      pluginsHeld.connected &&
      pluginsHeld.hostId === selected.hostId &&
      pluginsHeld.space === selected.path
      ? pluginsHeld.listing
      : null;
  }, [panelPort, selected, pluginsHeld]);

  const reviews = selected !== null && reviewsHeld?.hostId === selected.hostId && reviewsHeld.reviews.space === selected.path
    ? reviewsHeld.reviews : null;

  return useMemo(
    () => ({
      snapshot,
      notice,
      error,
      panels,
      pageAttempts,
      plugins,
      reviews,
      readOnlySpaces: readOnly,
      layoutSession,
      currentLayoutSession,
      capturePanelWatch,
      split,
      close,
      addTab,
      renameTab,
      closeTab,
      moveTab,
      removePanel,
      addPanelTo,
      openBeside,
      replacePanel,
      setRatio,
      showPanelIn,
      move,
      currentPanels,
      currentPlugins,
      currentSnapshot,
    }),
    [
      snapshot,
      notice,
      error,
      panels,
      pageAttempts,
      plugins,
      reviews,
      readOnly,
      layoutSession,
      currentLayoutSession,
      capturePanelWatch,
      split,
      close,
      addTab,
      renameTab,
      closeTab,
      moveTab,
      removePanel,
      addPanelTo,
      openBeside,
      replacePanel,
      setRatio,
      showPanelIn,
      move,
      currentPanels,
      currentPlugins,
      currentSnapshot,
    ],
  );
}
