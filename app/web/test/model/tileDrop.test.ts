import { describe, expect, it } from 'vitest';
import { oneTab } from '../support/memoryLayoutPort';
import type { LayoutNode, LayoutOp, LayoutTab } from '../../src/model/layout';
import {
  EDGE_ZONE_FRACTION,
  MOVE_TOO_LARGE_NOTICE,
  type DragSource,
  type DropTarget,
  type DropZone,
  type MovePlan,
  type Rect,
  currentSource,
  hasMoveTarget,
  moveGroupHeading,
  moveKind,
  moveTargets,
  planMove,
  slotPreview,
  tabSlotAt,
  zoneAt,
  zonePreview,
} from '../../src/model/tileDrop';

const tile = (id: string, panels: string[], active: string | null = null): LayoutNode => ({
  type: 'tile',
  id,
  panels,
  active,
});
const split = (a: LayoutNode, b: LayoutNode, dir: 'h' | 'v' = 'h'): LayoutNode => ({
  type: 'split',
  dir,
  ratio: 0.5,
  a,
  b,
});
const names = (n: number, prefix = 'p'): string[] => Array.from({ length: n }, (_, i) => `${prefix}${String(i + 1)}`);
const tab = (tileId: string, panel: string): DragSource => ({ kind: 'tab', tile: tileId, panel });
const whole = (tileId: string, shown: string): DragSource => ({ kind: 'tile', tile: tileId, shown });
const at = (tileId: string, zone: DropZone): DropTarget => ({ tile: tileId, zone });
const slot = (tileId: string, index: number): DropTarget => ({ tile: tileId, zone: 'tab', index });

function plan(root: LayoutNode, source: DragSource, target: DropTarget): MovePlan {
  const outcome = planMove(oneTab(root), source, target, 'new');
  if (outcome.kind !== 'move') throw new Error(`expected a move, got ${outcome.kind}`);
  return outcome;
}

const SPLIT_NEW = (tileId: string, dir: 'h' | 'v', panel: string | null): LayoutOp => ({
  op: 'split_tile',
  tile: tileId,
  dir,
  newTile: 'new',
  ratio: 0.5,
  panel,
});

const two = split(tile('S', ['a', 'b', 'c']), tile('T', ['x', 'y']));
const body: Rect = { left: 100, top: 50, width: 400, height: 200 };

describe('zoneAt', () => {
  it('is center in the middle half of both axes', () => {
    expect(zoneAt(body, 300, 150)).toBe('center');
    expect(zoneAt(body, 100 + 400 * EDGE_ZONE_FRACTION, 50 + 100)).toBe('center');
    expect(zoneAt(body, 100 + 400 * (1 - EDGE_ZONE_FRACTION), 150)).toBe('center');
  });

  it('is the nearest edge outside the middle', () => {
    expect(zoneAt(body, 110, 150)).toBe('left');
    expect(zoneAt(body, 490, 150)).toBe('right');
    expect(zoneAt(body, 300, 55)).toBe('top');
    expect(zoneAt(body, 300, 245)).toBe('bottom');
  });

  it('normalises each axis, so a wide body still has a top edge', () => {
    expect(zoneAt(body, 300, 60)).toBe('top');
    expect(zoneAt(body, 140, 100)).toBe('left');
  });

  it('breaks corner ties left, right, top, bottom', () => {
    expect(zoneAt(body, 100, 50)).toBe('left');
    expect(zoneAt(body, 500, 50)).toBe('right');
    expect(zoneAt(body, 300, 50)).toBe('top');
    expect(zoneAt(body, 300, 250)).toBe('bottom');
  });

  it('has no zone outside the body or over a zero-size rect', () => {
    expect(zoneAt(body, 99, 150)).toBeNull();
    expect(zoneAt(body, 300, 251)).toBeNull();
    expect(zoneAt({ left: 0, top: 0, width: 0, height: 10 }, 0, 5)).toBeNull();
    expect(zoneAt({ left: 0, top: 0, width: 10, height: 0 }, 5, 0)).toBeNull();
  });
});

