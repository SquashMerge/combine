import { blockedTerminals } from '../model/agent';
import type { HostView, HostsSnapshot, SessionView, SpaceView } from '../model/hosts';
import type { HostId, TermId } from '../model/ids';
import { type MarkedText, plainText } from '../model/markedText';
import { type ClosedPanel, type PanelSummary, panelLabelMarked } from '../model/panels';
import { viewKind } from '../model/records';
import {
  type ActionSession,
  type SubscriptionTarget,
  actionSessionOf,
  sessionKey,
} from '../model/terminalActions';
import { type AgentTest, pageName } from '../model/agentTests';
import { ACTIVE_TERMINAL_TAB, TRACKER_TAB, WEB_TAB } from '../model/terminalTabs';
import { type SpaceKey, folderName, sameSpace, spaceKeyId } from '../model/space';
import type { Searchable } from './fuzzy';
import { describeHost } from './connectionText';
import { sortSpaces } from './order';
import type { CloseOpener } from './closeQuestion';

export type PaletteAction =
  | { kind: 'switch-space'; space: SpaceKey }
  | { kind: 'focus-terminal'; space: SpaceKey; terminalId: TermId }
  | { kind: 'retry-host'; hostName: string }
  | { kind: 'show-panel'; space: SpaceKey; panel: string; tile: string | null }
  | { kind: 'close-panel'; space: SpaceKey; panel: string }
  | { kind: 'pin-panel'; space: SpaceKey; panel: string }
  | { kind: 'show-fields'; space: SpaceKey; panel: string }
  | { kind: 'reopen-panel'; space: SpaceKey; panel: string; tile: string | null }
  | { kind: 'watch-test'; test: AgentTest }
  | { kind: 'show-active-terminal'; space: SpaceKey; tile: string }
  | { kind: 'show-tracker'; space: SpaceKey; tile: string }
  | { kind: 'show-web'; space: SpaceKey; tile: string }
  | { kind: 'move-panel'; space: SpaceKey; tile: string; panel: string }
  | { kind: 'move-tile'; space: SpaceKey; tile: string }
  | { kind: 'add-panel'; space: SpaceKey; tile: string }
  | { kind: 'open-file'; space: SpaceKey; tile: string }
  | { kind: 'add-terminal'; space: SpaceKey }
  | { kind: 'close-space'; space: SpaceKey }
  | { kind: 'rename-space'; space: SpaceKey }
  | { kind: 'rename-terminal'; space: SpaceKey; terminalId: TermId; session: ActionSession }
  | { kind: 'end-terminal'; space: SpaceKey; terminalId: TermId; session: ActionSession }
  | { kind: 'remove-terminal'; space: SpaceKey; terminalId: TermId; session: ActionSession }
  | { kind: 'stop-events'; space: SpaceKey; target: SubscriptionTarget; session: ActionSession }
  | { kind: 'open-settings' }
  | { kind: 'open-about' }
  | { kind: 'open-setup' }
  | { kind: 'go-to-tab'; space: SpaceKey; tab: string }
  | { kind: 'new-tab'; space: SpaceKey }
  | { kind: 'rename-tab'; space: SpaceKey; tab: string }
  | { kind: 'close-tab'; space: SpaceKey; tab: string };

export interface PaletteEntry extends Searchable {
  id: string;
  action: PaletteAction;
  /** `label` with a bare ID marked; `label` stays the plain text that is searched. */
  labelMarked?: MarkedText;
  /** `detail` with its paths, IDs and commands marked. */
  detailMarked?: MarkedText;
}

