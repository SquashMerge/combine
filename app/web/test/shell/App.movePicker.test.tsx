import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';
import type { SpaceManagementPort } from '../../src/ipc/port';
import { type ClientState, defaultClientState } from '../../src/model/clientState';
import type { DecimalU64, HostId } from '../../src/model/ids';
import type { LayoutNode, LayoutOp, LayoutSnapshot } from '../../src/model/layout';
import { STALE_NOTICE } from '../../src/model/layoutQueue';
import type { PanelSummary, PanelsEvent } from '../../src/model/panels';
import { App } from '../../src/shell/App';
import { MemoryClientStatePort } from '../support/memoryClientStatePort';
import { MemoryHostsPort } from '../support/memoryHostsPort';
import { MemoryLayoutPort, oneTab } from '../support/memoryLayoutPort';
import { MemoryPanelPort } from '../support/memoryPanelPort';
import { MemoryTerminalPort } from '../support/memoryTerminalPort';
import { HOST_A, host, snapshot, space } from '../support/snapshots';

const PATH = '/src/alpha';
const OTHER = '/src/beta';

const tile = (id: string, panels: string[]): LayoutNode => ({ type: 'tile', id, panels, active: panels[0] ?? null });
const split = (a: LayoutNode, b: LayoutNode): LayoutNode => ({ type: 'split', dir: 'h', ratio: 0.5, a, b });
const TWO = split(tile('S', ['a', 'b']), tile('T', ['x']));

function layoutOf(root: LayoutNode, revision = '1', readOnly = false): LayoutSnapshot {
  return { space: PATH, layoutRevision: revision as DecimalU64, tabs: oneTab(root), readOnly, error: null, dropped: null };
}

function summary(id: string): PanelSummary {
  return { id, title: `Title ${id}`, renderer: 'markdown', revision: '1' as DecimalU64, state: 'validated', error: null, createdBy: null, lifetime: 'persistent' };
}

const listEvent: PanelsEvent = {
  kind: 'list', nativeSession: '1' as DecimalU64,
  hostId: HOST_A,
  request: null,
  list: { space: PATH, panels: ['a', 'b', 'x'].map(summary), closedPanels: [], skipped: [], error: null },
};

function stored(): ClientState {
  return {
    ...defaultClientState(),
    lastSpace: { spaceId: PATH, selectedAtMs: '5' as DecimalU64 },
    spaces: { [PATH]: { spaceId: PATH, focusedTile: 'S', activeTerminal: null, activeTabs: {} } },
  };
}

async function mountApp(root: LayoutNode = TWO, spaceManagementPort?: SpaceManagementPort) {
  const hosts = snapshot([host('mac', HOST_A, { kind: 'connected' }, [space(HOST_A, PATH), space(HOST_A, OTHER)])]);
  const hostsPort = new MemoryHostsPort(hosts);
  const layoutPort = new MemoryLayoutPort();
  const panelPort = new MemoryPanelPort();
  panelPort.autoAnswer((panel) => ({
    space: PATH,
    id: panel,
    revision: '1' as DecimalU64,
    renderer: 'markdown',
    source: `# ${panel}`,
    state: 'validated',
    error: null,
  }));
  render(
    <App
      port={hostsPort}
      clientStatePort={new MemoryClientStatePort(new Map<HostId, ClientState>([[HOST_A, stored()]]))}
      layoutPort={layoutPort}
      panelPort={panelPort}
      terminalPort={new MemoryTerminalPort()}
      newTileId={() => 't-new'}
      {...(spaceManagementPort === undefined ? {} : { spaceManagementPort })}
    />,
  );
  await waitFor(() => expect(layoutPort.calls).toHaveLength(1));
  act(() => layoutPort.push(HOST_A, layoutOf(root)));
  act(() => panelPort.emit(listEvent));
  await act(async () => {});
  return { layoutPort, panelPort, hostsPort };
}

const sentOps = (port: MemoryLayoutPort): LayoutOp[][] =>
  port.calls.flatMap((call) => (call.kind === 'mutate' ? [call.ops] : []));