describe('tabSlotAt and previews', () => {
  const tabs: Rect[] = [
    { left: 0, top: 0, width: 100, height: 30 },
    { left: 100, top: 0, width: 100, height: 30 },
    { left: 200, top: 0, width: 100, height: 30 },
  ];

  it('counts the tabs whose midpoint is left of the pointer', () => {
    expect(tabSlotAt(tabs, -5, 15)).toBe(0);
    expect(tabSlotAt(tabs, 50, 15)).toBe(0);
    expect(tabSlotAt(tabs, 51, 15)).toBe(1);
    expect(tabSlotAt(tabs, 160, 15)).toBe(2);
    expect(tabSlotAt(tabs, 900, 15)).toBe(3);
    expect(tabSlotAt([], 10, 15)).toBe(0);
  });

  it('fills the matching half of the body for an edge, and all of it for the center', () => {
    expect(zonePreview(body, 'left')).toEqual({ left: 100, top: 50, width: 200, height: 200 });
    expect(zonePreview(body, 'right')).toEqual({ left: 300, top: 50, width: 200, height: 200 });
    expect(zonePreview(body, 'top')).toEqual({ left: 100, top: 50, width: 400, height: 100 });
    expect(zonePreview(body, 'bottom')).toEqual({ left: 100, top: 150, width: 400, height: 100 });
    expect(zonePreview(body, 'center')).toEqual(body);
  });

  it('draws the slot line two pixels wide at the bar height on the slot boundary', () => {
    const bar: Rect = { left: 0, top: 0, width: 400, height: 30 };
    expect(slotPreview(bar, tabs, 1, 15)).toEqual({ left: 99, top: 0, width: 2, height: 30 });
    expect(slotPreview(bar, tabs, 0, 15)).toEqual({ left: 0, top: 0, width: 2, height: 30 });
    expect(slotPreview(bar, tabs, 3, 15)).toEqual({ left: 299, top: 0, width: 2, height: 30 });
    expect(slotPreview(bar, [], 0, 15)).toEqual({ left: 0, top: 0, width: 2, height: 30 });
  });
});

describe('a tab strip wrapped onto two rows', () => {
  const bar: Rect = { left: 0, top: 0, width: 400, height: 84 };
  const tabs: Rect[] = [
    { left: 0, top: 0, width: 100, height: 40 },
    { left: 100, top: 0, width: 100, height: 40 },
    { left: 200, top: 0, width: 100, height: 40 },
    { left: 0, top: 44, width: 100, height: 40 },
    { left: 100, top: 44, width: 100, height: 40 },
  ];
  const slots = (y: number) => [10, 60, 160, 260, 390].map((x) => tabSlotAt(tabs, x, y));

  it('reaches every slot: the rows before the pointer count whole, its own row by x', () => {
    expect(slots(20)).toEqual([0, 1, 2, 3, 3]);
    expect(slots(64)).toEqual([3, 4, 5, 5, 5]);
  });

  it('takes the nearest row when the pointer is between, above or below the rows', () => {
    expect(tabSlotAt(tabs, 60, 41)).toBe(1);
    expect(tabSlotAt(tabs, 60, 43)).toBe(4);
    expect(tabSlotAt(tabs, 60, -30)).toBe(1);
    expect(tabSlotAt(tabs, 60, 300)).toBe(4);
  });

  it('draws the line in the row the pointer is in, at that row height', () => {
    const first = { top: 0, width: 2, height: 40 };
    const second = { top: 44, width: 2, height: 40 };
    expect(slotPreview(bar, tabs, 0, 20)).toEqual({ left: 0, ...first });
    expect(slotPreview(bar, tabs, 1, 20)).toEqual({ left: 99, ...first });
    expect(slotPreview(bar, tabs, 3, 20)).toEqual({ left: 299, ...first });
    expect(slotPreview(bar, tabs, 3, 64)).toEqual({ left: 0, ...second });
    expect(slotPreview(bar, tabs, 4, 64)).toEqual({ left: 99, ...second });
    expect(slotPreview(bar, tabs, 5, 64)).toEqual({ left: 199, ...second });
  });
});

