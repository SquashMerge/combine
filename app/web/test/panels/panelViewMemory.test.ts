import { beforeEach, describe, expect, it, vi } from 'vitest';
import type { HostId } from '../../src/model/ids';
import { type RowPlace, type SiteView, emptySite } from '../../src/model/panelView';
import { PanelSites, forgetPanelView, keepPanelViews } from '../../src/panels/panelViewMemory';

const HOST = 'host-a' as HostId;

const place = (index: number): RowPlace => ({ key: `row-${index}`, index, offset: 0, left: 0 });
const view = (parts: Partial<SiteView>): SiteView => ({ ...emptySite(), ...parts });
const moved = (index: number): SiteView => view({ place: place(index), moved: true });
const storedPlace = (index: number) => ({ key: `row-${index}`, index, offset: 0, left: 0 });
const entry = (kind: string, sites: Record<string, unknown>) => ({ version: 1, kind, sites });

const mount = (stored?: unknown, onChange: () => void = () => undefined): PanelSites =>
  new PanelSites(HOST, '/work', 'p', onChange, stored);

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
});
