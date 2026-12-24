import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { describe, expect, it } from 'vitest';
import {
  storedBytes,
  type ClientSpaceState,
  type ClientState,
  type LayoutTiles,
  defaultClientState,
  isCollapsed,
  newestLastSpace,
  panelViewOf,
  parseClientState,
  prunePanelViews,
  restoreSpaceState,
  spaceOrderOf,
  storedSpaceState,
  withBoundedPanelView,
  withCollapsed,
  withPanelView,
  withSpaceOrder,
  withSelection,
  withoutActiveTabs,
} from '../../src/model/clientState';
import { dictGet } from '../../src/model/dict';
import { type DecimalU64, ModelError, type TermId } from '../../src/model/ids';

const layout: LayoutTiles = new Map([
  ['t1', { panels: ['p1', 'p2'], active: 'p1' }],
  ['t2', { panels: ['p3'], active: null }],
]);

function stored(overrides: Partial<ClientSpaceState> = {}): ClientSpaceState {
  return {
    spaceId: 'space-1',
    focusedTile: 't1',
    activeTerminal: '7' as TermId,
    activeTabs: { t1: 'p2' },
    ...overrides,
  };
}

const terminals = new Set(['7', '8']);

describe('acknowledged selection patches', () => {
  it('preserves_complete_space_fields_and_omits_the_last_removed_key', () => {
    const base = stored({ viewState: { panel: { table: { version: 1 } } } });
    const text = '{"id":18446744073709551615,"n":-0.0}';
    const selected = withSelection(base, 'selected_issue', text);
    expect(selected.selectionState?.['selected_issue']).toBe(text);
    expect(selected.viewState).toBe(base.viewState);
    expect(selected.activeTabs).toBe(base.activeTabs);
    expect(selected.activeTerminal).toBe(base.activeTerminal);
    expect(withSelection(selected, 'selected_issue', text)).toBe(selected);
    const cleared = withSelection(selected, 'selected_issue', null);
    expect(cleared).toEqual(base);
    expect(Object.hasOwn(cleared, 'selectionState')).toBe(false);
    expect(withSelection(cleared, 'selected_issue', null)).toBe(cleared);
  });
});

describe('layout tabs (#289)', () => {
  const file = (space: Record<string, unknown>) => ({
    version: 1,
    lastSpace: null,
    spaces: { '/work/a': { spaceId: '/work/a', focusedTile: 't1', activeTerminal: null, activeTabs: {}, ...space } },
    error: null,
  });

  it('reads the shown tab and the other tabs\' focus', () => {
    const state = parseClientState(file({ shownTab: 'lt-1', tabFocus: { main: 't2' } })).spaces['/work/a']!;
    expect(state.shownTab).toBe('lt-1');
    expect(state.tabFocus).toEqual({ main: 't2' });
    expect(Object.getPrototypeOf(state.tabFocus)).toBeNull();
  });

  it('a file from before layout tabs, or with an empty focus map, has neither', () => {
    for (const space of [{}, { tabFocus: {} }]) {
      const state = parseClientState(file(space)).spaces['/work/a']!;
      expect(state).not.toHaveProperty('shownTab');
      expect(state).not.toHaveProperty('tabFocus');
    }
  });

  it('refuses values that are not strings', () => {
    for (const space of [{ shownTab: null }, { shownTab: 1 }, { tabFocus: { main: 2 } }, { tabFocus: [] }]) {
      expect(() => parseClientState(file(space)), JSON.stringify(space)).toThrow(ModelError);
    }
  });

  it('counts both in the size of the stored file', () => {
    const bare = parseClientState(file({}));
    const tabbed = parseClientState(file({ shownTab: 'lt-1', tabFocus: { main: 't2' } }));
    const grown = JSON.stringify({ shown_tab: 'lt-1', tab_focus: { main: 't2' } }).length;
    expect(storedBytes(tabbed) - storedBytes(bare)).toBeGreaterThan(grown);
  });
});