describe('planMove for a tab', () => {
  it('edge split: splits the target and moves the tab into the new tile', () => {
    const p = plan(two, tab('S', 'b'), at('T', 'right'));
    expect(p.ops).toEqual([SPLIT_NEW('T', 'h', null), { op: 'move_panel', panel: 'b', fromTile: 'S', toTile: 'new', index: 0 }]);
    expect(p.requires).toEqual([{ tile: 'S', panel: 'b' }]);
    expect(p.shows).toEqual({ tile: 'new', panel: 'b' });
  });

  it('bottom edge splits vertically', () => {
    expect(plan(two, tab('S', 'b'), at('T', 'bottom')).ops[0]).toEqual(SPLIT_NEW('T', 'v', null));
  });

  it('closes the source when the tab was its only one, requiring exactly that tab', () => {
    const root = split(tile('S', ['a']), tile('T', ['x']));
    const p = plan(root, tab('S', 'a'), at('T', 'bottom'));
    expect(p.ops).toEqual([
      SPLIT_NEW('T', 'v', null),
      { op: 'move_panel', panel: 'a', fromTile: 'S', toTile: 'new', index: 0 },
      { op: 'close_tile', tile: 'S' },
    ]);
    expect(p.requires).toEqual([{ tile: 'S', exactly: ['a'] }]);
  });

  it('own tile split with panel: one split carrying the tab', () => {
    const p = plan(two, tab('S', 'b'), at('S', 'bottom'));
    expect(p.ops).toEqual([SPLIT_NEW('S', 'v', 'b')]);
    expect(p.requires).toEqual([{ tile: 'S', panel: 'b' }]);
    expect(p.shows).toEqual({ tile: 'new', panel: 'b' });
  });

  it('center appends at the end of the target', () => {
    const p = plan(two, tab('S', 'a'), at('T', 'center'));
    expect(p.ops).toEqual([{ op: 'move_panel', panel: 'a', fromTile: 'S', toTile: 'T', index: 2 }]);
    expect(p.shows).toEqual({ tile: 'T', panel: 'a' });
  });

  it('center of a sole-tab source closes it', () => {
    const root = split(tile('S', ['a']), tile('T', ['x']));
    const p = plan(root, tab('S', 'a'), at('T', 'center'));
    expect(p.ops).toEqual([
      { op: 'move_panel', panel: 'a', fromTile: 'S', toTile: 'T', index: 1 },
      { op: 'close_tile', tile: 'S' },
    ]);
    expect(p.requires).toEqual([{ tile: 'S', exactly: ['a'] }]);
  });

  it('slot into another tile requires that tile exactly', () => {
    const p = plan(two, tab('S', 'a'), slot('T', 1));
    expect(p.ops).toEqual([{ op: 'move_panel', panel: 'a', fromTile: 'S', toTile: 'T', index: 1 }]);
    expect(p.requires).toEqual([
      { tile: 'S', panel: 'a' },
      { tile: 'T', exactly: ['x', 'y'] },
    ]);
  });

  it('slot into another tile also closes an emptied source', () => {
    const root = split(tile('S', ['a']), tile('T', ['x', 'y']));
    const p = plan(root, tab('S', 'a'), slot('T', 0));
    expect(p.ops.at(-1)).toEqual({ op: 'close_tile', tile: 'S' });
    expect(p.requires).toEqual([
      { tile: 'S', exactly: ['a'] },
      { tile: 'T', exactly: ['x', 'y'] },
    ]);
  });

  it('reorder: the daemon index is post-removal', () => {
    const root = tile('S', ['a', 'b', 'c', 'd']);
    const right = plan(root, tab('S', 'a'), slot('S', 3));
    expect(right.ops).toEqual([{ op: 'move_panel', panel: 'a', fromTile: 'S', toTile: 'S', index: 2 }]);
    expect(right.requires).toEqual([{ tile: 'S', exactly: ['a', 'b', 'c', 'd'] }]);
    expect(right.shows).toEqual({ tile: 'S', panel: 'a' });
    const end = plan(root, tab('S', 'a'), slot('S', 4));
    expect(end.ops).toEqual([{ op: 'move_panel', panel: 'a', fromTile: 'S', toTile: 'S', index: 3 }]);
    const left = plan(root, tab('S', 'c'), slot('S', 0));
    expect(left.ops).toEqual([{ op: 'move_panel', panel: 'c', fromTile: 'S', toTile: 'S', index: 0 }]);
    const back = plan(root, tab('S', 'd'), slot('S', 1));
    expect(back.ops).toEqual([{ op: 'move_panel', panel: 'd', fromTile: 'S', toTile: 'S', index: 1 }]);
  });

  it('no-ops: own position, own center, own sole edge', () => {
    const root = split(tile('S', ['a', 'b', 'c']), tile('L', ['z']));
    expect(moveKind(oneTab(root), tab('S', 'b'), slot('S', 1))).toBe('none');
    expect(moveKind(oneTab(root), tab('S', 'b'), slot('S', 2))).toBe('none');
    expect(moveKind(oneTab(root), tab('S', 'b'), slot('S', 0))).toBe('move');
    expect(moveKind(oneTab(root), tab('S', 'b'), slot('S', 3))).toBe('move');
    expect(moveKind(oneTab(root), tab('S', 'b'), at('S', 'center'))).toBe('none');
    for (const zone of ['left', 'right', 'top', 'bottom'] as const) {
      expect(moveKind(oneTab(root), tab('L', 'z'), at('L', zone))).toBe('none');
    }
  });

  it('refuses slots outside the strip', () => {
    expect(moveKind(oneTab(two), tab('S', 'a'), slot('T', -1))).toBe('none');
    expect(moveKind(oneTab(two), tab('S', 'a'), slot('T', 0.5))).toBe('none');
  });

  it('a slot past the end is stale: the tile has lost a tab', () => {
    expect(moveKind(oneTab(two), tab('S', 'a'), slot('T', 3))).toBe('stale');
    expect(moveKind(oneTab(two), tab('S', 'a'), slot('S', 4))).toBe('stale');
    expect(moveKind(oneTab(two), whole('S', 'a'), slot('T', 3))).toBe('stale');
  });

  it('a non-shown tab moves like any other', () => {
    const root = split(tile('S', ['a', 'b'], 'a'), tile('T', ['x']));
    const p = plan(root, tab('S', 'b'), at('T', 'center'));
    expect(p.shows).toEqual({ tile: 'T', panel: 'b' });
    expect(p.ops).toEqual([{ op: 'move_panel', panel: 'b', fromTile: 'S', toTile: 'T', index: 1 }]);
  });

  it('rebuilding the same arrangement still sends its batch', () => {
    const root = split(tile('T', ['x']), tile('S', ['a']), 'h');
    const p = plan(root, tab('S', 'a'), at('T', 'right'));
    expect(p.ops).toEqual([
      SPLIT_NEW('T', 'h', null),
      { op: 'move_panel', panel: 'a', fromTile: 'S', toTile: 'new', index: 0 },
      { op: 'close_tile', tile: 'S' },
    ]);
  });

  it('is stale when the tab, or a tile, is gone', () => {
    expect(moveKind(oneTab(two), tab('S', 'zzz'), at('T', 'center'))).toBe('stale');
    expect(moveKind(oneTab(two), tab('T', 'a'), at('S', 'center'))).toBe('stale');
    expect(moveKind(oneTab(two), tab('gone', 'a'), at('T', 'center'))).toBe('stale');
    expect(moveKind(oneTab(two), tab('S', 'a'), at('gone', 'center'))).toBe('stale');
    expect(moveKind(oneTab(two), tab('S', 'a'), slot('gone', 0))).toBe('stale');
  });

  it('plans against the tree it is given', () => {
    const moved = split(tile('S', ['b', 'c']), tile('T', ['x', 'y', 'a']));
    expect(moveKind(oneTab(moved), tab('S', 'a'), at('T', 'center'))).toBe('stale');
    expect(moveKind(oneTab(two), tab('S', 'a'), at('T', 'center'))).toBe('move');
  });
});

