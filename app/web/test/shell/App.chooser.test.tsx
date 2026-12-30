import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { type ClientState, defaultClientState } from '../../src/model/clientState';
import type { BackendView, HostsSnapshot } from '../../src/model/hosts';
import type { DecimalU64, HostId, TermId } from '../../src/model/ids';
import type { LayoutNode, LayoutSnapshot } from '../../src/model/layout';
import type { PanelSummary, PanelsEvent, SettingsListing, SpacePlugins } from '../../src/model/panels';
import { describeRequest } from '../../src/model/tileChooser';
import { ACTIVE_TERMINAL_TAB, terminalTabId } from '../../src/model/terminalTabs';
import { App } from '../../src/shell/App';
import { fakeXtermFactory } from '../support/fakeXterm';
import { MemoryClientStatePort } from '../support/memoryClientStatePort';
import { MemoryHostsPort } from '../support/memoryHostsPort';
import { MemoryLayoutPort, oneTab } from '../support/memoryLayoutPort';
import { MemoryPanelPort } from '../support/memoryPanelPort';
import { MemoryPromptPort } from '../support/memoryPromptPort';
import { MemorySpawnPort } from '../support/memorySpawnPort';
import { MemoryTerminalPort } from '../support/memoryTerminalPort';
import { HOST_A, HOST_B, agent, host, snapshot, space, terminal } from '../support/snapshots';
import { installTerminalDom } from '../support/terminalDom';

const PATH = '/src/alpha';
const OTHER = '/src/other';
const INSTANCE = 'core-a';
const BACKEND: BackendView = { id: 'herdr-core', instance: INSTANCE };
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

const pin = (id: string): string => {
  const tab = terminalTabId(INSTANCE, id as TermId);
  if (tab === null) throw new Error('no tab ID');
  return tab;
};

const CLAUDE = terminal('a1', 'claude', 'claude', 'idle', agent('idle'));
const SHELL = terminal('sh1', 'zsh', 'zsh', 'idle');
const OTHER_AGENT = terminal('o1', 'codex', 'codex', 'idle', agent('idle'));

function hostsOf(
  over: { terminals?: ReturnType<typeof terminal>[]; second?: boolean; revision?: string; backend?: BackendView | null } = {},
) {
  const hosts = [
    host(
      'mac',
      HOST_A,
      connected,
      [space(HOST_A, PATH, over.terminals ?? [CLAUDE, SHELL]), space(HOST_A, OTHER, [OTHER_AGENT])],
      over.backend === undefined ? BACKEND : over.backend,
    ),
  ];
  if (over.second === true) hosts.push(host('box', HOST_B, connected, [], BACKEND));
  return snapshot(hosts, over.revision ?? '1');
}

function layoutOf(root: LayoutNode, revision = '1', readOnly = false): LayoutSnapshot {
  return { space: PATH, layoutRevision: revision as DecimalU64, tabs: oneTab(root), readOnly, error: null, dropped: null };
}

const t1: LayoutNode = { type: 'tile', id: 't1', panels: [ACTIVE_TERMINAL_TAB], active: ACTIVE_TERMINAL_TAB };
const t2: LayoutNode = { type: 'tile', id: 't2', panels: ['p2'], active: 'p2' };
const twoTiles: LayoutNode = { type: 'split', dir: 'h', ratio: 0.5, a: t1, b: t2 };
const splitRoot: LayoutNode = {
  type: 'split',
  dir: 'h',
  ratio: 0.5,
  a: {
    type: 'split',
    dir: 'v',
    ratio: 0.5,
    a: t1,
    b: { type: 'tile', id: 't-new', panels: [], active: null },
  },
  b: t2,
};

function summary(id: string): PanelSummary {
  return { id, title: null, renderer: 'markdown', revision: '1' as DecimalU64, state: 'validated', error: null, createdBy: null, lifetime: 'persistent' };
}

const listEvent = (): PanelsEvent => ({
  kind: 'list', nativeSession: '1' as DecimalU64,
  hostId: HOST_A,
  request: null,
  list: { space: PATH, panels: [summary('p2')], closedPanels: [], skipped: [], error: null },
});

function saved(): ClientState {
  return {
    ...defaultClientState(),
    lastSpace: { spaceId: PATH, selectedAtMs: '5' as DecimalU64 },
    spaces: {
      [PATH]: { spaceId: PATH, focusedTile: 't1', activeTerminal: 'a1' as TermId, activeTabs: {} },
    },
  };
}

interface Setup {
  hosts?: HostsSnapshot;
  root?: LayoutNode;
  withSpawn?: boolean;
  withPrompt?: boolean;
}

async function setup({ hosts = hostsOf(), root = twoTiles, withSpawn = false, withPrompt = true }: Setup = {}) {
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
  const hostsPort = new MemoryHostsPort(hosts);
  const clientStatePort = new MemoryClientStatePort(new Map<HostId, ClientState>([[HOST_A, saved()]]));
  const promptPort = new MemoryPromptPort();
  const spawnPort = new MemorySpawnPort(INSTANCE);
  const terminalPort = new MemoryTerminalPort();
  render(
    <App
      terminalPort={terminalPort}
      createAdapter={fakeXtermFactory().factory}
      port={hostsPort}
      clientStatePort={clientStatePort}
      layoutPort={layoutPort}
      panelPort={panelPort}
      newTileId={() => 't-new'}
      {...(withSpawn ? { spawnPort } : {})}
      {...(withPrompt ? { promptPort } : {})}
    />,
  );
  await waitFor(() => expect(layoutPort.calls).toHaveLength(1));
  await waitFor(() => expect(panelPort.listenerCount()).toBe(2));
  act(() => layoutPort.push(HOST_A, layoutOf(root)));
  act(() => panelPort.emit(listEvent()));
  act(() => panelPort.emitSpacePlugins(HOST_A, listing));
  await waitFor(() => expect(document.querySelector('[data-tile-id="t2"]')).not.toBeNull());
  await act(async () => {});
  return { panelPort, layoutPort, hostsPort, clientStatePort, promptPort, spawnPort, terminalPort };
}

const tile = (id: string) => within(document.querySelector(`[data-tile-id="${id}"]`) as HTMLElement);
const plus = (id: string) => tile(id).getByRole('button', { name: 'Add panel' }) as HTMLButtonElement;
const chooser = () => screen.queryByRole('dialog', { name: 'Add to this tile' });
const picker = () => screen.queryByRole('dialog', { name: 'Add a panel' });
const option = (key: string) =>
  document.querySelector<HTMLElement>(`[data-chooser-option="${key}"]`) as HTMLElement;