describe('parseClientState', () => {
  it('keeps exact selection text through complete state field changes', () => {
    const selectionState = { selected_issue: '{"id":18446744073709551615,"ratio":-0.0}' };
    const state = parseClientState({
      version: 1, lastSpace: null, error: null,
      spaces: { '/work': { ...stored(), selectionState } },
    });
    const space = state.spaces['/work']!;
    expect(space.selectionState).toEqual(selectionState);
    expect(withPanelView(space, 'p1', 'table', { version: 1 }).selectionState).toEqual(selectionState);
    expect(withoutActiveTabs(space, ['t1']).selectionState).toEqual(selectionState);
    expect(prunePanelViews(space, new Set()).selectionState).toEqual(selectionState);
  });

  it('reads the shared fixture without a number round trip', () => {
    const file = resolve(import.meta.dirname, '..', 'fixtures', 'client-state.json');
    const state = parseClientState(JSON.parse(readFileSync(file, 'utf8')));
    expect(state.lastSpace?.selectedAtMs).toBe('18446744073709551615');
    expect(state.spaces['/work/a']?.activeTabs).toEqual({ t1: 'p2' });
    expect(state.error).toBeNull();
  });

  it('accepts an empty activeTerminal, as the state store does', () => {
    const file = resolve(import.meta.dirname, '..', 'fixtures', 'client-state.json');
    const json = JSON.parse(readFileSync(file, 'utf8')) as {
      spaces: Record<string, { activeTerminal: unknown }>;
    };
    json.spaces['/work/a']!.activeTerminal = '';
    expect(parseClientState(json).spaces['/work/a']?.activeTerminal).toBe('');
    json.spaces['/work/a']!.activeTerminal = 7;
    expect(() => parseClientState(json)).toThrow();
  });

  it('rejects a timestamp that is not a decimal string', () => {
    expect(() =>
      parseClientState({ version: 1, lastSpace: { spaceId: 'a', selectedAtMs: 5 }, spaces: {}, error: null }),
    ).toThrow();
  });
});

describe('newestLastSpace', () => {
  it('compares timestamps above 2^53 exactly', () => {
    const at = (ms: string) => ({ lastSpace: { spaceId: 'x', selectedAtMs: ms as DecimalU64 } });
    const a = at('9007199254740992');
    const b = at('9007199254740993');
    expect(newestLastSpace([a, { lastSpace: null }, b])).toBe(b);
    expect(newestLastSpace([{ lastSpace: null }])).toBeNull();
  });
});

describe('restoreSpaceState', () => {
  it('drops tile not in layout', () => {
    const restored = restoreSpaceState(
      stored({ focusedTile: 'gone', activeTabs: { gone: 'p1', t1: 'p2' } }),
      layout,
      terminals,
    );
    expect(restored.focusedTile).toBeNull();
    expect(restored.activeTabs).not.toHaveProperty('gone');
    expect(restored.activeTabs['t1']).toBe('p2');
  });

  it('drops active tab for missing tile or panel', () => {
    const restored = restoreSpaceState(
      stored({ activeTabs: { t1: 'p9', t3: 'p1', t2: 'p3' } }),
      layout,
      terminals,
    );
    expect(restored.activeTabs).toEqual({ t1: 'p1', t2: 'p3' });
  });

  it('drops terminal not on host', () => {
    expect(restoreSpaceState(stored({ activeTerminal: '99' as TermId }), layout, terminals).activeTerminal).toBeNull();
    expect(restoreSpaceState(stored(), layout, terminals).activeTerminal).toBe('7');
  });

  it('active_tabs overrides Tile.active', () => {
    const restored = restoreSpaceState(stored({ activeTabs: { t1: 'p2' } }), layout, terminals);
    expect(restored.activeTabs['t1']).toBe('p2');
    expect(restoreSpaceState(undefined, layout, terminals).activeTabs).toEqual({ t1: 'p1' });
  });

  it('restores an empty stored terminal as none', () => {
    expect(restoreSpaceState(stored({ activeTerminal: '' as TermId }), layout, terminals).activeTerminal).toBeNull();
  });

  it('writes nothing back to the stored state', () => {
    const before = stored({ focusedTile: 'gone', activeTabs: { gone: 'p1' } });
    const copy = structuredClone(before);
    restoreSpaceState(before, layout, terminals);
    expect(before).toEqual(copy);
  });
});