describe('left and top', () => {
  const FIRST = (tileId: string, dir: 'h' | 'v', panel: string | null): LayoutOp => ({
    op: 'split_tile',
    tile: tileId,
    dir,
    newTile: 'new',
    ratio: 0.5,
    panel,
    newFirst: true,
  });

  it.each([
    ['left', 'h'],
    ['top', 'v'],
  ] as const)('%s splits with the new tile first', (zone, dir) => {
    expect(plan(two, tab('S', 'a'), at('T', zone)).ops).toEqual([
      FIRST('T', dir, null),
      { op: 'move_panel', panel: 'a', fromTile: 'S', toTile: 'new', index: 0 },
    ]);
    expect(plan(two, tab('S', 'a'), at('S', zone)).ops).toEqual([FIRST('S', dir, 'a')]);
    expect(plan(two, whole('S', 'c'), at('T', zone)).ops[0]).toEqual(FIRST('T', dir, null));
  });

  it('right and bottom leave newFirst out', () => {
    for (const zone of ['right', 'bottom'] as const) {
      expect(plan(two, tab('S', 'a'), at('T', zone)).ops[0]).not.toHaveProperty('newFirst');
    }
  });
});

describe('planMove for a whole tile', () => {
  it('edge: splits, moves every tab in order, sets the shown tab, closes the source', () => {
    const p = plan(two, whole('S', 'b'), at('T', 'bottom'));
    expect(p.ops).toEqual([
      SPLIT_NEW('T', 'v', null),
      { op: 'move_panel', panel: 'a', fromTile: 'S', toTile: 'new', index: 0 },
      { op: 'move_panel', panel: 'b', fromTile: 'S', toTile: 'new', index: 1 },
      { op: 'move_panel', panel: 'c', fromTile: 'S', toTile: 'new', index: 2 },
      { op: 'set_active', tile: 'new', panel: 'b' },
      { op: 'close_tile', tile: 'S' },
    ]);
    expect(p.requires).toEqual([{ tile: 'S', exactly: ['a', 'b', 'c'] }]);
    expect(p.shows).toEqual({ tile: 'new', panel: 'b' });
  });

  it('skips set_active when the shown tab is the last', () => {
    const p = plan(two, whole('S', 'c'), at('T', 'right'));
    expect(p.ops.some((op) => op.op === 'set_active')).toBe(false);
    expect(p.ops.at(-1)).toEqual({ op: 'close_tile', tile: 'S' });
  });

  it('into a tile: the moves are appended after its tabs', () => {
    const p = plan(two, whole('S', 'a'), at('T', 'center'));
    expect(p.ops).toEqual([
      { op: 'move_panel', panel: 'a', fromTile: 'S', toTile: 'T', index: 2 },
      { op: 'move_panel', panel: 'b', fromTile: 'S', toTile: 'T', index: 3 },
      { op: 'move_panel', panel: 'c', fromTile: 'S', toTile: 'T', index: 4 },
      { op: 'set_active', tile: 'T', panel: 'a' },
      { op: 'close_tile', tile: 'S' },
    ]);
    expect(p.requires).toEqual([{ tile: 'S', exactly: ['a', 'b', 'c'] }]);
    expect(p.shows).toEqual({ tile: 'T', panel: 'a' });
  });

  it('into a slot: the moves start at the slot and the target is required exactly', () => {
    const p = plan(two, whole('S', 'c'), slot('T', 1));
    expect(p.ops).toEqual([
      { op: 'move_panel', panel: 'a', fromTile: 'S', toTile: 'T', index: 1 },
      { op: 'move_panel', panel: 'b', fromTile: 'S', toTile: 'T', index: 2 },
      { op: 'move_panel', panel: 'c', fromTile: 'S', toTile: 'T', index: 3 },
      { op: 'close_tile', tile: 'S' },
    ]);
    expect(p.requires).toEqual([
      { tile: 'S', exactly: ['a', 'b', 'c'] },
      { tile: 'T', exactly: ['x', 'y'] },
    ]);
  });

  it('dropped onto itself, in any zone or slot, is a no-op', () => {
    const zones = (['left', 'right', 'top', 'bottom', 'center'] as const).map((zone) => at('S', zone));
    for (const target of [...zones, slot('S', 0), slot('S', 2)]) {
      expect(moveKind(oneTab(two), whole('S', 'a'), target)).toBe('none');
    }
  });

  it('an empty tile has nothing to move', () => {
    const root = split(tile('S', []), tile('T', ['x']));
    expect(moveKind(oneTab(root), whole('S', 'a'), at('T', 'center'))).toBe('none');
  });

  it('is stale when a tile is gone or the shown tab left the tile', () => {
    expect(moveKind(oneTab(two), whole('gone', 'a'), at('T', 'center'))).toBe('stale');
    expect(moveKind(oneTab(two), whole('S', 'a'), at('gone', 'center'))).toBe('stale');
    expect(moveKind(oneTab(two), whole('S', 'x'), at('T', 'center'))).toBe('stale');
  });

  it('rebuilding the same arrangement still sends its batch', () => {
    const root = split(tile('T', ['x']), tile('S', ['a']), 'h');
    expect(moveKind(oneTab(root), whole('S', 'a'), at('T', 'right'))).toBe('move');
  });
});

