import { describe, expect, it } from 'vitest';
import type { DecimalU64 } from '../../src/model/ids';
import {
  type LayoutEvent,
  type LayoutNode,
  type LayoutOp,
  allTiles,
  firstRoot,
  firstTileId,
  layoutTiles,
  LAYOUT_TAB_NAME_MAX_BYTES,
  MAX_LAYOUT_TABS,
  tabOfTile,
  type LayoutTab,
  newlyActiveTiles,
  MAX_WIRE_OPS,
  SPLIT_RATIO,
  opTiles,
  opsTilesHeld,
  parseLayoutEvent,
  shownTab,
  tileHolding,
} from '../../src/model/layout';
import { loadLayoutEventFixture, oneTab } from '../support/memoryLayoutPort';

/** Valid opaque tile IDs that name properties every plain object inherits. */
const INHERITED = ['__proto__', 'constructor', 'toString', 'hasOwnProperty'];

const fixture = loadLayoutEventFixture();

describe('parseLayoutEvent', () => {
  it('decodes the shared snapshot fixture without a number round trip', () => {
    const event = parseLayoutEvent(fixture.snapshot);
    expect(event.kind).toBe('snapshot');
    if (event.kind !== 'snapshot') return;
    expect(event.hostId).toBe('host-1');
    expect(event.request).toBe('7');
    expect(event.snapshot.layoutRevision).toBe('9007199254740993');
    expect(event.snapshot.readOnly).toBe(true);
    expect(event.snapshot.error).toBe('layout.json is invalid');
    expect(event.snapshot.dropped).toEqual({ opCount: 2, message: 'dropped' });
    expect(event.snapshot.tabs).toEqual([
      {
        id: 'main',
        name: null,
        root: {
          type: 'split',
          dir: 'h',
          ratio: 0.25,
          a: { type: 'tile', id: 't1', panels: ['p1', 'p2'], active: 'p2' },
          b: { type: 'tile', id: 't2', panels: [], active: null },
        },
      },
      { id: 'lt-1', name: 'Review', root: { type: 'tile', id: 't4', panels: [], active: null } },
    ]);
  });

  it('decodes a push with no request', () => {
    const event = parseLayoutEvent(fixture.push);
    expect(event.kind === 'snapshot' && event.request).toBeNull();
  });

  it('decodes the error and disconnected fixtures', () => {
    expect(parseLayoutEvent(fixture.error)).toEqual({
      kind: 'error',
      hostId: 'host-1',
      request: '8' as DecimalU64,
      code: 'stale_layout',
      message: 'stale',
    } satisfies LayoutEvent);
    expect(parseLayoutEvent(fixture.disconnected)).toEqual({
      kind: 'disconnected',
      hostId: 'host-1',
    });
  });

  it('rejects an unknown kind', () => {
    expect(() => parseLayoutEvent({ ...fixture.disconnected, kind: 'exploded' })).toThrow(
      /layout event.kind/,
    );
  });

  it('rejects a revision or request that is not a decimal string', () => {
    const snapshot = fixture.snapshot['snapshot'] as Record<string, unknown>;
    expect(() =>
      parseLayoutEvent({ ...fixture.snapshot, snapshot: { ...snapshot, layoutRevision: 9 } }),
    ).toThrow();
    expect(() => parseLayoutEvent({ ...fixture.error, request: 8 })).toThrow();
  });

  const snapshot = fixture.snapshot['snapshot'] as Record<string, unknown>;
  const [first] = snapshot['tabs'] as Record<string, unknown>[];
  const root = first?.['root'] as Record<string, unknown>;
  const withTabs = (tabs: unknown) => ({ ...fixture.snapshot, snapshot: { ...snapshot, tabs } });
  const withRoot = (bad: unknown) => withTabs([{ ...first, root: bad }]);

  it('rejects a malformed tree', () => {
    expect(() => parseLayoutEvent(withRoot({ ...root, ratio: 'wide' }))).toThrow();
    expect(() => parseLayoutEvent(withRoot({ ...root, ratio: null }))).toThrow();
    expect(() => parseLayoutEvent(withRoot({ ...root, dir: 'x' }))).toThrow(/dir/);
    expect(() => parseLayoutEvent(withRoot({ type: 'grid' }))).toThrow(/type/);
    expect(() => parseLayoutEvent(withRoot({ type: 'tile', id: 't', panels: [1], active: null }))).toThrow();
    expect(() => parseLayoutEvent(withRoot({ type: 'tile', id: 't', panels: [] }))).toThrow();
  });

  it('rejects a layout without tabs, or with a malformed one', () => {
    expect(() => parseLayoutEvent(withTabs([]))).toThrow(/tabs must be a non-empty array/);
    expect(() => parseLayoutEvent(withTabs(undefined))).toThrow(/tabs/);
    expect(() => parseLayoutEvent(withTabs([first, { ...first, id: 7 }]))).toThrow(/tabs\[1\]\.id/);
    expect(() => parseLayoutEvent(withTabs([{ id: 't', root }]))).toThrow(/tabs\[0\]\.name/);
  });

  it('rejects a ratio that is not finite', () => {
    expect(() => parseLayoutEvent(withRoot({ ...root, ratio: Infinity }))).toThrow(/finite/);
  });

  it('rejects a payload that is not an object', () => {
    expect(() => parseLayoutEvent(null)).toThrow();
    expect(() => parseLayoutEvent([])).toThrow();
  });
});

