import { type Dict, dictGet, dictWith, dictWithout, emptyDict } from './dict';
import {
  type DecimalU64,
  ModelError,
  type TermId,
  asRecord,
  compareDecimalU64,
  parseDecimalU64,
} from './ids';
import { PANEL_VIEW_KEY, withoutFolds } from './panelView';
import type { JsonObject } from './records';

/**
 * A `view` entry is stored only while the host's client state file stays within this: three
 * quarters of the 1 MiB the native store accepts.
 */
export const VIEW_FILE_MAX_BYTES = 786_432;

export interface LastSpace {
  spaceId: string;
  selectedAtMs: DecimalU64;
}

export interface ClientSpaceState {
  spaceId: string;
  focusedTile: string | null;
  activeTerminal: TermId | null;
  activeTabs: Dict<string>;
  /** Canonical daemon JSON text; native state files hold the corresponding JSON values. */
  selectionState?: Dict<string>;
  viewState?: Dict<Dict<unknown>>;
  /** The layout tab shown; absent while the layout has one tab. */
  shownTab?: string;
  /** The focused tile of each layout tab but the shown one, whose focus is `focusedTile`; absent while empty. */
  tabFocus?: Dict<string>;
}

export interface ClientState {
  version: number;
  lastSpace: LastSpace | null;
  spaces: Dict<ClientSpaceState>;
  /** The user's order of the host's spaces in the rail, by space ID; absent while empty (#290). */
  spaceOrder?: readonly string[];
  /** The host's rail section is collapsed; absent while false (#290). */
  collapsed?: boolean;
  error: string | null;
}

export interface LayoutTile {
  panels: readonly string[];
  active: string | null;
}

export type LayoutTiles = ReadonlyMap<string, LayoutTile>;

export interface RestoredSpaceState {
  focusedTile: string | null;
  activeTerminal: TermId | null;
  activeTabs: Dict<string>;
}

function str(value: unknown, what: string): string {
  if (typeof value !== 'string') throw new ModelError(`${what} must be a string`);
  return value;
}

function nullableStr(value: unknown, what: string): string | null {
  return value === null ? null : str(value, what);
}

export function emptySpaceState(spaceId: string): ClientSpaceState {
  return { spaceId, focusedTile: null, activeTerminal: null, activeTabs: emptyDict() };
}

/** Patch one acknowledged selection without changing any other part of the complete space state. */
export function withSelection(state: ClientSpaceState, key: string, value: string | null): ClientSpaceState {
  const current = state.selectionState;
  if ((current === undefined ? undefined : dictGet(current, key)) === (value ?? undefined)) return state;
  const selectionState = emptyDict<string>();
  for (const [name, text] of Object.entries(current ?? {})) {
    if (name !== key) selectionState[name] = text;
  }
  if (value !== null) selectionState[key] = value;
  const { selectionState: _old, ...rest } = state;
  return Object.keys(selectionState).length === 0 ? rest : { ...rest, selectionState };
}

export function defaultClientState(error: string | null = null): ClientState {
  return { version: 1, lastSpace: null, spaces: emptyDict(), error };
}

function parseSpaceState(value: unknown, what: string): ClientSpaceState {
  const r = asRecord(value, what);
  const tabs = asRecord(r['activeTabs'], `${what}.activeTabs`);
  const activeTabs = emptyDict<string>();
  for (const [tile, panel] of Object.entries(tabs)) {
    activeTabs[tile] = str(panel, `${what}.activeTabs.${tile}`);
  }
  const terminal = r['activeTerminal'];
  const state: ClientSpaceState = {
    spaceId: str(r['spaceId'], `${what}.spaceId`),
    focusedTile: nullableStr(r['focusedTile'], `${what}.focusedTile`),
    activeTerminal: terminal === null ? null : (str(terminal, `${what}.activeTerminal`) as TermId),
    activeTabs,
  };
  if (r['selectionState'] !== undefined) {
    const selection = emptyDict<string>();
    for (const [key, text] of Object.entries(asRecord(r['selectionState'], `${what}.selectionState`))) {
      selection[key] = str(text, `${what}.selectionState.${key}`);
    }
    if (Object.keys(selection).length > 0) state.selectionState = selection;
  }
  const viewState = parseViewState(r['viewState'], `${what}.viewState`);
  if (viewState !== undefined) state.viewState = viewState;
  if (r['shownTab'] !== undefined) state.shownTab = str(r['shownTab'], `${what}.shownTab`);
  if (r['tabFocus'] !== undefined) {
    const focus = emptyDict<string>();
    for (const [tab, tile] of Object.entries(asRecord(r['tabFocus'], `${what}.tabFocus`))) {
      focus[tab] = str(tile, `${what}.tabFocus.${tab}`);
    }
    if (Object.keys(focus).length > 0) state.tabFocus = focus;
  }
  return state;
}

function parseViewState(value: unknown, what: string): Dict<Dict<unknown>> | undefined {
  if (value === undefined) return undefined;
  const panels = emptyDict<Dict<unknown>>();
  for (const [panel, keys] of Object.entries(asRecord(value, what))) {
    const entry = emptyDict<unknown>();
    for (const [key, view] of Object.entries(asRecord(keys, `${what}.${panel}`))) {
      entry[key] = view;
    }
    panels[panel] = entry;
  }
  return panels;
}

