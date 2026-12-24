import { type DecimalU64, ModelError, asRecord, parseDecimalU64 } from './ids';
import type { LayoutTile, LayoutTiles } from './clientState';
import { type Dict, dictGet } from './dict';

export type SplitDirection = 'h' | 'v';

/** The ratio a new split starts at: the first child's share of the split. */
export const SPLIT_RATIO = 0.5;

/** The most ops the daemon accepts in one batch. */
export const MAX_WIRE_OPS = 32;

/** The most layout tabs a space holds. */
export const MAX_LAYOUT_TABS = 16;

/** The longest name of a layout tab, in bytes of UTF-8. */
export const LAYOUT_TAB_NAME_MAX_BYTES = 64;

export type LayoutNode =
  | { type: 'split'; dir: SplitDirection; ratio: number; a: LayoutNode; b: LayoutNode }
  | { type: 'tile'; id: string; panels: string[]; active: string | null };

/** One tab of a space's layout: a tile tree, with a name or null. */
export interface LayoutTab {
  id: string;
  name: string | null;
  root: LayoutNode;
}

export interface DroppedNotice {
  opCount: number;
  message: string;
}

export interface LayoutSnapshot {
  space: string;
  layoutRevision: DecimalU64;
  /** In the order they are shown; never empty. */
  tabs: LayoutTab[];
  readOnly: boolean;
  error: string | null;
  dropped: DroppedNotice | null;
}

export type LayoutOp =
  | { op: 'set_active'; tile: string; panel: string }
  | { op: 'set_ratio'; leaves: string[]; ratio: number }
  | { op: 'move_panel'; panel: string; fromTile: string; toTile: string; index: number }
  | {
      op: 'split_tile';
      tile: string;
      dir: SplitDirection;
      newTile: string;
      ratio: number;
      panel: string | null;
      newFirst?: boolean;
    }
  | { op: 'close_tile'; tile: string }
  | { op: 'add_panel'; panel: string; tile: string | null }
  | { op: 'remove_panel'; panel: string; tile: string }
  | { op: 'add_tab'; newTab: string; newTile: string }
  | { op: 'rename_tab'; tab: string; name: string | null }
  | { op: 'close_tab'; tab: string }
  | { op: 'move_tab'; tab: string; index: number };

export type LayoutEvent =
  | { kind: 'snapshot'; hostId: string; request: DecimalU64 | null; snapshot: LayoutSnapshot }
  | { kind: 'error'; hostId: string; request: DecimalU64; code: string; message: string }
  | { kind: 'disconnected'; hostId: string };

function str(value: unknown, what: string): string {
  if (typeof value !== 'string') throw new ModelError(`${what} must be a string`);
  return value;
}

function nullableStr(value: unknown, what: string): string | null {
  return value === null ? null : str(value, what);
}

function bool(value: unknown, what: string): boolean {
  if (typeof value !== 'boolean') throw new ModelError(`${what} must be a boolean`);
  return value;
}

function finite(value: unknown, what: string): number {
  if (typeof value !== 'number' || !Number.isFinite(value)) {
    throw new ModelError(`${what} must be a finite number`);
  }
  return value;
}

function count(value: unknown, what: string): number {
  if (typeof value !== 'number' || !Number.isInteger(value) || value < 0) {
    throw new ModelError(`${what} must be a non-negative integer`);
  }
  return value;
}

function direction(value: unknown, what: string): SplitDirection {
  if (value !== 'h' && value !== 'v') throw new ModelError(`${what} must be "h" or "v"`);
  return value;
}

function strings(value: unknown, what: string): string[] {
  if (!Array.isArray(value)) throw new ModelError(`${what} must be an array`);
  return value.map((item, i) => str(item, `${what}[${i}]`));
}

export function parseLayoutNode(value: unknown, what = 'layout node'): LayoutNode {
  const r = asRecord(value, what);
  const type = r['type'];
  if (type === 'tile') {
    return {
      type,
      id: str(r['id'], `${what}.id`),
      panels: strings(r['panels'], `${what}.panels`),
      active: nullableStr(r['active'], `${what}.active`),
    };
  }
  if (type === 'split') {
    return {
      type,
      dir: direction(r['dir'], `${what}.dir`),
      ratio: finite(r['ratio'], `${what}.ratio`),
      a: parseLayoutNode(r['a'], `${what}.a`),
      b: parseLayoutNode(r['b'], `${what}.b`),
    };
  }
  throw new ModelError(`${what}.type must be "split" or "tile"`);
}

function parseLayoutTab(value: unknown, what: string): LayoutTab {
  const r = asRecord(value, what);
  return {
    id: str(r['id'], `${what}.id`),
    name: nullableStr(r['name'], `${what}.name`),
    root: parseLayoutNode(r['root'], `${what}.root`),
  };
}

function parseLayoutTabs(value: unknown, what: string): LayoutTab[] {
  if (!Array.isArray(value) || value.length === 0) throw new ModelError(`${what} must be a non-empty array`);
  return value.map((tab, i) => parseLayoutTab(tab, `${what}[${i}]`));
}