describe('layout helpers', () => {
  const root = (() => {
    const event = parseLayoutEvent(fixture.snapshot);
    if (event.kind !== 'snapshot') throw new Error('fixture is a snapshot');
    return firstRoot(event.snapshot.tabs);
  })();

  it('lists the tiles of a tree', () => {
    expect(layoutTiles(root)).toEqual(
      new Map([
        ['t1', { panels: ['p1', 'p2'], active: 'p2' }],
        ['t2', { panels: [], active: null }],
      ]),
    );
    expect(firstTileId(root)).toBe('t1');
  });

  it('names the tiles an op refers to', () => {
    const tiles = (fixture.ops as unknown as LayoutOp[]).map(opTiles);
    expect(tiles).toEqual([['t1'], ['t1', 't2'], ['t1', 't2'], ['t1'], ['t3'], [], ['t2'], [], [], [], []]);
    expect(fixture.ops.slice(5, 7)).toEqual([
      { op: 'add_panel', panel: 'p3', tile: null },
      { op: 'remove_panel', panel: 'p3', tile: 't2' },
    ]);
  });
});

describe('tileHolding and newlyActiveTiles', () => {
  const tile = (id: string, panels: string[], active: string | null): LayoutNode => ({ type: 'tile', id, panels, active });
  const split = (a: LayoutNode, b: LayoutNode): LayoutNode => ({ type: 'split', dir: 'h', ratio: 0.5, a, b });

  it('tileHolding names the tile that holds a panel, or null', () => {
    const root = split(tile('t1', ['p1'], 'p1'), split(tile('t2', ['p2', 'p3'], 'p2'), tile('t3', [], null)));
    expect(tileHolding(root, 'p1')).toBe('t1');
    expect(tileHolding(root, 'p3')).toBe('t2');
    expect(tileHolding(root, 'nope')).toBeNull();
    expect(tileHolding(tile('t', [], null), 'p1')).toBeNull();
  });

  it('newlyActiveTiles names only tiles whose active is a new panel', () => {
    const prev = split(tile('t1', ['p1', 'p2'], 'p1'), split(tile('t2', ['p3'], 'p3'), tile('t4', [], null)));
    const next = split(
      tile('t1', ['p1', 'p2'], 'p2'),
      split(tile('t2', ['p3', 'p5'], 'p5'), split(tile('t4', ['p6'], 'p6'), tile('t7', ['p8'], 'p8'))),
    );
    expect(newlyActiveTiles(oneTab(prev), oneTab(next))).toEqual(['t2', 't4']);
    expect(newlyActiveTiles(oneTab(prev), oneTab(prev))).toEqual([]);
    expect(newlyActiveTiles(oneTab(next), oneTab(prev))).toEqual([]);
  });

  it('newlyActiveTiles compares the tiles of every tab, wherever their tab now is', () => {
    const tab = (id: string, root: LayoutNode): LayoutTab => ({ id, name: null, root });
    const prev = [tab('a', tile('t1', ['p1'], 'p1')), tab('b', tile('t2', ['p2'], 'p2'))];
    const next = [tab('b', tile('t2', ['p2', 'p3'], 'p3')), tab('a', tile('t1', ['p1', 'p4'], 'p4'))];
    expect(newlyActiveTiles(prev, next)).toEqual(['t2', 't1']);
  });
});

describe('allTiles, tabOfTile and firstRoot', () => {
  const tile = (id: string): LayoutNode => ({ type: 'tile', id, panels: [], active: null });
  const tabs: LayoutTab[] = [
    { id: 'main', name: null, root: tile('t1') },
    { id: 'lt-1', name: 'Review', root: { type: 'split', dir: 'v', ratio: 0.5, a: tile('t2'), b: tile('t3') } },
  ];

  it('spans every tab', () => {
    expect([...allTiles(tabs).keys()]).toEqual(['t1', 't2', 't3']);
    expect(tabOfTile(tabs, 't3')?.id).toBe('lt-1');
    expect(tabOfTile(tabs, 't1')?.id).toBe('main');
    expect(tabOfTile(tabs, 'gone')).toBeNull();
  });

  it('draws the first tab', () => {
    expect(firstRoot(tabs)).toEqual(tile('t1'));
    expect(() => firstRoot([])).toThrow(/no tabs/);
  });
});