export function parseClientState(json: unknown): ClientState {
  const r = asRecord(json, 'client state');
  const last = r['lastSpace'];
  const lastRecord = last === null ? null : asRecord(last, 'client state.lastSpace');
  const spaces = emptyDict<ClientSpaceState>();
  for (const [path, state] of Object.entries(asRecord(r['spaces'], 'client state.spaces'))) {
    spaces[path] = parseSpaceState(state, `client state.spaces.${path}`);
  }
  const version = r['version'];
  if (typeof version !== 'number' || !Number.isInteger(version)) {
    throw new ModelError('client state.version must be an integer');
  }
  const state: ClientState = {
    version,
    lastSpace:
      lastRecord === null
        ? null
        : {
            spaceId: str(lastRecord['spaceId'], 'client state.lastSpace.spaceId'),
            selectedAtMs: parseDecimalU64(lastRecord['selectedAtMs']),
          },
    spaces,
    error: nullableStr(r['error'], 'client state.error'),
  };
  const order = parseSpaceOrder(r['spaceOrder']);
  if (order.length > 0) state.spaceOrder = order;
  const collapsed = r['collapsed'];
  if (collapsed !== undefined) {
    if (typeof collapsed !== 'boolean') throw new ModelError('client state.collapsed must be a boolean');
    if (collapsed) state.collapsed = true;
  }
  return state;
}

function parseSpaceOrder(value: unknown): string[] {
  if (value === undefined) return [];
  if (!Array.isArray(value)) throw new ModelError('client state.spaceOrder must be an array');
  return value.map((id, index) => str(id, `client state.spaceOrder[${index}]`));
}

/** The host's stored space order; empty when it has none. */
export function spaceOrderOf(state: ClientState | undefined): readonly string[] {
  return state?.spaceOrder ?? [];
}

/** Whether the host's rail section is stored as collapsed. */
export function isCollapsed(state: ClientState | undefined): boolean {
  return state?.collapsed === true;
}

/** The host's state with `order` as its space order, left out when empty; the same object when unchanged. */
export function withSpaceOrder(state: ClientState, order: readonly string[]): ClientState {
  const current = spaceOrderOf(state);
  if (current.length === order.length && current.every((id, index) => id === order[index])) return state;
  const { spaceOrder: _old, ...rest } = state;
  return order.length === 0 ? rest : { ...rest, spaceOrder: [...order] };
}

/** The host's state with its section collapsed or not, left out when not; the same object when unchanged. */
export function withCollapsed(state: ClientState, collapsed: boolean): ClientState {
  if (isCollapsed(state) === collapsed) return state;
  const { collapsed: _old, ...rest } = state;
  return collapsed ? { ...rest, collapsed: true } : rest;
}

export function newestLastSpace<T extends { lastSpace: LastSpace | null }>(
  candidates: readonly T[],
): T | null {
  let best: T | null = null;
  for (const candidate of candidates) {
    if (candidate.lastSpace === null) continue;
    if (
      best === null ||
      best.lastSpace === null ||
      compareDecimalU64(candidate.lastSpace.selectedAtMs, best.lastSpace.selectedAtMs) > 0
    ) {
      best = candidate;
    }
  }
  return best;
}

export function pruneActiveTabs(tabs: Readonly<Dict<string>>, layout: LayoutTiles): Dict<string> {
  const kept = emptyDict<string>();
  for (const [tile, panel] of Object.entries(tabs)) {
    if (layout.get(tile)?.panels.includes(panel)) kept[tile] = panel;
  }
  return kept;
}

/** The space state without the stored active tab of each listed tile; the same object when none has one. */
export function withoutActiveTabs(
  state: ClientSpaceState,
  tiles: readonly string[],
): ClientSpaceState {
  if (!tiles.some((tile) => dictGet(state.activeTabs, tile) !== undefined)) return state;
  return { ...state, activeTabs: dictWithout(state.activeTabs, tiles) };
}

/** The stored view state of `key` (`table`) for a panel, if there is one. */
export function panelViewOf(
  state: ClientSpaceState | undefined,
  panelId: string,
  key: string,
): unknown {
  const panel = state?.viewState === undefined ? undefined : dictGet(state.viewState, panelId);
  return panel === undefined ? undefined : dictGet(panel, key);
}

function withViewState(state: ClientSpaceState, viewState: Dict<Dict<unknown>>): ClientSpaceState {
  const { viewState: _old, ...rest } = state;
  return Object.keys(viewState).length === 0 ? rest : { ...rest, viewState };
}

/**
 * The space state with `value` stored as the panel's view state under `key`; `null` removes
 * it, and a panel left with no key is removed too. The same object when nothing changes.
 */
