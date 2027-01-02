import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore } from 'react';
import {
  type ClientSpaceState,
  type ClientState,
  defaultClientState,
  type LayoutTiles,
  emptySpaceState,
  isCollapsed,
  newestLastSpace,
  panelViewOf,
  prunePanelViews,
  restoreSpaceState,
  spaceOrderOf,
  storedSpaceState,
  withCollapsed,
  withBoundedPanelView,
  withPanelView,
  withSpaceOrder,
  withSelection,
} from '../model/clientState';
import { dictGet, dictWith, emptyDict } from '../model/dict';
import { type DecimalU64, type HostId, type TermId, decimalU64FromBigInt } from '../model/ids';
import { type SpaceKey, sameSpace, spaceKeyId } from '../model/space';
import type {
  AboutPort,
  ClientStatePort,
  DetailActivation,
  HostsPort,
  LayoutPort,
  OpenUrlPort,
  SetupPort,
  PanelPort,
  PromptPort,
  QuitPort,
  PluginManagementPort,
  SpaceManagementPort,
  SpawnPort,
  TerminalActionPort,
  AppUrlPort,
  AgentTestPort,
  WebPagePort,
} from '../ipc/port';
import type { TerminalPort } from '../ipc/terminalPort';
import { DEFAULT_LOOK } from '../model/look';
import { pageTheme } from '../model/pageTheme';
import type { JsonObject } from '../model/records';
import { PANEL_VIEW_KEY } from '../model/panelView';
import { TABLE_VIEW_KEY } from '../model/tableView';
import { FocusRequest } from '../panels/focusRequest';
import type { RelatedRefChange, ViewSelectionChange } from '../panels/DataPanel';
import { fenceTerminalRefocus } from '../panels/terminalController';
import { TerminalLookContext } from '../panels/terminalLookContext';
import { keepFileChanges } from '../panels/fileBase';
import { keepMarkdownPlaces } from '../panels/markdownReader';
import { keepPanelViews } from '../panels/panelViewMemory';
import type { XtermAdapterFactory } from '../renderers/terminal/adapter';
import { terminalKey } from '../model/agent';
import { type HostView, type HostsSnapshot, type SpaceView, type TerminalSummary, isConnected, isLive, isRemoved } from '../model/hosts';
import {
  type LayoutSnapshot,
  type LayoutTab,
  type SplitDirection,
  MAX_LAYOUT_TABS,
  allTiles,
  layoutTiles,
  shownPanel,
  tabOfTile,
  tileHolding,
} from '../model/layout';
import {
  type LastShownTab,
  cleanTabName,
  closingLoses,
  focusedTileOf,
  layoutTabLabel,
  panelHolder,
  panelsInSight,
  resolveShownTab,
  settleShownTab,
  tabPanels,
  withArrivals,
  withFocusedTile,
  withShownKept,
  withShownTab,
} from '../model/layoutTabs';
import { type LayoutTabMarks, NO_TAB_MARKS, markedTabs, nextTabMarks, withoutTabMarks } from '../model/layoutTabMarks';
import { type LastAgents, currentLastAgent, noteFocusedTerminal, shownTerminal } from '../model/lastAgent';
import { isUnfinished, panelOfName } from '../model/panelThreads';
import { type DetailScope, type DetailView, type PanelSummary, closedPanelLabel, panelEntry, tabLabel } from '../model/panels';
import { findViewRows, focusGivenBack, focusViewRowsControl, restoreViewRow, viewElementIsLive, viewRowSite } from '../renderers/view/viewEvents';
import type { SelectionValue } from '../renderers/view/viewInteraction';
import { type TerminalFocusTarget, spaceFocusTarget } from '../model/terminalFocus';
import {
  type DescribeOption, ALREADY_OPEN, UNPINNABLE, describeOption, existingTerminalRows, pinTarget, trackerOption, webOption,
} from '../model/tileChooser';
import { waitingRows } from '../model/tracker';
import {
  type ActionSession,
  type SubscriptionTarget,
  type TerminalActionKind,
  actionSessionOf,
  sameSession,
  sessionKey,
} from '../model/terminalActions';
import type { PluginPreview, PluginTarget } from '../model/pluginManagement';
import { guideUrl, RELEASES_URL } from '../model/setup';
import {
  ManagementFailure, type ManagedSpace, type ManagementTarget, managementTarget, managementTargetIsCurrent, ANOTHER_SPACE, herdrIdsOf, nameTarget, spaceEnd, standsForAnother,
} from '../model/spaceManagement';
import {
  ACTIVE_TERMINAL_TAB,
  TRACKER_TAB,
  WEB_TAB,
  type TerminalTabsContext,
  isTerminalTab,
  parseTerminalTabId,
  terminalTabEntry,
  terminalTabId,
  terminalTabLabel,
} from '../model/terminalTabs';
import {
  type DragSource,
  type DropTarget,
  currentSource,
  hasMoveTarget,
  moveKind,
  moveTargets,
} from '../model/tileDrop';
import { AddTerminalMenu } from './AddTerminalMenu';
import type { ApprovalNames } from './ApprovalSummary';
import { ApproveSheet } from './ApproveSheet';
import { busyKey, busyPanelsOf } from './busyPanels';
import { type CloseOpener, type CloseQuestion, questionStillMatches } from './closeQuestion';
import { CommandPalette } from './CommandPalette';
import { ConfirmClosePanel } from './ConfirmClosePanel';
import { draftOf } from '../model/panelThreads';
import { useThreadEntry } from '../panels/RequestThread';
import { showActiveRecord } from '../panels/RecordSheet';
import { LeftComments } from './DetailComments';
import { useDetailComments } from './useDetailComments';
import { type Asked, QuitQuestion } from './QuitQuestion';
import { usePanelThreads, unsentComments } from './usePanelThreads';
import { ConfirmEndTerminal } from './ConfirmEndTerminal';
import { DetailModal } from './DetailModal';
import {
  type ActionableTerminal,
  type EndQuestion,
  endQuestionStillMatches,
  listedTerminal,
  recoveryEndQuestion,
} from './endQuestion';
import { addButtonOf, giveFocusTo } from './dialogFocus';
import { MovePicker } from './MovePicker';
import { OFFLINE_TITLE, offlineReason } from './offlineLayout';
import { type PalettePanels, sessionName } from './paletteEntries';
import { AboutDialog } from './AboutDialog';
import { LicenseNotice } from './LicenseNotice';
import { Notices } from './Notices';
import { FilePicker } from './FilePicker';
import { PanelPicker } from './PanelPicker';
import { SettingsDialog } from './SettingsDialog';
import { TileChooser } from './TileChooser';
import { RecordsModal } from './RecordsModal';
import {
  type ClosedWithTab,
  type FirstSeen,
  emptyClosedWithTab,
  noteFirstSeen,
  noteLayoutTabs,
  recordsModalQueue,
} from './recordsModalQueue';
import { orderToStore } from './order';
import { sortSpaces } from './order';
import { type RailActions, type RailRow, railRowId, sameRow } from './RailMenu';
import type { RenameEnd } from './RenameField';
import { isListedAs } from '../model/rowNames';
import { type HostRail, SpaceRail } from './SpaceRail';
import { TrackerPopup } from './TrackerPopup';
import { useItemPresses } from './trackerPresses';
import { TRACKER_RAIL_STATE, TrackerSection, showWaiting } from './TrackerSection';
import { type Press, type Presses, useCurrentPress } from './currentPress';
import type { IntentOutcome } from '../model/layoutQueue';
import { drawnByPage } from '../model/webPanel';
import { usePanelPress } from './usePanelPress';
import { TRACKER_TILE_STATE, TrackerTile } from './TrackerTile';
import { useWebPages } from './useWebPages';
import { WebTile } from './WebTile';
import {
  type Closing, type ManagementMode, type RecoveryEnd, type RecoveryPreview, type SpaceGone, type SpaceNotice,
  DependentEndList, END_FIRST, SpaceManagement, SpaceManagementNotice, useShellRecovery,
} from './SpaceManagement';
import { Plugins, type PluginsOpening } from './Plugins';
import { READ_ONLY_TITLE, type TerminalFocus, TileTree } from './TileTree';
import type { ActiveTerminals } from './TerminalList';
import { useSpaceLayout } from './useSpaceLayout';
import { type ArmedDetail, type ArmedRelatedDetail, useSpaceSelection } from './useSpaceSelection';
import { ConfirmCloseTab } from './ConfirmCloseTab';
import { LayoutTabs, SHOWN_TAB_ID, TAB_PANEL_ID, layoutTabElement, showsTabs } from './LayoutTabs';
import { useGlobalShortcut } from './useGlobalShortcut';
import { type LookController, staticLookController } from './lookController';
import { useAbout } from './useAbout';
import { SetUpMac } from './SetUpMac';
import { useSetup } from './useSetup';
import { useAgentStatus } from './useAgentStatus';
import { useAutoOpenTerminal } from './useAutoOpenTerminal';
import { useHostsSnapshot } from './useHostsSnapshot';
import { usePinWhenListed } from './usePinWhenListed';
import { usePopupPlacements } from './usePopupPlacements';
import { useTrackerAnswers } from './useTrackerAnswers';
import { useTrackerPopup } from './useTrackerPopup';
import { TestWindow } from './TestWindow';
import { useAgentTests } from './useAgentTests';
import { useTrackerView } from './useTrackerView';
import './shell.css';

interface AppProps {
  port: HostsPort;
  clientStatePort: ClientStatePort;
  layoutPort: LayoutPort;
  spawnPort?: SpawnPort;
  spaceManagementPort?: SpaceManagementPort;
  pluginManagementPort?: PluginManagementPort;
  panelPort?: PanelPort;
  terminalActionPort?: TerminalActionPort;
  promptPort?: PromptPort;
  openUrlPort?: OpenUrlPort;
  quitPort?: QuitPort;
  /** Without it there is no About Combine and no notice of the license. */
  aboutPort?: AboutPort;
  /** Without it the app can't set up the Mac it runs on. */
  setupPort?: SetupPort;
  /** Without it the app can't show web pages. */
  webPagePort?: WebPagePort;
  /** Without it no agent's test can be watched. */
  agentTestPort?: AgentTestPort;
  appUrlPort?: AppUrlPort;
  terminalPort: TerminalPort;
  createAdapter?: XtermAdapterFactory;
  newTileId?: () => string;
  now?: () => number;
  /** The look the shell and every terminal draw with; a fixed default look when absent. */
  lookController?: LookController;
}

type ClientStates = ReadonlyMap<HostId, ClientState>;

const DEFAULT_LOOK_CONTROLLER = staticLookController(DEFAULT_LOOK);
const NO_LAYOUT: LayoutTiles = new Map();
const NO_TABS = emptyDict<string>();

function errorText(cause: unknown): string {
  return cause instanceof Error ? cause.message : String(cause);
}

function findHostName(snapshot: HostsSnapshot | null, hostId: HostId): string {
  return (snapshot?.hosts ?? []).find((host) => host.hostId === hostId)?.name ?? hostId;
}

/**
 * The subscription `target` names, as `space`'s live list has it now, with what to call it; null
 * when the list no longer has one.
 */
function listedSubscription(
  snapshot: HostsSnapshot | null,
  space: SpaceKey,
  target: SubscriptionTarget,
): { name: string; session: ActionSession } | null {
  if (typeof target === 'string') {
    const listed = listedTerminal(snapshot, space, target);
    if (listed === null || listed.terminal.subscribed === null) return null;
    return { name: listed.terminal.name, session: listed.session };
  }
  for (const host of snapshot?.hosts ?? []) {
    const session = actionSessionOf(host);
    if (session === null) continue;
    for (const listed of host.spaces) {
      if (!sameSpace(listed.key, space)) continue;
      const found = listed.sessions.find((candidate) => candidate.id === target.session);
      if (found !== undefined) return { name: sessionName(found), session };
    }
  }
  return null;
}

/** The host's connection number, which goes up with each new connection; null when it isn't listed. */
function hostConnectionNumber(snapshot: HostsSnapshot | null, hostId: HostId): DecimalU64 | null {
  return (snapshot?.hosts ?? []).find((host) => host.hostId === hostId)?.connectionNumber ?? null;
}

/**
 * A close question, and whether the Enter that asked for it may still be held: the palette's Enter,
 * or Enter on a focused ×. A pointer click, or a click with no key down, holds nothing.
 */
type ConfirmClose = CloseQuestion & { keyHeld: boolean };

/** An end question, with the same hold on the key that asked for it. */
type ConfirmEnd = EndQuestion & {
  keyHeld: boolean;
  recovery?: RecoveryEnd & { preview: RecoveryPreview; watchSession: number; selection: number };
};

interface ManagementView {
  id: number;
  mode: ManagementMode;
  host: HostId | null;
  opener: HTMLElement | null;
  /** The question about one space of the rail, in place of the list. */
  closing?: Closing | undefined;
}

/** A closed space whose finished terminals still keep its row in the rail. */
interface Leaving {
  space: SpaceKey;
  expected: ActionSession;
  /** Those that ended with it: they go once they are listed as finished. */
  ended: ReadonlySet<TermId>;
  /** All that may go: those, and what had finished as the user said so. */
  listed: ReadonlySet<TermId>;
  sent: Set<TermId>;
  /** Where the view goes once the row is gone, the nearest first. */
  neighbours: readonly SpaceKey[];
}
const LEAVING_MS = 15_000;
const NOT_SENT = 'Its host has not sent its terminals yet';
const RECONNECTED = 'Its host has reconnected';

/** What herdr has on a host, or why that isn't known. */
type HerdrRead = { target: ManagementTarget; spaces: readonly ManagedSpace[] } | string;

interface Settled {
  read: HerdrRead;
  target: ReturnType<typeof nameTarget>;
  /** The name the space was given before, when not all of it may have got that. */
  given: string | null;
}

interface EditedRow extends RailRow {
  /** The session it was asked on. */
  session: ActionSession | null;
  /** The herdr spaces that a space's row named then, and once the host has answered, the one it is for. */
  herdr: readonly string[];
  /** What herdr had for a space's row then. Null for a terminal's. */
  settled: Promise<Settled> | null;
  /** As in `settled`, and undefined until then. */
  given: string | null | undefined;
}
const untoldKey = (session: ActionSession, herdr: string): string => JSON.stringify([sessionKey(session), herdr]);

/** What a menu of the rail asked for in a space that was not in view: done once the host watches it. */
type RailRequest = { space: SpaceKey } & (
  | { kind: 'add-terminal' }
  | { kind: 'take-input'; terminal: TermId }
  | { kind: 'rename'; terminal: TermId; session: ActionSession }
  | { kind: 'stop-events'; terminal: TermId; session: ActionSession }
  | { kind: 'action'; terminal: TerminalSummary; action: TerminalActionKind; opener: CloseOpener; session: ActionSession }
);

interface PluginsView {
  id: number;
  host: HostId | null;
  review: PluginsOpening | null;
  /** Where the focus goes on close; null leaves it to the detail the screen was opened from. */
  returnTo(): HTMLElement | null;
}

interface PendingSelection {
  space: SpaceKey;
  terminalId: TermId | null;
  selectedAtMs: DecimalU64;
}

/**
 * A user action's request for the keyboard focus (#295), made in the selected space: for a terminal
 * picked from a tile's dropdown, that terminal in that tile; for a space clicked in the rail, the
 * terminal its focused tile shows, decided once its layout is drawn (`target` is null until then).
 */
interface FocusIntent {
  space: string;
  target: TerminalFocusTarget | null;
  request: FocusRequest;
  /**
   * A pinned tab's pick waits for its own re-pin to be applied, and the tile chooser's pick of an
   * existing terminal for its pin; no panel gets it until then.
   */
  awaitingRepin: boolean;
  /** The layout session and the host's connection number it was made in: a new one of either ends it. */
  layoutSession: number;
  connection: DecimalU64 | null;
}

type DetailOrigin = {
  space: SpaceKey;
  watch(): boolean;
  panel: string;
} & ({
  kind: 'row';
  kindHash: string;
  collection: string;
  value: SelectionValue;
} | { kind: 'related'; element: HTMLElement });

interface DetailShowing {
  route: number;
  owner: DetailActivation;
  scope: DetailScope;
  origin: DetailOrigin;
  views: readonly DetailView[];
  claimed: boolean;
}

/**
 * How the layout tab is switched, which decides what takes the focus. `choose`, a click on its label
 * or Enter or Space there: the label, then its focused tile's terminal, as a click on a space.
 * `palette`: never a terminal; the palette puts the focus back itself, and the label takes it only if
 * that is nowhere. `step`: the label, then the terminal only if this viewer owns it or nobody does.
 * `none`: the focus stays where it is.
 */
type LayoutSwitch = 'choose' | 'step' | 'palette' | 'hold' | 'none';

/**
 * The focus a tab's label takes once the next layout is drawn: `choose` as a click on it, `label`
 * the label alone, `if-nowhere` only when nothing has the focus.
 */
interface TabFocus {
  space: string;
  tab: string;
  how: 'choose' | 'label' | 'if-nowhere';
}

function sameIds(a: readonly string[], b: readonly string[]): boolean {
  return a.length === b.length && a.every((id) => b.includes(id));
}

/** The close question of a layout tab, about the panels it held when asked. */
interface CloseTabQuestion {
  space: SpaceKey;
  tab: string;
  holds: readonly string[];
  keyHeld: boolean;
}

const subscribeToNoThreads = (): (() => void) => () => undefined;

/** Stands for a removed panel in the modal that keeps its text. */
const goneStub = (id: string): PanelSummary => ({
  id, title: panelOfName(id), renderer: 'records', revision: '1' as DecimalU64, state: 'removed', error: null, createdBy: null,
  lifetime: 'scratch',
});

function focusIsNowhere(): boolean {
  return document.activeElement === null || document.activeElement === document.body;
}

/** What a focus intent is checked against, as `focusStateOf` builds it. */
interface FocusState {
  selectedId: string | null;
  hostConnected: boolean;
  /** The layout is offline: the shown one is the last kept through a drop, or none is live. */
  offline: boolean;
  layoutSession: number;
  connection: DecimalU64 | null;
  /** The tiles of the shown layout tab; null while there is no layout. */
  tiles: LayoutTiles | null;
  /** The terminal a tile shows in front, null when it shows none, undefined when that can't be told. */
  shown: (tile: string) => TermId | null | undefined;
}

/** What `focusStateOf` reads: the rendered values at a render, the newest accepted ones at a claim. */
interface FocusInputs {
  selected: SpaceKey | null;
  snapshot: HostsSnapshot | null;
  states: ClientStates;
  unsettled: ReadonlyMap<string, TermId>;
  layout: LayoutSnapshot | null;
  offline: boolean;
  /** The layout tabs the daemon's changes were last judged against (see `withArrivals`). */
  before: { space: string; tabs: LayoutTab[] } | null;
  layoutSession: number;
  /** The layout tab the selected space showed last. */
  lastShown: LastShownTab | null;
  presses: Presses;
}

/** The space's stored state as it stands once the daemon's change of `before` into `next` is judged. */
function judgedState(
  stored: ClientSpaceState | undefined, space: SpaceKey, before: FocusInputs['before'], next: LayoutSnapshot, presses: Presses,
): ClientSpaceState | undefined {
  const id = spaceKeyId(space);
  if (before === null || before.space !== id) return stored;
  return withArrivals(stored ?? emptySpaceState(space.path), before.tabs, next.tabs, presses.holdsBack(id));
}

/**
 * The one builder of a focus state, from either the rendered values or the newest accepted ones,
 * so the render, the effect and a panel's claim judge a request by the same rule. A tile shows what
 * the app would draw there: its stored tab, unless the daemon has since put a panel in front of it
 * (`withArrivals`).
 */
function focusStateOf(inputs: FocusInputs): FocusState {
  const { selected, snapshot, states, unsettled, layout, offline, before, layoutSession, lastShown, presses } = inputs;
  const selectedId = selected === null ? null : spaceKeyId(selected);
  const host = selected === null ? undefined : snapshot?.hosts.find((candidate) => candidate.hostId === selected.hostId);
  const spaceState = selected === null ? undefined : storedSpaceState(states.get(selected.hostId), selected.path);
  const tab = layout === null ? null : resolveShownTab(layout.tabs, spaceState?.shownTab, lastShown);
  const tiles = tab === null ? null : layoutTiles(tab.root);
  let shown: FocusState['shown'] = () => undefined;
  if (selected !== null && selectedId !== null && layout !== null && tab !== null && tiles !== null) {
    const space = host?.spaces.find((candidate) => candidate.key.path === selected.path);
    const stored = states.get(selected.hostId);
    const activeTerminal = space === undefined ? null : spaceActiveTerminal(stored, space, unsettled.get(selectedId));
    const ctx = terminalTabsOf(snapshot, selected, activeTerminal);
    const terminalIds = new Set<string>(space?.terminals.map((terminal) => terminal.id) ?? []);
    const { activeTabs } = restoreSpaceState(
      judgedState(spaceState, selected, before, layout, presses),
      tiles,
      terminalIds,
    );
    if (ctx !== null) shown = (tile) => shownTerminal(tab.root, tile, activeTabs, ctx)?.id ?? null;
  }
  return {
    selectedId,
    hostConnected: host !== undefined && isConnected(host),
    offline,
    layoutSession,
    connection: host?.connectionNumber ?? null,
    tiles,
    shown,
  };
}

/**
 * Whether a focus intent still stands (#295): its space is selected on a connected host whose
 * layout isn't offline, in the layout session and host connection it was made in; its tile, if it
 * has one yet, is in the layout; and, once eligible, that tile shows its terminal in front. The one
 * rule for every site: a render that knows the intent is stale hands no panel its request, the
 * effect then ends it, and a panel claiming it checks it against the newest accepted events.
 */
function focusIntentStands(intent: FocusIntent, state: FocusState): boolean {
  if (intent.space !== state.selectedId || !state.hostConnected || state.offline) return false;
  if (intent.layoutSession !== state.layoutSession || intent.connection !== state.connection) return false;
  const { target } = intent;
  if (target === null || state.tiles === null) return true;
  if (!state.tiles.has(target.tile)) return false;
  // A pinned tab's pick still shows the old pin until its re-pin is applied.
  if (intent.awaitingRepin) return true;
  const shown = state.shown(target.tile);
  return shown === undefined || shown === target.terminal;
}

/** A space's active terminal: one selected before its host's state loaded, else the stored one it lists. */
function spaceActiveTerminal(stored: ClientState | undefined, space: SpaceView, local: TermId | undefined): TermId | null {
  if (local !== undefined) return local;
  const terminalIds = new Set<string>(space.terminals.map((terminal) => terminal.id));
  return restoreSpaceState(storedSpaceState(stored, space.key.path), NO_LAYOUT, terminalIds).activeTerminal;
}

/** What the selected space's terminal tabs resolve against; null when its host isn't listed. */
function terminalTabsOf(
  snapshot: HostsSnapshot | null,
  selected: SpaceKey,
  activeTerminal: TermId | null,
): TerminalTabsContext | null {
  const hostView = snapshot?.hosts.find((candidate) => candidate.hostId === selected.hostId);
  if (hostView === undefined) return null;
  const terminals = new Map<TermId, TerminalSummary>();
  for (const hostSpace of hostView.spaces) {
    for (const terminal of hostSpace.terminals) terminals.set(terminal.id, terminal);
  }
  const spaceTerminals =
    hostView.spaces.find((candidate) => candidate.key.path === selected.path)?.terminals ?? [];
  return {
    hostId: selected.hostId,
    hostName: hostView.name,
    backend: hostView.backend ?? null,
    terminals,
    spaceTerminals,
    activeTerminal,
  };
}

/** A table view save made before its host's client state loaded. */
interface PendingTableView {
  path: string;
  panel: string;
  value: JsonObject | null;
}

const pendingTableKey = (path: string, panel: string): string => JSON.stringify([path, panel]);

/** A change to a host's rail choices: its stored space order, whether it is collapsed, or both. */
interface RailChange {
  spaceOrder?: readonly string[];
  collapsed?: boolean;
}

/**
 * Rail choices made before their host's client state loaded; the newest of each kind wins. A move
 * is held as the order the rail showed after it, and whether that list was live: the stored order
 * isn't known yet, so what to keep of it is decided when it loads.
 */
interface PendingRail {
  move?: { shown: readonly string[]; authoritative: boolean };
  collapsed?: boolean;
}

const NO_HOSTS: readonly HostView[] = [];

