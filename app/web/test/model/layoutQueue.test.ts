import { describe, expect, it } from 'vitest';
import type { DecimalU64 } from '../../src/model/ids';
import type { LayoutNode, LayoutOp, LayoutSnapshot, LayoutTab } from '../../src/model/layout';
import { loadLayoutEventFixture, oneTab } from '../support/memoryLayoutPort';
import { LayoutQueue, STALE_NOTICE, TABS_CHANGED, TAB_CHANGED } from '../../src/model/layoutQueue';

function snap(revision: string, tiles: string[] = ['t1', 't2']): LayoutSnapshot {
  const [first = 't1', ...rest] = tiles;
  let root: LayoutNode = { type: 'tile', id: first, panels: [], active: null };
  for (const id of rest) {
    root = {
      type: 'split',
      dir: 'h',
      ratio: 0.5,
      a: root,
      b: { type: 'tile', id, panels: [], active: null },
    };
  }
  return {
    space: '/work',
    layoutRevision: revision as DecimalU64,
    tabs: oneTab(root),
    readOnly: false,
    error: null,
    dropped: null,
  };
}

/** One layout tab of tiles side by side, each with its panels. */
function holding(revision: string, tiles: Record<string, string[]>): LayoutSnapshot {
  const [first, ...rest] = Object.entries(tiles).map(
    ([id, panels]): LayoutNode => ({ type: 'tile', id, panels, active: panels[0] ?? null }),
  );
  if (first === undefined) throw new Error('no tiles');
  const root = rest.reduce((a, b): LayoutNode => ({ type: 'split', dir: 'h', ratio: 0.5, a, b }), first);
  return { ...snap(revision), tabs: oneTab(root) };
}

const rid = (n: number) => String(n) as DecimalU64;
/** Valid opaque tile IDs that name properties every plain object inherits. */
const INHERITED = ['__proto__', 'constructor', 'toString', 'hasOwnProperty'];
const setActive = (tile: string): LayoutOp[] => [{ op: 'set_active', tile, panel: 'p' }];
const flush = () => new Promise<void>((resolve) => setTimeout(resolve, 0));

function setup(newTileId?: () => string) {
  const sent: { base: string; ops: LayoutOp[]; request: DecimalU64 }[] = [];
  const notices: string[] = [];
  let next = 1;
  const queue = new LayoutQueue({
    send: (base, ops) => {
      const request = rid(next++);
      sent.push({ base, ops, request });
      return Promise.resolve(request);
    },
    onNotice: (message) => notices.push(message),
    ...(newTileId === undefined ? {} : { newTileId }),
  });
  return { queue, sent, notices };
}

