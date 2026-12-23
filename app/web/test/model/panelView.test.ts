import { describe, expect, it } from 'vitest';
import {
  type RowPlace,
  type SiteView,
  PANEL_VIEW_MAX_CHARS,
  emptySite,
  parsePanelView,
  resolvePlace,
  scrollCause,
  serializePanelView,
} from '../../src/model/panelView';
import type { JsonObject } from '../../src/model/records';

const place: RowPlace = { key: 'c', index: 2, offset: -10, left: 4, order: ['a', 'b', 'c', null, 'e'] };

const site = (parts: Partial<SiteView> = {}, table: JsonObject | null = null) =>
  ({ site: { ...emptySite(), ...parts }, table });

const moved = (at: RowPlace): Partial<SiteView> => ({ place: at, moved: true });

describe('resolvePlace', () => {
  it.each([
    { name: 'the row where it was', keys: ['a', 'b', 'c', 'e'], index: 2, by: 'key' },
    { name: 'the row where it moved', keys: ['x', 'y', 'a', 'b', 'e', 'c'], index: 5, by: 'key' },
    { name: 'the nearest surviving row below, past one without a key', keys: [null, 'a', 'b', 'e'], index: 3, by: 'near' },
    { name: 'the nearest surviving row above when none is below', keys: ['a', 'b', 'x'], index: 1, by: 'near' },
    { name: 'a row farther above', keys: ['x', 'a'], index: 1, by: 'near' },
    { name: 'the row at its index when no row survives', keys: ['x', 'y', 'z', 'w'], index: 2, by: 'index' },
    { name: 'the last row when only rows without a key are left', keys: [null, null], index: 1, by: 'index' },
  ])('resolves_in_order: $name', ({ keys, index, by }) => {
    expect(resolvePlace(place, keys, null)).toEqual({ index, by });
  });

  it('resolves_in_order: waits, or takes the index, while pages are unloaded', () => {
    expect(resolvePlace(place, [], null)).toBeNull();
    expect(resolvePlace(place, ['a', 'c'], 'arriving')).toEqual({ index: 1, by: 'key' });
    expect(resolvePlace(place, ['a', 'b'], 'arriving')).toBeNull();
    expect(resolvePlace(place, ['a', 'b', 'x', 'y'], 'more')).toBeNull();
    const keyless = { ...place, key: null };
    expect(resolvePlace(keyless, [null, null, null], 'more')).toEqual({ index: 2, by: 'index' });
    expect(resolvePlace(keyless, [null, null], 'more')).toBeNull();
    expect(resolvePlace(keyless, [null, null], 'arriving')).toBeNull();
    const { order: _order, ...restarted } = place;
    expect(resolvePlace(restarted, ['a', 'b', 'x', 'y'], null)).toEqual({ index: 2, by: 'index' });
  });
});

describe('scrollCause', () => {
  const seen = { top: 100, left: 50 };

  it.each([
    { name: 'our own scroll', top: 100.5, left: 49, maxTop: 500, maxLeft: 500, cause: 'same' },
    { name: 'a shorter content', top: 60, left: 50, maxTop: 60.4, maxLeft: 500, cause: 'clamp' },
    { name: 'a narrower content', top: 100, left: 0, maxTop: 500, maxLeft: 0, cause: 'clamp' },
    { name: 'a scroll up', top: 60, left: 50, maxTop: 500, maxLeft: 500, cause: 'user' },
    { name: 'a scroll down', top: 140, left: 50, maxTop: 140, maxLeft: 500, cause: 'user' },
    { name: 'a scroll sideways', top: 100, left: 80, maxTop: 500, maxLeft: 500, cause: 'user' },
    { name: 'a clamp with a scroll', top: 60, left: 80, maxTop: 60, maxLeft: 500, cause: 'user' },
  ])('tells_a_scroll_from_a_clamp: $name', ({ cause, ...now }) => {
    expect(scrollCause(seen, now)).toBe(cause);
  });
});

