import { type Dict, emptyDict } from './dict';
import {
  type LayoutNode,
  type LayoutOp,
  MAX_WIRE_OPS,
  SPLIT_RATIO,
  type SplitDirection,
  layoutTiles,
  shownTab,
} from './layout';
import type { LayoutRequirement } from './layoutQueue';

/** How far the pointer moves from the press before it becomes a drag, in CSS pixels. */
export const TILE_DRAG_THRESHOLD_PX = 4;

/** The share of a tile body, from each edge, that belongs to that edge's zone. */
export const EDGE_ZONE_FRACTION = 0.25;

/** The width of the line drawn at a tab slot, in CSS pixels. */
export const SLOT_LINE_PX = 2;

export const MOVE_TOO_LARGE_NOTICE =
  'This tile has too many tabs to move in one change. Move some of its tabs first.';

export const OPTION_LEFT = 'New tile on the left';
export const OPTION_RIGHT = 'New tile on the right';
export const OPTION_ABOVE = 'New tile above';
export const OPTION_BELOW = 'New tile below';
export const OPTION_CENTER = 'Into this tile';
export const OPTION_PLACE_LEFT = 'One place left';
export const OPTION_PLACE_RIGHT = 'One place right';

export type DropZone = 'left' | 'right' | 'top' | 'bottom' | 'center';

export type DropTarget =
  | { tile: string; zone: DropZone }
  /** A slot of a tab strip. `order` is the strip the slot was read from; a different one refuses it. */
  | { tile: string; zone: 'tab'; index: number; order?: readonly string[] }
  /** One place left or right of where the tab is, in its own tile. */
  | { tile: string; zone: 'shift'; by: -1 | 1 };

export type DragSource =
  | { kind: 'tab'; tile: string; panel: string }
  | { kind: 'tile'; tile: string; shown: string };

export interface Rect {
  left: number;
  top: number;
  width: number;
  height: number;
}

export interface MovePlan {
  kind: 'move';
  ops: LayoutOp[];
  requires: LayoutRequirement[];
  /** The tab the destination tile shows once the plan is applied. */
  shows: { tile: string; panel: string };
}

export type MoveOutcome = MovePlan | { kind: 'none' } | { kind: 'stale' } | { kind: 'too-large' };

function empty(rect: Rect): boolean {
  return !(rect.width > 0 && rect.height > 0);
}

/** The zone of a tile body under the point, or null when the point is outside it or it has no area. */
export function zoneAt(body: Rect, x: number, y: number): DropZone | null {
  if (empty(body)) return null;
  const fx = (x - body.left) / body.width;
  const fy = (y - body.top) / body.height;
  if (fx < 0 || fx > 1 || fy < 0 || fy > 1) return null;
  const lo = EDGE_ZONE_FRACTION;
  const hi = 1 - EDGE_ZONE_FRACTION;
  if (fx >= lo && fx <= hi && fy >= lo && fy <= hi) return 'center';
  const distances: [DropZone, number][] = [
    ['left', fx],
    ['right', 1 - fx],
    ['top', fy],
    ['bottom', 1 - fy],
  ];
  let nearest = distances[0] as [DropZone, number];
  for (const entry of distances) {
    if (entry[1] < nearest[1]) nearest = entry;
  }
  return nearest[0];
}

/** The part of the body a drop in the zone fills: the matching half of it, or all of it. */
export function zonePreview(body: Rect, zone: DropZone): Rect {
  const halfW = body.width / 2;
  const halfH = body.height / 2;
  switch (zone) {
    case 'left':
      return { left: body.left, top: body.top, width: halfW, height: body.height };
    case 'right':
      return { left: body.left + halfW, top: body.top, width: halfW, height: body.height };
    case 'top':
      return { left: body.left, top: body.top, width: body.width, height: halfH };
    case 'bottom':
      return { left: body.left, top: body.top + halfH, width: body.width, height: halfH };
    case 'center':
      return { ...body };
  }
}

/** A row of a tab strip: a strip too narrow for its tabs wraps them onto further rows. */
interface TabRow {
  tabs: Rect[];
  /** How many tabs the rows before this one hold. */
  before: number;
  top: number;
  bottom: number;
}