const isDisabled = (el: HTMLElement) => el.getAttribute('aria-disabled') === 'true';
const bodyOf = (id: string) => document.querySelector(`[data-tile-id="${id}"] .tile-body`) as HTMLElement;
const openPalette = () => fireEvent.keyDown(window, { key: 'k', metaKey: true });
const inputsTyped = (port: MemoryTerminalPort) => port.streams.flatMap((stream) => stream.commands('input'));

/** The user clicks the first tile's agent terminal, which makes it the space's last-focused agent. */
function clickAgentTile() {
  fireEvent.click(bodyOf('t1'));
}

async function toDescribe(text = 'a burndown chart') {
  fireEvent.click(option('describe'), { detail: 1 });
  fireEvent.change(screen.getByRole('textbox', { name: 'Describe the panel you want' }), { target: { value: text } });
}

const send = async () => {
  await act(async () => {
    fireEvent.click(within(chooser() as HTMLElement).getByRole('button', { name: 'Send' }));
  });
};

beforeEach(() => {
  installTerminalDom();
});

afterEach(() => {
  vi.useRealTimers();
  cleanup();
  document.body.innerHTML = '';
});

describe('App tile chooser entries', () => {
  it('split_right_split_down_and_plus_open_the_same_chooser', async () => {
    const { layoutPort } = await setup();
    expect(chooser()).toBeNull();
    fireEvent.click(tile('t2').getByRole('button', { name: 'Split right' }));
    expect(chooser()).not.toBeNull();
    expect(picker()).toBeNull();
    expect(layoutPort.calls.at(-1)).toMatchObject({
      kind: 'mutate',
      ops: [{ op: 'split_tile', tile: 't2', dir: 'h', newTile: 't-new' }],
    });
    fireEvent.click(within(chooser() as HTMLElement).getByRole('button', { name: 'Cancel' }));
    expect(chooser()).toBeNull();
    fireEvent.click(tile('t1').getByRole('button', { name: 'Split down' }));
    expect(chooser()).not.toBeNull();
    fireEvent.click(within(chooser() as HTMLElement).getByRole('button', { name: 'Cancel' }));
    fireEvent.click(plus('t2'));
    const dialog = chooser() as HTMLElement;
    expect(dialog).not.toBeNull();
    expect(within(dialog).getAllByRole('button').filter((b) => b.hasAttribute('data-chooser-option'))).toHaveLength(3);
  });

  it('the_palette_add_panel_entry_opens_the_chooser_for_the_focused_tile', async () => {
    const { panelPort } = await setup();
    openPalette();
    const entry = await screen.findByRole('option', { name: /Add panel…/ });
    expect(entry.getAttribute('data-palette-entry')).toBe('add-panel');
    fireEvent.click(entry);
    expect(chooser()).not.toBeNull();
    expect(picker()).toBeNull();
    fireEvent.click(option('plugin'), { detail: 1 });
    fireEvent.click(within(picker() as HTMLElement).getByRole('button', { name: /Pull requests/ }));
    await waitFor(() => expect(panelPort.creates).toHaveLength(1));
    expect(panelPort.creates[0]?.tile).toBe('t1');
  });

  it('the_chooser_is_dropped_when_the_layout_stops_being_editable', async () => {
    const { layoutPort } = await setup();
    fireEvent.click(plus('t2'));
    expect(chooser()).not.toBeNull();
    act(() => layoutPort.push(HOST_A, layoutOf(twoTiles, '2', true)));
    await waitFor(() => expect(chooser()).toBeNull());
  });

  it('a_refused_split_closes_the_chooser_with_the_notice', async () => {
    const { layoutPort } = await setup();
    fireEvent.click(tile('t1').getByRole('button', { name: 'Split down' }));
    expect(chooser()).not.toBeNull();
    act(() =>
      layoutPort.emit({ kind: 'error', hostId: HOST_A, request: '2' as DecimalU64, code: 'invalid_request', message: 'cannot split' }),
    );
    await waitFor(() => expect(chooser()).toBeNull());
    expect(screen.getByText('cannot split')).toBeTruthy();
  });

  it('the_target_is_the_split_tile_or_the_plus_tile', async () => {
    const { layoutPort, panelPort, promptPort } = await setup();
    clickAgentTile();
    fireEvent.click(tile('t1').getByRole('button', { name: 'Split down' }));
    // The new tile is only proposed: nothing is placed or sent until the layout holds it.
    await toDescribe();
    expect(within(chooser() as HTMLElement).getByText('Waiting for the new tile…')).toBeTruthy();
    await send();
    expect(promptPort.calls).toHaveLength(0);
    act(() => layoutPort.push(HOST_A, layoutOf(splitRoot, '2'), '2' as DecimalU64));
    await waitFor(() => expect(within(chooser() as HTMLElement).queryByText('Waiting for the new tile…')).toBeNull());
    await send();
    expect(promptPort.calls[0]?.text).toBe(describeRequest('t-new', 'a burndown chart'));

    fireEvent.click(plus('t2'));
    fireEvent.click(option('plugin'), { detail: 1 });
    fireEvent.click(within(picker() as HTMLElement).getByRole('button', { name: /Pull requests/ }));
    await waitFor(() => expect(panelPort.creates).toHaveLength(1));
    expect(panelPort.creates[0]?.tile).toBe('t2');
  });

  it('plugin_is_enabled_with_an_empty_listing_and_opens_the_picker', async () => {
    const { panelPort } = await setup();
    act(() => panelPort.emitSpacePlugins(HOST_A, { ...listing, plugins: [] }));
    fireEvent.click(plus('t2'));
    expect(isDisabled(option('plugin'))).toBe(false);
    fireEvent.click(option('plugin'), { detail: 1 });
    expect(chooser()).toBeNull();
    const dialog = picker() as HTMLElement;
    expect(within(dialog).getByText(/No plugins installed/)).toBeTruthy();
    expect(dialog.querySelector('[data-picker-option="combine@1/events"]')).not.toBeNull();
  });

  it('the_chooser_is_dropped_on_a_space_change', async () => {
    await setup();
    fireEvent.click(plus('t2'));
    expect(chooser()).not.toBeNull();
    fireEvent.click(screen.getByRole('button', { name: 'other' }));
    await waitFor(() => expect(chooser()).toBeNull());
  });

  it('the_chooser_is_dropped_when_the_host_disconnects', async () => {
    const { hostsPort, layoutPort } = await setup();
    fireEvent.click(plus('t2'));
    expect(chooser()).not.toBeNull();
    act(() => hostsPort.setConnection('mac', { kind: 'reconnecting', attempt: 1 }));
    act(() => layoutPort.emit({ kind: 'disconnected', hostId: HOST_A }));
    await waitFor(() => expect(chooser()).toBeNull());
  });

  it('a_split_chooser_hands_its_wait_to_the_picker_until_the_tile_is_acknowledged', async () => {
    const { layoutPort, panelPort } = await setup();
    fireEvent.click(tile('t1').getByRole('button', { name: 'Split down' }));
    fireEvent.click(option('plugin'), { detail: 1 });
    expect(chooser()).toBeNull();
    const dialog = picker() as HTMLElement;
    expect(within(dialog).getByText(/Waiting for the new tile/)).toBeTruthy();
    act(() => layoutPort.push(HOST_A, layoutOf(splitRoot, '2'), '2' as DecimalU64));
    await waitFor(() => expect(within(dialog).queryByText(/Waiting for the new tile/)).toBeNull());
    fireEvent.click(within(dialog).getByRole('button', { name: /Pull requests/ }));
    await waitFor(() => expect(panelPort.creates).toHaveLength(1));
    expect(panelPort.creates[0]?.tile).toBe('t-new');
  });
});

