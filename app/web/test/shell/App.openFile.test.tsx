import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { afterEach, describe, expect, it } from 'vitest';
import { type ClientState, defaultClientState } from '../../src/model/clientState';
import type { DecimalU64, HostId } from '../../src/model/ids';
import type { LayoutNode, LayoutSnapshot } from '../../src/model/layout';
import { PanelRequestError, type PanelSummary, type PanelsEvent } from '../../src/model/panels';
import { App } from '../../src/shell/App';
import { MemoryClientStatePort } from '../support/memoryClientStatePort';
import { MemoryHostsPort } from '../support/memoryHostsPort';
import { MemoryLayoutPort, oneTab } from '../support/memoryLayoutPort';
import { MemoryPanelPort } from '../support/memoryPanelPort';
import { MemoryTerminalPort } from '../support/memoryTerminalPort';
import { HOST_A, host, snapshot, space } from '../support/snapshots';

const PATH = '/src/alpha';
const connected = { kind: 'connected' } as const;

const twoTiles: LayoutNode = {
  type: 'split',
  dir: 'h',
  ratio: 0.5,
  a: { type: 'tile', id: 't1', panels: ['p1'], active: 'p1' },
  b: { type: 'tile', id: 't2', panels: ['p2'], active: 'p2' },
};

function layoutOf(readOnly = false, root: LayoutNode = twoTiles): LayoutSnapshot {
  return { space: PATH, layoutRevision: '1' as DecimalU64, tabs: oneTab(root), readOnly, error: null, dropped: null };
}

function summary(id: string): PanelSummary {
  return { id, title: null, renderer: 'markdown', revision: '1' as DecimalU64, state: 'validated', error: null, createdBy: null, lifetime: 'persistent' };
}

const listEvent = (): PanelsEvent => ({
  kind: 'list', nativeSession: '1' as DecimalU64,
  hostId: HOST_A,
  request: null,
  list: { space: PATH, panels: [summary('p1'), summary('p2')], closedPanels: [], skipped: [], error: null },
});

function saved(): ClientState {
  return {
    ...defaultClientState(),
    lastSpace: { spaceId: PATH, selectedAtMs: '5' as DecimalU64 },
    spaces: { [PATH]: { spaceId: PATH, focusedTile: 't1', activeTerminal: null, activeTabs: {} } },
  };
}

async function setup(options: { readOnly?: boolean } = {}) {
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
  const layoutPort = new MemoryLayoutPort();
  render(
    <App
      terminalPort={new MemoryTerminalPort()}
      port={new MemoryHostsPort(snapshot([host('mac', HOST_A, connected, [space(HOST_A, PATH)])]))}
      clientStatePort={new MemoryClientStatePort(new Map<HostId, ClientState>([[HOST_A, saved()]]))}
      layoutPort={layoutPort}
      panelPort={panelPort}
      newTileId={() => 't-new'}
    />,
  );
  await waitFor(() => expect(layoutPort.calls).toHaveLength(1));
  await waitFor(() => expect(panelPort.listenerCount()).toBe(2));
  act(() => layoutPort.push(HOST_A, layoutOf(options.readOnly ?? false)));
  act(() => panelPort.emit(listEvent()));
  await waitFor(() => expect(document.querySelector('[data-tile-id="t2"]')).not.toBeNull());
  return { panelPort, layoutPort };
}

const tile = (id: string) => within(document.querySelector(`[data-tile-id="${id}"]`) as HTMLElement);
const picker = () => screen.queryByRole('dialog', { name: 'Open a file' });
const focusedTile = () =>
  document.querySelector('[data-tile-id][aria-current="true"]')?.getAttribute('data-tile-id');
const plus = (id: string) => tile(id).getByRole('button', { name: 'Add panel' }) as HTMLButtonElement;

function openPalette() {
  fireEvent.keyDown(window, { key: 'k', metaKey: true });
}

/** Opens the picker from the palette, with `docs/plan.md` listed. */
async function openPicker(panelPort: MemoryPanelPort) {
  openPalette();
  const option = await screen.findByRole('option', { name: /Open file…/ });
  expect(option.getAttribute('data-palette-entry')).toBe('open-file');
  fireEvent.click(option);
  expect(picker()).not.toBeNull();
  await act(async () => panelPort.lists.at(-1)?.resolve({ files: ['docs/plan.md'], truncated: false }));
}

function pickPlan() {
  fireEvent.keyDown(screen.getByRole('combobox'), { key: 'Enter' });
}

const withPlan = (id: 't1' | 't2', active: string | null = null): LayoutNode => ({
  ...twoTiles,
  [id === 't1' ? 'a' : 'b']: { type: 'tile', id, panels: [id === 't1' ? 'p1' : 'p2', 'plan'], active },
}) as LayoutNode;

const newer = (root: LayoutNode): LayoutSnapshot => ({ ...layoutOf(false, root), layoutRevision: '2' as DecimalU64 });

afterEach(() => {
  cleanup();
  document.body.innerHTML = '';
});