async function push(port: MemoryLayoutPort, root: LayoutNode, revision: string, request: string | null = null, readOnly = false) {
  act(() => port.push(HOST_A, layoutOf(root, revision, readOnly), request as DecimalU64 | null));
  await act(async () => {});
}

const tileOf = (id: string) => document.querySelector(`[data-tile-id="${id}"]`) as HTMLElement;
const addOf = (id: string) => tileOf(id).querySelector('.tile-add') as HTMLElement;
const picker = () => screen.queryByRole('dialog', { name: /^Move / });
const palette = () => screen.queryByRole('dialog', { name: 'Command palette' });
const option = (tileId: string, label: string) =>
  document.querySelector(`[data-picker-option="${tileId}:${label}"]`) as HTMLButtonElement;
const cmdK = () => fireEvent.keyDown(window, { key: 'k', metaKey: true });
const otherSpace = () =>
  document.querySelector(`li[data-space-id$="${OTHER}"] > .space-row button:not(.space-disclosure)`) as HTMLElement;

/** Focuses the opener, then runs the palette entry with the pointer. */
async function openPicker(entry: 'Move panel to…' | 'Move tile to…') {
  const opener = addOf('S');
  opener.focus();
  cmdK();
  const found = within(screen.getByRole('listbox'))
    .getAllByRole('option')
    .find((candidate) => candidate.querySelector('.label')?.textContent === entry) as HTMLElement;
  fireEvent.click(found, { detail: 1 });
  await act(async () => {});
  return opener;
}

async function pick(tileId: string, label: string) {
  fireEvent.click(option(tileId, label));
  await act(async () => {});
}

/** Tiles side by side, 400 px apart: a 40 px bar with 80 px tabs over a 300 px body. */
function geometry(this: Element): DOMRect {
  const found = this.closest('.tile');
  let [left, top, width, height] = [0, 0, 0, 0];
  if (found !== null) {
    left = [...document.querySelectorAll('.tile')].indexOf(found) * 400;
    [width, height] = [400, 340];
    if (this.matches('.tile-bar')) height = 40;
    if (this.matches('.tile-body')) [top, height] = [40, 300];
    if (this.matches('.tab-wrap')) {
      left += [...(this.parentElement?.children ?? [])].indexOf(this) * 80;
      [width, height] = [80, 40];
    }
  }
  return { left, top, width, height } as DOMRect;
}

async function dragTo(element: Element, [fromX, fromY]: [number, number], [x, y]: [number, number]) {
  fireEvent.pointerDown(element, { pointerId: 1, button: 0, buttons: 1, clientX: fromX, clientY: fromY });
  fireEvent.pointerMove(element, { pointerId: 1, buttons: 1, clientX: x, clientY: y });
  fireEvent.pointerUp(element, { pointerId: 1, button: 0, buttons: 0, clientX: x, clientY: y });
  await act(async () => {});
}

const MOVED = split(tile('S', ['b']), tile('T', ['x', 'a']));
const MOVE_A: LayoutOp[] = [{ op: 'move_panel', panel: 'a', fromTile: 'S', toTile: 'T', index: 1 }];