describe('App tile chooser Herdr terminal', () => {
  async function spawnShell(over: Setup = {}, fakeTimers = false, openFrom: () => void = () => fireEvent.click(plus('t2'))) {
    const view = await setup({ withSpawn: true, ...over });
    view.spawnPort.setSpawned('sh2' as TermId);
    if (fakeTimers) vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
    openFrom();
    fireEvent.click(option('herdr'), { detail: 1 });
    await act(async () => {});
    const shell = fakeTimers
      ? screen.getByRole('button', { name: /^Shell/ })
      : await screen.findByRole('button', { name: /^Shell/ });
    expect(view.spawnPort.listCalls()).toHaveLength(1);
    await act(async () => {
      fireEvent.click(shell, { detail: 1 });
    });
    expect(view.spawnPort.spawnCalls()).toHaveLength(1);
    expect(chooser()).toBeNull();
    return view;
  }

  const withShell2 = () => hostsOf({ terminals: [CLAUDE, SHELL, terminal('sh2', 'zsh', 'zsh')], revision: '2' });

  it('herdr_lists_shell_and_templates_and_pins_the_new_terminal_in_the_target_tile', async () => {
    const { hostsPort, layoutPort, clientStatePort } = await spawnShell();
    const mutationsBefore = layoutPort.calls.length;
    // Not listed yet: nothing is pinned.
    expect(layoutPort.calls).toHaveLength(mutationsBefore);
    act(() => hostsPort.push(withShell2()));
    await waitFor(() =>
      expect(layoutPort.calls.at(-1)).toMatchObject({
        kind: 'mutate',
        ops: [{ op: 'add_panel', panel: pin('sh2'), tile: 't2' }],
      }),
    );
    await waitFor(() =>
      expect(
        clientStatePort.writes.some(
          (write) =>
            write.kind === 'space' &&
            write.state.focusedTile === 't2' &&
            write.state.activeTabs['t2'] === pin('sh2'),
        ),
      ).toBe(true),
    );
  });

  it('herdr_pins_the_new_terminal_into_a_splits_new_tile', async () => {
    const view = await setup({ withSpawn: true });
    view.spawnPort.setSpawned('sh2' as TermId);
    fireEvent.click(tile('t1').getByRole('button', { name: 'Split down' }));
    act(() => view.layoutPort.push(HOST_A, layoutOf(splitRoot, '2'), '2' as DecimalU64));
    await waitFor(() => expect(document.querySelector('[data-tile-id="t-new"]')).not.toBeNull());
    fireEvent.click(option('herdr'), { detail: 1 });
    await act(async () => {});
    const shell = await screen.findByRole('button', { name: /^Shell/ });
    await waitFor(() => expect(isDisabled(shell)).toBe(false));
    await act(async () => {
      fireEvent.click(shell, { detail: 1 });
    });
    act(() => view.hostsPort.push(withShell2()));
    await waitFor(() =>
      expect(view.layoutPort.calls.at(-1)).toMatchObject({
        kind: 'mutate',
        ops: [{ op: 'add_panel', panel: pin('sh2'), tile: 't-new' }],
      }),
    );
  });

  it('a_pin_the_host_never_lists_within_10_seconds_is_dropped', async () => {
    const { hostsPort, layoutPort, clientStatePort } = await spawnShell({}, true);
    const calls = layoutPort.calls.length;
    const writes = clientStatePort.writes.length;
    act(() => {
      vi.advanceTimersByTime(10_001);
    });
    vi.useRealTimers();
    act(() => hostsPort.push(withShell2()));
    await act(async () => {});
    expect(layoutPort.calls.slice(calls).some((call) => call.kind === 'mutate')).toBe(false);
    expect(
      clientStatePort.writes.slice(writes).some((write) => write.kind === 'space' && write.state.activeTerminal === 'sh2'),
    ).toBe(false);
  });

  /** A start that is out, asked for in t2 of the first of two layout tabs. */
  async function startOut() {
    const view = await setup({ withSpawn: true });
    const tabs = (root: LayoutNode, revision: string): LayoutSnapshot => ({
      ...layoutOf(root, revision),
      tabs: [
        ...oneTab(root),
        { id: 'other', name: 'Other', root: { type: 'tile', id: 't9', panels: ['p9'], active: 'p9' } },
      ],
    });
    act(() => view.layoutPort.push(HOST_A, tabs(twoTiles, '2')));
    view.spawnPort.deferSpawn();
    fireEvent.click(plus('t2'));
    fireEvent.click(option('herdr'), { detail: 1 });
    await act(async () => {});
    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: /^Shell/ }), { detail: 1 });
    });
    expect(view.spawnPort.pendingSpawnCount()).toBe(1);
    return { ...view, tabs };
  }
  const focusedTile = () => document.querySelector('[data-tile-id][aria-current="true"]')?.getAttribute('data-tile-id');

  it('a_start_whose_layout_tab_was_left_and_shown_again_stays_behind', async () => {
    const { layoutPort, hostsPort, spawnPort, tabs } = await startOut();
    for (const name of ['Other', 'Tab 1']) {
      fireEvent.click(screen.getByRole('tab', { name }), { detail: 1 });
      await act(async () => {});
    }
    expect(chooser()).not.toBeNull();
    await act(async () => spawnPort.resolveSpawn('sh2' as TermId));
    act(() => hostsPort.push(withShell2()));
    await act(async () => {});
    expect(layoutPort.calls.at(-1)).toMatchObject({ kind: 'mutate', ops: [{ op: 'add_panel', panel: pin('sh2'), tile: 't2' }] });
    const request = String(layoutPort.calls.filter(({ kind }) => kind === 'watch' || kind === 'mutate').length) as DecimalU64;
    const placed = { ...twoTiles, b: { type: 'tile', id: 't2', panels: ['p2', pin('sh2')], active: pin('sh2') } } as LayoutNode;
    act(() => layoutPort.push(HOST_A, tabs(placed, '3'), request));
    await act(async () => {});
    expect(tile('t2').getByRole('tab', { selected: true }).getAttribute('data-panel-id')).toBe('p2');
  });

  it('a_start_whose_layout_tab_was_closed_leaves_the_active_terminal_alone', async () => {
    const { layoutPort, hostsPort, clientStatePort, spawnPort } = await startOut();
    const other: LayoutNode = { type: 'tile', id: 't9', panels: [ACTIVE_TERMINAL_TAB], active: ACTIVE_TERMINAL_TAB };
    act(() => layoutPort.push(HOST_A, { ...layoutOf(other, '3'), tabs: [{ id: 'other', name: 'Other', root: other }] }));
    await act(async () => {});
    const shown = () => tile('t9').getByRole('tab', { selected: true }).textContent;
    const before = shown();
    expect(before).toContain('claude');
    const calls = layoutPort.calls.length;
    await act(async () => spawnPort.resolveSpawn('sh2' as TermId));
    expect(chooser()).toBeNull();
    act(() => hostsPort.push(withShell2()));
    await act(async () => {});
    expect(shown()).toBe(before);
    expect(clientStatePort.writes.some((write) => write.kind === 'space' && write.state.activeTerminal === 'sh2')).toBe(false);
    expect(layoutPort.calls).toHaveLength(calls);
  });

  it('a_layout_tab_chosen_while_a_start_is_out_stands_after_the_reply', async () => {
    const { layoutPort, hostsPort, spawnPort, tabs } = await startOut();
    fireEvent.click(screen.getByRole('tab', { name: 'Other' }), { detail: 1 });
    await act(async () => {});
    await act(async () => spawnPort.resolveSpawn('sh2' as TermId));
    expect(chooser()).toBeNull();
    const focus = document.activeElement;
    act(() => hostsPort.push(withShell2()));
    await act(async () => {});
    // It is placed where it was asked for.
    expect(layoutPort.calls.at(-1)).toMatchObject({ kind: 'mutate', ops: [{ op: 'add_panel', panel: pin('sh2'), tile: 't2' }] });
    const request = String(layoutPort.calls.filter(({ kind }) => kind === 'watch' || kind === 'mutate').length) as DecimalU64;
    const placed = { ...twoTiles, b: { type: 'tile', id: 't2', panels: ['p2', pin('sh2')], active: pin('sh2') } } as LayoutNode;
    act(() => layoutPort.push(HOST_A, tabs(placed, '3'), request));
    await act(async () => {});
    expect(focusedTile()).toBe('t9');
    expect(document.activeElement).toBe(focus);
    fireEvent.click(screen.getByRole('tab', { name: 'Tab 1' }), { detail: 1 });
    await act(async () => {});
    expect(tile('t2').getByRole('tab', { selected: true }).getAttribute('data-panel-id')).toBe('p2');
  });

  it('a_start_answered_after_the_space_was_left_places_nothing_and_closes_no_other_chooser', async () => {
    const { layoutPort, hostsPort, spawnPort, tabs } = await startOut();
    fireEvent.click(screen.getByRole('button', { name: /^other/ }), { detail: 1 });
    await act(async () => {});
    expect(chooser()).toBeNull();
    fireEvent.click(document.querySelector<HTMLElement>('.space-button:not([aria-current="true"])')!, { detail: 1 });
    act(() => layoutPort.push(HOST_A, tabs(twoTiles, '3')));
    await act(async () => {});
    fireEvent.click(plus('t1'));
    expect(chooser()).not.toBeNull();
    const calls = layoutPort.calls.length;
    await act(async () => spawnPort.resolveSpawn('sh2' as TermId));
    act(() => hostsPort.push(withShell2()));
    await act(async () => {});
    expect(chooser()).not.toBeNull();
    expect(layoutPort.calls).toHaveLength(calls);
  });

  it('herdr_falls_back_to_the_active_terminal_when_the_tile_is_gone', async () => {
    const { hostsPort, layoutPort, clientStatePort } = await spawnShell();
    act(() => layoutPort.push(HOST_A, layoutOf(t1, '2')));
    await waitFor(() => expect(document.querySelector('[data-tile-id="t2"]')).toBeNull());
    const calls = layoutPort.calls.length;
    act(() => hostsPort.push(withShell2()));
    await waitFor(() =>
      expect(
        clientStatePort.writes.some((write) => write.kind === 'space' && write.state.activeTerminal === 'sh2'),
      ).toBe(true),
    );
    expect(layoutPort.calls.slice(calls).some((call) => call.kind === 'mutate')).toBe(false);
  });
});