describe('op cap is the plan op count', () => {
  const tabsOf = (n: number): LayoutNode => split(tile('S', names(n)), tile('T', ['x']));

  it.each([
    ['edge', 30, 'last', 'right', 'move', 32],
    ['edge', 30, 'first', 'right', 'too-large', 33],
    ['edge', 29, 'first', 'right', 'move', 32],
    ['center', 31, 'last', 'center', 'move', 32],
    ['center', 31, 'first', 'center', 'too-large', 33],
    ['slot', 31, 'last', 'slot', 'move', 32],
    ['slot', 31, 'first', 'slot', 'too-large', 33],
  ] as const)('%s with %i tabs, shown %s', (_name, count, which, where, kind, ops) => {
    const root = tabsOf(count);
    const shown = which === 'last' ? `p${String(count)}` : 'p1';
    const target = where === 'slot' ? slot('T', 0) : at('T', where);
    const outcome = planMove(oneTab(root), whole('S', shown), target, 'new');
    expect(outcome.kind).toBe(kind);
    if (outcome.kind === 'move') expect(outcome.ops).toHaveLength(ops);
    expect(moveKind(oneTab(root), whole('S', shown), target)).toBe(kind);
  });
});

describe('moveTargets', () => {
  it('lists each tile in tree order with its zones, omitting no-ops', () => {
    const root = split(split(tile('A', ['a1']), tile('B', ['b1', 'b2'])), tile('C', []), 'v');
    const groups = moveTargets(oneTab(root), tab('A', 'a1'));
    expect(groups.map((g) => [g.tile, g.number, g.shown, g.current])).toEqual([
      ['A', 1, 'a1', true],
      ['B', 2, 'b1', false],
      ['C', 3, null, false],
    ]);
    expect(groups[0]?.options).toEqual([]);
    expect(groups[1]?.options.map((o) => o.label)).toEqual([
      'New tile on the left',
      'New tile on the right',
      'New tile above',
      'New tile below',
      'Into this tile',
    ]);
    expect(groups[2]?.options.map((o) => o.target)).toEqual([
      at('C', 'left'),
      at('C', 'right'),
      at('C', 'top'),
      at('C', 'bottom'),
      at('C', 'center'),
    ]);
    expect(groups.flatMap((g) => g.options).every((o) => o.disabled === null)).toBe(true);
  });

  it("adds one place left and right to the source tile's group, omitted at the ends", () => {
    const root = split(tile('S', ['a', 'b', 'c']), tile('T', ['x']));
    const label = (panel: string) =>
      moveTargets(oneTab(root), tab('S', panel))[0]?.options.filter((o) => o.target.zone === 'shift');
    expect(label('b')?.map((o) => [o.label, o.target])).toEqual([
      ['One place left', { tile: 'S', zone: 'shift', by: -1 }],
      ['One place right', { tile: 'S', zone: 'shift', by: 1 }],
    ]);
    expect(label('a')?.map((o) => o.label)).toEqual(['One place right']);
    expect(label('c')?.map((o) => o.label)).toEqual(['One place left']);
    const own = moveTargets(oneTab(root), tab('S', 'b'))[0]?.options.map((o) => o.label);
    expect(own).toEqual([
      'New tile on the left',
      'New tile on the right',
      'New tile above',
      'New tile below',
      'One place left',
      'One place right',
    ]);
  });

  it('a tile source has no place options and omits its own tile', () => {
    const groups = moveTargets(oneTab(two), whole('S', 'a'));
    expect(groups[0]?.options).toEqual([]);
    expect(groups[1]?.options.map((o) => o.label)).toEqual([
      'New tile on the left',
      'New tile on the right',
      'New tile above',
      'New tile below',
      'Into this tile',
    ]);
  });

  it('lists a too-large option disabled with the notice', () => {
    const root = split(tile('S', names(30)), tile('T', ['x']));
    const options = moveTargets(oneTab(root), whole('S', 'p1'))[1]?.options ?? [];
    expect(options.map((o) => [o.label, o.disabled])).toEqual([
      ['New tile on the left', MOVE_TOO_LARGE_NOTICE],
      ['New tile on the right', MOVE_TOO_LARGE_NOTICE],
      ['New tile above', MOVE_TOO_LARGE_NOTICE],
      ['New tile below', MOVE_TOO_LARGE_NOTICE],
      ['Into this tile', null],
    ]);
  });

  it('uses the stored tab choice for the shown tab', () => {
    const groups = moveTargets(oneTab(two), tab('S', 'a'), { T: 'y' });
    expect(groups[1]?.shown).toBe('y');
  });

  it('heads a group with its number, shown tab label and current marker', () => {
    const groups = moveTargets(oneTab(split(tile('A', ['a1', 'a2']), tile('B', []))), tab('A', 'a1'));
    expect(moveGroupHeading(groups[0] as never, 'Notes')).toBe('Tile 1: Notes (current)');
    expect(moveGroupHeading(groups[1] as never, null)).toBe('Tile 2: empty');
  });
});