describe('client state keyed by IDs that name inherited properties', () => {
  const ids = ['__proto__', 'constructor', 'toString'];
  // An object literal's `__proto__:` sets its prototype instead of a key, so the wire text is
  // written out by hand.
  const text =
    '{"version":1,"lastSpace":null,"error":null,"spaces":{"__proto__":{"spaceId":"__proto__",' +
    '"focusedTile":"__proto__","activeTerminal":null,' +
    '"activeTabs":{"__proto__":"p2","constructor":"p2","toString":"p2"},"groupState":{}}}}';
  const tiles: LayoutTiles = new Map(ids.map((id) => [id, { panels: ['p1', 'p2'], active: 'p1' }]));

  it('parses spaces and active tabs under those keys as own entries', () => {
    const state = parseClientState(JSON.parse(text));
    const space = storedSpaceState(state, '__proto__');
    expect(space?.focusedTile).toBe('__proto__');
    expect(Object.keys(space?.activeTabs ?? {})).toEqual(ids);
    for (const id of ids) expect(dictGet(space?.activeTabs ?? {}, id)).toBe('p2');
    expect(storedSpaceState(state, 'constructor')).toBeUndefined();
  });

  it('restore keeps the focused tile and active tabs under those keys', () => {
    const state = parseClientState(JSON.parse(text));
    const restored = restoreSpaceState(storedSpaceState(state, '__proto__'), tiles, terminals);
    expect(restored.focusedTile).toBe('__proto__');
    expect(Object.keys(restored.activeTabs)).toEqual(ids);
    for (const id of ids) expect(dictGet(restored.activeTabs, id)).toBe('p2');
    expect(JSON.parse(JSON.stringify(restored.activeTabs))).toEqual(
      JSON.parse('{"__proto__":"p2","constructor":"p2","toString":"p2"}'),
    );
  });

  it('restore without stored state takes the tiles own active panels', () => {
    const restored = restoreSpaceState(undefined, tiles, terminals);
    for (const id of ids) expect(dictGet(restored.activeTabs, id)).toBe('p1');
  });

  it('finds nothing stored for an inherited name', () => {
    for (const id of ids) expect(storedSpaceState(defaultClientState(), id)).toBeUndefined();
    const restored = restoreSpaceState(undefined, new Map([['t1', { panels: [], active: null }]]), terminals);
    for (const id of ids) expect(dictGet(restored.activeTabs, id)).toBeUndefined();
  });
});

describe('withoutActiveTabs', () => {
  it('drops the listed tiles overrides and keeps the others', () => {
    const state = stored({ activeTabs: { t1: 'p2', t2: 'p3' } });
    const next = withoutActiveTabs(state, ['t1', 'gone']);
    expect(next).not.toBe(state);
    expect(JSON.parse(JSON.stringify(next.activeTabs))).toEqual({ t2: 'p3' });
    expect(state.activeTabs).toEqual({ t1: 'p2', t2: 'p3' });
  });

  it('returns the same object when no listed tile has an override', () => {
    const state = stored();
    expect(withoutActiveTabs(state, ['t2'])).toBe(state);
    expect(withoutActiveTabs(state, [])).toBe(state);
  });

  it('does not read an inherited property as an override', () => {
    const state = stored({ activeTabs: {} });
    expect(withoutActiveTabs(state, ['constructor', '__proto__'])).toBe(state);
  });
});

function viewStateFixture(): Record<string, unknown> {
  const file = resolve(import.meta.dirname, '..', 'fixtures', 'client-state-view-state.json');
  return JSON.parse(readFileSync(file, 'utf8')) as Record<string, unknown>;
}

const tableView = { version: 1, hidden: ['assignees'] };