describe('App tile chooser pin and the backend instance', () => {
  const CORE_B: BackendView = { id: 'herdr-core', instance: 'core-b' };

  async function spawnOnCoreA() {
    const view = await setup({ withSpawn: true });
    view.spawnPort.setSpawned('sh2' as TermId);
    fireEvent.click(plus('t2'));
    fireEvent.click(option('herdr'), { detail: 1 });
    await act(async () => {});
    const shell = await screen.findByRole('button', { name: /^Shell/ });
    await act(async () => {
      fireEvent.click(shell, { detail: 1 });
    });
    expect(view.spawnPort.spawnCalls()).toHaveLength(1);
    return view;
  }

  const reusedOnCoreB = () =>
    hostsOf({ terminals: [CLAUDE, SHELL, terminal('sh2', 'zsh', 'zsh')], revision: '2', backend: CORE_B });

  it('a_pin_is_dropped_when_a_reconnect_lists_the_id_on_another_backend_instance', async () => {
    const { hostsPort, layoutPort, clientStatePort } = await spawnOnCoreA();
    const calls = layoutPort.calls.length;
    const writes = clientStatePort.writes.length;
    act(() => hostsPort.push(reusedOnCoreB()));
    await act(async () => {});
    expect(layoutPort.calls.slice(calls).some((call) => call.kind === 'mutate')).toBe(false);
    expect(clientStatePort.writes.slice(writes)).toEqual([]);
    // Listed again later on the same other instance: still nothing.
    act(() => hostsPort.push({ ...reusedOnCoreB(), revision: '3' as DecimalU64 }));
    await act(async () => {});
    expect(layoutPort.calls.slice(calls).some((call) => call.kind === 'mutate')).toBe(false);
  });

  it('the_pin_binds_the_spawn_replys_instance_not_the_one_listed_when_it_arrives', async () => {
    const view = await setup({ withSpawn: true });
    const { spawnPort, hostsPort, layoutPort, clientStatePort } = view;
    spawnPort.deferSpawn();
    fireEvent.click(plus('t2'));
    fireEvent.click(option('herdr'), { detail: 1 });
    await act(async () => {});
    const shell = await screen.findByRole('button', { name: /^Shell/ });
    await act(async () => {
      fireEvent.click(shell, { detail: 1 });
    });
    expect(spawnPort.pendingSpawnCount()).toBe(1);
    const calls = layoutPort.calls.length;
    const writes = clientStatePort.writes.length;
    act(() => hostsPort.push(hostsOf({ terminals: [CLAUDE, SHELL], revision: '2', backend: CORE_B })));
    act(() => spawnPort.resolveSpawn('sh2' as TermId, 0, INSTANCE));
    act(() => hostsPort.push({ ...reusedOnCoreB(), revision: '3' as DecimalU64 }));
    await act(async () => {});
    expect(layoutPort.calls.slice(calls).some((call) => call.kind === 'mutate')).toBe(false);
    expect(
      clientStatePort.writes.slice(writes).some((write) => write.kind === 'space' && write.state.activeTerminal === 'sh2'),
    ).toBe(false);
  });

  it('the_pin_carries_the_replys_instance_to_its_tab', async () => {
    const view = await setup({ withSpawn: true });
    const { spawnPort, hostsPort, layoutPort } = view;
    spawnPort.deferSpawn();
    fireEvent.click(plus('t2'));
    fireEvent.click(option('herdr'), { detail: 1 });
    await act(async () => {});
    const shell = await screen.findByRole('button', { name: /^Shell/ });
    await act(async () => {
      fireEvent.click(shell, { detail: 1 });
    });
    act(() => spawnPort.resolveSpawn('sh2' as TermId, 0, INSTANCE));
    act(() => hostsPort.push(hostsOf({ terminals: [CLAUDE, SHELL, terminal('sh2', 'zsh', 'zsh')], revision: '2' })));
    await waitFor(() =>
      expect(layoutPort.calls.at(-1)).toMatchObject({
        kind: 'mutate',
        ops: [{ op: 'add_panel', panel: pin('sh2'), tile: 't2' }],
      }),
    );
  });

  it('the_rail_fallback_is_dropped_too_on_another_backend_instance', async () => {
    const { hostsPort, layoutPort, clientStatePort } = await spawnOnCoreA();
    act(() => layoutPort.push(HOST_A, layoutOf(t1, '2')));
    await waitFor(() => expect(document.querySelector('[data-tile-id="t2"]')).toBeNull());
    const writes = clientStatePort.writes.length;
    act(() => hostsPort.push(reusedOnCoreB()));
    await act(async () => {});
    expect(
      clientStatePort.writes.slice(writes).some((write) => write.kind === 'space' && write.state.activeTerminal === 'sh2'),
    ).toBe(false);
  });
});

