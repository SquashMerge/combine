import { type Dict, dictGet, dictWithout, emptyDict } from './dict';
import {
  type DecimalU64,
  ModelError,
  type TermId,
  asRecord,
  compareDecimalU64,
  parseDecimalU64,
} from './ids';
import type { JsonObject } from './records';

export interface LastSpace {
  spaceId: string;
  selectedAtMs: DecimalU64;
}

export interface ClientSpaceState {
  spaceId: string;
  focusedTile: string | null;
  activeTerminal: TermId | null;
  activeTabs: Dict<string>;
  groupState: unknown;
  viewState?: Dict<Dict<unknown>>;
}

export interface ClientState {
  version: number;
  lastSpace: LastSpace | null;
  spaces: Dict<ClientSpaceState>;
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
  return { spaceId, focusedTile: null, activeTerminal: null, activeTabs: emptyDict(), groupState: {} };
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
    groupState: r['groupState'],
  };
  const viewState = parseViewState(r['viewState'], `${what}.viewState`);
  if (viewState !== undefined) state.viewState = viewState;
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
  return {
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