export function App({
  port,
  clientStatePort,
  layoutPort,
  spawnPort,
  spaceManagementPort,
  pluginManagementPort,
  panelPort,
  terminalActionPort,
  promptPort,
  openUrlPort,
  quitPort,
  aboutPort,
  setupPort,
  webPagePort,
  agentTestPort,
  appUrlPort,
  terminalPort,
  createAdapter,
  newTileId,
  now = Date.now,
  lookController = DEFAULT_LOOK_CONTROLLER,
}: AppProps) {
  const { snapshot, error, currentSnapshot: currentHosts } = useHostsSnapshot(port);
  const popupPlacements = usePopupPlacements(clientStatePort);
  const agentTests = useAgentTests(agentTestPort);
  const [managementView, setManagementView] = useState<ManagementView | null>(null);
  const managementViewRef = useRef<ManagementView | null>(null);
  const managementTrigger = useRef<HTMLButtonElement>(null);
  const returnManagementFocus = useRef<HTMLElement | null>(null);
  const nextManagementId = useRef(0);
  const [spaceNotices, setSpaceNotices] = useState<{ id: number; notice: SpaceNotice }[]>([]);
  /** The notices the open management view has drawn at the top, where they are in sight. */
  const noticesInView = useRef<ReadonlySet<number>>(new Set());
  useLayoutEffect(() => {
    const top = spaceNotices[0];
    if (managementView !== null && top !== undefined) noticesInView.current = new Set([...noticesInView.current, top.id]);
  }, [managementView, spaceNotices]);
  const shellRecovery = useShellRecovery();
  const checkingRecovery = useRef<ConfirmEnd | null>(null);
  useLayoutEffect(() => {
    if (snapshot !== null) spaceManagementPort?.hostsChanged(snapshot);
  }, [snapshot, spaceManagementPort]);
  useLayoutEffect(() => {
    if (managementView !== null) return;
    const opener = returnManagementFocus.current;
    returnManagementFocus.current = null;
    if (opener !== null) (opener.isConnected ? opener : managementTrigger.current)?.focus();
  }, [managementView]);
  const [pluginsView, setPluginsView] = useState<PluginsView | null>(null);
  const pluginsViewRef = useRef<PluginsView | null>(null);
  const pluginsTrigger = useRef<HTMLButtonElement>(null);
  const returnPluginsFocus = useRef<PluginsView['returnTo'] | null>(null);
  useLayoutEffect(() => {
    if (snapshot !== null) pluginManagementPort?.hostsChanged(snapshot);
  }, [snapshot, pluginManagementPort]);
  useLayoutEffect(() => {
    if (pluginsView !== null) return;
    const returnTo = returnPluginsFocus.current;
    returnPluginsFocus.current = null;
    returnTo?.()?.focus();
  }, [pluginsView]);
  const look = useSyncExternalStore(lookController.subscribe, lookController.getLook);
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [aboutOpen, setAboutOpen] = useState(false);
  const [setupOpen, setSetupOpen] = useState(false);
  const shell = useRef<HTMLDivElement>(null);
  const [detail, setDetail] = useState<DetailShowing | null>(null);
  const [relatedNotice, setRelatedNotice] = useState<{ message: string; current(): boolean } | null>(null);
  const pendingDetail = useRef<ArmedDetail | null>(null);
  const activeDetail = useRef<DetailActivation | null>(null);
  const relatedSources = useRef(new WeakSet<DetailActivation>());
  const overlaysBlockDetail = useRef(false);
  const detailSerial = useRef(0);
  const nextDetailRoute = useRef(0);
  const enterFence = useRef(false);
  const canvasAtPointer = useRef(false);
  const canvasAtGesture = useRef(false);
  const returnDetail = useRef<{ origin: DetailOrigin; serial: number } | null>(null);
  const [selected, setSelected] = useState<SpaceKey | null>(null);
  const [allSpaces, setAllSpaces] = useState(false);
  const [states, setStates] = useState<ClientStates>(new Map());
  const [unsettled, setUnsettled] = useState<ReadonlyMap<string, TermId>>(new Map());
  // Mirrors of `selected` and `unsettled`, written as they are set, before React renders them.
  const selectedRef = useRef<SpaceKey | null>(null);
  const unsettledRef = useRef<ReadonlyMap<string, TermId>>(new Map());
  const chooseSpace = useCallback((space: SpaceKey | null) => {
    selectedRef.current = space;
    setSelected(space);
  }, []);
  const updateUnsettled = useCallback(
    (change: (current: ReadonlyMap<string, TermId>) => ReadonlyMap<string, TermId>) => {
      unsettledRef.current = change(unsettledRef.current);
      setUnsettled(unsettledRef.current);
    },
    [],
  );
  const [writeErrors, setWriteErrors] = useState<ReadonlyMap<HostId, string>>(new Map());
  const [panelActionError, setPanelActionError] = useState<string | null>(null);
  const [busyActions, setBusyActions] = useState<ReadonlySet<string>>(new Set());
  const [confirmClose, setConfirmClose] = useState<ConfirmClose | null>(null);
  const [confirmEnd, setConfirmEnd] = useState<ConfirmEnd | null>(null);
  // The panel picker or the file picker: one at a time, on the same terms.
  const [picker, setPicker] = useState<{
    kind: 'panel' | 'file';
    space: SpaceKey;
    tile: string;
    keyHeld: boolean;
    awaitingSplit: boolean;
    opener: Element | null;
    /** The panel type a tile's button asked for: it is made at once, or asked its parameters. */
    type?: string | undefined;
  } | null>(null);
  const [chooser, setChooser] = useState<{ space: SpaceKey; tile: string; keyHeld: boolean; awaitingSplit: boolean } | null>(null);
  // Per space, the terminal of the last tile that gained the focus while showing an agent. In memory only.
  const [lastAgents, setLastAgents] = useState<LastAgents>(new Map());
  const threads = usePanelThreads(panelPort, snapshot, lastAgents);
  const [trackerTile, setTrackerTile] = useState(TRACKER_TILE_STATE);
  const [trackerRail, setTrackerRail] = useState(TRACKER_RAIL_STATE);
  const windowPages = useWebPages(webPagePort, appUrlPort);
  const webPages = windowPages?.pages;
  useEffect(() => {
    webPagePort?.theme(pageTheme(look)).catch((cause: unknown) => console.error('web pages were not told the theme', cause));
  }, [webPagePort, look]);
  // Per space, the page its Web tab shows. In memory only.
  const [webChosen, setWebChosen] = useState<ReadonlyMap<string, string>>(new Map());
  const hasTracker = terminalActionPort !== undefined && openUrlPort !== undefined;
  const detailComments = useDetailComments(promptPort, threads);
  /** How many questions and dialogs the Web tile has open. */
  const [webModals, setWebModals] = useState(0);
  const onWebModal = useCallback((open: boolean) => setWebModals((count) => count + (open ? 1 : -1)), []);
  const [quitAsked, setQuitAsked] = useState<Asked | null>(null);
  // A tile gained the focus by a click or the keyboard; `n` makes a repeat on the same tile a new gesture.
  const [focusGesture, setFocusGesture] = useState<{ tile: string; n: number } | null>(null);
  const [approveTarget, setApproveTarget] = useState<{ space: SpaceKey; panel: string } | null>(null);
  const [busyTerminals, setBusyTerminals] = useState<ReadonlySet<string>>(new Set());
  const [focusIntent, setFocusIntent] = useState<FocusIntent | null>(null);
  const [movePicker, setMovePicker] = useState<{ space: SpaceKey; source: DragSource; keyHeld: boolean } | null>(null);
  // The tile a picked move put its tab in, until that tile is drawn and its + can take the focus.
  const [moveFocus, setMoveFocus] = useState<{ space: string; tile: string } | null>(null);
  // The newest intent made, at once: a re-pin made in the same handler as its pick reads it.
  const focusIntentRef = useRef<FocusIntent | null>(null);
  // The focus state by the newest accepted events, rendered or not (set once the hooks it reads exist).
  const latestFocusState = useRef<() => FocusState | null>(() => null);
  const statesRef = useRef<ClientStates>(new Map());
  const snapshotRef = useRef<HostsSnapshot | null>(null);
  const requested = useRef(new Set<HostId>());
  const pending = useRef(new Map<HostId, PendingSelection[]>());
  // Table view saves made before their host's client state loaded, by host and then by space and
  // panel; the newest save for a panel wins. They are merged into the loaded state.
  const pendingTableViews = useRef(new Map<HostId, Map<string, PendingTableView>>());
  const replayTableViews = useRef<(hostId: HostId) => void>(() => undefined);
  const pendingSpaceEdits = useRef(new Map<HostId, { space: SpaceKey; change: (state: ClientSpaceState) => ClientSpaceState }[]>());
  const spaceWrites = useRef(new Map<string, {
    revision: number;
    writing: boolean;
    waiters: { revision: number; resolve: () => void; reject: (cause: unknown) => void }[];
  }>());
  const loadingStates = useRef(new Set<HostId>());
  const drainSpaceWrites = useRef(new Map<string, () => void>());
  // Rail choices (a space order, a collapse) made before their host's client state loaded. They are
  // shown at once and applied to the loaded state when it arrives.
  const pendingRail = useRef<ReadonlyMap<HostId, PendingRail>>(new Map());
  const [pendingRailShown, setPendingRailShown] = useState<ReadonlyMap<HostId, PendingRail>>(new Map());
  const mounted = useRef(false);
  const restored = useRef(false);
  // The layout tab each space showed last, which resolves the one to show when none is stored.
  const lastShownTabs = useRef(new Map<string, LastShownTab>());
  // The layout tab drawn last, to tell a tab that was closed under the user from a switch.
  const drawnTab = useRef<{ space: string; session: number; tab: string; label: string } | null>(null);
  // State, not a ref: a reply can follow the layout that holds the change, with nothing else to draw.
  const [pendingTabFocus, setPendingTabFocus] = useState<TabFocus | null>(null);
  // The tabs this window asked each space to close and hasn't seen gone: their going is no news to
  // it. By space, since every space may have a `main`.
  const closedHere = useRef(new Map<string, Set<string>>());
  const closedWithTab = useRef(new Map<string, ClosedWithTab>());
  const [renamingTab, setRenamingTab] = useState<{ space: string; tab: string } | null>(null);
  // The tab whose new name is sent and unanswered.
  const [sentName, setSentName] = useState<{ space: string; tab: string } | null>(null);
  const [closingTab, setClosingTab] = useState<CloseTabQuestion | null>(null);
  const [tabNotice, setTabNotice] = useState<{ space: string; text: string } | null>(null);
  // Each space's arrivals in hidden tabs: the ref is read as layouts come, the state is drawn.
  const tabMarksRef = useRef(new Map<string, LayoutTabMarks>());
  const [tabMarks, setTabMarks] = useState<ReadonlyMap<string, LayoutTabMarks>>(new Map());
  const [announcement, setAnnouncement] = useState<{ space: string; text: string } | null>(null);
  // The spaces with a tab move sent and unanswered: a second would be planned on the old order.
  const movingTab = useRef(new Set<string>());
  // By space, the panel the records modal last showed.
  const modalHeld = useRef(new Map<string, PanelSummary>());
  // When each space's scratch records panel first waited for the modal, so the newest opens first.
  const firstSeen = useRef(new Map<string, FirstSeen>());
  // Each time a panel starts waiting for the records modal it gets a new number, keyed by
  // `<space>/<panel>`, which it keeps until it leaves the list or is removed. A failure is shown only
  // on the showing it came from, so a panel removed and made again under the same ID starts clean
  // and a late reply for the old one is dropped. A panel that only stops waiting for a moment keeps
  // its number: a failed pin turns the panel persistent and then back to scratch.
  const modalShowings = useRef(new Map<string, number>());
  const nextShowing = useRef(0);
  const previousRoot = useRef<{ space: string; tabs: LayoutTab[] } | null>(null);
  const selectedIdRef = useRef<string | null>(null);
  const busyTerminalsRef = useRef<ReadonlySet<string>>(new Set());
  const lastAgentsRef = useRef<LastAgents>(lastAgents);
  // Whether the chooser or a picker is shown: focus entering a tile then is the dialog handing it
  // back, not the user choosing an agent.
  const dialogShown = useRef(false);
  // Whether Enter is down now. A question asked for by a key (not the pointer) while Enter is down
  // was opened by that Enter, which may still be held.
  const enterDown = useRef(false);

  const competeWithDetail = useCallback(() => {
    detailSerial.current++;
    pendingDetail.current?.cancel();
    setRelatedNotice(null);
  }, []);

  snapshotRef.current = snapshot;
  lastAgentsRef.current = lastAgents;

  useEffect(() => {
    function onKeyDown(event: KeyboardEvent) {
      if (event.key === 'Enter') enterDown.current = true;
      if (event.key === 'Enter' && event.repeat && (enterFence.current || activeDetail.current !== null)) {
        event.preventDefault();
        event.stopImmediatePropagation();
        return;
      }
      if (event.key === 'Enter' && !event.repeat) enterFence.current = activeDetail.current !== null;
      canvasAtGesture.current = focusIntentRef.current?.request.pending === true;
      competeWithDetail();
    }
    function onKeyUp(event: KeyboardEvent) {
      if (event.key === 'Enter') {
        enterDown.current = false;
        enterFence.current = false;
      } else competeWithDetail();
    }
    function onBlur() {
      enterDown.current = false;
      enterFence.current = false;
      competeWithDetail();
    }
    function onPointerDown() {
      canvasAtPointer.current = focusIntentRef.current?.request.pending === true;
      competeWithDetail();
    }
    function onClick() {
      canvasAtGesture.current = canvasAtPointer.current || focusIntentRef.current?.request.pending === true;
      canvasAtPointer.current = false;
    }
    function onFocusIn() {
      if (focusGivenBack() === null) competeWithDetail();
    }
    document.addEventListener('keydown', onKeyDown, true);
    document.addEventListener('keyup', onKeyUp, true);
    document.addEventListener('pointerdown', onPointerDown, true);
    document.addEventListener('click', onClick, true);
    document.addEventListener('focusin', onFocusIn, true);
    document.addEventListener('wheel', competeWithDetail, { capture: true, passive: true });
    window.addEventListener('blur', onBlur);
    return () => {
      document.removeEventListener('keydown', onKeyDown, true);
      document.removeEventListener('keyup', onKeyUp, true);
      document.removeEventListener('pointerdown', onPointerDown, true);
      document.removeEventListener('click', onClick, true);
      document.removeEventListener('focusin', onFocusIn, true);
      document.removeEventListener('wheel', competeWithDetail, true);
      window.removeEventListener('blur', onBlur);
    };
  }, [competeWithDetail]);

  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
      focusIntentRef.current?.request.cancel();
      pendingDetail.current?.cancel();
      activeDetail.current?.retire();
    };
  }, []);

  /** Selections made so far: a choice that may take input is only the latest one's (#311). */
  const selectionCount = useRef(0);
  /** A space or terminal chosen another way (the palette, a notice, a rail terminal row, the start-up restore) ends every earlier choice. */
  const endChoices = useCallback(() => {
    selectionCount.current += 1;
  }, []);

  // Only a user action asks for the focus, in its own handler, and a newer request replaces the
  // older one. The intent goes when its request ends: taken, lapsed or cancelled.
  // Each request is also a choice that may take input once it has completed (#311). The selection
  // count fences it: any later selection, a newer request in any tile or a space or terminal chosen
  // another way (`endChoices`), ends every earlier choice.
  const requestFocus = useCallback((
    space: SpaceKey, target: TerminalFocusTarget | null, awaitingRepin = false, takesInput = true,
  ) => {
    if (activeDetail.current !== null) return;
    competeWithDetail();
    focusIntentRef.current?.request.cancel();
    selectionCount.current += 1;
    const made = selectionCount.current;
    const latest = (): boolean => selectionCount.current === made;
    // As a panel claims it, the intent must still stand by the newest accepted events, rendered or not.
    const stands = (): boolean => {
      const intent = focusIntentRef.current;
      const state = latestFocusState.current();
      return activeDetail.current === null && intent?.request === request && state !== null && focusIntentStands(intent, state);
    };
    const request: FocusRequest = new FocusRequest(() => {
      if (focusIntentRef.current?.request === request) focusIntentRef.current = null;
      setFocusIntent((current) => (current?.request === request ? null : current));
    }, stands, latest, takesInput);
    const intent: FocusIntent = {
      space: spaceKeyId(space),
      target,
      request,
      awaitingRepin,
      layoutSession: latestFocusState.current()?.layoutSession ?? 0,
      connection: hostConnectionNumber(currentHosts(), space.hostId),
    };
    focusIntentRef.current = intent;
    setFocusIntent(intent);
  }, [competeWithDetail, currentHosts]);

  /** Changes the intent of `request`, if it is still the current one, at once and in the state. */
  const updateFocusIntent = useCallback((request: FocusRequest, change: (intent: FocusIntent) => FocusIntent) => {
    const current = focusIntentRef.current;
    if (current?.request === request) focusIntentRef.current = change(current);
    setFocusIntent((shown) => (shown?.request === request ? change(shown) : shown));
  }, []);

  const updateStates = useCallback((change: (current: ClientStates) => ClientStates) => {
    statesRef.current = change(statesRef.current);
    setStates(statesRef.current);
  }, []);

  const persist = useCallback((write: Promise<void>, hostId: HostId) => {
    write.then(
      () => {
        if (!mounted.current) return;
        setWriteErrors((current) => {
          if (!current.has(hostId)) return current;
          const next = new Map(current);
          next.delete(hostId);
          return next;
        });
      },
      (cause: unknown) => {
        if (!mounted.current) return;
        const name = findHostName(snapshotRef.current, hostId);
        setWriteErrors((current) =>
          new Map(current).set(hostId, `Cannot save client state for ${name}: ${errorText(cause)}`),
        );
      },
    );
  }, []);

  // Native replaces the whole space. Every producer patches the synchronous latest state, and
  // only this queue writes it: an older completion can never put a submitted snapshot back.
  const writeSpace = useCallback((space: SpaceKey): Promise<void> => {
    const id = spaceKeyId(space);
    let queue = spaceWrites.current.get(id);
    if (queue === undefined) {
      queue = { revision: 0, writing: false, waiters: [] };
      spaceWrites.current.set(id, queue);
    }
    const owned = queue;
    const revision = ++owned.revision;
    const completion = new Promise<void>((resolve, reject) => owned.waiters.push({ revision, resolve, reject }));
    const drain = (): void => {
      if (owned.writing || owned.waiters.length === 0 || loadingStates.current.has(space.hostId)) return;
      const host = statesRef.current.get(space.hostId);
      const state = storedSpaceState(host, space.path);
      if (host === undefined || state === undefined || host.error !== null) return;
      owned.writing = true;
      const sent = owned.revision;
      const settleWrite = (failed: boolean, cause?: unknown): void => {
        owned.writing = false;
        const done = owned.waiters.filter((waiter) => waiter.revision <= sent);
        owned.waiters = owned.waiters.filter((waiter) => waiter.revision > sent);
        for (const waiter of done) {
          if (failed) waiter.reject(cause);
          else waiter.resolve();
        }
        if (owned.revision > sent) drain();
      };
      clientStatePort.setSpaceState(space.hostId, space.path, state).then(
        () => settleWrite(false),
        (cause: unknown) => settleWrite(true, cause),
      );
    };
    drainSpaceWrites.current.set(id, drain);
    drain();
    return completion;
  }, [clientStatePort]);

  const patchSpace = useCallback(
    (space: SpaceKey, change: (state: ClientSpaceState) => ClientSpaceState): Promise<void> | null => {
      const host = statesRef.current.get(space.hostId);
      if (host === undefined) {
        const edits = pendingSpaceEdits.current.get(space.hostId) ?? [];
        edits.push({ space, change });
        pendingSpaceEdits.current.set(space.hostId, edits);
        return null;
      }
      const base = storedSpaceState(host, space.path) ?? emptySpaceState(space.path);
      const next = change(base);
      if (next === base) return null;
      updateStates((all) => new Map(all).set(space.hostId, {
        ...host, spaces: dictWith(host.spaces, space.path, next),
      }));
      return host.error === null ? writeSpace(space) : null;
    },
    [updateStates, writeSpace],
  );

  const saveSelection = useCallback((space: SpaceKey, key: string, value: string | null) => {
    const write = patchSpace(space, (state) => withSelection(state, key, value));
    if (write !== null) persist(write, space.hostId);
  }, [patchSpace, persist]);
  const tellSelection = useCallback(async ({ hostId, path }: SpaceKey, values: Readonly<Record<string, string>>, number: number) => {
    await webPagePort?.selection(hostId, path, values, number);
  }, [webPagePort]);
  const tellWatch = useCallback(() => webPages?.watch(), [webPages]);
  const selections = useSpaceSelection(panelPort, states, statesRef, saveSelection, webPagePort === undefined ? undefined : tellSelection, tellWatch);
  const { fromPage } = selections;
  useEffect(() => {
    webPages?.selectWith(fromPage);
    return () => webPages?.selectWith(null);
  }, [webPages, fromPage]);

  /** Holds a rail choice made before the host's client state has loaded, and shows it. */
  const holdRail = useCallback((hostId: HostId, change: PendingRail) => {
    const held = { ...pendingRail.current.get(hostId), ...change };
    pendingRail.current = new Map(pendingRail.current).set(hostId, held);
    setPendingRailShown(pendingRail.current);
  }, []);

  /**
   * Changes a loaded host's rail choices: its stored space order, whether it is collapsed, or both.
   * Before the host's client state has loaded a collapse is held, and shown, until it has.
   */
  const changeHostRail = useCallback(
    (hostId: HostId, change: RailChange) => {
      const current = statesRef.current.get(hostId);
      if (current === undefined) {
        if (change.collapsed !== undefined) holdRail(hostId, { collapsed: change.collapsed });
        return;
      }
      const ordered = change.spaceOrder === undefined ? current : withSpaceOrder(current, change.spaceOrder);
      const next = change.collapsed === undefined ? ordered : withCollapsed(ordered, change.collapsed);
      if (next === current) return;
      updateStates((all) => new Map(all).set(hostId, next));
      if (current.error !== null) return;
      const writes: Promise<void>[] = [];
      if (ordered !== current) writes.push(clientStatePort.setSpaceOrder(hostId, spaceOrderOf(next)));
      if (next !== ordered) writes.push(clientStatePort.setCollapsed(hostId, isCollapsed(next)));
      persist(Promise.all(writes).then(() => undefined), hostId);
    },
    [clientStatePort, holdRail, persist, updateStates],
  );

  const applySelection = useCallback(
    ({ space, terminalId, selectedAtMs }: PendingSelection) => {
      const { hostId, path } = space;
      const current = statesRef.current.get(hostId) ?? defaultClientState();
      // Selecting a space or a terminal shows it: a collapsed host expands.
      const expand = isCollapsed(current);
      updateStates((all) =>
        new Map(all).set(hostId, {
          ...withCollapsed(current, false),
          lastSpace: { spaceId: path, selectedAtMs },
          spaces: current.spaces,
        }),
      );
      const terminalWrite = terminalId === null ? null : patchSpace(space, (state) =>
        state.activeTerminal === terminalId ? state : { ...state, activeTerminal: terminalId });
      if (current.error !== null) return;
      // One outcome for all the writes, so the one that settles last can't clear another's error.
      const writes: Promise<void>[] = [];
      if (terminalWrite !== null) writes.push(terminalWrite);
      writes.push(clientStatePort.setLastSpace(hostId, path, selectedAtMs));
      if (expand) writes.push(clientStatePort.setCollapsed(hostId, false));
      persist(Promise.all(writes).then(() => undefined), hostId);
    },
    [clientStatePort, patchSpace, persist, updateStates],
  );

  const settle = useCallback(
    (hostId: HostId, loaded: ClientState) => {
      if (!mounted.current) return;
      loadingStates.current.add(hostId);
      updateStates((current) => new Map(current).set(hostId, loaded));
      const edits = pendingSpaceEdits.current.get(hostId) ?? [];
      pendingSpaceEdits.current.delete(hostId);
      for (const { space, change } of edits) {
        const write = patchSpace(space, change);
        if (write !== null) persist(write, hostId);
      }
      const replay = pending.current.get(hostId) ?? [];
      pending.current.delete(hostId);
      for (const selection of replay) applySelection(selection);
      if (replay.length > 0) {
        updateUnsettled((current) => {
          const next = new Map(current);
          for (const { space } of replay) next.delete(spaceKeyId(space));
          return next;
        });
      }
      replayTableViews.current(hostId);
      const rail = pendingRail.current.get(hostId);
      if (rail !== undefined) {
        const rest = new Map(pendingRail.current);
        rest.delete(hostId);
        pendingRail.current = rest;
        setPendingRailShown(rest);
        const { move, collapsed } = rail;
        // A held move is stored against the order just loaded: against a list that wasn't live,
        // the loaded IDs it doesn't show are kept, as for a move made after the load.
        changeHostRail(hostId, {
          ...(move === undefined ? {} : { spaceOrder: orderToStore(move.shown, spaceOrderOf(statesRef.current.get(hostId)), move.authoritative) }),
          ...(collapsed === undefined ? {} : { collapsed }),
        });
      }
      loadingStates.current.delete(hostId);
      for (const drain of drainSpaceWrites.current.values()) drain();
    },
    [applySelection, changeHostRail, patchSpace, persist, updateStates, updateUnsettled],
  );

  useEffect(() => {
    for (const host of snapshot?.hosts ?? []) {
      const { hostId } = host;
      if (hostId === null || requested.current.has(hostId)) continue;
      requested.current.add(hostId);
      clientStatePort.load(hostId).then(
        (loaded) => settle(hostId, loaded),
        (cause: unknown) => settle(hostId, defaultClientState(errorText(cause))),
      );
    }
  }, [snapshot, clientStatePort, settle]);

  useEffect(() => {
    if (restored.current || snapshot === null) return;
    const hostIds = snapshot.hosts.flatMap((host) => (host.hostId === null ? [] : [host.hostId]));
    if (!hostIds.every((hostId) => states.has(hostId))) return;
    const candidates = snapshot.hosts.flatMap((host) => {
      const hostId = host.hostId;
      const lastSpace = hostId === null ? null : (states.get(hostId)?.lastSpace ?? null);
      if (hostId === null || lastSpace === null) return [];
      const space = host.spaces.find((candidate) => candidate.key.path === lastSpace.spaceId);
      return space === undefined ? [] : [{ lastSpace, key: space.key }];
    });
    const newest = newestLastSpace(candidates);
    if (newest === null) return;
    restored.current = true;
    endChoices();
    chooseSpace(newest.key);
  }, [snapshot, states, chooseSpace, endChoices]);

  const activeTerminals = useMemo<ActiveTerminals>(() => {
    const active = new Map<string, TermId>();
    for (const host of snapshot?.hosts ?? []) {
      if (host.hostId === null) continue;
      const stored = states.get(host.hostId);
      for (const space of host.spaces) {
        const id = spaceKeyId(space.key);
        const activeTerminal = spaceActiveTerminal(stored, space, unsettled.get(id));
        if (activeTerminal !== null) active.set(id, activeTerminal);
      }
    }
    return active;
  }, [snapshot, states, unsettled]);

  // Each host's rail choices: its loaded client state, else what was chosen before it loaded.
  const rails = useMemo(() => {
    const all = new Map<HostId, HostRail>();
    for (const host of snapshot?.hosts ?? []) {
      const { hostId } = host;
      if (hostId === null) continue;
      const loaded = states.get(hostId);
      const held = pendingRailShown.get(hostId);
      all.set(
        hostId,
        loaded === undefined
          ? { spaceOrder: held?.move?.shown ?? [], collapsed: held?.collapsed ?? false }
          : { spaceOrder: spaceOrderOf(loaded), collapsed: isCollapsed(loaded) },
      );
    }
    return all;
  }, [snapshot, states, pendingRailShown]);
  const spaceOrders = useMemo(
    () => new Map([...rails].map(([hostId, rail]) => [hostId, rail.spaceOrder] as const)),
    [rails],
  );

  // A move stores every space the rail lists for the host, in the new order. The IDs of spaces it
  // doesn't list are dropped only against a live list; a list kept through a drop keeps them. Before
  // the host's client state loads, the move is held with the list's liveness and stored on load.
  const moveSpaces = useCallback(
    (hostId: HostId, order: string[]) => {
      const host = snapshotRef.current?.hosts.find((candidate) => candidate.hostId === hostId);
      if (host === undefined) return;
      const authoritative = isLive(host);
      const loaded = statesRef.current.get(hostId);
      if (loaded === undefined) {
        holdRail(hostId, { move: { shown: order, authoritative } });
        return;
      }
      changeHostRail(hostId, { spaceOrder: orderToStore(order, spaceOrderOf(loaded), authoritative) });
    },
    [changeHostRail, holdRail],
  );
  const toggleHost = useCallback(
    (hostId: HostId, collapsed: boolean) => changeHostRail(hostId, { collapsed }),
    [changeHostRail],
  );

  // The one press that may still show a panel, move the tile focus or change the layout tab.
  const { presses, version: pressVersion } = useCurrentPress();

  const recordSelection = useCallback(
    (space: SpaceKey, terminalId: TermId | null) => {
      restored.current = true;
      presses.end();
      // What lands in a space while another is shown is not judged: its tiles keep what they show now.
      const left = selectedRef.current;
      const drawn = previousRoot.current;
      if (left !== null && !sameSpace(left, space) && drawn?.space === spaceKeyId(left) && presses.holdsBack(drawn.space)) {
        changeSpaceState(left, (state) => withShownKept(state, drawn.tabs));
      }
      chooseSpace(space);
      const selection: PendingSelection = {
        space,
        terminalId,
        selectedAtMs: decimalU64FromBigInt(BigInt(Math.trunc(now()))),
      };
      const { hostId } = space;
      if (statesRef.current.has(hostId)) {
        applySelection(selection);
        return;
      }
      pending.current.set(hostId, [...(pending.current.get(hostId) ?? []), selection]);
      // The selection expands its host once the state loads; a collapse held from before it is undone.
      if (pendingRail.current.get(hostId)?.collapsed === true) changeHostRail(hostId, { collapsed: false });
      if (terminalId !== null) {
        updateUnsettled((current) => new Map(current).set(spaceKeyId(space), terminalId));
      }
    },
    [applySelection, changeHostRail, chooseSpace, now, updateUnsettled],
  );

  const selectSpace = useCallback(
    (space: SpaceKey) => recordSelection(space, null),
    [recordSelection],
  );
  const selectTerminal = useCallback(
    (space: SpaceKey, id: TermId) => recordSelection(space, id),
    [recordSelection],
  );
  // A click on a space in the rail also asks for the focus for the terminal its focused tile shows.
  const selectSpaceFromRail = useCallback(
    (space: SpaceKey) => {
      requestFocus(space, null);
      selectSpace(space);
    },
    [requestFocus, selectSpace],
  );
  const layout = useSpaceLayout(layoutPort, snapshot, selected, newTileId, panelPort, selections);

  // useSpaceLayout drops its layout on any disconnect. Rendering the tree from the last layout of the
  // selected space keeps the terminal panel mounted through a host drop, so its controller reconnects
  // and resumes instead of being stopped and re-attached. The offline layout is read-only until the
  // watch replies again.
  const lastLayout = useRef<{ space: string; snapshot: LayoutSnapshot } | null>(null);
  const selectedId = selected === null ? null : spaceKeyId(selected);
  if (layout.snapshot !== null && selectedId !== null) {
    lastLayout.current = { space: selectedId, snapshot: layout.snapshot };
  }
  const shownLayout = useMemo<LayoutSnapshot | null>(() => {
    if (layout.snapshot !== null) return layout.snapshot;
    const last = lastLayout.current;
    return last !== null && last.space === selectedId ? { ...last.snapshot, readOnly: true } : null;
  }, [layout.snapshot, selectedId]);

  /** The layout tab the space shows, by the client state as it is now. */
  const shownTabOf = useCallback(
    (space: SpaceKey, tabs: readonly LayoutTab[]): LayoutTab =>
      resolveShownTab(
        tabs,
        storedSpaceState(statesRef.current.get(space.hostId), space.path)?.shownTab,
        lastShownTabs.current.get(spaceKeyId(space)) ?? null,
      ),
    [],
  );
  const shownLayoutTab = useMemo(
    () => (shownLayout === null || selected === null ? null : shownTabOf(selected, shownLayout.tabs)),
    [shownLayout, selected, states, shownTabOf],
  );

  const restoredTiles = useMemo(() => {
    if (shownLayout === null || shownLayoutTab === null || selected === null) return null;
    const space = snapshot?.hosts
      .find((host) => host.hostId === selected.hostId)
      ?.spaces.find((candidate) => candidate.key.path === selected.path);
    const terminalIds = new Set<string>(space?.terminals.map((terminal) => terminal.id) ?? []);
    // Judged as it is drawn, not only once it is stored: the panel a tile keeps is never unmounted.
    const stored = judgedState(
      storedSpaceState(states.get(selected.hostId), selected.path), selected, previousRoot.current, shownLayout, presses,
    );
    const result = restoreSpaceState(stored, allTiles(shownLayout.tabs), terminalIds);
    return { ...result, focusedTile: focusedTileOf(stored, shownLayoutTab) };
  }, [shownLayout, shownLayoutTab, selected, snapshot, states, presses]);

  const terminalTabs = useMemo<TerminalTabsContext | null>(
    () => (selected === null ? null : terminalTabsOf(snapshot, selected, activeTerminals.get(spaceKeyId(selected)) ?? null)),
    [activeTerminals, selected, snapshot],
  );

  // The host's running terminals, whatever space they are in: another worktree is mostly outside this one's folder.
  const residents = useMemo(
    () => (snapshot?.hosts.find(({ hostId }) => hostId !== null && hostId === selected?.hostId)?.spaces ?? [])
      .flatMap(({ terminals }) => terminals.flatMap(({ name, cwd, state }) => (
        cwd === undefined || state === 'exited' ? [] : [{ name, cwd }]))),
    [selected?.hostId, snapshot],
  );

  const shownKey = useMemo(() => {
    if (shownLayoutTab === null || restoredTiles === null || selected === null || terminalTabs === null) {
      return null;
    }
    const tile = layoutTiles(shownLayoutTab.root).get(restoredTiles.focusedTile);
    if (tile === undefined) return null;
    const panel = shownPanel({ id: restoredTiles.focusedTile, ...tile }, restoredTiles.activeTabs);
    const entry = panel === null ? null : terminalTabEntry(panel, terminalTabs);
    if (entry === null || (entry.kind !== 'follow-active' && entry.kind !== 'pinned')) return null;
    return entry.terminal === null ? null : terminalKey(selected.hostId, entry.terminal.id);
  }, [shownLayoutTab, restoredTiles, selected, terminalTabs]);
  const agent = useAgentStatus(snapshot, shownKey);

  // The panels whose view state is kept: those in the layout's tiles, the listed ones, the skipped ones
  // and the closed ones. It exists only while the selected space's layout is live and its panel list is
  // authoritative (fresh, complete and error-free), so a write never prunes against a layout or list
  // that is missing, stale, loading, failed or partial.
  const viewStateKeep = useMemo(() => {
    const list = layout.panels?.list ?? null;
    if (layout.snapshot === null || selectedId === null || layout.panels?.authoritative !== true || list === null) {
      return null;
    }
    const ids = new Set<string>();
    for (const tile of allTiles(layout.snapshot.tabs).values()) {
      for (const panel of tile.panels) ids.add(panel);
    }
    for (const panel of list.panels) {
      if (panel.state !== 'removed') ids.add(panel.id);
    }

    for (const skipped of list.skipped) ids.add(skipped.panel);
    for (const closed of list.closedPanels) ids.add(closed.id);
    return { space: selectedId, ids };
  }, [layout.snapshot, layout.panels, selectedId]);
  const viewStateKeepRef = useRef(viewStateKeep);
  viewStateKeepRef.current = viewStateKeep;
  const changeSpaceState = useCallback(
    (space: SpaceKey, change: (state: ClientSpaceState) => ClientSpaceState) => {
      const write = patchSpace(space, (base) => {
        const changed = change(base);
        if (changed === base) return base;
        const keep = viewStateKeepRef.current;
        return keep !== null && keep.space === spaceKeyId(space) ? prunePanelViews(changed, keep.ids) : changed;
      });
      if (write !== null) persist(write, space.hostId);
    },
    [patchSpace, persist],
  );

  // A removed panel loses what its tables and lists kept, in memory and stored, and where its Markdown
  // was left: a panel that takes its ID must not start from it.
  useEffect(() => {
    if (viewStateKeep === null || selected === null || viewStateKeep.space !== spaceKeyId(selected)) return;
    keepPanelViews(selected.hostId, selected.path, viewStateKeep.ids);
    keepMarkdownPlaces(selected.hostId, selected.path, viewStateKeep.ids);
    keepFileChanges(selected.hostId, selected.path, viewStateKeep.ids);
    changeSpaceState(selected, (state) => Object.keys(state.viewState ?? {}).reduce(
      (next, panel) => viewStateKeep.ids.has(panel) ? next : withPanelView(next, panel, PANEL_VIEW_KEY, null),
      state,
    ));
  }, [viewStateKeep, selected, changeSpaceState]);

  const storedTable = useCallback(
    (panel: string): unknown => {
      if (selected === null) return undefined;
      const hostState = states.get(selected.hostId);
      if (hostState === undefined) {
        // While the load is pending, a table shown again starts from its queued save, so a further
        // change builds on it; a queued null is the default view. With nothing queued it is unknown.
        const queued = pendingTableViews.current.get(selected.hostId)?.get(pendingTableKey(selected.path, panel));
        return queued === undefined ? undefined : queued.value;
      }
      return panelViewOf(storedSpaceState(hostState, selected.path), panel, TABLE_VIEW_KEY) ?? null;
    },
    [selected, states],
  );

  const saveTableView = useCallback(
    (space: SpaceKey, panel: string, value: JsonObject | null) => {
      if (!statesRef.current.has(space.hostId)) {
        // The host's client state is still loading: keep the save for when it has loaded.
        const held = pendingTableViews.current.get(space.hostId) ?? new Map<string, PendingTableView>();
        held.set(pendingTableKey(space.path, panel), { path: space.path, panel, value });
        pendingTableViews.current.set(space.hostId, held);
        return;
      }
      changeSpaceState(space, (state) => withPanelView(state, panel, TABLE_VIEW_KEY, value));
    },
    [changeSpaceState],
  );
  const storedView = useCallback(
    (panel: string): unknown => {
      const hostState = selected === null ? undefined : states.get(selected.hostId);
      if (selected === null || hostState === undefined) return undefined;
      return panelViewOf(storedSpaceState(hostState, selected.path), panel, PANEL_VIEW_KEY) ?? null;
    },
    [selected, states],
  );

  // Nothing is queued before the load: a panel holds its change in memory until then.
  const savePanelView = useCallback(
    (space: SpaceKey, panel: string, value: JsonObject | null) => {
      const host = statesRef.current.get(space.hostId);
      if (host === undefined) return;
      changeSpaceState(space, (state) => withBoundedPanelView(host, space.path, state, panel, value));
    },
    [changeSpaceState],
  );

  replayTableViews.current = (hostId: HostId) => {
    const held = pendingTableViews.current.get(hostId);
    if (held === undefined) return;
    pendingTableViews.current.delete(hostId);
    const bySpace = new Map<string, PendingTableView[]>();
    for (const save of held.values()) bySpace.set(save.path, [...(bySpace.get(save.path) ?? []), save]);
    // One write per space, merged into the state just loaded.
    for (const [path, saves] of bySpace) {
      changeSpaceState({ hostId, path }, (state) =>
        saves.reduce((next, { panel, value }) => withPanelView(next, panel, TABLE_VIEW_KEY, value), state),
      );
    }
  };

  const autoOpen = useAutoOpenTerminal(snapshot, selected, states, changeSpaceState);

  const noteTileFocus = useCallback((tile: string) => {
    setFocusGesture((current) => ({ tile, n: (current?.n ?? 0) + 1 }));
  }, []);

  const noteFocusIn = useCallback(
    (tile: string) => {
      if (!dialogShown.current) noteTileFocus(tile);
    },
    [noteTileFocus],
  );

  /** Focuses a tile of `tabs`, and shows `panel` in it when given, in the tile's own layout tab. */
  const focusInLayout = useCallback(
    (space: SpaceKey, tabs: readonly LayoutTab[], tile: string, panel?: string) => {
      const last = lastShownTabs.current.get(spaceKeyId(space)) ?? null;
      changeSpaceState(space, (state) =>
        withFocusedTile(state, tabs, resolveShownTab(tabs, state.shownTab, last).id, tile, panel));
    },
    [changeSpaceState],
  );

  const focusTile = useCallback(
    (tile: string) => {
      noteTileFocus(tile);
      if (selected === null || shownLayout === null) return;
      focusInLayout(selected, shownLayout.tabs, tile);
    },
    [focusInLayout, noteTileFocus, selected, shownLayout],
  );

  const selectTab = useCallback(
    (tile: string, panel: string) => {
      if (selected === null) return;
      competeWithDetail();
      presses.retire();
      changeSpaceState(selected, (state) =>
        dictGet(state.activeTabs, tile) === panel
          ? state
          : { ...state, activeTabs: dictWith(state.activeTabs, tile, panel) },
      );
    },
    [changeSpaceState, competeWithDetail, selected],
  );

  const hostConnected =
    selected !== null &&
    snapshot?.hosts.some(
      (host) => host.hostId === selected.hostId && isConnected(host),
    ) === true;
  const offline =
    shownLayout !== null && layout.snapshot === null ? offlineReason(hostConnected, layout.error) : null;
  // Panel actions need a live layout the user may change: not an offline layout, not a read-only one.
  // The controls are disabled in both cases too; this check doesn't rely on them.
  const layoutEditable = layout.snapshot !== null && !layout.snapshot.readOnly;
  const panelList = layout.panels?.list ?? null;
  /** A panel by its own title, else its type's, for the approval sheet. */
  const approvalNames = (hostId: HostId): ApprovalNames => {
    const type = (reference: string | undefined) =>
      layout.plugins?.plugins.flatMap((plugin) => plugin.types).find((listed) => listed.reference === reference)?.title ?? null;
    return {
      host: findHostName(snapshot, hostId),
      panel: (id) => {
        const summary = panelList?.panels.find((panel) => panel.id === id);
        return summary?.title || type(summary?.plugin?.reference);
      },
      type,
      spaces: snapshot?.hosts.find((host) => host.hostId === hostId)?.spaces.map((space) => space.key.path) ?? [],
    };
  };

  // A change of the shown layout tab ends every earlier choice: none takes input or the focus
  // after it, and a popup still pending never opens.
  const endEarlierChoices = useCallback(() => {
    endChoices();
    competeWithDetail();
    focusIntentRef.current?.request.cancel();
  }, [competeWithDetail, endChoices]);
  // This Mac was removed: its space goes from the screen as its row's spaces do, for its host won't
  // reconnect. What is saved of it stays, for when this Mac is set up again.
  const leavesSpace = selected !== null && snapshot !== null && isRemoved(snapshot, selected.hostId);
  useLayoutEffect(() => {
    if (!leavesSpace) return;
    endEarlierChoices();
    lastLayout.current = null;
    chooseSpace(null);
  }, [leavesSpace, endEarlierChoices, chooseSpace]);
  const trackerPopup = useTrackerPopup(endEarlierChoices);
  const endTabChoices = useCallback(() => {
    presses.end();
    endEarlierChoices();
  }, [endEarlierChoices, presses]);

  /** The one way the selected space's layout tab is switched: by the user, or `by` their press. */
  const switchLayoutTab = useCallback(
    (tab: string, how: LayoutSwitch, by?: Press) => {
      const space = selectedRef.current;
      if (space === null || shownLayout === null) return;
      const live = layout.currentSnapshot(space);
      const tabs = live?.tabs ?? shownLayout.tabs;
      const index = tabs.findIndex((candidate) => candidate.id === tab);
      const target = tabs[index];
      if (target === undefined) return;
      const id = spaceKeyId(space);
      if (by === undefined) presses.leave(tab);
      else by.layoutTab = tab;
      endEarlierChoices();
      setTabNotice(null);
      // Noted here and not only as it is stored: offline, a reconnect may find this tab gone.
      lastShownTabs.current.set(id, { id: tab, order: tabs.map((candidate) => candidate.id) });
      drawnTab.current = live === null
        ? null
        : { space: id, session: layout.currentLayoutSession(), tab, label: layoutTabLabel(target, index) };
      changeSpaceState(space, (state) => withShownTab(state, tabs, tab));
      if (how === 'palette') setPendingTabFocus({ space: id, tab, how: 'if-nowhere' });
      setAnnouncement(null);
      if (how === 'choose' || how === 'step') {
        // WebKit doesn't focus a clicked button, and the request lapses once the focus moves on.
        layoutTabElement(tab)?.focus();
        requestFocus(space, null, false, how === 'choose');
      }
    },
    [changeSpaceState, endEarlierChoices, layout, presses, requestFocus, shownLayout],
  );

  // The shown tab was closed under the user, here or elsewhere. A change of space, a space's first
  // layout and a reconnect are no such thing: the choice a space click just made stands.
  const shownTabId = shownLayoutTab?.id ?? null;
  useEffect(() => {
    if (drawnTab.current?.space !== selectedId) {
      drawnTab.current = null;
      setTabNotice(null);
    }
    const live = layout.snapshot;
    if (live === null || selectedId === null || shownTabId === null) return;
    const index = live.tabs.findIndex((tab) => tab.id === shownTabId);
    const shown = live.tabs[index];
    if (shown === undefined) return;
    const before = drawnTab.current;
    const label = layoutTabLabel(shown, index);
    const sent = closedHere.current.get(selectedId);
    const ours = before !== null && sent?.has(before.tab) === true;
    for (const tab of sent ?? []) {
      if (!live.tabs.some((candidate) => candidate.id === tab)) sent?.delete(tab);
    }
    drawnTab.current = { space: selectedId, session: layout.layoutSession, tab: shownTabId, label };
    if (before === null || before.session !== layout.layoutSession) return;
    if (live.tabs.some((tab) => tab.id === before.tab)) return;
    endTabChoices();
    setTabNotice(ours
      ? null
      : { space: selectedId, text: `${before.label} was closed in another window or by a file change. Showing ${label}.` });
  }, [layout.snapshot, layout.layoutSession, selectedId, shownTabId, endTabChoices]);

  /** The panel the current press puts in the space: its arrival is no news to this window. */
  const placingIn = (space: string): ReadonlySet<string> => {
    const press = presses.current;
    return new Set(press !== null && press.panel !== null && spaceKeyId(press.space) === space ? [press.panel] : []);
  };
  // Notes what arrived in the hidden tabs of a live layout, and forgets the tab now shown.
  useLayoutEffect(() => {
    if (selectedId === null || shownTabId === null) return;
    const before = tabMarksRef.current.get(selectedId) ?? NO_TAB_MARKS;
    const live = layout.snapshot;
    const next = live === null
      ? withoutTabMarks(before, shownTabId)
      : nextTabMarks(before, live.tabs, layout.layoutSession, shownTabId, placingIn(selectedId));
    tabMarksRef.current.set(selectedId, next);
    setTabMarks(new Map(tabMarksRef.current));
  }, [layout.snapshot, layout.layoutSession, selectedId, shownTabId]);
  const shownTabMarks = tabMarks.get(selectedId ?? '') ?? NO_TAB_MARKS;
  const marked = useMemo(() => markedTabs(shownTabMarks, panelList), [shownTabMarks, panelList]);
  // What was said of one space is old news on the way back to it.
  useEffect(() => setAnnouncement(null), [selectedId]);
  // Says each newly marked tab once. With no panel list yet, nothing is known to be marked or not.
  const spokenMarks = useRef<{ space: string | null; tabs: ReadonlySet<string> }>({ space: null, tabs: new Set() });
  useEffect(() => {
    if (panelList === null) return;
    const before = spokenMarks.current;
    spokenMarks.current = { space: selectedId, tabs: marked };
    if (selectedId === null || before.space !== selectedId) return;
    const added = (shownLayout?.tabs ?? []).flatMap((tab, index) =>
      marked.has(tab.id) && !before.tabs.has(tab.id) ? [layoutTabLabel(tab, index)] : []);
    if (added.length > 0) {
      setAnnouncement({ space: selectedId, text: added.map((label) => `An agent added a panel to ${label}`).join('. ') });
    }
  }, [marked, panelList, selectedId, shownLayout]);

  // A rename or a close question ends, with nothing sent, once its tab or the right to change it goes.
  const editableTabs = layoutEditable && layout.snapshot !== null ? layout.snapshot.tabs : null;
  const shownRenaming =
    renamingTab !== null && renamingTab.space === selectedId && editableTabs?.some((tab) => tab.id === renamingTab.tab) === true
      ? renamingTab.tab
      : null;
  const closingIndex =
    closingTab !== null && editableTabs !== null && spaceKeyId(closingTab.space) === selectedId
      ? editableTabs.findIndex((tab) => tab.id === closingTab.tab)
      : -1;
  const closingTarget = closingIndex < 0 ? undefined : editableTabs?.[closingIndex];
  const shownTabQuestion =
    closingTab !== null && closingTarget !== undefined && (editableTabs?.length ?? 0) > 1
    && sameIds(tabPanels(closingTarget), closingTab.holds)
      ? closingTab
      : null;
  const renameDropped = renamingTab !== null && shownRenaming === null;
  const questionDropped = closingTab !== null && shownTabQuestion === null;
  useEffect(() => {
    if (renameDropped) setRenamingTab(null);
    if (questionDropped) setClosingTab(null);
  }, [renameDropped, questionDropped]);

  /** The selected space's live layout and tab, when its tabs may be changed. */
  function editableTab(tab: string): { space: SpaceKey; tabs: readonly LayoutTab[]; index: number; target: LayoutTab } | null {
    const space = selectedRef.current;
    const live = space === null ? null : layout.currentSnapshot(space);
    if (space === null || live === null || live.readOnly) return null;
    const index = live.tabs.findIndex((candidate) => candidate.id === tab);
    const target = live.tabs[index];
    return target === undefined ? null : { space, tabs: live.tabs, index, target };
  }

  function reportTabError(space: SpaceKey, doing: string, message: string | null): void {
    if (message === null || !mounted.current || selectedIdRef.current !== spaceKeyId(space)) return;
    setPanelActionError(`Couldn't ${doing}: ${message}`);
  }

  // The new tab is shown only if the user is still on the tab they added it from, and takes the
  // focus as a click on it would only if they have done nothing else since.
  function addLayoutTab(from: 'strip' | 'palette'): void {
    const space = selectedRef.current;
    const live = space === null ? null : layout.currentSnapshot(space);
    if (space === null || live === null || live.readOnly || live.tabs.length >= MAX_LAYOUT_TABS) return;
    const id = spaceKeyId(space);
    const shown = shownTabOf(space, live.tabs).id;
    const focus = document.activeElement;
    const selections = selectionCount.current;
    setPanelActionError(null);
    const added: string | null = layout.addTab({
      onApplied: () => {
        const current = layout.currentSnapshot(space);
        if (added === null || !mounted.current || selectedIdRef.current !== id || current === null) return;
        if (shownTabOf(space, current.tabs).id !== shown) return;
        const untouched = selectionCount.current === selections && (document.activeElement === focus || focusIsNowhere());
        if (from === 'palette') switchRef.current(added, 'palette');
        else {
          switchRef.current(added, 'none');
          if (untouched) setPendingTabFocus({ space: id, tab: added, how: 'choose' });
        }
      },
      onRefused: (message) => reportTabError(space, 'add a tab', message),
    });
  }

  function startRename(tab: string): void {
    const editable = editableTab(tab);
    if (editable !== null) setRenamingTab({ space: spaceKeyId(editable.space), tab });
  }

  function endRename(tab: string, text: string | null, how: 'key' | 'leave'): void {
    setRenamingTab(null);
    const editable = editableTab(tab);
    if (editable === null || renamingTab?.tab !== tab || renamingTab.space !== spaceKeyId(editable.space)) return;
    const { space, index, target } = editable;
    const id = spaceKeyId(space);
    if (how === 'key') setPendingTabFocus({ space: id, tab, how: 'label' });
    if (text === null) return;
    const name = cleanTabName(text);
    if (name === target.name) return;
    setPanelActionError(null);
    setSentName({ space: id, tab });
    const answered = (): void => setSentName((sent) => (sent?.tab === tab ? null : sent));
    layout.renameTab(tab, name, {
      onApplied: () => {
        // Taking a space's only name takes its label away with the focus it may hold.
        if (layoutTabElement(tab)?.contains(document.activeElement) === true) {
          setPendingTabFocus({ space: id, tab, how: 'label' });
        }
        answered();
      },
      onRefused: (message) => {
        if (layoutTabElement(tab)?.contains(document.activeElement) === true) {
          setPendingTabFocus({ space: id, tab, how: 'label' });
        }
        answered();
        reportTabError(space, `rename ${layoutTabLabel(target, index)}`, message);
      },
    });
  }

  function sendCloseTab(space: SpaceKey, tab: string, holds: readonly string[]): void {
    const editable = editableTab(tab);
    if (editable === null || editable.tabs.length < 2) return;
    const { tabs, index, target } = editable;
    const neighbour = tabs[index + 1] ?? tabs[index - 1];
    const id = spaceKeyId(space);
    const sent = closedHere.current.get(id) ?? new Set<string>();
    closedHere.current.set(id, sent.add(tab));
    setPanelActionError(null);
    layout.closeTab(tab, holds, {
      onApplied: () => {
        if (neighbour === undefined || !mounted.current || selectedIdRef.current !== id) return;
        // Once the closed label is gone the focus it had is nowhere, so either order ends the same.
        const inside = layoutTabElement(tab)?.parentElement?.contains(document.activeElement) === true;
        setPendingTabFocus({ space: id, tab: neighbour.id, how: inside ? 'label' : 'if-nowhere' });
      },
      onRefused: (message) => {
        sent.delete(tab);
        reportTabError(space, `close ${layoutTabLabel(target, index)}`, message);
      },
    });
  }

  function moveLayoutTab(tab: string, index: number, order: readonly string[]): void {
    const editable = editableTab(tab);
    if (editable === null || order.indexOf(tab) === index) return;
    const { space, target } = editable;
    const id = spaceKeyId(space);
    if (movingTab.current.has(id)) return;
    movingTab.current.add(id);
    const label = layoutTabLabel(target, order.indexOf(tab));
    setPanelActionError(null);
    // Cleared, so that the same sentence again is a change, which is read out.
    setAnnouncement(null);
    layout.moveTab(tab, index, order, {
      onApplied: () => {
        movingTab.current.delete(id);
        if (!mounted.current || selectedIdRef.current !== id) return;
        setAnnouncement({ space: id, text: `${label} moved to place ${index + 1} of ${order.length}` });
      },
      onRefused: (message) => {
        movingTab.current.delete(id);
        reportTabError(space, `move ${label}`, message);
      },
    });
  }

  // A tab that holds a data panel or a pinned terminal asks first.
  function closeLayoutTab(tab: string, opener: CloseOpener): void {
    const editable = editableTab(tab);
    if (editable === null || editable.tabs.length < 2) return;
    const { space, target } = editable;
    const holds = tabPanels(target);
    const loses = closingLoses(holds);
    if (loses.panels === 0 && loses.terminals === 0) sendCloseTab(space, tab, holds);
    else setClosingTab({ space, tab, holds, keyHeld: opener === 'key' && enterDown.current });
  }

  const switchRef = useRef(switchLayoutTab);
  switchRef.current = switchLayoutTab;

  // Runs once the change is drawn, which draws the label it names. With one unnamed tab left there
  // is none, and New tab takes the focus instead.
  useEffect(() => {
    const pending = pendingTabFocus;
    if (pending === null) return;
    setPendingTabFocus(null);
    const space = selectedRef.current;
    if (space === null || spaceKeyId(space) !== pending.space) return;
    if (pending.how === 'if-nowhere' && !focusIsNowhere()) return;
    const label = layoutTabElement(pending.tab);
    if (label === null) {
      const inStrip = document.activeElement?.closest('.layout-tabs') != null;
      if (inStrip || focusIsNowhere()) document.querySelector<HTMLElement>('.layout-tab-new')?.focus();
      return;
    }
    label.focus();
    if (pending.how === 'choose') requestFocus(space, null);
  }, [pendingTabFocus, requestFocus]);

  // What a live layout shows is stored once the client state has loaded.
  useEffect(() => {
    const live = layout.snapshot;
    if (live === null || selected === null || !states.has(selected.hostId)) return;
    const shown = shownTabOf(selected, live.tabs).id;
    lastShownTabs.current.set(spaceKeyId(selected), { id: shown, order: live.tabs.map((tab) => tab.id) });
    changeSpaceState(selected, (state) => settleShownTab(state, live.tabs, shown));
  }, [layout.snapshot, selected, states, shownTabOf, changeSpaceState]);

  // A focus intent lasts only while it stands (`focusIntentStands`): a reconnect never takes the
  // focus, even one whose disconnect React never drew. A space's intent is settled on the first
  // layout drawn for it: the terminal its focused tile shows, or nothing, when that tile shows no
  // terminal, so a terminal that appears there later never takes it.
  const judgedRoot = previousRoot.current;
  const focusState = useMemo<FocusState>(
    () =>
      focusStateOf({
        selected,
        snapshot,
        states,
        unsettled,
        layout: shownLayout,
        offline: offline !== null,
        before: judgedRoot,
        layoutSession: layout.layoutSession,
        lastShown: selectedId === null ? null : (lastShownTabs.current.get(selectedId) ?? null),
        presses,
      }),
    [selected, selectedId, snapshot, states, unsettled, shownLayout, offline, judgedRoot, layout.layoutSession],
  );
  // The same builder, from what the event handlers last wrote: the selected space, the hosts
  // snapshot, the client state, the space's live layout and its session.
  const { currentSnapshot: currentLayout, currentLayoutSession } = layout;
  const layoutErrorRef = useRef(layout.error);
  layoutErrorRef.current = layout.error;
  latestFocusState.current = () => {
    const space = selectedRef.current;
    const live = space === null ? null : currentLayout(space);
    return focusStateOf({
      selected: space,
      snapshot: currentHosts(),
      states: statesRef.current,
      unsettled: unsettledRef.current,
      layout: live,
      offline: live === null,
      before: previousRoot.current,
      layoutSession: currentLayoutSession(),
      lastShown: space === null ? null : (lastShownTabs.current.get(spaceKeyId(space)) ?? null),
      presses,
    });
  };
  useEffect(() => {
    const intent = focusIntent;
    if (intent === null) return;
    if (!focusIntentStands(intent, focusState)) {
      intent.request.cancel();
      return;
    }
    if (intent.target !== null || shownLayoutTab === null || restoredTiles === null || terminalTabs === null) return;
    const target = spaceFocusTarget(shownLayoutTab.root, restoredTiles.focusedTile, restoredTiles.activeTabs, terminalTabs);
    if (target === null) intent.request.cancel();
    else if (target !== 'wait') updateFocusIntent(intent.request, (current) => ({ ...current, target }));
  }, [focusIntent, focusState, shownLayoutTab, restoredTiles, terminalTabs, updateFocusIntent]);
  // The same rule as the effect's, in the render: a render that knows the intent is stale hands no
  // panel its request, since the panel's effect, which may claim it at once, runs before this one's.
  const focusTarget = useMemo<TerminalFocus | null>(() => {
    if (focusIntent === null || focusIntent.target === null || focusIntent.awaitingRepin) return null;
    if (!focusIntentStands(focusIntent, focusState)) return null;
    return { ...focusIntent.target, request: focusIntent.request };
  }, [focusIntent, focusState]);

  useEffect(() => {
    selectedIdRef.current = selectedId;
    previousRoot.current = null;
    setPanelActionError(null);
    setConfirmClose(null);
    setConfirmEnd(null);
    setApproveTarget(null);
    setPicker(null);
    setChooser(null);
  }, [selectedId]);

  // The question is dropped, as a Cancel, once the layout stops being live and writable: offline, or
  // a newer layout for the same space that is read-only.
  useEffect(() => {
    if (!layoutEditable) setConfirmClose(null);
  }, [layoutEditable]);

  // It is also dropped once the list no longer shows its panel with the same lifetime and revision:
  // the panel went, or its ID came back as another panel. The render checks the same thing, so a
  // stale question is never drawn while the effect is pending.
  // The picker is dropped, as a Cancel, on the same terms.
  const shownPicker =
    picker !== null && layoutEditable && selected !== null && sameSpace(picker.space, selected) ? picker : null;
  useEffect(() => {
    if (!layoutEditable) {
      setPicker(null);
      setChooser(null);
    }
  }, [layoutEditable]);

  // A split's new tile is only a proposed ID until the daemon's layout holds it; placing into it
  // before then would reach the daemon as a tile that doesn't exist yet.
  const shownTiles = layout.snapshot === null || shownLayoutTab === null ? null : layoutTiles(shownLayoutTab.root);
  const pickerTileAcknowledged = shownPicker !== null && shownTiles?.has(shownPicker.tile) === true;
  const pickerWaiting = shownPicker !== null && shownPicker.awaitingSplit && !pickerTileAcknowledged;
  useEffect(() => {
    if (pickerTileAcknowledged) {
      setPicker((current) => (current !== null && current.awaitingSplit ? { ...current, awaitingSplit: false } : current));
    }
  }, [pickerTileAcknowledged]);

  // The chooser follows the picker's rules: dropped as a Cancel, and holding for a split's new tile.
  const shownChooser =
    chooser !== null && layoutEditable && selected !== null && sameSpace(chooser.space, selected) ? chooser : null;
  const chooserTileAcknowledged = shownChooser !== null && shownTiles?.has(shownChooser.tile) === true;
  const chooserWaiting = shownChooser !== null && shownChooser.awaitingSplit && !chooserTileAcknowledged;
  // The chooser's Existing terminals: the selected space's terminals, against the shown layout, and
  // the session whose live list showed them (null when the list isn't a live one), which a pick
  // checks again.
  const chooserSession = useMemo(() => {
    if (shownChooser === null) return null;
    const host = snapshot?.hosts.find((candidate) => candidate.hostId === shownChooser.space.hostId);
    return host === undefined ? null : actionSessionOf(host);
  }, [shownChooser, snapshot]);
  const chooserExisting = useMemo(
    () =>
      shownChooser === null || terminalTabs === null
        ? []
        : existingTerminalRows(
            terminalTabs.spaceTerminals,
            layout.snapshot === null ? null : (shownLayoutTab?.root ?? null),
            chooserSession?.instance ?? null,
          ),
    [shownChooser, terminalTabs, layout.snapshot, shownLayoutTab, chooserSession],
  );
  useEffect(() => {
    if (chooserTileAcknowledged) {
      setChooser((current) => (current !== null && current.awaitingSplit ? { ...current, awaitingSplit: false } : current));
    }
  }, [chooserTileAcknowledged]);
  // A picker or chooser is also dropped, as a Cancel, once its tile is no longer in the shown layout
  // tab. A split's tile isn't anywhere until the daemon has it.
  const tileLeft = (open: { tile: string; awaitingSplit: boolean } | null): boolean =>
    open !== null && shownTiles !== null && !shownTiles.has(open.tile)
    && (!open.awaitingSplit || (layout.snapshot !== null && tabOfTile(layout.snapshot.tabs, open.tile) !== null));
  const pickerLeft = tileLeft(shownPicker);
  const chooserLeft = tileLeft(shownChooser);
  // The chooser ends itself, since it first waits for a request that is out.
  useEffect(() => {
    if (pickerLeft) setPicker(null);
  }, [pickerLeft]);
  // The move picker is dropped, as a Cancel, on the same terms, and once its source is gone.
  const moveSource =
    movePicker !== null && layout.snapshot !== null && shownLayoutTab !== null && layoutEditable
    && selected !== null && sameSpace(movePicker.space, selected)
      && shownTiles?.has(movePicker.source.tile) === true
      ? currentSource(layout.snapshot.tabs, movePicker.source, restoredTiles?.activeTabs ?? NO_TABS)
      : null;
  const shownMovePicker = movePicker === null || moveSource === null ? null : { ...movePicker, source: moveSource };
  const moveDropped = movePicker !== null && shownMovePicker === null;
  useEffect(() => {
    if (moveDropped) setMovePicker(null);
  }, [moveDropped]);
  dialogShown.current = shownChooser !== null || shownPicker !== null || shownMovePicker !== null
    || managementView !== null || pluginsView !== null;

  const shownQuestion =
    confirmClose !== null && layoutEditable && questionStillMatches(panelList, confirmClose)
      ? confirmClose
      : null;
  const questionThread = useThreadEntry(threads, shownQuestion?.space ?? null, shownQuestion?.panel ?? null);
  useEffect(() => {
    setConfirmClose((question) =>
      question !== null && !questionStillMatches(panelList, question) ? null : question,
    );
  }, [panelList]);

  /** Whether the press still says what `tile` shows: one whose layout tab the user left does in a hidden one only. */
  const decidesIn = (press: Press, tabs: readonly LayoutTab[], tile: string): boolean =>
    press.state === 'current'
    || (press.state === 'left' && tabOfTile(tabs, tile)?.id !== shownTabOf(press.space, tabs).id);

  /** Shows the press's panel in the tile of `tabs` that holds it, and ends the press unless it `goesOn`. */
  const landPress = (
    press: Press, tabs: readonly LayoutTab[], tile: string, goesOn = false, panel: string | null = press.panel,
  ) => {
    const { space, state, lands } = press;
    const decides = decidesIn(press, tabs, tile);
    presses.landed(press, goesOn);
    if (!decides || panel === null) return;
    const tab = tabOfTile(tabs, tile)?.id;
    // A drop on a layout tab's label leaves the shown one.
    if (state === 'current' && lands !== 'applied' && tab !== undefined && tab !== shownTabOf(space, tabs).id) {
      switchRef.current(tab, 'palette', press);
    }
    focusInLayout(space, tabs, tile, panel);
  };

  // Judges what the daemon put in front of the tiles (`withArrivals`), then lands the current press.
  const judged = useRef<LayoutSnapshot | null>(null);
  useEffect(() => {
    const next = layout.snapshot;
    if (next === null || selected === null || selectedId === null) return;
    const before = previousRoot.current;
    previousRoot.current = { space: selectedId, tabs: next.tabs };
    if (before !== null && before.space === selectedId) {
      const holdBack = presses.holdsBack(selectedId);
      changeSpaceState(selected, (state) => withArrivals(state, before.tabs, next.tabs, holdBack));
    }
    const press = presses.current;
    if (press !== null && spaceKeyId(press.space) === selectedId) {
      const { panel, layoutTab, at, lands, state } = press;
      if (at !== null) landPress(press, next.tabs, at.tile, false, at.panel);
      else if ((lands === 'held' || (lands === 'own' && state === 'left')) && panel !== null && layoutTab !== null) {
        const holder = panelHolder(next.tabs, layoutTab, panel);
        if (holder !== null) landPress(press, next.tabs, holder);
      }
    }
    if (judged.current !== next) presses.layoutCame(selectedId);
    judged.current = next;
  }, [layout.snapshot, selected, selectedId, changeSpaceState, pressVersion]);

  /** Sends the press's change of the layout, and what the press hears of it. */
  const placing = (press: Press, tile?: string): Required<IntentOutcome> => {
    presses.send(press);
    const at = tile === undefined || press.panel === null ? null : { tile, panel: press.panel };
    return { onApplied: () => presses.replied(press, at), onRefused: (why) => presses.refuse(press, why) };
  };

  const sendPanelAction = useCallback(
    (
      // `keeps`: a persistent panel, whose comment being written is stored before it closes.
      action: { kind: 'close'; revision: DecimalU64; keeps?: boolean } | { kind: 'pin' },
      space: SpaceKey,
      panel: string,
      label: string,
      onDone?: () => void,
      // A caller that shows the error itself, such as the records modal, which covers the tiles.
      onFailed?: (message: string) => void,
    ) => {
      // The user's own close takes what was typed about the panel with it.
      if (action.kind === 'close') threads?.store.dismiss(space, panel);
      if (panelPort === undefined) return;
      const spaceId = spaceKeyId(space);
      const key = busyKey(spaceId, panel);
      setPanelActionError(null);
      setBusyActions((current) => new Set(current).add(key));
      const close = (revision: DecimalU64) => panelPort.closePanel(space.hostId, space.path, panel, revision);
      const saving = action.kind === 'close' && action.keeps === true
        ? (threads?.store.saveForClose(space, panel) ?? null)
        : null;
      const request =
        action.kind === 'close'
          ? (saving === null ? close(action.revision) : saving.then(() => close(action.revision)))
          : panelPort.pinPanel(space.hostId, space.path, panel);
      request
        .then(
          () => {
            if (!mounted.current || selectedIdRef.current !== spaceId) return;
            onDone?.();
          },
          (cause: unknown) => {
            if (action.kind === 'close') threads?.store.keep(space, panel);
            if (!mounted.current || selectedIdRef.current !== spaceId) return;
            const verb = action.kind === 'close' ? 'close' : 'pin';
            const message = `Couldn't ${verb} ${label}: ${errorText(cause)}`;
            if (onFailed === undefined) setPanelActionError(message);
            else onFailed(message);
          },
        )
        .finally(() => {
          if (!mounted.current) return;
          setBusyActions((current) => {
            const next = new Set(current);
            next.delete(key);
            return next;
          });
        });
    },
    [panelPort, threads?.store],
  );

  // A page ends with its panel: closed, removed, or on a host the app has no more. A list that isn't
  // the host's word now ends none.
  useEffect(() => {
    if (webPages === undefined || selected === null || panelList === null || layout.panels?.authoritative !== true) return;
    webPages.keep(selected.hostId, selected.path, new Set(panelList.panels.flatMap((panel) =>
      drawnByPage(panel) !== false ? [panel.id] : [])));
  }, [webPages, selected, panelList, layout.panels?.authoritative]);
  // An app URL lives as long as its space has the Web tab: until then a port of this computer is open for it.
  useEffect(() => {
    if (webPages === undefined || selected === null || shownLayout === null || layout.snapshot === null) return;
    const hasWeb = shownLayout.tabs.some((tab) => tabPanels(tab).includes(WEB_TAB));
    if (!hasWeb) webPages.endApps(selected.hostId, selected.path);
  }, [webPages, selected, shownLayout, layout.snapshot]);
  useEffect(() => {
    if (webPages === undefined || snapshot === null) return;
    const hosts = snapshot.hosts.map((host) => host.hostId);
    for (const host of hosts) if (host !== null && isRemoved(snapshot, host)) webPages.endHost(host);
    // Of the others, a host that hasn't said who it is may be any page's.
    if (!hosts.includes(null)) webPages.keepHosts(new Set(hosts.flatMap((host) => host ?? [])));
  }, [webPages, snapshot]);
  // The question before a quit and About come from the menu, where a page may have the keyboard.
  const quitQuestion = quitAsked !== null;
  useEffect(() => {
    if (quitQuestion || aboutOpen || setupOpen) webPages?.takeKeyboard();
  }, [quitQuestion, aboutOpen, setupOpen, webPages]);

  const closePanel = useCallback(
    (space: SpaceKey, tile: string | null, panel: string, opener: CloseOpener = 'pointer') => {
      if (!layoutEditable) return;
      if (isTerminalTab(panel)) {
        // A terminal tab is only ever taken out of the layout; the terminal itself is never closed.
        if (terminalTabs !== null && terminalTabEntry(panel, terminalTabs)?.kind === 'pending') return;
        if (tile !== null) layout.removePanel(panel, tile);
        return;
      }
      const entry = panelEntry(panelList, panel);
      const label = tabLabel(panelList, panel);
      if (entry.kind === 'missing' || entry.kind === 'skipped') {
        if (tile !== null) layout.removePanel(panel, tile);
        return;
      }
      if (entry.kind === 'loading') return;
      // Both kinds ask first: a scratch close deletes, and a persistent one takes the panel off the
      // screen. The question is about this revision of the panel.
      setConfirmEnd(null);
      setConfirmClose({
        space,
        panel,
        label,
        lifetime: entry.summary.lifetime,
        revision: entry.summary.revision,
        keyHeld: opener === 'key' && enterDown.current,
      });
    },
    [layout, layoutEditable, panelList, terminalTabs],
  );

  // The palette closes what a drawn tile shows, so the copy in that tile is the one that goes.
  const closeShownPanel = useCallback(
    (space: SpaceKey, panel: string, opener: CloseOpener) => {
      const tile = shownLayoutTab === null ? null : tileHolding(shownLayoutTab.root, panel);
      closePanel(space, tile, panel, opener);
    },
    [closePanel, shownLayoutTab],
  );

  const pinPanel = useCallback(
    (space: SpaceKey, panel: string) => {
      if (!layoutEditable) return;
      sendPanelAction({ kind: 'pin' }, space, panel, tabLabel(panelList, panel));
    },
    [layoutEditable, panelList, sendPanelAction],
  );

  // The modal's own action error: the tiles' error line is hidden behind the modal.
  const [modalError, setModalError] = useState<{ key: string; showing: number; message: string } | null>(null);
  const failInModal = useCallback((space: SpaceKey, panel: string) => {
    const key = `${spaceKeyId(space)}/${panel}`;
    const showing = modalShowings.current.get(key);
    return (message: string) => {
      if (!mounted.current || showing === undefined || modalShowings.current.get(key) !== showing) return;
      setModalError({ key, showing, message });
    };
  }, []);

  // The modal's Close deletes the panel; a refusal shows in the modal.
  const closeFromModal = useCallback(
    (space: SpaceKey, panel: string, revision: DecimalU64) => {
      setModalError(null);
      sendPanelAction({ kind: 'close', revision }, space, panel, tabLabel(panelList, panel), undefined, failInModal(space, panel));
    },
    [failInModal, panelList, sendPanelAction],
  );

  // Asks for the press's panel in the focused tile of `shown`.
  const addPanel = useCallback(
    (press: Press, shown: LayoutTab) => {
      if (press.panel === null) return;
      const { hostId, path } = press.space;
      const tile = focusedTileOf(storedSpaceState(statesRef.current.get(hostId), path), shown);
      layout.addPanelTo(press.panel, tile, placing(press));
    },
    [layout, presses],
  );

  // The modal's Pin keeps the panel, then puts it in the tile that has the focus.
  const pinFromModal = useCallback(
    (space: SpaceKey, panel: string) => {
      if (!layoutEditable) return;
      setModalError(null);
      const press = presses.begin({ space, panel, layoutTab: shownLayoutTab?.id ?? null, lands: 'held' });
      const failed = failInModal(space, panel);
      sendPanelAction({ kind: 'pin' }, space, panel, tabLabel(panelList, panel), () => {
        const current = layout.currentSnapshot(space);
        if (current === null || current.readOnly) {
          presses.refuse(press, null);
          return;
        }
        const shown = shownTabOf(space, current.tabs);
        if (panelHolder(current.tabs, shown.id, panel) === null) addPanel(press, shown);
      }, (message) => {
        presses.refuse(press, message);
        failed(message);
      });
    },
    [addPanel, failInModal, layout, layoutEditable, panelList, presses, sendPanelAction, shownLayoutTab, shownTabOf],
  );

  const sendReopen = useCallback(
    (press: Press, tile: string | null) => {
      const { space, panel } = press;
      if (panelPort === undefined || panel === null) return;
      const id = spaceKeyId(space);
      const label = closedPanelLabel(panelList, panel);
      const key = busyKey(id, panel);
      setPanelActionError(null);
      setBusyActions((current) => new Set(current).add(key));
      presses.send(press);
      panelPort
        .reopenPanel(space.hostId, space.path, panel, tile)
        .then(() => presses.replied(press), (cause: unknown) => {
          if (!mounted.current) return;
          presses.refuse(press, errorText(cause));
          if (selectedIdRef.current === id) setPanelActionError(`Couldn't reopen ${label}: ${errorText(cause)}`);
        })
        .finally(() => {
          if (!mounted.current) return;
          setBusyActions((current) => {
            const next = new Set(current);
            next.delete(key);
            return next;
          });
        });
    },
    [panelList, panelPort, presses],
  );
  const reopenPanel = useCallback(
    (space: SpaceKey, panel: string, tile: string | null) => {
      if (panelPort === undefined || !layoutEditable || shownLayoutTab === null) return;
      if (selectedId === null || spaceKeyId(space) !== selectedId) return;
      sendReopen(presses.begin({ space, panel, layoutTab: shownLayoutTab.id, lands: 'held' }), tile);
    },
    [layoutEditable, panelPort, presses, selectedId, sendReopen, shownLayoutTab],
  );

  const showPanel = useCallback(
    (space: SpaceKey, panel: string, tile: string | null) => {
      if (selectedId === null || spaceKeyId(space) !== selectedId) {
        selectSpace(space);
        return;
      }
      if (shownLayout === null || shownLayoutTab === null || (tile === null && !layoutEditable)) return;
      const press = presses.begin({ space, panel, layoutTab: shownLayoutTab.id, lands: 'held' });
      if (tile === null) addPanel(press, shownLayoutTab);
      // The user named this panel, so a hidden tab that holds it is shown.
      else landPress(press, shownLayout.tabs, tile);
    },
    [addPanel, layoutEditable, presses, selectSpace, selectedId, shownLayout, shownLayoutTab],
  );

  // A dropped tab or tile. Once applied, its destination shows it and becomes the focused tile; the
  // keyboard focus stays where it is (#295).
  const moveTo = useCallback(
    (source: DragSource, target: DropTarget, then?: { onApplied: (tile: string) => void; onRefused: () => void }) => {
      if (selected === null || !layoutEditable) return;
      const space = selected;
      // A dragged thread is drawn anew where it lands; its tile's + takes the focus it had.
      const fromThread = document.activeElement?.closest('.request-thread') != null;
      const press = presses.begin({
        space, panel: source.kind === 'tab' ? source.panel : source.shown, layoutTab: shownLayoutTab?.id ?? null, lands: 'applied',
      });
      presses.send(press);
      const moved = layout.move(source, target, {
        onApplied: (shows) => {
          const current = layout.currentSnapshot(space);
          const decides = current !== null && decidesIn(press, current.tabs, shows.tile);
          presses.replied(press, { tile: shows.tile, panel: shows.panel });
          if (!mounted.current || selectedIdRef.current !== spaceKeyId(space)) return;
          if (!decides) return;
          if (then === undefined && fromThread) setMoveFocus({ space: spaceKeyId(space), tile: shows.tile });
          then?.onApplied(shows.tile);
        },
        onRefused: (why) => {
          const standing = press.state === 'current';
          presses.refuse(press, why);
          if (standing) then?.onRefused();
        },
      });
      if (moved !== 'move') presses.refuse(press, null);
    },
    [layout, layoutEditable, presses, selected, shownLayoutTab, shownTabOf],
  );

  // A pick in the move picker is a drop, planned against the newest layout received. False when
  // that layout no longer takes it, so the picker stays open.
  const pickMove = (target: DropTarget, opener: Element | null): boolean => {
    if (shownMovePicker === null) return false;
    const { space } = shownMovePicker;
    const current = layout.currentSnapshot(space);
    if (current === null || current.readOnly) return false;
    const source = currentSource(current.tabs, shownMovePicker.source, restoredTiles?.activeTabs ?? NO_TABS);
    if (source === null || moveKind(current.tabs, source, target) !== 'move') return false;
    moveTo(source, target, {
      onApplied: (tile) => setMoveFocus({ space: spaceKeyId(space), tile }),
      onRefused: () => giveFocusTo(null, opener),
    });
    return true;
  };

  useEffect(() => {
    if (moveFocus === null) return;
    setMoveFocus(null);
    if (moveFocus.space !== selectedId) return;
    // A tile of a hidden layout tab has no + to take it: the shown tab's focused tile's does.
    const shownTile = restoredTiles === null ? null : addButtonOf(restoredTiles.focusedTile);
    giveFocusTo(null, addButtonOf(moveFocus.tile) ?? shownTile);
  }, [moveFocus, selectedId]);

  const openMovePicker = useCallback(
    (space: SpaceKey, source: DragSource, opener: CloseOpener) => {
      if (!layoutEditable || selectedId === null || spaceKeyId(space) !== selectedId) return;
      setMovePicker({ space, source, keyHeld: opener === 'key' && enterDown.current });
    },
    [layoutEditable, selectedId],
  );

  // The name on a tab, as its tile's strip shows it.
  const tabName = (panel: string): string => {
    const entry = terminalTabs === null ? null : terminalTabEntry(panel, terminalTabs);
    return entry === null ? tabLabel(panelList, panel) : terminalTabLabel(panel, entry);
  };

  const openTerminal = useCallback(
    (space: SpaceKey, id: TermId, from: string | null = null) => {
      recordSelection(space, id);
      const live = layout.snapshot;
      if (selected === null || !sameSpace(space, selected) || live === null || live.readOnly) return;
      if (offline !== null || restoredTiles === null) return;
      const { id: layoutTab, root } = shownTabOf(space, live.tabs);
      const instance = terminalTabs?.backend?.instance ?? null;
      const tab = instance === null ? null : terminalTabId(instance, id);
      if (tab === null) return;
      // A press in the Tracker's or an Events panel's tile is one in that tile, whichever has the tile focus.
      const pressed = from === null ? null : panelHolder(live.tabs, layoutTab, from);
      const focusedId = pressed ?? restoredTiles.focusedTile;
      const focusedData = layoutTiles(root).get(focusedId);
      if (focusedData === undefined) return;
      const shown = shownPanel({ id: focusedId, ...focusedData }, restoredTiles.activeTabs);
      if (shown === ACTIVE_TERMINAL_TAB) return;
      const holder = panelHolder(live.tabs, layoutTab, tab);
      const follow = pressed !== null && holder === null ? panelHolder(live.tabs, layoutTab, ACTIVE_TERMINAL_TAB) : null;
      if (follow !== null) {
        // Their rows lead to terminals: each press would else split a tile again.
        focusInLayout(space, live.tabs, follow, ACTIVE_TERMINAL_TAB);
        return;
      }
      if (holder !== null) {
        focusInLayout(space, live.tabs, holder, tab);
        return;
      }
      const press = presses.begin({ space, panel: tab, layoutTab, lands: 'held' });
      const outcome = placing(press);
      if (focusedData.panels.length === 0) layout.addPanelTo(tab, focusedId, outcome);
      else layout.openBeside(focusedId, tab, outcome);
    },
    [focusInLayout, layout, offline, presses, recordSelection, restoredTiles, selected, shownTabOf, terminalTabs],
  );

  const { viewed } = agent;
  // The rail's terminal rows, the notices and the palette: a selection that takes no input and
  // ends any earlier choice that might (#311).
  const openAndView = useCallback(
    (space: SpaceKey, id: TermId, from: string | null = null) => {
      endChoices();
      viewed(terminalKey(space.hostId, id));
      openTerminal(space, id, from);
    },
    [endChoices, openTerminal, viewed],
  );
  // Two that stay the same for the Tracker, which would draw its every row again for a new one.
  const newestView = useRef(openAndView);
  newestView.current = openAndView;
  const openFromTracker = useCallback((space: SpaceKey, id: TermId) => newestView.current(space, id), []);
  const openFromTrackerTile = useCallback((space: SpaceKey, id: TermId) => newestView.current(space, id, TRACKER_TAB), []);
  const selectSpaceFromPalette = useCallback(
    (space: SpaceKey) => {
      endChoices();
      selectSpace(space);
    },
    [endChoices, selectSpace],
  );

  // Remembers the agent a tile shows, as that tile gains the focus by a gesture. It reads the layout of
  // this render, so a tab click records the tab it just showed. Only a terminal the space itself lists
  // counts (a pinned tab can show another space's), and only while the backend instance is known. The
  // ref is updated at once, so a chooser opened by the same gesture resolves its recipient from it.
  const recordTileAgent = useCallback(
    (tile: string) => {
      if (selected === null) return;
      if (shownLayoutTab === null || restoredTiles === null || terminalTabs === null) return;
      const instance = terminalTabs.backend?.instance ?? null;
      if (instance === null) return;
      const shown = shownTerminal(shownLayoutTab.root, tile, restoredTiles.activeTabs, terminalTabs);
      if (shown === null || !terminalTabs.spaceTerminals.some((terminal) => terminal.id === shown.id)) return;
      const next = noteFocusedTerminal(lastAgentsRef.current, selected, shown, instance);
      if (next === lastAgentsRef.current) return;
      lastAgentsRef.current = next;
      setLastAgents(next);
    },
    [restoredTiles, selected, shownLayoutTab, terminalTabs],
  );

  useEffect(() => {
    if (focusGesture !== null) recordTileAgent(focusGesture.tile);
  }, [focusGesture]);

  // Opens the picker for a tile, only on a gesture and only over a live, writable layout. Only the
  // chooser's Plugin option calls it, and with a `type` a plugin's page that can't be shown.
  const openPicker = useCallback(
    (space: SpaceKey, tile: string, keyHeld: boolean, awaitingSplit: boolean, opener: Element | null, type?: string) => {
      if (panelPort === undefined || !layoutEditable || selectedId === null) return;
      if (spaceKeyId(space) !== selectedId) return;
      setPicker({ kind: 'panel', space, tile, keyHeld, awaitingSplit, opener, type });
    },
    [layoutEditable, panelPort, selectedId],
  );

  // Opens the file picker for a tile, on the same terms. The palette's Open file… calls it.
  const openFilePicker = useCallback(
    (space: SpaceKey, tile: string) => {
      if (panelPort === undefined || !layoutEditable || selectedId === null) return;
      if (spaceKeyId(space) !== selectedId) return;
      setChooser(null);
      setPicker({ kind: 'file', space, tile, keyHeld: false, awaitingSplit: false, opener: null });
    },
    [layoutEditable, panelPort, selectedId],
  );

  /**
   * A picker's panel is placed: the picker closes and the panel takes the tile focus once a tile holds
   * it, in a hidden layout tab too. Returns that tile if the newest layout has it already.
   */
  function panelPlaced(space: SpaceKey, layoutTab: string, panel: string): string | null {
    const press = presses.begin({ space, panel, layoutTab, lands: 'held' });
    presses.send(press);
    presses.replied(press);
    setPicker(null);
    const current = layout.currentSnapshot(space);
    return current === null ? null : panelHolder(current.tabs, layoutTab, panel);
  }

  // Opens the tile chooser for a tile, on the picker's terms.
  const openChooser = useCallback(
    (space: SpaceKey, tile: string, keyHeld: boolean, awaitingSplit = false, gestureTile = tile) => {
      if (panelPort === undefined || !layoutEditable || selectedId === null) return;
      if (spaceKeyId(space) !== selectedId) return;
      // The gesture's own tile is the last-focused one even when the click didn't focus anything
      // (WKWebView doesn't focus a clicked button), so the recipient is settled before the chooser reads it.
      recordTileAgent(gestureTile);
      setPicker(null);
      setChooser({ space, tile, keyHeld, awaitingSplit });
    },
    [layoutEditable, panelPort, recordTileAgent, selectedId],
  );

  const splitTile = useCallback(
    (tile: string, dir: SplitDirection) => {
      // A split can be refused while it is enqueued, before there is a chooser to close.
      let refused = false;
      const created = layout.split(tile, dir, () => {
        refused = true;
        setChooser((current) => (current !== null && current.tile === created ? null : current));
        setPicker((current) => (current !== null && current.tile === created ? null : current));
      });
      if (refused) return;
      if (created !== null && selected !== null) openChooser(selected, created, enterDown.current, true, tile);
    },
    [layout, openChooser, selected],
  );

  // The Describe option as it stands now, from the newest snapshot: the chooser reads it when it
  // opens and again at Send.
  const describeNow = useCallback((): DescribeOption => {
    const space = chooser?.space;
    const current = snapshotRef.current;
    const host =
      space === undefined ? undefined : current?.hosts.find((candidate) => candidate.hostId === space.hostId);
    if (space === undefined || current === null || host === undefined) {
      return describeOption(promptPort !== undefined, [], null, '', 0);
    }
    const terminals = host.spaces.find((candidate) => sameSpace(candidate.key, space))?.terminals ?? [];
    return describeOption(
      promptPort !== undefined,
      terminals,
      currentLastAgent(lastAgentsRef.current, space, host),
      host.name,
      current.hosts.length,
    );
  }, [chooser, promptPort]);
  // The same, recomputed when the snapshot or the agent records change: the chooser follows it while
  // it shows no recipient.
  const describeLatest = useMemo(() => describeNow(), [describeNow, snapshot, lastAgents]);

  // A started terminal is pinned in its target tile once the host lists it, or opened as the rail's
  // Add terminal does when the space or the tile is no longer there. Once the user moved on, that
  // stays in the rail only.
  const pinWhenListed = usePinWhenListed(snapshot, (pin) => {
    const { space, tile, terminal, instance, press } = pin;
    const target =
      selectedIdRef.current === spaceKeyId(space)
        ? pinTarget(layout.currentSnapshot(space), tile, instance, terminal)
        : ({ kind: 'fallback' } as const);
    if (target.kind === 'fallback') {
      if (press.state === 'current') autoOpen.activateWhenListed(space, terminal);
      presses.refuse(press, null);
      return;
    }
    press.panel = target.tab;
    const current = layout.currentSnapshot(space);
    const shows = current !== null && decidesIn(press, current.tabs, tile);
    layout.addPanelTo(target.tab, tile, placing(press, tile));
    if (shows) focusInLayout(space, current.tabs, tile, target.tab);
  }, ({ press }) => presses.refuse(press, null));

  // The pick's focus request, made just before in the same handler, waits for this re-pin. Only the
  // daemon applying this re-pin lets a panel take it, not a layout from elsewhere that shows the
  // chosen pin first; a re-pin given up on, or discarded on a disconnect, ends it.
  const repinTerminal = useCallback(
    (previous: string, next: string, tile: string) => {
      const intent = focusIntentRef.current;
      const terminal = parseTerminalTabId(next)?.terminal ?? null;
      const request =
        intent !== null && intent.awaitingRepin && intent.target?.tile === tile && intent.target.terminal === terminal
          ? intent.request
          : null;
      if (selected === null) return;
      const press = presses.begin({ space: selected, panel: next, layoutTab: shownLayoutTab?.id ?? null, lands: 'applied' });
      const placed = placing(press, tile);
      layout.replacePanel(previous, next, tile, {
        onApplied: () => {
          if (request !== null) updateFocusIntent(request, (current) => ({ ...current, awaitingRepin: false }));
          placed.onApplied();
        },
        onRefused: (why) => {
          request?.cancel();
          placed.onRefused(why);
        },
      });
    },
    [layout, presses, selected, shownLayoutTab, updateFocusIntent],
  );

  // An existing terminal picked in the tile chooser is pinned in its tile as that tile's active tab,
  // and asks for the focus as a tab dropdown's pick does: the request waits for this pin to be
  // applied, and a pin given up on ends it. Returns false, placing nothing, when the terminal can't
  // be pinned there now: by the newest events, the space must still be selected and the terminal
  // still listed in it by a live list of the session the chooser's row was shown under, so a row
  // drawn before a terminal moved, went, or had its ID reused by another backend places nothing.
  // `beforePin` runs once the pin is certain and before the request is made: the chooser moves the
  // focus there, and a request lapses at any later focus change.
  const pinExistingTerminal = useCallback(
    (space: SpaceKey, tile: string, terminal: TermId, shown: ActionSession | null, beforePin: () => void): boolean => {
      const current = selectedRef.current;
      if (current === null || !sameSpace(current, space) || shown === null) return false;
      const listed = listedTerminal(currentHosts(), space, terminal);
      if (listed === null || !sameSession(listed.session, shown)) return false;
      const newest = layout.currentSnapshot(space);
      const target = pinTarget(newest, tile, listed.session.instance, terminal);
      if (newest === null || target.kind === 'fallback') return false;
      beforePin();
      requestFocus(space, { tile, terminal }, true);
      const request = focusIntentRef.current?.request ?? null;
      const layoutTab = tabOfTile(newest.tabs, tile)?.id ?? null;
      const placed = placing(presses.begin({ space, panel: target.tab, layoutTab, lands: 'applied' }), tile);
      layout.addPanelTo(target.tab, tile, {
        onApplied: () => {
          if (request !== null) updateFocusIntent(request, (current) => ({ ...current, awaitingRepin: false }));
          placed.onApplied();
        },
        onRefused: (why) => {
          request?.cancel();
          placed.onRefused(why);
        },
      });
      focusInLayout(space, newest.tabs, tile, target.tab);
      return true;
    },
    [currentHosts, focusInLayout, layout, presses, requestFocus, updateFocusIntent],
  );

  const selectActiveTerminal = useCallback(
    (id: string) => {
      if (selected !== null) selectTerminal(selected, id as TermId);
    },
    [selectTerminal, selected],
  );

  // A terminal picked from a tile's dropdown asks for the focus for it, in that tile; a pinned tab's
  // pick waits for its re-pin (`repinTerminal`).
  const focusPickedTerminal = useCallback(
    (tile: string, terminal: TermId, repin: boolean) => {
      if (selected !== null) requestFocus(selected, { tile, terminal }, repin);
    },
    [requestFocus, selected],
  );

  const showTabHere = useCallback(
    (space: SpaceKey, tile: string, tab: string) => {
      if (shownLayout === null || selectedId === null || spaceKeyId(space) !== selectedId) return;
      const layoutTab = tabOfTile(shownLayout.tabs, tile)?.id ?? null;
      layout.showPanelIn(tab, tile, placing(presses.begin({ space, panel: tab, layoutTab, lands: 'applied' }), tile));
      focusInLayout(space, shownLayout.tabs, tile, tab);
    },
    [focusInLayout, layout, presses, selectedId, shownLayout],
  );

  const busyPanels = useMemo(() => busyPanelsOf(busyActions, selectedId), [busyActions, selectedId]);

  // The palette's Add terminal entry follows the Add terminal button: a selected space whose host is
  // connected. It opens the menu, so the menu's click stays the approval.
  const [addTerminalRequest, setAddTerminalRequest] = useState(0);
  // The menu lives on the selected space's row, so a space the rail doesn't list has none.
  const selectedListed =
    selected !== null &&
    snapshot?.hosts.some((host) => host.spaces.some((space) => sameSpace(space.key, selected))) ===
      true;
  const addTerminalSpace =
    spawnPort !== undefined && hostConnected && selectedListed ? selected : null;
  const openAddTerminal = useCallback(
    (space: SpaceKey) => {
      if (selectedIdRef.current !== spaceKeyId(space)) return;
      // The menu is on the space's row: a collapsed host expands to show it.
      changeHostRail(space.hostId, { collapsed: false });
      setAddTerminalRequest((n) => n + 1);
    },
    [changeHostRail],
  );

  // The row actions and the palette's entries for ending and removing a terminal follow the same
  // gate as Add terminal, and need the port: without it no action is offered.
  const terminalActionSpace =
    terminalActionPort !== undefined && hostConnected && selectedListed ? selected : null;

  const sendTerminalAction = useCallback(
    (
      kind: TerminalActionKind,
      space: SpaceKey,
      terminal: TermId,
      name: string,
      session: ActionSession,
    ) => {
      if (terminalActionPort === undefined) return;
      const spaceId = spaceKeyId(space);
      const key = terminalKey(space.hostId, terminal);
      if (busyTerminalsRef.current.has(key)) return;
      busyTerminalsRef.current = new Set(busyTerminalsRef.current).add(key);
      setBusyTerminals(busyTerminalsRef.current);
      setPanelActionError(null);
      const request =
        kind === 'end'
          ? terminalActionPort.endTerminal(space.hostId, space.path, terminal, session)
          : terminalActionPort.removeTerminal(space.hostId, space.path, terminal, session);
      request
        .catch((cause: unknown) => {
          if (!mounted.current || selectedIdRef.current !== spaceId) return;
          const verb = kind === 'end' ? 'end' : 'remove';
          setPanelActionError(`Couldn't ${verb} ${name}: ${errorText(cause)}`);
        })
        .finally(() => {
          const next = new Set(busyTerminalsRef.current);
          next.delete(key);
          busyTerminalsRef.current = next;
          if (mounted.current) setBusyTerminals(next);
        });
    },
    [terminalActionPort],
  );

  /**
   * The listed terminal an action may act on now: in the terminal-action space, in `state`, as the
   * newest live list shows it, with the session the action is then bound to. `origin` is the
   * session of the list the user acted on; an activation begun on another session is refused,
   * never rebound to the newest list, where the same ID may name another program.
   */
  const actionableTerminal = useCallback(
    (
      space: SpaceKey,
      id: TermId,
      state: TerminalSummary['state'],
      origin: ActionSession,
    ): ActionableTerminal | null => {
      if (terminalActionSpace === null || !sameSpace(terminalActionSpace, space)) return null;
      const listed = listedTerminal(snapshotRef.current, space, id);
      if (listed === null || listed.terminal.state !== state) return null;
      return sameSession(listed.session, origin) ? listed : null;
    },
    [terminalActionSpace],
  );

  const askEnd = useCallback(
    (space: SpaceKey, id: TermId, opener: CloseOpener, origin: ActionSession) => {
      const listed = actionableTerminal(space, id, 'running', origin);
      if (listed === null) return;
      setConfirmClose(null);
      setConfirmEnd({
        space,
        terminal: id,
        name: listed.terminal.name,
        session: listed.session,
        keyHeld: opener === 'key' && enterDown.current,
      });
    },
    [actionableTerminal],
  );

  function openManagement(mode: ManagementMode, host: HostId | null, opener: HTMLElement | null, closing?: Closing): boolean {
    if (settingsOpen || detail?.claimed === true || confirmEnd !== null || shownQuestion !== null || shownTabQuestion !== null
        || approveTarget !== null || shownChooser !== null || shownPicker !== null || shownMovePicker !== null
        || pluginsViewRef.current !== null) return false;
    competeWithDetail();
    endChoices();
    const view = { id: ++nextManagementId.current, mode, host, opener: managementViewRef.current?.opener ?? opener, closing };
    managementViewRef.current = view;
    setManagementView(view);
    return true;
  }

  function dismissManagement() {
    returnManagementFocus.current = managementViewRef.current?.opener ?? managementTrigger.current;
    managementViewRef.current = null;
    setManagementView(null);
    // Drop the plain successes the view has shown. Failures, and results that were never in sight, go to the rail.
    const shown = noticesInView.current;
    noticesInView.current = new Set();
    setSpaceNotices((current) => current.filter(({ id, notice }) => notice.error || !shown.has(id)));
  }

  /** From the picker or the detail modal, that dialog is closed by the caller in the same handler. */
  function openPlugins(
    host: HostId | null, returnTo: PluginsView['returnTo'], review: PluginPreview | null = null,
    from?: 'picker' | 'detail',
  ) {
    if (settingsOpen || confirmEnd !== null || shownQuestion !== null || shownTabQuestion !== null || approveTarget !== null || shownChooser !== null
        || (from !== 'detail' && detail?.claimed === true) || (from !== 'picker' && shownPicker !== null)
        || shownMovePicker !== null || managementViewRef.current !== null || pluginsViewRef.current !== null) return;
    competeWithDetail();
    endChoices();
    const view: PluginsView = {
      id: ++nextManagementId.current, host, returnTo,
      review: review === null ? null : { preview: review, keyHeld: enterDown.current },
    };
    pluginsViewRef.current = view;
    setPluginsView(view);
  }

  function dismissPlugins() {
    returnPluginsFocus.current = pluginsViewRef.current?.returnTo ?? null;
    pluginsViewRef.current = null;
    // The keys and presses made in the screen don't compete with the return to a detail's origin.
    if (returnDetail.current !== null) returnDetail.current = { ...returnDetail.current, serial: detailSerial.current };
    setPluginsView(null);
  }

  /** The element, or the Plugins button once it is gone. */
  const elementOrTrigger = (element: HTMLElement | null) => () =>
    element?.isConnected === true ? element : pluginsTrigger.current;

  function reportSpaceNotice(notice: SpaceNotice) {
    if (!mounted.current) return;
    const id = ++nextManagementId.current;
    setSpaceNotices((current) => [{ id, notice }, ...current.filter((entry) => !(
      notice.list && entry.notice.list && entry.notice.target.hostId === notice.target.hostId))]);
  }

  function watchedForRecovery(question: EndQuestion): boolean {
    return layoutErrorRef.current === null && selectedRef.current !== null && sameSpace(selectedRef.current, question.space)
      && currentLayout(question.space) !== null;
  }

  function currentRecovery(recovery: RecoveryEnd): EndQuestion | null {
    const current = currentHosts();
    if (current?.revision !== recovery.revision) return null;
    const question = recoveryEndQuestion(current, recovery.target, recovery.remaining);
    return question !== null && sameSpace(question.space, recovery.question.space) ? question : null;
  }

  function askRecoveryEnd(recovery: RecoveryEnd, preview: RecoveryPreview, key: boolean): boolean {
    if (terminalActionPort === undefined || checkingRecovery.current !== null || !watchedForRecovery(recovery.question)
        || confirmEnd !== null || settingsOpen || detail?.claimed === true || shownQuestion !== null
        || shownTabQuestion !== null
        || approveTarget !== null || shownPicker !== null || shownChooser !== null || shownMovePicker !== null
        || pluginsViewRef.current !== null || modalPanel !== null
        || busyTerminalsRef.current.has(terminalKey(recovery.target.hostId, recovery.remaining.id))) return false;
    const question = currentRecovery(recovery);
    if (question === null) return false;
    if (managementViewRef.current !== null) dismissManagement();
    setConfirmEnd({
      ...question,
      keyHeld: key && enterDown.current,
      recovery: { ...recovery, preview, watchSession: currentLayoutSession(), selection: selectionCount.current },
    });
    return true;
  }

  function recoveryStillMatches(question: ConfirmEnd): boolean {
    const recovery = question.recovery;
    return recovery === undefined || (currentRecovery(recovery) !== null && watchedForRecovery(question)
      && currentLayoutSession() === recovery.watchSession && selectionCount.current === recovery.selection);
  }

  async function confirmRecoveryEnd(question: ConfirmEnd, recovery: NonNullable<ConfirmEnd['recovery']>) {
    if (spaceManagementPort === undefined || checkingRecovery.current !== null
        || !recoveryStillMatches(question)) return;
    checkingRecovery.current = question;
    const isCurrent = () => mounted.current && checkingRecovery.current === question && recoveryStillMatches(question);
    const hostName = findHostName(currentHosts(), recovery.target.hostId);
    const report = (reason: string) => reportSpaceNotice({
      target: recovery.target, hostName, error: true,
      message: `${question.name} (${question.terminal}): ${reason} Check sessions again before attempting End.`,
    });
    try {
      const reply = await spaceManagementPort.request(recovery.target, {
        type: 'confirm_end_recovery', terminal: question.terminal, folder: question.space.path, offer: recovery.preview.offer,
      }, { isCurrent });
      if (reply.type === 'refused') {
        report(reply.message);
      } else if (reply.type !== 'end_recovery_result' || !reply.ended) {
        report('End outcome unknown.');
      }
    } catch (cause) {
      report(`End could not be confirmed. ${errorText(cause)}`);
    } finally {
      checkingRecovery.current = null;
    }
  }

  const removeTerminal = useCallback(
    (space: SpaceKey, id: TermId, origin: ActionSession) => {
      const listed = actionableTerminal(space, id, 'exited', origin);
      if (listed === null) return;
      sendTerminalAction('remove', space, id, listed.terminal.name, listed.session);
    },
    [actionableTerminal, sendTerminalAction],
  );

  // Sends the request and changes nothing: the mark and the entry go when the push reports
  // `subscribed: null`. No busy state, no focus move.
  const stopEvents = useCallback(
    (space: SpaceKey, target: SubscriptionTarget, origin: ActionSession) => {
      if (terminalActionPort === undefined) return;
      if (terminalActionSpace === null || !sameSpace(terminalActionSpace, space)) return;
      const listed = listedSubscription(snapshotRef.current, space, target);
      if (listed === null) return;
      if (!sameSession(listed.session, origin)) return;
      const spaceId = spaceKeyId(space);
      setPanelActionError(null);
      terminalActionPort.endSubscription(space.hostId, space.path, target, listed.session).catch((cause: unknown) => {
        if (!mounted.current || selectedIdRef.current !== spaceId) return;
        setPanelActionError(`Couldn't stop events for ${listed.name}: ${errorText(cause)}`);
      });
    },
    [terminalActionPort, terminalActionSpace],
  );

  const onTerminalAction = useCallback(
    (
      space: SpaceKey,
      terminal: TerminalSummary,
      action: TerminalActionKind,
      opener: CloseOpener,
      origin: ActionSession,
    ) => {
      if (action === 'end') askEnd(space, terminal.id, opener, origin);
      else removeTerminal(space, terminal.id, origin);
    },
    [askEnd, removeTerminal],
  );

  // What herdr has on the host whose menu, or the palette, was opened last. Never asked before that.
  const [herdrSpaces, setHerdrSpaces] = useState<{ target: ManagementTarget; spaces: readonly ManagedSpace[] } | null>(null);
  const spacesFor = useRef<HostId | null>(null);
  const spacesRead = useRef(new Map<HostId, { target: ManagementTarget; answer: Promise<HerdrRead> }>());
  // A host answers one management request at a time on a connection, so its others wait for that read.
  const managementPort = useMemo((): SpaceManagementPort | undefined => spaceManagementPort === undefined ? undefined : {
    hostsChanged: (hosts) => spaceManagementPort.hostsChanged(hosts),
    request: (target, op, options) => {
      const read = spacesRead.current.get(target.hostId)?.answer;
      return read === undefined ? spaceManagementPort.request(target, op, options)
        : read.then(() => spaceManagementPort.request(target, op, options));
    },
  }, [spaceManagementPort]);
  /** Asks what herdr has on the space's host, or waits for the answer to the question before; with `anew`,
      asks again after that. */
  const readHerdrSpaces = (space: SpaceKey, anew = false): Promise<HerdrRead> => {
    const target = managementTarget(currentHosts()?.hosts.find((host) => host.hostId === space.hostId));
    if (spaceManagementPort === undefined || target === null) return Promise.resolve(NOT_SENT);
    spacesFor.current = target.hostId;
    const running = spacesRead.current.get(target.hostId);
    // One of the session before says nothing about this one.
    const before = running !== undefined && sameSession(running.target.expected, target.expected) ? running.answer : null;
    if (before !== null && !anew) return before;
    setHerdrSpaces(null);
    const ask = () => spaceManagementPort.request(target, { type: 'inventory' });
    const answer = (before === null ? ask() : before.then(ask)).then((reply): HerdrRead => {
      if (reply.type === 'inventory') return { target, spaces: reply.spaces };
      if (reply.type !== 'refused') return 'Unexpected reply from the host.';
      return reply.code === 'layout_missing' ? { target, spaces: [] } : reply.message;
    }).catch(errorText).then((read) => {
      const last = spacesRead.current.get(target.hostId)?.answer === answer;
      if (last) spacesRead.current.delete(target.hostId);
      // Else the entry stays as it is, and picking it says what is wrong.
      if (last && typeof read !== 'string' && mounted.current && spacesFor.current === target.hostId) setHerdrSpaces(read);
      return read;
    });
    spacesRead.current.set(target.hostId, { target, answer });
    return answer;
  };

  const closingOf = (space: SpaceKey): ReturnType<RailActions['closing']> => {
    const host = snapshot?.hosts.find((entry) => entry.hostId === space.hostId);
    const row = host?.spaces.find((entry) => sameSpace(entry.key, space));
    if (spaceManagementPort === undefined || host === undefined || row === undefined
        || (host.backend !== null && host.backend.id !== 'herdr-core')) return null;
    const label = 'Close space…';
    if (managementTarget(host) === null) return { label, reason: NOT_SENT };
    if (herdrSpaces === null || snapshot === null || !managementTargetIsCurrent(snapshot, herdrSpaces.target)
        || herdrSpaces.target.hostId !== space.hostId) return { label, reason: null };
    const end = spaceEnd(host, row, herdrSpaces.spaces);
    if (end.kind === 'running') return { label, reason: END_FIRST };
    if (end.kind !== 'remove') return { label, reason: null };
    return terminalActionPort === undefined ? null
      : { label: 'Remove from the list…', reason: row.terminals.length === 0 ? 'It has no finished terminals' : null };
  };

  const spaceButton = (space: SpaceKey): HTMLElement | null => [...document.querySelectorAll<HTMLElement>('li[data-space-id]')]
    .find((row) => row.dataset['spaceId'] === spaceKeyId(space))?.querySelector<HTMLElement>('.space-button') ?? null;

  const askCloseSpace = (space: SpaceKey, opener: HTMLElement | null, key: boolean): void => {
    const host = currentHosts()?.hosts.find((entry) => entry.hostId === space.hostId);
    const row = host?.spaces.find((entry) => sameSpace(entry.key, space));
    // Just after a reconnect: there is nothing yet that the question could be about.
    if (row !== undefined && managementTarget(host) === null) {
      setPanelActionError(`Couldn't close ${row.name}: ${NOT_SENT}.`);
      return;
    }
    if (row === undefined || !openManagement('manage', space.hostId, opener, { space, name: row.name, keyHeld: key && enterDown.current })) return;
    // The host removes terminals only in the space it is watched for.
    if (selectedRef.current === null || !sameSpace(selectedRef.current, space)) selectSpaceFromPalette(space);
  };

  const [leaving, setLeaving] = useState<Leaving | null>(null);
  const clearSpace = (gone: SpaceGone, asked: SpaceKey | undefined): void => {
    const hosts = currentHosts()?.hosts ?? [];
    const host = hosts.find((entry) => entry.hostId === gone.hostId);
    const own = new Set(gone.terminals);
    const space = selectedRef.current;
    const row = space === null ? undefined : host?.spaces.find((entry) => sameSpace(entry.key, space));
    if (host === undefined || space === null || terminalActionPort === undefined) return;
    // From Manage the space may be any: only the one in view can be cleared.
    if (asked !== undefined ? !sameSpace(asked, space)
      : row?.terminals.some((terminal) => own.has(terminal.id) || terminal.herdrSpace === gone.space) !== true) return;
    const rows = sortSpaces(host.spaces, rails.get(gone.hostId)?.spaceOrder ?? []).map((entry) => entry.key);
    const at = rows.findIndex((entry) => sameSpace(entry, space));
    // What ended along goes from this row alone: it does not make another row the closed one.
    const ended = new Set([...gone.terminals, ...gone.dependents]);
    setLeaving({
      space, expected: gone.expected, ended, sent: new Set(),
      listed: new Set([...ended, ...gone.finished]),
      neighbours: [...rows.slice(at + 1), ...rows.slice(0, Math.max(at, 0)).reverse(),
        ...hosts.filter((entry) => entry !== host && isConnected(entry)).flatMap((entry) => entry.spaces.map((other) => other.key))],
    });
  };
  useEffect(() => {
    if (leaving === null) return;
    const timer = setTimeout(() => setLeaving((current) => current === leaving ? null : current), LEAVING_MS);
    return () => clearTimeout(timer);
  }, [leaving]);
  useEffect(() => {
    if (leaving === null || snapshot === null) return;
    const { space, ended, listed, sent } = leaving;
    const host = snapshot.hosts.find((entry) => entry.hostId === space.hostId);
    const session = host === undefined ? null : actionSessionOf(host);
    if (selected === null || !sameSpace(selected, space) || session === null || !sameSession(session, leaving.expected)) {
      setLeaving(null);
      return;
    }
    const row = host?.spaces.find((entry) => sameSpace(entry.key, space));
    if (row === undefined) {
      setLeaving(null);
      const next = leaving.neighbours.find((other) => snapshot.hosts.some((entry) => entry.spaces.some((listed) => sameSpace(listed.key, other))));
      if (next !== undefined) selectSpaceFromPalette(next);
      if (focusIsNowhere()) ((next === undefined ? null : spaceButton(next)) ?? managementTrigger.current)?.focus();
      return;
    }
    // One at a time: the host takes only a few at once.
    if ((layout.snapshot === null && layout.error === null)
        || row.terminals.some((terminal) => busyTerminals.has(terminalKey(space.hostId, terminal.id)))) return;
    const alone = row.terminals.every((terminal) => terminal.state === 'exited' || ended.has(terminal.id));
    const finished = row.terminals.find((terminal) => terminal.state === 'exited' && listed.has(terminal.id) && !sent.has(terminal.id)
      && (alone || ended.has(terminal.id)));
    if (finished === undefined) return;
    sent.add(finished.id);
    sendTerminalAction('remove', space, finished.id, finished.name, session);
  }, [leaving, snapshot, selected, layout.snapshot, layout.error, busyTerminals]);

  const showInFocusedTile = (space: SpaceKey, terminal: TermId): void => {
    const host = currentHosts()?.hosts.find((entry) => entry.hostId === space.hostId);
    const tile = restoredTiles?.focusedTile;
    if (host === undefined || tile === undefined) return;
    endChoices();
    agent.viewed(terminalKey(space.hostId, terminal));
    pinExistingTerminal(space, tile, terminal, actionSessionOf(host), () => undefined);
  };
  /** Shows the terminal and takes input there: where it is pinned, in the active terminal's tile, or in the focused one. */
  const takeInput = (space: SpaceKey, terminal: TermId): void => {
    const live = layout.snapshot;
    const instance = terminalTabs?.backend?.instance ?? null;
    const tab = instance === null ? null : terminalTabId(instance, terminal);
    if (live === null || restoredTiles === null || offline !== null || tab === null) return;
    const { id: layoutTab, root } = shownTabOf(space, live.tabs);
    const focused = layoutTiles(root).get(restoredTiles.focusedTile);
    const follows = focused !== undefined
      && shownPanel({ id: restoredTiles.focusedTile, ...focused }, restoredTiles.activeTabs) === ACTIVE_TERMINAL_TAB;
    const pinned = panelHolder(live.tabs, layoutTab, tab);
    const holder = pinned ?? (follows ? restoredTiles.focusedTile : panelHolder(live.tabs, layoutTab, ACTIVE_TERMINAL_TAB));
    if (holder === null) {
      showInFocusedTile(space, terminal);
      return;
    }
    endChoices();
    agent.viewed(terminalKey(space.hostId, terminal));
    recordSelection(space, terminal);
    focusInLayout(space, live.tabs, holder, pinned === null ? ACTIVE_TERMINAL_TAB : tab);
    requestFocus(space, { tile: holder, terminal });
  };

  const renamingSpaceOf = (space: SpaceKey, anew = false): ReturnType<RailActions['renamingSpace']> => {
    const host = snapshot?.hosts.find((entry) => entry.hostId === space.hostId);
    const row = host?.spaces.find((entry) => sameSpace(entry.key, space));
    if (spaceManagementPort === undefined || host === undefined || row === undefined
        || (host.backend !== null && host.backend.id !== 'herdr-core')) return null;
    if (managementTarget(host) === null) return { reason: NOT_SENT };
    if (anew || herdrSpaces === null || snapshot === null || !managementTargetIsCurrent(snapshot, herdrSpaces.target)
        || herdrSpaces.target.hostId !== space.hostId) return { reason: null };
    const target = nameTarget(host, row, herdrSpaces.spaces, herdrIdsOf(row));
    return { reason: 'reason' in target ? target.reason : null };
  };

  // The row whose name is edited. What is renamed is settled as the field opens: later the row may stand
  // for something else.
  const [editedRow, setEditedRow] = useState<EditedRow | null>(null);
  const editedNow = useRef(editedRow);
  editedNow.current = editedRow;
  // The names that spaces were given and that not all of their terminals may say, by session and herdr ID.
  const untold = useRef(new Map<string, { shown: string; name: string }>());
  const [renameFaults, setRenameFaults] = useState<ReadonlyMap<string, string>>(new Map());
  const sayAtRow = (row: RailRow, message: string | null): void => setRenameFaults((current) => {
    const faults = new Map(current);
    if (message === null) faults.delete(railRowId(row));
    else faults.set(railRowId(row), message);
    return faults;
  });
  const focusRow = useRef<RailRow | null>(null);
  const editRowName = (row: RailRow, session: ActionSession | null, anew = false): void => {
    changeHostRail(row.space.hostId, { collapsed: false });
    setRenameFaults(new Map());
    if (row.terminal !== null) {
      setEditedRow({ ...row, session, herdr: [], settled: null, given: null });
      return;
    }
    const current = currentHosts();
    const host = current?.hosts.find((entry) => entry.hostId === row.space.hostId);
    const listed = host?.spaces.find((entry) => sameSpace(entry.key, row.space));
    if (host === undefined || listed === undefined) return;
    const asked = managementTarget(host)?.expected ?? null;
    if (session !== null && (asked === null || !sameSession(session, asked))) return;
    const began = herdrIdsOf(listed);
    const settle = (read: HerdrRead): Settled => {
      if (typeof read === 'string') return { read, target: { reason: read }, given: null };
      const target = nameTarget(host, listed, read.spaces, began);
      const before = asked !== null && 'space' in target ? untold.current.get(untoldKey(asked, target.space.id)) : undefined;
      const given = before !== undefined && (listed.name === before.shown || isListedAs(before.name, listed.name)) ? before.name : null;
      return { read, target, given };
    };
    const refuse = (reason: string): void => sayAtRow(row, `Can't rename it: ${reason}`);
    const known = !anew && herdrSpaces !== null && herdrSpaces.target.hostId === row.space.hostId
      && managementTargetIsCurrent(current, herdrSpaces.target) ? settle(herdrSpaces) : null;
    if (known !== null && 'reason' in known.target) {
      refuse(known.target.reason);
      return;
    }
    // Enter waits for the answer that is under way.
    const settled = known !== null ? Promise.resolve(known) : readHerdrSpaces(row.space, anew).then(settle);
    const herdr = known !== null && 'space' in known.target ? [known.target.space.id] : began;
    const edit: EditedRow = { ...row, session: asked, herdr, settled, given: known?.given };
    setEditedRow(edit);
    if (known !== null) return;
    void settled.then(({ read, target, given }) => {
      if (!mounted.current || editedNow.current !== edit) return;
      if ('space' in target) setEditedRow({ ...edit, herdr: [target.space.id], given });
      // What went wrong with the question is said on Enter.
      else if (typeof read === 'string') setEditedRow({ ...edit, given });
      else {
        // Rename… would have been dimmed, had the host said so before.
        if (document.activeElement?.classList.contains('rail-name') === true) focusRow.current = row;
        setEditedRow(null);
        refuse(target.reason);
      }
    });
  };
  const rowElement = ({ space, terminal }: RailRow): HTMLElement | null => {
    if (terminal === null) return spaceButton(space);
    const list = spaceButton(space)?.closest('li[data-space-id]') ?? null;
    return [...(list?.querySelectorAll<HTMLElement>('li[data-term-id]') ?? [])]
      .find((each) => each.dataset['termId'] === terminal)?.querySelector<HTMLElement>('button.terminal-entry') ?? null;
  };
  /** Without `typed` the name it was given before is sent again, if there is one. */
  const renameSpace = async ({ space, session, settled }: EditedRow, typed: string | undefined): Promise<void> => {
    const say = (message: string): void => {
      if (mounted.current) sayAtRow({ space, terminal: null }, message);
    };
    const answer = await settled;
    const given = answer?.given ?? null;
    const name = typed ?? given;
    if (name === null) return;
    const current = currentHosts()?.hosts.find((host) => host.hostId === space.hostId);
    const target = managementTarget(current);
    if (managementPort === undefined || target === null || session === null || !sameSession(session, target.expected)) {
      say(`Couldn't rename it: ${target === null ? NOT_SENT : RECONNECTED}`);
      return;
    }
    // The row may change while Enter waits, and again while the request does.
    const ownNow = (): Settled['target'] => {
      const first = answer?.target ?? { reason: NOT_SENT };
      const host = currentHosts()?.hosts.find((entry) => entry.hostId === space.hostId);
      const listed = host?.spaces.find((entry) => sameSpace(entry.key, space));
      if ('reason' in first || answer === null || typeof answer.read === 'string' || host === undefined || listed === undefined) return first;
      return nameTarget(host, listed, answer.read.spaces, [first.space.id]);
    };
    const own = ownNow();
    if ('reason' in own) {
      say(`Couldn't rename it: ${own.reason}`);
      return;
    }
    const key = untoldKey(session, own.space.id);
    // What the row shows from here on is this name or the one it has now.
    const shown = current?.spaces.find((entry) => sameSpace(entry.key, space))?.name ?? name;
    const remember = (partial: boolean): void => {
      if (partial) untold.current.set(key, { shown, name });
      else untold.current.delete(key);
    };
    try {
      const reply = await managementPort.request(target, { type: 'rename', space: own.space.id, name }, { isCurrent: () => 'space' in ownNow() });
      if (reply.type === 'refused') say(`Couldn't rename it: ${reply.message}`);
      else if (reply.type === 'commit_unknown' || reply.type === 'rename_incomplete') {
        remember(true);
        say(reply.message);
      } else remember(false);
    } catch (cause) {
      const unsent = cause instanceof ManagementFailure && cause.effect === 'not_sent';
      if (!unsent) remember(true);
      const now = ownNow();
      say(`Couldn't rename it: ${unsent && 'reason' in now ? now.reason : errorText(cause)}`);
    }
  };
  const endRowName = (row: RailRow, text: string | null | undefined, how: RenameEnd): void => {
    if (editedRow === null || !sameRow(editedRow, row.space, row.terminal)) return;
    setEditedRow(null);
    if (how === 'key') focusRow.current = row;
    if (text === null) return;
    const { space, terminal } = row;
    const name = text?.trim();
    if (terminal === null) {
      void renameSpace(editedRow, name);
      return;
    }
    if (terminalActionPort === undefined || editedRow.session === null || name === undefined) return;
    terminalActionPort.renameTerminal(space.hostId, space.path, terminal, name, editedRow.session).catch((cause: unknown) => {
      if (mounted.current) sayAtRow({ space, terminal }, `Couldn't rename it: ${errorText(cause)}`);
    });
  };
  useEffect(() => {
    const row = focusRow.current;
    if (editedRow !== null || row === null) return;
    focusRow.current = null;
    rowElement(row)?.focus();
  }, [editedRow]);
  // A row that leaves the list takes its field along, and the focus that was in it. So does another
  // session: the same row may then be another core's.
  useEffect(() => {
    if (editedRow === null) return;
    const { space, terminal, session } = editedRow;
    const host = snapshot?.hosts.find((entry) => entry.hostId === space.hostId);
    const now = host === undefined ? null : terminal === null ? managementTarget(host)?.expected ?? null : actionSessionOf(host);
    const listed = snapshot?.hosts.flatMap((host) => host.spaces).find((entry) => sameSpace(entry.key, space));
    const there = listed !== undefined && (terminal === null || listed.terminals.some((each) => each.id === terminal));
    const same = now !== null && session !== null && sameSession(now, session);
    if (there && same && !(terminal === null && standsForAnother(listed, editedRow.herdr))) return;
    setEditedRow(null);
    if (there) {
      const reason = same ? ANOTHER_SPACE : now !== null ? RECONNECTED : host !== undefined && !isConnected(host) ? `${host.name} isn't connected` : NOT_SENT;
      sayAtRow(editedRow, `Couldn't rename it: ${reason}`);
    }
    // The field still has the focus: its row gets it once it is back.
    if (there && document.activeElement?.classList.contains('rail-name') === true) focusRow.current = editedRow;
    else if (focusIsNowhere()) (spaceButton(space) ?? managementTrigger.current)?.focus();
  }, [editedRow, snapshot]);

  const [railRequest, setRailRequest] = useState<RailRequest | null>(null);
  const runRailRequest = (request: RailRequest): void => {
    const { space } = request;
    if (request.kind === 'add-terminal') openAddTerminal(space);
    else if (request.kind === 'take-input') takeInput(space, request.terminal);
    else if (request.kind === 'rename') editRowName({ space, terminal: request.terminal }, request.session);
    else if (request.kind === 'stop-events') stopEvents(space, request.terminal, request.session);
    else onTerminalAction(space, request.terminal, request.action, request.opener, request.session);
  };
  /** Selects the request's space first, where it is not in view. */
  const askInRail = (request: RailRequest): void => {
    if (selected !== null && sameSpace(selected, request.space)) {
      runRailRequest(request);
      return;
    }
    if (request.kind === 'take-input') {
      endChoices();
      selectTerminal(request.space, request.terminal);
    } else selectSpaceFromPalette(request.space);
    setRailRequest(request);
  };
  useEffect(() => {
    if (railRequest === null) return;
    if (selected === null || !sameSpace(selected, railRequest.space)) setRailRequest(null);
    else if (layout.error !== null || (layout.snapshot !== null && (railRequest.kind !== 'take-input' || restoredTiles !== null))) {
      setRailRequest(null);
      runRailRequest(railRequest);
    }
  }, [railRequest, selected, layout.snapshot, layout.error, restoredTiles]);

  const railActions: RailActions = {
    onSpaceMenu: (space) => { if (managementViewRef.current === null) void readHerdrSpaces(space); },
    closing: closingOf,
    onCloseSpace: askCloseSpace,
    onAddTerminal: spawnPort === undefined ? undefined : (space) => askInRail({ kind: 'add-terminal', space }),
    tileRefusal: (terminal) => {
      const instance = terminalTabs?.backend?.instance ?? null;
      const tab = instance === null ? null : terminalTabId(instance, terminal);
      if (!layoutEditable || shownLayoutTab === null || restoredTiles === null) return "The layout can't be changed now";
      if (tab === null) return UNPINNABLE;
      return [...layoutTiles(shownLayoutTab.root).values()].some((tile) => tile.panels.includes(tab)) ? ALREADY_OPEN : null;
    },
    onShowInFocusedTile: showInFocusedTile,
    renamingSpace: renamingSpaceOf,
    onRename: (row, session, anew) => {
      const { space, terminal } = row;
      if (terminal === null) editRowName(row, session, anew);
      // The host renames a terminal only in the space it is watched for.
      else if (session !== null) askInRail({ kind: 'rename', space, terminal, session });
    },
    renamed: editedRow,
    onRenamed: endRowName,
    renameFault: (row) => renameFaults.get(railRowId(row)) ?? null,
    onRenameFault: sayAtRow,
    onTakeInput: (space, terminal) => askInRail({ kind: 'take-input', space, terminal }),
    onStopEvents: (space, terminal, session) => askInRail({ kind: 'stop-events', space, terminal, session }),
    onEnd: terminalActionPort === undefined ? undefined
      : (space, terminal, action, opener, session) => askInRail({ kind: 'action', space, terminal, action, opener, session }),
    onCopy: (text, what) => {
      Promise.resolve(navigator.clipboard?.writeText(text) ?? Promise.reject(new Error('there is no clipboard here'))).catch((cause: unknown) => {
        if (mounted.current) setPanelActionError(`Couldn't copy the ${what}: ${errorText(cause)}`);
      });
    },
  };
  const paletteClosing = selected === null || !hostConnected ? null : closingOf(selected);
  const paletteRenaming = selected === null || !hostConnected ? null : renamingSpaceOf(selected);

  // The end question is dropped, as a Cancel, once its terminal stops running or leaves the list,
  // its host isn't connected, or the list stops being a live one of the session that showed it (a
  // new connection, even one never rendered offline, or a new backend instance). The render checks
  // the same thing, so a stale question is never drawn while the effect is pending.
  const shownEndQuestion =
    confirmEnd !== null && endQuestionStillMatches(snapshot, confirmEnd) && recoveryStillMatches(confirmEnd) ? confirmEnd : null;
  useEffect(() => {
    setConfirmEnd((question) =>
      question !== null && (!endQuestionStillMatches(snapshot, question) || !recoveryStillMatches(question)) ? null : question,
    );
  }, [snapshot, selected, layout.layoutSession, layout.snapshot, layout.error]);

  const showFields = useCallback((space: SpaceKey, panel: string) => {
    const shown = showActiveRecord(document.querySelector(`.tile-body > .data-panel[data-panel-id="${CSS.escape(panel)}"]`));
    setTabNotice(shown ? null : { space: spaceKeyId(space), text: 'The panel has no record to show more of now.' });
  }, []);
  const palettePanels = useMemo<PalettePanels | null>(() => {
    if (selected === null || shownLayout === null || shownLayoutTab === null) return null;
    const hostName = findHostName(snapshot, selected.hostId);
    const tabActions = layoutEditable
      ? {
          shown: shownLayoutTab.id,
          add: shownLayout.tabs.length < MAX_LAYOUT_TABS,
          close: shownLayout.tabs.length > 1,
        }
      : undefined;
    const otherTabs = shownLayout.tabs.flatMap((tab, index) =>
      tab.id === shownLayoutTab.id ? [] : [{ id: tab.id, label: layoutTabLabel(tab, index) }]);
    if (!hostConnected || layout.panels === null || !layout.panels.connected || panelList === null) {
      // Without a panel list there is nothing to offer but the layout tabs, which switch regardless.
      return otherTabs.length === 0 && tabActions === undefined ? null : {
        space: selected, hostName, panels: [], closedPanels: [], tiles: new Map(), focused: null,
        editable: false, otherTabs, tabActions,
      };
    }
    const tiles = new Map<string, string>();
    for (const [id, tile] of allTiles(shownLayout.tabs)) {
      for (const panel of tile.panels) tiles.set(panel, id);
    }
    const { root } = shownLayoutTab;
    const all = layoutTiles(root);
    const focusedId = restoredTiles?.focusedTile ?? null;
    const focusedTileData = focusedId === null ? undefined : all.get(focusedId);
    const panel =
      focusedId === null || focusedTileData === undefined
        ? null
        : shownPanel({ id: focusedId, ...focusedTileData }, restoredTiles?.activeTabs ?? NO_TABS);
    const terminalEntry =
      panel === null || terminalTabs === null ? null : terminalTabEntry(panel, terminalTabs);
    return {
      space: selected,
      hostName,
      otherTabs,
      tabActions,
      panels: panelList.panels,
      closedPanels: panelList.closedPanels,
      tiles,
      focused:
        focusedId === null || panel === null
          ? null
          : {
              tile: focusedId,
              panel,
              ...(terminalEntry === null ? {} : { label: terminalTabLabel(panel, terminalEntry) }),
            },
      focusedTile: focusedTileData === undefined ? null : focusedId,
      tracker: hasTracker,
      web: webPages !== undefined,
      canMove: {
        tab:
          focusedId !== null && panel !== null &&
          hasMoveTarget(shownLayout.tabs, { kind: 'tab', tile: focusedId, panel }),
        tile:
          focusedId !== null && panel !== null &&
          hasMoveTarget(shownLayout.tabs, { kind: 'tile', tile: focusedId, shown: panel }),
      },
      editable: layoutEditable,
    };
  }, [selected, shownLayout, shownLayoutTab, hostConnected, layout.panels, panelList, restoredTiles, snapshot, layoutEditable, hasTracker, webPages, terminalTabs]);

  // Counts the records panels the user asked the modal for, so that the queue is made anew.
  const [modalAsked, setModalAsked] = useState(0);
  // The newest first-seen is the one the modal shows, once it is free.
  const askModal = (space: SpaceKey, panel: string) => {
    const id = spaceKeyId(space);
    closedWithTab.current.get(id)?.closed.delete(panel);
    const seen = firstSeen.current.get(id);
    seen?.set(panel, Math.max(now(), ...seen.values()) + 1);
    setModalAsked((asked) => asked + 1);
  };
  const modalQueue = useMemo(() => {
    if (selectedId === null || shownLayout === null) return [];
    let tabMemory = closedWithTab.current.get(selectedId);
    if (tabMemory === undefined) {
      tabMemory = emptyClosedWithTab();
      closedWithTab.current.set(selectedId, tabMemory);
    }
    const inLayout = noteLayoutTabs(
      tabMemory, shownLayout.tabs, layout.panels?.authoritative === true ? panelList : null,
    );
    let seen = firstSeen.current.get(selectedId);
    if (seen === undefined) {
      seen = new Map();
      firstSeen.current.set(selectedId, seen);
    }
    noteFirstSeen(seen, panelList, inLayout, now());
    const prefix = `${selectedId}/`;
    for (const id of seen.keys()) {
      if (!modalShowings.current.has(prefix + id)) modalShowings.current.set(prefix + id, ++nextShowing.current);
    }
    if (panelList !== null) {
      const live = new Set(panelList.panels.filter((panel) => panel.state !== 'removed').map((panel) => panel.id));
      for (const key of [...modalShowings.current.keys()]) {
        if (key.startsWith(prefix) && !live.has(key.slice(prefix.length))) modalShowings.current.delete(key);
      }
    }
    return recordsModalQueue(panelList, inLayout, seen);
  }, [selectedId, shownLayout, layout.panels?.authoritative, panelList, now, modalAsked]);
  // The modal is drawn only over a live layout of a connected host: offline, its scrim would cover
  // the rail with Pin and Close both dead. It comes back from the list once the host reconnects.
  const modalLive = hostConnected && layout.snapshot !== null && layout.panels?.connected === true;
  // While the box of the modal's panel is open the modal stays on it, so that what is typed never
  // ends up elsewhere. A panel removed meanwhile stays for its text.
  const heldPanel = selectedId === null ? undefined : modalHeld.current.get(selectedId);
  const heldState = (): string => {
    if (threads === undefined || selected === null || heldPanel === undefined) return '';
    const entry = threads.store.entry(selected, heldPanel.id);
    return entry.open ? String(draftOf(entry) !== '') : '';
  };
  const held = useSyncExternalStore(threads?.store.subscribe ?? subscribeToNoThreads, heldState);
  const heldQueued = held === '' ? undefined : modalQueue.find((panel) => panel.id === heldPanel?.id);
  const modalGone = heldPanel !== undefined && heldQueued === undefined && held === 'true'
    && layout.panels?.authoritative === true && panelList !== null
    && !panelList.panels.some((panel) => panel.id === heldPanel.id && panel.state !== 'removed')
    && !panelList.closedPanels.some((panel) => panel.id === heldPanel.id);
  // Text kept for a removed panel that no tile can show any more gets the modal too.
  const tileIds = new Set(shownLayout === null ? [] : [...allTiles(shownLayout.tabs).keys()]);
  const homeless = useSyncExternalStore(threads?.store.subscribe ?? subscribeToNoThreads, () =>
    selected === null ? '' : (threads?.store.goneHomeless(selected, tileIds) ?? ''));
  // It never takes the place of a panel whose box or list is open: it waits as a line above that.
  const nextBusy = useSyncExternalStore(threads?.store.subscribe ?? subscribeToNoThreads, () =>
    selected !== null && modalQueue[0] !== undefined && (threads?.store.busy(selected, modalQueue[0].id) ?? false));
  const goneSummary = modalGone ? heldPanel : homeless === '' || nextBusy ? undefined : (
    heldPanel?.id === panelOfName(homeless)
      ? { ...heldPanel, id: homeless, title: heldPanel.title ?? heldPanel.id }
      : goneStub(homeless));
  const modalFree = panelPort !== undefined && selected !== null && modalLive
    && managementView === null && pluginsView === null && !aboutOpen && !setupOpen && shownEndQuestion?.recovery === undefined;
  const recordsCandidate = modalFree ? (heldQueued ?? goneSummary ?? modalQueue[0] ?? null) : null;
  const modalPanel = detail?.claimed === true || trackerPopup.opened !== null ? null : recordsCandidate;
  const goneShown = modalPanel !== null && modalPanel === goneSummary;
  if (selected !== null && selectedId !== null && modalPanel !== null && !goneShown) {
    modalHeld.current.set(selectedId, modalPanel);
  }
  const panelPress = usePanelPress({
    hosts: snapshot?.hosts ?? NO_HOSTS,
    selectedRef,
    endChoices: endTabChoices,
    selectSpace,
    threads,
    live: layout.snapshot === null || shownLayoutTab === null || panelList === null
      || layout.panels?.connected !== true || !layout.panels.authoritative
      ? null
      : { tabs: layout.snapshot.tabs, shown: shownLayoutTab, panels: panelList, readOnly: layout.snapshot.readOnly },
    focusedTile: restoredTiles?.focusedTile ?? null,
    modalPanel: modalPanel?.id ?? null,
    presses,
    version: pressVersion,
    landPress,
    addPanel,
    sendReopen,
    askModal,
    openFile: (press, path) => {
      if (panelPort === undefined || shownLayoutTab === null) {
        presses.refuse(press, READ_ONLY_TITLE);
        return;
      }
      const { space } = press;
      const tile = focusedTileOf(storedSpaceState(statesRef.current.get(space.hostId), space.path), shownLayoutTab);
      presses.send(press);
      panelPort.openFile(space.hostId, space.path, path, tile).then(
        (panel) => {
          press.panel = panel;
          presses.replied(press);
        },
        (cause: unknown) => presses.refuse(press, errorText(cause)),
      );
    },
  });

  const trackerView = useTrackerView(snapshot?.hosts ?? NO_HOSTS, now, threads?.idleSince);
  const itemPresses = useItemPresses({ view: trackerView, port: terminalActionPort, openUrlPort, onShowLink: panelPress.onLink });
  const { answers, errors: answerErrors } = useTrackerAnswers({ view: trackerView, shown: trackerPopup.opened?.entry.key ?? null, port: terminalActionPort });

  const modalOpen =
    aboutOpen || setupOpen || detail !== null || trackerPopup.opened !== null || shownQuestion !== null || shownTabQuestion !== null || shownEndQuestion !== null || approveTarget !== null
    || modalPanel !== null || shownPicker !== null || shownChooser !== null || shownMovePicker !== null
    || managementView !== null || pluginsView !== null || quitAsked !== null || webModals > 0;
  overlaysBlockDetail.current = settingsOpen || aboutOpen || setupOpen || trackerPopup.opened !== null || shownQuestion !== null || shownTabQuestion !== null || shownEndQuestion !== null
    || approveTarget !== null || modalPanel !== null || shownPicker !== null || shownChooser !== null
    || shownMovePicker !== null || managementView !== null || pluginsView !== null || quitAsked !== null || webModals > 0;
  const modalOpenRef = useRef(modalOpen);
  modalOpenRef.current = modalOpen;
  const openSettings = useCallback(() => {
    if (activeDetail.current === null && managementViewRef.current === null && pluginsViewRef.current === null) {
      setSettingsOpen(true);
    }
  }, []);
  const paletteShown = useRef(false);
  // Cmd+, opens Settings; while it, another dialog or the palette is open, it does nothing.
  const settingsShortcut = useCallback(() => {
    if (!modalOpenRef.current && !paletteShown.current) setSettingsOpen(true);
  }, []);
  useGlobalShortcut(',', settingsShortcut);
  // It takes the place of Settings; over another dialog it does nothing, as Cmd+, does.
  const openAbout = useCallback(() => {
    if (modalOpenRef.current) return;
    setSettingsOpen(false);
    setAboutOpen(true);
  }, []);
  // Chosen in the palette, About takes its place; the app menu's is no choice there.
  const about = useAbout(aboutPort, () => {
    if (!paletteShown.current) openAbout();
  });
  // On the same terms as About.
  const openSetup = useCallback(() => {
    if (modalOpenRef.current) return;
    setSettingsOpen(false);
    setSetupOpen(true);
  }, []);
  const setup = useSetup(setupPort, () => {
    if (!paletteShown.current) openSetup();
    // Its page shows the license.
  }, () => about?.noticeRead());
  // Until the app says whether it can, nothing offers it, nor the guide in its place.
  const setupUnknown = setup !== null && setup.state === null && setup.error === null;
  const canSetUp = setup !== null && setup.state !== null && setup.state.now.kind !== 'unavailable';

  // Cmd+Shift+[ and ] step along the layout tabs, wrapping. A dialog, the palette, a rename or a
  // drag keeps the tab.
  function stepLayoutTab(by: 1 | -1): void {
    const space = selectedRef.current;
    if (space === null || shownLayout === null || modalOpen || settingsOpen || shownRenaming !== null) return;
    if (document.querySelector('.palette-backdrop, [data-dragging="true"]') !== null) return;
    const tabs = layout.currentSnapshot(space)?.tabs ?? shownLayout.tabs;
    if (tabs.length < 2) return;
    const shown = shownTabOf(space, tabs).id;
    const next = tabs[(tabs.findIndex((tab) => tab.id === shown) + by + tabs.length) % tabs.length];
    if (next !== undefined) switchLayoutTab(next.id, 'step');
  }
  const stepRef = useRef(stepLayoutTab);
  stepRef.current = stepLayoutTab;
  const previousTabShortcut = useCallback(() => stepRef.current(-1), []);
  const nextTabShortcut = useCallback(() => stepRef.current(1), []);
  useGlobalShortcut('BracketLeft', previousTabShortcut, { shift: true, code: true });
  useGlobalShortcut('BracketRight', nextTabShortcut, { shift: true, code: true });

  function armDetail(
    scope: DetailScope, request: Extract<ViewSelectionChange, { reason: 'gesture' }> | RelatedRefChange,
  ): ArmedRelatedDetail | undefined {
    const gesture = request.detail;
    const related = request.reason === 'related';
    const sourceOwner = activeDetail.current;
    const sourceActivation = related ? request.detail.source.related.sourceActivation : undefined;
    const sourceIsActive = () => sourceActivation === undefined ? activeDetail.current === null
      : sourceOwner !== null && activeDetail.current === sourceOwner && sourceOwner.activation === sourceActivation
        && sourceOwner.isLive();
    if (gesture === undefined || (request.reason === 'gesture' && request.value === null)
      || panelPort?.beginDetail === undefined || !sourceIsActive() || overlaysBlockDetail.current || canvasAtGesture.current
      || focusIntentRef.current?.request.pending === true || document.querySelector('.palette-backdrop') !== null
      || !document.hasFocus() || document.activeElement !== gesture.element || !gesture.current()) return;
    const space = { hostId: scope.hostId, path: scope.space };
    const watching = layout.capturePanelWatch(space, scope.nativeSession);
    if (watching === null) return;
    const host = () => currentHosts()?.hosts.find((candidate) => candidate.hostId === scope.hostId);
    const connection = host()?.connectionNumber;
    const watch = () => {
      const latest = host();
      return selectedRef.current !== null && sameSpace(selectedRef.current, space) && watching()
        && latest !== undefined && isConnected(latest) && latest.connectionNumber === connection;
    };
    let origin: DetailOrigin;
    if (request.reason === 'related') {
      origin = sourceOwner !== null && detail?.owner === sourceOwner ? detail.origin
        : { kind: 'related', watch, space, panel: request.panelId, element: gesture.element };
    } else {
      const collection = viewRowSite(gesture.element);
      if (collection === undefined || request.value === null) return;
      origin = { kind: 'row', watch, space, panel: request.panelId, kindHash: request.kindHash, value: request.value, collection };
    }
    const serial = detailSerial.current;
    const route = ++nextDetailRoute.current;
    const intentIsCurrent = () => detailSerial.current === serial && watch() && document.hasFocus()
      && !overlaysBlockDetail.current && focusIntentRef.current?.request.pending !== true
      && document.querySelector('.palette-backdrop') === null;
    const controlIsCurrent = () => sourceIsActive() && gesture.current() && document.activeElement === gesture.element;
    if (gesture.via === 'enter') enterFence.current = true;
    let sent = false;
    let latest: readonly DetailView[] | undefined;
    const source = shownLayoutTab === null ? gesture.source : {
      ...gesture.source, layoutTab: shownLayoutTab.id,
      shownPanels: panelsInSight(shownLayoutTab, restoredTiles?.activeTabs ?? NO_TABS),
    };
    const owner = panelPort.beginDetail(scope, source, (views) => {
      latest = views;
      if (views.length === 0 && activeDetail.current === owner && relatedSources.current.has(owner)) {
        // The daemon retired the old handle, not the related intent waiting on its own receipt.
        activeDetail.current = null;
        setDetail((shown) => shown?.owner === owner ? null : shown);
        return;
      }
      setDetail((shown) => shown?.owner === owner ? { ...shown, views } : shown);
    }, related ? (outcome) => {
      if (!armed.current()) return;
      const message = outcome === 'unavailable' ? 'No detail is available for this related record.'
        : outcome === 'busy' ? 'The host is too busy to open this related record.'
          : outcome === 'not_ready' ? 'The related detail is not ready to open.' : null;
      if (message !== null) setRelatedNotice({ message, current: intentIsCurrent });
      else if (outcome === 'stale_source') armed.refuse('This link is no longer available.');
    } : undefined);
    const armed: ArmedRelatedDetail = {
      owner,
      watch: watching,
      current: () => pendingDetail.current === armed && intentIsCurrent() && (sent || controlIsCurrent()),
      admit() {
        if (!armed.current() || !controlIsCurrent()) return false;
        sent = true;
        if (sourceOwner !== null) relatedSources.current.add(sourceOwner);
        return true;
      },
      refuse(message) {
        if (request.reason === 'related' && intentIsCurrent()) request.refuse(message);
      },
      cancel() {
        if (pendingDetail.current !== armed) return;
        pendingDetail.current = null;
        owner.retire();
        setDetail((shown) => shown?.owner === owner && !shown.claimed ? null : shown);
      },
    };
    pendingDetail.current = armed;
    void owner.adopt(armed.current).then((views) => {
      if (!armed.current() || latest?.length === 0) return armed.cancel();
      setDetail({ route, owner, scope, origin, views: latest ?? views, claimed: false });
    }, () => armed.cancel());
    return armed;
  }

  function claimDetail(shown: DetailShowing): boolean {
    const pending = pendingDetail.current;
    const views = pending?.owner === shown.owner && pending.current() ? shown.owner.claim() : null;
    if (views === null) {
      if (pending?.owner === shown.owner) pending.cancel();
      else if (activeDetail.current !== shown.owner) setDetail((current) => current?.owner === shown.owner ? null : current);
      return false;
    }
    pendingDetail.current = null;
    activeDetail.current = shown.owner;
    endChoices();
    fenceTerminalRefocus(document);
    setDetail((current) => current?.owner === shown.owner ? { ...current, views, claimed: true } : current);
    return true;
  }

  function closeDetail(shown: DetailShowing): void {
    if (activeDetail.current !== shown.owner) return;
    competeWithDetail();
    activeDetail.current = null;
    shown.owner.retire();
    if (selectedRef.current !== null && sameSpace(selectedRef.current, shown.origin.space)) {
      returnDetail.current = { origin: shown.origin, serial: detailSerial.current };
    }
    setDetail(null);
  }

  useLayoutEffect(() => {
    if (pendingDetail.current?.current() === false) pendingDetail.current.cancel();
    if (relatedNotice !== null && !relatedNotice.current()) setRelatedNotice(null);
    if (detail === null || !detail.claimed) return;
    if (error !== null || snapshot === null || selectedRef.current === null || !sameSpace(selectedRef.current, detail.origin.space)) {
      activeDetail.current = null;
      detail.owner.retire();
      setDetail(null);
    } else if (!detail.origin.watch()) detail.owner.retire();
  });

  useLayoutEffect(() => {
    const queued = returnDetail.current;
    const canvas = shell.current;
    if (detail !== null || pluginsView !== null || queued === null || canvas === null) return;
    returnDetail.current = null;
    const { origin, serial } = queued;
    const currentSpace = () => detailSerial.current === serial && selectedRef.current !== null
      && sameSpace(selectedRef.current, origin.space) && document.hasFocus()
      && activeDetail.current === null && focusIntentRef.current?.request.pending !== true
      && shell.current === canvas && canvas.isConnected;
    if (!currentSpace()) return;
    if (!origin.watch()) {
      canvas.focus({ preventScroll: true });
      return;
    }
    const current = () => currentSpace() && origin.watch();
    if (origin.kind === 'related') {
      const panel = [...canvas.querySelectorAll<HTMLElement>('.data-panel[data-panel-id]')].find((node) =>
        node.dataset.panelId === origin.panel && viewElementIsLive(node));
      // The link can stay visible but be disabled in place (no tabindex), so try each target and
      // keep the first that actually takes focus: the link, then its panel, then the canvas.
      const link = canvas.contains(origin.element) && viewElementIsLive(origin.element) ? origin.element : undefined;
      for (const target of [link, panel, canvas]) {
        if (target === undefined) continue;
        target.focus({ preventScroll: true });
        if (document.activeElement === target) return;
      }
      return;
    }
    const findOrigin = () => {
      // Panel IDs are unique in this space's layout, even when a panel moves between tiles.
      const panel = [...canvas.querySelectorAll<HTMLElement>('.data-panel[data-panel-id]')].find((node) =>
        node.dataset.panelId === origin.panel && viewElementIsLive(node));
      const draw = [...(panel?.querySelectorAll<HTMLElement>('[data-view-phase="drawn"]') ?? [])].find((node) =>
        node.dataset.kindHash === origin.kindHash && viewElementIsLive(node));
      return { panel, collection: draw === undefined ? null : findViewRows(draw, origin.collection) };
    };
    const fallback = () => {
      if (!current()) return;
      const { panel, collection } = findOrigin();
      if (collection !== null && focusViewRowsControl(collection)) return;
      (panel ?? canvas).focus({ preventScroll: true });
    };
    const { collection } = findOrigin();
    if (collection === null || !restoreViewRow(collection, origin.value, current, fallback)) fallback();
  }, [detail, pluginsView]);

  const retry = useCallback((name: string) => void port.retryHost(name), [port]);
  const shownDetail = detail !== null && (detail.claimed
    || (pendingDetail.current?.owner === detail.owner && pendingDetail.current.current())) ? detail : null;
  const relatedMessage = relatedNotice?.current() === true ? relatedNotice.message : null;
  const relatedDetail = selected !== null && panelPort?.beginDetail !== undefined ? {
    request: (request: RelatedRefChange) => selections.related(selected, request, armDetail),
  } : undefined;

  if (error !== null) return <p role="alert">Cannot reach the Combine backend: {error}</p>;
  if (snapshot === null) return null;

  const stateErrors = snapshot.hosts.flatMap((host) => {
    const message = host.hostId === null ? null : (states.get(host.hostId)?.error ?? null);
    return message === null ? [] : [`Client state for ${host.name}: ${message}`];
  });
  stateErrors.push(...writeErrors.values());
  const renderManagementNotices = (messageOnly = false) => spaceManagementPort === undefined ? null : spaceNotices.map(({ id, notice }) => (
    <SpaceManagementNotice
      key={id}
      notice={notice}
      snapshot={snapshot}
      currentHosts={currentHosts}
      port={spaceManagementPort}
      messageOnly={messageOnly}
      onDismiss={() => setSpaceNotices((current) => current.filter((entry) => entry.id !== id))}
      onManage={() => {
        const host = currentHosts()?.hosts.find((candidate) => candidate.hostId === notice.target.hostId);
        if (managementTarget(host)?.expected.instance !== notice.target.expected.instance) return;
        openManagement('manage', notice.target.hostId, document.activeElement instanceof HTMLElement ? document.activeElement : null);
      }}
      canEnd={terminalActionPort !== undefined}
      isWatched={watchedForRecovery}
      onNavigate={(recovery) => {
        const question = currentRecovery(recovery);
        if (question !== null) openAndView(question.space, question.terminal);
      }}
      onEnd={askRecoveryEnd}
    />
  ));
  const defaultManagementHost = () => {
    const host = currentHosts()?.hosts.find((candidate) => candidate.hostId === selectedRef.current?.hostId);
    return host !== undefined && isConnected(host) ? host.hostId : null;
  };

  const activeSummary = terminalTabs === null || terminalTabs.activeTerminal === null
    ? null : (terminalTabs.terminals.get(terminalTabs.activeTerminal) ?? null);
  const trackerProps = {
    view: trackerView,
    presses: itemPresses,
    goneQuestion: panelPress.gone,
    answerErrors,
    now,
  };

  return (
    <TerminalLookContext.Provider value={look.terminal}>
    <div className="shell-layers" inert={quitAsked !== null}>
    <div className="shell" ref={shell} inert={detail?.claimed === true || trackerPopup.opened !== null || managementView !== null || pluginsView !== null} tabIndex={-1}>
      <SpaceRail
        snapshot={snapshot}
        selected={selected}
        port={port}
        readOnlySpaces={layout.readOnlySpaces}
        onSelect={selectSpaceFromRail}
        active={activeTerminals}
        onSelectTerminal={openAndView}
        allSpaces={allSpaces}
        onToggleAllSpaces={() => setAllSpaces((on) => !on)}
        seen={agent.seen}
        onTerminalAction={terminalActionSpace === null ? undefined : onTerminalAction}
        busyTerminals={busyTerminals}
        onOpenSettings={openSettings}
        onSetUp={canSetUp ? openSetup : undefined}
        onGuide={openUrlPort === undefined || setupUnknown ? undefined : () => void openUrlPort.openUrl(guideUrl('start'))}
        onNewerApp={openUrlPort === undefined ? undefined : () => void openUrlPort.openUrl(RELEASES_URL)}
        rails={rails}
        onMoveSpaces={moveSpaces}
        onToggleHost={toggleHost}
        actions={railActions}
        tracker={hasTracker ? (
          <TrackerSection {...trackerProps} space={selected} onOpen={trackerPopup.openFromRail} state={trackerRail} onState={setTrackerRail} />
        ) : undefined}
        testing={{ tests: agentTests.tests, watched: agentTests.watched?.test ?? null, onWatch: agentTests.watch }}
        waitingIn={hasTracker ? trackerView.waitingIn : undefined}
        onShowWaiting={(space, opener) => {
          // As the palette does: they look at what waits, so no terminal takes the focus.
          selectSpaceFromPalette(space);
          setTrackerRail(showWaiting);
          const first = waitingRows(trackerView, space)[0];
          if (first !== undefined) trackerPopup.openWaiting(space, first, opener);
        }}
        notices={
          <>
            {(spaceManagementPort !== undefined || pluginManagementPort !== undefined) && (
              <div className="space-management__triggers">
                {spaceManagementPort !== undefined && (
                  <>
                    <button type="button" data-testid="space-new" onClick={(event) =>
                      openManagement('new', defaultManagementHost(), event.currentTarget)}>New space…</button>
                    <button ref={managementTrigger} type="button" data-testid="space-manage"
                      aria-label="Manage spaces…" title="Manage spaces…" onClick={(event) =>
                        openManagement('manage', defaultManagementHost(), event.currentTarget)}>Manage…</button>
                  </>
                )}
                {pluginManagementPort !== undefined && (
                  <button ref={pluginsTrigger} type="button" data-testid="plugins-open" onClick={(event) =>
                    openPlugins(defaultManagementHost(), elementOrTrigger(event.currentTarget))}>Plugins…</button>
                )}
              </div>
            )}
            {managementView === null && renderManagementNotices()}
            <Notices
              notices={agent.notices}
              onOpen={(notice) => openAndView(notice.space, notice.terminalId)}
              onDismiss={agent.dismiss}
            />
            {about !== null && <LicenseNotice due={about.noticeDue} onAbout={openAbout} onClose={about.closeNotice} />}
          </>
        }
        addTerminal={
          spawnPort === undefined ? undefined : (
            <AddTerminalMenu
              port={spawnPort}
              snapshot={snapshot}
              selected={selected}
              onSpawned={autoOpen.activateWhenListed}
              openRequest={addTerminalRequest}
            />
          )
        }
      />
      {shownLayout === null && layout.error !== null && (
        <p className="layout-error" role="alert">
          {layout.error}
        </p>
      )}
      {shownLayout !== null && shownLayoutTab !== null && restoredTiles !== null && (
        <TileTree
          layout={shownLayout}
          tab={shownLayoutTab}
          strip={(
            <LayoutTabs
              tabs={shownLayout.tabs}
              shown={shownLayoutTab.id}
              lockedTitle={offline !== null ? OFFLINE_TITLE[offline] : shownLayout.readOnly ? READ_ONLY_TITLE : undefined}
              renaming={shownRenaming}
              keepTabs={sentName?.space === selectedId}
              marked={marked}
              announcement={announcement?.space === selectedId ? announcement.text : ''}
              onMove={moveLayoutTab}
              onChoose={(tab) => switchLayoutTab(tab, 'choose')}
              onAdd={() => addLayoutTab('strip')}
              onRename={startRename}
              onRenamed={endRename}
              onClose={closeLayoutTab}
            />
          )}
          tabPanel={showsTabs(shownLayout.tabs, shownRenaming) || sentName?.space === selectedId
            ? { id: TAB_PANEL_ID, labelledBy: SHOWN_TAB_ID } : null}
          tabNotice={tabNotice?.space === selectedId ? tabNotice.text : null}
          notice={selections.notice ?? layout.notice}
          relatedNotice={detail?.claimed === true ? null : relatedMessage}
          leftComments={detailComments !== undefined && selected !== null && <LeftComments offer={detailComments} space={selected} />}
          error={layout.error}
          focusedTile={restoredTiles.focusedTile}
          activeTabs={restoredTiles.activeTabs}
          onFocus={focusTile}
          onFocusIn={noteFocusIn}
          onSelectTab={selectTab}
          onSplit={splitTile}
          onAddPanel={(tile) => selected !== null && openChooser(selected, tile, enterDown.current)}
          onClose={layout.close}
          onMove={moveTo}
          tabTile={(tab) => focusedTileOf(
            selected === null ? undefined : storedSpaceState(statesRef.current.get(selected.hostId), selected.path),
            tab,
          )}
          onHoldTab={(tab) => switchLayoutTab(tab, 'hold')}
          onSetRatio={layout.setRatio}
          terminalPort={terminalPort}
          tracker={!hasTracker || selected === null ? undefined : (
            <TrackerTile
              {...trackerProps}
              onOpen={trackerPopup.openFromTile}
              onShowTerminal={openFromTrackerTile}
              onShowSpace={selectSpaceFromRail}
              onShowQuestion={panelPress.onQuestion}
              space={selected}
              selected={activeSummary}
              state={trackerTile}
              onState={setTrackerTile}
            />
          )}
          webPages={webPages}
          web={webPages === undefined || selected === null ? undefined : (tile) => (
            <WebTile
              pages={webPages}
              apps={windowPages?.apps}
              nameOfHost={(hostId) => findHostName(snapshot, hostId)}
              severalHosts={(snapshot?.hosts.length ?? 0) > 1}
              space={selected}
              list={panelList}
              host={{ name: findHostName(snapshot, selected.hostId), connected: hostConnected }}
              chosen={webChosen.get(spaceKeyId(selected)) ?? null}
              onChoose={(entry) => setWebChosen((current) => new Map(current).set(spaceKeyId(selected), entry))}
              onClose={layoutEditable ? (panel, opener) => closePanel(selected, null, panel, opener) : undefined}
              onReopen={layoutEditable ? (panel) => reopenPanel(selected, panel, tile) : undefined}
              onFocusTile={() => focusTile(tile)}
              onModal={onWebModal}
              openUrlPort={openUrlPort}
            />
          )}
          terminalTabs={terminalTabs}
          onSelectActiveTerminal={selectActiveTerminal}
          onRepinTerminal={repinTerminal}
          onPickTerminal={focusPickedTerminal}
          focusTarget={focusTarget}
          space={selected}
          panels={layout.panels}
          pageAttempts={layout.pageAttempts}
          settings={layout.plugins?.settings ?? null}
          reviews={{ announced: layout.reviews, plugins: layout.plugins }}
          residents={residents}
          onOpenTerminal={(terminal, panel) => selected !== null && openAndView(selected, terminal, panel)}
          offline={offline}
          actionError={panelActionError}
          busyPanels={busyPanels}
          onCloseTab={(tile, panel, opener) => selected !== null && closePanel(selected, tile, panel, opener)}
          onPinPanel={(panel) => selected !== null && pinPanel(selected, panel)}
          onShowInstead={!layoutEditable || !hostConnected || panelPort === undefined ? null : (tile, reference) => {
            if (selected !== null) openPicker(selected, tile, enterDown.current, false, null, reference);
          }}
          onReviewApprove={(panel) => selected !== null && setApproveTarget({ space: selected, panel })}
          {...(pluginManagementPort === undefined ? {} : {
            onReviewSources: (target: PluginTarget, invoker: HTMLButtonElement) => {
              if (selected === null) return;
              const panel = invoker.closest<HTMLElement>('.data-panel[data-panel-id], .view-panel[data-panel-id]')?.dataset.panelId;
              openPlugins(selected.hostId, () => {
                if (invoker.isConnected) return invoker;
                const drawn = [...(shell.current?.querySelectorAll<HTMLElement>('.data-panel[data-panel-id], .view-panel[data-panel-id]') ?? [])]
                  .find((node) => node.dataset.panelId === panel);
                return drawn ?? pluginsTrigger.current;
              }, { type: 'sources', target });
            },
          })}
          storedTable={storedTable}
          onTableView={saveTableView}
          storedView={storedView}
          onPanelView={savePanelView}
          {...(selected === null ? {} : { viewSelection: selections.view(selected, layout.panels?.session ?? 0, armDetail) })}
          {...(relatedDetail === undefined ? {} : { relatedDetail })}
          {...(panelPort === undefined ? {} : { panelPort })}
          threads={threads}
          {...(openUrlPort === undefined ? {} : { openUrlPort })}
          {...(createAdapter === undefined ? {} : { createAdapter })}
        />
      )}
      <CommandPalette
        snapshot={snapshot}
        onChoose={({ kind }) => {
          // `switchLayoutTab` says itself what a change of the layout tab ends.
          if (kind !== 'go-to-tab') presses.retire();
        }}
        onSelectSpace={selectSpaceFromPalette}
        onSelectTerminal={openAndView}
        tests={agentTests.tests}
        onWatchTest={agentTests.watch}
        onRetryHost={retry}
        onGoToTab={(_space, tab) => switchLayoutTab(tab, 'palette')}
        onNewTab={() => addLayoutTab('palette')}
        onRenameTab={(_space, tab) => startRename(tab)}
        onCloseTab={(_space, tab, opener) => closeLayoutTab(tab, opener)}
        panels={palettePanels}
        onShowPanel={showPanel}
        onClosePanel={closeShownPanel}
        onPinPanel={pinPanel}
        onShowFields={showFields}
        onReopenPanel={reopenPanel}
        onShowActiveTerminal={(space, tile) => showTabHere(space, tile, ACTIVE_TERMINAL_TAB)}
        onShowTracker={(space, tile) => showTabHere(space, tile, TRACKER_TAB)}
        onShowWeb={(space, tile) => showTabHere(space, tile, WEB_TAB)}
        onMovePanel={(space, tile, panel, opener) => openMovePicker(space, { kind: 'tab', tile, panel }, opener)}
        onMoveTile={(space, tile, opener) => {
          const shown = palettePanels?.focused?.panel;
          if (shown !== undefined) openMovePicker(space, { kind: 'tile', tile, shown }, opener);
        }}
        addTerminal={addTerminalSpace}
        onAddTerminal={openAddTerminal}
        closeSpace={selected === null || paletteClosing === null ? null : { space: selected, ...paletteClosing }}
        onCloseSpace={(space, opener) => askCloseSpace(space, spaceButton(space), opener === 'key')}
        renameSpace={selected === null || paletteRenaming === null ? null : { space: selected, ...paletteRenaming }}
        onRenameSpace={(space) => {
          const reason = renamingSpaceOf(space)?.reason ?? null;
          if (reason === null) editRowName({ space, terminal: null }, null);
          else {
            changeHostRail(space.hostId, { collapsed: false });
            sayAtRow({ space, terminal: null }, `Can't rename it: ${reason}`);
          }
        }}
        onRenameTerminal={(space, terminal, session) => askInRail({ kind: 'rename', space, terminal, session })}
        onShown={() => { if (selected !== null && managementViewRef.current === null) void readHerdrSpaces(selected); }}
        onAddPanel={(space, tile, opener) => openChooser(space, tile, opener === 'key' && enterDown.current)}
        onOpenFile={openFilePicker}
        terminalActions={terminalActionSpace}
        onEndTerminal={askEnd}
        onRemoveTerminal={removeTerminal}
        onStopEvents={stopEvents}
        onOpenSettings={openSettings}
        {...(about === null ? {} : { onOpenAbout: openAbout })}
        {...(canSetUp ? { onOpenSetup: openSetup } : {})}
        blocked={modalOpen || settingsOpen}
        shownRef={paletteShown}
        spaceOrders={spaceOrders}
      />
      {shownEndQuestion !== null && (
        <ConfirmEndTerminal
          keyHeld={shownEndQuestion.keyHeld}
          onCancel={() => setConfirmEnd(null)}
          onConfirm={() => {
            setConfirmEnd(null);
            // Checked against the newest state received, which may be newer than this render: the
            // space and the terminal may have changed since the question opened.
            const { space, terminal, name, session } = shownEndQuestion;
            if (selectedIdRef.current !== spaceKeyId(space)) return;
            if (shownEndQuestion.recovery !== undefined) {
              void confirmRecoveryEnd(shownEndQuestion, shownEndQuestion.recovery);
              return;
            }
            if (!endQuestionStillMatches(snapshotRef.current, shownEndQuestion)) return;
            sendTerminalAction('end', space, terminal, name, session);
          }}
        >
          {shownEndQuestion.recovery !== undefined && (
            <>
              <p>{shownEndQuestion.name}</p>
              <DependentEndList dependents={shownEndQuestion.recovery.preview.dependents} label="Also ends, started from this terminal" />
            </>
          )}
        </ConfirmEndTerminal>
      )}
      {shownQuestion !== null && (
        <ConfirmClosePanel
          label={shownQuestion.label}
          lifetime={shownQuestion.lifetime}
          keyHeld={shownQuestion.keyHeld}
          unfinished={questionThread.thread?.requests.filter(isUnfinished).length ?? 0}
          drafts={unsentComments(questionThread)}
          onCancel={() => setConfirmClose(null)}
          onConfirm={() => {
            setConfirmClose(null);
            // Checked against the newest state received, which may be newer than this render: the
            // space, the layout and the panel may have changed since the question opened.
            const { space, panel, label, revision } = shownQuestion;
            if (selectedIdRef.current !== spaceKeyId(space)) return;
            const current = layout.currentSnapshot(space);
            if (current === null || current.readOnly) return;
            if (!questionStillMatches(layout.currentPanels(space), shownQuestion)) return;
            const keeps = shownQuestion.lifetime === 'persistent';
            sendPanelAction({ kind: 'close', revision, keeps }, space, panel, label);
          }}
        />
      )}
      {shownTabQuestion !== null && closingTarget !== undefined && (
        <ConfirmCloseTab
          label={layoutTabLabel(closingTarget, closingIndex)}
          named={closingTarget.name !== null}
          {...closingLoses(shownTabQuestion.holds)}
          keyHeld={shownTabQuestion.keyHeld}
          onCancel={() => setClosingTab(null)}
          onConfirm={() => {
            setClosingTab(null);
            if (selectedIdRef.current !== spaceKeyId(shownTabQuestion.space)) return;
            sendCloseTab(shownTabQuestion.space, shownTabQuestion.tab, shownTabQuestion.holds);
          }}
        />
      )}
      {modalPanel !== null && selected !== null && panelPort !== undefined && (
        <RecordsModal
          placement={popupPlacements.records}
          // One modal for a panel and for the text left of it, so that the box keeps the focus.
          key={`${spaceKeyId(selected)}/${panelOfName(modalPanel.id)}`}
          gone={goneShown}
          removed={goneShown || homeless === '' ? null : homeless}
          hostId={selected.hostId}
          space={selected.path}
          panel={modalPanel}
          waiting={modalQueue.length - (goneShown ? 0 : 1)}
          session={layout.panels?.session ?? 0}
          connected={layout.panels?.connected ?? false}
          port={panelPort}
          threads={threads}
          busy={busyPanels.has(modalPanel.id)}
          // Pin changes the layout; Close of a scratch panel doesn't, so it works in a read-only one.
          pinBlocked={layoutEditable ? null : READ_ONLY_TITLE}
          actionError={
            modalError !== null &&
            modalError.key === `${spaceKeyId(selected)}/${modalPanel.id}` &&
            modalShowings.current.get(modalError.key) === modalError.showing
              ? modalError.message
              : null
          }
          storedTable={storedTable(modalPanel.id)}
          onTableView={(value) => saveTableView(selected, modalPanel.id, value)}
          storedView={storedView(modalPanel.id)}
          onPanelView={(value) => savePanelView(selected, modalPanel.id, value)}
          onClose={(revision) => {
            if (!goneShown) {
              closeFromModal(selected, modalPanel.id, revision);
              return;
            }
            modalHeld.current.delete(spaceKeyId(selected));
            threads?.store.discard(selected, modalPanel.id);
          }}
          onPin={() => pinFromModal(selected, modalPanel.id)}
          {...(openUrlPort === undefined ? {} : { openUrlPort })}
        />
      )}
      {shownChooser !== null && (
        <TileChooser
          key={`${spaceKeyId(shownChooser.space)}/${shownChooser.tile}`}
          hostId={shownChooser.space.hostId}
          space={shownChooser.space}
          tile={shownChooser.tile}
          connected={hostConnected}
          describeNow={describeNow}
          describeLatest={describeLatest}
          keyHeld={shownChooser.keyHeld}
          waiting={chooserWaiting}
          left={chooserLeft}
          onLeft={(failure) => {
            setChooser(null);
            if (failure !== null) setPanelActionError(failure);
          }}
          onPlugin={(byKey, opener) => {
            setChooser(null);
            openPicker(shownChooser.space, shownChooser.tile, byKey && enterDown.current, shownChooser.awaitingSplit, opener);
          }}
          {...(!hasTracker ? {} : { tracker: trackerOption(shownLayoutTab?.root ?? null) })}
          onTracker={() => {
            setChooser(null);
            showTabHere(shownChooser.space, shownChooser.tile, TRACKER_TAB);
          }}
          {...(webPages === undefined ? {} : { web: webOption(shownLayoutTab?.root ?? null) })}
          onWeb={() => {
            setChooser(null);
            showTabHere(shownChooser.space, shownChooser.tile, WEB_TAB);
          }}
          onSpawned={(terminal, instance, stands) => {
            setChooser(null);
            const press = presses.begin({
              space: shownChooser.space, panel: null, layoutTab: shownLayoutTab?.id ?? null, lands: 'applied',
            }, stands);
            pinWhenListed({ space: shownChooser.space, tile: shownChooser.tile, terminal, instance, press });
          }}
          existing={chooserExisting}
          onPickExisting={(terminal, beforePin) => {
            if (!pinExistingTerminal(shownChooser.space, shownChooser.tile, terminal, chooserSession, beforePin)) {
              return false;
            }
            setChooser(null);
            return true;
          }}
          onSent={() => setChooser(null)}
          onClose={() => setChooser(null)}
          {...(spawnPort === undefined ? {} : { spawnPort })}
          {...(promptPort === undefined ? {} : { promptPort })}
        />
      )}
      {shownPicker?.kind === 'file' && shownLayoutTab !== null && panelPort !== undefined && (
        <FilePicker
          key={`${spaceKeyId(shownPicker.space)}/${shownPicker.tile}`}
          hostId={shownPicker.space.hostId}
          space={shownPicker.space.path}
          tile={shownPicker.tile}
          opener={shownPicker.opener}
          port={panelPort}
          onOpened={(panel) => panelPlaced(shownPicker.space, shownLayoutTab.id, panel)}
          onClose={() => setPicker(null)}
        />
      )}
      {shownPicker?.kind === 'panel' && shownLayoutTab !== null && panelPort !== undefined && (
        <PanelPicker
          key={`${spaceKeyId(shownPicker.space)}/${shownPicker.tile}`}
          hostId={shownPicker.space.hostId}
          space={shownPicker.space.path}
          tile={shownPicker.tile}
          listing={layout.plugins}
          port={panelPort}
          keyHeld={shownPicker.keyHeld}
          opener={shownPicker.opener}
          type={shownPicker.type}
          waiting={pickerWaiting ? 'Waiting for the new tile to be created…' : null}
          onPlaced={(panel) => void panelPlaced(shownPicker.space, shownLayoutTab.id, panel)}
          onClose={() => setPicker(null)}
          {...(pluginManagementPort === undefined ? {} : {
            onOpenPlugins: () => {
              const { space, tile, opener } = shownPicker;
              setPicker(null);
              openPlugins(space.hostId, () => elementOrTrigger(
                opener instanceof HTMLElement && opener.isConnected ? opener : addButtonOf(tile),
              )(), null, 'picker');
            },
          })}
        />
      )}
      {shownMovePicker !== null && layout.snapshot !== null && shownLayoutTab !== null && (
        <MovePicker
          source={shownMovePicker.source}
          groups={moveTargets(
            layout.snapshot.tabs,
            shownMovePicker.source,
            restoredTiles?.activeTabs ?? NO_TABS,
            shownLayoutTab.id,
          )}
          nameOf={tabName}
          keyHeld={shownMovePicker.keyHeld}
          onPick={pickMove}
          onClose={() => setMovePicker(null)}
        />
      )}
      {approveTarget !== null && panelPort !== undefined && selected !== null && sameSpace(approveTarget.space, selected) && (
        <ApproveSheet
          key={`${spaceKeyId(approveTarget.space)}/${approveTarget.panel}`}
          hostId={approveTarget.space.hostId}
          space={approveTarget.space.path}
          panel={approveTarget.panel}
          names={approvalNames(approveTarget.space.hostId)}
          port={panelPort}
          onClose={() => setApproveTarget(null)}
        />
      )}
      {settingsOpen && (
        <SettingsDialog controller={lookController} onClose={() => setSettingsOpen(false)} onAbout={about === null ? undefined : openAbout} />
      )}
      {aboutOpen && aboutPort !== undefined && about !== null && (
        <AboutDialog about={about.loaded} port={aboutPort} hosts={snapshot?.hosts ?? NO_HOSTS} onClose={() => setAboutOpen(false)} />
      )}
      {setupOpen && setup !== null && (
        <SetUpMac
          setup={setup}
          hosts={snapshot?.hosts ?? NO_HOSTS}
          hostsPath={snapshot?.config.path ?? 'hosts.json'}
          aboutPort={aboutPort}
          openUrlPort={openUrlPort}
          onRetryHost={retry}
          onNewSpace={spaceManagementPort === undefined ? undefined : (host) => {
            setSetupOpen(false);
            openManagement('new', host, null);
          }}
          onPlugins={pluginManagementPort === undefined ? undefined : (host) => {
            setSetupOpen(false);
            openPlugins(host, () => pluginsTrigger.current);
          }}
          unsentOn={(ids) => detailComments?.store.unsentOn(ids) ?? 0}
          onQuit={quitPort === undefined ? undefined : () => quitPort.quit()}
          onClose={() => setSetupOpen(false)}
        />
      )}
      {stateErrors.length > 0 && (
        <div className="client-state-error" role="alert">
          {stateErrors.map((message) => (
            <p key={message}>{message}</p>
          ))}
        </div>
      )}
      {agentTests.watched !== null && agentTests.live !== null && agentTestPort !== undefined && (
        <TestWindow {...agentTests.watched} tests={agentTests.tests} onWatch={agentTests.watch} port={agentTestPort} live={agentTests.live} placement={popupPlacements.test} now={now} onClose={agentTests.close} />
      )}
    </div>
    {managementView !== null && managementPort !== undefined && (
      <SpaceManagement
        key={managementView.id}
        initialMode={managementView.mode}
        initialHost={managementView.host}
        snapshot={snapshot}
        currentHosts={currentHosts}
        port={managementPort}
        isOpen={() => managementViewRef.current === managementView}
        enterHeld={() => enterDown.current}
        renderNotices={renderManagementNotices}
        newestNotice={spaceNotices[0]?.id}
        shellRecovery={shellRecovery}
        onNotice={reportSpaceNotice}
        onDismiss={dismissManagement}
        closing={managementView.closing}
        onSeveral={(host) => openManagement('manage', host, null)}
        onGone={(gone) => clearSpace(gone, managementView.closing?.space)}
      />
    )}
    {pluginsView !== null && pluginManagementPort !== undefined && (
      <Plugins
        key={pluginsView.id}
        initialHost={pluginsView.host}
        initialReview={pluginsView.review}
        snapshot={snapshot}
        currentHosts={currentHosts}
        port={pluginManagementPort}
        isOpen={() => pluginsViewRef.current === pluginsView}
        enterHeld={() => enterDown.current}
        onDismiss={dismissPlugins}
      />
    )}
    {trackerPopup.opened !== null && (
      <TrackerPopup
        opened={trackerPopup.opened.entry}
        view={trackerView}
        presses={itemPresses}
        answers={answers}
        through={trackerPopup.opened.through}
        onStep={trackerPopup.step}
        placement={popupPlacements.tracker}
        now={now}
        onClose={() => trackerPopup.close()}
        onShowPlace={(place) => {
          const show = trackerPopup.opened?.from === 'tile' ? openFromTrackerTile : openFromTracker;
          trackerPopup.close(() => {
            if (place.kind === 'terminal') show(place.space, place.terminal);
            else if (place.kind === 'space') selectSpaceFromRail(place.space);
          });
        }}
        onShowQuestion={(row) => trackerPopup.close(() => panelPress.onQuestion(row))}
        onFollowInto={(row, to) => trackerPopup.close(() => void itemPresses.follow(row, to))}
      />
    )}
    {shownDetail !== null && (
      <DetailModal key={shownDetail.route} scope={shownDetail.scope} views={shownDetail.views} port={shownDetail.owner.port}
        placement={popupPlacements.detail} names={approvalNames(shownDetail.scope.hostId)}
        claim={() => claimDetail(shownDetail)} onClose={() => closeDetail(shownDetail)}
        ownerIsLive={() => shownDetail.owner.isLive() && shownDetail.origin.watch()}
        relatedNotice={shownDetail.claimed ? relatedMessage : null} comments={detailComments}
        {...(pluginManagementPort === undefined ? {} : {
          onReviewSources: (target: PluginTarget) => {
            // Once the screen closes, the focus returns to what opened the detail.
            closeDetail(shownDetail);
            openPlugins(shownDetail.scope.hostId, () => null, { type: 'sources', target }, 'detail');
          },
        })}
        {...(relatedDetail !== undefined && shownDetail.owner.activation !== undefined
          ? { relatedDetail: { ...relatedDetail, sourceActivation: shownDetail.owner.activation } } : {})}
        {...(openUrlPort === undefined ? {} : { openUrlPort })}
      />
    )}
    </div>
    {quitPort !== undefined && detailComments !== undefined && (
      <QuitQuestion port={quitPort} store={detailComments.store} asked={quitAsked} onAsked={setQuitAsked} />
    )}
    </TerminalLookContext.Provider>
  );
}