export interface PaletteHandlers {
  onSelectSpace: (space: SpaceKey) => void;
  onSelectTerminal: (space: SpaceKey, terminalId: TermId) => void;
  /** Shows an agent's test of a page in its window, or closes that. */
  onWatchTest?: (test: AgentTest) => void;
  onRetryHost: (hostName: string) => void;
  onShowPanel?: (space: SpaceKey, panel: string, tile: string | null) => void;
  onClosePanel?: (space: SpaceKey, panel: string, opener: CloseOpener) => void;
  onPinPanel?: (space: SpaceKey, panel: string) => void;
  /** Shows all fields of the panel's active record. */
  onShowFields?: (space: SpaceKey, panel: string) => void;
  onReopenPanel?: (space: SpaceKey, panel: string, tile: string | null) => void;
  onShowActiveTerminal?: (space: SpaceKey, tile: string) => void;
  onShowTracker?: (space: SpaceKey, tile: string) => void;
  onShowWeb?: (space: SpaceKey, tile: string) => void;
  onAddTerminal?: (space: SpaceKey) => void;
  /** Asks about the space; `opener` says whether Enter ran the entry. */
  onCloseSpace?: (space: SpaceKey, opener: CloseOpener) => void;
  /** Edits the name in its row of the rail. */
  onRenameSpace?: (space: SpaceKey) => void;
  onRenameTerminal?: (space: SpaceKey, terminalId: TermId, origin: ActionSession) => void;
  /** Opens the move picker for one tab; `opener` says whether Enter ran the entry. */
  onMovePanel?: (space: SpaceKey, tile: string, panel: string, opener: CloseOpener) => void;
  /** Opens the move picker for every tab of the tile. */
  onMoveTile?: (space: SpaceKey, tile: string, opener: CloseOpener) => void;
  /** Opens the panel picker for the tile; `opener` says whether Enter ran the entry. */
  onAddPanel?: (space: SpaceKey, tile: string, opener: CloseOpener) => void;
  /** Opens the file picker for the tile. */
  onOpenFile?: (space: SpaceKey, tile: string) => void;
  /** `origin` is the session of the list the entry was built from, which the action must still match. */
  onEndTerminal?: (
    space: SpaceKey,
    terminalId: TermId,
    opener: CloseOpener,
    origin: ActionSession,
  ) => void;
  onRemoveTerminal?: (space: SpaceKey, terminalId: TermId, origin: ActionSession) => void;
  onStopEvents?: (space: SpaceKey, target: SubscriptionTarget, origin: ActionSession) => void;
  onOpenSettings?: () => void;
  onOpenAbout?: () => void;
  onOpenSetup?: () => void;
  onGoToTab?: (space: SpaceKey, tab: string) => void;
  onNewTab?: (space: SpaceKey) => void;
  onRenameTab?: (space: SpaceKey, tab: string) => void;
  onCloseTab?: (space: SpaceKey, tab: string, opener: CloseOpener) => void;
}

/** The watched space's panels, as the shell knows them; `editable` is false while the layout is offline. */
export interface PalettePanels {
  space: SpaceKey;
  hostName: string;
  panels: readonly PanelSummary[];
  /** The persistent panels closed this run, in ID order. */
  closedPanels: readonly ClosedPanel[];
  /** Panel ID to the ID of the tile holding it. */
  tiles: ReadonlyMap<string, string>;
  /** The focused tile's shown tab; `label` is the tab's name when it isn't a listed panel's title. */
  focused: { tile: string; panel: string; label?: string } | null;
  /** The focused tile, even when it shows nothing. */
  focusedTile?: string | null;
  /** Whether the focused tab, and the focused tile, have anywhere to move that changes the layout. */
  canMove?: { tab: boolean; tile: boolean };
  editable: boolean;
  /** Whether the app has a Tracker to put in a tile. */
  tracker?: boolean;
  /** Whether the app can show web pages, and so has a Web tab. */
  web?: boolean;
  /** The layout tabs not shown, in their order; offered offline and read-only too. */
  otherTabs?: readonly { id: string; label: string }[];
  /** The shown layout tab and what may be done with it; absent offline and read-only. */
  tabActions?: { shown: string; add: boolean; close: boolean } | undefined;
}

