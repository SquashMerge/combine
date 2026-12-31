import {
  type KeyboardEvent as ReactKeyboardEvent, type MouseEvent as ReactMouseEvent,
  useCallback, useEffect, useLayoutEffect, useMemo, useReducer, useRef, useState, useSyncExternalStore,
} from 'react';
import type { DetailPanelPort, OpenUrlPort, PanelPort } from '../ipc/port';
import type { DecimalU64, HostId } from '../model/ids';
import {
  type DetailSource, type PanelEntry, type PanelRefreshRequest, type PanelResultContent, type PanelSummary,
  type RelatedDetailSource, type ResultAnnouncement, type SettingsListing, type SpacePlugins, type ChangesReviews,
  PanelRequestError,
  worktreeName,
  type ChosenIn,
} from '../model/panels';
import {
  BRANCH_REVIEW_KIND, CHANGES_BASE_SETTING, CHANGES_REFERENCE, EVENTS_REFERENCE, REVIEWS_SETTING,
} from '../model/builtInPanels';
import { LogPause } from '../model/logPause';
import { NATIVE_SITE, WORKTREE_SITES } from '../model/panelView';
import type { SiteAccess } from '../model/panelView';
import { coverageOf } from '../model/itemTexts';
import type { PanelThreads } from '../model/panelThreads';
import type { PluginTarget } from '../model/pluginManagement';
import type { JsonObject, RecordsDescriptor, RecordsResult } from '../model/records';
import type { RenderOutcome } from '../model/render';
import { TABLE_VIEW_SAVE_MS, TableSession, type TableToolbarSlot } from '../model/tableSession';
import { failure } from '../renderers/outcome';
import { eventTerminalAt, linkEventNames, moveEventName, type TerminalsHere } from '../renderers/eventNames';
import { renderRecords } from '../renderers/lazy';
import { waitingFor } from '../model/eventTopics';
import { ChangedMarks, type MarkScope } from '../renderers/changedMarks';
import { adoptInPlace, disposeInPlace } from '../renderers/inPlace';
import { fillsPanel } from '../renderers/view/diffList';
import { recordCollection, type PageSentinelBinding } from '../renderers/view/LoadMore';
import type { DiffComments } from '../renderers/view/diffComments';
import { STATE_KEY } from '../renderers/view/schema';
import { viewElementIsLive } from '../renderers/view/viewEvents';
import { isViewGesture, type SelectionValue, type ViewTrigger } from '../renderers/view/viewInteraction';
import type { ViewSites } from '../renderers/view/viewSites';
import { ChangesBar } from './ChangesBar';
import { useBranchReviews } from './useBranchReviews';
import { KindResultView, type KindViewActions } from './KindResultView';
import { MarkedTextView } from './MarkedTextView';
import { StateGlyph } from './StateGlyph';
import { ViewTexts } from '../renderers/view/viewTexts';
import { PanelComments } from './PanelComments';
import { TextsDrawing } from './textsDrawing';
import { type DiffThreads, useDiffComments } from './useDiffComments';
import { isItemText, type TextComments, type TextThreads, usePlacedComments, useTextComments } from './usePassageComments';
import {
  type DataState,
  type DrawnResult,
  type Effect,
  type Input,
  type KindDraw,
  type PreparedView,
  type ViewEmitReoffer,
  decide,
  initialState,
  isViewEmitKind,
  matchesViewEmitOffer,
} from './dataPanelMachine';
import { NOT_LIVE, PENDING_COPY, RETRYING_COPY, dataView, drawnIsOffered, shownError } from './dataPanelView';
import { type PageAttempts, laterPagesOf, pagesOf } from './laterPages';
import { TableStatusHost, type ToolbarStatus } from './tableStatus';
import { attachRenderedLinks } from './renderedLinks';
import { useNow } from './useNow';
import type { Resident } from './WorktreePicker';
import type { SelectionIntakeResult } from './viewActionDispatcher';
import { forgetPanelView, keepTypedBase, PanelSites, type PopupSites } from './panelViewMemory';
import { INERT_OPEN_URL } from './ViewPanel';
import { RecordSheet } from './RecordSheet';
import './dataPanel.css';

export type DrawRecords = (
  descriptor: RecordsDescriptor,
  result: RecordsResult,
  options: {
    onOpen: (url: string) => void;
    nowMs: number;
    logPause?: LogPause<DocumentFragment>;
    table?: TableSession<DocumentFragment>;
    memory?: SiteAccess;
    status?: TableToolbarSlot;
    events?: boolean;
  },
) => Promise<RenderOutcome>;

export interface ViewDrawIdentity {
  hostId: HostId;
  space: string;
  panelId: string;
  session: number;
  resultId: DecimalU64;
  kindHash: string;
  drawToken: number;
}

export type ViewSelectionChange = ViewDrawIdentity & (
  | { key: string; value: SelectionValue | null; reason: 'gesture'; applicable?: () => boolean; chosenIn?: ChosenIn; detail?: DetailGesture }
  | {
      reason: 'refresh';
      content: PanelResultContent;
      announcement: ResultAnnouncement;
      /** Resolves only with the kind paired to this pull, never the newest panel fill. */
      kind: Promise<JsonObject | null>;
      applicable: () => boolean;
    }
);

export interface DetailGesture<Source = DetailSource> {
  source: Source;
  element: HTMLElement;
  via: 'click' | 'enter';
  current(): boolean;
}

export type RelatedRefChange = ViewDrawIdentity & {
  reason: 'related';
  detail: DetailGesture<RelatedDetailSource>;
  refuse(message: string): void;
};

/** A private modal View's port has no ordinary panel events, reports or plugin event emits. */
type DataPanelPort = DetailPanelPort
  & Partial<Pick<PanelPort, 'fetchPanel' | 'onPanelsEvent' | 'reportRender' | 'emitPanelEvent' | 'saveSetting'
    | 'listWorktrees' | 'countWorktree' | 'chooseWorktree'>>;

export interface DataPanelProps {
  hostId: HostId;
  space: string;
  panelId: string;
  focused: boolean;
  entry: PanelEntry;
  session: number;
  nativeSession?: DecimalU64;
  /** Owned by the accepted space watch. Its lifetime also fences View requests. */
  pageAttempts?: PageAttempts;
  connected: boolean;
  port: DataPanelPort;
  /** A modal View has no layout, persisted table state, report or ordinary event subscription. */
  privateView?: boolean;
  /** Where a private View keeps how its tables and lists were left. Without it, it keeps nothing. */
  popupSites?: PopupSites | undefined;
  openUrlPort?: OpenUrlPort;
  /** The space's settings as last listed, for the bar of a Local changes panel; null until they are. */
  settings?: SettingsListing | null;
  /** What a Local changes panel's Reviews is made of. */
  reviews?: ReviewsSource;
  /** The host's terminals, which the menu of worktrees names. */
  residents?: readonly Resident[];
  /**
   * The space's own terminals and the way to one, for the names in an Events panel's lines.
   * Without it they lead nowhere.
   */
  terminals?: { listed: readonly { id: string }[]; instance: string | null; open: (terminal: string) => void };
  /** Asked for by the Review and approve button of an untrusted panel. */
  onReviewApprove?: (panel: string) => void;
  /** Asked for by the Review sources button of a failed panel with a source not approved. */
  onReviewSources?: (target: PluginTarget, invoker: HTMLButtonElement) => void;
  /** Private Views return focus to the invoking button after review. */
  onReviewPrivateApprove?: (invoker: HTMLButtonElement) => void;
  /**
   * Told the revision a static panel shows on screen, the last that drew, or null while none has:
   * a newer revision that failed to draw is reported to the host but is not this one.
   */
  onShownRevision?: (revision: DecimalU64 | null) => void;
  /**
   * The stored table view state of this panel: undefined while the client state is unknown, null
   * when nothing is stored.
   */
  storedTable?: unknown;
  /** Told the table view state to store, or null to remove it. Called 500 ms after the last change. */
  onTableView?: (value: JsonObject | null) => void;
  /**
   * The stored entry of how this panel was left: undefined while the client state is unknown, null
   * when nothing is stored.
   */
  storedView?: unknown;
  /** Told that entry to store, or null to remove it. Called 500 ms after the last change. */
  onPanelView?: (value: JsonObject | null) => void;
  /** Where comments on the panel's diff go; without it there is no commenting. */
  threads?: PanelThreads<DiffThreads & TextThreads>;
  /** The same for a private View, whose comments aren't a panel's. */
  comments?: DiffComments | undefined;
  /** And for passages of its record's texts. */
  textComments?: TextComments | undefined;
  viewSelection?: {
    scope: Pick<ViewDrawIdentity, 'hostId' | 'space' | 'session'>;
    held?: ReadonlyMap<string, SelectionValue>;
    /** The keys whose held value the app itself sent again, not a gesture. */
    resent?: ReadonlySet<string>;
    detailRows?: boolean;
    requestSelection(request: ViewSelectionChange): SelectionIntakeResult | Promise<SelectionIntakeResult>;
  };
  relatedDetail?: {
    sourceActivation?: DecimalU64;
    request(request: RelatedRefChange): SelectionIntakeResult;
  };
  onViewStateChange?: (request: { key: string; value: string; trigger: ViewTrigger }) => void | Promise<void>;
  now?: () => number;
  draw?: DrawRecords;
}

const NO_TERMINALS: TerminalsHere = { instance: null, ids: new Set() };