describe('view state', () => {
  it('reads_view_state_from_the_shared_fixture', () => {
    const space = parseClientState(viewStateFixture()).spaces['/work/a']!;
    expect(panelViewOf(space, 'p1', 'table')).toEqual({
      version: 1,
      hidden: ['assignees'],
      widths: { title: 320 },
      filters: { state: { values: ['Open'] } },
    });
    expect(panelViewOf(space, 'p2', 'table')).toBeUndefined();
  });

  it('a_space_without_view_state_has_none', () => {
    const file = resolve(import.meta.dirname, '..', 'fixtures', 'client-state.json');
    const space = parseClientState(JSON.parse(readFileSync(file, 'utf8'))).spaces['/work/a']!;
    expect(space.viewState).toBeUndefined();
    expect(panelViewOf(space, 'p1', 'table')).toBeUndefined();
  });

  it('view_state_keyed_by_inherited_names_is_own', () => {
    const json = viewStateFixture() as { spaces: Record<string, { viewState: unknown }> };
    json.spaces['/work/a']!.viewState = JSON.parse(
      '{"__proto__":{"constructor":{"a":1}},"toString":{"table":{"version":1}}}',
    );
    const space = parseClientState(json).spaces['/work/a']!;
    expect(Object.getPrototypeOf(space.viewState)).toBeNull();
    expect(Object.keys(space.viewState!)).toEqual(['__proto__', 'toString']);
    expect(panelViewOf(space, '__proto__', 'constructor')).toEqual({ a: 1 });
    expect(panelViewOf(space, 'toString', 'table')).toEqual({ version: 1 });
    expect(panelViewOf(stored(), 'toString', 'table')).toBeUndefined();
    expect(({} as Record<string, unknown>)['a']).toBeUndefined();
  });

  it('rejects_a_view_state_that_is_not_an_object_of_objects', () => {
    for (const bad of [null, 5, 'x', [], { p1: 5 }, { p1: null }, { p1: [] }]) {
      const json = viewStateFixture() as { spaces: Record<string, { viewState: unknown }> };
      json.spaces['/work/a']!.viewState = bad;
      expect(() => parseClientState(json), JSON.stringify(bad)).toThrow(ModelError);
    }
  });

  it('with_panel_view_sets_replaces_and_removes', () => {
    const set = withPanelView(stored(), 'p1', 'table', tableView);
    expect(panelViewOf(set, 'p1', 'table')).toEqual(tableView);
    const other = withPanelView(set, 'p1', 'other', { a: 1 });
    expect(panelViewOf(other, 'p1', 'table')).toEqual(tableView);
    const replaced = withPanelView(other, 'p1', 'table', { version: 1 });
    expect(panelViewOf(replaced, 'p1', 'table')).toEqual({ version: 1 });
    expect(panelViewOf(replaced, 'p1', 'other')).toEqual({ a: 1 });
    const half = withPanelView(replaced, 'p1', 'table', null);
    expect(panelViewOf(half, 'p1', 'table')).toBeUndefined();
    expect(Object.keys(half.viewState!)).toEqual(['p1']);
    const none = withPanelView(half, 'p1', 'other', null);
    expect(none.viewState).toBeUndefined();
    expect(set.viewState).toBeDefined();
  });

  it('with_panel_view_returns_the_same_object_when_unchanged', () => {
    const set = withPanelView(stored(), 'p1', 'table', tableView);
    expect(withPanelView(set, 'p1', 'table', { ...tableView })).toBe(set);
    const bare = stored();
    expect(withPanelView(bare, 'p1', 'table', null)).toBe(bare);
  });

  it('prune_panel_views_drops_panels_not_kept_and_returns_the_same_object_when_none', () => {
    let state = withPanelView(stored(), 'p1', 'table', tableView);
    state = withPanelView(state, 'p2', 'table', tableView);
    expect(prunePanelViews(state, new Set(['p1', 'p2', 'p3']))).toBe(state);
    const pruned = prunePanelViews(state, new Set(['p2']));
    expect(Object.keys(pruned.viewState!)).toEqual(['p2']);
    expect(prunePanelViews(pruned, new Set())).not.toBe(pruned);
    expect(prunePanelViews(pruned, new Set()).viewState).toBeUndefined();
    const bare = stored();
    expect(prunePanelViews(bare, new Set())).toBe(bare);
  });
});

