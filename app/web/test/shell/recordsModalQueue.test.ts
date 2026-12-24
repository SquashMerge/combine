import { describe, expect, it } from 'vitest';
import type { DecimalU64 } from '../../src/model/ids';
import type { PanelList, PanelSummary } from '../../src/model/panels';
import type { LayoutTab } from '../../src/model/layout';
import {
  type FirstSeen, emptyClosedWithTab, noteFirstSeen, noteLayoutTabs, recordsModalQueue,
} from '../../src/shell/recordsModalQueue';

function panel(id: string, overrides: Partial<PanelSummary> = {}): PanelSummary {
  return {
    id,
    title: null,
    renderer: 'records',
    revision: '1' as DecimalU64,
    state: 'validated',
    error: null,
    createdBy: { type: 'agent', slot: null },
    lifetime: 'scratch',
    plugin: null,
    ...overrides,
  };
}

function list(...panels: PanelSummary[]): PanelList {
  return { space: '/work', panels, closedPanels: [], skipped: [], error: null };
}

const none = new Set<string>();
const ids = (queue: PanelSummary[]) => queue.map((p) => p.id);

describe('recordsModalQueue', () => {
  it('lists only scratch, plugin-less records panels that are neither removed nor in the layout', () => {
    const queue = recordsModalQueue(
      list(
        panel('a'),
        panel('persistent', { lifetime: 'persistent' }),
        panel('doc', { renderer: 'markdown' }),
        panel('plugin', {
          plugin: { reference: 'x@1/y', kind: null, refresh: null, manifestHash: null, announcement: null },
        }),
        panel('gone', { state: 'removed' }),
        panel('placed'),
        panel('missing-field', { plugin: undefined }),
      ),
      new Set(['placed']),
      new Map(),
    );
    expect(ids(queue)).toEqual(['a', 'missing-field']);
  });

  it('orders newest first-seen first, ties by ID', () => {
    const seen: FirstSeen = new Map([
      ['a', 10],
      ['b', 30],
      ['c', 20],
      ['d', 30],
    ]);
    expect(ids(recordsModalQueue(list(panel('a'), panel('d'), panel('c'), panel('b')), none, seen))).toEqual([
      'b',
      'd',
      'c',
      'a',
    ]);
  });

  it('is empty before the list arrives', () => {
    expect(recordsModalQueue(null, none, new Map())).toEqual([]);
  });
});

describe('noteFirstSeen', () => {
  it('stamps a panel once and forgets one that stops waiting', () => {
    const seen: FirstSeen = new Map();
    noteFirstSeen(seen, list(panel('a')), none, 100);
    noteFirstSeen(seen, list(panel('a'), panel('b')), none, 200);
    expect([...seen]).toEqual([
      ['a', 100],
      ['b', 200],
    ]);
    noteFirstSeen(seen, list(panel('b')), none, 300);
    expect([...seen.keys()]).toEqual(['b']);
  });

  it('keeps what it has while the list is not received', () => {
    const seen: FirstSeen = new Map([['a', 1]]);
    noteFirstSeen(seen, null, none, 5);
    expect([...seen]).toEqual([['a', 1]]);
  });
});

describe('noteLayoutTabs', () => {
  const tab = (id: string, ...panels: string[]): LayoutTab => ({
    id, name: null, root: { type: 'tile', id: `tile-${id}`, panels, active: panels[0] ?? null },
  });

  it('keeps the panels of a closed tab out of the modal until a tile holds them again', () => {
    const memory = emptyClosedWithTab();
    expect([...noteLayoutTabs(memory, [tab('main', 'a'), tab('lt-1', 'b', 'c')], null)].sort()).toEqual(['a', 'b', 'c']);
    expect([...noteLayoutTabs(memory, [tab('main', 'a', 'c')], null)].sort()).toEqual(['a', 'b', 'c']);
    expect([...memory.closed]).toEqual(['b']);
    expect([...noteLayoutTabs(memory, [tab('main', 'b')], null)].sort()).toEqual(['b']);
    expect([...noteLayoutTabs(memory, [tab('main')], null)]).toEqual([]);
  });

  it('forgets a closed tab\'s panel once the list no longer has it', () => {
    const memory = emptyClosedWithTab();
    noteLayoutTabs(memory, [tab('main'), tab('lt-1', 'b')], list(panel('b')));
    expect([...noteLayoutTabs(memory, [tab('main')], list(panel('b')))]).toEqual(['b']);
    expect([...noteLayoutTabs(memory, [tab('main')], null)]).toEqual(['b']);
    expect([...noteLayoutTabs(memory, [tab('main')], list())]).toEqual([]);
    expect([...noteLayoutTabs(memory, [tab('main')], list(panel('b')))]).toEqual([]);
  });

  it('a panel taken out of a tab that stays is the modal\'s again', () => {
    const memory = emptyClosedWithTab();
    noteLayoutTabs(memory, [tab('main', 'a')], null);
    expect([...noteLayoutTabs(memory, [tab('main')], null)]).toEqual([]);
  });
});