export function withPanelView(
  state: ClientSpaceState,
  panelId: string,
  key: string,
  value: JsonObject | null,
): ClientSpaceState {
  const current = panelViewOf(state, panelId, key);
  if (current === undefined ? value === null : JSON.stringify(current) === JSON.stringify(value)) {
    return state;
  }
  const next = emptyDict<Dict<unknown>>();
  for (const [panel, keys] of Object.entries(state.viewState ?? emptyDict<Dict<unknown>>())) next[panel] = keys;
  const keys = emptyDict<unknown>();
  for (const [k, v] of Object.entries(next[panelId] ?? emptyDict())) {
    if (k !== key) keys[k] = v;
  }
  if (value !== null) keys[key] = value;
  if (Object.keys(keys).length === 0) delete next[panelId];
  else next[panelId] = keys;
  return withViewState(state, next);
}

/** A space as the native file holds it. */
function storedSpace(state: ClientSpaceState): JsonObject {
  const selection = emptyDict<unknown>();
  for (const [key, text] of Object.entries(state.selectionState ?? {})) selection[key] = JSON.parse(text);
  return {
    space_id: state.spaceId,
    focused_tile: state.focusedTile,
    active_terminal: state.activeTerminal,
    active_tabs: state.activeTabs,
    ...(Object.keys(selection).length === 0 ? {} : { selection_state: selection }),
    ...(state.viewState === undefined ? {} : { view_state: state.viewState }),
    ...(state.shownTab === undefined ? {} : { shown_tab: state.shownTab }),
    ...(state.tabFocus === undefined ? {} : { tab_focus: state.tabFocus }),
  };
}

/**
 * The size of the host's client state file, printed as the native store prints it. A float in a
 * selection can print a few bytes shorter here; the margin below the store's limit covers that.
 */
export function storedBytes(state: ClientState): number {
  const spaces = emptyDict<JsonObject>();
  for (const [path, space] of Object.entries(state.spaces)) spaces[path] = storedSpace(space);
  const last = state.lastSpace;
  const file = {
    version: state.version,
    last_space: last === null ? null : { space_id: last.spaceId, selected_at_ms: Number(last.selectedAtMs) },
    spaces,
    ...(state.spaceOrder === undefined ? {} : { space_order: state.spaceOrder }),
    ...(state.collapsed === true ? { collapsed: true } : {}),
  };
  // The store ends the file with a newline.
  return new TextEncoder().encode(JSON.stringify(file, null, 2)).length + 1;
}

/**
 * `withPanelView` for the panel's `view` entry, which is removed instead of stored when the host's
 * file, with `state` as its space at `path`, would pass `VIEW_FILE_MAX_BYTES`.
 */
export function withBoundedPanelView(
  host: ClientState,
  path: string,
  state: ClientSpaceState,
  panelId: string,
  value: JsonObject | null,
): ClientSpaceState {
  const next = withPanelView(state, panelId, PANEL_VIEW_KEY, value);
  const fits = (space: ClientSpaceState) =>
    storedBytes({ ...host, spaces: dictWith(host.spaces, path, space) }) <= VIEW_FILE_MAX_BYTES;
  if (value === null || fits(next)) return next;
  const shorter = withoutFolds(value);
  if (shorter !== null && shorter !== value) {
    const without = withPanelView(state, panelId, PANEL_VIEW_KEY, shorter);
    if (fits(without)) return without;
  }
  return withPanelView(state, panelId, PANEL_VIEW_KEY, null);
}

/** The space state keeping the view state of the listed panels only; the same object when none is dropped. */
export function prunePanelViews(
  state: ClientSpaceState,
  keep: ReadonlySet<string>,
): ClientSpaceState {
  const viewState = state.viewState;
  if (viewState === undefined || Object.keys(viewState).every((panel) => keep.has(panel))) {
    return state;
  }
  const next = emptyDict<Dict<unknown>>();
  for (const [panel, keys] of Object.entries(viewState)) {
    if (keep.has(panel)) next[panel] = keys;
  }
  return withViewState(state, next);
}

/** The stored state of the space at `path`, if there is one. */
export function storedSpaceState(
  state: ClientState | undefined,
  path: string,
): ClientSpaceState | undefined {
  return state === undefined ? undefined : dictGet(state.spaces, path);
}

/**
 * Applies a stored space state to what is on screen now. Values that no longer exist are dropped
 * and nothing is written back. A stored active tab wins over the tile's own `active`.
 */
export function restoreSpaceState(
  state: ClientSpaceState | undefined,
  layout: LayoutTiles,
  terminalIds: ReadonlySet<string>,
): RestoredSpaceState {
  const activeTabs = emptyDict<string>();
  for (const [tile, { active }] of layout) {
    if (active !== null) activeTabs[tile] = active;
  }
  if (state === undefined) return { focusedTile: null, activeTerminal: null, activeTabs };
  for (const [tile, panel] of Object.entries(pruneActiveTabs(state.activeTabs, layout))) {
    activeTabs[tile] = panel;
  }
  return {
    focusedTile:
      state.focusedTile !== null && layout.has(state.focusedTile) ? state.focusedTile : null,
    activeTerminal:
      state.activeTerminal !== null && terminalIds.has(state.activeTerminal)
        ? state.activeTerminal
        : null,
    activeTabs,
  };
}