/** The host's file as the native store writes it, built here apart from `storedBytes`. */
function fileText(host: ClientState): string {
  const spaces = Object.fromEntries(Object.entries(host.spaces).map(([path, space]) => [path, {
    space_id: space.spaceId,
    focused_tile: space.focusedTile,
    active_terminal: space.activeTerminal,
    active_tabs: space.activeTabs,
    selection_state: space.selectionState && Object.fromEntries(
      Object.entries(space.selectionState).map(([key, text]) => [key, JSON.parse(text) as unknown]),
    ),
    view_state: space.viewState,
  }]));
  return `${JSON.stringify({ version: host.version, last_space: null, spaces }, null, 2)}\n`;
}

describe('the host file limit', () => {
  const small = { version: 1, kind: 'k', sites: { records: { query: 'é'.repeat(40) } } };
  const filtered = {
    version: 1,
    kind: 'k',
    sites: { '': { table: { version: 1, filters: { c: { values: Array.from({ length: 2000 }, (_, i) => `v${i}`) } } } } },
  };

  it.each([
    { name: 'many small entries', entry: small, filled: 2500, tries: 1500 },
    { name: 'long filter lists', entry: filtered, filled: 0, tries: 60 },
  ])('view_entries_never_pass_the_file_limit: $name', ({ entry, filled, tries }) => {
    let space = stored({ selectionState: { picked: JSON.stringify({ text: 'ü'.repeat(1000) }) } });
    for (let i = 0; i < filled; i += 1) space = withPanelView(space, `filled-${i}`, 'view', entry);
    const host = (): ClientState => ({ ...defaultClientState(), spaces: { '/work/a': space } });
    expect(Buffer.byteLength(fileText(host()))).toBeLessThan(786_432);

    let refused = false;
    for (let i = 0; i < tries && !refused; i += 1) {
      const next = withBoundedPanelView(host(), '/work/a', space, `p${i}`, entry);
      refused = next === space;
      space = next;
    }

    expect(refused).toBe(true);
    const bytes = Buffer.byteLength(fileText(host()));
    expect(bytes).toBeLessThanOrEqual(1_048_576);
    expect(bytes).toBeLessThanOrEqual(786_432);
    // The limit refused the entry, not something far below it.
    expect(bytes).toBeGreaterThan(786_432 - Buffer.byteLength(JSON.stringify(entry, null, 2)) * 2);
  });

  it('28: stores an entry without its folds before dropping it at the limit', () => {
    const folds = Array.from({ length: 150 }, (_, i) => [`src/path/${i}`, 0]);
    const entry = { version: 1, kind: 'k', sites: { '': { query: 'q', diff: { wrap: true, folds } } } };
    const filler = { version: 1, text: 'x'.repeat(1_000) };
    let space = stored();
    const host = (): ClientState => ({ ...defaultClientState(), spaces: { '/work/a': space } });
    // Fills the file until less than the folds' size is left.
    for (let i = 0; storedBytes(host()) < 786_432 - 3_000; i += 1) space = withPanelView(space, `filled-${i}`, 'view', filler);
    const next = withBoundedPanelView(host(), '/work/a', space, 'p1', entry);
    expect(panelViewOf(next, 'p1', 'view')).toEqual({
      version: 1, kind: 'k', sites: { '': { query: 'q', diff: { wrap: true } } },
    });
  });

  it('17: stores an entry without its viewed marks, and with its place, at the limit', () => {
    const place = { key: 'c', index: 2, offset: 0, left: 0 };
    const viewed = Array.from({ length: 400 }, (_, i) => i.toString(16).padStart(8, '0'));
    const entry = { version: 1, kind: 'k', sites: { '': { place, diff: { viewed } } } };
    const filler = { version: 1, text: 'x'.repeat(1_000) };
    let space = stored();
    const host = (): ClientState => ({ ...defaultClientState(), spaces: { '/work/a': space } });
    for (let i = 0; storedBytes(host()) < 786_432 - 3_000; i += 1) space = withPanelView(space, `filled-${i}`, 'view', filler);
    const next = withBoundedPanelView(host(), '/work/a', space, 'p1', entry);
    expect(panelViewOf(next, 'p1', 'view')).toEqual({ version: 1, kind: 'k', sites: { '': { place } } });
  });

  it('removes a stored entry rather than replace it past the limit', () => {
    const space = withPanelView(stored(), 'p1', 'view', small);
    const host = { ...defaultClientState(), spaces: { '/work/a': space } };
    const huge = { version: 1, text: 'x'.repeat(786_432) };
    expect(panelViewOf(withBoundedPanelView(host, '/work/a', space, 'p1', huge), 'p1', 'view')).toBeUndefined();
  });
});

