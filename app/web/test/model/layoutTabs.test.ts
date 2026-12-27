import { describe, expect, it } from 'vitest';
import { type ClientSpaceState, emptySpaceState } from '../../src/model/clientState';
import { dictWith, emptyDict } from '../../src/model/dict';
import type { LayoutNode, LayoutTab } from '../../src/model/layout';
import {
  cleanTabName,
  clipTabName,
  closingLoses,
  focusedTileOf,
  layoutTabLabel,
  panelHolder,
  panelsInSight,
  resolveShownTab,
  settleShownTab,
  withFocusedTile,
  withShownTab,
} from '../../src/model/layoutTabs';

const tile = (id: string, panels: string[] = []): LayoutNode => ({ type: 'tile', id, panels, active: panels[0] ?? null });
const split = (a: LayoutNode, b: LayoutNode): LayoutNode => ({ type: 'split', dir: 'h', ratio: 0.5, a, b });
const tab = (id: string, root: LayoutNode, name: string | null = null): LayoutTab => ({ id, name, root });

const PIN = '.terminal/core-a/term-1';
const MAIN = tab('main', split(tile('t1', ['p1', PIN]), tile('t2')));
const REVIEW = tab('lt-1', split(tile('r1', ['p2']), tile('r2', [PIN])), 'Review');
const NOTES = tab('lt-2', tile('n1'));
const TABS = [MAIN, REVIEW, NOTES];
const ids = (tabs: LayoutTab[]) => tabs.map((t) => t.id);

const state = (over: Partial<ClientSpaceState> = {}): ClientSpaceState => ({ ...emptySpaceState('/work'), ...over });
const focusOf = (entries: Record<string, string>) =>
  Object.entries(entries).reduce((dict, [key, value]) => dictWith(dict, key, value), emptyDict<string>());

describe('resolveShownTab', () => {
  it('shows the stored tab, over the one shown last', () => {
    expect(resolveShownTab(TABS, 'lt-2', { id: 'lt-1', order: ids(TABS) }).id).toBe('lt-2');
  });

  it('shows the first tab when none is stored, or the stored one is gone at start', () => {
    expect(resolveShownTab(TABS, undefined, null).id).toBe('main');
    expect(resolveShownTab(TABS, 'lt-9', null).id).toBe('main');
  });

  it('keeps the tab shown last when another window adds a tab and moves it first in one change', () => {
    const added = tab('lt-3', tile('a1'));
    expect(resolveShownTab([added, MAIN], undefined, { id: 'main', order: ['main'] }).id).toBe('main');
  });

  it('goes to the next surviving tab in the old order, else the previous one', () => {
    const last = { id: 'lt-1', order: ids(TABS) };
    expect(resolveShownTab([NOTES, MAIN], 'lt-1', last).id).toBe('lt-2');
    expect(resolveShownTab([MAIN], 'lt-1', last).id).toBe('main');
    expect(resolveShownTab([MAIN, REVIEW], 'lt-2', { id: 'lt-2', order: ids(TABS) }).id).toBe('lt-1');
  });
});

describe('layout tab focus', () => {
  it('reads the stored tile the tab holds, else its first', () => {
    expect(focusedTileOf(state({ focusedTile: 't2' }), MAIN)).toBe('t2');
    expect(focusedTileOf(state({ focusedTile: 't2', tabFocus: focusOf({ 'lt-1': 'r2' }) }), REVIEW)).toBe('r2');
    expect(focusedTileOf(state({ tabFocus: focusOf({ 'lt-1': 'gone' }) }), REVIEW)).toBe('r1');
    expect(focusedTileOf(undefined, REVIEW)).toBe('r1');
  });

  it('writes a hidden tab\'s focus to tabFocus only, and any other tile to focusedTile', () => {
    const before = state({ focusedTile: 't1' });
    const hidden = withFocusedTile(before, TABS, 'main', 'r2', PIN);
    expect(hidden.focusedTile).toBe('t1');
    expect(hidden.tabFocus).toEqual({ 'lt-1': 'r2' });
    expect(hidden.activeTabs).toEqual({ r2: PIN });
    const shown = withFocusedTile(before, TABS, 'main', 't2');
    expect(shown.focusedTile).toBe('t2');
    expect(shown.tabFocus).toBeUndefined();
    expect(withFocusedTile(before, TABS, 'main', 't-new').focusedTile).toBe('t-new');
  });

  it('gives the same object when nothing changes', () => {
    const before = state({ focusedTile: 't1', activeTabs: focusOf({ t1: 'p1' }), tabFocus: focusOf({ 'lt-1': 'r2' }) });
    expect(withFocusedTile(before, TABS, 'main', 't1', 'p1')).toBe(before);
    expect(withFocusedTile(before, TABS, 'main', 'r2')).toBe(before);
  });

  it('moves the focus over on a switch, and drops the entries of tabs that are gone', () => {
    const before = state({ shownTab: 'main', focusedTile: 't2', tabFocus: focusOf({ 'lt-1': 'r2', gone: 'x' }) });
    const review = withShownTab(before, TABS, 'lt-1');
    expect(review).toMatchObject({ shownTab: 'lt-1', focusedTile: 'r2' });
    expect(review.tabFocus).toEqual({ main: 't2' });
    const back = withShownTab(review, TABS, 'main');
    expect(back).toMatchObject({ shownTab: 'main', focusedTile: 't2' });
    expect(back.tabFocus).toEqual({ 'lt-1': 'r2' });
  });

  it('stores the shown tab with two tabs, and neither field with one', () => {
    const settled = settleShownTab(state({ focusedTile: 't2' }), TABS, 'main');
    expect(settled).toMatchObject({ shownTab: 'main', focusedTile: 't2' });
    expect(settleShownTab(settled, TABS, 'main')).toBe(settled);
    const single = settleShownTab(state({ shownTab: 'lt-1', focusedTile: 'r1', tabFocus: focusOf({ main: 't2' }) }), [MAIN], 'main');
    expect(single).toEqual(state({ focusedTile: 't2' }));
    const untouched = state({ focusedTile: 't1' });
    expect(settleShownTab(untouched, [MAIN], 'main')).toBe(untouched);
  });

  it('pins a tile of a hidden tab as that tab\'s focus and active panel tab', () => {
    const before = state({ shownTab: 'lt-1', focusedTile: 'r1' });
    const after = withFocusedTile(before, TABS, 'lt-1', 't2', PIN);
    expect(after).toMatchObject({ shownTab: 'lt-1', focusedTile: 'r1', tabFocus: { main: 't2' }, activeTabs: { t2: PIN } });
  });
});

