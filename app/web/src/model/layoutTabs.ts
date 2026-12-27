import type { ClientSpaceState } from './clientState';
import { type Dict, dictGet, dictWith, dictWithout, emptyDict } from './dict';
import {
  type LayoutTab, allTiles, firstTileId, layoutTiles, newlyActiveTiles, shownPanel, tabOfTile, tileHolding,
} from './layout';
import { ACTIVE_TERMINAL_TAB, TRACKER_TAB, WEB_TAB, isTerminalTab } from './terminalTabs';

/** The layout tab a space showed last in this run of the app, and the order the tabs were in then. */
export interface LastShownTab {
  id: string;
  order: readonly string[];
}

/** What a layout tab is called: its name, else its place among the space's tabs. */
export function layoutTabLabel(tab: LayoutTab, index: number): string {
  return tab.name ?? `Tab ${index + 1}`;
}

/**
 * The layout tab to show: the stored one, else the one shown last. When that has gone, the next tab
 * that survives in the order it had, else the previous one; with nothing to go by, the first tab.
 */
export function resolveShownTab(
  tabs: readonly LayoutTab[],
  stored: string | undefined,
  last: LastShownTab | null,
): LayoutTab {
  const byId = (id: string | undefined): LayoutTab | undefined => tabs.find((tab) => tab.id === id);
  const kept = byId(stored) ?? byId(last?.id);
  if (kept !== undefined) return kept;
  if (last !== null) {
    const at = last.order.indexOf(last.id);
    for (const id of [...last.order.slice(at + 1), ...last.order.slice(0, at).reverse()]) {
      const neighbour = byId(id);
      if (neighbour !== undefined) return neighbour;
    }
  }
  const [first] = tabs;
  if (first === undefined) throw new Error('a layout has no tabs');
  return first;
}

/** The focused tile of a layout tab: the stored one the tab holds, else the tab's first. */
export function focusedTileOf(state: ClientSpaceState | undefined, tab: LayoutTab): string {
  const tiles = layoutTiles(tab.root);
  const focused = state?.focusedTile ?? null;
  if (focused !== null && tiles.has(focused)) return focused;
  const kept = state?.tabFocus === undefined ? undefined : dictGet(state.tabFocus, tab.id);
  return kept !== undefined && tiles.has(kept) ? kept : firstTileId(tab.root);
}

/**
 * Focuses `tile`, and makes `panel` its active panel tab when given. A tile in a hidden layout tab
 * changes that tab's `tabFocus` only; any other tile becomes `focusedTile`. The only writer of
 * `focusedTile`; the same object when nothing changes.
 */
export function withFocusedTile(
  state: ClientSpaceState,
  tabs: readonly LayoutTab[],
  shownTab: string,
  tile: string,
  panel?: string,
): ClientSpaceState {
  const holder = tabOfTile(tabs, tile);
  let next = state;
  if (holder !== null && holder.id !== shownTab) {
    const tabFocus = state.tabFocus ?? emptyDict<string>();
    if (dictGet(tabFocus, holder.id) !== tile) next = { ...state, tabFocus: dictWith(tabFocus, holder.id, tile) };
  } else if (state.focusedTile !== tile) {
    next = { ...state, focusedTile: tile };
  }
  if (panel === undefined || dictGet(next.activeTabs, tile) === panel) return next;
  return { ...next, activeTabs: dictWith(next.activeTabs, tile, panel) };
}

/** The state with what each of `tiles` shows in `tabs` stored as the user's choice. */
export function withShownKept(
  state: ClientSpaceState, tabs: readonly LayoutTab[], tiles: Iterable<string> = allTiles(tabs).keys(),
): ClientSpaceState {
  const held = allTiles(tabs);
  let { activeTabs } = state;
  for (const id of tiles) {
    const tile = held.get(id);
    const chosen = dictGet(activeTabs, id);
    if (tile === undefined || (chosen !== undefined && tile.panels.includes(chosen))) continue;
    const shown = shownPanel({ id, ...tile }, emptyDict());
    if (shown !== null) activeTabs = dictWith(activeTabs, id, shown);
  }
  return activeTabs === state.activeTabs ? state : { ...state, activeTabs };
}

/**
 * The state as the layout goes from `before` to `next`: a panel the daemon put in front of a tile
 * replaces the tab the user had chosen there. With `holdBack` it stays behind what the tile shows, and
 * only a tile left with nothing else shows it.
 */
export function withArrivals(
  state: ClientSpaceState, before: readonly LayoutTab[], next: readonly LayoutTab[], holdBack: boolean,
): ClientSpaceState {
  const named = newlyActiveTiles(before, next);
  const kept = holdBack ? withShownKept(state, before, named) : state;
  const tiles = allTiles(next);
  const cleared = named.filter((id) => {
    const shown = dictGet(kept.activeTabs, id);
    return shown !== undefined && !(holdBack && tiles.get(id)?.panels.includes(shown) === true);
  });
  return cleared.length === 0 ? kept : { ...kept, activeTabs: dictWithout(kept.activeTabs, cleared) };
}

