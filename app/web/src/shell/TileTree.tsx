import { type MouseEvent, useMemo, useRef, useSyncExternalStore, type ReactNode } from 'react';
import { listenForShortcut } from './useGlobalShortcut';
import { useSplitResize, type SetRatio } from './useSplitResize';
import { useTileDrag, type TileDrag } from './useTileDrag';
import { type DragSource, type DropTarget, moveKind } from '../model/tileDrop';
import type { Dict } from '../model/dict';
import type { TermId } from '../model/ids';
import { type LayoutNode, type LayoutSnapshot, type LayoutTab, type SplitDirection, firstTileId, layoutTiles, shownPanel } from '../model/layout';
import type { OpenUrlPort, PanelPort } from '../ipc/port';
import type { TerminalPort } from '../ipc/terminalPort';
import { type SpaceKey, spaceKeyId } from '../model/space';
import type { JsonObject } from '../model/records';
import { type SettingsListing, type SpacePanelsView, panelEntry, tabLabel, tabLabelMarked } from '../model/panels';
import type { TerminalFocusTarget } from '../model/terminalFocus';
import {
  TRACKER_TAB,
  WEB_TAB,
  type TerminalTabEntry,
  type TerminalTabsContext,
  isTerminalTab,
  terminalTabEntry,
  terminalTabId,
  terminalTabKind,
  terminalTabLabel,
} from '../model/terminalTabs';
import { OFFLINE_NOTICE, OFFLINE_TITLE, type OfflineReason } from './offlineLayout';
import { GoneTerminal } from '../panels/GoneTerminal';
import { MarkedTextView } from '../panels/MarkedTextView';
import type { FocusRequest } from '../panels/focusRequest';
import { goneMarked } from '../panels/panelText';
import { TerminalPanel } from '../panels/TerminalPanel';
import { DataPanel, type DataPanelProps } from '../panels/DataPanel';
import type { PageAttempts } from '../panels/laterPages';
import { ViewPanel } from '../panels/ViewPanel';
import { ChangesButton } from '../panels/ChangesButton';
import { AskButton, fillBox, RemovedText, RequestThread } from '../panels/RequestThread';
import { type ShellThreads, sendHint } from './usePanelThreads';
import { panelOfName } from '../model/panelThreads';
import { NO_WEB_PAGES } from '../model/render';
import { drawnByPage } from '../model/webPanel';
import type { WebPages } from '../panels/webPages';
import { WebPage } from './WebPage';
import type { XtermAdapterFactory } from '../renderers/terminal/adapter';
import type { CloseOpener } from './closeQuestion';

/** A click with no pointer (`detail` 0) came from a key on the focused ×, or from assistive tech. */
function closeOpener(detail: number): CloseOpener {
  return detail === 0 ? 'key' : 'pointer';
}

const TILE_ACTION_PATHS = {
  'split-right': 'M7 1.5v11',
  'split-down': 'M1.5 7h11',
  // Boxed, so it doesn't read as a tab's ×.
  close: 'M4.75 4.75l4.5 4.5M9.25 4.75l-4.5 4.5',
} as const;

function TileActionIcon({ action }: { action: keyof typeof TILE_ACTION_PATHS }) {
  return (
    <svg
      aria-hidden="true"
      focusable="false"
      width="14"
      height="14"
      viewBox="0 0 14 14"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.5"
      strokeLinecap="round"
    >
      <rect x="1.5" y="1.5" width="11" height="11" rx="1.5" />
      <path d={TILE_ACTION_PATHS[action]} />
    </svg>
  );
}

/** The title of the × of a terminal tab or the Tracker's: it says the terminal keeps running only where the list shows that it is. */
function removeTabTitle(entry: TerminalTabEntry): string {
  if (entry.kind === 'tracker') return 'Take the tracker out of this tile';
  if (entry.kind === 'web') return 'Take the web pages out of this tile';
  const terminal = entry.kind === 'pinned' || entry.kind === 'follow-active' ? entry.terminal : null;
  const running = terminal !== null && terminal.state !== 'exited' && terminal.state !== 'unknown';
  return running ? 'Remove tab (the terminal keeps running)' : 'Remove tab';
}

const NO_ACTIVE_TERMINAL = 'No active terminal. Pick one in the rail.';
const PENDING_TERMINALS = "Waiting for the host's terminal list…";
const ALREADY_OPEN_TITLE = 'Already open in this layout';
const UNPINNABLE_TITLE = "This terminal can't be pinned: its ID is invalid or too long";

/** A user action's focus request (#295), with the terminal, as one tile shows it, that it is for. */
export type TerminalFocus = TerminalFocusTarget & { request: FocusRequest };