function tabRows(tabRects: readonly Rect[]): TabRow[] {
  const rows: TabRow[] = [];
  tabRects.forEach((rect, i) => {
    const row = rows[rows.length - 1];
    if (row === undefined || rect.top >= (row.top + row.bottom) / 2) {
      rows.push({ tabs: [rect], before: i, top: rect.top, bottom: rect.top + rect.height });
      return;
    }
    row.tabs.push(rect);
    row.top = Math.min(row.top, rect.top);
    row.bottom = Math.max(row.bottom, rect.top + rect.height);
  });
  return rows;
}

/** The row at y, or the nearest one when y is between, above or below the rows. */
function rowAt(rows: readonly TabRow[], y: number): TabRow | undefined {
  const distance = (row: TabRow): number => Math.max(row.top - y, y - row.bottom, 0);
  let nearest = rows[0];
  for (const row of rows) {
    if (nearest !== undefined && distance(row) < distance(nearest)) nearest = row;
  }
  return nearest;
}

/**
 * The tab slot under (x, y): the tabs of the rows before the pointer's, and those of its row whose
 * midpoint is left of it.
 */
export function tabSlotAt(tabRects: readonly Rect[], x: number, y: number): number {
  const row = rowAt(tabRows(tabRects), y);
  if (row === undefined) return 0;
  return row.before + row.tabs.filter((rect) => rect.left + rect.width / 2 < x).length;
}

/**
 * The line drawn at a tab slot, on the boundary the tab would be inserted at. On a strip of one row
 * it takes the full bar height; on a wrapped one, the height of the row at y, so the slot that ends
 * one row and starts the next is drawn where the pointer is.
 */
export function slotPreview(bar: Rect, tabRects: readonly Rect[], index: number, y: number): Rect {
  const rows = tabRows(tabRects);
  const row = rowAt(rows, y);
  const tabs = row?.tabs ?? [];
  const at = index - (row?.before ?? 0);
  const before = tabs[at - 1];
  const after = tabs[at];
  let x = bar.left;
  if (before !== undefined && after !== undefined) x = (before.left + before.width + after.left) / 2;
  else if (after !== undefined) x = after.left;
  else if (before !== undefined) x = before.left + before.width;
  const left = Math.min(Math.max(x - SLOT_LINE_PX / 2, bar.left), bar.left + bar.width - SLOT_LINE_PX);
  const { top, height } =
    row !== undefined && rows.length > 1 ? { top: row.top, height: row.bottom - row.top } : bar;
  return { left, top, width: SLOT_LINE_PX, height };
}

const NONE: MoveOutcome = { kind: 'none' };
const STALE: MoveOutcome = { kind: 'stale' };

function splitOf(zone: Exclude<DropZone, 'center'>): { dir: SplitDirection; newFirst: boolean } {
  switch (zone) {
    case 'left':
      return { dir: 'h', newFirst: true };
    case 'right':
      return { dir: 'h', newFirst: false };
    case 'top':
      return { dir: 'v', newFirst: true };
    case 'bottom':
      return { dir: 'v', newFirst: false };
  }
}

function splitOp(
  tile: string,
  zone: Exclude<DropZone, 'center'>,
  newTile: string,
  panel: string | null,
): LayoutOp {
  const { dir, newFirst } = splitOf(zone);
  return {
    op: 'split_tile',
    tile,
    dir,
    newTile,
    ratio: SPLIT_RATIO,
    panel,
    ...(newFirst ? { newFirst: true } : {}),
  };
}

function checked(plan: MovePlan): MoveOutcome {
  return plan.ops.length > MAX_WIRE_OPS ? { kind: 'too-large' } : plan;
}

interface TileInfo {
  panels: readonly string[];
  active: string | null;
}