const NO_ORDERS: ReadonlyMap<HostId, readonly string[]> = new Map();

const GROUP_PANEL_ACTION = 0;
const GROUP_SPACE = 1;
const GROUP_TERMINAL = 2;
const GROUP_PANEL = 3;
const GROUP_HOST = 4;
const GROUP_APP = 5;

function described(marked: MarkedText): Pick<PaletteEntry, 'detail' | 'detailMarked'> {
  return { detail: plainText(marked), detailMarked: marked };
}

/** Always there, so that no entry moves when the host answers. Picked all the same, it says why not. */
function refusable({ space, reason }: { space: SpaceKey; reason: string | null }): Pick<PaletteEntry, 'detail' | 'detailMarked'> {
  return described([{ code: folderName(space.path) }, reason === null ? '' : ` · ${reason}`]);
}

function panelActionEntries(panels: PalettePanels): PaletteEntry[] {
  const { focused, space } = panels;
  if (!panels.editable) return [];
  const key = spaceKeyId(space);
  const folder = folderName(space.path);
  const entries: PaletteEntry[] = [];
  if (focused !== null) {
    const summary = panels.panels.find((panel) => panel.id === focused.panel);
    const name = summary?.title ?? focused.label ?? { code: focused.panel };
    const detail = described([name, ' in ', { code: folder }]);
    entries.push({
      id: `close-panel:${key}:${focused.panel}`,
      group: GROUP_PANEL_ACTION,
      label: 'Close panel',
      ...detail,
      action: { kind: 'close-panel', space, panel: focused.panel },
    });
    if (summary?.lifetime === 'scratch') {
      entries.push({
        id: `pin-panel:${key}:${focused.panel}`,
        group: GROUP_PANEL_ACTION,
        label: 'Pin panel',
        ...detail,
        action: { kind: 'pin-panel', space, panel: focused.panel },
      });
    }
    const result = summary?.plugin?.announcement;
    // A static panel's list entry doesn't say what it draws. A kind's View draws rows of any type.
    if (summary?.renderer === 'records' && (summary.plugin == null
      || (result != null && result.records > 0 && (summary.plugin.kind !== null || !['chart', 'object'].includes(viewKind(result.recordType) ?? ''))))) {
      entries.push({
        id: `show-fields:${key}:${focused.panel}`,
        group: GROUP_PANEL_ACTION,
        label: 'Show all fields',
        ...detail,
        action: { kind: 'show-fields', space, panel: focused.panel },
      });
    }
  }
  const focusedTile = panels.focusedTile ?? focused?.tile ?? null;
  if (focusedTile !== null) {
    entries.push({
      id: `add-panel:${key}:${focusedTile}`,
      group: GROUP_PANEL_ACTION,
      label: 'Add panel…',
      ...described(['in ', { code: folder }]),
      action: { kind: 'add-panel', space, tile: focusedTile },
    });
    entries.push({
      id: `open-file:${key}:${focusedTile}`,
      group: GROUP_PANEL_ACTION,
      label: 'Open file…',
      ...described(['in ', { code: folder }]),
      action: { kind: 'open-file', space, tile: focusedTile },
    });
  }
  if (focusedTile !== null && focused?.panel !== ACTIVE_TERMINAL_TAB) {
    entries.push({
      id: `show-active-terminal:${key}:${focusedTile}`,
      group: GROUP_PANEL_ACTION,
      label: 'Show the active terminal here',
      ...described(['in ', { code: folder }]),
      action: { kind: 'show-active-terminal', space, tile: focusedTile },
    });
  }
  if (panels.tracker === true && focusedTile !== null && focused?.panel !== TRACKER_TAB) {
    entries.push({
      id: `show-tracker:${key}:${focusedTile}`,
      group: GROUP_PANEL_ACTION,
      label: 'Show the tracker here',
      ...described(['in ', { code: folder }]),
      action: { kind: 'show-tracker', space, tile: focusedTile },
    });
  }
  if (panels.web === true && focusedTile !== null && focused?.panel !== WEB_TAB) {
    entries.push({
      id: `show-web:${key}:${focusedTile}`,
      group: GROUP_PANEL_ACTION,
      label: 'Show the web pages here',
      ...described(['in ', { code: folder }]),
      action: { kind: 'show-web', space, tile: focusedTile },
    });
  }
  if (focused !== null && panels.canMove?.tab === true) {
    const summary = panels.panels.find((panel) => panel.id === focused.panel);
    const name = summary?.title ?? focused.label ?? { code: focused.panel };
    entries.push({
      id: `move-panel:${key}:${focused.tile}:${focused.panel}`,
      group: GROUP_PANEL_ACTION,
      label: 'Move panel to…',
      ...described([name, ' in ', { code: folder }]),
      action: { kind: 'move-panel', space, tile: focused.tile, panel: focused.panel },
    });
  }
  if (focusedTile !== null && panels.canMove?.tile === true) {
    entries.push({
      id: `move-tile:${key}:${focusedTile}`,
      group: GROUP_PANEL_ACTION,
      label: 'Move tile to…',
      ...described(['in ', { code: folder }]),
      action: { kind: 'move-tile', space, tile: focusedTile },
    });
  }
  return entries;
}

