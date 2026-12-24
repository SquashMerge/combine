import { beforeEach, describe, expect, it, vi } from 'vitest';
import type { HostId } from '../../src/model/ids';
import { type RowPlace, type SiteView, emptySite } from '../../src/model/panelView';
import type { Column } from '../../src/model/records';
import { emptyTableView } from '../../src/model/tableView';
import { PanelSites, ROW_SITES_MAX, forgetPanelView, keepPanelViews } from '../../src/panels/panelViewMemory';

const HOST = 'host-a' as HostId;

const place = (index: number): RowPlace => ({ key: `row-${index}`, index, offset: 0, left: 0 });
const view = (parts: Partial<SiteView>): SiteView => ({ ...emptySite(), ...parts });
const moved = (index: number): SiteView => view({ place: place(index), moved: true });
const storedPlace = (index: number) => ({ key: `row-${index}`, index, offset: 0, left: 0 });
const entry = (kind: string, sites: Record<string, unknown>) => ({ version: 1, kind, sites });

const mount = (stored?: unknown, onChange: () => void = () => undefined): PanelSites =>
  new PanelSites(HOST, '/work', 'p', onChange, stored);

const columns: Column[] = [
  { id: 'view-column-0', label: 'Title', kind: 'text' },
  { id: 'view-column-1', label: 'State', kind: 'text' },
];
const hidden = { ...emptyTableView(), hidden: ['view-column-1'] };
const filtered = (length: number) =>
  ({ ...hidden, filters: { 'view-column-0': { values: ['v'.repeat(length)], contains: '' } } });

beforeEach(() => keepPanelViews(HOST, '/work', new Set()));

