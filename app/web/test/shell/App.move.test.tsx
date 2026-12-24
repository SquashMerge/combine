import { act, fireEvent, render, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { type ClientState, defaultClientState } from '../../src/model/clientState';
import type { DecimalU64, HostId } from '../../src/model/ids';
import type { LayoutNode, LayoutOp, LayoutSnapshot } from '../../src/model/layout';
import { STALE_NOTICE } from '../../src/model/layoutQueue';
import { MOVE_TOO_LARGE_NOTICE } from '../../src/model/tileDrop';
import { App } from '../../src/shell/App';
import { applyLayoutOps } from '../support/applyLayoutOps';
import { firstRoot } from '../../src/model/layout';
import { MemoryClientStatePort } from '../support/memoryClientStatePort';
import { MemoryHostsPort } from '../support/memoryHostsPort';
import { MemoryLayoutPort, oneTab } from '../support/memoryLayoutPort';
import { MemoryPanelPort } from '../support/memoryPanelPort';
import { MemoryTerminalPort } from '../support/memoryTerminalPort';
import { HOST_A, host, snapshot, space } from '../support/snapshots';

const PATH = '/src/alpha';
const OTHER = '/src/beta';
const TILE_WIDTH = 400;
const TAB_WIDTH = 80;

function rect(left: number, top: number, width: number, height: number): DOMRect {
  return { left, top, width, height, right: left + width, bottom: top + height, x: left, y: top, toJSON: () => ({}) };
}

/** Tiles side by side, 400 px apart: a 40 px bar with 80 px tabs over a 300 px body. */
function geometry(this: Element): DOMRect {
  const tile = this.closest('.tile');
  if (tile === null) return rect(0, 0, 0, 0);
  const left = [...document.querySelectorAll('.tile')].indexOf(tile) * TILE_WIDTH;
  if (this.matches('.tile-bar')) return rect(left, 0, TILE_WIDTH, 40);
  if (this.matches('.tile-body')) return rect(left, 40, TILE_WIDTH, 300);
  if (this.matches('.tab-wrap')) {
    const index = [...(this.parentElement?.children ?? [])].indexOf(this);
    return rect(left + index * TAB_WIDTH, 0, TAB_WIDTH, 40);
  }
  return rect(left, 0, TILE_WIDTH, 340);
}

type Point = [number, number];
const center = (i: number): Point => [i * TILE_WIDTH + 200, 190];
const leftEdge = (i: number): Point => [i * TILE_WIDTH + 20, 190];
const rightEdge = (i: number): Point => [i * TILE_WIDTH + 380, 190];
const bottomEdge = (i: number): Point => [i * TILE_WIDTH + 200, 320];
const slotAt = (i: number, k: number): Point => [i * TILE_WIDTH + k * TAB_WIDTH + 10, 20];
const emptyBar = (i: number): Point => [i * TILE_WIDTH + 390, 20];

const tile = (id: string, panels: string[], active: string | null = panels[0] ?? null): LayoutNode => ({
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

function layoutOf(root: LayoutNode, revision = '1'): LayoutSnapshot {
  return {
    space: PATH,
    layoutRevision: revision as DecimalU64,
    tabs: oneTab(root),
    readOnly: false,
    error: null,
    dropped: null,
  };
}

const TWO = split(tile('S', ['a', 'b']), tile('T', ['x']));

function stored(): ClientState {
  return {
    ...defaultClientState(),
    lastSpace: { spaceId: PATH, selectedAtMs: '5' as DecimalU64 },
    spaces: { [PATH]: { spaceId: PATH, focusedTile: 'S', activeTerminal: null, activeTabs: {} } },
  };
}

async function mountApp(root: LayoutNode = TWO, panelPort?: MemoryPanelPort) {
  const hosts = snapshot([host('mac', HOST_A, { kind: 'connected' }, [space(HOST_A, PATH), space(HOST_A, OTHER)])]);
  const layoutPort = new MemoryLayoutPort();
  const clientStatePort = new MemoryClientStatePort(new Map<HostId, ClientState>([[HOST_A, stored()]]));
  render(
    <App
      port={new MemoryHostsPort(hosts)}
      clientStatePort={clientStatePort}
      layoutPort={layoutPort}
      terminalPort={new MemoryTerminalPort()}
      {...(panelPort === undefined ? {} : { panelPort })}
      newTileId={() => 't-new'}
      now={() => 9}
    />,
  );
  await waitFor(() => expect(layoutPort.calls).toHaveLength(1));
  act(() => layoutPort.push(HOST_A, layoutOf(root)));
  await act(async () => {});
  return { layoutPort, clientStatePort };
}

const mutations = (port: MemoryLayoutPort) =>
  port.calls.flatMap((call) => (call.kind === 'mutate' ? [{ base: call.baseLayoutRevision, ops: call.ops }] : []));
const sentOps = (port: MemoryLayoutPort): LayoutOp[][] => mutations(port).map((call) => call.ops);

/** The daemon's reply to the newest mutation (request 2 is the first one). */
async function reply(port: MemoryLayoutPort, root: LayoutNode, revision = '2', request = '2') {
  act(() => port.push(HOST_A, layoutOf(root, revision), request as DecimalU64));
  await act(async () => {});
}

async function refuse(port: MemoryLayoutPort, code: string, message: string, request = '2') {
  act(() => port.emit({ kind: 'error', hostId: HOST_A, request: request as DecimalU64, code, message }));
  await act(async () => {});
}

const tabOf = (panel: string) => document.querySelector(`[role="tab"][data-panel-id="${panel}"]`) as HTMLElement;
const tileOf = (id: string) => document.querySelector(`[data-tile-id="${id}"]`) as HTMLElement;
const barOf = (id: string) => tileOf(id).querySelector('.tile-bar') as HTMLElement;
const tabsOf = (id: string) =>
  [...tileOf(id).querySelectorAll('[role="tab"]')].map((tab) => [
    tab.getAttribute('data-panel-id'),
    tab.getAttribute('aria-selected') === 'true',
  ]);
const focusedTile = () => document.querySelector('.tile[aria-current="true"]')?.getAttribute('data-tile-id');
const otherSpace = () =>
  document.querySelector(`li[data-space-id$="${OTHER}"] > .space-row button:not(.space-disclosure)`) as HTMLElement;
const notices = () => [...document.querySelectorAll('.layout-notice')].map((element) => element.textContent);

function press(element: Element, [clientX, clientY]: Point, to: Point): void {
  fireEvent.pointerDown(element, { pointerId: 1, button: 0, buttons: 1, clientX, clientY });
  fireEvent.pointerMove(element, { pointerId: 1, buttons: 1, clientX: to[0], clientY: to[1] });
}

function release(element: Element, [clientX, clientY]: Point): void {
  fireEvent.pointerUp(element, { pointerId: 1, button: 0, buttons: 0, clientX, clientY });
}

async function dragAndDrop(element: Element, from: Point, to: Point) {
  press(element, from, to);
  release(element, to);
  await act(async () => {});
}

const dragTab = (panel: string, tileIndex: number, tabIndex: number, to: Point) =>
  dragAndDrop(tabOf(panel), [tileIndex * TILE_WIDTH + tabIndex * TAB_WIDTH + 40, 20], to);

beforeEach(() => {
  vi.spyOn(Element.prototype, 'getBoundingClientRect').mockImplementation(geometry);
});

afterEach(() => {
  vi.restoreAllMocks();
});

/** What the daemon makes of a move's ops on a one-tab layout. */
const applied = (root: LayoutNode, ops: readonly LayoutOp[]): LayoutNode =>
  firstRoot(applyLayoutOps(oneTab(root), ops));

describe('App drag and drop', () => {
  it('tab to right edge splits the target', async () => {
    const { layoutPort, clientStatePort } = await mountApp();
    await dragTab('b', 0, 1, rightEdge(1));
    expect(sentOps(layoutPort)).toEqual([
      [
        { op: 'split_tile', tile: 'T', dir: 'h', newTile: 't-new', ratio: 0.5, panel: null },
        { op: 'move_panel', panel: 'b', fromTile: 'S', toTile: 't-new', index: 0 },
      ],
    ]);
    expect(focusedTile()).toBe('S');
    await reply(layoutPort, split(tile('S', ['a']), split(tile('T', ['x']), tile('t-new', ['b']))));
    expect(focusedTile()).toBe('t-new');
    expect(tabsOf('t-new')).toEqual([['b', true]]);
    await waitFor(() => {
      const written = clientStatePort.writes.flatMap((write) => (write.kind === 'space' ? [write.state] : []));
      expect(written.at(-1)).toMatchObject({ focusedTile: 't-new', activeTabs: { 't-new': 'b' } });
    });
    expect(document.activeElement).toBe(document.body);
  });

  it('left edge puts the new tile first', async () => {
    const { layoutPort } = await mountApp();
    await dragTab('b', 0, 1, leftEdge(1));
    expect(sentOps(layoutPort)).toEqual([
      [
        { op: 'split_tile', tile: 'T', dir: 'h', newTile: 't-new', ratio: 0.5, panel: null, newFirst: true },
        { op: 'move_panel', panel: 'b', fromTile: 'S', toTile: 't-new', index: 0 },
      ],
    ]);
    await reply(layoutPort, split(tile('S', ['a']), split(tile('t-new', ['b']), tile('T', ['x']))));
    expect(focusedTile()).toBe('t-new');
  });

  it('emptied source tile closes', async () => {
    const { layoutPort } = await mountApp();
    await dragTab('x', 1, 0, bottomEdge(0));
    expect(sentOps(layoutPort)).toEqual([
      [
        { op: 'split_tile', tile: 'S', dir: 'v', newTile: 't-new', ratio: 0.5, panel: null },
        { op: 'move_panel', panel: 'x', fromTile: 'T', toTile: 't-new', index: 0 },
        { op: 'close_tile', tile: 'T' },
      ],
    ]);
    await reply(layoutPort, split(tile('S', ['a', 'b']), tile('t-new', ['x']), 'v'));
    expect(tileOf('T')).toBeNull();
    expect(focusedTile()).toBe('t-new');
  });

  it('own edge', async () => {
    const { layoutPort } = await mountApp();
    await dragTab('b', 0, 1, bottomEdge(0));
    expect(sentOps(layoutPort)).toEqual([
      [{ op: 'split_tile', tile: 'S', dir: 'v', newTile: 't-new', ratio: 0.5, panel: 'b' }],
    ]);
  });

  it('center appends', async () => {
    const { layoutPort } = await mountApp();
    await dragTab('a', 0, 0, center(1));
    expect(sentOps(layoutPort)).toEqual([[{ op: 'move_panel', panel: 'a', fromTile: 'S', toTile: 'T', index: 1 }]]);
    await reply(layoutPort, split(tile('S', ['b']), tile('T', ['x', 'a'])));
    expect(tabsOf('T')).toEqual([
      ['x', false],
      ['a', true],
    ]);
    expect(focusedTile()).toBe('T');
  });

  it('reorder', async () => {
    const { layoutPort } = await mountApp();
    await dragTab('b', 0, 1, slotAt(0, 0));
    expect(sentOps(layoutPort)).toEqual([[{ op: 'move_panel', panel: 'b', fromTile: 'S', toTile: 'S', index: 0 }]]);
    await reply(layoutPort, split(tile('S', ['b', 'a'], 'a'), tile('T', ['x'])));
    expect(tabsOf('S')).toEqual([
      ['b', true],
      ['a', false],
    ]);
  });

  it('hidden tab moves', async () => {
    const { layoutPort } = await mountApp();
    await dragTab('b', 0, 1, center(1));
    await reply(layoutPort, split(tile('S', ['a']), tile('T', ['x', 'b'], 'x')));
    expect(tabsOf('S')).toEqual([['a', true]]);
    expect(tabsOf('T')).toEqual([
      ['x', false],
      ['b', true],
    ]);
  });

  it('tile bar drag moves every tab', async () => {
    const { layoutPort } = await mountApp();
    await dragAndDrop(barOf('S'), emptyBar(0), rightEdge(1));
    expect(sentOps(layoutPort)).toEqual([
      [
        { op: 'split_tile', tile: 'T', dir: 'h', newTile: 't-new', ratio: 0.5, panel: null },
        { op: 'move_panel', panel: 'a', fromTile: 'S', toTile: 't-new', index: 0 },
        { op: 'move_panel', panel: 'b', fromTile: 'S', toTile: 't-new', index: 1 },
        { op: 'set_active', tile: 't-new', panel: 'a' },
        { op: 'close_tile', tile: 'S' },
      ],
    ]);
    await reply(layoutPort, split(tile('T', ['x']), tile('t-new', ['a', 'b'], 'a')));
    expect(tabsOf('t-new')).toEqual([
      ['a', true],
      ['b', false],
    ]);
    expect(focusedTile()).toBe('t-new');
  });

  it('no-op drop sends nothing', async () => {
    const { layoutPort } = await mountApp();
    await dragTab('a', 0, 0, center(0));
    await dragTab('a', 0, 0, slotAt(0, 1));
    await dragTab('x', 1, 0, rightEdge(1));
    await dragAndDrop(barOf('S'), emptyBar(0), center(0));
    expect(mutations(layoutPort)).toEqual([]);
    expect(notices()).toEqual([]);
  });

  it('too many tabs', async () => {
    const many = Array.from({ length: 31 }, (_, i) => `p${String(i)}`);
    const { layoutPort } = await mountApp(split(tile('S', many, 'p0'), tile('T', ['x'])));
    press(barOf('S'), emptyBar(0), center(1));
    expect(document.querySelector('.tile-drop-preview')).not.toBeNull();
    release(barOf('S'), center(1));
    await act(async () => {});
    expect(mutations(layoutPort)).toEqual([]);
    expect(notices()).toEqual([MOVE_TOO_LARGE_NOTICE]);
  });

  it('stale once retries', async () => {
    const { layoutPort } = await mountApp();
    await dragTab('b', 0, 1, center(1));
    await refuse(layoutPort, 'stale_layout', 'stale');
    act(() => layoutPort.push(HOST_A, layoutOf(TWO, '2')));
    await act(async () => {});
    const ops = [{ op: 'move_panel', panel: 'b', fromTile: 'S', toTile: 'T', index: 1 }];
    expect(mutations(layoutPort)).toEqual([
      { base: '1', ops },
      { base: '2', ops },
    ]);
    await reply(layoutPort, split(tile('S', ['a']), tile('T', ['x', 'b'])), '3', '3');
    expect(focusedTile()).toBe('T');
    expect(notices()).toEqual([]);
  });

  it('a second stale reply gives the move up and changes nothing', async () => {
    const { layoutPort, clientStatePort } = await mountApp();
    await dragTab('b', 0, 1, center(1));
    await refuse(layoutPort, 'stale_layout', 'stale');
    act(() => layoutPort.push(HOST_A, layoutOf(TWO, '2')));
    await act(async () => {});
    const writes = clientStatePort.writes.length;
    await refuse(layoutPort, 'stale_layout', 'stale', '3');
    expect(notices()).toEqual([STALE_NOTICE]);
    expect(mutations(layoutPort)).toHaveLength(2);
    expect(focusedTile()).toBe('S');
    expect(tabsOf('T')).toEqual([['x', true]]);
    expect(clientStatePort.writes).toHaveLength(writes);
  });

  it('source gained a tab', async () => {
    const { layoutPort } = await mountApp();
    await dragTab('x', 1, 0, center(0));
    await refuse(layoutPort, 'stale_layout', 'stale');
    act(() => layoutPort.push(HOST_A, layoutOf(split(tile('S', ['a', 'b']), tile('T', ['x', 'y'])), '2')));
    await act(async () => {});
    expect(mutations(layoutPort)).toHaveLength(1);
    expect(notices()).toEqual([STALE_NOTICE]);
  });

  it('refused batch', async () => {
    const { layoutPort } = await mountApp();
    await dragTab('b', 0, 1, rightEdge(1));
    await refuse(layoutPort, 'invalid_request', 'the layout is too deep');
    expect(notices()).toEqual(['the layout is too deep']);
    expect(tileOf('t-new')).toBeNull();
    expect(focusedTile()).toBe('S');
  });

  const moved = split(tile('S', ['a']), tile('T', ['x', 'b']));
  const removed = split(tile('S', ['a']), tile('T', ['x']));

  it.each<[string, LayoutNode]>([
    ['moved to another tile', moved],
    ['removed', removed],
  ])('a source %s and redrawn before the drop sends nothing and says so', async (_name, next) => {
    const { layoutPort } = await mountApp();
    press(tabOf('b'), [120, 20], center(1));
    act(() => layoutPort.push(HOST_A, layoutOf(next, '2')));
    release(document.body, center(1));
    await act(async () => {});
    expect(mutations(layoutPort)).toEqual([]);
    expect(notices()).toEqual([STALE_NOTICE]);
  });

  it.each<[string, LayoutNode]>([
    ['moved to another tile', moved],
    ['removed', removed],
  ])('a source %s but not yet redrawn at the drop sends nothing and says so', async (_name, next) => {
    const { layoutPort } = await mountApp();
    const tab = tabOf('b');
    press(tab, [120, 20], center(1));
    act(() => {
      layoutPort.push(HOST_A, layoutOf(next, '2'));
      release(tab, center(1));
    });
    await act(async () => {});
    expect(mutations(layoutPort)).toEqual([]);
    expect(notices()).toEqual([STALE_NOTICE]);
  });

  it('a drop on the last slot of a target that lost a tab says the layout changed', async () => {
    const { layoutPort } = await mountApp(split(tile('S', ['a', 'b']), tile('T', ['x', 'y'])));
    const tab = tabOf('b');
    press(tab, [120, 20], slotAt(1, 2));
    act(() => {
      layoutPort.push(HOST_A, layoutOf(TWO, '2'));
      release(tab, slotAt(1, 2));
    });
    await act(async () => {});
    expect(mutations(layoutPort)).toEqual([]);
    expect(notices()).toEqual([STALE_NOTICE]);
  });

  it('queued second drop', async () => {
    const { layoutPort } = await mountApp();
    await dragTab('b', 0, 1, center(1));
    await dragTab('b', 0, 1, center(1));
    expect(mutations(layoutPort)).toHaveLength(1);
    await reply(layoutPort, split(tile('S', ['a']), tile('T', ['x', 'b'])));
    expect(mutations(layoutPort)).toHaveLength(1);
    expect(notices()).toEqual([STALE_NOTICE]);
  });

  it.each<[string, Point, LayoutOp[], LayoutNode]>([
    [
      'into the same tile',
      center(1),
      [
        { op: 'move_panel', panel: 'b', fromTile: 'S', toTile: 'T', index: 2 },
        { op: 'close_tile', tile: 'S' },
      ],
      tile('T', ['x', 'a', 'b'], 'b'),
    ],
    // Alone in its tile by the time it is sent, so its own edge no longer changes anything.
    ["on the source's own edge", bottomEdge(0), [], split(tile('S', ['b']), tile('T', ['x', 'a'], 'a'))],
  ])('a second quick drop %s leaves no empty source tile', async (_name, to, second, result) => {
    const { layoutPort } = await mountApp();
    await dragTab('a', 0, 0, center(1));
    await dragTab('b', 0, 1, to);
    expect(mutations(layoutPort)).toHaveLength(1);
    const after = applied(TWO, sentOps(layoutPort)[0] ?? []);
    await reply(layoutPort, after);
    expect(sentOps(layoutPort).slice(1)).toEqual(second.length === 0 ? [] : [second]);
    expect(applied(after, second)).toEqual(result);
    expect(notices()).toEqual([]);
  });

  it('a stale retry closes a source tile that lost its other tab', async () => {
    const { layoutPort } = await mountApp();
    await dragTab('b', 0, 1, center(1));
    await refuse(layoutPort, 'stale_layout', 'stale');
    const changed = split(tile('S', ['b']), tile('T', ['x']));
    act(() => layoutPort.push(HOST_A, layoutOf(changed, '2')));
    await act(async () => {});
    const retry = sentOps(layoutPort)[1] ?? [];
    expect(retry).toEqual([
      { op: 'move_panel', panel: 'b', fromTile: 'S', toTile: 'T', index: 1 },
      { op: 'close_tile', tile: 'S' },
    ]);
    expect(applied(changed, retry)).toEqual(tile('T', ['x', 'b'], 'b'));
    expect(notices()).toEqual([]);
  });

  it.each(['drop', 'Escape'])('a drag survives a records modal opening by itself (%s)', async (end) => {
    const panelPort = new MemoryPanelPort();
    const { layoutPort } = await mountApp(TWO, panelPort);
    press(tabOf('b'), [120, 20], center(1));
    const focused = document.activeElement;
    act(() =>
      panelPort.emit({
        kind: 'list',
        nativeSession: panelPort.nativeSession,
        hostId: HOST_A,
        request: panelPort.watchRequest,
        list: {
          space: PATH,
          panels: [
            {
              id: 'found',
              title: 'Findings',
              renderer: 'records',
              revision: '1' as DecimalU64,
              state: 'validated',
              error: null,
              createdBy: { type: 'agent', slot: null },
              lifetime: 'scratch',
              plugin: null,
            },
          ],
          closedPanels: [],
          skipped: [],
          error: null,
        },
      }),
    );
    await waitFor(() => expect(document.querySelector('.records-modal')).not.toBeNull());
    expect(document.activeElement).toBe(focused);
    expect(document.querySelector('.tile-drop-preview')).not.toBeNull();
    const modal = document.querySelector('.records-modal') as HTMLElement;
    if (end === 'Escape') fireEvent.keyDown(document.body, { key: 'Escape' });
    release(modal, center(1));
    await act(async () => {});
    expect(document.querySelector('.tile-drop-preview')).toBeNull();
    expect(sentOps(layoutPort)).toEqual(
      end === 'Escape' ? [] : [[{ op: 'move_panel', panel: 'b', fromTile: 'S', toTile: 'T', index: 1 }]],
    );
  });

  const readOnly = (root: LayoutNode): LayoutSnapshot => ({ ...layoutOf(root, '2'), readOnly: true });

  it('a release before a read-only layout is painted sends nothing and says so', async () => {
    const { layoutPort } = await mountApp();
    const tab = tabOf('b');
    press(tab, [120, 20], center(1));
    act(() => {
      layoutPort.push(HOST_A, readOnly(TWO));
      release(tab, center(1));
    });
    await act(async () => {});
    expect(mutations(layoutPort)).toEqual([]);
    expect(notices()).toEqual([STALE_NOTICE]);
  });

  it('a queued move is not sent into a read-only layout', async () => {
    const { layoutPort } = await mountApp(split(tile('S', ['a', 'b', 'c']), tile('T', ['x'])));
    await dragTab('a', 0, 0, center(1));
    await dragTab('b', 0, 1, center(1));
    act(() =>
      layoutPort.push(HOST_A, readOnly(split(tile('S', ['b', 'c']), tile('T', ['x', 'a']))), '2' as DecimalU64),
    );
    await act(async () => {});
    expect(mutations(layoutPort)).toHaveLength(1);
    expect(notices()).toEqual([STALE_NOTICE]);
  });

  it('a stale move is not sent again into a read-only layout', async () => {
    const { layoutPort } = await mountApp();
    await dragTab('b', 0, 1, center(1));
    await refuse(layoutPort, 'stale_layout', 'stale');
    act(() => layoutPort.push(HOST_A, readOnly(TWO)));
    await act(async () => {});
    expect(mutations(layoutPort)).toHaveLength(1);
    expect(notices()).toEqual([STALE_NOTICE]);
  });

  it('a slot read from a strip that was reordered before the release is not used', async () => {
    const { layoutPort } = await mountApp(split(tile('S', ['a', 'b']), tile('T', ['x', 'y'])));
    const tab = tabOf('a');
    press(tab, [40, 20], slotAt(1, 1));
    act(() => {
      layoutPort.push(HOST_A, layoutOf(split(tile('S', ['a', 'b']), tile('T', ['y', 'x'])), '2'));
      release(tab, slotAt(1, 1));
    });
    await act(async () => {});
    expect(mutations(layoutPort)).toEqual([]);
    expect(notices()).toEqual([STALE_NOTICE]);
  });

  it('disconnect gives up', async () => {
    const { layoutPort, clientStatePort } = await mountApp();
    await dragTab('b', 0, 1, center(1));
    const writes = clientStatePort.writes.length;
    act(() => layoutPort.emit({ kind: 'disconnected', hostId: HOST_A }));
    await act(async () => {});
    await reply(layoutPort, split(tile('S', ['a']), tile('T', ['x', 'b'])));
    expect(notices()).toEqual([]);
    expect(clientStatePort.writes).toHaveLength(writes);
  });

  it('a space switch after the send gives up', async () => {
    const { layoutPort, clientStatePort } = await mountApp();
    await dragTab('b', 0, 1, center(1));
    fireEvent.click(otherSpace());
    await act(async () => {});
    const writes = clientStatePort.writes.length;
    await reply(layoutPort, split(tile('S', ['a']), tile('T', ['x', 'b'])));
    expect(notices()).toEqual([]);
    expect(clientStatePort.writes).toHaveLength(writes);
  });

  it('a space switch mid-drag ends the drag and sends nothing', async () => {
    const { layoutPort } = await mountApp();
    press(tabOf('b'), [120, 20], center(1));
    fireEvent.click(otherSpace(), { detail: 0 });
    await act(async () => {});
    expect(document.querySelector('.tile-drop-shield')).toBeNull();
    release(document.body, center(1));
    await act(async () => {});
    expect(mutations(layoutPort)).toEqual([]);
  });
});