function layoutTabEntries({ space, otherTabs = [], tabActions }: PalettePanels): PaletteEntry[] {
  const key = spaceKeyId(space);
  const entry = (id: string, label: string, action: PaletteAction): PaletteEntry => ({
    id,
    group: GROUP_PANEL_ACTION,
    label,
    ...described(['in ', { code: folderName(space.path) }]),
    action,
  });
  const entries: PaletteEntry[] = [];
  if (tabActions !== undefined) {
    const { shown } = tabActions;
    if (tabActions.add) entries.push(entry(`new-tab:${key}`, 'New tab', { kind: 'new-tab', space }));
    entries.push(entry(`rename-tab:${key}:${shown}`, 'Rename tab…', { kind: 'rename-tab', space, tab: shown }));
    if (tabActions.close) {
      entries.push(entry(`close-tab:${key}:${shown}`, 'Close tab…', { kind: 'close-tab', space, tab: shown }));
    }
  }
  for (const tab of otherTabs) {
    entries.push(entry(`go-to-tab:${key}:${tab.id}`, `Go to tab: ${tab.label}`, { kind: 'go-to-tab', space, tab: tab.id }));
  }
  return entries;
}

function panelEntries(panels: PalettePanels): PaletteEntry[] {
  const { space } = panels;
  const key = spaceKeyId(space);
  const entries: PaletteEntry[] = [];
  for (const summary of panels.panels) {
    if (summary.state === 'removed') continue;
    const tile = panels.tiles.get(summary.id) ?? null;
    if (tile === null && !panels.editable) continue;
    const state = summary.state.replaceAll('_', ' ');
    entries.push({
      id: `panel:${key}:${summary.id}`,
      group: GROUP_PANEL,
      label: plainText(panelLabelMarked(summary)),
      labelMarked: panelLabelMarked(summary),
      ...described([
        `${panels.hostName} `,
        { code: folderName(space.path) },
        ` ${summary.renderer} ${state}` + (tile === null ? ', not in a tile' : ''),
      ]),
      action: { kind: 'show-panel', space, panel: summary.id, tile },
    });
  }
  return entries;
}

/** One entry per closed panel, offered only while the layout can be changed: a reopen places it. */
function closedPanelEntries(panels: PalettePanels): PaletteEntry[] {
  if (!panels.editable) return [];
  const { space } = panels;
  const key = spaceKeyId(space);
  const tile = panels.focusedTile ?? panels.focused?.tile ?? null;
  return panels.closedPanels.map((closed) => ({
    id: `closed-panel:${key}:${closed.id}`,
    group: GROUP_PANEL,
    label: closed.title ?? closed.id,
    labelMarked: closed.title ?? [{ code: closed.id }],
    ...described([
      `${panels.hostName} `,
      { code: folderName(space.path) },
      ` ${closed.renderer} closed`,
    ]),
    action: { kind: 'reopen-panel', space, panel: closed.id, tile },
  }));
}