/**
 * The state showing the layout tab `shown`: the focus of the tab that was shown moves into
 * `tabFocus`, and the new one's becomes `focusedTile`. Entries of tabs that are gone are dropped.
 */
export function withShownTab(state: ClientSpaceState, tabs: readonly LayoutTab[], shown: string): ClientSpaceState {
  const target = tabs.find((tab) => tab.id === shown);
  if (target === undefined) return state;
  const tabFocus = emptyDict<string>();
  for (const tab of tabs) {
    const kept = state.tabFocus === undefined ? undefined : dictGet(state.tabFocus, tab.id);
    if (kept !== undefined && tab.id !== shown) tabFocus[tab.id] = kept;
  }
  const left = state.focusedTile === null ? null : tabOfTile(tabs, state.focusedTile);
  if (left !== null && left.id !== shown && state.focusedTile !== null) tabFocus[left.id] = state.focusedTile;
  const { tabFocus: _old, ...rest } = state;
  const moved: ClientSpaceState = {
    ...rest,
    shownTab: shown,
    ...(Object.keys(tabFocus).length === 0 ? {} : { tabFocus }),
  };
  return withFocusedTile(moved, tabs, shown, focusedTileOf(state, target));
}

/**
 * The state as a live layout that shows `shown` has it stored. With two or more tabs it names the
 * shown one, so another window's reorder can't switch this one; with one tab it holds neither
 * `shownTab` nor `tabFocus`. The same object when it already does.
 */
export function settleShownTab(state: ClientSpaceState, tabs: readonly LayoutTab[], shown: string): ClientSpaceState {
  const several = tabs.length > 1;
  if (several) {
    const gone = Object.keys(state.tabFocus ?? {}).some((id) => !tabs.some((tab) => tab.id === id));
    return state.shownTab === shown && !gone ? state : withShownTab(state, tabs, shown);
  }
  if (state.shownTab === undefined && state.tabFocus === undefined) return state;
  const { shownTab: _shown, tabFocus: _focus, ...rest } = withShownTab(state, tabs, shown);
  return rest;
}

/**
 * The tile of the layout tab `tab` that holds the panel; else, for a data panel only, which a space
 * holds once, the tile of any tab; else null.
 */
export function panelHolder(tabs: readonly LayoutTab[], tab: string, panel: string): string | null {
  const own = tabs.find((candidate) => candidate.id === tab);
  const here = own === undefined ? null : tileHolding(own.root, panel);
  if (here !== null || isTerminalTab(panel)) return here;
  for (const candidate of tabs) {
    const tile = tileHolding(candidate.root, panel);
    if (tile !== null) return tile;
  }
  return null;
}

const MAX_TAB_NAME_BYTES = 64;
const CONTROL = /\p{Cc}/gu;

/** The longest start of `text` that fits a tab name, never splitting a character. */
export function clipTabName(text: string): string {
  const encoder = new TextEncoder();
  let bytes = 0;
  let end = 0;
  for (const character of text) {
    bytes += encoder.encode(character).length;
    if (bytes > MAX_TAB_NAME_BYTES) break;
    end += character.length;
  }
  return text.slice(0, end);
}

/** The name typed text gives a tab: null, so `Tab N`, when nothing is left of it. */
export function cleanTabName(text: string): string | null {
  const name = clipTabName(text.replace(CONTROL, '').trim()).trimEnd();
  return name === '' ? null : name;
}

/** Every panel ID the tab's tiles hold, each once. */
export function tabPanels(tab: LayoutTab): string[] {
  return [...new Set([...layoutTiles(tab.root).values()].flatMap((tile) => tile.panels))];
}

/** As many as the daemon takes, and as a space can have. */
const SHOWN_PANELS_MAX = 100;

/** The data panels the tab shows: each tile's shown one. A panel behind another tab of its tile isn't among them. */
export function panelsInSight(tab: LayoutTab, activeTabs: Readonly<Dict<string>>): string[] {
  return [...layoutTiles(tab.root)].flatMap(([id, tile]) => {
    const shown = shownPanel({ id, ...tile }, activeTabs);
    return shown === null || isTerminalTab(shown) ? [] : [shown];
  }).slice(0, SHOWN_PANELS_MAX);
}

/**
 * What closing a tab takes off the screen that the user is asked about: its data panels, and its
 * pinned terminals. The follow-active terminal counts as neither.
 */
export function closingLoses(panels: readonly string[]): { panels: number; terminals: number } {
  const terminals = panels.filter((panel) => isTerminalTab(panel) && panel !== ACTIVE_TERMINAL_TAB && panel !== TRACKER_TAB && panel !== WEB_TAB).length;
  return { panels: panels.filter((panel) => !isTerminalTab(panel)).length, terminals };
}