const isEvents = (entry: PanelEntry): boolean => entry.kind === 'listed' && entry.summary.plugin?.reference === EVENTS_REFERENCE;

const NO_RECORDS = "The host sent no records for this panel.";

/**
 * How long a Retry the host admitted says "retrying…" while nothing about the panel changes
 * (#425). The wire never shows a running loader, and a run that fails again the same way changes
 * nothing on it, so after this the failure shows again with Retry, while the run may go on.
 */
export const RETRY_SETTLE_MS = 15_000;

/** A Retry pressed on a failed panel: sent and awaiting admission, or admitted and settling. */
/** After a pull for a chart's missing points, how long the next one waits. */
const REPAIR_WAIT_MS = 5_000;

interface RetryAttempt {
  controller: AbortController;
  /** The panel as it read when Retry was pressed; any change ends the attempt. */
  from: string;
  phase: 'sending' | 'admitted';
}

interface RetryProblem {
  message: string;
  from: string;
}

/**
 * What ends a Retry when it changes: the session, the connection, and the failure or result
 * shown. Not the target generation: admitting the Retry itself advances it while the same
 * failure and result stay listed, and the run it started is what the attempt waits for.
 */
function retryFingerprint(entry: PanelEntry, session: number, native: DecimalU64 | undefined, connected: boolean): string {
  if (entry.kind !== 'listed') return JSON.stringify([entry.kind, session, native ?? null, connected]);
  const { revision, state, error, plugin } = entry.summary;
  const offer = plugin?.announcement ?? null;
  return JSON.stringify([
    session, native ?? null, connected, revision, state, error?.code ?? null, error?.message ?? null,
    plugin?.failedGeneration ?? null,
    offer?.resultId ?? null, offer?.generation ?? null, offer?.descriptorHash ?? null, offer?.mark ?? null,
  ]);
}

interface DrawScope {
  port: DataPanelPort;
  nativeSession: DecimalU64;
  watch: PageAttempts;
  summary: PanelSummary | undefined;
}

interface DrawRequest {
  controller: AbortController;
  isLive(): boolean;
  automatic?: boolean;
}

interface DrawProblem {
  message: string;
  isLive(): boolean;
}

export interface ReviewsSource {
  /** What the host last said of the space's view; null while it has said nothing. */
  announced: ChangesReviews | null;
  plugins: SpacePlugins | null;
}

const NOBODY: readonly Resident[] = [];

/** The installed panel types that can fill Reviews; null until the plugins are listed. */
const reviewTypes = (listed: SpacePlugins | null) => (listed === null ? null : listed.plugins
  .filter(({ availability }) => availability === 'available')
  .flatMap(({ types }) => types.filter(({ fills }) => fills === BRANCH_REVIEW_KIND)));

/**
 * Draws a records panel, plugin or static: a header saying in a glyph and a word what state it is
 * in, then its kind View or default records renderer. Each panel identity owns its requests and
 * the lifetime of its draws.
 */
export function DataPanel(props: DataPanelProps) {
  return <DataPanelInstance key={JSON.stringify([props.hostId, props.space, props.panelId])} {...props} />;
}