function planTab(
  source: Extract<DragSource, { kind: 'tab' }>,
  from: TileInfo,
  to: TileInfo,
  aimed: DropTarget,
  newTile: string,
): MoveOutcome {
  const { tile: s, panel } = source;
  const t = aimed.tile;
  const at = from.panels.indexOf(panel);
  if (at < 0) return STALE;
  let target = aimed;
  if (target.zone === 'shift') {
    const to = at + target.by;
    if (t !== s || to < 0 || to >= from.panels.length) return NONE;
    // A slot counts the moved tab itself, so the one past its right neighbour is two along.
    target = { tile: t, zone: 'tab', index: target.by < 0 ? to : to + 1 };
  }
  const sole = from.panels.length === 1;
  const closes = t !== s && sole;
  const sourceRequirement: LayoutRequirement = closes
    ? { tile: s, exactly: [panel] }
    : { tile: s, panel };
  const close: LayoutOp[] = closes ? [{ op: 'close_tile', tile: s }] : [];

  if (target.zone === 'tab') {
    const k = target.index;
    if (!Number.isInteger(k) || k < 0) return NONE;
    // Past the end: the tile has lost a tab since the drop was aimed.
    if (k > to.panels.length) return STALE;
    if (t === s) {
      if (k === at || k === at + 1) return NONE;
      return checked({
        kind: 'move',
        ops: [{ op: 'move_panel', panel, fromTile: s, toTile: s, index: k > at ? k - 1 : k }],
        requires: [{ tile: s, exactly: from.panels }],
        shows: { tile: s, panel },
      });
    }
    return checked({
      kind: 'move',
      ops: [{ op: 'move_panel', panel, fromTile: s, toTile: t, index: k }, ...close],
      requires: [sourceRequirement, { tile: t, exactly: to.panels }],
      shows: { tile: t, panel },
    });
  }

  if (target.zone === 'center') {
    if (t === s) return NONE;
    return checked({
      kind: 'move',
      ops: [{ op: 'move_panel', panel, fromTile: s, toTile: t, index: to.panels.length }, ...close],
      requires: [sourceRequirement],
      shows: { tile: t, panel },
    });
  }

  if (t === s) {
    if (sole) return NONE;
    return checked({
      kind: 'move',
      ops: [splitOp(s, target.zone, newTile, panel)],
      requires: [{ tile: s, panel }],
      shows: { tile: newTile, panel },
    });
  }
  return checked({
    kind: 'move',
    ops: [
      splitOp(t, target.zone, newTile, null),
      { op: 'move_panel', panel, fromTile: s, toTile: newTile, index: 0 },
      ...close,
    ],
    requires: [sourceRequirement],
    shows: { tile: newTile, panel },
  });
}

function planTile(
  source: Extract<DragSource, { kind: 'tile' }>,
  from: TileInfo,
  to: TileInfo,
  target: DropTarget,
  newTile: string,
): MoveOutcome {
  const { tile: s, shown } = source;
  const t = target.tile;
  if (t === s || from.panels.length === 0 || target.zone === 'shift') return NONE;
  if (!from.panels.includes(shown)) return STALE;
  const last = from.panels[from.panels.length - 1];
  const isEdge = target.zone !== 'tab' && target.zone !== 'center';
  let destination = t;
  let base = 0;
  const ops: LayoutOp[] = [];
  const requires: LayoutRequirement[] = [{ tile: s, exactly: from.panels }];
  if (target.zone === 'tab') {
    if (!Number.isInteger(target.index) || target.index < 0) return NONE;
    if (target.index > to.panels.length) return STALE;
    base = target.index;
    requires.push({ tile: t, exactly: to.panels });
  } else if (target.zone === 'center') {
    base = to.panels.length;
  } else if (isEdge) {
    destination = newTile;
    ops.push(splitOp(t, target.zone, newTile, null));
  }
  from.panels.forEach((panel, i) => {
    ops.push({ op: 'move_panel', panel, fromTile: s, toTile: destination, index: base + i });
  });
  if (shown !== last) ops.push({ op: 'set_active', tile: destination, panel: shown });
  ops.push({ op: 'close_tile', tile: s });
  return checked({ kind: 'move', ops, requires, shows: { tile: destination, panel: shown } });
}

function sameOrder(a: readonly string[], b: readonly string[]): boolean {
  return a.length === b.length && a.every((panel, i) => panel === b[i]);
}

/**
 * What dropping the source on the target does to `root`: one batch of ops with what the layout
 * must still show for it to be sent, or why nothing is sent. `newTile` names the tile a split
 * creates.
 */