export function parseLayoutSnapshot(value: unknown): LayoutSnapshot {
  const r = asRecord(value, 'layout snapshot');
  const droppedValue = r['dropped'];
  let dropped: DroppedNotice | null = null;
  if (droppedValue !== null) {
    const d = asRecord(droppedValue, 'layout snapshot.dropped');
    dropped = {
      opCount: count(d['opCount'], 'layout snapshot.dropped.opCount'),
      message: str(d['message'], 'layout snapshot.dropped.message'),
    };
  }
  return {
    space: str(r['space'], 'layout snapshot.space'),
    layoutRevision: parseDecimalU64(r['layoutRevision']),
    tabs: parseLayoutTabs(r['tabs'], 'layout snapshot.tabs'),
    readOnly: bool(r['readOnly'], 'layout snapshot.readOnly'),
    error: nullableStr(r['error'], 'layout snapshot.error'),
    dropped,
  };
}

export function parseLayoutEvent(value: unknown): LayoutEvent {
  const r = asRecord(value, 'layout event');
  const hostId = str(r['hostId'], 'layout event.hostId');
  switch (r['kind']) {
    case 'snapshot':
      return {
        kind: 'snapshot',
        hostId,
        request: r['request'] === null ? null : parseDecimalU64(r['request']),
        snapshot: parseLayoutSnapshot(r['snapshot']),
      };
    case 'error':
      return {
        kind: 'error',
        hostId,
        request: parseDecimalU64(r['request']),
        code: str(r['code'], 'layout event.code'),
        message: str(r['message'], 'layout event.message'),
      };
    case 'disconnected':
      return { kind: 'disconnected', hostId };
    default:
      throw new ModelError('layout event.kind must be "snapshot", "error" or "disconnected"');
  }
}

export function layoutTiles(root: LayoutNode): LayoutTiles {
  const tiles = new Map<string, LayoutTile>();
  const visit = (node: LayoutNode): void => {
    if (node.type === 'tile') {
      tiles.set(node.id, { panels: node.panels, active: node.active });
      return;
    }
    visit(node.a);
    visit(node.b);
  };
  visit(root);
  return tiles;
}

/** The tiles of every tab. Tile IDs are unique across the space. */
export function allTiles(tabs: readonly LayoutTab[]): LayoutTiles {
  return new Map(tabs.flatMap((tab) => [...layoutTiles(tab.root)]));
}

/** The tab whose tree holds the tile, or null when none does. */
export function tabOfTile(tabs: readonly LayoutTab[], tile: string): LayoutTab | null {
  return tabs.find((tab) => layoutTiles(tab.root).has(tile)) ?? null;
}

/** The tree of the first tab, the one the app draws. */
export function firstRoot(tabs: readonly LayoutTab[]): LayoutNode {
  const [first] = tabs;
  if (first === undefined) throw new ModelError('a layout has no tabs');
  return first.root;
}

export function firstTileId(root: LayoutNode): string {
  return root.type === 'tile' ? root.id : firstTileId(root.a);
}

export function opTiles(op: LayoutOp): string[] {
  switch (op.op) {
    case 'set_active':
    case 'split_tile':
    case 'close_tile':
    case 'remove_panel':
      return [op.tile];
    case 'set_ratio':
      return op.leaves;
    case 'move_panel':
      return [op.fromTile, op.toTile];
    case 'add_panel':
    case 'add_tab':
    case 'rename_tab':
    case 'close_tab':
    case 'move_tab':
      return [];
  }
}

/**
 * Whether every tile and layout tab the ops name is in `tabs`, or is created earlier in the same
 * batch by a `split_tile` or an `add_tab`. An op's names are checked before what it creates is added.
 */
export function opsTilesHeld(ops: readonly LayoutOp[], tabs: readonly LayoutTab[]): boolean {
  const tiles = new Set(allTiles(tabs).keys());
  const ids = new Set(tabs.map((tab) => tab.id));
  for (const op of ops) {
    if (!opTiles(op).every((tile) => tiles.has(tile))) return false;
    if ((op.op === 'rename_tab' || op.op === 'close_tab' || op.op === 'move_tab') && !ids.has(op.tab)) return false;
    if (op.op === 'split_tile') tiles.add(op.newTile);
    if (op.op === 'add_tab') {
      tiles.add(op.newTile);
      ids.add(op.newTab);
    }
  }
  return true;
}

/** The tab a tile shows: the stored choice, else the tile's own active tab, else its first. */
export function shownTab(
  tile: { id: string; panels: readonly string[]; active: string | null },
  activeTabs: Readonly<Dict<string>>,
): string | null {
  return dictGet(activeTabs, tile.id) ?? tile.active ?? tile.panels[0] ?? null;
}

/** The ID of the tile whose panels hold the panel, or null when no tile does. */
export function tileHolding(root: LayoutNode, panel: string): string | null {
  if (root.type === 'tile') return root.panels.includes(panel) ? root.id : null;
  return tileHolding(root.a, panel) ?? tileHolding(root.b, panel);
}

/**
 * The tiles present in both layouts, in any tab, whose active panel is not one the tile held
 * before: a panel the daemon put in front of the tile, as opposed to one the user chose from what
 * was there.
 */
export function newlyActiveTiles(prev: readonly LayoutTab[], next: readonly LayoutTab[]): string[] {
  const before = allTiles(prev);
  const named: string[] = [];
  for (const [id, tile] of allTiles(next)) {
    const old = before.get(id);
    if (old !== undefined && tile.active !== null && !old.panels.includes(tile.active)) {
      named.push(id);
    }
  }
  return named;
}