describe('hasMoveTarget', () => {
  it('is true when another tile exists', () => {
    expect(hasMoveTarget(oneTab(two), tab('S', 'a'))).toBe(true);
    expect(hasMoveTarget(oneTab(two), whole('S', 'a'))).toBe(true);
  });

  it('is true for a tab of a multi-tab lone tile, false for a sole tab or a lone tile drag', () => {
    expect(hasMoveTarget(oneTab(tile('S', ['a', 'b'])), tab('S', 'a'))).toBe(true);
    expect(hasMoveTarget(oneTab(tile('S', ['a'])), tab('S', 'a'))).toBe(false);
    expect(hasMoveTarget(oneTab(tile('S', ['a', 'b'])), whole('S', 'a'))).toBe(false);
  });
});

describe('currentSource', () => {
  it('keeps a tab only while its tile holds it', () => {
    expect(currentSource(oneTab(two), tab('S', 'a'), {})).toEqual(tab('S', 'a'));
    expect(currentSource(oneTab(two), tab('T', 'a'), {})).toBeNull();
    expect(currentSource(oneTab(two), tab('gone', 'a'), {})).toBeNull();
  });

  it('keeps a tile with the tab picked with it, else the one it shows now', () => {
    expect(currentSource(oneTab(two), whole('S', 'b'), { S: 'c' })).toEqual(whole('S', 'b'));
    expect(currentSource(oneTab(two), whole('S', 'x'), { S: 'c' })).toEqual(whole('S', 'c'));
  });

  it('drops a tile that is gone or empty', () => {
    expect(currentSource(oneTab(two), whole('gone', 'a'), {})).toBeNull();
    expect(currentSource(oneTab(tile('S', [])), whole('S', 'a'), {})).toBeNull();
  });
});