describe('App open file', () => {
  it('opens_the_picked_file_in_the_focused_tile_which_then_shows_it', async () => {
    const { panelPort, layoutPort } = await setup();
    await openPicker(panelPort);
    expect(panelPort.lists).toMatchObject([{ hostId: HOST_A, space: PATH }]);
    pickPlan();
    expect(panelPort.opens).toMatchObject([{ hostId: HOST_A, space: PATH, path: 'docs/plan.md', tile: 't1' }]);
    await act(async () => panelPort.opens[0]?.resolve('plan'));
    expect(picker()).toBeNull();
    expect(document.activeElement).toBe(plus('t1'));
    act(() => layoutPort.push(HOST_A, newer(withPlan('t1', 'plan'))));
    await waitFor(() => expect(tile('t1').getByRole('tab', { selected: true }).getAttribute('data-panel-id')).toBe('plan'));
  });

  it('a_file_open_in_another_tile_is_shown_there', async () => {
    const { panelPort, layoutPort } = await setup();
    act(() => layoutPort.push(HOST_A, newer(withPlan('t2'))));
    await openPicker(panelPort);
    pickPlan();
    await act(async () => panelPort.opens[0]?.resolve('plan'));
    expect(focusedTile()).toBe('t2');
    expect(document.activeElement).toBe(plus('t2'));
    expect(tile('t2').getByRole('tab', { selected: true }).getAttribute('data-panel-id')).toBe('plan');
  });

  it('a_file_open_in_a_hidden_layout_tab_shows_that_tab', async () => {
    const { panelPort, layoutPort } = await setup();
    const [first] = oneTab(twoTiles);
    if (first === undefined) throw new Error('a tab');
    const other = { ...first, id: 'other', name: 'Other', root: { type: 'tile', id: 't9', panels: ['plan'], active: null } as LayoutNode };
    act(() => layoutPort.push(HOST_A, { ...newer(twoTiles), tabs: [first, other] }));
    await openPicker(panelPort);
    pickPlan();
    await act(async () => panelPort.opens[0]?.resolve('plan'));
    await waitFor(() => expect(focusedTile()).toBe('t9'));
    // As after any switch of layout tabs from the palette.
    expect(document.activeElement).toBe(screen.getByRole('tab', { name: 'Other' }));
    expect(tile('t9').getByRole('tab', { selected: true }).getAttribute('data-panel-id')).toBe('plan');
  });

  it('the_dialog_closes_once_its_tile_or_its_host_goes_away', async () => {
    const { panelPort, layoutPort } = await setup();
    await openPicker(panelPort);
    pickPlan();
    act(() => layoutPort.push(HOST_A, newer({ type: 'tile', id: 't2', panels: ['p2'], active: 'p2' })));
    await waitFor(() => expect(picker()).toBeNull());
    // The answer of a dialog that is gone moves nothing.
    await act(async () => panelPort.opens[0]?.resolve('plan'));
    expect(picker()).toBeNull();

    await openPicker(panelPort);
    act(() => layoutPort.emit({ kind: 'disconnected', hostId: HOST_A }));
    await waitFor(() => expect(picker()).toBeNull());
  });

  it('a_layout_tab_chosen_while_it_waits_stands_after_the_reply', async () => {
    const { panelPort, layoutPort } = await setup();
    const tabsWith = (root: LayoutNode, held: string[]) => [
      { ...oneTab(root)[0]!, id: 'main' },
      { id: 'other', name: 'Other', root: { type: 'tile', id: 't9', panels: held, active: 'p9' } as LayoutNode },
    ];
    act(() => layoutPort.push(HOST_A, { ...newer(twoTiles), tabs: tabsWith(twoTiles, ['p9', 'plan']) }));
    await openPicker(panelPort);
    pickPlan();
    fireEvent.click(screen.getByRole('tab', { name: 'Other' }), { detail: 1 });
    await waitFor(() => expect(picker()).toBeNull());
    const focus = document.activeElement;
    await act(async () => panelPort.opens[0]?.resolve('plan'));
    act(() => layoutPort.push(HOST_A, { ...newer(twoTiles), layoutRevision: '3' as DecimalU64, tabs: tabsWith(withPlan('t1'), ['p9', 'plan']) }));
    await act(async () => {});
    expect(focusedTile()).toBe('t9');
    expect(tile('t9').getByRole('tab', { selected: true }).getAttribute('data-panel-id')).toBe('p9');
    expect(document.activeElement).toBe(focus);
  });

  it('a_refused_open_keeps_the_dialog_with_its_message', async () => {
    const { panelPort } = await setup();
    await openPicker(panelPort);
    pickPlan();
    await act(async () => panelPort.opens[0]?.reject(new PanelRequestError('panel_limit', 'the space already has 100 panels')));
    expect(within(picker() as HTMLElement).getByRole('alert').textContent).toBe(
      "Couldn't open the file: the space already has 100 panels",
    );
    expect(document.activeElement).toBe(screen.getByRole('combobox'));
  });

  it('is_not_offered_offline_or_read_only_and_keeps_the_palette_shut', async () => {
    const { layoutPort, panelPort } = await setup({ readOnly: true });
    openPalette();
    await screen.findByRole('dialog', { name: 'Command palette' });
    expect(screen.queryByRole('option', { name: /Open file…/ })).toBeNull();
    fireEvent.keyDown(screen.getByRole('combobox'), { key: 'Escape' });
    act(() => layoutPort.push(HOST_A, layoutOf(false)));
    await waitFor(() => expect(plus('t1').disabled).toBe(false));
    await openPicker(panelPort);
    openPalette();
    expect(screen.queryByRole('dialog', { name: 'Command palette' })).toBeNull();
    expect(picker()).not.toBeNull();
  });
});