interface TileTreeProps {
  layout: LayoutSnapshot;
  /** The layout tab drawn, one of `layout.tabs`. */
  tab: LayoutTab;
  /** Drawn above the notices and the tab's tiles. */
  strip: ReactNode;
  /** News about the layout tabs, beside any other notice. */
  tabNotice?: string | null;
  /** The tree is the tab panel of this tab, when the strip has tab roles. */
  tabPanel?: { id: string; labelledBy: string } | null;
  notice: string | null;
  relatedNotice?: string | null;
  /** The space's comments that no popup shows any more. */
  leftComments?: ReactNode;
  error: string | null;
  focusedTile: string | null;
  activeTabs: Readonly<Dict<string>>;
  onFocus: (tile: string) => void;
  /** Called when the keyboard focus enters a tile, however it got there. */
  onFocusIn?: (tile: string) => void;
  onSelectTab: (tile: string, panel: string) => void;
  onSplit: (tile: string, dir: SplitDirection) => void;
  /** Opens the tile chooser for the tile; the + after the tablist is drawn only with it and a panel port. */
  onAddPanel?: (tile: string) => void;
  onClose: (tile: string) => void;
  /** Moves a dragged tab or tile; without it nothing can be dragged. */
  onMove?: (source: DragSource, target: DropTarget) => void;
  /** The tile a drop on a layout tab's label lands in; the tab's first without it. */
  tabTile?: (tab: LayoutTab) => string;
  /** Shows a layout tab a drag was held over. */
  onHoldTab?: (tab: string) => void;
  /** Sends a split's new ratio; the dividers are drawn without it, but do nothing. */
  onSetRatio?: SetRatio;
  terminalPort: TerminalPort;
  /** What the Tracker's tab shows; without it, that it is missing. */
  tracker?: ReactNode;
  /** What the Web tab shows in a tile; without it, that it is missing. */
  web?: ((tile: string) => ReactNode) | undefined;
  /** The app's web pages, for a page in a tab of its own. */
  webPages?: WebPages | undefined;
  /** What the terminal tabs of this space resolve against; null when the host isn't known. */
  terminalTabs?: TerminalTabsContext | null;
  /** Picks the terminal the follow-active tab shows. */
  onSelectActiveTerminal?: (terminal: string) => void;
  /** Re-pins a pinned terminal tab of a tile to another terminal. */
  onRepinTerminal?: (previous: string, terminal: string, tile: string) => void;
  /**
   * The user picked a terminal for a tile from its dropdown; called before the switch itself.
   * `repin` is true on a pinned tab, whose switch is a re-pin, false on the follow-active tab.
   */
  onPickTerminal?: (tile: string, terminal: TermId, repin: boolean) => void;
  /** Handed to the terminal panel of `tile` while it shows `terminal`, and to no other. */
  focusTarget?: TerminalFocus | null;
  createAdapter?: XtermAdapterFactory;
  space?: SpaceKey | null;
  panels?: SpacePanelsView | null;
  pageAttempts?: ReadonlyMap<string, PageAttempts> | null;
  panelPort?: PanelPort;
  openUrlPort?: OpenUrlPort;
  /** The space's settings as the host last listed them; null until it has. */
  settings?: SettingsListing | null;
  /** What a Local changes panel's Reviews is made of. */
  reviews?: DataPanelProps['reviews'];
  residents?: DataPanelProps['residents'];
  /** Goes to a terminal of the space that a line of an Events panel names. */
  onOpenTerminal?: (terminal: TermId, panel: string) => void;
  /** The request threads of the space's panels, drawn under each. */
  threads?: ShellThreads | undefined;
  onCloseTab?: (tile: string, panel: string, opener?: CloseOpener) => void;
  onPinPanel?: (panel: string) => void;
  /** Asked for by the Review and approve button of an untrusted plugin panel. */
  onReviewApprove?: (panel: string) => void;
  onReviewSources?: DataPanelProps['onReviewSources'];
  /** Makes a panel of the type `reference` in the tile, for a plugin's page that can't be shown. Null while no panel can be made. */
  onShowInstead?: ((tile: string, reference: string) => void) | null;
  /** The stored table view state of a panel: undefined while the client state is unknown, null when none. */
  storedTable?: (panel: string) => unknown;
  /** Stores a table panel's view state for the space, or removes it with null. */
  onTableView?: (space: SpaceKey, panel: string, value: JsonObject | null) => void;
  /** The stored entry of how a panel was left: undefined while the client state is unknown, null when none. */
  storedView?: (panel: string) => unknown;
  /** Stores how a panel of the space was left, or removes it with null. */
  onPanelView?: (space: SpaceKey, panel: string, value: JsonObject | null) => void;
  viewSelection?: DataPanelProps['viewSelection'];
  relatedDetail?: DataPanelProps['relatedDetail'];
  /** Panels with a close or pin in flight. */
  busyPanels?: ReadonlySet<string>;
  /** Why the tree is the last layout seen, if it is; its edit controls are disabled. */
  offline?: OfflineReason | null;
  actionError?: string | null;
}

