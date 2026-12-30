import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { afterEach, describe, expect, it } from 'vitest';
import { type ClientState, defaultClientState } from '../../src/model/clientState';
import type { DecimalU64, HostId } from '../../src/model/ids';
import type { LayoutNode, LayoutSnapshot } from '../../src/model/layout';
import type { PanelSummary, PanelsEvent, SettingsListing, SpacePlugins } from '../../src/model/panels';
import { App } from '../../src/shell/App';
import { MemoryClientStatePort } from '../support/memoryClientStatePort';
import { MemoryHostsPort } from '../support/memoryHostsPort';
import { MemoryLayoutPort, oneTab } from '../support/memoryLayoutPort';
import { MemoryPanelPort } from '../support/memoryPanelPort';
import { MemoryTerminalPort } from '../support/memoryTerminalPort';
import { HOST_A, host, snapshot, space } from '../support/snapshots';

const PATH = '/src/alpha';
const connected = { kind: 'connected' } as const;
const loaded: SettingsListing = { state: 'loaded', values: new Map(), reason: null };

const listing: SpacePlugins = {
  space: PATH,
  plugins: [
    {
      name: 'gh',
      major: 1,
      release: '1.0.0',
      scope: 'host',
      description: null,
      availability: 'available',
      message: null,
      types: [{ reference: 'gh@1/prs', panelType: 'prs', title: 'Pull requests', produces: 'table', params: [] }],
    },
  ],
  skipped: [],
  settings: loaded,
};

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
  act(() => panelPort.emitSpacePlugins(HOST_A, listing));
  await waitFor(() => expect(document.querySelector('[data-tile-id="t2"]')).not.toBeNull());
  return { panelPort, layoutPort };
}

function splitLayout(): LayoutSnapshot {
  const root: LayoutNode = {
    type: 'split',
    dir: 'h',
    ratio: 0.5,
    a: {
      type: 'split',
      dir: 'v',
      ratio: 0.5,
      a: { type: 'tile', id: 't1', panels: ['p1'], active: 'p1' },
      b: { type: 'tile', id: 't-new', panels: [], active: null },
    },
    b: { type: 'tile', id: 't2', panels: ['p2'], active: 'p2' },
  };
  return { ...layoutOf(false, root), layoutRevision: '2' as DecimalU64 };
}

const tile = (id: string) => within(document.querySelector(`[data-tile-id="${id}"]`) as HTMLElement);
const picker = () => screen.queryByRole('dialog', { name: 'Add a panel' });
const chooser = () => screen.queryByRole('dialog', { name: 'Add to this tile' });
// Every entry opens the tile chooser first; its Plugin option is the way into the picker.
function choosePlugin() {
  fireEvent.click(within(chooser() as HTMLElement).getByRole('button', { name: /^Plugin/ }));
}
const plus = (id: string) => tile(id).getByRole('button', { name: 'Add panel' }) as HTMLButtonElement;

function openPalette() {
  fireEvent.keyDown(window, { key: 'k', metaKey: true });
}

afterEach(() => {
  cleanup();
  document.body.innerHTML = '';
});