describe('LayoutQueue', () => {
  it('one mutation in flight per space', async () => {
    const { queue, sent } = setup();
    queue.onSnapshot(null, snap('5'));
    queue.enqueue(setActive('t1'));
    queue.enqueue(setActive('t2'));
    await flush();
    expect(sent.map((s) => s.base)).toEqual(['5']);
    queue.onSnapshot(rid(1), snap('6'));
    await flush();
    expect(sent.map((s) => s.base)).toEqual(['5', '6']);
    expect(sent[1]?.ops).toEqual(setActive('t2'));
  });

  it('holds intents until a snapshot is held', async () => {
    const { queue, sent } = setup();
    queue.enqueue(setActive('t1'));
    await flush();
    expect(sent).toEqual([]);
    queue.onSnapshot(rid(99), snap('3'));
    await flush();
    expect(sent.map((s) => s.base)).toEqual(['3']);
  });

  it('uses a reply that arrives before the send resolves', async () => {
    const { queue, sent } = setup();
    queue.onSnapshot(null, snap('5'));
    queue.enqueue(setActive('t1'));
    queue.enqueue(setActive('t2'));
    queue.onSnapshot(rid(1), snap('6'));
    await flush();
    expect(sent.map((s) => s.base)).toEqual(['5', '6']);
  });

  it('forgets replies for other requests once the send resolves', async () => {
    const { queue } = setup();
    queue.onSnapshot(null, snap('5'));
    queue.enqueue(setActive('t1'));
    // Replies to the watch, and to nothing this queue sent, arrive while the ID is unknown.
    queue.onSnapshot(rid(40), snap('5'));
    queue.onError(rid(41), 'invalid_request', 'not ours');
    const early = (queue as unknown as { early: Map<DecimalU64, unknown> }).early;
    expect(early.size).toBe(2);
    await flush();
    expect(early.size).toBe(0);
  });

  it('stale after newer push resends immediately', async () => {
    const { queue, sent, notices } = setup();
    queue.onSnapshot(null, snap('5'));
    queue.enqueue(setActive('t1'));
    await flush();
    queue.onSnapshot(null, snap('6'));
    queue.onError(rid(1), 'stale_layout', 'stale');
    await flush();
    expect(sent.map((s) => s.base)).toEqual(['5', '6']);
    expect(notices).toEqual([]);
  });

  it('stale before newer push waits then resends', async () => {
    const { queue, sent, notices } = setup();
    queue.onSnapshot(null, snap('5'));
    queue.enqueue(setActive('t1'));
    await flush();
    queue.onError(rid(1), 'stale_layout', 'stale');
    await flush();
    expect(sent).toHaveLength(1);
    queue.onSnapshot(null, snap('5'));
    await flush();
    expect(sent).toHaveLength(1);
    queue.onSnapshot(null, snap('6'));
    await flush();
    expect(sent.map((s) => s.base)).toEqual(['5', '6']);
    expect(notices).toEqual([]);
  });

  it('second stale drops intent with notice', async () => {
    const { queue, sent, notices } = setup();
    queue.onSnapshot(null, snap('5'));
    queue.enqueue(setActive('t1'));
    queue.enqueue(setActive('t2'));
    await flush();
    queue.onSnapshot(null, snap('6'));
    queue.onError(rid(1), 'stale_layout', 'stale');
    await flush();
    queue.onSnapshot(null, snap('7'));
    queue.onError(rid(2), 'stale_layout', 'stale');
    await flush();
    expect(notices).toEqual([STALE_NOTICE]);
    expect(sent.map((s) => s.ops[0])).toEqual([...setActive('t1'), ...setActive('t1'), ...setActive('t2')]);
    expect(sent.map((s) => s.base)).toEqual(['5', '6', '7']);
  });

  it('drops a stale intent whose tile is gone', async () => {
    const { queue, sent, notices } = setup();
    queue.onSnapshot(null, snap('5'));
    queue.enqueue(setActive('t2'));
    await flush();
    queue.onSnapshot(null, snap('6', ['t1']));
    queue.onError(rid(1), 'stale_layout', 'stale');
    await flush();
    expect(sent).toHaveLength(1);
    expect(notices).toEqual([STALE_NOTICE]);
  });

  it('invalid_request drops intent', async () => {
    const { queue, sent, notices } = setup();
    queue.onSnapshot(null, snap('5'));
    queue.enqueue(setActive('t1'));
    queue.enqueue(setActive('t2'));
    await flush();
    queue.onError(rid(1), 'invalid_request', 'no such tile');
    await flush();
    expect(notices).toEqual(['no such tile']);
    expect(sent.map((s) => s.ops[0])).toEqual([...setActive('t1'), ...setActive('t2')]);
  });

  it('sends set_ratio over the leaves of a split, and runs onRefused when it is refused', async () => {
    const { queue, sent, notices } = setup();
    let refused = 0;
    queue.onSnapshot(null, snap('5'));
    queue.setRatio(['t1', 't2'], 0.3, () => (refused += 1));
    await flush();
    expect(sent.map((s) => s.ops)).toEqual([[{ op: 'set_ratio', leaves: ['t1', 't2'], ratio: 0.3 }]]);
    queue.onError(rid(1), 'invalid_request', 'no such split');
    expect(notices).toEqual(['no such split']);
    expect(refused).toBe(1);
  });

  it('drops a set_ratio whose tiles are gone', async () => {
    const { queue, sent, notices } = setup();
    queue.onSnapshot(null, snap('5'));
    queue.setRatio(['t1', 'gone'], 0.3);
    await flush();
    expect(sent).toEqual([]);
    expect(notices).toEqual([STALE_NOTICE]);
  });

  it('disconnect clears queue', async () => {
    const { queue, sent } = setup();
    queue.onSnapshot(null, snap('5'));
    queue.enqueue(setActive('t1'));
    queue.enqueue(setActive('t2'));
    await flush();
    queue.onDisconnected();
    queue.onSnapshot(rid(1), snap('6'));
    await flush();
    expect(sent).toHaveLength(1);
  });

  it('drops the queue and says why when a send is refused', async () => {
    const notices: string[] = [];
    const queue = new LayoutQueue({
      send: () => Promise.reject('not connected'),
      onNotice: (message) => notices.push(message),
    });
    queue.onSnapshot(null, snap('5'));
    queue.enqueue(setActive('t1'));
    await flush();
    expect(notices).toEqual(['not connected']);
  });

  it('builds split and close ops with an injectable new tile id', async () => {
    const { queue, sent } = setup(() => 't-new');
    queue.onSnapshot(null, snap('5'));
    queue.split('t1', 'v');
    await flush();
    queue.onSnapshot(rid(1), snap('6'));
    queue.close('t2');
    await flush();
    expect(sent.map((s) => s.ops)).toEqual([
      [{ op: 'split_tile', tile: 't1', dir: 'v', newTile: 't-new', ratio: 0.5, panel: null }],
      [{ op: 'close_tile', tile: 't2' }],
    ]);
  });

  it('split returns the ID of the tile it creates', async () => {
    const { queue, sent } = setup(() => 't-new');
    queue.onSnapshot(null, snap('5'));
    expect(queue.split('t1', 'h')).toBe('t-new');
    await flush();
    const op = sent[0]?.ops[0];
    expect(op?.op === 'split_tile' && op.newTile).toBe('t-new');
  });

  it('defaults the new tile id to t- plus a uuid', async () => {
    const { queue, sent } = setup();
    queue.onSnapshot(null, snap('5'));
    queue.split('t1', 'h');
    await flush();
    const op = sent[0]?.ops[0];
    expect(op?.op === 'split_tile' && op.newTile).toMatch(/^t-[0-9a-f-]{36}$/);
  });

  it('does not send a later intent while an earlier one waits after a stale reply', async () => {
    const { queue, sent } = setup();
    queue.onSnapshot(null, snap('5'));
    queue.enqueue(setActive('t1'));
    await flush();
    queue.onError(rid(1), 'stale_layout', 'stale');
    queue.enqueue(setActive('t2'));
    await flush();
    expect(sent).toHaveLength(1);
    queue.onSnapshot(null, snap('6'));
    await flush();
    expect(sent.map((s) => [s.base, s.ops[0]])).toEqual([
      ['5', setActive('t1')[0]],
      ['6', setActive('t1')[0]],
    ]);
    queue.onSnapshot(rid(2), snap('7'));
    await flush();
    expect(sent.map((s) => [s.base, s.ops[0]])).toEqual([
      ['5', setActive('t1')[0]],
      ['6', setActive('t1')[0]],
      ['7', setActive('t2')[0]],
    ]);
  });

  it('a reply for another request does not release the flight', async () => {
    const { queue, sent } = setup();
    queue.onSnapshot(null, snap('5'));
    queue.enqueue(setActive('t1'));
    queue.enqueue(setActive('t2'));
    await flush();
    queue.onSnapshot(rid(40), snap('6'));
    queue.onError(rid(41), 'invalid_request', 'other');
    await flush();
    expect(sent).toHaveLength(1);
    queue.onSnapshot(rid(1), snap('7'));
    await flush();
    expect(sent).toHaveLength(2);
  });

  it('still sends a later intent after a send was rejected', async () => {
    const bases: string[] = [];
    let fail = true;
    const queue = new LayoutQueue({
      send: (base) => {
        bases.push(base);
        return fail ? Promise.reject(new Error('not connected')) : Promise.resolve(rid(1));
      },
      onNotice: () => undefined,
    });
    queue.onSnapshot(null, snap('5'));
    queue.enqueue(setActive('t1'));
    await flush();
    fail = false;
    queue.enqueue(setActive('t2'));
    await flush();
    expect(bases).toEqual(['5', '5']);
  });

  it('builds the op shapes of the shared ops fixture', async () => {
    const [, , , split, close] = loadLayoutEventFixture().ops;
    const { queue, sent } = setup(() => 't3');
    queue.onSnapshot(null, snap('5', ['t1', 't2', 't3']));
    queue.split('t1', 'v', 'p1');
    await flush();
    queue.onSnapshot(rid(1), snap('6', ['t1', 't2', 't3']));
    queue.close('t3');
    await flush();
    expect(sent[0]?.ops[0]).toEqual(split);
    expect(sent[1]?.ops[0]).toEqual(close);
  });

  it('builds the add_panel and remove_panel ops', async () => {
    const { queue, sent } = setup();
    queue.onSnapshot(null, snap('5'));
    queue.addPanelTo('notes', 't2');
    await flush();
    queue.onSnapshot(rid(1), snap('6'));
    queue.removePanel('notes', 't2');
    await flush();
    expect(sent.map((s) => s.ops)).toEqual([
      [{ op: 'add_panel', panel: 'notes', tile: 't2' }],
      [{ op: 'remove_panel', panel: 'notes', tile: 't2' }],
    ]);
  });

  it('open_beside_sends_split_and_add_in_one_batch', async () => {
    const { queue, sent } = setup(() => 't-new');
    queue.onSnapshot(null, snap('5'));
    queue.openBeside('t1', '.terminal/core/term-2');
    await flush();
    expect(sent).toEqual([
      {
        base: '5',
        request: rid(1),
        ops: [
          { op: 'split_tile', tile: 't1', dir: 'h', newTile: 't-new', ratio: 0.5, panel: null },
          { op: 'add_panel', panel: '.terminal/core/term-2', tile: 't-new' },
        ],
      },
    ]);
  });

  it('open_beside_is_dropped_whole_when_the_tile_is_gone', async () => {
    const { queue, sent, notices } = setup(() => 't-new');
    queue.onSnapshot(null, snap('5'));
    queue.openBeside('t9', 'p');
    await flush();
    expect(sent).toEqual([]);
    expect(notices).toEqual([STALE_NOTICE]);
  });

  it('replace_panel_sends_add_then_remove', async () => {
    const { queue, sent } = setup();
    queue.onSnapshot(null, withPanels('5', ['old']));
    queue.replacePanel('old', 'new', 't2');
    await flush();
    expect(sent.map((s) => s.ops)).toEqual([
      [
        { op: 'add_panel', panel: 'new', tile: 't2' },
        { op: 'remove_panel', panel: 'old', tile: 't2' },
      ],
    ]);
  });

  /** Tiles `t1` and `t2`, with `panels` in `t2` (`t1` empty), at `revision`. */
  function withPanels(revision: string, t2: string[], tiles: string[] = ['t1', 't2']): LayoutSnapshot {
    const base = snap(revision, tiles);
    const fill = (node: LayoutNode): LayoutNode =>
      node.type === 'tile'
        ? node.id === 't2'
          ? { ...node, panels: t2, active: t2[0] ?? null }
          : node
        : { ...node, a: fill(node.a), b: fill(node.b) };
    return { ...base, tabs: oneTab(fill(base.tabs[0]!.root)) };
  }

  it('replace_panel_is_not_sent_once_the_tile_no_longer_holds_the_old_pin', async () => {
    const { queue, sent, notices } = setup();
    queue.onSnapshot(null, withPanels('5', ['other']));
    queue.replacePanel('old', 'new', 't2');
    await flush();
    expect(sent).toEqual([]);
    expect(notices).toEqual([STALE_NOTICE]);
  });

  it('a_stale_re_pin_is_not_retried_after_another_client_moved_the_old_pin_and_closed_its_tile', async () => {
    const { queue, sent, notices } = setup();
    queue.onSnapshot(null, withPanels('5', ['old']));
    queue.replacePanel('old', 'new', 't2');
    await flush();
    expect(sent).toHaveLength(1);
    // Revision 6: another client moved `old` into t1 and closed t2.
    const moved: LayoutSnapshot = {
      ...snap('6', ['t1']),
      tabs: oneTab({ type: 'tile', id: 't1', panels: ['old'], active: 'old' }),
    };
    queue.onSnapshot(null, moved);
    queue.onError(rid(1), 'stale_layout', 'stale');
    await flush();
    expect(sent).toHaveLength(1);
    expect(notices).toEqual([STALE_NOTICE]);
  });

  it('a_stale_re_pin_is_not_retried_after_the_old_pin_moved_out_of_a_tile_that_remains', async () => {
    const { queue, sent, notices } = setup();
    queue.onSnapshot(null, withPanels('5', ['old']));
    queue.replacePanel('old', 'new', 't2');
    await flush();
    const moved: LayoutSnapshot = {
      ...withPanels('6', []),
      tabs: oneTab({
        type: 'split',
        dir: 'h',
        ratio: 0.5,
        a: { type: 'tile', id: 't1', panels: ['old'], active: 'old' },
        b: { type: 'tile', id: 't2', panels: [], active: null },
      }),
    };
    queue.onSnapshot(null, moved);
    queue.onError(rid(1), 'stale_layout', 'stale');
    await flush();
    expect(sent).toHaveLength(1);
    expect(notices).toEqual([STALE_NOTICE]);
  });

  /** A re-pin's outcome as the queue reports it, in order. */
  function outcome(log: string[], notices: string[] = []) {
    return {
      onApplied: () => log.push('applied'),
      onRefused: () => log.push(`refused after ${notices.length} notice`),
    };
  }

  it('a refused re-pin runs its onRefused once, after its notice, and never onApplied (#295)', async () => {
    const { queue, notices } = setup();
    const log: string[] = [];
    queue.onSnapshot(null, withPanels('5', ['old']));
    queue.replacePanel('old', 'new', 't2', outcome(log, notices));
    await flush();
    queue.onError(rid(1), 'invalid_op', 'Repin refused');
    await flush();
    expect(notices).toEqual(['Repin refused']);
    expect(log).toEqual(['refused after 1 notice']);
  });

  it('a re-pin that is never sent, its tile no longer holding the old pin, runs its onRefused (#295)', async () => {
    const { queue, sent } = setup();
    const log: string[] = [];
    queue.onSnapshot(null, withPanels('5', ['other']));
    queue.replacePanel('old', 'new', 't2', outcome(log));
    await flush();
    expect(sent).toEqual([]);
    expect(log).toEqual(['refused after 0 notice']);
  });

  it('an applied re-pin runs onApplied with its own reply, never onRefused (#295)', async () => {
    const { queue } = setup();
    const log: string[] = [];
    queue.onSnapshot(null, withPanels('5', ['old']));
    queue.replacePanel('old', 'new', 't2', outcome(log));
    await flush();
    // A layout from elsewhere that already shows the new pin is not this re-pin's reply.
    queue.onSnapshot(null, withPanels('6', ['old', 'new']));
    expect(log).toEqual([]);
    queue.onSnapshot(rid(1), withPanels('7', ['new']));
    await flush();
    expect(log).toEqual(['applied']);
  });

  it('a stale re-pin is applied on its retry while the tile still holds the old pin (#295)', async () => {
    const { queue, sent } = setup();
    const log: string[] = [];
    queue.onSnapshot(null, withPanels('5', ['old']));
    queue.replacePanel('old', 'new', 't2', outcome(log));
    await flush();
    queue.onSnapshot(null, withPanels('6', ['old', 'more']));
    queue.onError(rid(1), 'stale_layout', 'stale');
    await flush();
    expect(log).toEqual([]);
    expect(sent.map((s) => s.base)).toEqual(['5', '6']);
    queue.onSnapshot(rid(2), withPanels('7', ['new', 'more']));
    expect(log).toEqual(['applied']);
  });

  it('a stale re-pin whose old pin another writer replaced is refused, not retried (#295)', async () => {
    const { queue, sent, notices } = setup();
    const log: string[] = [];
    queue.onSnapshot(null, withPanels('5', ['old']));
    queue.replacePanel('old', 'new', 't2', outcome(log, notices));
    await flush();
    queue.onSnapshot(null, withPanels('6', ['new']));
    queue.onError(rid(1), 'stale_layout', 'stale');
    await flush();
    expect(sent).toHaveLength(1);
    expect(notices).toEqual([STALE_NOTICE]);
    expect(log).toEqual(['refused after 1 notice']);
  });

  it('a disconnect gives up every change not yet applied and runs each onRefused, with no notice (#295)', async () => {
    const { queue, notices } = setup();
    const log: string[] = [];
    queue.onSnapshot(null, withPanels('5', ['old']));
    queue.replacePanel('old', 'new', 't2', { onRefused: () => log.push('in flight') });
    queue.enqueue(setActive('t1'), [], () => log.push('queued'));
    await flush();
    queue.onDisconnected();
    expect(log).toEqual(['in flight', 'queued']);
    expect(notices).toEqual([]);
    // A late reply for the discarded flight applies nothing.
    queue.onSnapshot(rid(1), withPanels('6', ['new']));
    expect(log).toEqual(['in flight', 'queued']);
  });

  it('a disconnect gives up a stale change waiting for a newer layout (#295)', async () => {
    const { queue } = setup();
    const log: string[] = [];
    queue.onSnapshot(null, withPanels('5', ['old']));
    queue.replacePanel('old', 'new', 't2', { onRefused: () => log.push('waiting') });
    await flush();
    queue.onError(rid(1), 'stale_layout', 'stale');
    queue.onDisconnected();
    expect(log).toEqual(['waiting']);
  });

  it('a_stale_re_pin_is_retried_while_its_tile_still_holds_the_old_pin', async () => {
    const { queue, sent, notices } = setup();
    queue.onSnapshot(null, withPanels('5', ['old']));
    queue.replacePanel('old', 'new', 't2');
    await flush();
    queue.onSnapshot(null, withPanels('6', ['old', 'more']));
    queue.onError(rid(1), 'stale_layout', 'stale');
    await flush();
    expect(sent.map((s) => s.base)).toEqual(['5', '6']);
    expect(notices).toEqual([]);
  });

  it('add_panel_to_a_tile_that_is_gone_is_not_sent', async () => {
    const { queue, sent, notices } = setup();
    queue.onSnapshot(null, snap('5', ['t1']));
    queue.addPanelTo('p', 't2');
    await flush();
    expect(sent).toEqual([]);
    expect(notices).toEqual([STALE_NOTICE]);
  });

  it('builds the add-to-tile and show-in-tile ops', async () => {
    const { queue, sent } = setup();
    queue.onSnapshot(null, snap('5'));
    queue.addPanelTo('p', 't2');
    await flush();
    queue.onSnapshot(rid(1), holding('6', { t1: ['a', 'b', 'c'], t2: ['p'] }));
    queue.showPanelIn('p', 't1');
    await flush();
    expect(sent.map((s) => s.ops)).toEqual([
      [{ op: 'add_panel', panel: 'p', tile: 't2' }],
      [{ op: 'move_panel', panel: 'p', fromTile: 't2', toTile: 't1', index: 3 }],
    ]);
  });

  it('shows a tab in B then C before the first reply, moving it from B', async () => {
    const { queue, sent, notices } = setup();
    queue.onSnapshot(null, holding('5', { a: ['.active-terminal'], b: [], c: ['x'] }));
    queue.showPanelIn('.active-terminal', 'b');
    queue.showPanelIn('.active-terminal', 'c');
    await flush();
    queue.onSnapshot(rid(1), holding('6', { a: [], b: ['.active-terminal'], c: ['x'] }));
    await flush();
    expect(sent.map((s) => s.ops)).toEqual([
      [{ op: 'move_panel', panel: '.active-terminal', fromTile: 'a', toTile: 'b', index: 0 }],
      [{ op: 'move_panel', panel: '.active-terminal', fromTile: 'b', toTile: 'c', index: 1 }],
    ]);
    expect(notices).toEqual([]);
  });

  it('adds the tab when its holder is gone or in another layout tab by then, and leaves one already there', async () => {
    const { queue, sent, notices } = setup();
    const leaf = (id: string, panels: string[] = []): LayoutNode => ({ type: 'tile', id, panels, active: panels[0] ?? null });
    queue.onSnapshot(null, {
      ...snap('5'),
      tabs: [
        { id: 'main', name: null, root: leaf('t1') },
        { id: 'lt-1', name: null, root: leaf('t2', ['.active-terminal']) },
      ],
    });
    queue.showPanelIn('.active-terminal', 't2');
    queue.showPanelIn('.active-terminal', 't1');
    await flush();
    expect(sent.map((s) => s.ops)).toEqual([[{ op: 'add_panel', panel: '.active-terminal', tile: 't1' }]]);
    expect(notices).toEqual([]);
  });

  describe('layout tabs', () => {
    const leaf = (id: string): LayoutNode => ({ type: 'tile', id, panels: [], active: null });
    const tabbed = (revision: string): LayoutSnapshot => ({
      ...snap(revision),
      tabs: [
        { id: 'main', name: null, root: leaf('t1') },
        { id: 'lt-1', name: null, root: leaf('t2') },
      ],
    });

    it('sends a change to a tile of a later tab', async () => {
      const { queue, sent, notices } = setup();
      queue.onSnapshot(null, tabbed('5'));
      queue.removePanel('.terminal/core/term-2', 't2');
      await flush();
      expect(notices).toEqual([]);
      expect(sent.map((s) => s.ops)).toEqual([[{ op: 'remove_panel', panel: '.terminal/core/term-2', tile: 't2' }]]);
    });

    it('drops a move or a remove whose source tile is gone', async () => {
      const { queue, sent, notices } = setup();
      queue.onSnapshot(null, tabbed('5'));
      queue.removePanel('p', 'gone');
      queue.showPanelIn('p', 'gone');
      await flush();
      expect(sent).toEqual([]);
      expect(notices).toEqual([STALE_NOTICE, STALE_NOTICE]);
    });

    it('drops a change to a tab that is gone', async () => {
      const { queue, sent, notices } = setup();
      queue.onSnapshot(null, tabbed('5'));
      queue.enqueue([{ op: 'close_tab', tab: 'lt-9' }]);
      await flush();
      expect(sent).toEqual([]);
      expect(notices).toEqual([STALE_NOTICE]);
    });
  });

  it.each(INHERITED)('sends a split of tile %s', async (id) => {
    const { queue, sent, notices } = setup(() => 't-new');
    queue.onSnapshot(null, snap('5', [id, 't2']));
    queue.split(id, 'v');
    await flush();
    expect(notices).toEqual([]);
    expect(sent).toEqual([
      {
        base: '5',
        request: rid(1),
        ops: [{ op: 'split_tile', tile: id, dir: 'v', newTile: 't-new', ratio: 0.5, panel: null }],
      },
    ]);
  });

  it.each(INHERITED)('drops an intent for tile %s when the layout has no such tile', async (id) => {
    const { queue, sent, notices } = setup();
    queue.onSnapshot(null, snap('5'));
    queue.close(id);
    await flush();
    expect(sent).toEqual([]);
    expect(notices).toEqual([STALE_NOTICE]);
  });

  describe('move batches', () => {
    function held(revision: string, tiles: Record<string, string[]>): LayoutSnapshot {
      const ids = Object.keys(tiles);
      const leaf = (id: string): LayoutNode => ({
        type: 'tile',
        id,
        panels: tiles[id] ?? [],
        active: null,
      });
      let root = leaf(ids[0] ?? 't1');
      for (const id of ids.slice(1)) {
        root = { type: 'split', dir: 'h', ratio: 0.5, a: root, b: leaf(id) };
      }
      return { ...snap(revision), tabs: oneTab(root) };
    }
    const splitAndMove: LayoutOp[] = [
      { op: 'split_tile', tile: 't2', dir: 'h', newTile: 'n1', ratio: 0.5, panel: null },
      { op: 'move_panel', panel: 'p', fromTile: 't1', toTile: 'n1', index: 0 },
      { op: 'close_tile', tile: 't1' },
    ];

    it('hands out the IDs it creates tiles with', () => {
      let n = 0;
      const { queue } = setup(() => `n${String(++n)}`);
      expect(queue.nextTileId()).toBe('n1');
      expect(queue.nextTileId()).toBe('n2');
    });

    it('sends a batch that moves into a tile it creates', async () => {
      const { queue, sent, notices } = setup();
      queue.onSnapshot(null, held('5', { t1: ['p'], t2: [] }));
      queue.enqueue(splitAndMove, [{ tile: 't1', exactly: ['p'] }]);
      await flush();
      expect(sent.map((s) => s.ops)).toEqual([splitAndMove]);
      expect(notices).toEqual([]);
    });

    it('retries the batch with a created tile on the newer base', async () => {
      const { queue, sent, notices } = setup();
      queue.onSnapshot(null, held('5', { t1: ['p'], t2: [] }));
      queue.enqueue(splitAndMove, [{ tile: 't1', exactly: ['p'] }]);
      await flush();
      queue.onSnapshot(null, held('6', { t1: ['p'], t2: ['q'] }));
      queue.onError(rid(1), 'stale_layout', 'stale');
      await flush();
      expect(sent.map((s) => s.base)).toEqual(['5', '6']);
      expect(sent[1]?.ops).toEqual(splitAndMove);
      expect(notices).toEqual([]);
    });

    it('refuses a batch that names a tile created later in it', async () => {
      const { queue, sent, notices } = setup();
      queue.onSnapshot(null, held('5', { t1: ['p'], t2: [] }));
      queue.enqueue([splitAndMove[1] as LayoutOp, splitAndMove[0] as LayoutOp]);
      await flush();
      expect(sent).toEqual([]);
      expect(notices).toEqual([STALE_NOTICE]);
    });

    it('refuses an exactly requirement when the tile gained a tab before the send', async () => {
      const { queue, sent, notices } = setup();
      let refused = 0;
      queue.onSnapshot(null, held('5', { t1: ['p', 'x'], t2: [] }));
      queue.enqueue(splitAndMove, [{ tile: 't1', exactly: ['p'] }], () => (refused += 1));
      await flush();
      expect(sent).toEqual([]);
      expect(notices).toEqual([STALE_NOTICE]);
      expect(refused).toBe(1);
    });

    it('refuses an exactly requirement when the tile changed before the stale retry', async () => {
      const { queue, sent, notices } = setup();
      queue.onSnapshot(null, held('5', { t1: ['p'], t2: [] }));
      queue.enqueue(splitAndMove, [{ tile: 't1', exactly: ['p'] }]);
      await flush();
      queue.onSnapshot(null, held('6', { t1: ['p', 'x'], t2: [] }));
      queue.onError(rid(1), 'stale_layout', 'stale');
      await flush();
      expect(sent).toHaveLength(1);
      expect(notices).toEqual([STALE_NOTICE]);
    });

    it('refuses an exactly requirement when the order differs', async () => {
      const { queue, sent, notices } = setup();
      queue.onSnapshot(null, held('5', { t1: ['b', 'a'], t2: [] }));
      queue.enqueue([{ op: 'move_panel', panel: 'a', fromTile: 't1', toTile: 't1', index: 0 }], [
        { tile: 't1', exactly: ['a', 'b'] },
      ]);
      await flush();
      expect(sent).toEqual([]);
      expect(notices).toEqual([STALE_NOTICE]);
    });

    it('sends when exactly matches the held panels in order', async () => {
      const { queue, sent } = setup();
      queue.onSnapshot(null, held('5', { t1: ['a', 'b'], t2: [] }));
      queue.enqueue([{ op: 'move_panel', panel: 'a', fromTile: 't1', toTile: 't1', index: 1 }], [
        { tile: 't1', exactly: ['a', 'b'] },
      ]);
      await flush();
      expect(sent).toHaveLength(1);
    });
  });
});