type NodeProps = Omit<TileTreeProps, 'layout' | 'tab' | 'strip' | 'tabNotice' | 'tabPanel' | 'notice' | 'relatedNotice' | 'leftComments' | 'error' | 'actionError' | 'onMove' | 'tabTile' | 'onHoldTab'> & {
  node: LayoutNode;
  drag: TileDrag;
  closable: boolean;
  /** Every tab the shown layout tab's tiles hold. */
  openTabs: ReadonlySet<string>;
  /** The layout is read-only: its tabs' × and Pin are disabled, as the palette has no panel actions. */
  readOnly: boolean;
};

/** The title of a tab's × and Pin while the layout is read-only. */
export const READ_ONLY_TITLE = 'This layout is read-only';

interface TerminalTabBodyProps {
  tabId: string;
  tile: string;
  entry: Exclude<TerminalTabEntry, { kind: 'tracker' | 'web' }>;
  ctx: TerminalTabsContext;
  focused: boolean;
  offline: OfflineReason | null;
  openTabs: ReadonlySet<string>;
  terminalPort: TerminalPort;
  onCloseTab?: ((tile: string, panel: string, opener?: CloseOpener) => void) | undefined;
  onSelectActiveTerminal?: ((terminal: string) => void) | undefined;
  onRepinTerminal?: ((previous: string, terminal: string, tile: string) => void) | undefined;
  onPickTerminal?: ((tile: string, terminal: TermId, repin: boolean) => void) | undefined;
  /** The focus request for this tile, if any; its panel takes it only while it shows its terminal. */
  focusTarget: TerminalFocus | null;
  createAdapter?: XtermAdapterFactory;
}

function TerminalTabBody({
  tabId,
  tile,
  entry,
  ctx,
  focused,
  offline,
  openTabs,
  terminalPort,
  onCloseTab,
  onSelectActiveTerminal,
  onRepinTerminal,
  onPickTerminal,
  focusTarget,
  createAdapter,
}: TerminalTabBodyProps) {
  const offlineTitle = offline === null ? undefined : OFFLINE_TITLE[offline];
  switch (entry.kind) {
    case 'unknown':
      return (
        <p className="view-panel-status" role="status">
          Panel <code>{tabId}</code> is missing
        </p>
      );
    case 'pending':
      return (
        <p className="view-panel-status" role="status">
          {PENDING_TERMINALS}
        </p>
      );
    case 'gone':
      return (
        <GoneTerminal
          message={goneMarked(entry.why, entry.terminal)}
          onClose={() => onCloseTab?.(tile, tabId)}
          {...(offlineTitle === undefined ? {} : { disabledTitle: offlineTitle })}
        />
      );
    case 'follow-active':
    case 'pinned':
      break;
  }
  const { terminal } = entry;
  if (terminal === null) {
    return (
      <p className="view-panel-status" role="status">
        {NO_ACTIVE_TERMINAL}
      </p>
    );
  }
  const pinned = entry.kind === 'pinned';
  const backendInstance = ctx.backend?.instance ?? null;
  // A pin is host-wide, so its terminal may sit in another space: it is still the current
  // option, so the select always has an option matching its value.
  const candidates = ctx.spaceTerminals.some((candidate) => candidate.id === terminal.id)
    ? ctx.spaceTerminals
    : [terminal, ...ctx.spaceTerminals];
  const options = candidates.map((candidate) => {
    const label = `${candidate.name} (${candidate.state})`;
    if (!pinned) return { id: candidate.id, label, disabled: false };
    const candidateTab = backendInstance === null ? null : terminalTabId(backendInstance, candidate.id);
    const open = candidateTab !== null && candidate.id !== terminal.id && openTabs.has(candidateTab);
    // An offline layout disables every option, and its reason comes first.
    const title = offlineTitle ?? (candidateTab === null ? UNPINNABLE_TITLE : open ? ALREADY_OPEN_TITLE : undefined);
    return {
      id: candidate.id,
      label: open ? `${candidate.name} (already open)` : candidateTab === null ? `${candidate.name} (can't be pinned)` : label,
      disabled: offline !== null || open || candidateTab === null,
      ...(title === undefined ? {} : { title }),
    };
  });
  const onSwitch = (id: string): void => {
    if (!pinned) {
      onPickTerminal?.(tile, id as TermId, false);
      onSelectActiveTerminal?.(id);
      return;
    }
    const next = backendInstance === null ? null : terminalTabId(backendInstance, id as TermId);
    if (next === null) return;
    onPickTerminal?.(tile, id as TermId, true);
    onRepinTerminal?.(tabId, next, tile);
  };
  const focusRequest = focusTarget !== null && focusTarget.terminal === terminal.id ? focusTarget.request : null;
  // A pinned panel names its backend instance, so it never attaches to another core's terminal
  // that reuses the ID; the follow-active tab names none.
  const panelInstance = pinned ? backendInstance : null;
  // Never render under React.StrictMode: a panel's controller is created once and stop() is permanent.
  return (
    <TerminalPanel
      key={`${ctx.hostId}/${panelInstance ?? ''}/${terminal.id}`}
      port={terminalPort}
      hostId={ctx.hostId}
      termId={terminal.id}
      backendInstance={panelInstance}
      visible
      label={{ name: terminal.name, host: ctx.hostName, state: terminal.state, backend: ctx.backend?.id ?? null }}
      focused={focused}
      focusRequest={focusRequest}
      switcher={{ options, onSwitch }}
      {...(pinned
        ? {
            onClose: () => onCloseTab?.(tile, tabId),
            ...(offlineTitle === undefined ? {} : { closeDisabledTitle: offlineTitle }),
          }
        : {})}
      {...(createAdapter === undefined ? {} : { createAdapter })}
    />
  );
}