describe('App panel picker entries through the chooser', () => {
  it('split_right_and_split_down_open_the_picker_for_the_new_tile', async () => {
    const { layoutPort, panelPort } = await setup();
    expect(picker()).toBeNull();
    fireEvent.click(tile('t2').getByRole('button', { name: 'Split right' }));
    expect(chooser()).not.toBeNull();
    expect(picker()).toBeNull();
    expect(layoutPort.calls.at(-1)).toMatchObject({
      kind: 'mutate',
      ops: [{ op: 'split_tile', tile: 't2', dir: 'h', newTile: 't-new' }],
    });
    fireEvent.click(within(chooser() as HTMLElement).getByRole('button', { name: 'Cancel' }));
    expect(chooser()).toBeNull();
    expect(picker()).toBeNull();
    fireEvent.click(tile('t1').getByRole('button', { name: 'Split down' }));
    choosePlugin();
    expect(chooser()).toBeNull();
    const dialog = picker() as HTMLElement;
    expect(dialog).not.toBeNull();
    act(() => layoutPort.push(HOST_A, splitLayout(), '2' as DecimalU64));
    await waitFor(() => expect(within(dialog).queryByText(/Waiting for the new tile/)).toBeNull());
    fireEvent.click(within(dialog).getByRole('button', { name: /Pull requests/ }));
    await waitFor(() => expect(panelPort.creates).toHaveLength(1));
    expect(panelPort.creates[0]?.tile).toBe('t-new');
  });

  it('a_split_picker_places_nothing_until_the_new_tile_is_in_the_acknowledged_layout', async () => {
    const { layoutPort, panelPort } = await setup();
    fireEvent.click(tile('t1').getByRole('button', { name: 'Split down' }));
    choosePlugin();
    const dialog = picker() as HTMLElement;
    expect(within(dialog).getByText(/Waiting for the new tile/)).toBeTruthy();
    const option = within(dialog).getByRole('button', { name: /Pull requests/ });
    expect(option.getAttribute('aria-disabled')).toBe('true');
    fireEvent.click(option);
    expect(panelPort.creates).toHaveLength(0);
    act(() => layoutPort.push(HOST_A, splitLayout(), '2' as DecimalU64));
    await waitFor(() => expect(option.getAttribute('aria-disabled')).toBe('false'));
    fireEvent.click(option);
    await waitFor(() => expect(panelPort.creates).toHaveLength(1));
  });

  it('a_split_refused_while_it_is_enqueued_opens_no_picker_and_shows_the_notice', async () => {
    const { layoutPort, panelPort } = await setup();
    const split = tile('t2').getByRole('button', { name: 'Split right' });
    const without: LayoutNode = { type: 'tile', id: 't1', panels: ['p1'], active: 'p1' };
    // Pushed outside act, so the old DOM is still there when the click arrives, as before a commit.
    layoutPort.push(HOST_A, { ...layoutOf(false, without), layoutRevision: '2' as DecimalU64 });
    fireEvent.click(split);
    expect(chooser()).toBeNull();
    expect(picker()).toBeNull();
    expect(panelPort.creates).toHaveLength(0);
    await waitFor(() => expect(document.body.textContent).toMatch(/changed|stale|layout/i));
    expect(chooser()).toBeNull();
    expect(picker()).toBeNull();
  });

  it('a_refused_split_closes_the_picker_with_the_notice', async () => {
    const { layoutPort, panelPort } = await setup();
    fireEvent.click(tile('t1').getByRole('button', { name: 'Split down' }));
    choosePlugin();
    expect(picker()).not.toBeNull();
    act(() =>
      layoutPort.emit({ kind: 'error', hostId: HOST_A, request: '2' as DecimalU64, code: 'invalid_request', message: 'cannot split' }),
    );
    await waitFor(() => expect(picker()).toBeNull());
    expect(chooser()).toBeNull();
    expect(screen.getByText('cannot split')).toBeTruthy();
    expect(panelPort.creates).toHaveLength(0);
  });

  it('the_plus_opens_the_picker_for_its_tile', async () => {
    const { panelPort } = await setup();
    const add = plus('t2');
    expect(add.className).toBe('tile-add');
    expect(add.disabled).toBe(false);
    fireEvent.click(add);
    choosePlugin();
    const dialog = picker() as HTMLElement;
    expect(dialog).not.toBeNull();
    fireEvent.click(within(dialog).getByRole('button', { name: /Pull requests/ }));
    await waitFor(() => expect(panelPort.creates).toHaveLength(1));
    expect(panelPort.creates[0]).toMatchObject({ space: PATH, plugin: 'gh@1/prs', tile: 't2' });
  });

  it('the_palette_add_panel_entry_opens_it_for_the_focused_tile', async () => {
    const { panelPort } = await setup();
    openPalette();
    const option = await screen.findByRole('option', { name: /Add panel…/ });
    expect(option.getAttribute('data-palette-entry')).toBe('add-panel');
    fireEvent.click(option);
    expect(picker()).toBeNull();
    choosePlugin();
    const dialog = picker() as HTMLElement;
    expect(dialog).not.toBeNull();
    fireEvent.click(within(dialog).getByRole('button', { name: /Pull requests/ }));
    await waitFor(() => expect(panelPort.creates).toHaveLength(1));
    expect(panelPort.creates[0]?.tile).toBe('t1');
  });

  it('plus_and_palette_entry_are_disabled_or_absent_offline_and_read_only', async () => {
    const { layoutPort } = await setup({ readOnly: true });
    expect(plus('t1').disabled).toBe(true);
    expect(plus('t2').disabled).toBe(true);
    openPalette();
    await screen.findByRole('dialog', { name: 'Command palette' });
    expect(screen.queryByRole('option', { name: /Add panel…/ })).toBeNull();
    fireEvent.keyDown(screen.getByRole('combobox'), { key: 'Escape' });
    act(() => layoutPort.push(HOST_A, layoutOf(false)));
    await waitFor(() => expect(plus('t1').disabled).toBe(false));
    act(() => layoutPort.emit({ kind: 'disconnected', hostId: HOST_A }));
    await waitFor(() => expect(plus('t1').disabled).toBe(true));
    openPalette();
    await screen.findByRole('dialog', { name: 'Command palette' });
    expect(screen.queryByRole('option', { name: /Add panel…/ })).toBeNull();
  });

  it('split_in_a_read_only_layout_splits_without_a_chooser_or_picker', async () => {
    const { layoutPort } = await setup({ readOnly: true });
    const before = layoutPort.calls.length;
    fireEvent.click(tile('t2').getByRole('button', { name: 'Split right' }));
    expect(layoutPort.calls.length).toBe(before + 1);
    expect(layoutPort.calls.at(-1)).toMatchObject({ kind: 'mutate', ops: [{ op: 'split_tile', tile: 't2' }] });
    expect(chooser()).toBeNull();
    expect(picker()).toBeNull();
  });
});