describe('panelHolder', () => {
  it('finds a terminal only in the tab asked about', () => {
    expect(panelHolder(TABS, 'lt-1', PIN)).toBe('r2');
    expect(panelHolder(TABS, 'main', PIN)).toBe('t1');
    expect(panelHolder(TABS, 'lt-2', PIN)).toBeNull();
  });

  it('finds a data panel in the tab asked about, else in any', () => {
    expect(panelHolder(TABS, 'main', 'p2')).toBe('r1');
    expect(panelHolder(TABS, 'gone', 'p1')).toBe('t1');
    expect(panelHolder(TABS, 'main', 'p9')).toBeNull();
  });
});

describe('layoutTabLabel', () => {
  it('is the name, else the tab\'s place', () => {
    expect(layoutTabLabel(REVIEW, 1)).toBe('Review');
    expect(layoutTabLabel(NOTES, 2)).toBe('Tab 3');
  });
});

describe('tab names and what closing loses', () => {
  it('clips a name to 64 bytes without splitting a character', () => {
    expect(clipTabName('a'.repeat(70))).toBe('a'.repeat(64));
    expect(clipTabName(`${'a'.repeat(63)}é`)).toBe('a'.repeat(63));
    expect(clipTabName(`${'a'.repeat(62)}é`)).toBe(`${'a'.repeat(62)}é`);
  });

  it('cleans control characters and space, and gives null for nothing', () => {
    expect(cleanTabName(' Re\u0007view ')).toBe('Review');
    expect(cleanTabName('  \n ')).toBeNull();
  });

  it('the tracker tab is no terminal', () => {
    expect(closingLoses(['.web', '.tracker', 'a'])).toEqual({ panels: 1, terminals: 0 });
    expect(closingLoses(['.tracker'])).toEqual({ panels: 0, terminals: 0 });
    expect(closingLoses(['.tracker', '.active-terminal', 'a'])).toEqual({ panels: 1, terminals: 0 });
    const tabs = [tab('main', tile('t1', ['.tracker'])), tab('two', tile('t2', ['.tracker'])), tab('three', tile('t3'))];
    expect([panelHolder(tabs, 'main', '.tracker'), panelHolder(tabs, 'two', '.tracker'), panelHolder(tabs, 'three', '.tracker')])
      .toEqual(['t1', 't2', null]);
  });

  it('counts data panels and pinned terminals, not the follow-active one', () => {
    expect(closingLoses(['.active-terminal'])).toEqual({ panels: 0, terminals: 0 });
    expect(closingLoses(['a', 'b', '.terminal/core/t1', '.active-terminal'])).toEqual({ panels: 2, terminals: 1 });
  });
});

describe('panelsInSight', () => {
  const tile = (id: string, panels: string[], active: string | null) => ({ type: 'tile' as const, id, panels, active });
  const one = (root: LayoutTab['root']): LayoutTab => ({ id: 'main', name: null, root });

  it('takes the shown panel of each tile: the chosen one, else the active one, else the first', () => {
    const root = {
      type: 'split' as const, dir: 'h' as const, ratio: 0.5, a: tile('t1', ['a', 'b'], 'a'),
      b: { type: 'split' as const, dir: 'v' as const, ratio: 0.5, a: tile('t2', ['c', 'd'], 'd'), b: tile('t3', ['e', 'f'], null) },
    };
    expect(panelsInSight(one(root), {})).toEqual(['a', 'd', 'e']);
    expect(panelsInSight(one(root), { t1: 'b' })).toEqual(['b', 'd', 'e']);
  });

  it('leaves out terminals, the built-in tabs and empty tiles', () => {
    for (const panel of ['.active-terminal', '.web', '.tracker']) expect(panelsInSight(one(tile('t1', [panel, 'a'], panel)), {})).toEqual([]);
    expect(panelsInSight(one(tile('t1', [], null)), {})).toEqual([]);
  });
});