/** The title of a divider while the layout is offline or read-only. */
function dividerTitle(offline: OfflineReason | null, readOnly: boolean): string | undefined {
  return offline !== null ? OFFLINE_TITLE[offline] : readOnly ? READ_ONLY_TITLE : undefined;
}

function SplitView({
  node,
  closable,
  openTabs,
  ...rest
}: NodeProps & { node: Extract<LayoutNode, { type: 'split' }> }) {
  const { offline = null, readOnly, onSetRatio } = rest;
  const disabled = offline !== null || readOnly;
  const leaves = useMemo(() => [...layoutTiles(node).keys()], [node]);
  const { ratio, dragging, handle } = useSplitResize({
    dir: node.dir,
    pushed: node.ratio,
    leaves,
    disabled,
    onSetRatio,
  });
  return (
    <div className="split" data-dir={node.dir}>
      <div className="split-pane" style={{ flex: `${ratio} 1 0px` }}>
        <Node node={node.a} closable={closable} openTabs={openTabs} {...rest} />
      </div>
      <div
        className="split-divider"
        role="separator"
        aria-label="Resize split"
        aria-orientation={node.dir === 'h' ? 'vertical' : 'horizontal'}
        aria-valuenow={Math.round(ratio * 100)}
        aria-disabled={disabled ? 'true' : undefined}
        tabIndex={disabled ? undefined : 0}
        data-dragging={dragging ? 'true' : undefined}
        title={dividerTitle(offline, readOnly)}
        {...handle}
      />
      <div className="split-pane" style={{ flex: `${1 - ratio} 1 0px` }}>
        <Node node={node.b} closable={closable} openTabs={openTabs} {...rest} />
      </div>
    </div>
  );
}

const subscribeToNothing = (): (() => void) => () => undefined;