describe('layoutTiles with tile IDs that name inherited properties', () => {
  it.each(INHERITED)('lists and finds tile %s as its own entry', (id) => {
    const root: LayoutNode = {
      type: 'split',
      dir: 'h',
      ratio: 0.5,
      a: { type: 'tile', id, panels: ['p1'], active: 'p1' },
      b: { type: 'tile', id: 't2', panels: [], active: null },
    };
    const tiles = layoutTiles(root);
    expect([...tiles.keys()]).toEqual([id, 't2']);
    expect(tiles.get(id)).toEqual({ panels: ['p1'], active: 'p1' });
    expect(firstTileId(root)).toBe(id);
  });

  it('does not report inherited names as tiles', () => {
    const tiles = layoutTiles({ type: 'tile', id: 't1', panels: [], active: null });
    for (const id of INHERITED) expect(tiles.has(id)).toBe(false);
  });

  it('parses a wire snapshot whose tile is __proto__', () => {
    const event = parseLayoutEvent(
      JSON.parse(
        '{"kind":"snapshot","hostId":"h","request":null,"snapshot":{"space":"/s","layoutRevision":"1",' +
          '"tabs":[{"id":"main","name":null,"root":{"type":"tile","id":"__proto__","panels":[],"active":null}}],' +
          '"readOnly":false,"error":null,"dropped":null}}',
      ),
    );
    if (event.kind !== 'snapshot') throw new Error('expected a snapshot');
    expect(allTiles(event.snapshot.tabs).get('__proto__')).toEqual({ panels: [], active: null });
  });
});

describe('shownTab', () => {
  const tile = { id: 't1', panels: ['a', 'b'], active: 'b' };

  it('prefers the stored choice, then the tile active tab, then its first panel', () => {
    expect(shownTab(tile, { t1: 'a' })).toBe('a');
    expect(shownTab(tile, {})).toBe('b');
    expect(shownTab({ ...tile, active: null }, {})).toBe('a');
    expect(shownTab({ id: 't1', panels: [], active: null }, {})).toBeNull();
  });

  it.each(INHERITED)('reads only own entries for tile %s', (id) => {
    expect(shownTab({ id, panels: ['a'], active: null }, {})).toBe('a');
  });
});

describe('opsTilesHeld', () => {
  const leaf = (id: string): LayoutNode => ({ type: 'tile', id, panels: [], active: null });
  const tabs: LayoutTab[] = [
    { id: 'main', name: null, root: leaf('t1') },
    { id: 'lt-1', name: null, root: leaf('t2') },
  ];
  const split = (tile: string, newTile: string): LayoutOp => ({
    op: 'split_tile',
    tile,
    dir: 'h',
    newTile,
    ratio: 0.5,
    panel: null,
  });
  const move = (toTile: string, fromTile = 't1'): LayoutOp => ({
    op: 'move_panel',
    panel: 'p',
    fromTile,
    toTile,
    index: 0,
  });

  it('holds a split followed by a move into the tile it created', () => {
    expect(opsTilesHeld([split('t1', 'n'), move('n')], tabs)).toBe(true);
  });

  it('holds ops that name only existing tiles', () => {
    expect(opsTilesHeld([move('t2'), { op: 'close_tile', tile: 't1' }], tabs)).toBe(true);
  });

  it('refuses an unknown tile', () => {
    expect(opsTilesHeld([move('gone')], tabs)).toBe(false);
    expect(opsTilesHeld([split('gone', 'n')], tabs)).toBe(false);
  });

  it('refuses a tile created later in the batch', () => {
    expect(opsTilesHeld([move('n'), split('t1', 'n')], tabs)).toBe(false);
  });

  it('checks a split tile before adding its own new tile', () => {
    expect(opsTilesHeld([split('n', 'n')], tabs)).toBe(false);
  });

  it('refuses a move or a remove from an unknown tile', () => {
    expect(opsTilesHeld([move('t2', 'gone')], tabs)).toBe(false);
    expect(opsTilesHeld([{ op: 'remove_panel', panel: 'p', tile: 'gone' }], tabs)).toBe(false);
    expect(opsTilesHeld([{ op: 'remove_panel', panel: 'p', tile: 't2' }], tabs)).toBe(true);
  });

  it('holds an added tab and its tile for the ops after it', () => {
    const add: LayoutOp = { op: 'add_tab', newTab: 'lt-2', newTile: 'n' };
    expect(opsTilesHeld([add, move('n'), { op: 'move_tab', tab: 'lt-2', index: 0 }], tabs)).toBe(true);
    expect(opsTilesHeld([move('n'), add], tabs)).toBe(false);
    expect(opsTilesHeld([{ op: 'close_tab', tab: 'lt-2' }, add], tabs)).toBe(false);
  });

  it.each<LayoutOp>([
    { op: 'rename_tab', tab: 'gone', name: null },
    { op: 'close_tab', tab: 'gone' },
    { op: 'move_tab', tab: 'gone', index: 0 },
  ])('refuses a $op of a tab that is not there', (op) => {
    expect(opsTilesHeld([op], tabs)).toBe(false);
    expect(opsTilesHeld([{ ...op, tab: 'lt-1' } as LayoutOp], tabs)).toBe(true);
  });
});

describe('layout constants', () => {
  it('names the split ratio and the batch cap', () => {
    expect(SPLIT_RATIO).toBe(0.5);
    expect(MAX_WIRE_OPS).toBe(32);
    expect(MAX_LAYOUT_TABS).toBe(16);
    expect(LAYOUT_TAB_NAME_MAX_BYTES).toBe(64);
  });
});