describe('moves between layout tabs', () => {
  const PIN = '.terminal/core/term-1';
  const tabs = (first: LayoutNode, second: LayoutNode): LayoutTab[] => [
    { id: 'main', name: null, root: first },
    { id: 'lt-1', name: 'Review', root: second },
  ];
  const center = (id: string) => at(id, 'center');

  it('does not offer a terminal to a layout tab that holds it', () => {
    const held = tabs(split(tile('S', [PIN, 'a']), tile('T', ['x'])), tile('R', [PIN]));
    expect(moveKind(held, tab('S', PIN), center('R'))).toBe('none');
    expect(moveKind(held, tab('S', PIN), at('R', 'left'))).toBe('none');
    expect(moveKind(held, tab('S', PIN), center('T'))).toBe('move');
    expect(moveTargets(held, tab('S', PIN)).map((group) => group.tile)).toEqual(['S', 'T']);
  });

  it('keeps the source tab\'s only tile, empty, when its only tab leaves', () => {
    const only = tabs(tile('S', ['a']), tile('R', ['x']));
    expect(planMove(only, tab('S', 'a'), center('R'), 'new')).toMatchObject({
      ops: [{ op: 'move_panel', panel: 'a', fromTile: 'S', toTile: 'R', index: 1 }],
      requires: [{ tile: 'S', panel: 'a' }],
    });
    expect(planMove(only, whole('S', 'a'), center('R'), 'new')).toMatchObject({
      ops: [{ op: 'move_panel', panel: 'a', fromTile: 'S', toTile: 'R', index: 1 }],
    });
  });

  it('closes an emptied source tile that is not its tab\'s only one', () => {
    const two = tabs(split(tile('S', ['a']), tile('T', ['x'])), tile('R', []));
    expect(planMove(two, tab('S', 'a'), center('R'), 'new')).toMatchObject({
      ops: [{ op: 'move_panel', panel: 'a' }, { op: 'close_tile', tile: 'S' }],
    });
  });

  it('leaves a whole tile\'s copy behind, to go with the tile or be removed from a tab\'s only one', () => {
    const closing = tabs(split(tile('S', ['a', PIN], PIN), tile('T', ['x'])), tile('R', [PIN]));
    expect(planMove(closing, whole('S', PIN), center('R'), 'new')).toMatchObject({
      ops: [
        { op: 'move_panel', panel: 'a', fromTile: 'S', toTile: 'R', index: 1 },
        { op: 'close_tile', tile: 'S' },
      ],
      shows: { tile: 'R', panel: 'a' },
    });
    const staying = tabs(tile('S', ['a', PIN, 'b'], PIN), tile('R', [PIN]));
    expect(planMove(staying, whole('S', PIN), center('R'), 'new')).toMatchObject({
      ops: [
        { op: 'move_panel', panel: 'a', index: 1 },
        { op: 'move_panel', panel: 'b', index: 2 },
        { op: 'remove_panel', panel: PIN, tile: 'S' },
      ],
      shows: { tile: 'R', panel: 'b' },
    });
    expect(moveKind(tabs(tile('S', [PIN]), tile('R', [PIN])), whole('S', PIN), center('R'))).toBe('none');
  });

  it('offers every tab, the shown one first, with tiles numbered in their own tab', () => {
    const three: LayoutTab[] = [
      ...tabs(split(tile('S', ['a', 'b']), tile('T', ['x'])), tile('R', ['y'])),
      { id: 'lt-2', name: null, root: tile('U', []) },
    ];
    const groups = moveTargets(three, tab('S', 'a'), {}, 'lt-1');
    expect(groups.map((group) => moveGroupHeading(group, group.shown))).toEqual([
      'Review, tile 1: y',
      'Tab 1, tile 1: a (current)',
      'Tab 1, tile 2: x',
      'Tab 3, tile 1: empty',
    ]);
  });
});