function Node({ node, closable, openTabs, ...rest }: NodeProps) {
  // A removed panel whose typed text this tile keeps.
  const gonePanel = useSyncExternalStore(rest.threads?.store.subscribe ?? subscribeToNothing, () =>
    node.type === 'tile' && rest.space != null ? (rest.threads?.store.goneIn(rest.space, node.id) ?? '') : '');
  const shownDrawn = useSyncExternalStore(rest.threads?.store.subscribe ?? subscribeToNothing, () => {
    const panel = node.type === 'tile' && rest.space != null ? shownPanel(node, rest.activeTabs) : null;
    return panel !== null && (rest.threads?.store.draws(rest.space!, panel) ?? false);
  });
  if (node.type === 'split') {
    return <SplitView node={node} closable={closable} openTabs={openTabs} {...rest} />;
  }
  const {
    focusedTile,
    activeTabs,
    onFocus,
    onFocusIn,
    onSelectTab,
    onSplit,
    onAddPanel,
    onClose,
    terminalPort,
    tracker,
    web,
    webPages,
    terminalTabs = null,
    onSelectActiveTerminal,
    onRepinTerminal,
    onPickTerminal,
    focusTarget = null,
    createAdapter,
    space = null,
    panels = null,
    pageAttempts,
    panelPort,
    openUrlPort,
    settings,
    reviews,
    residents,
    onOpenTerminal,
    threads,
    onCloseTab,
    onPinPanel,
    onReviewApprove,
    onReviewSources,
    onShowInstead = null,
    storedTable,
    onTableView,
    storedView,
    onPanelView,
    viewSelection,
    relatedDetail,
    busyPanels,
    offline = null,
    readOnly,
    drag,
  } = rest;
  const offlineTitle = offline === null ? undefined : OFFLINE_TITLE[offline];
  // An offline layout disables the tab controls with its reason; a read-only layout disables × and Pin.
  const tabLocked = offline !== null || readOnly;
  const tabLockTitle = offlineTitle ?? (readOnly ? READ_ONLY_TITLE : undefined);
  const active = shownPanel(node, activeTabs);
  const focused = focusedTile === node.id;
  const list = panels?.list ?? null;
  // A tab ID that starts with `.` is a terminal tab, the Tracker's or the Web tab, whatever the panel list says.
  const terminalEntry = (id: string): TerminalTabEntry | null =>
    terminalTabs === null
      ? isTerminalTab(id)
        ? { kind: id === TRACKER_TAB ? 'tracker' : id === WEB_TAB ? 'web' : 'unknown' }
        : null
      : terminalTabEntry(id, terminalTabs);
  const activeEntry = active === null ? null : terminalEntry(active);
  // The thread hangs on the panel a tile shows, never on a terminal tab.
  const threaded =
    threads !== undefined && space !== null && active !== null && activeEntry === null
      ? { threads, space, panel: active }
      : null;
  // The text of a removed panel stays in the tile until the user closes it, as a line above the
  // shown panel's thread where that one has something to show.
  const kept = gonePanel !== '' && threads !== undefined && space !== null
    ? { threads, space, panel: gonePanel }
    : null;
  // Above the live thread while that one draws, or is of a panel made again under the same ID.
  const again = kept !== null && active === panelOfName(kept.panel) && panelEntry(list, active).kind === 'listed';
  const aside = kept !== null && (shownDrawn || again) ? kept : null;
  const drawn = aside === null ? (kept ?? threaded) : threaded;
  const shownEntry = active !== null && activeEntry === null ? panelEntry(list, active) : null;
  const fileShown = shownEntry?.kind === 'listed' && shownEntry.summary.file !== undefined;
  const source = drag.drag?.source;
  const tileDragged = source?.kind === 'tile' && source.tile === node.id;
  const tabDragged = (panel: string): true | undefined =>
    source?.kind === 'tab' && source.tile === node.id && source.panel === panel ? true : undefined;
  const clickTab = (event: MouseEvent<HTMLElement>, panel: string): void => {
    if (drag.swallowClick(event)) {
      event.stopPropagation();
      return;
    }
    // The thread under the panel goes with it; the tab takes what had the focus there.
    const under = event.currentTarget.closest('.tile')?.querySelectorAll('.request-thread, .request-removed') ?? [];
    if ([...under].some((part) => part.contains(document.activeElement))) {
      event.currentTarget.focus();
    }
    onSelectTab(node.id, panel);
    // Enter on the tab of the page that is shown goes into the page.
    if (event.detail === 0 && panel === active && space !== null && webPages !== undefined) {
      webPages.focus({ hostId: space.hostId, space: space.path, panel });
    }
  };
  return (
    <div
      className="tile"
      data-tile-id={node.id}
      data-dragging={tileDragged ? 'true' : undefined}
      aria-current={focused ? 'true' : undefined}
      onClick={(event) => {
        if (drag.swallowClick(event)) return;
        onFocus(node.id);
      }}
      onFocus={() => onFocusIn?.(node.id)}
    >
      <div className="tile-bar" {...drag.barHandle(node.id, active, node.panels.length)}>
        <div role="tablist" aria-label={`Panels of ${node.id}`}>
          {node.panels.map((panel) => {
            const terminalTab = terminalEntry(panel);
            if (terminalTab !== null) {
              const label = terminalTabLabel(panel, terminalTab);
              const pending = terminalTab.kind === 'pending';
              return (
                <span key={panel} role="presentation" className="tab-wrap">
                  <button
                    type="button"
                    role="tab"
                    data-panel-id={panel}
                    data-panel-entry={terminalTabKind(terminalTab)}
                    aria-selected={panel === active}
                    data-dragging={tabDragged(panel)}
                    {...drag.tabHandle(node.id, panel)}
                    onClick={(event) => clickTab(event, panel)}
                  >
                    {label}
                  </button>
                  {onCloseTab !== undefined && (
                    <button
                      type="button"
                      className="tab-close"
                      aria-label={`Close panel ${label}`}
                      title={tabLockTitle ?? (pending ? 'Loading…' : removeTabTitle(terminalTab))}
                      disabled={tabLocked || pending}
                      onClick={(event) => onCloseTab(node.id, panel, closeOpener(event.detail))}
                    >
                      ×
                    </button>
                  )}
                </span>
              );
            }
            const tabEntry = panelEntry(list, panel);
            const label = panelPort === undefined ? panel : tabLabel(list, panel);
            const labelMarked = panelPort === undefined ? [{ code: panel }] : tabLabelMarked(list, panel);
            const busy = busyPanels?.has(panel) ?? false;
            const loading = tabEntry.kind === 'loading';
            const blocked = tabLocked || busy || loading;
            const controlTitle = tabLockTitle ?? (busy ? 'Working…' : loading ? 'Loading…' : undefined);
            return (
              <span key={panel} role="presentation" className="tab-wrap">
                <button
                  type="button"
                  role="tab"
                  data-panel-id={panel}
                  data-panel-entry={panelPort === undefined ? undefined : tabEntry.kind}
                  aria-selected={panel === active}
                  data-dragging={tabDragged(panel)}
                  {...(busy ? {} : drag.tabHandle(node.id, panel))}
                  onClick={(event) => clickTab(event, panel)}
                >
                  <MarkedTextView text={labelMarked} />
                </button>
                {panelPort !== undefined && onCloseTab !== undefined && (
                  <button
                    type="button"
                    className="tab-close"
                    aria-label={`Close panel ${label}`}
                    title={controlTitle ?? 'Close panel'}
                    // A busy × stays focusable (aria-disabled, not disabled): the Close question
                    // returns the focus to it in the same render that marks it busy.
                    disabled={tabLocked || loading}
                    aria-disabled={busy ? 'true' : undefined}
                    onClick={(event) => {
                      if (blocked) return;
                      onCloseTab(node.id, panel, closeOpener(event.detail));
                    }}
                  >
                    ×
                  </button>
                )}
                {panelPort !== undefined &&
                  onPinPanel !== undefined &&
                  tabEntry.kind === 'listed' &&
                  tabEntry.summary.lifetime === 'scratch' && (
                    <button
                      type="button"
                      className="tab-pin"
                      aria-label={`Pin panel ${label}`}
                      title={controlTitle ?? 'Keep it in the project'}
                      disabled={blocked}
                      onClick={() => onPinPanel(panel)}
                    >
                      Pin
                    </button>
                  )}
              </span>
            );
          })}
        </div>
        <div className="tile-actions">
          {threaded !== null && panelEntry(list, threaded.panel).kind === 'listed' && (
            <AskButton key={threaded.panel} {...threaded} disabledTitle={offlineTitle} />
          )}
          {space !== null && active !== null && fileShown && (
            <ChangesButton hostId={space.hostId} space={space.path} panelId={active} />
          )}
          {panelPort !== undefined && onAddPanel !== undefined && (
            <button
              type="button"
              className="tile-add"
              aria-label="Add panel"
              title={tabLockTitle ?? 'Add panel'}
              disabled={tabLocked}
              onClick={() => onAddPanel(node.id)}
            >
              +
            </button>
          )}
          <button
            type="button"
            aria-label="Split right"
            title={offlineTitle ?? 'Split right'}
            disabled={offline !== null}
            onClick={() => onSplit(node.id, 'h')}
          >
            <TileActionIcon action="split-right" />
          </button>
          <button
            type="button"
            aria-label="Split down"
            title={offlineTitle ?? 'Split down'}
            disabled={offline !== null}
            onClick={() => onSplit(node.id, 'v')}
          >
            <TileActionIcon action="split-down" />
          </button>
          <button
            type="button"
            aria-label="Close tile"
            title={offlineTitle ?? 'Close tile'}
            disabled={!closable || offline !== null}
            onClick={() => onClose(node.id)}
          >
            <TileActionIcon action="close" />
          </button>
        </div>
      </div>
      <div className="tile-body" role="tabpanel">
        {active === null ? (
          'No panels'
        ) : activeEntry?.kind === 'tracker' && tracker !== undefined ? (
          tracker
        ) : activeEntry?.kind === 'web' && web !== undefined ? (
          web(node.id)
        ) : activeEntry !== null && activeEntry.kind !== 'tracker' && activeEntry.kind !== 'web' && terminalTabs !== null ? (
          <TerminalTabBody
            tabId={active}
            tile={node.id}
            entry={activeEntry}
            ctx={terminalTabs}
            focused={focused}
            offline={offline}
            openTabs={openTabs}
            terminalPort={terminalPort}
            onCloseTab={onCloseTab}
            onSelectActiveTerminal={onSelectActiveTerminal}
            onRepinTerminal={onRepinTerminal}
            onPickTerminal={onPickTerminal}
            focusTarget={focusTarget !== null && focusTarget.tile === node.id ? focusTarget : null}
            {...(createAdapter === undefined ? {} : { createAdapter })}
          />
        ) : activeEntry !== null ? (
          <p className="view-panel-status" role="status">
            Panel <code>{active}</code> is missing
          </p>
        ) : panelPort === undefined || space === null ? (
          <code>{active}</code>
        ) : (
          (() => {
            const entry = panelEntry(list, active);
            const attempts = pageAttempts?.get(active);
            const key = `${space.hostId}/${space.path}/${active}`;
            const common = {
              hostId: space.hostId,
              space: space.path,
              panelId: active,
              focused,
              entry,
              session: panels?.session ?? 0,
              connected: panels?.connected ?? false,
              port: panelPort,
              ...(openUrlPort === undefined ? {} : { openUrlPort }),
            };
            const page = { hostId: space.hostId, space: space.path, panel: active };
            const drawn = entry.kind === 'listed' && drawnByPage(entry.summary);
            if (entry.kind === 'listed' && (drawn === true || (drawn === 'maybe' && webPages?.openedPage(page) != null))) {
              if (webPages === undefined) return <p className="view-panel-status" role="status">{NO_WEB_PAGES}</p>;
              return (
                <WebPage
                  key={key}
                  pages={webPages}
                  page={page}
                  summary={entry.summary}
                  host={{ name: terminalTabs?.hostName ?? space.hostId, connected: panels?.connected ?? false }}
                  onFocusTile={() => onFocus(node.id)}
                  openUrlPort={openUrlPort}
                  {...(entry.summary.renderer === 'web' ? {} : {
                    plugin: {
                      onReviewApprove: onReviewApprove === undefined ? undefined : () => onReviewApprove(active),
                      plugins: reviews?.plugins ?? null,
                      onShowInstead: onShowInstead === null || readOnly || offline !== null ? null
                        : (reference: string) => onShowInstead(node.id, reference),
                      onRetry: !common.connected || panels?.nativeSession === undefined ? null : (retry, signal, current) =>
                        panelPort.requestPanelRefresh(
                          { ...page, nativeSession: panels.nativeSession!, provenance: 'gesture', ...retry }, signal, () => !signal.aborted && current?.() !== false,
                        ),
                      onReviewSources,
                      onAsk: threads === undefined ? undefined : (about) => fillBox(threads, space, active, about),
                    },
                  })}
                />
              );
            }
            return entry.kind === 'listed' && entry.summary.renderer === 'records' ? (
              <DataPanel
                key={key}
                {...common}
                {...(panels?.nativeSession === undefined ? {} : { nativeSession: panels.nativeSession })}
                {...(attempts === undefined ? {} : { pageAttempts: attempts })}
                {...(settings === undefined ? {} : { settings })}
                {...(reviews === undefined ? {} : { reviews })}
                {...(residents === undefined ? {} : { residents })}
                {...(onOpenTerminal === undefined || terminalTabs === null ? {} : { terminals: { listed: terminalTabs.spaceTerminals, instance: terminalTabs.backend?.instance ?? null, open: (id: string) => onOpenTerminal(id as TermId, active) } })}
                {...(viewSelection === undefined ? {} : { viewSelection })}
                {...(relatedDetail === undefined ? {} : { relatedDetail })}
                {...(onReviewApprove === undefined ? {} : { onReviewApprove })}
                {...(onReviewSources === undefined ? {} : { onReviewSources })}
                {...(threads === undefined ? {} : { threads })}
                {...(storedTable === undefined ? {} : { storedTable: storedTable(active) })}
                {...(onTableView === undefined
                  ? {}
                  : { onTableView: (value: JsonObject | null) => onTableView(space, active, value) })}
                {...(storedView === undefined ? {} : { storedView: storedView(active) })}
                {...(onPanelView === undefined
                  ? {}
                  : { onPanelView: (value: JsonObject | null) => onPanelView(space, active, value) })}
              />
            ) : (
              <ViewPanel key={key} {...common} listenForShortcut={listenForShortcut}
                {...(onReviewSources === undefined ? {} : { onReviewSources })}
                {...(settings === undefined ? {} : { settings })}
                {...(threads === undefined ? {} : { threads })} />
            );
          })()
        )}
      </div>
      {aside !== null && <RemovedText {...aside} />}
      {drawn !== null && (
        <RequestThread
          // One thread for a panel and for the text left of it, so that the box keeps the focus.
          key={`${spaceKeyId(drawn.space)}/${panelOfName(drawn.panel)}`}
          {...drawn}
          tile={node.id}
          title={tabLabel(list, panelOfName(drawn.panel))}
          sendHint={sendHint()}
          offline={offlineTitle ?? (panels?.connected === false ? 'Reconnecting' : null)}
        />
      )}
    </div>
  );
}