/** What the palette and its errors call a session matched to no terminal; never its ID. */
export function sessionName({ agent, title }: SessionView): string {
  return title === null ? `${agent} session` : `${title} (${agent})`;
}

/**
 * The entries for the terminals of the space whose terminal actions are on: Rename terminal…, End terminal… for a
 * running one, Remove terminal for an exited one, and Stop events for one with an event
 * subscription, whatever its state, and for each session matched to no terminal. Nothing is
 * offered while its host isn't connected, or while its list is the last connection's, kept
 * until this connection's first one arrives.
 */
function terminalActionEntries(snapshot: HostsSnapshot, space: SpaceKey): PaletteEntry[] {
  const key = spaceKeyId(space);
  const entries: PaletteEntry[] = [];
  for (const host of snapshot.hosts) {
    const session = actionSessionOf(host);
    if (session === null) continue;
    for (const listed of host.spaces) {
      if (!sameSpace(listed.key, space)) continue;
      for (const terminal of listed.terminals) {
        const detail = described([`${host.name} `, { code: listed.name }, ' ', { code: terminal.command }]);
        entries.push({
          id: `rename-terminal:${key}:${terminal.id}:${sessionKey(session)}`,
          group: GROUP_TERMINAL,
          label: `Rename terminal…: ${terminal.name}`,
          ...detail,
          action: { kind: 'rename-terminal', space, terminalId: terminal.id, session },
        });
        if (terminal.state === 'running' || terminal.state === 'exited') {
          const running = terminal.state === 'running';
          entries.push({
            // The session is part of the ID, which keys the option: a new session replaces it.
            id: `${running ? 'end' : 'remove'}-terminal:${key}:${terminal.id}:${sessionKey(session)}`,
            group: GROUP_TERMINAL,
            label: `${running ? 'End terminal…' : 'Remove terminal'}: ${terminal.name}`,
            ...detail,
            action: {
              kind: running ? 'end-terminal' : 'remove-terminal',
              space,
              terminalId: terminal.id,
              session,
            },
          });
        }
        if (terminal.subscribed !== null) {
          entries.push({
            id: `stop-events:${key}:${terminal.id}:${sessionKey(session)}`,
            group: GROUP_TERMINAL,
            label: `Stop events: ${terminal.name}`,
            ...detail,
            action: { kind: 'stop-events', space, target: terminal.id, session },
          });
        }
      }
      for (const agentSession of listed.sessions) {
        entries.push({
          id: `stop-events:${key}:session:${agentSession.id}:${sessionKey(session)}`,
          group: GROUP_TERMINAL,
          label: `Stop events: ${sessionName(agentSession)}`,
          ...described([`${host.name} `, { code: listed.name }]),
          action: { kind: 'stop-events', space, target: { session: agentSession.id }, session },
        });
      }
    }
  }
  return entries;
}

/**
 * `addTerminal` is the space whose Add terminal button is enabled (selected, its host
 * connected), or null. The entry opens that menu; the menu's click stays the approval.
 * `terminalActions` is the space whose terminals may be ended or removed, or have their event
 * subscriptions stopped, on the same terms. `includeSettings` adds the Settings entry,
 * `includeAbout` that of About Combine and `includeSetup` that of Set up this Mac. Spaces,
 * and the terminals and blocked terminals under them, come in rail order: each host's
 * `spaceOrders` entry first, then by name.
 */