describe('panel view memory', () => {
  it('newer_memory_wins_over_a_stale_stored_value', () => {
    const stale = entry('k', { records: { query: 'old', place: storedPlace(1) } });
    const first = mount(stale);
    first.site('k', 'records').write({ ...moved(8), query: 'new' }, null);

    const again = mount(stale);
    const site = again.site('k', 'records');
    expect(again.seed(stale)).toBe(false);
    expect(site.read()).toMatchObject({ query: 'new', place: place(8), moved: true });
    expect(site.returning()).toBe(true);
    expect(again.seed(entry('k', { records: { query: 'older', place: storedPlace(2) } }))).toBe(false);
    expect(site.read()).toMatchObject({ query: 'new', place: place(8) });
    expect(again.serialize()).toEqual(entry('k', { records: { query: 'new', place: storedPlace(8) } }));
    expect(again.serialize()).toBeUndefined();
  });

  it('gives an unmoved place back only within the mount that wrote it', () => {
    const onChange = vi.fn();
    const first = mount(null, onChange);
    first.site('k', 'records').write(view({ place: place(3) }), null);

    expect(first.site('k', 'records').read()).toMatchObject({ place: place(3), moved: false });
    expect(mount(null).site('k', 'records').read()).toBeUndefined();
    expect(onChange).not.toHaveBeenCalled();
    expect(first.serialize()).toBeUndefined();
  });

  it('a_dropped_memory_sends_nothing', () => {
    const drops = [
      () => forgetPanelView(HOST, '/work', 'p'),
      () => forgetPanelView(HOST, '/work', 'p', 'other'),
      () => forgetPanelView(HOST, '/work', 'p', null),
      () => keepPanelViews(HOST, '/work', new Set(['q'])),
    ];
    for (const drop of drops) {
      const sites = mount(null);
      sites.site('k', 'records').write(moved(4), null);
      drop();
      expect(sites.serialize()).toBeUndefined();
      expect(sites.site('k', 'records').read()).toBeUndefined();
    }
    const sites = mount(null);
    sites.site('k', 'records').write(moved(4), null);
    forgetPanelView(HOST, '/work', 'p', 'k');
    keepPanelViews(HOST, '/work', new Set(['p']));
    expect(sites.serialize()).not.toBeUndefined();
  });

  it('keeps a change unsent until the client state is known', () => {
    const onChange = vi.fn();
    const sites = mount(undefined, onChange);
    sites.site('k', 'records').write(moved(4), null);
    expect(sites.serialize()).toBeUndefined();

    onChange.mockClear();
    sites.seed(null);
    expect(onChange).toHaveBeenCalledTimes(1);
    expect(sites.serialize()).toEqual(entry('k', { records: { place: storedPlace(4) } }));
  });

  it('merges_only_a_stored_entry_of_the_same_kind', () => {
    const stored = entry('k', {
      records: { sort: { id: 's', descending: true }, place: storedPlace(1) },
      '/children/0': { table: { version: 1, hidden: ['h'] }, query: 'kept' },
    });
    const same = mount(stored);
    same.site('k', 'records').write({ ...same.site('k', 'records').read()!, place: place(5) }, null);
    expect(same.serialize()).toEqual(entry('k', {
      records: { sort: { id: 's', descending: true }, place: storedPlace(5) },
      '/children/0': { table: { version: 1, hidden: ['h'] }, query: 'kept' },
    }));

    const other = mount(stored);
    const site = other.site('next', 'records');
    expect(site.read()).toBeUndefined();
    expect(site.returning()).toBe(false);
    site.write(moved(2), null);
    expect(other.serialize()).toEqual(entry('next', { records: { place: storedPlace(2) } }));
  });

  it('seeds_what_the_user_has_not_changed', () => {
    const stored = entry('k', { records: { query: 'stored', place: storedPlace(7) } });

    const untouched = mount();
    const site = untouched.site('k', 'records');
    expect(site.returning()).toBe(false);
    expect(untouched.seed(stored)).toBe(true);
    expect(site.read()).toMatchObject({ query: 'stored', place: place(7), moved: true });
    expect(site.returning()).toBe(true);
    expect(site.returned()).toBe(false);
    site.back();
    expect(site.returned()).toBe(true);
    expect(untouched.seed(stored)).toBe(false);
    expect(site.returning()).toBe(false);
    site.leave();
    expect(site.returning()).toBe(true);

    keepPanelViews(HOST, '/work', new Set());
    const scrolled = mount();
    const scrolledSite = scrolled.site('k', 'records');
    scrolledSite.write(moved(2), null);
    expect(scrolled.seed(stored)).toBe(true);
    expect(scrolledSite.read()).toMatchObject({ query: 'stored', place: place(2) });
    expect(scrolledSite.returning()).toBe(false);

    keepPanelViews(HOST, '/work', new Set());
    const filtered = mount();
    const filteredSite = filtered.site('k', 'records');
    filteredSite.write(view({ query: 'typed', moved: true }), null);
    filtered.seed(stored);
    expect(filteredSite.read()).toMatchObject({ query: 'typed', place: null, moved: true });
    expect(filteredSite.returning()).toBe(false);
  });

  it('keeps_a_nested_table_in_memory_and_out_of_the_entry', () => {
    const onChange = vi.fn();
    const sites = mount(null, onChange);
    const nested = '/children/0/items/1/item';
    sites.site('k', nested).write(view({ query: 'inner', moved: true }), []);
    expect(mount(null).site('k', nested).read()).toMatchObject({ query: 'inner' });
    expect(onChange).not.toHaveBeenCalled();
    expect(sites.serialize()).toBeUndefined();

    sites.site('k', '').write(view({ query: 'outer', moved: true }), []);
    expect(sites.serialize()).toEqual(entry('k', { '': { query: 'outer' } }));
  });

  it('bounds what the tables in rows keep, the oldest written first', () => {
    const sites = mount(null);
    const row = (index: number) => sites.site('k', `/items/"row-${index}"/item`);
    sites.site('k', '').write(view({ query: 'outer', moved: true }), []);
    for (let index = 0; index < ROW_SITES_MAX; index += 1) row(index).write(view({ query: `q${index}` }), []);
    row(0).write(view({ query: 'again' }), []);
    row(ROW_SITES_MAX).write(view({ query: 'last' }), []);
    expect(row(0).read()?.query).toBe('again');
    expect(row(1).read()).toBeUndefined();
    expect(row(2).read()?.query).toBe('q2');
    expect(row(ROW_SITES_MAX).read()?.query).toBe('last');
    expect(sites.site('k', '').read()?.query).toBe('outer');
  });

  it('holds on to nothing else for rows that came and went', () => {
    const sites = mount(null);
    sites.site('k', '').write(moved(1), null);
    for (let index = 0; index < 3 * ROW_SITES_MAX; index += 1) {
      const row = sites.site('k', `/items/"row-${index}"/item`);
      if (index % 2 === 0) row.write(moved(index), null);
      row.leave();
    }
    const held = sites as unknown as Record<'drawn' | 'returningSites' | 'wasReturning', { size: number }>;
    expect(held.drawn.size).toBe(1);
    expect(held.returningSites.size).toBeLessThanOrEqual(ROW_SITES_MAX);
    expect(held.wasReturning.size).toBeLessThanOrEqual(ROW_SITES_MAX);
    // A row still kept is returned to.
    expect(sites.site('k', `/items/"row-${3 * ROW_SITES_MAX - 2}"/item`).returning()).toBe(true);
  });

  it('keeps what it shows when the saved entry is refused', () => {
    const sort = { id: 's', descending: true };
    const stored = entry('k', {
      records: { sort, query: 'bug', place: storedPlace(1) },
      '/children/0': { query: 'other', place: storedPlace(6) },
    });
    const sites = mount(stored);
    const site = sites.site('k', 'records');
    const waiting = sites.site('k', '/children/0');
    site.write({ ...site.read()!, place: place(5) }, null);
    expect(sites.serialize()).not.toBeUndefined();

    expect(sites.seed(null)).toBe(false);
    expect(site.read()).toMatchObject({ sort, query: 'bug', place: place(5) });
    expect(waiting.read()).toMatchObject({ query: 'other', place: place(6), moved: true });
    expect(waiting.returning()).toBe(true);
    expect(mount(null).site('k', '/children/0').read()).toMatchObject({ query: 'other', place: place(6) });
  });

  it('keeps one site as it was when another pushes the entry over its cap', () => {
    const stored = entry('k', {
      '/children/0': { table: { version: 1, filters: { 'view-column-0': { values: ['v'.repeat(10_000)] } } } },
    });
    const tile = mount(stored);
    const modal = mount(stored);
    const first = tile.site('k', '/children/0');
    const before = first.read();
    modal.site('k', '/children/1').write(view({ view: filtered(10_000), moved: true }), columns);

    const reduced = modal.serialize();
    expect(JSON.stringify(reduced)).not.toContain('filters');
    expect(tile.seed(reduced)).toBe(false);
    expect(first.read()).toEqual(before);
    expect(mount(reduced).site('k', '/children/0').read()).toEqual(before);
    expect(tile.site('k', '/children/1').read()).toMatchObject({ view: filtered(10_000) });
  });

  it('returns again after a reset, to places from memory and from the stored entry', () => {
    const sites = mount(entry('k', { '/stored': { place: storedPlace(1) } }));
    const stored = sites.site('k', '/stored');
    const written = sites.site('k', '/written');
    const bare = sites.site('k', '/bare');
    written.write(moved(2), null);
    bare.write(view({ query: 'q', moved: true }), null);
    expect(written.returning()).toBe(false);
    stored.back();

    sites.reset();
    for (const site of [stored, written]) {
      expect(site.returning()).toBe(true);
      expect(site.returned()).toBe(false);
    }
    expect(bare.returning()).toBe(false);

    written.back();
    written.write(view({ moved: true }), null);
    stored.write(view({ moved: true }), null);
    sites.reset();
    for (const site of [stored, written]) {
      expect(site.returning()).toBe(false);
      expect(site.returned()).toBe(false);
    }
  });

  it('has nowhere to return to without a place the user moved', () => {
    const sites = mount(null);
    const site = sites.site('k', 'records');
    site.leave();
    expect(site.returning()).toBe(false);
    expect(site.returned()).toBe(false);

    site.write(view({ place: place(3) }), null);
    site.leave();
    expect(site.returning()).toBe(false);
    sites.reset();
    expect(site.returning()).toBe(false);
  });

  it('gives its sites the pending pages of the panel', () => {
    const sites = mount(null);
    const site = sites.site('k', 'records');
    expect(site.pending()).toBeNull();
    sites.pending = 'arriving';
    expect(site.pending()).toBe('arriving');
    sites.pending = 'more';
    expect(site.pending()).toBe('more');
  });

  it('stores the columns of a view table, through a later change of its place', () => {
    const sites = mount(null);
    const site = sites.site('k', '');
    site.write(view({ view: hidden, moved: true }), columns);
    const table = { version: 1, hidden: ['view-column-1'] };
    expect(sites.serialize()).toEqual(entry('k', { '': { table } }));
    site.write({ ...site.read()!, place: place(4) }, columns);
    expect(sites.serialize()).toEqual(entry('k', { '': { table, place: storedPlace(4) } }));

    keepPanelViews(HOST, '/work', new Set());
    const restarted = mount(entry('k', { '': { table } }));
    const again = restarted.site('k', '');
    again.write({ ...again.read()!, place: place(4), moved: true }, columns);
    expect(restarted.serialize()).toEqual(entry('k', { '': { table, place: storedPlace(4) } }));
  });

  it('sends nothing for a change of a native table\'s view, which is stored apart', () => {
    const onChange = vi.fn();
    const sites = mount(null, onChange);
    sites.site('k', 'records').write(view({ view: hidden }), null);
    expect(onChange).not.toHaveBeenCalled();
    expect(sites.serialize()).toBeUndefined();
  });

  it('keeps a new row order without anything to store', () => {
    const onChange = vi.fn();
    const sites = mount(null, onChange);
    const site = sites.site('k', 'records');
    site.write(moved(2), null);
    sites.serialize();
    onChange.mockClear();

    const order = ['row-0', 'row-1', 'row-2'];
    site.write(view({ place: { ...place(2), order }, moved: true }), null);
    expect(site.read()!.place!.order).toEqual(order);
    expect(onChange).not.toHaveBeenCalled();
    expect(sites.serialize()).toBeUndefined();
  });

  it('stays back when a newer stored entry holds the same place', () => {
    const sites = mount();
    const site = sites.site('k', 'records');
    sites.seed(entry('k', { records: { place: storedPlace(7) } }));
    site.back();
    expect(sites.seed(entry('k', { records: { query: 'q', place: storedPlace(7) } }))).toBe(true);
    expect(site.returning()).toBe(false);
    sites.seed(entry('k', { records: { place: storedPlace(8) } }));
    expect(site.returning()).toBe(true);
  });
});