describe('App move picker', () => {
  it('pick moves and focuses +', async () => {
    const { layoutPort } = await mountApp();
    await openPicker('Move panel to…');
    expect(screen.getByRole('dialog', { name: 'Move Title a to' })).not.toBeNull();
    expect(screen.getByRole('group', { name: 'Tile 2: Title x' })).not.toBeNull();
    await pick('T', 'Into this tile');
    expect(picker()).toBeNull();
    expect(sentOps(layoutPort)).toEqual([MOVE_A]);
    expect(document.activeElement).toBe(document.body);
    await push(layoutPort, MOVED, '2', '2');
    expect(document.activeElement).toBe(addOf('T'));
    expect(tileOf('T').getAttribute('aria-current')).toBe('true');
  });

  it('pick moves and focuses + of the new tile for a whole tile', async () => {
    const { layoutPort } = await mountApp();
    await openPicker('Move tile to…');
    await pick('T', 'New tile below');
    expect(sentOps(layoutPort)).toEqual([
      [
        { op: 'split_tile', tile: 'T', dir: 'v', newTile: 't-new', ratio: 0.5, panel: null },
        { op: 'move_panel', panel: 'a', fromTile: 'S', toTile: 't-new', index: 0 },
        { op: 'move_panel', panel: 'b', fromTile: 'S', toTile: 't-new', index: 1 },
        { op: 'set_active', tile: 't-new', panel: 'a' },
        { op: 'close_tile', tile: 'S' },
      ],
    ]);
    await push(layoutPort, split(tile('T', ['x']), tile('t-new', ['a', 'b'])), '2', '2');
    expect(document.activeElement).toBe(addOf('t-new'));
  });

  it('pick moves and focuses + only if the focus was not moved meanwhile', async () => {
    const { layoutPort } = await mountApp();
    await openPicker('Move panel to…');
    await pick('T', 'Into this tile');
    otherSpace().focus();
    await push(layoutPort, MOVED, '2', '2');
    expect(document.activeElement).toBe(otherSpace());
  });

  it('pick moves and changes nothing in sight once the user has chosen something else', async () => {
    const { layoutPort } = await mountApp();
    await openPicker('Move panel to…');
    await pick('T', 'Into this tile');
    const body = tileOf('S').querySelector('.tile-body') as HTMLElement;
    fireEvent.mouseDown(body, { detail: 1 });
    fireEvent.click(body, { detail: 1 });
    await push(layoutPort, split(tile('S', ['b']), { type: 'tile', id: 'T', panels: ['x', 'a'], active: 'a' }), '2', '2');
    expect(within(tileOf('T')).getByRole('tab', { selected: true }).textContent).toBe('Title x');
    expect(within(tileOf('T')).getAllByRole('tab')).toHaveLength(2);
    expect(tileOf('S').getAttribute('aria-current')).toBe('true');
    expect(document.activeElement).not.toBe(addOf('T'));
  });

  it('pick moves and focuses + not at all when refused: the opener gets the focus back', async () => {
    const { layoutPort } = await mountApp();
    const opener = await openPicker('Move panel to…');
    await pick('T', 'Into this tile');
    act(() =>
      layoutPort.emit({ kind: 'error', hostId: HOST_A, request: '2' as DecimalU64, code: 'invalid_request', message: 'no' }),
    );
    await act(async () => {});
    expect(document.activeElement).toBe(opener);
  });

  const strip = (panels: string[]): LayoutNode =>
    split({ type: 'tile', id: 'S', panels, active: 'b' }, tile('T', ['x']));

  it('keeps the picker open when a reorder received before the pick leaves no place to the left', async () => {
    const { layoutPort } = await mountApp(strip(['a', 'c', 'd', 'b']));
    await openPicker('Move panel to…');
    const left = option('S', 'One place left');
    act(() => {
      layoutPort.push(HOST_A, layoutOf(strip(['b', 'a', 'c', 'd']), '2'));
      fireEvent.click(left);
    });
    await act(async () => {});
    expect(sentOps(layoutPort)).toEqual([]);
    expect(picker()).not.toBeNull();
  });

  it('moves one place left in the order received, not the one drawn', async () => {
    const { layoutPort } = await mountApp(strip(['a', 'c', 'd', 'b']));
    await openPicker('Move panel to…');
    const left = option('S', 'One place left');
    act(() => {
      layoutPort.push(HOST_A, layoutOf(strip(['a', 'b', 'c', 'd']), '2'));
      fireEvent.click(left);
    });
    await act(async () => {});
    expect(sentOps(layoutPort)).toEqual([[{ op: 'move_panel', panel: 'b', fromTile: 'S', toTile: 'S', index: 0 }]]);
  });

  it('a queued pick that no longer holds says so and returns the focus', async () => {
    const { layoutPort } = await mountApp();
    await openPicker('Move panel to…');
    await pick('T', 'Into this tile');
    const opener = await openPicker('Move panel to…');
    await pick('T', 'Into this tile');
    await push(layoutPort, MOVED, '2', '2');
    expect(sentOps(layoutPort)).toEqual([MOVE_A]);
    expect([...document.querySelectorAll('.layout-notice')].map((n) => n.textContent)).toEqual([STALE_NOTICE]);
    expect(document.activeElement).toBe(opener);
  });

  it.each<['tab' | 'tile', string, string, [number, number]]>([
    ['tab', 'T', 'New tile on the left', [420, 190]],
    ['tab', 'T', 'New tile on the right', [780, 190]],
    ['tab', 'T', 'New tile above', [600, 60]],
    ['tab', 'T', 'New tile below', [600, 320]],
    ['tab', 'T', 'Into this tile', [600, 190]],
    ['tab', 'S', 'New tile on the left', [20, 190]],
    ['tab', 'S', 'New tile below', [200, 320]],
    ['tab', 'S', 'One place right', [170, 20]],
    ['tile', 'T', 'New tile on the left', [420, 190]],
    ['tile', 'T', 'Into this tile', [600, 190]],
  ])('a %s picked onto %s "%s" sends the batch a drag there sends', async (kind, target, label, point) => {
    const picked = await mountApp();
    await openPicker(kind === 'tab' ? 'Move panel to…' : 'Move tile to…');
    await pick(target, label);
    const byPicker = sentOps(picked.layoutPort);
    cleanup();

    const dragged = await mountApp();
    const rects = vi.spyOn(Element.prototype, 'getBoundingClientRect').mockImplementation(geometry);
    const source =
      kind === 'tab'
        ? (document.querySelector('[role="tab"][data-panel-id="a"]') as HTMLElement)
        : (tileOf('S').querySelector('.tile-bar') as HTMLElement);
    await dragTo(source, kind === 'tab' ? [40, 20] : [390, 20], point);
    rects.mockRestore();

    expect(byPicker).toHaveLength(1);
    expect(sentOps(dragged.layoutPort)).toEqual(byPicker);
  });

  it('offers neither entry for the only tab of the only tile', async () => {
    await mountApp(tile('S', ['a']));
    cmdK();
    const labels = within(screen.getByRole('listbox'))
      .getAllByRole('option')
      .map((found) => found.querySelector('.label')?.textContent);
    expect(labels).toContain('Close panel');
    expect(labels).not.toContain('Move panel to…');
    expect(labels).not.toContain('Move tile to…');
  });

  it('a picker opened with Enter waits for the key to be let go', async () => {
    const { layoutPort } = await mountApp();
    cmdK();
    const search = screen.getByRole('combobox');
    fireEvent.change(search, { target: { value: 'Move panel' } });
    fireEvent.keyDown(search, { key: 'Enter' });
    await act(async () => {});
    fireEvent.click(option('T', 'Into this tile'), { detail: 0 });
    expect(sentOps(layoutPort)).toEqual([]);
    fireEvent.keyUp(document.activeElement as Element, { key: 'Enter' });
    fireEvent.click(option('T', 'Into this tile'), { detail: 0 });
    await act(async () => {});
    expect(sentOps(layoutPort)).toEqual([MOVE_A]);
  });

  it('cancel returns the focus to the opener and sends nothing', async () => {
    const { layoutPort } = await mountApp();
    const opener = await openPicker('Move panel to…');
    fireEvent.keyDown(document.activeElement as Element, { key: 'Escape' });
    expect(picker()).toBeNull();
    expect(document.activeElement).toBe(opener);
    expect(sentOps(layoutPort)).toEqual([]);
  });

  it('dropped as cancel: Cmd+K is blocked while it is open', async () => {
    await mountApp();
    await openPicker('Move panel to…');
    cmdK();
    expect(palette()).toBeNull();
    expect(picker()).not.toBeNull();
  });

  it('"New space…" opens nothing while the picker is open, and opens once it is cancelled', async () => {
    await mountApp(TWO, { request: () => new Promise(() => {}), hostsChanged: () => {} });
    const management = () => screen.queryByRole('dialog', { name: 'New space' });
    await openPicker('Move panel to…');
    fireEvent.click(screen.getByTestId('space-new'), { detail: 1 });
    expect(management()).toBeNull();
    expect(picker()).not.toBeNull();
    fireEvent.keyDown(document.activeElement as Element, { key: 'Escape' });
    fireEvent.click(screen.getByTestId('space-new'), { detail: 1 });
    expect(management()).not.toBeNull();
  });

  it('dropped as cancel on a space change', async () => {
    const { layoutPort } = await mountApp();
    await openPicker('Move panel to…');
    fireEvent.click(otherSpace());
    await act(async () => {});
    expect(picker()).toBeNull();
    expect(sentOps(layoutPort)).toEqual([]);
  });

  it('dropped as cancel when the layout turns read-only, and stays dropped', async () => {
    const { layoutPort } = await mountApp();
    const opener = await openPicker('Move panel to…');
    await push(layoutPort, TWO, '2', null, true);
    expect(picker()).toBeNull();
    // The opener is disabled while read-only, so it can't take the focus back.
    expect((opener as HTMLButtonElement).disabled).toBe(true);
    expect(document.activeElement).toBe(document.body);
    await push(layoutPort, TWO, '3');
    expect(picker()).toBeNull();
  });

  it('dropped as cancel on a disconnect', async () => {
    const { layoutPort } = await mountApp();
    await openPicker('Move panel to…');
    act(() => layoutPort.emit({ kind: 'disconnected', hostId: HOST_A }));
    await act(async () => {});
    expect(picker()).toBeNull();
  });

  it('dropped as cancel when the host goes offline, and stays dropped once it is back', async () => {
    const { layoutPort, hostsPort } = await mountApp();
    await openPicker('Move panel to…');
    const listed = [space(HOST_A, PATH), space(HOST_A, OTHER)];
    const hostsIn = (kind: 'connected' | 'connecting', revision: string) =>
      snapshot([host('mac', HOST_A, { kind }, listed)], revision);
    act(() => hostsPort.push(hostsIn('connecting', '2')));
    await act(async () => {});
    expect(picker()).toBeNull();
    act(() => hostsPort.push(hostsIn('connected', '3')));
    await act(async () => {});
    // The reconnected host's layout is drawn again, and still holds the source.
    await push(layoutPort, TWO, '1');
    expect(tileOf('S')).not.toBeNull();
    expect(picker()).toBeNull();
    expect(sentOps(layoutPort)).toEqual([]);
  });

  it('dropped as cancel when the source tab leaves its tile', async () => {
    const { layoutPort } = await mountApp();
    const opener = await openPicker('Move panel to…');
    await push(layoutPort, split(tile('S', ['b']), tile('T', ['x', 'a'])), '2');
    expect(picker()).toBeNull();
    expect(document.activeElement).toBe(opener);
  });

  it('dropped as cancel when the source tile leaves the layout', async () => {
    const { layoutPort } = await mountApp();
    await openPicker('Move tile to…');
    await push(layoutPort, tile('T', ['x', 'a', 'b']), '2');
    expect(picker()).toBeNull();
  });

  it('stale pick stays open', async () => {
    const { layoutPort } = await mountApp(split(tile('S', ['a', 'b']), split(tile('T', ['x']), tile('U', []))));
    await openPicker('Move panel to…');
    const gone = option('T', 'Into this tile');
    // Delivered but not yet drawn: the pick is judged against it, not against what is on screen.
    act(() => {
      layoutPort.push(HOST_A, layoutOf(split(tile('S', ['a', 'b']), tile('U', [])), '2'));
      gone.click();
    });
    await act(async () => {});
    expect(sentOps(layoutPort)).toEqual([]);
    expect(picker()).not.toBeNull();
    expect(option('T', 'Into this tile')).toBeNull();
    expect(option('U', 'Into this tile')).not.toBeNull();
  });
});