function DataPanelInstance({
  hostId,
  space,
  panelId,
  focused,
  entry,
  session,
  nativeSession,
  pageAttempts,
  connected,
  port,
  privateView = false,
  popupSites,
  openUrlPort,
  settings = null,
  reviews,
  residents = NOBODY,
  terminals,
  onReviewApprove,
  onReviewPrivateApprove,
  onReviewSources,
  onShownRevision,
  storedTable,
  onTableView,
  storedView,
  onPanelView,
  threads,
  comments: privateComments,
  textComments: privateTexts,
  viewSelection,
  relatedDetail,
  onViewStateChange,
  now = Date.now,
  draw = renderRecords,
}: DataPanelProps) {
  const [state, setState] = useState<DataState>(initialState);
  const privateDraw = useRef<AbortController | undefined>(undefined);
  const current = useRef(state);
  const entryRef = useRef(entry);
  entryRef.current = entry;
  const nativeRef = useRef(nativeSession);
  nativeRef.current = nativeSession;
  const pageAttemptsRef = useRef(pageAttempts);
  useLayoutEffect(() => { pageAttemptsRef.current = pageAttempts; }, [pageAttempts]);
  const coherentKinds = useRef(new Map<number, (kind: JsonObject | null) => void>());
  const appendedResults = useRef(new Set<string>());
  const content = useRef<HTMLDivElement>(null);
  const listedNow = useRef(NO_TERMINALS);
  useLayoutEffect(() => {
    listedNow.current = terminals === undefined ? NO_TERMINALS
      : { instance: terminals.instance, ids: new Set(terminals.listed.map(({ id }) => id)) };
    if (content.current !== null) linkEventNames(content.current, listedNow.current);
  }, [terminals?.listed, terminals?.instance]);
  // A log's pause outlives each drawing of it: a result that arrives while paused is held here.
  // Its `onResync` reaches `dispatch` through `resync`, which is set once `dispatch` exists.
  const resync = useRef<() => void>(() => undefined);
  const logPause = useRef<LogPause<DocumentFragment> | null>(null);
  if (logPause.current === null) logPause.current = new LogPause<DocumentFragment>(() => resync.current());
  // A table's view state and live table outlive each drawing of it. Its changes, and how each table
  // and list was left, are saved 500 ms after the last one, and a pending save is flushed when the
  // panel unmounts.
  const saveTimer = useRef<ReturnType<typeof setTimeout> | null>(null);
  const pendingSave = useRef<{ value: JsonObject | null } | null>(null);
  const flushSave = useRef<(leaving?: boolean) => void>(() => undefined);
  const onTableViewRef = useRef(onTableView);
  onTableViewRef.current = onTableView;
  const onPanelViewRef = useRef(onPanelView);
  onPanelViewRef.current = onPanelView;
  const restartSave = useCallback(() => {
    if (saveTimer.current !== null) clearTimeout(saveTimer.current);
    saveTimer.current = setTimeout(() => flushSave.current(), TABLE_VIEW_SAVE_MS);
  }, []);
  flushSave.current = (leaving = false) => {
    if (saveTimer.current !== null) clearTimeout(saveTimer.current);
    saveTimer.current = null;
    const pending = pendingSave.current;
    pendingSave.current = null;
    if (pending !== null) onTableViewRef.current?.(pending.value);
    const left = sites.current?.serialize(leaving);
    if (left !== undefined) onPanelViewRef.current?.(left);
  };
  const tables = useRef<TableSession<DocumentFragment> | null>(null);
  if (tables.current === null) {
    tables.current = new TableSession<DocumentFragment>((value) => {
      pendingSave.current = { value };
      restartSave();
    });
  }
  // A table panel's status sits on its table's toolbar line, right after the row count, whenever a
  // drawn table shows it; else on the header line. The slots tell when a table comes or goes.
  const [, slotsChanged] = useReducer((count: number) => count + 1, 0);
  const shownSlot = useRef(false);
  const statusHost = useRef<TableStatusHost | null>(null);
  if (statusHost.current === null) {
    const host = new TableStatusHost(() => {
      if (host.shown !== shownSlot.current) slotsChanged();
    });
    statusHost.current = host;
  }
  // How each table and list of this panel was left. A private View's is kept by its popup.
  const sites = useRef<PanelSites | null>(null);
  if (sites.current === null) {
    // With the stored entry at once: a child's layout effects run before this panel's.
    if (!privateView) sites.current = new PanelSites(hostId, space, panelId, restartSave, storedView);
    else if (popupSites !== undefined) sites.current = popupSites.panel(hostId, space, panelId);
  }
  const viewSites = useRef(new Map<string, ViewSites>());
  const pendingRows = useRef<ReturnType<ViewSites['pending']>>(null);
  /** The host session of the last draw on screen. */
  const drawnSession = useRef<number | undefined>(undefined);
  const rowKeys = useRef<readonly (string | null)[]>([]);
  const live = useRef({ hostId, space, panelId, port, draw, openUrlPort, now });
  live.current = { hostId, space, panelId, port, draw, openUrlPort, now };
  const nowMs = useNow(now);
  // What a stream changed is drawn at most once a frame, from the newest records, and not in a hidden window.
  const redraw = useRef({ due: false, drawing: false, frame: 0 });
  const repairTimer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  const onShown = useRef<() => void>(() => undefined);
  const section = useRef<HTMLElement>(null);
  // The values that changed and ask to be marked, across the tables and Views that newer results draw.
  const changed = useRef<ChangedMarks | null>(null);
  if (changed.current === null) {
    changed.current = new ChangedMarks(() => section.current, () => live.current.now(), (): MarkScope => {
      const { drawn, listed } = current.current.plugin;
      return {
        id: JSON.stringify([
          drawn?.kind?.hash, drawn?.announcement.subject?.id,
          listed?.summary.revision, listed?.summary.plugin?.manifestHash,
        ]),
        session: drawn?.session,
        result: drawn?.resultId,
      };
    });
  }
  const marks = changed.current;
  const sessionProps = useRef({ session, connected, viewSelection, relatedDetail, onViewStateChange });
  const viewState = useRef(new Map<string, string>());
  const scopedPull = useRef<{ token: number; scope: DrawScope } | null>(null);
  const drawScopes = useRef(new WeakMap<KindDraw, DrawScope>());
  const reofferScopes = useRef(new WeakMap<ViewEmitReoffer, DrawScope>());
  const drawRequests = useRef(new Set<DrawRequest>());
  const [emitProblem, setEmitProblem] = useState<DrawProblem | null>(null);
  const [relatedProblem, setRelatedProblem] = useState<DrawProblem | null>(null);
  const [retry, setRetry] = useState<RetryAttempt | null>(null);
  const retryRef = useRef<RetryAttempt | null>(null);
  const [retryProblem, setRetryProblem] = useState<RetryProblem | null>(null);
  const retireDrawRequests = useCallback(() => {
    for (const request of drawRequests.current) {
      if (request.isLive()) continue;
      drawRequests.current.delete(request);
      request.controller.abort();
    }
  }, []);
  useLayoutEffect(() => {
    if (sessionProps.current.session !== session) {
      viewState.current.clear();
      appendedResults.current.clear();
    }
    sessionProps.current = { session, connected, viewSelection, relatedDetail, onViewStateChange };
  }, [session, connected, viewSelection, relatedDetail, onViewStateChange]);

  const dispatch = useCallback((input: Input): void => {
    const before = current.current;
    const decision = decide(before, input);
    if (decision.state === before && decision.effects.length === 0) return;
    const candidate = decision.state.plugin.rendering?.preparing;
    const reoffer = decision.state.plugin.emitReoffer;
    const pull = scopedPull.current;
    if (pull !== null && before.plugin.fetching?.token === pull.token) {
      // Carry the scope of the pull through preparation, rather than tagging an old result
      // with the registration or watch that happens to be live when it finishes drawing.
      if (candidate !== undefined && candidate !== before.plugin.rendering?.preparing) {
        drawScopes.current.set(candidate, pull.scope);
      }
      if (reoffer !== undefined && reoffer !== before.plugin.emitReoffer) {
        reofferScopes.current.set(reoffer, pull.scope);
      }
    }
    current.current = decision.state;
    // Here, before anything is drawn from the new state: a disconnect drops the later pages, and
    // the next render shortens the list before any effect runs.
    const after = decision.state;
    const kindOf = (state: DataState) => state.plugin.drawn?.kind?.hash ?? null;
    const isDrawn = (state: DataState) => state.plugin.drawn !== null || state.view.drawn !== null;
    if ((before.connected && !after.connected) || before.session !== after.session
      || kindOf(before) !== kindOf(after) || isDrawn(before) !== isDrawn(after)) {
      sites.current?.reset();
      marks.reset();
    }
    // Only once a newer session's draw replaces the old one, which may still write until then.
    const session = after.plugin.drawn?.session;
    if (session !== undefined) {
      if (drawnSession.current !== undefined && drawnSession.current !== session) sites.current?.dropUnmoved();
      drawnSession.current = session;
    }
    retireDrawRequests();
    for (const [token, resolve] of coherentKinds.current) {
      const fetching = decision.state.plugin.fetching;
      const rendering = decision.state.plugin.rendering;
      if (rendering !== null && fetching?.token !== token) {
        resolve(rendering.drawn.kind?.definition ?? null);
        coherentKinds.current.delete(token);
      } else if (fetching?.token !== token) {
        resolve(null);
        coherentKinds.current.delete(token);
      }
    }
    if (input.kind !== 'unmount') setState(decision.state);
    for (const effect of decision.effects) run(effect);

    /**
     * Replaces what is drawn, carrying the scroll of each `[data-scroll-id]` element and keeping the
     * focus on the equivalent control when it was inside.
     */
    function replaceContent(fragment: DocumentFragment): void {
      const root = content.current;
      if (root === null || adoptInPlace(root, fragment)) return;
      const active = document.activeElement;
      const focusId = active !== null && root.contains(active) ? active.getAttribute('data-focus-id') : null;
      const scrolls = new Map<string, { top: number; left: number }>();
      for (const node of root.querySelectorAll<HTMLElement>('[data-scroll-id]')) {
        const id = node.getAttribute('data-scroll-id');
        if (id !== null) scrolls.set(id, { top: node.scrollTop, left: node.scrollLeft });
      }
      disposeInPlace(root);
      root.replaceChildren(fragment);
      linkEventNames(root, listedNow.current);
      for (const node of root.querySelectorAll<HTMLElement>('[data-scroll-id]')) {
        const kept = scrolls.get(node.getAttribute('data-scroll-id') ?? '');
        if (kept === undefined) continue;
        node.scrollTop = kept.top;
        node.scrollLeft = kept.left;
      }
      if (focusId === null) return;
      for (const node of root.querySelectorAll<HTMLElement>('[data-focus-id]')) {
        if (node.getAttribute('data-focus-id') === focusId) {
          // Without scrolling: the scroll carried over above stays.
          node.focus({ preventScroll: true });
          return;
        }
      }
    }

    /** Puts what was drawn on screen: a table takes it in place, anything else is replaced. */
    function showDrawn(fragment: DocumentFragment): void {
      if (tables.current?.present(fragment) !== true) replaceContent(fragment);
      const draw = tables.current?.shown;
      if (draw != null) marks.table(draw);
      else marks.nothing();
    }

    /** Draws the newest records in the next frame. In a hidden window or with no connection, once there is one again. */
    function nextFrame(): void {
      const waiting = redraw.current;
      const rests = (): boolean => document.hidden || !current.current.connected;
      if (!waiting.due || waiting.drawing || waiting.frame !== 0 || rests()) return;
      waiting.frame = requestAnimationFrame(() => {
        waiting.frame = 0;
        if (rests()) return;
        waiting.due = false;
        const { plugin: { drawn, rendering }, session } = current.current;
        // Of an earlier connection only what was on screen stays, until the new one's result is drawn.
        if (drawn?.session !== session) return;
        if (rendering !== null || drawn.live === undefined || drawn.descriptor === undefined) return;
        const { live: { records }, descriptor } = drawn;
        waiting.drawing = true;
        void live.current.draw(descriptor, { records: [...records], errors: [], asOf: null }, drawOptions(null)).then((outcome) => {
          waiting.drawing = false;
          const now = current.current;
          if (!now.connected) waiting.due = true;
          const same = now.connected && now.session === drawn.session
            && now.plugin.drawn?.resultId === drawn.resultId && now.plugin.drawn.session === drawn.session;
          if (outcome.ok) {
            if (now.closed || !same) {
              tables.current?.discard(outcome.fragment);
              disposeInPlace(outcome.fragment);
            } else showDrawn(outcome.fragment);
          }
          nextFrame();
        });
      });
    }
    onShown.current = nextFrame;

    /** What draws records that are now, or will be, on screen. A native table keeps how it was left by `kind`. */
    function drawOptions(kind: string | null): Parameters<typeof live.current.draw>[2] {
      const { openUrlPort, now } = live.current;
      const memory = sites.current?.site(kind, NATIVE_SITE);
      return {
        onOpen: (url) => void (openUrlPort ?? INERT_OPEN_URL).openUrl(url),
        nowMs: now(),
        ...(logPause.current === null ? {} : { logPause: logPause.current }),
        ...(tables.current === null ? {} : { table: tables.current }),
        ...(memory === undefined ? {} : { memory }),
        ...(statusHost.current === null ? {} : { status: statusHost.current }),
        ...(isEvents(entryRef.current) ? { events: true } : {}),
      };
    }

    function run(effect: Effect): void {
      const { hostId, space, panelId, port, draw } = live.current;
      const signal: [] | [AbortSignal] = privateDraw.current === undefined ? [] : [privateDraw.current.signal];
      const failed = (token: number) => (cause: unknown) =>
        dispatch({
          kind: 'fetchFailed',
          token,
          message: cause instanceof Error ? cause.message : String(cause),
          code: cause instanceof PanelRequestError ? cause.code : null,
        });
      switch (effect.kind) {
        case 'fetchPanel':
          void port.fetchPanel?.(hostId, space, panelId, effect.urgent).then(
            (fetched) => dispatch({ kind: 'fetched', token: effect.token, content: fetched }),
            failed(effect.token),
          );
          return;
        case 'fetchResult': {
          const registration = nativeRef.current;
          const watch = pageAttemptsRef.current;
          scopedPull.current = registration !== undefined && watch?.isLive() === true
            ? { token: effect.token, scope: {
                port, nativeSession: registration, watch, summary: decision.state.plugin.listed?.summary,
              } }
            : null;
          port.fetchResult(hostId, space, panelId, effect.resultId, effect.urgent, ...signal).then(
            (fetched) => {
              if (nativeRef.current !== registration) return;
              if (fetched.space !== space || fetched.panel !== panelId) {
                failed(effect.token)(new Error('The result reply did not match the requested panel.'));
              } else {
                const fetching = current.current.plugin.fetching;
                const latest = entryRef.current;
                const offered = latest.kind === 'listed' ? latest.summary.plugin?.announcement : null;
                if (fetching?.token === effect.token && !fetching.forEmit
                    && offered?.freshPublication === true && offered.mark === 'current'
                    && fetching.announcement.freshPublication === true && fetching.announcement.mark === 'current'
                    && offered.generation === fetching.announcement.generation
                    && offered.targetGeneration === fetching.announcement.targetGeneration
                    && offered.resultId === fetched.resultId && fetched.descriptorHash === offered.descriptorHash
                    && sessionProps.current.viewSelection !== undefined) {
                  const kind = new Promise<JsonObject | null>((resolve) => coherentKinds.current.set(effect.token, resolve));
                  const sameOffer = (): boolean => {
                    const entry = entryRef.current;
                    const next = entry.kind === 'listed' ? entry.summary.plugin?.announcement : null;
                    return !current.current.closed && nativeRef.current === registration
                      && current.current.connected && current.current.session === fetching.session
                      && !appendedResults.current.has(offered.resultId)
                      && next != null && next.resultId === offered.resultId
                      && next.generation === offered.generation && next.targetGeneration === offered.targetGeneration
                      && next.descriptorHash === offered.descriptorHash && next.mark === 'current'
                      && next.freshPublication === true;
                  };
                  void sessionProps.current.viewSelection?.requestSelection({
                    hostId, space, panelId, session: fetching.session, resultId: fetched.resultId,
                    kindHash: fetched.kindHash ?? '', drawToken: effect.token,
                    reason: 'refresh', content: fetched, announcement: offered, kind, applicable: sameOffer,
                  });
                }
                dispatch({ kind: 'fetched', token: effect.token, content: fetched });
              }
            },
            failed(effect.token),
          );
          return;
        }
        case 'fetchPage': {
          const registration = nativeRef.current;
          port.fetchResult(hostId, space, panelId, effect.resultId, false, ...signal).then(
            (fetched) => {
              if (nativeRef.current !== registration) return;
              if (fetched.space !== space || fetched.panel !== panelId) {
                dispatch({
                  kind: 'pageFetchFailed', token: effect.token, code: null,
                  message: 'The result reply did not match the requested panel.',
                });
              } else {
                dispatch({ kind: 'pageFetched', token: effect.token, content: fetched });
              }
            },
            (cause: unknown) => dispatch({
              kind: 'pageFetchFailed',
              token: effect.token,
              code: cause instanceof PanelRequestError ? cause.code : null,
              message: cause instanceof Error ? cause.message : String(cause),
            }),
          );
          return;
        }
        case 'requestPage': {
          const registration = nativeRef.current;
          const request = decision.state.plugin.pages?.request;
          const view = decision.state.plugin.drawn?.view;
          if (request?.token === effect.token && pageAttemptsRef.current !== undefined
            && recordCollection(view?.kind.definition.view)?.paging === 'infinite') {
            pageAttemptsRef.current.record(request);
          }
          port.requestPage(hostId, space, panelId, effect.cursor, ...signal).then(
            (outcome) => {
              if (nativeRef.current === registration) dispatch({ kind: 'pageRequested', token: effect.token, outcome });
            },
            (cause: unknown) => dispatch({
              kind: 'pageRequestFailed',
              token: effect.token,
              message: cause instanceof Error ? cause.message : String(cause),
            }),
          );
          return;
        }
        case 'fetchKind':
          port.fetchKind(hostId, effect.hash, ...signal).then(
            (definition) => dispatch({ kind: 'kindFetched', token: effect.token, hash: effect.hash, definition }),
            failed(effect.token),
          );
          return;
        case 'noDefault': {
          const fragment = document.createDocumentFragment();
          const notice = document.createElement('p');
          notice.className = 'data-panel-status';
          notice.textContent = 'This kind has no default renderer.';
          fragment.append(notice);
          dispatch({ kind: 'rendered', token: effect.token, outcome: { ok: true, fragment } });
          return;
        }
        case 'render': {
          const { descriptor, result, stream } = effect;
          // A native table keeps how it was left under the kind it is drawn with; a static one has none.
          const { rendering } = decision.state.plugin;
          const kind = rendering?.token === effect.token ? rendering.drawn.kind?.hash ?? null : null;
          const drawn =
            descriptor === null || result === null
              ? Promise.resolve(failure(NO_RECORDS))
              : draw(descriptor, result, drawOptions(kind));
          void drawn.then((outcome) => {
            if (current.current.plugin.rendering?.token !== effect.token &&
                current.current.view.rendering?.token !== effect.token) {
              // Superseded: never shown, so its table, toolbar slot and drawing go now.
              if (outcome.ok) {
                tables.current?.discard(outcome.fragment);
                disposeInPlace(outcome.fragment);
              }
              return;
            }
            const presented = (): void => dispatch({ kind: 'rendered', token: effect.token, outcome });
            if (outcome.ok) {
              logPause.current?.stamp(
                outcome.fragment,
                stream === null ? null : { resultId: Number(stream.resultId), appended: Number(stream.appended) },
              );
            }
            // A paused log holds the result: the header, the shown revision and the rows change together, on resume,
            // and until then the panel is not loading it.
            if (outcome.ok && logPause.current?.hold(outcome.fragment, presented)) {
              dispatch({ kind: 'held', token: effect.token });
              return;
            }
            presented();
          });
          return;
        }
        case 'append':
          logPause.current?.append(Number(effect.resultId), effect.records);
          if (effect.linesDropped !== undefined) logPause.current?.setLinesDropped(Number(effect.linesDropped));
          return;
        case 'redraw':
          redraw.current.due = true;
          nextFrame();
          return;
        case 'repairIn':
          clearTimeout(repairTimer.current);
          repairTimer.current = setTimeout(() => dispatch({ kind: 'repairDue', token: effect.token }), REPAIR_WAIT_MS);
          return;
        case 'report':
          port
            .reportRender?.(hostId, {
              space,
              panel: panelId,
              revision: effect.shown.revision,
              status: effect.shown.status,
              error: effect.shown.error,
            })
            .then(
              (sent) => dispatch({ kind: 'reportDone', sent }),
              () => dispatch({ kind: 'reportDone', sent: false }),
            );
          return;
        case 'clear':
          logPause.current?.clear();
          tables.current?.clear();
          disposeInPlace(content.current);
          content.current?.replaceChildren();
          return;
        case 'show': {
          if (effect.fragment === null) {
            logPause.current?.clear();
            tables.current?.clear();
            disposeInPlace(content.current);
            content.current?.replaceChildren();
            return;
          }
          // The newest records are drawn after this, if they are newer than it.
          logPause.current?.arrive(effect.fragment);
          if (effect.linesDropped !== undefined) logPause.current?.setLinesDropped(Number(effect.linesDropped));
          showDrawn(effect.fragment);
        }
      }
    }
  }, [retireDrawRequests]);

  const loadMore = useCallback(() => dispatch({ kind: 'loadMore' }), [dispatch]);

  const prepared = useCallback((token: number, outcome: PreparedView) => {
    dispatch({ kind: 'prepared', token, outcome });
  }, [dispatch]);

  useEffect(() => {
    resync.current = () => dispatch({ kind: 'resync' });
  }, [dispatch]);

  useLayoutEffect(() => {
    if (!connected || privateView || port.onPanelsEvent === undefined) return;
    let unsubscribe: (() => void) | null = null;
    let closed = false;
    port
      .onPanelsEvent((event) => {
        if (closed || current.current.session !== session || event.hostId !== hostId) return;
        if ('nativeSession' in event && nativeSession !== undefined && event.nativeSession !== nativeSession) return;
        if (event.kind === 'disconnected') dispatch({ kind: 'disconnected' });
        if (event.kind !== 'append' && event.kind !== 'replace' && event.kind !== 'stream_state') return;
        if (event.space !== space || event.panel !== panelId) return;
        if (event.kind === 'stream_state') {
          const { resultId, live: stillLive, linesDropped, pointsSkipped } = event;
          dispatch({ kind: 'stream_state', resultId, live: stillLive, linesDropped, pointsSkipped });
          return;
        }
        appendedResults.current.add(event.resultId);
        if (event.kind === 'replace') {
          const { resultId, seq, records, updatedMs } = event;
          dispatch({ kind: 'replace', resultId, seq, records, updatedMs });
          return;
        }
        dispatch({
          kind: 'append',
          resultId: event.resultId,
          fromSeq: event.fromSeq,
          records: event.records,
          linesDropped: event.linesDropped,
          ...(event.kept === undefined ? {} : { kept: event.kept }),
          ...(event.updatedMs === undefined ? {} : { updatedMs: event.updatedMs }),
        });
      })
      .then(
        (stop) => {
          if (closed) stop();
          else unsubscribe = stop;
        },
        () => undefined,
      );
    return () => {
      closed = true;
      unsubscribe?.();
    };
  }, [dispatch, port, hostId, space, panelId, session, nativeSession, connected, privateView]);

  useLayoutEffect(() => {
    if (privateView && (privateDraw.current === undefined || privateDraw.current.signal.aborted)) {
      privateDraw.current = new AbortController();
    }
    dispatch({ kind: 'sync', entry, session, connected, focused });
  }, [dispatch, entry, session, connected, focused, privateView]);
  useLayoutEffect(retireDrawRequests, [retireDrawRequests, port, nativeSession, pageAttempts]);
  useLayoutEffect(() => {
    if (emitProblem !== null && !emitProblem.isLive()) setEmitProblem(null);
  }, [emitProblem, state, port, nativeSession, pageAttempts]);

  // The addresses in labelled values. A table opens its own.
  useEffect(() => content.current === null ? undefined : attachRenderedLinks(content.current, openUrlPort ?? INERT_OPEN_URL), [openUrlPort]);

  useEffect(() => {
    if (storedTable !== undefined) tables.current?.seed(storedTable);
  }, [storedTable]);

  // Client state that loads late reaches what is drawn: the native table here, before the effect
  // below lays it out, and a View's tables and lists through a new sites object on the next render.
  const [, reseeded] = useReducer((count: number) => count + 1, 0);
  useLayoutEffect(() => {
    if (sites.current?.seed(storedView) !== true) return;
    viewSites.current.clear();
    tables.current?.reseed();
    reseeded();
  }, [storedView]);

  // A Retry (#425) ends when the panel changes from how it read when Retry was pressed: a newer
  // result, another failure, a new session or a lost connection. Its refusal goes with it.
  const retryFrom = retryFingerprint(entry, session, nativeSession, connected);
  const endRetry = useCallback((attempt: RetryAttempt) => {
    if (retryRef.current !== attempt) return;
    retryRef.current = null;
    attempt.controller.abort();
    setRetry(null);
  }, []);
  useLayoutEffect(() => {
    const attempt = retryRef.current;
    if (attempt !== null && attempt.from !== retryFrom) endRetry(attempt);
    setRetryProblem((problem) => problem !== null && problem.from !== retryFrom ? null : problem);
  }, [retryFrom, endRetry]);
  useEffect(() => {
    if (retry?.phase !== 'admitted') return;
    const timer = setTimeout(() => endRetry(retry), RETRY_SETTLE_MS);
    return () => clearTimeout(timer);
  }, [retry, endRetry]);
  useLayoutEffect(() => () => {
    const attempt = retryRef.current;
    if (attempt !== null) endRetry(attempt);
  }, [endRetry]);

  /**
   * Retries a failed panel (#425) with the explicit refresh a View gesture sends: for Last run
   * failed, of the drawn result the watch still offers; for Failed with no result offered, a
   * refresh that names none. Nothing is sent while one is in flight.
   */
  const startRetry = useCallback(() => {
    if (retryRef.current !== null) return;
    const latest = entryRef.current;
    const machine = current.current;
    const native = nativeRef.current;
    const watch = pageAttemptsRef.current;
    const { port: retryPort } = live.current;
    const props = sessionProps.current;
    if (!props.connected || !machine.connected || machine.closed || native === undefined || watch === undefined
      || !watch.isLive() || latest.kind !== 'listed' || latest.summary.state !== 'failed') return;
    // Last run failed refreshes the drawn result only while the watch still offers it; with an
    // offer not drawn yet, the panel is loading it and there is nothing to retry. The request
    // is built from the offer as it reads now, so its generation is the send's fence; the host
    // checks it again.
    const offered = watch.currentFirstPage();
    const shown = machine.plugin.drawn;
    if (offered !== null && !drawnIsOffered(shown, offered)) return;
    const failedGeneration = latest.summary.plugin?.failedGeneration;
    let request: PanelRefreshRequest;
    if (offered === null || shown === null) {
      if (failedGeneration === undefined) return;
      request = {
        hostId, nativeSession: native, space, panel: panelId, provenance: 'gesture',
        // Binds the Retry to the failure shown: the failed run's target generation, and a
        // placed panel's revision. A private handle is one target for its life and names none.
        targetGeneration: failedGeneration,
        ...(privateView ? {} : { revision: latest.summary.revision }),
      };
    } else {
      request = {
        hostId, nativeSession: native, space, panel: panelId, resultId: shown.resultId, provenance: 'gesture',
        ...(offered.targetGeneration === undefined ? {} : { targetGeneration: offered.targetGeneration }),
      };
    }
    const from = retryFingerprint(latest, props.session, native, props.connected);
    const attempt: RetryAttempt = { controller: new AbortController(), from, phase: 'sending' };
    // The answer still counts once admission has advanced the target generation: only another
    // result, failure, session or watch ends the attempt.
    const isLive = () => {
      const offer = watch.currentFirstPage();
      return retryRef.current?.controller === attempt.controller && !current.current.closed
        && sessionProps.current.connected && nativeRef.current === native && pageAttemptsRef.current === watch
        && live.current.port === retryPort && watch.isLive()
        && retryFingerprint(entryRef.current, sessionProps.current.session, nativeRef.current,
          sessionProps.current.connected) === from
        && (offered === null ? offer === null : offer !== null && offer.resultId === offered.resultId
          && drawnIsOffered(current.current.plugin.drawn, offer));
    };
    retryRef.current = attempt;
    setRetry(attempt);
    setRetryProblem(null);
    retryPort.requestPanelRefresh(request, attempt.controller.signal, isLive).then(
      ({ outcome }) => {
        if (retryRef.current !== attempt) return;
        if (outcome === 'ignored') {
          // The host has moved on from what this watch shows; its newer state is on the way.
          endRetry(attempt);
          return;
        }
        const admitted: RetryAttempt = { ...attempt, phase: 'admitted' };
        retryRef.current = admitted;
        setRetry(admitted);
      },
      (cause: unknown) => {
        if (retryRef.current !== attempt) return;
        const cancelled = attempt.controller.signal.aborted || !isLive();
        endRetry(attempt);
        if (cancelled) return;
        const message = shownError(cause instanceof Error ? cause.message : String(cause));
        setRetryProblem({ message: message || 'The host did not provide a reason.', from: attempt.from });
      },
    );
  }, [hostId, space, panelId, privateView, endRetry]);

  useEffect(() => {
    const shown = (): void => onShown.current();
    document.addEventListener('visibilitychange', shown);
    return () => document.removeEventListener('visibilitychange', shown);
  }, []);
  useEffect(() => onShown.current(), [state.connected]);

  useLayoutEffect(
    () => () => {
      dispatch({ kind: 'unmount' });
      clearTimeout(repairTimer.current);
      cancelAnimationFrame(redraw.current.frame);
      redraw.current = { due: false, drawing: false, frame: 0 };
      privateDraw.current?.abort();
      // Clearing closes an open Columns popover, which keeps a column name being typed; the flush saves it.
      tables.current?.clear();
      disposeInPlace(content.current);
      marks.reset();
      flushSave.current(true);
    },
    [dispatch],
  );

  // The revision on screen, which the records modal's Close names: never a newer one that failed to
  // draw and is only reported, so Close can't delete a revision the user never saw.
  const shownRevision = state.view.drawn;
  useEffect(() => {
    onShownRevision?.(shownRevision);
  }, [onShownRevision, shownRevision]);

  const drawn = state.plugin.drawn;
  const panelComments = useDiffComments(
    privateView ? undefined : threads, hostId, space, panelId, drawn?.announcement.subject ?? null, connected,
  );
  const comments = privateView ? privateComments : panelComments;
  const panelTexts = useTextComments(privateView ? undefined : threads, hostId, space, panelId, connected, isItemText);
  const textComments = privateView ? privateTexts : threads === undefined ? undefined : panelTexts;
  const page = useRef<HTMLDivElement>(null);
  const pageScroller = useRef<HTMLElement | null>(null);
  // Another record's texts are other ones, though they may say the same under the same IDs.
  const subjectId = drawn?.announcement.subject?.id;
  const viewTexts = useMemo(() => new ViewTexts(), [subjectId]);
  const texts = useSyncExternalStore(viewTexts.subscribe, viewTexts.current);
  const textsDrawing = useMemo(() => {
    const subject = drawn?.announcement.subject;
    if (texts.length === 0 || subject === undefined || drawn?.view == null || page.current === null) return null;
    const { descriptor, result } = drawn.view.content;
    return new TextsDrawing(page.current, viewTexts, texts, subject, coverageOf(descriptor.recordType, result.records[0]));
  }, [drawn, texts, viewTexts]);
  const placedTexts = usePlacedComments(textComments, textsDrawing);
  useLayoutEffect(() => {
    // A popup's tab scrolls around the panel, which scrolls itself in a tile.
    pageScroller.current = section.current?.closest<HTMLElement>('.detail-modal-body') ?? section.current;
  }, []);
  const listed = state.plugin.listed?.summary.plugin?.announcement ?? null;
  const statePages = state.plugin.pages;
  const pages = useMemo(
    () => laterPagesOf({
      drawn, announcement: listed, pages: pagesOf({ pages: statePages }), session: state.session, connected: state.connected,
    }),
    [drawn, listed, statePages, state.session, state.connected],
  );
  const base = drawn?.resultId;
  const tail = pages?.tail;
  const cursor = pages?.control === 'more' ? pages.offer : null;
  const sentinel = useMemo((): PageSentinelBinding | undefined => {
    if (pageAttempts === undefined || nativeSession === undefined || base === undefined
      || tail === undefined || cursor === null) return undefined;
    const expected = { base, tail, cursor };
    return {
      onAppear() {
        const state = current.current;
        if (state.closed || !state.connected || state.session !== session || state.plugin.drawn !== drawn
          || nativeRef.current !== nativeSession || pageAttemptsRef.current !== pageAttempts
          || !pageAttempts.canAuto(expected)) return;
        dispatch({ kind: 'loadMore', expected });
      },
    };
  }, [base, tail, cursor, drawn, session, nativeSession, pageAttempts, dispatch]);
  const armed = base !== undefined && tail !== undefined && cursor !== null
    && pageAttempts?.canAuto({ base, tail, cursor }) === true ? sentinel : undefined;

  const described = dataView(state, entry, panelId, nowMs, pages);
  const retrying = retry !== null && described.retryable;
  // A refusal stays beside the failure it was for, until the panel changes or Retry is pressed again.
  const view = retryProblem === null || !described.retryable ? described
    : { ...described, lines: [...described.lines, { text: `Couldn't retry: ${retryProblem.message}`, alert: true }] };
  const { sourceApproval } = view;
  const reviewSources = sourceApproval === null || onReviewSources === undefined ? null
    : (invoker: HTMLButtonElement) => onReviewSources(sourceApproval, invoker);
  const shown = drawn?.view;
  // Retry goes when a read works again. Had it the focus, the Local changes bar takes it.
  const lostRetry = useRef<Element | null>(null);
  const retryButton = useCallback((node: HTMLButtonElement | null) => {
    if (node === null) return;
    const panel = node.closest('.data-panel');
    return () => {
      if (document.activeElement === node) lostRetry.current = panel;
    };
  }, []);
  useLayoutEffect(() => {
    const panel = lostRetry.current;
    if (panel === null) return;
    lostRetry.current = null;
    const bar = panel.querySelector<HTMLElement>('.changes-refresh') ?? panel.querySelector<HTMLElement>('.changes-base');
    bar?.focus();
  });
  rowKeys.current = pages?.keys ?? [];
  // Whether a table or list returning to a row may still have it arrive.
  const arriving = !connected || !state.connected || (drawn !== null && drawn.session !== session)
    || pages?.waiting === true;
  pendingRows.current = arriving ? 'arriving' : pages?.more === true || pages?.missing === true ? 'more' : null;
  if (sites.current !== null) sites.current.pending = pendingRows.current;
  const host = statusHost.current;
  shownSlot.current = host.shown;
  const onTable = view.content && shownSlot.current;
  // A Local changes panel says what it compares in a line of its own. A daemon that doesn't know
  // the panel has no base to change.
  const saveSetting = port.saveSetting?.bind(port);
  const changesBar = !privateView && entry.kind === 'listed' && entry.summary.plugin?.reference === CHANGES_REFERENCE
    && view.state !== 'missing-plugin' && saveSetting !== undefined;
  // Unknown while the host is away or the settings are being read, and what is drawn then stays.
  const plugin = entry.kind === 'listed' ? entry.summary.plugin : null;
  const worktree = changesBar ? plugin?.worktree ?? null : null;
  const { listWorktrees, countWorktree, chooseWorktree } = port;
  // A request is about the worktree in view. Before anything of the chosen one is, the host tells
  // whether it knows that one.
  const about = drawn !== null ? drawn.announcement.changes?.worktree ?? null : plugin?.worktree ?? null;
  const threadStore = privateView ? undefined : threads?.store;
  useEffect(() => {
    threadStore?.looksAt({ hostId, path: space }, panelId, about);
  }, [threadStore, hostId, space, panelId, about]);
  const chosenReviews = !changesBar ? ''
    : settings === null || settings.state === 'loading' ? null : String(settings.values.get(REVIEWS_SETTING) ?? '');
  const compared = view.content ? drawn?.announcement.changes : undefined;
  // Only the automatic base surely holds nothing of the pull request. The setting is remembered
  // while it is unknown, and a result drawn when it turned automatic may still be a named base's.
  const baseSetting = settings === null || settings.state === 'loading' ? null
    : String(settings.values.get(CHANGES_BASE_SETTING) ?? '');
  const [lastBase, setLastBase] = useState<{ value: string | null; outdated: DecimalU64 | undefined }>(
    { value: null, outdated: undefined });
  if (baseSetting !== null && lastBase.value !== baseSetting) {
    const fromNamed = baseSetting === '' && lastBase.value !== null;
    setLastBase({ value: baseSetting, outdated: fromNamed ? drawn?.resultId : undefined });
  }
  const automatic = lastBase.value === '' && (lastBase.outdated === undefined || lastBase.outdated !== drawn?.resultId);
  const branch = useBranchReviews(port, hostId, space, reviews?.announced ?? null, connected, chosenReviews, {
    worktree, drawnWorktree: compared === undefined ? undefined : compared.worktree ?? null,
    branch: compared?.branch,
    listedBranch: (listed?.changes?.worktree ?? null) === worktree ? listed?.changes?.branch : undefined,
    prefix: compared?.prefix ?? '',
    // The automatic base is `HEAD` where there is nothing else to compare with.
    strict: !automatic || compared?.base === 'HEAD',
  });
  // Whether a file that isn't among those drawn is known not to have changed.
  const everyFile = pages?.more !== true && pages?.missing !== true && pages?.truncated !== true
    && drawn?.view?.content.result.page?.truncated !== true;
  const join = useMemo(() => branch.join?.(everyFile), [branch.join, everyFile]);
  // The daemon left files out for their number or size: the bar says so, in files.
  const firstFiles = changesBar && view.content && pages?.truncated === true && !pages.more ? pages.loaded : null;
  const summaryTitle = [
    view.word, view.detail, retrying ? `· ${RETRYING_COPY}` : view.pending ? `· ${PENDING_COPY}` : null,
    view.streamNotice === null ? null : `· ${view.streamNotice}`,
  ].filter((part) => part !== null).join(' ');
  const toolbarStatus: ToolbarStatus | null = view.word === null ? null : {
    glyph: view.glyph, word: view.word, leads: view.word === NOT_LIVE, detail: view.detail, pending: view.pending,
    loaded: firstFiles === null ? view.showing?.count ?? null : null,
    retrying,
    notice: view.streamNotice,
  };
  // The routine paging notes fold into the table's count or the bar; every other notice stays a line.
  const showing = onTable || firstFiles !== null ? view.showing : null;
  const notices = showing === null ? view.notices : view.notices.filter((notice) => !showing.notes.includes(notice));
  useLayoutEffect(() => {
    host.show(toolbarStatus);
    // A table drawn in this commit: move the status before the frame is painted.
    if (host.shown !== shownSlot.current) slotsChanged();
    // The native table is laid out here, in the commit that shows it. A View lays out its own.
    tables.current?.settle();
  });
  // What the panel's tables keep is for the panel and the kind it was drawn with (SPEC.md, Refresh
  // in place). A committed draw of another kind, through its View or the default renderer, or of no
  // kind drops it: a kindless plugin result, or a static revision when the panel's body turned
  // static. A fetch or draw that isn't committed yet keeps it.
  const committedKind = drawn !== null ? (drawn.kind?.hash ?? null) : state.view.drawn !== null ? null : undefined;
  useEffect(() => {
    if (privateView || committedKind === undefined) return;
    forgetPanelView(hostId, space, panelId, committedKind);
  }, [hostId, space, panelId, committedKind, privateView]);
  const removed = entry.kind === 'missing';
  useEffect(() => {
    if (!removed || privateView) return;
    forgetPanelView(hostId, space, panelId);
    keepTypedBase(hostId, space, panelId, null);
  }, [hostId, space, panelId, removed, privateView]);
  let viewActions: KindViewActions | undefined;
  if (drawn !== null && shown != null && view.content) {
    const identity: ViewDrawIdentity = {
      hostId, space, panelId, session: drawn.session, resultId: drawn.resultId,
      kindHash: shown.kind.hash, drawToken: shown.token,
    };
    const declared = shown.kind.definition.selection;
    const setter = declared !== null && typeof declared === 'object' && !Array.isArray(declared)
      && 'sets' in declared && 'value' in declared
      && typeof declared.sets === 'string' && STATE_KEY.test(declared.sets) && typeof declared.value === 'string'
      ? { key: declared.sets, pointer: declared.value } : undefined;
    const isShown = () => !current.current.closed && current.current.plugin.drawn === drawn;
    const sessionIsLive = () => {
      const props = sessionProps.current;
      const machine = current.current;
      return isShown() && props.connected && machine.connected
        && props.session === drawn.session && machine.session === drawn.session;
    };
    const matchesScope = (selection: DataPanelProps['viewSelection']) => selection !== undefined
      && selection.scope.hostId === hostId && selection.scope.space === space && selection.scope.session === drawn.session;
    const scope = drawScopes.current.get(shown);
    const sourceActivation = relatedDetail?.sourceActivation;
    const detailKind = scope?.summary?.plugin?.kind;
    const relatedOfferIsLive = () => {
      const latest = entryRef.current;
      const offer = scope?.watch.currentFirstPage();
      const intake = sessionProps.current.relatedDetail;
      return scope !== undefined && intake !== undefined && intake.sourceActivation === sourceActivation
        && sessionIsLive() && scope.watch.isLive() && nativeRef.current === scope.nativeSession
        && live.current.port === scope.port && pageAttemptsRef.current?.currentFirstPage === scope.watch.currentFirstPage
        && latest.kind === 'listed' && latest.summary.revision === scope.summary?.revision
        && latest.summary.state !== 'removed' && latest.summary.state !== 'untrusted'
        && latest.summary.plugin?.kind?.id === detailKind?.id && latest.summary.plugin?.kind?.hash === shown.kind.hash
        && offer?.mark === 'current' && offer.resultId === drawn.resultId
        && offer.descriptorHash === drawn.announcement.descriptorHash && offer.generation === drawn.announcement.generation
        && offer.targetGeneration === drawn.announcement.targetGeneration;
    };
    const relatedRef: KindViewActions['relatedRef'] =
      relatedDetail !== undefined && privateView === (sourceActivation !== undefined)
      && (detailKind?.id === 'combine/issue-detail' || detailKind?.id === 'combine/pr-detail')
      && detailKind.hash === shown.kind.hash && !view.greyed && relatedOfferIsLive()
      ? ({ locator, element, via }) => {
          const current = () => relatedOfferIsLive() && viewElementIsLive(element);
          if (!current()) return;
          setRelatedProblem(null);
          const refuse = (message: string) => {
            if (current()) setRelatedProblem({ message: shownError(message) || 'This link is no longer available.', isLive: current });
          };
          const targetGeneration = drawn.announcement.targetGeneration;
          const result = sessionProps.current.relatedDetail?.request({
            ...identity, reason: 'related', refuse,
            detail: {
              source: {
                sourcePanel: panelId, firstResultId: drawn.resultId,
                ...(targetGeneration === undefined ? {} : { targetGeneration }),
                related: { ...locator, ...(sourceActivation === undefined ? {} : { sourceActivation }) },
              },
              element, via, current,
            },
          });
          if (result === 'refused') refuse('This link is no longer available.');
        }
      : undefined;
    function refresh(trigger: ViewTrigger): Promise<void | 'admitted' | 'ignored'> | undefined {
      if (scope === undefined || drawn === null) return;
      const base = drawn;
      const { nativeSession, watch, port } = scope;
      const provenance = isViewGesture(trigger) ? 'gesture' : 'automatic';
      const automatic = provenance === 'automatic';
      const offer = () => {
        // Promotion from a partial list enables paging, but keeps the same watch's offer reader.
        if (!sessionIsLive() || pageAttemptsRef.current?.currentFirstPage !== watch.currentFirstPage
          || nativeRef.current !== nativeSession || live.current.port !== port) return null;
        // The accepted list can change while React still shows this draw.
        const latest = watch.currentFirstPage();
        const committed = base.announcement;
        if (latest === null || latest.resultId !== base.resultId
          || latest.generation !== committed.generation || latest.descriptorHash !== committed.descriptorHash
          || latest.recordType !== committed.recordType) return null;
        // An automatic callback belongs to this draw's generation. Only a fresh gesture may
        // use an updated generation for the same producing result.
        if (automatic && latest.targetGeneration !== committed.targetGeneration) return null;
        return latest;
      };
      retireDrawRequests();
      const allowed = offer();
      if (allowed === null) return;
      const acceptedGeneration = allowed.targetGeneration;
      const targetGeneration = acceptedGeneration ?? base.announcement.targetGeneration;
      if (automatic && [...drawRequests.current].some((request) => request.automatic)) return;

      const request: PanelRefreshRequest = {
        hostId, nativeSession, space, panel: panelId, resultId: base.resultId, provenance,
        ...(targetGeneration === undefined ? {} : { targetGeneration }),
      };
      const controller = new AbortController();
      const pending: DrawRequest = {
        controller, automatic,
        isLive() {
          const currentOffer = offer();
          return currentOffer !== null && currentOffer.targetGeneration === acceptedGeneration;
        },
      };
      drawRequests.current.add(pending);
      return port.requestPanelRefresh(request, controller.signal, () => {
        if (pending.isLive()) return true;
        controller.abort();
        return false;
      })
        .then(
          ({ outcome }) => outcome,
          (cause: unknown) => {
            // A newer draw or a lost host called it off, which is no refusal to report.
            if (controller.signal.aborted || !pending.isLive()) return;
            throw cause;
          },
        )
        .finally(() => { drawRequests.current.delete(pending); });
    }
    const reoffer = state.plugin.emitReoffer?.draw === shown ? state.plugin.emitReoffer : undefined;
    const emitScope = reoffer === undefined ? scope : reofferScopes.current.get(reoffer);
    const fill = emitScope?.summary?.plugin?.kind;
    // A private modal View has no emit route: its port leaves `emitPanelEvent` out.
    const pluginEmit = !privateView && emitScope !== undefined && isViewEmitKind(fill, shown) && !pages?.missing
      && !pages?.waiting ? emitForDraw(reoffer ?? drawn, emitScope) : undefined;

    function emitForDraw(base: DrawnResult | ViewEmitReoffer, scope: DrawScope) {
      const { nativeSession, watch, port, summary } = scope;
      if (port.emitPanelEvent === undefined) return undefined;
      const emitPanelEvent = port.emitPanelEvent.bind(port);
      const resultId = pages?.tail ?? base.resultId;
      const offeredPages = pages === null ? [] : statePages?.announced ?? [];
      const heldPages = pages === null ? [] : statePages?.held ?? [];
      const targetGeneration = base.announcement.targetGeneration;
      const isLive = () => {
        if (!sessionIsLive() || nativeRef.current !== nativeSession || live.current.port !== port
          || pageAttemptsRef.current?.currentFirstPage !== watch.currentFirstPage) return false;
        const entry = entryRef.current;
        if (entry.kind !== 'listed' || entry.summary.revision !== summary?.revision
          || entry.summary.state === 'untrusted' || entry.summary.state === 'removed'
          || entry.summary.plugin?.kind?.id !== fill?.id || entry.summary.plugin?.kind?.hash !== fill?.hash) return false;
        const machine = current.current;
        if (machine.plugin.emitReoffer !== reoffer) return false;
        const held = machine.plugin.pages?.held;
        return heldPages.every((page) => held?.includes(page) === true)
          && matchesViewEmitOffer(base, offeredPages, watch.currentFirstPage(), machine.session);
      };
      return async (topic: string, payloadJson: string): Promise<void> => {
        retireDrawRequests();
        if (!isLive()) return;
        setEmitProblem(null);
        const controller = new AbortController();
        const pending: DrawRequest = { controller, isLive };
        drawRequests.current.add(pending);
        try {
          await emitPanelEvent({
            hostId, nativeSession, space, panel: panelId, resultId, topic, payloadJson,
            ...(targetGeneration === undefined ? {} : { targetGeneration }),
          }, controller.signal, isLive);
        } catch (cause) {
          if (controller.signal.aborted || !isLive()) return;
          const message = shownError(cause instanceof Error ? cause.message : String(cause));
          setEmitProblem({ message: message || 'The host did not provide a reason.', isLive });
        } finally {
          drawRequests.current.delete(pending);
        }
      };
    }
    const readSession: KindViewActions['readSession'] = () => {
      if (!sessionIsLive()) return null;
      const props = sessionProps.current;
      const intake = props.viewSelection;
      return {
        selection: !privateView && setter !== undefined && intake !== undefined && matchesScope(intake) ? {
          key: setter.key,
          pointer: setter.pointer,
          intake(value, row) {
            if (!sessionIsLive()) return 'refused';
            let detail: DetailGesture | undefined;
            const watch = pageAttemptsRef.current;
            const pageState = current.current.plugin.pages;
            const offer = watch?.currentFirstPage();
            const index = row === undefined ? -1 : Number(row.at.slice(1));
            const origin = pages?.origins[index] ?? (pages === null && index >= 0 && index < shown.content.result.records.length
              ? { firstResultId: drawn.resultId, rowResultId: drawn.resultId, rowIndex: index } : undefined);
            if (row !== undefined && watch !== undefined && offer != null && offer.resultId === drawn.resultId
              && offer.generation === drawn.announcement.generation && offer.descriptorHash === drawn.announcement.descriptorHash
              && offer.mark === 'current') {
              if (origin !== undefined && index >= 0 && index < (pages?.records.length ?? shown.content.result.records.length)) {
                detail = {
                  source: { ...origin, sourcePanel: panelId,
                    ...(offer.targetGeneration === undefined ? {} : { targetGeneration: offer.targetGeneration }) },
                  element: row.element,
                  via: row.via,
                  current() {
                    const latest = watch.currentFirstPage();
                    return sessionIsLive() && row.element.isConnected && pageAttemptsRef.current?.currentFirstPage === watch.currentFirstPage
                      && current.current.plugin.pages?.held === pageState?.held
                      && latest?.resultId === offer.resultId && latest.generation === offer.generation
                      && latest.targetGeneration === offer.targetGeneration && latest.descriptorHash === offer.descriptorHash
                      && latest.mark === 'current'
                      && (latest.laterPages ?? []).join() === (offer.laterPages ?? []).join();
                  },
                };
              }
            }
            return intake.requestSelection({ ...identity, key: setter.key, value, reason: 'gesture',
              applicable: sessionIsLive,
              ...(origin === undefined ? {} : { chosenIn: { panel: panelId, resultId: origin.rowResultId, row: origin.rowIndex } }),
              ...(detail === undefined ? {} : { detail }) });
          },
        } : undefined,
        setState: privateView ? undefined : (key, value, trigger) => {
          if (!sessionIsLive()) return;
          viewState.current.set(key, value);
          return props.onViewStateChange?.({ key, value, trigger });
        },
        refresh,
        pluginEmit,
      };
    };
    viewActions = {
      isShown,
      readSession,
      relatedRef,
      detailRows: viewSelection?.detailRows,
      selection: !privateView && setter !== undefined && matchesScope(viewSelection) && connected && state.connected
          && session === drawn.session && state.session === drawn.session ? {
        pointer: setter.pointer,
        held: viewSelection?.held?.get(setter.key),
        resent: viewSelection?.resent?.has(setter.key) === true,
        canClear: () => readSession()?.selection !== undefined,
      } : undefined,
    };
  }
  const shownActions = viewActions;
  // An empty log says nothing by itself, and an Events panel starts as one.
  const noEvents = view.content && drawn?.announcement.records === 0 && isEvents(entry);
  const toTerminal = (event: ReactMouseEvent | ReactKeyboardEvent): void => {
    const terminal = eventTerminalAt(event.target, listedNow.current);
    if (terminal === null || terminals === undefined) return;
    event.preventDefault();
    // Else the tile takes the press as one for itself, after the terminal's tile got the focus.
    event.stopPropagation();
    if (event.detail > 1) return;
    terminals.open(terminal);
  };
  const onNameKey = (event: ReactKeyboardEvent): void => {
    if (event.ctrlKey || event.metaKey || event.altKey || event.shiftKey) return;
    if (event.key === 'Enter') {
      if (!event.repeat) toTerminal(event);
    } else if ((event.key === 'ArrowUp' || event.key === 'ArrowDown') && content.current !== null
      && moveEventName(content.current, event.key === 'ArrowUp' ? -1 : 1)) event.preventDefault();
  };
  const rendering = state.plugin.rendering;
  // Child readiness runs before our layout sync. Do not commit a candidate for the previous
  // announcement or session, even if its last asset settled in this very render.
  const preparing = connected && entry.kind === 'listed' && entry.summary.state !== 'untrusted' &&
    rendering?.drawn.session === session && entry.summary.plugin?.announcement?.resultId === rendering.resultId
    ? rendering.preparing
    : undefined;
  const views = [shown, preparing].flatMap((draw) => draw == null ? [] : [draw]);
  // Folds, viewed marks and the place read belong to the worktree the files were read in.
  const scopeOf = (draw: KindDraw): string => {
    const { changes, subject } = (draw === shown ? drawn : rendering?.drawn)?.announcement ?? {};
    return changes?.worktree === undefined ? '' : `${WORKTREE_SITES}${subject?.id ?? changes.worktree}/`;
  };
  if (sites.current !== null && shown != null) sites.current.scope = scopeOf(shown);
  const sitesOf = (draw: KindDraw): ViewSites => {
    const { hash, definition } = draw.kind;
    const scope = scopeOf(draw);
    const id = scope + hash;
    let kept = viewSites.current.get(id);
    if (kept === undefined) {
      const own = popupSites !== undefined && fillsPanel(definition.view) ? sites.current?.site(hash, scope) : undefined;
      const diff = own === undefined ? undefined : popupSites?.diff(own);
      kept = {
        site: (path) => (path === '' && diff !== undefined ? diff : sites.current?.site(hash, scope + path)),
        opened: popupSites?.opened,
        pending: () => pendingRows.current,
        keyAt: (at) => rowKeys.current[Number(at.slice(1))] ?? null,
        focused: new Map(),
        status: host,
      };
      viewSites.current.set(id, kept);
    }
    return kept;
  };
  for (const id of viewSites.current.keys()) {
    if (!views.some((draw) => scopeOf(draw) + draw.kind.hash === id)) viewSites.current.delete(id);
  }
  const lines = view.content && emitProblem?.isLive() === true
    ? [...view.lines, { text: `Couldn't emit the event: ${emitProblem.message}`, alert: true }] : view.lines;
  const sheetRecords = pages?.records ?? shown?.content.result.records;
  const sheetKeys = pages?.keys;
  const sheetType = shown?.content.descriptor.recordType;
  const inSheet = useMemo(
    () => sheetRecords === undefined || sheetType === undefined || !view.content ? null
      : { recordType: sheetType, records: sheetRecords, keys: sheetKeys },
    [sheetRecords, sheetKeys, sheetType, view.content],
  );
  return (
    <>
    <section ref={section} className="data-panel" data-panel-id={panelId} data-view-state={view.state} tabIndex={privateView ? undefined : -1}
      data-fill={view.content && shown != null && fillsPanel(shown.kind.definition.view) ? 'true' : undefined}>
      {changesBar && (
        <ChangesBar
          hostId={hostId}
          space={space}
          panelId={panelId}
          resultId={drawn?.resultId ?? null}
          loadFailed={state.plugin.failed !== null}
          connected={connected}
          settings={settings}
          changes={view.content ? drawn?.announcement.changes ?? null : null}
          firstFiles={firstFiles}
          save={(value, expected) => saveSetting(hostId, space, CHANGES_BASE_SETTING, value, expected)}
          refresh={shownActions === undefined || view.retryable ? null
            : async () => await shownActions.readSession()?.refresh?.({ kind: 'click' }) === 'admitted'}
          reviews={reviews === undefined ? undefined : {
            chosen: chosenReviews ?? branch.reference ?? '',
            types: reviewTypes(reviews.plugins),
            state: branch.state,
            save: (value, expected) => saveSetting(hostId, space, REVIEWS_SETTING, value, expected),
            approve: onReviewApprove === undefined || branch.panel === null ? undefined : () => onReviewApprove(branch.panel!),
            open: (url) => void (openUrlPort ?? INERT_OPEN_URL).openUrl(url),
          }}
          worktrees={listWorktrees === undefined || countWorktree === undefined || chooseWorktree === undefined ? undefined : {
            shown: worktree, name: worktreeName(plugin), residents, now,
            list: () => listWorktrees.call(port, hostId, space),
            count: (path, files) => countWorktree.call(port, hostId, space, panelId, path, files),
            choose: (path) => chooseWorktree.call(port, hostId, space, panelId, path),
          }}
        />
      )}
      {view.word !== null && !onTable && (
        <p className="data-panel-header">
          <StateGlyph shape={view.glyph} />
          {/* The word, the age and the pending note share one line, cut with `…` when it is too
              narrow: a longer or shorter age, or the note, never wraps the header, so its height
              never changes and the content never moves. */}
          <span className="data-panel-summary" title={summaryTitle}>
            <span className="data-panel-word">{view.word}</span>
            {view.detail !== null && <span className="data-panel-detail">{view.detail}</span>}
            {/* Always there, so a refresh changes only its text; empty, it takes no room. A polite
                status, so it is announced without taking the focus. */}
            <span className="data-panel-pending" role="status">
              {(retrying || view.pending) && (
                <>
                  <span aria-hidden="true">· </span>
                  {retrying ? RETRYING_COPY : PENDING_COPY}
                </>
              )}
            </span>
            {/* No live region: a stream can change it every second. */}
            {view.streamNotice !== null && (
              <span className="data-panel-notice" data-testid="stream-notice">
                <span aria-hidden="true">· </span>
                {view.streamNotice}
              </span>
            )}
          </span>
          {view.reviewable && (
            <button
              type="button"
              className="data-panel-review"
              disabled={!connected || (privateView ? onReviewPrivateApprove === undefined : onReviewApprove === undefined)}
              onClick={(event) => {
                if (privateView) onReviewPrivateApprove?.(event.currentTarget);
                else onReviewApprove?.(panelId);
              }}
            >
              Review and approve
            </button>
          )}
        </p>
      )}
      {lines.map((line, index) => (
        <p
          key={index}
          className={line.alert ? 'data-panel-error' : 'data-panel-status'}
          role={line.alert ? 'alert' : 'status'}
        >
          <MarkedTextView text={line.text} />
        </p>
      ))}
      {(view.retryable || reviewSources !== null) && (
        <p className="data-panel-actions">
          {/* Stays in place and focusable while a Retry is in flight, so a keyboard press never
              loses the focus; it only refuses to send another. Nothing ever focuses it. */}
          {view.retryable && (
            <button
              ref={retryButton}
              type="button"
              className="data-panel-retry"
              aria-disabled={retrying || !connected || nativeSession === undefined || pageAttempts === undefined
                ? 'true' : undefined}
              onClick={startRetry}
            >
              Retry
            </button>
          )}
          {reviewSources !== null && (
            <button type="button" data-testid="review-sources" onClick={(event) => reviewSources(event.currentTarget)}>
              Review sources
            </button>
          )}
        </p>
      )}
      {notices.map((notice) => (
        <p key={notice} className="data-panel-status" role="status">
          {notice}
        </p>
      ))}
      {noEvents && (
        <p className="data-panel-status">{waitingFor(entry.kind === 'listed' ? entry.summary.plugin?.topics : undefined)}</p>
      )}
      {view.content && !view.greyed && relatedProblem?.isLive() === true && (
        <p className="data-panel-status" role="status" data-testid="related-ref-refusal">
          {relatedProblem.message}
        </p>
      )}
      <div className="data-panel-page" ref={page} data-comments={placedTexts !== undefined && textsDrawing !== null ? '' : undefined}>
      {views.map((draw) => (
        <KindResultView
          comments={draw === shown && view.content ? comments : undefined}
          texts={draw === shown && view.content && textComments !== undefined ? viewTexts : undefined}
          join={join}
          key={draw.token}
          draw={draw}
          preparing={draw === preparing}
          visible={draw === shown && view.content}
          greyed={draw === shown && view.greyed}
          openUrlPort={openUrlPort ?? INERT_OPEN_URL}
          onPrepared={prepared}
          actions={draw === shown ? viewActions : undefined}
          records={draw === shown ? pages?.records : undefined}
          paging={draw === shown && pages?.control != null && (view.state === 'current' || view.state === 'stale')
            ? { state: pages.control, onLoadMore: loadMore, sentinel: view.content ? armed : undefined } : undefined}
          sites={sitesOf(draw)}
          marks={draw === shown && view.content ? marks : undefined}
        />
      ))}
      {placedTexts !== undefined && textsDrawing !== null
        && <PanelComments drawing={textsDrawing} scroller={pageScroller} comments={placedTexts} />}
      </div>
      <div
        className={shown == null ? 'data-panel-content' : undefined}
        ref={content}
        onClick={toTerminal}
        onKeyDown={onNameKey}
        onFocus={(event) => {
          if (eventTerminalAt(event.target, listedNow.current) !== null) linkEventNames(event.currentTarget, listedNow.current);
        }}
        hidden={shown != null || !view.content}
        data-greyed={shown == null && view.greyed ? 'true' : undefined}
      />
    </section>
    <RecordSheet panel={section} view={inSheet} plain={shown == null && view.content ? content : null} nowMs={nowMs} openUrlPort={openUrlPort ?? INERT_OPEN_URL} />
    </>
  );
}