describe('a diff list\'s state', () => {
  const line = { id: 'a1b2..c3d4', side: 'new' as const, n: 4, section: 0, offset: 8 };
  const diff = { wrap: true as const, folds: [['src/a.ts', 0] as const] };

  it('28: carries wrap, folds and the line through reads, writes and what is stored', () => {
    const at = { ...place(2), line };
    const stored = entry('k', { '': { diff, place: { ...storedPlace(2), line } } });
    const panel = mount(stored);
    const site = panel.site('k', '');
    expect(site.read()).toMatchObject({ diff, place: at });

    // Another line at the same offset is another place.
    site.write({ ...site.read()!, place: { ...at, line: { ...line, n: 5 } } }, null);
    expect(panel.serialize()).toEqual(entry('k', {
      '': { diff, place: { ...storedPlace(2), line: { ...line, n: 5 } } },
    }));
    const { diff: _diff, ...plain } = site.read()!;
    site.write(plain, null);
    expect(site.read()!.diff).toBeUndefined();
    expect(mount(stored).site('k', '').read()!.diff).toBeUndefined();
  });
});

describe('a place the user did not make', () => {
  it('never_replaces_one_the_user_did', () => {
    const onChange = vi.fn();
    const sites = mount(null, onChange);
    const site = sites.site('k', 'records');
    site.write(moved(8), null);
    site.write(view({ place: place(2) }), null);
    expect(site.read()).toMatchObject({ place: place(8), moved: true });
    expect(onChange).toHaveBeenCalledTimes(1);
    // Its own layout is written all the same.
    site.write(view({ query: 'bug', place: place(2) }), null);
    expect(site.read()).toMatchObject({ query: 'bug', place: place(8), moved: true });
    expect(sites.serialize()).toEqual(entry('k', { records: { query: 'bug', place: storedPlace(8) } }));
  });
});