function railFixture(): Record<string, unknown> {
  const file = resolve(import.meta.dirname, '..', 'fixtures', 'client-state-rail.json');
  return JSON.parse(readFileSync(file, 'utf8')) as Record<string, unknown>;
}

describe('the rail fields (#290)', () => {
  it('reads the space order and the collapse from the shared fixture', () => {
    const state = parseClientState(railFixture());
    expect(state.spaceOrder).toEqual(['/work/b', '/work/a']);
    expect(state.collapsed).toBe(true);
    expect(spaceOrderOf(state)).toEqual(['/work/b', '/work/a']);
    expect(isCollapsed(state)).toBe(true);
  });

  it('an older file without them loads unchanged, with no order and expanded', () => {
    const file = resolve(import.meta.dirname, '..', 'fixtures', 'client-state.json');
    const state = parseClientState(JSON.parse(readFileSync(file, 'utf8')));
    expect('spaceOrder' in state).toBe(false);
    expect('collapsed' in state).toBe(false);
    expect(spaceOrderOf(state)).toEqual([]);
    expect(isCollapsed(state)).toBe(false);
    expect(state.spaces['/work/a']?.activeTabs).toEqual({ t1: 'p2' });
    expect(spaceOrderOf(undefined)).toEqual([]);
    expect(isCollapsed(undefined)).toBe(false);
  });

  it('an empty order and a false collapse read as absent', () => {
    const state = parseClientState({ ...railFixture(), spaceOrder: [], collapsed: false });
    expect('spaceOrder' in state).toBe(false);
    expect('collapsed' in state).toBe(false);
  });

  it('rejects an order that isn’t an array of strings and a collapse that isn’t a boolean', () => {
    const bad = [{ spaceOrder: '/a' }, { spaceOrder: [1] }, { spaceOrder: null }, { collapsed: 'yes' }, { collapsed: null }];
    for (const fields of bad) {
      expect(() => parseClientState({ ...railFixture(), ...fields }), JSON.stringify(fields)).toThrow(ModelError);
    }
  });

  it('withSpaceOrder sets and clears the order, the same object when unchanged', () => {
    const base = defaultClientState();
    const set = withSpaceOrder(base, ['/b', '/a']);
    expect(set.spaceOrder).toEqual(['/b', '/a']);
    expect(base.spaceOrder).toBeUndefined();
    expect(withSpaceOrder(set, ['/b', '/a'])).toBe(set);
    expect(withSpaceOrder(base, [])).toBe(base);
    expect('spaceOrder' in withSpaceOrder(set, [])).toBe(false);
  });

  it('withCollapsed sets and clears the collapse, the same object when unchanged', () => {
    const base = defaultClientState();
    const set = withCollapsed(base, true);
    expect(set.collapsed).toBe(true);
    expect(withCollapsed(set, true)).toBe(set);
    expect(withCollapsed(base, false)).toBe(base);
    expect('collapsed' in withCollapsed(set, false)).toBe(false);
  });
});