export function buildPaletteEntries(
  snapshot: HostsSnapshot,
  panels: PalettePanels | null = null,
  addTerminal: SpaceKey | null = null,
  terminalActions: SpaceKey | null = null,
  includeSettings = false,
  spaceOrders: ReadonlyMap<HostId, readonly string[]> = NO_ORDERS,
  includeAbout = false,
  includeSetup = false,
  closeSpace: { space: SpaceKey; label: string; reason: string | null } | null = null,
  renameSpace: { space: SpaceKey; reason: string | null } | null = null,
  tests: readonly AgentTest[] = [],
): PaletteEntry[] {
  const ordered = (host: HostView): SpaceView[] =>
    sortSpaces(host.spaces, host.hostId === null ? [] : (spaceOrders.get(host.hostId) ?? []));
  const entries: PaletteEntry[] = panels === null ? [] : [...layoutTabEntries(panels), ...panelActionEntries(panels)];
  if (addTerminal !== null) {
    entries.push({
      id: `add-terminal:${spaceKeyId(addTerminal)}`,
      group: GROUP_PANEL_ACTION,
      label: 'Add terminal',
      ...described(['in ', { code: folderName(addTerminal.path) }]),
      action: { kind: 'add-terminal', space: addTerminal },
    });
  }
  if (renameSpace !== null) {
    entries.push({
      id: `rename-space:${spaceKeyId(renameSpace.space)}`,
      group: GROUP_PANEL_ACTION,
      label: 'Rename space…',
      ...refusable(renameSpace),
      action: { kind: 'rename-space', space: renameSpace.space },
    });
  }
  if (closeSpace !== null) {
    entries.push({
      id: `close-space:${spaceKeyId(closeSpace.space)}`,
      group: GROUP_PANEL_ACTION,
      label: closeSpace.label,
      ...refusable(closeSpace),
      action: { kind: 'close-space', space: closeSpace.space },
    });
  }
  for (const test of tests) {
    entries.push({
      id: `watch-test:${test.id}`,
      group: GROUP_PANEL_ACTION,
      label: `Watch the test of ${test.agentName}`,
      ...described([{ code: pageName(test) }]),
      action: { kind: 'watch-test', test },
    });
  }
  for (const host of snapshot.hosts) {
    for (const space of ordered(host)) {
      entries.push({
        id: `space:${spaceKeyId(space.key)}`,
        group: GROUP_SPACE,
        label: space.name,
        ...described([`${host.name} `, { code: space.key.path }]),
        action: { kind: 'switch-space', space: space.key },
      });
    }
  }
  for (const { host, space, terminal, kind } of blockedTerminals(snapshot, ordered)) {
    entries.push({
      id: `blocked:${spaceKeyId(space.key)}:${terminal.id}`,
      group: GROUP_TERMINAL,
      label: `Blocked: ${terminal.name}`,
      ...described([`${host.name} `, { code: space.name }, kind === null ? '' : ` ${kind}`]),
      action: { kind: 'focus-terminal', space: space.key, terminalId: terminal.id },
    });
  }
  for (const host of snapshot.hosts) {
    for (const space of ordered(host)) {
      for (const terminal of space.terminals) {
        entries.push({
          id: `terminal:${spaceKeyId(space.key)}:${terminal.id}`,
          group: GROUP_TERMINAL,
          label: terminal.name,
          ...described([`${host.name} `, { code: space.name }, ' ', { code: terminal.command }]),
          action: { kind: 'focus-terminal', space: space.key, terminalId: terminal.id },
        });
      }
    }
  }
  if (terminalActions !== null) entries.push(...terminalActionEntries(snapshot, terminalActions));
  if (panels !== null) entries.push(...panelEntries(panels), ...closedPanelEntries(panels));
  for (const host of snapshot.hosts) {
    if (host.connection.kind !== 'failed') continue;
    entries.push({
      id: `retry:${host.name}`,
      group: GROUP_HOST,
      label: `Retry ${host.name}`,
      ...described(describeHost(host)),
      action: { kind: 'retry-host', hostName: host.name },
    });
  }
  if (includeSettings) {
    entries.push({
      id: 'settings',
      group: GROUP_APP,
      label: 'Settings…',
      detail: 'Theme and fonts',
      action: { kind: 'open-settings' },
    });
  }
  if (includeSetup) {
    entries.push({
      id: 'setup',
      group: GROUP_APP,
      label: 'Set up this Mac',
      detail: 'Install Combine on this Mac, update it or remove it',
      action: { kind: 'open-setup' },
    });
  }
  if (includeAbout) {
    entries.push({
      id: 'about',
      group: GROUP_APP,
      label: 'About Combine',
      detail: 'Version and license',
      action: { kind: 'open-about' },
    });
  }
  return entries;
}