describe('the stored entry', () => {
  it('round trips what differs from the default, without the row order', () => {
    const table = { version: 1, hidden: ['view-column-2'] };
    const sites = new Map([
      ['/children/0', site({ sort: { id: 'view-column-1', descending: true }, query: 'bug', ...moved(place) }, table)],
      ['/children/1', site()],
      ['records', site({ place: { ...place, key: null } })],
    ]);
    const entry = serializePanelView('k', sites);
    expect(entry).toEqual({
      version: 1,
      kind: 'k',
      sites: {
        '/children/0': {
          table,
          sort: { id: 'view-column-1', descending: true },
          query: 'bug',
          place: { key: 'c', index: 2, offset: -10, left: 4 },
        },
      },
    });
    const read = parsePanelView(entry)!;
    expect(read.kind).toBe('k');
    expect(read.sites.get('/children/0')).toMatchObject({
      table,
      site: { view: { hidden: ['view-column-2'] }, query: 'bug', moved: true },
    });
    expect(serializePanelView('k', new Map([['records', site()]]))).toBeNull();
  });

  it('reads_junk_and_newer_as_nothing', () => {
    for (const bad of [undefined, null, 5, 'x', [], {}, { version: 2, kind: 'k', sites: {} }]) {
      expect(parsePanelView(bad), JSON.stringify(bad)).toBeNull();
    }
    const read = parsePanelView({
      version: 1,
      kind: 7,
      sites: {
        a: 5,
        b: { table: 'x', sort: { id: 3 }, query: 4, place: { index: -1 } },
        c: { sort: { id: 's' }, place: { key: 9, index: 3, offset: 1.6, left: 'x' } },
      },
    })!;
    expect(read.kind).toBeNull();
    expect([...read.sites.keys()]).toEqual(['b', 'c']);
    expect(read.sites.get('b')).toEqual(site());
    expect(read.sites.get('c')!.site).toMatchObject({
      sort: { id: 's', descending: false },
      place: { key: null, index: 3, offset: 2, left: 0 },
      moved: true,
    });
  });

  it('drops_places_then_filters_then_all', () => {
    const table = (length: number) => ({ version: 1, hidden: ['h'], filters: { c: { values: ['v'.repeat(length)] } } });
    const long = 'k'.repeat(500);
    const sites = (count: number, filter: number, hidden = 'h') => new Map(
      Array.from({ length: count }, (_, i) => [
        `/children/${i}`,
        site({ query: 'q', ...moved({ ...place, key: long }) }, i === 0 ? { ...table(filter), hidden: [hidden] } : null),
      ]),
    );
    const noPlaces = serializePanelView('k', sites(40, 10))!;
    expect(noPlaces.sites).toMatchObject({ '/children/0': { query: 'q', table: table(10) } });
    expect(JSON.stringify(noPlaces)).not.toContain('place');

    const noFilters = serializePanelView('k', sites(2, PANEL_VIEW_MAX_CHARS))!;
    expect(noFilters.sites).toEqual({ '/children/0': { table: { version: 1, hidden: ['h'] } } });

    expect(serializePanelView('k', sites(2, 10, 'h'.repeat(PANEL_VIEW_MAX_CHARS)))).toBeNull();
  });

  it('leaves_out_long_keys_and_queries', () => {
    const at = (key: string) => moved({ ...place, key });
    const entry = serializePanelView('k', new Map([
      ['a', site({ query: 'q'.repeat(1_024), ...at('k'.repeat(512)) })],
      ['b', site({ query: 'q'.repeat(1_025), ...at('k'.repeat(513)) })],
    ]))!;
    expect(entry.sites).toEqual({
      a: { query: 'q'.repeat(1_024), place: { key: 'k'.repeat(512), index: 2, offset: -10, left: 4 } },
      b: { place: { index: 2, offset: -10, left: 4 } },
    });
  });

  it('never_stores_a_site_inside_a_list_item', () => {
    const nested = '/children/0/items/3/item';
    expect(serializePanelView('k', new Map([[nested, site({ query: 'bug' })]]))).toBeNull();
    const both = serializePanelView('k', new Map([[nested, site({ query: 'a' })], ['', site({ query: 'b' })]]))!;
    expect(Object.keys(both.sites as JsonObject)).toEqual(['']);
  });
});

describe('a place read at the very top', () => {
  const place = { key: 'a', index: 0, offset: 0, left: 12, top: true as const };

  it('goes_to_the_top_only_for_a_drawing_that_returns_to_it', () => {
    const keys = ['new', 'a'];
    expect(resolvePlace(place, keys, null, true)).toEqual({ index: 0, by: 'top' });
    for (const pending of ['arriving', 'more'] as const) {
      expect(resolvePlace(place, keys, pending, true)).toEqual({ index: 0, by: 'top' });
    }
    expect(resolvePlace(place, [], 'arriving', true)).toBeNull();
    expect(resolvePlace(place, keys, null)).toEqual({ index: 1, by: 'key' });
  });

  it('is_stored_and_read_back', () => {
    const site = { ...emptySite(), place, moved: true };
    const stored = serializePanelView(null, new Map([['', { site, table: null }]]));
    expect(stored).toMatchObject({ sites: { '': { place: { top: true } } } });
    expect(parsePanelView(stored)!.sites.get('')!.site.place).toEqual(place);
  });
});