export function planMove(
  root: LayoutNode,
  source: DragSource,
  target: DropTarget,
  newTile: string,
): MoveOutcome {
  const tiles = layoutTiles(root);
  const from = tiles.get(source.tile);
  const to = tiles.get(target.tile);
  if (from === undefined || to === undefined) return STALE;
  if (target.zone === 'tab' && target.order !== undefined && !sameOrder(target.order, to.panels)) return STALE;
  return source.kind === 'tab'
    ? planTab(source, from, to, target, newTile)
    : planTile(source, from, to, target, newTile);
}

const PROBE_TILE = 'new';

/** The kind of outcome `planMove` gives, for hit-testing and previews. */
export function moveKind(root: LayoutNode, source: DragSource, target: DropTarget): MoveOutcome['kind'] {
  return planMove(root, source, target, PROBE_TILE).kind;
}

export interface MoveOption {
  label: string;
  target: DropTarget;
  /** Why the option can't be picked, or null when it can. */
  disabled: string | null;
}

export interface MoveGroup {
  tile: string;
  /** The tile's position in tree order, from 1. */
  number: number;
  /** The tab the tile shows, or null when it is empty. */
  shown: string | null;
  /** Whether this is the source's own tile. */
  current: boolean;
  options: MoveOption[];
}

/** The heading of a picker group: "Tile 2: <label>" or "Tile 2: empty", plus " (current)". */
export function moveGroupHeading(group: MoveGroup, shownLabel: string | null): string {
  const what = group.shown === null ? 'empty' : (shownLabel ?? group.shown);
  return `Tile ${String(group.number)}: ${what}${group.current ? ' (current)' : ''}`;
}

/**
 * Every place the source can be moved to, grouped by tile in tree order. Drops that change
 * nothing are left out. A drop too large to send is listed disabled.
 */
export function moveTargets(
  root: LayoutNode,
  source: DragSource,
  activeTabs: Readonly<Dict<string>> = emptyDict<string>(),
): MoveGroup[] {
  const groups: MoveGroup[] = [];
  let number = 0;
  for (const [id, info] of layoutTiles(root)) {
    number += 1;
    const candidates: [string, DropTarget][] = [
      [OPTION_LEFT, { tile: id, zone: 'left' }],
      [OPTION_RIGHT, { tile: id, zone: 'right' }],
      [OPTION_ABOVE, { tile: id, zone: 'top' }],
      [OPTION_BELOW, { tile: id, zone: 'bottom' }],
      [OPTION_CENTER, { tile: id, zone: 'center' }],
    ];
    if (source.kind === 'tab' && source.tile === id) {
      candidates.push(
        [OPTION_PLACE_LEFT, { tile: id, zone: 'shift', by: -1 }],
        [OPTION_PLACE_RIGHT, { tile: id, zone: 'shift', by: 1 }],
      );
    }
    const options: MoveOption[] = [];
    for (const [label, target] of candidates) {
      const kind = moveKind(root, source, target);
      if (kind === 'move') options.push({ label, target, disabled: null });
      else if (kind === 'too-large') options.push({ label, target, disabled: MOVE_TOO_LARGE_NOTICE });
    }
    groups.push({
      tile: id,
      number,
      shown: shownTab({ id, ...info }, activeTabs),
      current: id === source.tile,
      options,
    });
  }
  return groups;
}

/** Whether any drop of the source changes the layout. */
export function hasMoveTarget(root: LayoutNode, source: DragSource): boolean {
  return moveTargets(root, source).some((group) => group.options.length > 0);
}

/**
 * The source as `root` still holds it, or null once its tab has left its tile, or the tile is gone
 * or empty. A tile keeps the tab it was picked with while that tab is in it, and otherwise takes
 * the one it shows now.
 */
export function currentSource(
  root: LayoutNode,
  source: DragSource,
  activeTabs: Readonly<Dict<string>>,
): DragSource | null {
  const info = layoutTiles(root).get(source.tile);
  if (info === undefined) return null;
  if (source.kind === 'tab') return info.panels.includes(source.panel) ? source : null;
  if (info.panels.includes(source.shown)) return source;
  const shown = shownTab({ id: source.tile, ...info }, activeTabs);
  return shown === null ? null : { ...source, shown };
}