describe('App tile chooser Describe', () => {
  it('describe_is_disabled_until_an_agent_tile_is_focused_by_click_or_keyboard', async () => {
    await setup();
    fireEvent.click(plus('t2'));
    expect(isDisabled(option('describe'))).toBe(true);
    expect(within(chooser() as HTMLElement).getByText('Click an agent terminal first')).toBeTruthy();
    fireEvent.click(within(chooser() as HTMLElement).getByRole('button', { name: 'Cancel' }));

    // A tile that shows no agent records nothing.
    fireEvent.click(bodyOf('t2'));
    fireEvent.click(plus('t2'));
    expect(isDisabled(option('describe'))).toBe(true);
    fireEvent.click(within(chooser() as HTMLElement).getByRole('button', { name: 'Cancel' }));

    // Keyboard: focus enters the agent's tile.
    act(() => tile('t1').getByRole('tab').focus());
    fireEvent.click(plus('t2'));
    expect(isDisabled(option('describe'))).toBe(false);
    fireEvent.click(within(chooser() as HTMLElement).getByRole('button', { name: 'Cancel' }));
  });

  it('a_click_on_the_agent_tile_enables_describe', async () => {
    await setup();
    clickAgentTile();
    fireEvent.click(plus('t2'));
    expect(isDisabled(option('describe'))).toBe(false);
  });

  it('focus_the_chooser_hands_back_is_not_a_gesture_and_records_no_agent', async () => {
    await setup();
    fireEvent.click(plus('t2'));
    act(() => plus('t1').focus());
    fireEvent.click(within(chooser() as HTMLElement).getByRole('button', { name: 'Cancel' }));
    fireEvent.click(plus('t2'));
    expect(isDisabled(option('describe'))).toBe(true);
  });

  it('a_terminal_the_space_does_not_list_is_never_recorded', async () => {
    const pinned: LayoutNode = {
      type: 'split',
      dir: 'h',
      ratio: 0.5,
      a: t1,
      b: { type: 'tile', id: 't2', panels: [pin('o1')], active: pin('o1') },
    };
    await setup({ root: pinned });
    clickAgentTile();
    fireEvent.click(bodyOf('t2'));
    fireEvent.click(plus('t1'));
    expect(isDisabled(option('describe'))).toBe(false);
    expect(option('describe').textContent).toBe('Describe…Ask claude to build it');
  });

  it('nothing_is_recorded_while_the_backend_instance_is_unknown', async () => {
    const { hostsPort } = await setup({ hosts: hostsOf({ backend: null }) });
    clickAgentTile();
    act(() => hostsPort.push(hostsOf({ revision: '2' })));
    await act(async () => {});
    fireEvent.click(plus('t2'));
    expect(isDisabled(option('describe'))).toBe(true);
    expect(within(chooser() as HTMLElement).getByText('Click an agent terminal first')).toBeTruthy();
  });

  it('describe_sends_the_request_for_the_target_tile_to_the_last_focused_agent', async () => {
    const { promptPort } = await setup();
    clickAgentTile();
    const add = plus('t2');
    add.focus();
    fireEvent.click(add);
    await toDescribe();
    await send();
    expect(promptPort.calls).toEqual([
      {
        hostId: HOST_A,
        terminal: 'a1',
        text: describeRequest('t2', 'a burndown chart'),
        expected: { connectionNumber: '1', instance: INSTANCE },
      },
    ]);
    expect(chooser()).toBeNull();
  });

  describe('with two agent tiles', () => {
    const CODEX = terminal('a2', 'codex', 'codex', 'idle', agent('idle'));
    const bothAgents: LayoutNode = {
      type: 'split',
      dir: 'h',
      ratio: 0.5,
      a: t1,
      b: { type: 'tile', id: 't2', panels: [pin('a2')], active: pin('a2') },
    };
    const two = () => ({ hosts: hostsOf({ terminals: [CLAUDE, SHELL, CODEX] }), root: bothAgents });

    it('plus_on_one_agents_tile_after_clicking_the_other_names_and_sends_to_the_plus_tiles_agent', async () => {
      const { promptPort } = await setup(two());
      fireEvent.click(bodyOf('t2'));
      fireEvent.click(plus('t1'));
      expect(option('describe').textContent).toBe('Describe…Ask claude to build it');
      await toDescribe();
      expect(screen.getByText('Sends to claude')).toBeTruthy();
      await send();
      expect(promptPort.calls.map((call) => call.terminal)).toEqual(['a1']);
    });

    it('the_first_open_after_a_click_on_the_agents_own_tile_has_describe_enabled', async () => {
      await setup(two());
      fireEvent.click(plus('t1'));
      expect(isDisabled(option('describe'))).toBe(false);
      expect(option('describe').textContent).toBe('Describe…Ask claude to build it');
    });

    it('split_on_an_agents_tile_makes_that_agent_the_recipient', async () => {
      const { layoutPort, promptPort } = await setup(two());
      fireEvent.click(bodyOf('t2'));
      fireEvent.click(tile('t1').getByRole('button', { name: 'Split right' }));
      expect(option('describe').textContent).toBe('Describe…Ask claude to build it');
      act(() => layoutPort.push(HOST_A, layoutOf({ ...splitRoot, b: bothAgents.b }, '2')));
      await toDescribe();
      await send();
      expect(promptPort.calls.map((call) => call.terminal)).toEqual(['a1']);
    });

    it('a_recipient_that_changes_while_the_chooser_is_open_is_shown_and_needs_a_fresh_send', async () => {
      const { hostsPort, promptPort } = await setup(two());
      fireEvent.click(plus('t1'));
      await toDescribe();
      expect(screen.getByText('Sends to claude')).toBeTruthy();
      act(() =>
        hostsPort.push(hostsOf({ terminals: [CLAUDE, SHELL, CODEX], revision: '2', backend: { id: 'herdr-core', instance: 'core-b' } })),
      );
      await act(async () => {});
      await send();
      expect(promptPort.calls).toHaveLength(0);
      expect(chooser()).not.toBeNull();
      expect(screen.getByRole('alert')).toBeTruthy();
    });

    it('a_draft_survives_a_brief_loss_of_the_agents_status_and_sends_once_it_is_back', async () => {
      const { hostsPort, promptPort } = await setup(two());
      fireEvent.click(plus('t1'));
      await toDescribe();
      expect(screen.getByText('Sends to claude')).toBeTruthy();
      // Claude's status drops for a moment, and Send finds it gone.
      const bare = terminal('a1', 'claude', 'claude', 'idle');
      act(() => hostsPort.push(hostsOf({ terminals: [bare, SHELL, CODEX], revision: '2' })));
      await act(async () => {});
      await send();
      expect(promptPort.calls).toHaveLength(0);
      expect(screen.getByRole('alert').textContent).toBe('Click an agent terminal first');
      const sendButton = () => within(chooser() as HTMLElement).getByRole('button', { name: 'Send' });
      expect(isDisabled(sendButton())).toBe(true);
      // It comes back while the chooser is open: the same agent, the draft kept, Send works again.
      act(() => hostsPort.push(hostsOf({ terminals: [CLAUDE, SHELL, CODEX], revision: '3' })));
      await act(async () => {});
      expect(screen.getByText('Sends to claude')).toBeTruthy();
      expect(screen.queryByRole('alert')).toBeNull();
      expect((screen.getByRole('textbox') as HTMLTextAreaElement).value).toBe('a burndown chart');
      expect(isDisabled(sendButton())).toBe(false);
      expect(promptPort.calls).toHaveLength(0);
      await send();
      expect(promptPort.calls).toEqual([
        {
          hostId: HOST_A,
          terminal: 'a1',
          text: describeRequest('t1', 'a burndown chart'),
          expected: { connectionNumber: '1', instance: INSTANCE },
        },
      ]);
      expect(chooser()).toBeNull();
    });

    /** Describe for Claude with a draft, after a moment without its status made Send show the reason. */
    async function lostAtSend() {
      const view = await setup(two());
      fireEvent.click(plus('t1'));
      await toDescribe();
      const bare = terminal('a1', 'claude', 'claude', 'idle');
      act(() => view.hostsPort.push(hostsOf({ terminals: [bare, SHELL, CODEX], revision: '2' })));
      await act(async () => {});
      await send();
      expect(screen.getByRole('alert').textContent).toBe('Click an agent terminal first');
      return view;
    }

    /** Claude back with its status, on the host's connection `connection`. */
    function claudeBack(connection: string, revision: string) {
      const hosts = hostsOf({ terminals: [CLAUDE, SHELL, CODEX], revision });
      return { ...hosts, hosts: hosts.hosts.map((one) => ({ ...one, connectionNumber: connection as DecimalU64 })) };
    }

    const sendButton = () => within(chooser() as HTMLElement).getByRole('button', { name: 'Send' });

    it('a_pointer_press_begun_while_send_was_disabled_sends_nothing_when_claude_returns_on_another_connection', async () => {
      const { hostsPort, promptPort } = await lostAtSend();
      fireEvent.pointerDown(sendButton());
      act(() => hostsPort.push(claudeBack('2', '3')));
      await act(async () => {});
      expect(screen.getByRole('alert').textContent).toContain('It now goes to claude');
      fireEvent.pointerUp(sendButton());
      await act(async () => {
        fireEvent.click(sendButton(), { detail: 1 });
      });
      expect(promptPort.calls).toHaveLength(0);
      expect(chooser()).not.toBeNull();
      fireEvent.pointerDown(sendButton());
      await act(async () => {
        fireEvent.click(sendButton(), { detail: 1 });
      });
      expect(promptPort.calls.map((call) => [call.terminal, call.expected])).toEqual([
        ['a1', { connectionNumber: '2', instance: INSTANCE }],
      ]);
      expect(chooser()).toBeNull();
    });

    it('space_held_while_send_was_disabled_sends_nothing_on_keyup_after_claude_returns_on_another_connection', async () => {
      const { hostsPort, promptPort } = await lostAtSend();
      fireEvent.keyDown(sendButton(), { key: ' ' });
      act(() => hostsPort.push(claudeBack('2', '3')));
      await act(async () => {});
      expect(screen.getByRole('alert').textContent).toContain('It now goes to claude');
      await act(async () => {
        fireEvent.keyUp(sendButton(), { key: ' ' });
        fireEvent.click(sendButton(), { detail: 0 });
      });
      expect(promptPort.calls).toHaveLength(0);
      expect((screen.getByRole('textbox') as HTMLTextAreaElement).value).toBe('a burndown chart');
      // A fresh press sends.
      await act(async () => {
        fireEvent.keyDown(sendButton(), { key: ' ' });
        fireEvent.keyUp(sendButton(), { key: ' ' });
        fireEvent.click(sendButton(), { detail: 0 });
      });
      expect(promptPort.calls.map((call) => call.expected)).toEqual([{ connectionNumber: '2', instance: INSTANCE }]);
    });

    it('a_stale_pointer_release_sends_nothing_though_space_went_down_after_claude_returned_on_another_connection', async () => {
      const { hostsPort, promptPort } = await lostAtSend();
      fireEvent.pointerDown(sendButton());
      act(() => hostsPort.push(claudeBack('2', '3')));
      await act(async () => {});
      expect(screen.getByRole('alert').textContent).toContain('It now goes to claude');
      fireEvent.keyDown(sendButton(), { key: ' ' });
      fireEvent.pointerUp(sendButton());
      await act(async () => {
        fireEvent.click(sendButton(), { detail: 1 });
      });
      expect(promptPort.calls).toHaveLength(0);
      // The Space press began on the shown recipient: its release sends, once.
      await act(async () => {
        fireEvent.keyUp(sendButton(), { key: ' ' });
        fireEvent.click(sendButton(), { detail: 0 });
      });
      expect(promptPort.calls.map((call) => call.expected)).toEqual([{ connectionNumber: '2', instance: INSTANCE }]);
      expect(chooser()).toBeNull();
    });

    it.each([' ', 'Enter'])(
      'a_shift_released_during_a_held_%j_never_lets_its_release_send_after_claude_returns_on_another_connection',
      async (key) => {
        const { hostsPort, promptPort } = await lostAtSend();
        fireEvent.keyDown(sendButton(), { key });
        fireEvent.keyDown(sendButton(), { key: 'Shift' });
        act(() => hostsPort.push(claudeBack('2', '3')));
        await act(async () => {});
        expect(screen.getByRole('alert').textContent).toContain('It now goes to claude');
        fireEvent.keyUp(sendButton(), { key: 'Shift' });
        await act(async () => new Promise<void>((resolve) => setTimeout(resolve, 0)));
        await act(async () => {
          fireEvent.keyUp(sendButton(), { key });
          fireEvent.click(sendButton(), { detail: 0 });
        });
        expect(promptPort.calls).toHaveLength(0);
        expect(screen.getByRole('alert').textContent).toContain('It now goes to claude');
        // A fresh press sends, once.
        await act(async () => {
          fireEvent.keyDown(sendButton(), { key });
          if (key === ' ') fireEvent.keyUp(sendButton(), { key });
          fireEvent.click(sendButton(), { detail: 0 });
        });
        expect(promptPort.calls.map((call) => call.expected)).toEqual([{ connectionNumber: '2', instance: INSTANCE }]);
      },
    );

    it('a_pointer_press_dragged_off_send_never_counts_against_the_first_click_only_activation', async () => {
      const { hostsPort, promptPort } = await lostAtSend();
      fireEvent.pointerDown(sendButton());
      fireEvent.pointerUp(within(chooser() as HTMLElement).getByRole('heading', { name: 'Add to this tile' }));
      await act(async () => new Promise<void>((resolve) => setTimeout(resolve, 0)));
      act(() => hostsPort.push(claudeBack('1', '3')));
      await act(async () => {});
      expect(screen.getByText('Sends to claude')).toBeTruthy();
      await act(async () => {
        sendButton().click();
      });
      expect(promptPort.calls.map((call) => call.terminal)).toEqual(['a1']);
      expect(chooser()).toBeNull();
    });

    it('enter_held_while_send_was_disabled_sends_nothing_when_the_same_claude_returns', async () => {
      const { hostsPort, promptPort } = await lostAtSend();
      fireEvent.keyDown(sendButton(), { key: 'Enter' });
      act(() => hostsPort.push(claudeBack('1', '3')));
      await act(async () => {});
      expect(screen.getByText('Sends to claude')).toBeTruthy();
      // A keyboard click on the held key's release counts against the press begun while disabled.
      await act(async () => {
        fireEvent.keyUp(sendButton(), { key: 'Enter' });
        fireEvent.click(sendButton(), { detail: 0 });
      });
      expect(promptPort.calls).toHaveLength(0);
      expect(screen.getByRole('alert').textContent).toBe('Press Send again to send to claude.');
      await act(async () => {
        fireEvent.keyDown(sendButton(), { key: 'Enter' });
        fireEvent.click(sendButton(), { detail: 0 });
      });
      expect(promptPort.calls.map((call) => call.terminal)).toEqual(['a1']);
    });

    it('a_shown_recipient_lost_on_another_backend_instance_stays_unsent_when_the_listing_moves_on', async () => {
      const { hostsPort, promptPort } = await setup(two());
      fireEvent.click(plus('t1'));
      await toDescribe();
      const coreB = { id: 'herdr-core', instance: 'core-b' };
      act(() => hostsPort.push(hostsOf({ terminals: [CLAUDE, SHELL, CODEX], revision: '2', backend: coreB })));
      await act(async () => {});
      await send();
      expect(screen.getByRole('alert').textContent).toBe('Click an agent terminal first');
      // The remembered agent was on core-a: a later listing on core-b brings no recipient back.
      act(() => hostsPort.push(hostsOf({ terminals: [CLAUDE, SHELL, CODEX], revision: '3', backend: coreB })));
      await act(async () => {});
      await send();
      expect(promptPort.calls).toHaveLength(0);
      expect(screen.queryByText('Sends to claude')).toBeNull();
    });
  });

  it('a refusal that arrives before Send', async () => {
    const { hostsPort, promptPort } = await setup();
    clickAgentTile();
    fireEvent.click(plus('t2'));
    await toDescribe();
    const reason = "Combine can't type a prompt into this agent yet.";
    const refused = { ...CLAUDE, promptRefusal: reason };
    act(() => hostsPort.push(hostsOf({ terminals: [refused, SHELL], revision: '2' })));
    await act(async () => {});
    await send();
    expect(screen.getByRole('alert').textContent).toBe(reason);
    expect(promptPort.calls).toHaveLength(0);
    expect(isDisabled(within(chooser() as HTMLElement).getByRole('button', { name: 'Send' }))).toBe(true);
  });

  it('an_unsubmitted_request_stays_in_the_chooser_and_says_so', async () => {
    const { promptPort } = await setup();
    promptPort.setOutcome('unsubmitted');
    clickAgentTile();
    fireEvent.click(plus('t2'));
    await toDescribe();
    await send();
    expect(chooser()).not.toBeNull();
    expect(within(chooser() as HTMLElement).getByRole('alert').textContent).toBe(
      "Typed into claude, but no start was seen. It may still have arrived: look at its terminal.",
    );
  });

  it('describe_uses_the_prompt_port_and_no_terminal_input', async () => {
    const { promptPort, terminalPort } = await setup();
    clickAgentTile();
    await waitFor(() => expect(terminalPort.streams).toHaveLength(1));
    fireEvent.click(plus('t2'));
    await toDescribe('line one\nline two');
    await send();
    expect(promptPort.calls).toHaveLength(1);
    expect(inputsTyped(terminalPort)).toHaveLength(0);
  });

  it('without_a_prompt_port_describe_is_not_available', async () => {
    await setup({ withPrompt: false });
    clickAgentTile();
    fireEvent.click(plus('t2'));
    expect(isDisabled(option('describe'))).toBe(true);
    expect(within(chooser() as HTMLElement).getByText('Not available')).toBeTruthy();
  });

  it('the_chooser_names_the_receiving_agent', async () => {
    await setup();
    clickAgentTile();
    fireEvent.click(plus('t2'));
    expect(option('describe').textContent).toBe('Describe…Ask claude to build it');
  });

  it('the_chooser_names_the_host_too_when_there_is_more_than_one', async () => {
    await setup({ hosts: hostsOf({ second: true }) });
    clickAgentTile();
    fireEvent.click(plus('t2'));
    expect(option('describe').textContent).toBe('Describe…Ask claude on mac to build it');
  });
});