describe('LayoutQueue layout tab changes', () => {
  const tab = (id: string, panels: string[] = []): LayoutTab => ({
    id, name: null, root: { type: 'tile', id: `tile-${id}`, panels, active: panels[0] ?? null },
  });
  const tabbed = (revision: string, ...tabs: LayoutTab[]): LayoutSnapshot => ({ ...snap(revision), tabs });

  function refusals() {
    const heard: (string | null)[] = [];
    return { heard, outcome: { onRefused: (message: string | null) => heard.push(message) } };
  }

  it('add_tab names a new tab and tile', async () => {
    const { queue, sent } = setup(() => 't-new');
    queue.onSnapshot(null, snap('5'));
    const added = queue.addTab();
    await flush();
    expect(added).toMatch(/^lt-[0-9a-f-]{36}$/);
    expect(sent[0]?.ops).toEqual([{ op: 'add_tab', newTab: added, newTile: 't-new' }]);
  });

  it('a close is sent while the tab holds the same panels in any order, else refused to its caller only', async () => {
    const { queue, sent, notices } = setup();
    queue.onSnapshot(null, tabbed('5', tab('main'), tab('lt-1', ['a', 'b'])));
    queue.closeTab('lt-1', ['b', 'a']);
    await flush();
    expect(sent[0]?.ops).toEqual([{ op: 'close_tab', tab: 'lt-1' }]);
    queue.onSnapshot(rid(1), tabbed('6', tab('main'), tab('lt-2', ['a', 'b'])));
    const { heard, outcome } = refusals();
    queue.closeTab('lt-2', ['a'], outcome);
    queue.renameTab('lt-9', 'x', outcome);
    await flush();
    expect(heard).toEqual([TAB_CHANGED, TAB_CHANGED]);
    expect(sent).toHaveLength(1);
    expect(notices).toEqual([]);
  });

  it('a move resent after another window reordered is not sent, and says so', async () => {
    const { queue, sent, notices } = setup();
    queue.onSnapshot(null, tabbed('5', tab('a'), tab('b'), tab('c')));
    const { heard, outcome } = refusals();
    queue.moveTab('a', 2, ['a', 'b', 'c'], outcome);
    await flush();
    queue.onError(rid(1), 'stale_layout', 'stale');
    queue.onSnapshot(null, tabbed('6', tab('b'), tab('a'), tab('c')));
    await flush();
    expect(sent).toHaveLength(1);
    expect(heard).toEqual([TABS_CHANGED]);
    expect(notices).toEqual([]);
  });

  it.each([
    ['add', (queue: LayoutQueue, o: { onRefused: (m: string | null) => void }) => queue.addTab(o)],
    ['close', (queue: LayoutQueue, o: { onRefused: (m: string | null) => void }) => queue.closeTab('b', [], o)],
    ['rename', (queue: LayoutQueue, o: { onRefused: (m: string | null) => void }) => queue.renameTab('b', 'x', o)],
  ])('a disconnect gives up an %s in flight with no error, and resends nothing', async (_name, send) => {
    const { queue, sent, notices } = setup();
    queue.onSnapshot(null, tabbed('5', tab('a'), tab('b')));
    const { heard, outcome } = refusals();
    send(queue, outcome);
    await flush();
    queue.onDisconnected();
    queue.onSnapshot(null, tabbed('6', tab('a'), tab('b')));
    await flush();
    expect(heard).toEqual([null]);
    expect(sent).toHaveLength(1);
    expect(notices).toEqual([]);
  });

  it('the daemon\'s refusal of a tab change goes to its caller, with no notice', async () => {
    const { queue, notices } = setup();
    queue.onSnapshot(null, snap('5'));
    const { heard, outcome } = refusals();
    queue.addTab(outcome);
    await flush();
    queue.onError(rid(1), 'invalid_request', 'too many tabs');
    expect(heard).toEqual(['too many tabs']);
    expect(notices).toEqual([]);
  });
});
