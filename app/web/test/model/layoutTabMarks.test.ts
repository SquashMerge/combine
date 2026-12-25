import { describe, expect, it } from 'vitest';
import type { LayoutTab } from '../../src/model/layout';
import { NO_TAB_MARKS, markedTabs, nextTabMarks, withoutTabMarks } from '../../src/model/layoutTabMarks';
import type { CreatedBy, PanelList } from '../../src/model/panels';

const tab = (id: string, ...panels: string[]): LayoutTab => ({
  id,
  name: null,
  root: { type: 'tile', id: `tile-${id}`, panels, active: panels[0] ?? null },
});

const listOf = (by: Record<string, CreatedBy['type']>): PanelList => ({
  space: '/p',
  panels: Object.entries(by).map(([id, type]) => ({
    id, title: id, renderer: 'markdown', revision: '1' as never, state: 'validated', error: null,
    createdBy: type === 'agent' ? { type, slot: null } : { type }, lifetime: 'persistent',
  })),
  closedPanels: [],
  skipped: [],
  error: null,
});

const AGENT = listOf({ a: 'agent', b: 'agent' });
const none = new Set<string>();
const first = (tabs: LayoutTab[]) => nextTabMarks(NO_TAB_MARKS, tabs, 1, 'main', none);
const marks = (arrivals: ReturnType<typeof first>, list: PanelList | null = AGENT) => [...markedTabs(arrivals, list)];

describe('layout tab marks', () => {
  it('a first load or a reconnect marks nothing', () => {
    const loaded = first([tab('main'), tab('two', 'a')]);
    expect(marks(loaded)).toEqual([]);
    const reconnected = nextTabMarks(loaded, [tab('main'), tab('two', 'a', 'b')], 2, 'main', none);
    expect(marks(reconnected)).toEqual([]);
  });

  it('marks a hidden tab that gains an agent panel, not the shown one', () => {
    const before = first([tab('main'), tab('two')]);
    expect(marks(nextTabMarks(before, [tab('main'), tab('two', 'a')], 1, 'main', none))).toEqual(['two']);
    expect(marks(nextTabMarks(before, [tab('main', 'a'), tab('two')], 1, 'main', none))).toEqual([]);
  });

  it('marks only panels an agent made, once the list names them', () => {
    const before = first([tab('main'), tab('two')]);
    const after = nextTabMarks(before, [tab('main'), tab('two', 'a')], 1, 'main', none);
    expect(marks(after, null)).toEqual([]);
    expect(marks(after, listOf({ a: 'user' }))).toEqual([]);
    expect(marks(after)).toEqual(['two']);
  });

  it('marks neither a panel a tab already held nor one this window placed, nor a terminal', () => {
    const before = first([tab('main', 'a'), tab('two')]);
    expect(marks(nextTabMarks(before, [tab('main'), tab('two', 'a')], 1, 'main', none))).toEqual([]);
    expect(marks(nextTabMarks(before, [tab('main', 'a'), tab('two', 'b')], 1, 'main', new Set(['b'])))).toEqual([]);
    const terminal = nextTabMarks(before, [tab('main', 'a'), tab('two', '.active-terminal')], 1, 'main', none);
    expect(terminal.arrived.size).toBe(0);
    const tracker = nextTabMarks(before, [tab('main', 'a'), tab('two', '.tracker')], 1, 'main', none);
    expect(tracker.arrived.size).toBe(0);
  });

  it('keeps a mark until the tab is shown or the panel leaves it', () => {
    const marked = nextTabMarks(first([tab('main'), tab('two')]), [tab('main'), tab('two', 'a')], 1, 'main', none);
    expect(marks(nextTabMarks(marked, [tab('main'), tab('two', 'a')], 1, 'main', none))).toEqual(['two']);
    expect(marks(nextTabMarks(marked, [tab('main'), tab('two', 'a')], 2, 'main', none))).toEqual(['two']);
    expect(marks(nextTabMarks(marked, [tab('main'), tab('two', 'a')], 1, 'two', none))).toEqual([]);
    expect(marks(nextTabMarks(marked, [tab('main', 'a'), tab('two')], 1, 'main', none))).toEqual([]);
    expect(marks(withoutTabMarks(marked, 'two'))).toEqual([]);
    expect(withoutTabMarks(marked, 'main')).toBe(marked);
  });
});