describe('App tile chooser focus', () => {
  it('the_chooser_takes_focus_only_from_its_gesture_and_returns_it_on_cancel', async () => {
    await setup();
    expect(chooser()).toBeNull();
    const add = plus('t2');
    add.focus();
    fireEvent.click(add);
    const dialog = chooser() as HTMLElement;
    expect(dialog.contains(document.activeElement)).toBe(true);
    fireEvent.click(within(dialog).getByRole('button', { name: 'Cancel' }));
    expect(chooser()).toBeNull();
    expect(document.activeElement).toBe(add);
  });

  it('a_sent_request_moves_focus_to_the_target_plus_never_into_the_terminal', async () => {
    const { promptPort, layoutPort } = await setup();
    clickAgentTile();
    await act(async () => {});
    const view = document.querySelector('.terminal-view') as HTMLElement;
    const inTerminal = document.createElement('button');
    view.append(inTerminal);

    // The focus was in the terminal when the chooser opened: it is never handed back there.
    inTerminal.focus();
    fireEvent.click(plus('t2'));
    await toDescribe();
    await send();
    expect(promptPort.calls).toHaveLength(1);
    expect(document.activeElement).toBe(plus('t2'));

    // The target tile goes while the chooser is open: the chooser is dropped, nothing is sent, and
    // the focus is still not handed into the terminal.
    inTerminal.focus();
    fireEvent.click(plus('t2'));
    await toDescribe();
    // The first tile keeps its place in the tree, so the focus probe stays in the document.
    const t3: LayoutNode = { type: 'tile', id: 't3', panels: ['p3'], active: 'p3' };
    act(() => layoutPort.push(HOST_A, layoutOf({ ...twoTiles, b: t3 } as LayoutNode, '2')));
    await waitFor(() => expect(document.querySelector('[data-tile-id="t2"]')).toBeNull());
    expect(inTerminal.isConnected).toBe(true);
    expect(chooser()).toBeNull();
    expect(promptPort.calls).toHaveLength(1);
    expect(document.activeElement).not.toBe(inTerminal);
    expect(document.querySelector('.terminal-view')?.contains(document.activeElement)).toBe(false);
  });

  it('cancel_returns_the_focus_to_a_terminal_the_palette_was_opened_from', async () => {
    await setup();
    await act(async () => {});
    const inTerminal = document.createElement('button');
    (document.querySelector('.terminal-view') as HTMLElement).append(inTerminal);
    inTerminal.focus();
    openPalette();
    fireEvent.click(await screen.findByRole('option', { name: /Add panel…/ }));
    const dialog = chooser() as HTMLElement;
    expect(dialog.contains(document.activeElement)).toBe(true);
    fireEvent.keyDown(dialog, { key: 'Escape' });
    expect(chooser()).toBeNull();
    expect(document.activeElement).toBe(inTerminal);
  });

  it('pushes_open_nothing_and_move_no_focus', async () => {
    const { panelPort, hostsPort, layoutPort } = await setup();
    const add = plus('t1');
    add.focus();
    act(() => panelPort.emitSpacePlugins(HOST_A, { ...listing }));
    act(() => hostsPort.push(hostsOf({ revision: '2' })));
    act(() => layoutPort.push(HOST_A, layoutOf(twoTiles, '2')));
    expect(chooser()).toBeNull();
    expect(picker()).toBeNull();
    expect(document.activeElement).toBe(add);
  });

  it('cmd_k_does_not_open_the_palette_over_the_chooser', async () => {
    await setup();
    fireEvent.click(plus('t1'));
    expect(chooser()).not.toBeNull();
    openPalette();
    expect(screen.queryByRole('dialog', { name: 'Command palette' })).toBeNull();
    expect(chooser()).not.toBeNull();
  });
});