export function TileTree({ layout, tab, strip, notice, relatedNotice, leftComments, error, actionError = null, tabPanel = null, tabNotice = null, onMove, tabTile, onHoldTab, ...rest }: TileTreeProps) {
  const main = useRef<HTMLElement>(null);
  const { root } = tab;
  const drag = useTileDrag({
    layout: main,
    enabled: onMove !== undefined && (rest.offline ?? null) === null && !layout.readOnly,
    kindOf: (source, target) => moveKind(layout.tabs, source, target),
    onDrop: (source, target) => onMove?.(source, target),
    space: rest.space == null ? '' : spaceKeyId(rest.space),
    shown: tab.id,
    tabs: layout.tabs.map((candidate) => candidate.id),
    labelTile: (source, id) => {
      const target = layout.tabs.find((candidate) => candidate.id === id);
      // The label of the tab the source is in takes no drop.
      if (target === undefined || layoutTiles(target.root).has(source.tile)) return null;
      return tabTile?.(target) ?? firstTileId(target.root);
    },
    onHold: onHoldTab,
  });
  const preview = drag.drag?.preview ?? null;
  const dropped = layout.dropped?.message ?? null;
  const offline = rest.offline ?? null;
  const openTabs = useMemo(
    () => new Set([...layoutTiles(root).values()].flatMap((tile) => tile.panels)),
    [root],
  );
  return (
    <main
      ref={main}
      className="layout"
      aria-label="Layout"
      data-read-only={layout.readOnly ? 'true' : undefined}
      data-offline={offline ?? undefined}
    >
      {strip}
      {layout.error !== null && (
        <p className="layout-error" role="alert">
          {layout.error}
        </p>
      )}
      {error !== null && <p role="alert">{error}</p>}
      {rest.panels?.list?.error != null && (
        <p className="panels-error" role="alert">
          {rest.panels.list.error}
        </p>
      )}
      {offline !== null && (
        <p className="layout-offline" role="status">
          {OFFLINE_NOTICE[offline]}
        </p>
      )}
      {actionError !== null && (
        <p className="panel-action-error" role="alert">
          {actionError}
        </p>
      )}
      {tabNotice !== null && (
        <p className="layout-notice" role="status">
          {tabNotice}
        </p>
      )}
      {dropped !== null && (
        <p className="layout-notice" role="status">
          {dropped}
        </p>
      )}
      {notice !== null && (
        <p className="layout-notice" role="status">
          {notice}
        </p>
      )}
      {relatedNotice != null && (
        <p className="layout-notice" role="status" data-testid="related-detail-notice">{relatedNotice}</p>
      )}
      {leftComments}
      {/* Keyed by the tab, so a switch mounts its tiles anew: a terminal attaches again. */}
      <div
        className="layout-tab-panel"
        key={tab.id}
        {...(tabPanel === null ? {} : { id: tabPanel.id, role: 'tabpanel', 'aria-labelledby': tabPanel.labelledBy })}
      >
        <Node
          node={root}
          closable={root.type === 'split'}
          openTabs={openTabs}
          readOnly={layout.readOnly}
          drag={drag}
          {...rest}
        />
      </div>
      {drag.drag !== null && (
        // Marked as a drag, which the tab shortcuts wait out: the dragged tab may not be drawn.
        <div className="tile-drop-layer" aria-hidden="true" data-dragging="true">
          <div className="tile-drop-shield" />
          {preview !== null && (
            <div
              className="tile-drop-preview"
              data-zone={drag.drag.tab === null ? drag.drag.target?.zone : 'label'}
              data-holding={drag.drag.holding ? 'true' : undefined}
              style={preview}
            />
          )}
        </div>
      )}
    </main>
  );
}