describe('App panel picker focus', () => {
  it('a_space_plugins_push_opens_nothing_and_moves_no_focus', async () => {
    const { panelPort } = await setup();
    const add = plus('t1');
    add.focus();
    act(() => panelPort.emitSpacePlugins(HOST_A, { ...listing, release: undefined } as SpacePlugins));
    expect(chooser()).toBeNull();
    expect(picker()).toBeNull();
    expect(document.activeElement).toBe(add);
  });

  it('the_picker_takes_focus_only_from_its_gesture_and_returns_it_on_cancel', async () => {
    await setup();
    expect(picker()).toBeNull();
    const add = plus('t2');
    add.focus();
    fireEvent.click(add);
    choosePlugin();
    const dialog = picker() as HTMLElement;
    expect(dialog.contains(document.activeElement)).toBe(true);
    fireEvent.click(within(dialog).getByRole('button', { name: 'Cancel' }));
    expect(picker()).toBeNull();
    expect(document.activeElement).toBe(add);
  });

  it('after_placement_the_focus_goes_to_the_target_tiles_plus_as_the_dialog_closes_and_the_tile_focus_follows_pending_focus_with_no_later_dom_focus_move', async () => {
    const { panelPort, layoutPort } = await setup();
    const add = plus('t2');
    add.focus();
    fireEvent.click(add);
    choosePlugin();
    fireEvent.click(within(picker() as HTMLElement).getByRole('button', { name: /Pull requests/ }));
    await waitFor(() => expect(panelPort.creates).toHaveLength(1));
    fireEvent.click(tile('t1').getByRole('tab'));
    const focusedTile = () => document.querySelector('[data-tile-id][aria-current="true"]')?.getAttribute('data-tile-id');
    expect(focusedTile()).toBe('t1');
    await act(async () => panelPort.creates[0]?.resolve('gh-prs'));
    expect(picker()).toBeNull();
    expect(document.activeElement).toBe(plus('t2'));
    expect(focusedTile()).toBe('t1');
    const root: LayoutNode = {
      ...twoTiles,
      b: { type: 'tile', id: 't2', panels: ['p2', 'gh-prs'], active: 'p2' },
    } as LayoutNode;
    act(() => layoutPort.push(HOST_A, { ...layoutOf(false, root), layoutRevision: '2' as DecimalU64 }));
    await waitFor(() => expect(focusedTile()).toBe('t2'));
    expect(document.activeElement).toBe(plus('t2'));
  });

  it('after_placement_with_the_layout_already_pushed_the_tile_takes_the_focus_and_shows_the_panel', async () => {
    const { panelPort, layoutPort } = await setup();
    const add = plus('t2');
    add.focus();
    fireEvent.click(add);
    choosePlugin();
    fireEvent.click(within(picker() as HTMLElement).getByRole('button', { name: /Pull requests/ }));
    await waitFor(() => expect(panelPort.creates).toHaveLength(1));
    fireEvent.click(tile('t1').getByRole('tab'));
    const focusedTile = () => document.querySelector('[data-tile-id][aria-current="true"]')?.getAttribute('data-tile-id');
    expect(focusedTile()).toBe('t1');
    const root: LayoutNode = {
      ...twoTiles,
      b: { type: 'tile', id: 't2', panels: ['p2', 'gh-prs'], active: 'p2' },
    } as LayoutNode;
    act(() => layoutPort.push(HOST_A, { ...layoutOf(false, root), layoutRevision: '2' as DecimalU64 }));
    await act(async () => panelPort.creates[0]?.resolve('gh-prs'));
    expect(picker()).toBeNull();
    expect(focusedTile()).toBe('t2');
    expect(tile('t2').getByRole('tab', { selected: true }).getAttribute('data-panel-id')).toBe('gh-prs');
    expect(document.activeElement).toBe(plus('t2'));
  });

  it('a_layout_tab_chosen_while_a_panel_is_placed_stands_after_the_reply', async () => {
    const { panelPort, layoutPort } = await setup();
    const tabs = (root: LayoutNode, revision: string): LayoutSnapshot => ({
      ...layoutOf(false, root), layoutRevision: revision as DecimalU64,
      tabs: [
        { id: 'main', name: null, root },
        { id: 'other', name: 'Other', root: { type: 'tile', id: 't9', panels: ['p9'], active: 'p9' } },
      ],
    });
    act(() => layoutPort.push(HOST_A, tabs(twoTiles, '2')));
    fireEvent.click(plus('t2'));
    choosePlugin();
    fireEvent.click(within(picker() as HTMLElement).getByRole('button', { name: /Pull requests/ }));
    await waitFor(() => expect(panelPort.creates).toHaveLength(1));
    fireEvent.click(screen.getByRole('tab', { name: 'Other' }), { detail: 1 });
    await waitFor(() => expect(picker()).toBeNull());
    const focus = document.activeElement;
    await act(async () => panelPort.creates[0]?.resolve('gh-prs'));
    const placed = { ...twoTiles, b: { type: 'tile', id: 't2', panels: ['p2', 'gh-prs'], active: 'p2' } } as LayoutNode;
    act(() => layoutPort.push(HOST_A, tabs(placed, '3')));
    await act(async () => {});
    const focusedTile = () => document.querySelector('[data-tile-id][aria-current="true"]')?.getAttribute('data-tile-id');
    expect(focusedTile()).toBe('t9');
    expect(document.activeElement).toBe(focus);
    // Nor does it decide what the tab it was left in shows.
    fireEvent.click(screen.getByRole('tab', { name: 'Tab 1' }), { detail: 1 });
    expect(tile('t2').getByRole('tab', { selected: true }).getAttribute('data-panel-id')).toBe('p2');
  });

  it('cmd_k_does_not_open_the_palette_over_the_picker', async () => {
    await setup();
    fireEvent.click(plus('t1'));
    choosePlugin();
    expect(picker()).not.toBeNull();
    openPalette();
    expect(screen.queryByRole('dialog', { name: 'Command palette' })).toBeNull();
    expect(picker()).not.toBeNull();
  });
});