/** Runs an entry; `opener` says whether Enter ran it or the pointer did. */
export function runPaletteAction(
  action: PaletteAction,
  handlers: PaletteHandlers,
  opener: CloseOpener = 'pointer',
): void {
  switch (action.kind) {
    case 'switch-space':
      handlers.onSelectSpace(action.space);
      return;
    case 'focus-terminal':
      handlers.onSelectTerminal(action.space, action.terminalId);
      return;
    case 'watch-test':
      handlers.onWatchTest?.(action.test);
      return;
    case 'retry-host':
      handlers.onRetryHost(action.hostName);
      return;
    case 'show-panel':
      handlers.onShowPanel?.(action.space, action.panel, action.tile);
      return;
    case 'close-panel':
      handlers.onClosePanel?.(action.space, action.panel, opener);
      return;
    case 'pin-panel':
      handlers.onPinPanel?.(action.space, action.panel);
      return;
    case 'show-fields':
      handlers.onShowFields?.(action.space, action.panel);
      return;
    case 'reopen-panel':
      handlers.onReopenPanel?.(action.space, action.panel, action.tile);
      return;
    case 'show-active-terminal':
      handlers.onShowActiveTerminal?.(action.space, action.tile);
      return;
    case 'show-tracker':
      handlers.onShowTracker?.(action.space, action.tile);
      return;
    case 'show-web':
      handlers.onShowWeb?.(action.space, action.tile);
      return;
    case 'move-panel':
      handlers.onMovePanel?.(action.space, action.tile, action.panel, opener);
      return;
    case 'move-tile':
      handlers.onMoveTile?.(action.space, action.tile, opener);
      return;
    case 'add-panel':
      handlers.onAddPanel?.(action.space, action.tile, opener);
      return;
    case 'open-file':
      handlers.onOpenFile?.(action.space, action.tile);
      return;
    case 'add-terminal':
      handlers.onAddTerminal?.(action.space);
      return;
    case 'close-space':
      handlers.onCloseSpace?.(action.space, opener);
      return;
    case 'rename-space':
      handlers.onRenameSpace?.(action.space);
      return;
    case 'rename-terminal':
      handlers.onRenameTerminal?.(action.space, action.terminalId, action.session);
      return;
    case 'end-terminal':
      handlers.onEndTerminal?.(action.space, action.terminalId, opener, action.session);
      return;
    case 'remove-terminal':
      handlers.onRemoveTerminal?.(action.space, action.terminalId, action.session);
      return;
    case 'stop-events':
      handlers.onStopEvents?.(action.space, action.target, action.session);
      return;
    case 'open-settings':
      handlers.onOpenSettings?.();
      return;
    case 'open-setup':
      handlers.onOpenSetup?.();
      break;
    case 'open-about':
      handlers.onOpenAbout?.();
      return;
    case 'go-to-tab':
      handlers.onGoToTab?.(action.space, action.tab);
      return;
    case 'new-tab':
      handlers.onNewTab?.(action.space);
      return;
    case 'rename-tab':
      handlers.onRenameTab?.(action.space, action.tab);
      return;
    case 'close-tab':
      handlers.onCloseTab?.(action.space, action.tab, opener);
      return;
  }
}
