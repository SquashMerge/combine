import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { type ClientSpaceState, type ClientState, defaultClientState, emptySpaceState } from '../../src/model/clientState';
import type { BackendView, HostsSnapshot, TerminalSummary } from '../../src/model/hosts';
import type { DecimalU64, HostId, TermId } from '../../src/model/ids';
import type { LayoutNode, LayoutSnapshot, LayoutTab } from '../../src/model/layout';
import type { DetailView, PanelResultContent, PanelSummary, SpacePlugins } from '../../src/model/panels';
import { type JsonObject, parseDescriptor, parseResult } from '../../src/model/records';
import { ACTIVE_TERMINAL_TAB, terminalTabId } from '../../src/model/terminalTabs';
import '../../src/renderers/records/render';
import { App } from '../../src/shell/App';
import { fakeXtermFactory } from '../support/fakeXterm';
import { MemoryClientStatePort } from '../support/memoryClientStatePort';
import { MemoryHostsPort } from '../support/memoryHostsPort';
import { MemoryLayoutPort } from '../support/memoryLayoutPort';
import { holdDetailActivations, MemoryPanelPort, type HeldDetail } from '../support/memoryPanelPort';
import { MemorySpawnPort } from '../support/memorySpawnPort';
import {
  MemoryTerminalPort,
  type MemoryTerminalStream,
  attachedEvent,
  cursor,
  ownershipEvent,
  startedEvent,
} from '../support/memoryTerminalPort';
import { HOST_A, host, snapshot, space, terminal } from '../support/snapshots';
import { FakeResizeObserver, installTerminalDom } from '../support/terminalDom';

const ALPHA = '/src/alpha';
const BETA = '/src/beta';
const INSTANCE = 'core-a';
const BACKEND: BackendView = { id: 'herdr-core', instance: INSTANCE };
const TERMINALS = [terminal('term-1', 'build', 'make', 'running'), terminal('term-2', 'deploy', 'ship', 'idle')];
const BETA_TERMINALS = [terminal('term-3', 'shell', 'sh', 'running')];

const pin = (id: string): string => {
  const tab = terminalTabId(INSTANCE, id as TermId);
  if (tab === null) throw new Error('no tab ID');
  return tab;
};

function hostsOf(alpha: TerminalSummary[] = TERMINALS, revision = '1'): HostsSnapshot {
  return snapshot(
    [host('mac', HOST_A, { kind: 'connected' }, [space(HOST_A, ALPHA, alpha), space(HOST_A, BETA, BETA_TERMINALS)], BACKEND)],
    revision,
  );
}

function tile(id: string, panels: string[] = [], active: string | null = panels[0] ?? null): LayoutNode {
  return { type: 'tile', id, panels, active };
}

function split(a: LayoutNode, b: LayoutNode, ratio = 0.5): LayoutNode {
  return { type: 'split', dir: 'h', ratio, a, b };
}

const layoutTab = (id: string, root: LayoutNode, name: string | null = null): LayoutTab => ({ id, name, root });

function layoutOf(tabs: LayoutTab[], revision = '1', over: Partial<LayoutSnapshot> = {}): LayoutSnapshot {
  return {
    space: ALPHA, layoutRevision: revision as DecimalU64, tabs, readOnly: false, error: null, dropped: null, ...over,
  };
}

/** `main` holds p1 and p2 side by side; `Review` holds p3 and an empty tile. */
const MAIN = layoutTab('main', split(tile('t1', ['p1']), tile('t2', ['p2']), 0.25));
const REVIEW = layoutTab('lt-1', split(tile('r1', ['p3']), tile('r2'), 0.75), 'Review');
const TWO = [MAIN, REVIEW];

function summary(id: string): PanelSummary {
  return {
    id, title: id, renderer: 'markdown', revision: '1' as DecimalU64, state: 'validated', error: null, createdBy: null,
    lifetime: 'persistent',
  };
}

const PANELS = ['p1', 'p2', 'p3', 'p4'].map(summary);

function stored(over: Partial<ClientSpaceState> = {}): ClientState {
  return {
    ...defaultClientState(),
    lastSpace: { spaceId: ALPHA, selectedAtMs: '5' as DecimalU64 },
    spaces: { [ALPHA]: { ...emptySpaceState(ALPHA), activeTerminal: 'term-1' as TermId, ...over } },
  };
}

const plugins: SpacePlugins = {
  space: ALPHA,
  plugins: [],
  skipped: [],
  settings: { state: 'loaded', values: new Map(), reason: null },
};

async function mountApp({
  tabs = TWO,
  state = stored(),
  panels = new MemoryPanelPort(),
  summaries = PANELS,
}: { tabs?: LayoutTab[]; state?: ClientState; panels?: MemoryPanelPort; summaries?: PanelSummary[] } = {}) {
  panels.autoAnswer((panel) => ({
    space: ALPHA, id: panel, revision: '1' as DecimalU64, renderer: 'markdown', source: `# ${panel}`, state: 'validated',
    error: null,
  }));
  const hostsPort = new MemoryHostsPort(hostsOf());
  const layoutPort = new MemoryLayoutPort();
  const terminalPort = new MemoryTerminalPort();
  const clientStatePort = new MemoryClientStatePort(new Map<HostId, ClientState>([[HOST_A, state]]));
  const spawnPort = new MemorySpawnPort(INSTANCE);
  const fake = fakeXtermFactory();
  // The list that answers the watch is the authoritative one.
  let watch = null as DecimalU64 | null;
  layoutPort.onWatch = (_host, _space, request) => {
    watch = request;
  };
  render(
    <App
      port={hostsPort}
      clientStatePort={clientStatePort}
      layoutPort={layoutPort}
      terminalPort={terminalPort}
      panelPort={panels}
      spawnPort={spawnPort}
      createAdapter={fake.factory}
      newTileId={() => 't-new'}
      now={() => 9}
    />,
  );
  await waitFor(() => expect(layoutPort.listenerCount()).toBe(1));
  await waitFor(() => expect(layoutPort.calls).toHaveLength(1));
  await waitFor(() => expect(panels.listenerCount()).toBe(1));
  act(() => layoutPort.push(HOST_A, layoutOf(tabs)));
  act(() => panels.emit({
    kind: 'list', nativeSession: '1' as DecimalU64, hostId: HOST_A, request: watch,
    list: { space: ALPHA, panels: summaries, closedPanels: [], skipped: [], error: null },
  }));
  await act(async () => {});
  return { hostsPort, layoutPort, terminalPort, clientStatePort, spawnPort, panels, fake };
}

type Mounted = Awaited<ReturnType<typeof mountApp>>;

/** Another window's change, or the daemon's answer to this one. */
async function push(app: Mounted, tabs: LayoutTab[], revision = '2', over: Partial<LayoutSnapshot> = {}) {
  act(() => app.layoutPort.push(HOST_A, layoutOf(tabs, revision, over)));
  await act(async () => {});
}

const openPalette = () => fireEvent.keyDown(window, { key: 'k', metaKey: true });
const optionNamed = (label: string) =>
  screen.queryAllByRole('option').find((o) => o.querySelector('.label')?.textContent === label);

async function choose(label: string) {
  const option = optionNamed(label);
  if (option === undefined) throw new Error(`no option ${label}`);
  fireEvent.click(option);
  await act(async () => {});
}

async function goToTab(label: string) {
  openPalette();
  await choose(`Go to tab: ${label}`);
}

/** The labels of the palette's tab entries. */
function tabEntries(): string[] {
  openPalette();
  const labels = screen.getAllByRole('option')
    .map((option) => option.querySelector('.label')?.textContent ?? '')
    .filter((label) => label.startsWith('Go to tab: '));
  fireEvent.keyDown(screen.getByRole('combobox'), { key: 'Escape' });
  return labels;
}

const drawnTiles = () => [...document.querySelectorAll('[data-tile-id]')].map((node) => node.getAttribute('data-tile-id'));
const focusedTile = () =>
  document.querySelector('[data-tile-id][aria-current="true"]')?.getAttribute('data-tile-id');
const inTile = (id: string) => within(document.querySelector(`[data-tile-id="${id}"]`) as HTMLElement);
const panes = () => [...document.querySelectorAll<HTMLElement>('.split > .split-pane')].map((pane) => pane.style.flex);
const selectedPanel = (id: string) => inTile(id).getByRole('tab', { selected: true }).textContent;
const mutations = (app: Mounted) => app.layoutPort.calls.flatMap((call) => (call.kind === 'mutate' ? [call.ops] : []));
const written = (app: Mounted) => app.clientStatePort.stored(HOST_A).spaces[ALPHA];

async function clickPanelTab(tileId: string, name: string) {
  fireEvent.click(inTile(tileId).getByRole('tab', { name }));
  await act(async () => {});
}

async function focusTile(id: string) {
  fireEvent.click(document.querySelector(`[data-tile-id="${id}"] .tile-body`) as Element);
  await act(async () => {});
}

async function streams(app: Mounted, count: number): Promise<MemoryTerminalStream> {
  await waitFor(() => expect(app.terminalPort.streams).toHaveLength(count));
  return app.terminalPort.streams[count - 1] as MemoryTerminalStream;
}

function sizeTerminals(): void {
  act(() => {
    for (const view of document.querySelectorAll('.terminal-view')) FakeResizeObserver.resize(view, 800, 340);
  });
}

async function goLive(stream: MemoryTerminalStream, attachment: number, owner: number | null = null) {
  sizeTerminals();
  act(() => {
    stream.emit(attachedEvent(1, attachment));
    if (owner !== null) stream.emit(ownershipEvent(attachment, 4, owner));
    stream.emit(startedEvent(cursor(attachment, 1, 0)));
  });
  await act(async () => {});
}

beforeEach(() => {
  installTerminalDom();
});

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  (document.activeElement as HTMLElement | null)?.blur();
});

describe('App layout tabs: the shown tab', () => {
  it('shows the stored tab at app start, with its focus', async () => {
    const app = await mountApp({ state: stored({ shownTab: 'lt-1', focusedTile: 'r2', tabFocus: { main: 't2' } }) });
    expect(drawnTiles()).toEqual(['r1', 'r2']);
    expect(focusedTile()).toBe('r2');
    await goToTab('Tab 1');
    expect(focusedTile()).toBe('t2');
    expect(app.clientStatePort.writes.length).toBeGreaterThan(0);
  });

  it('writes neither field, and offers no switch, with one tab', async () => {
    const app = await mountApp({ tabs: [MAIN] });
    await focusTile('t2');
    expect(written(app)?.focusedTile).toBe('t2');
    expect(written(app)).not.toHaveProperty('shownTab');
    expect(written(app)).not.toHaveProperty('tabFocus');
    expect(tabEntries()).toEqual([]);
  });

  it('stores the shown tab once a layout has two', async () => {
    const app = await mountApp();
    expect(written(app)?.shownTab).toBe('main');
  });

  it('switching swaps the tree and keeps each tab\'s ratios, active panel tabs and focus', async () => {
    const both = layoutTab('main', split(tile('t1', ['p1', 'p4']), tile('t2', ['p2']), 0.25));
    const app = await mountApp({ tabs: [both, REVIEW] });
    await clickPanelTab('t1', 'p4');
    await focusTile('t2');
    expect(panes()).toEqual(['0.25 1 0px', '0.75 1 0px']);
    await goToTab('Review');
    expect(drawnTiles()).toEqual(['r1', 'r2']);
    expect(panes()).toEqual(['0.75 1 0px', '0.25 1 0px']);
    expect(focusedTile()).toBe('r1');
    await focusTile('r2');
    expect(written(app)).toMatchObject({ shownTab: 'lt-1', focusedTile: 'r2', tabFocus: { main: 't2' } });
    await goToTab('Tab 1');
    expect(panes()).toEqual(['0.25 1 0px', '0.75 1 0px']);
    expect(focusedTile()).toBe('t2');
    expect(selectedPanel('t1')).toContain('p4');
    expect(written(app)).toMatchObject({ shownTab: 'main', focusedTile: 't2', tabFocus: { 'lt-1': 'r2' } });
  });

  it('a switch ends the old terminal\'s attach and attaches once again, at the same position too', async () => {
    const app = await mountApp({
      tabs: [layoutTab('main', tile('t1', [pin('term-1')])), layoutTab('lt-1', tile('r1', [pin('term-1')]))],
    });
    const first = await streams(app, 1);
    await goLive(first, 7);
    await goToTab('Tab 2');
    const second = await streams(app, 2);
    expect(first.commands('close').length + first.commands('detach').length).toBeGreaterThan(0);
    await goLive(second, 8);
    expect(second.commands('attach')).toHaveLength(1);
    expect(app.terminalPort.streams).toHaveLength(2);
    expect(document.querySelectorAll('.terminal-view')).toHaveLength(1);
  });

  it('one tab becoming two remounts no terminal', async () => {
    const one = layoutTab('main', tile('t1', [pin('term-1')]));
    const app = await mountApp({ tabs: [one] });
    const stream = await streams(app, 1);
    await goLive(stream, 7);
    const view = document.querySelector('.terminal-view');
    await push(app, [one, layoutTab('lt-1', tile('r1'))]);
    expect(document.querySelector('.terminal-view')).toBe(view);
    expect(app.terminalPort.streams).toHaveLength(1);
    expect(stream.commands('close')).toEqual([]);
    expect(stream.commands('detach')).toEqual([]);
  });

  it('another window\'s add, rename and reorder show at once and leave the shown tab and focus alone', async () => {
    const app = await mountApp({ tabs: [MAIN] });
    await focusTile('t2');
    const added = layoutTab('lt-2', tile('n1'));
    await push(app, [added, MAIN], '2');
    expect(drawnTiles()).toEqual(['t1', 't2']);
    expect(focusedTile()).toBe('t2');
    await push(app, [REVIEW, { ...added, name: 'Notes' }, MAIN], '3');
    expect(drawnTiles()).toEqual(['t1', 't2']);
    expect(focusedTile()).toBe('t2');
    expect(tabEntries()).toEqual(['Go to tab: Review', 'Go to tab: Notes']);
    expect(written(app)).toMatchObject({ shownTab: 'main', focusedTile: 't2' });
  });

  it('a hidden tab closed elsewhere is gone, and its stored focus with it', async () => {
    const third = layoutTab('lt-2', tile('n1'));
    const app = await mountApp({
      tabs: [MAIN, REVIEW, third],
      state: stored({ shownTab: 'main', focusedTile: 't2', tabFocus: { 'lt-1': 'r2', 'lt-2': 'n1' } }),
    });
    await push(app, [MAIN, third]);
    expect(tabEntries()).toEqual(['Go to tab: Tab 2']);
    expect(written(app)?.tabFocus).toEqual({ 'lt-2': 'n1' });
    expect(focusedTile()).toBe('t2');
  });

  it('closing down to one tab leaves that tab\'s focus and neither field', async () => {
    const app = await mountApp({ state: stored({ shownTab: 'lt-1', focusedTile: 'r1', tabFocus: { main: 't2' } }) });
    await push(app, [MAIN]);
    expect(focusedTile()).toBe('t2');
    expect(written(app)?.focusedTile).toBe('t2');
    expect(written(app)).not.toHaveProperty('shownTab');
    expect(written(app)).not.toHaveProperty('tabFocus');
  });

  it('when the shown tab goes, the next one is shown, else the previous', async () => {
    const third = layoutTab('lt-2', tile('n1'));
    const app = await mountApp({ tabs: [MAIN, REVIEW, third] });
    await goToTab('Review');
    await push(app, [MAIN, third], '2');
    expect(drawnTiles()).toEqual(['n1']);
    await push(app, [MAIN], '3');
    expect(drawnTiles()).toEqual(['t1', 't2']);
  });

  it('a picker closes when the shown tab is closed elsewhere, and stays closed', async () => {
    const app = await mountApp();
    fireEvent.click(inTile('t1').getByRole('button', { name: 'Add panel' }), { detail: 1 });
    fireEvent.click(document.querySelector('[data-chooser-option="plugin"]') as HTMLElement, { detail: 1 });
    act(() => app.panels.emitSpacePlugins(HOST_A, plugins));
    await act(async () => {});
    expect(screen.queryByRole('dialog', { name: 'Add a panel' })).not.toBeNull();
    await push(app, [REVIEW]);
    expect(screen.queryByRole('dialog', { name: 'Add a panel' })).toBeNull();
    await push(app, TWO, '3');
    expect(screen.queryByRole('dialog', { name: 'Add a panel' })).toBeNull();
  });

  it('a chooser closes when the shown tab is closed elsewhere', async () => {
    const app = await mountApp();
    fireEvent.click(inTile('t1').getByRole('button', { name: 'Add panel' }), { detail: 1 });
    expect(screen.queryByRole('dialog', { name: 'Add to this tile' })).not.toBeNull();
    await push(app, [REVIEW]);
    expect(screen.queryByRole('dialog', { name: 'Add to this tile' })).toBeNull();
  });

  it('a move picker closes when the shown tab is closed elsewhere', async () => {
    const app = await mountApp();
    openPalette();
    await choose('Move panel to…');
    expect(screen.queryByRole('dialog')).not.toBeNull();
    await push(app, [REVIEW]);
    expect(screen.queryByRole('dialog')).toBeNull();
  });

  it('an invalid file keeps the last good tabs, which switch, and nothing is written to the layout', async () => {
    const app = await mountApp();
    await push(app, TWO, '2', { readOnly: true, error: 'layout.json is invalid' });
    await goToTab('Review');
    expect(drawnTiles()).toEqual(['r1', 'r2']);
    expect(written(app)?.shownTab).toBe('lt-1');
    expect(mutations(app)).toEqual([]);
  });

  it('a reconnect comes back to the same tab and takes no focus', async () => {
    const app = await mountApp({
      tabs: [layoutTab('main', tile('t1', [pin('term-1')])), layoutTab('lt-1', tile('r1', [pin('term-2')]))],
    });
    await goToTab('Tab 2');
    act(() => app.hostsPort.setConnection('mac', { kind: 'reconnecting', attempt: 1 }));
    act(() => app.layoutPort.emit({ kind: 'disconnected', hostId: HOST_A }));
    await act(async () => {});
    // Offline, the kept layout still switches.
    await goToTab('Tab 1');
    expect(drawnTiles()).toEqual(['t1']);
    await goToTab('Tab 2');
    expect(written(app)?.shownTab).toBe('lt-1');
    const before = document.activeElement;
    act(() => app.hostsPort.setConnection('mac', { kind: 'connected' }));
    await waitFor(() => expect(app.layoutPort.calls.filter((call) => call.kind === 'watch')).toHaveLength(2));
    await push(app, [layoutTab('main', tile('t1', [pin('term-1')])), layoutTab('lt-1', tile('r1', [pin('term-2')]))]);
    expect(drawnTiles()).toEqual(['r1']);
    await goLive(app.terminalPort.streams.at(-1)!, 8);
    expect(document.activeElement).toBe(before);
    expect(app.fake.instances.map((instance) => instance.focused)).not.toContain(true);
  });
});

describe('App layout tabs: what a switch ends', () => {
  it('a palette switch focuses no terminal and puts the focus back where it was', async () => {
    const app = await mountApp({
      tabs: [layoutTab('main', tile('t1', [pin('term-1')])), layoutTab('lt-1', tile('r1', [pin('term-2')]))],
    });
    await goLive(await streams(app, 1), 7);
    const rail = screen.getByRole('button', { name: 'alpha' });
    rail.focus();
    await goToTab('Tab 2');
    const second = await streams(app, 2);
    await goLive(second, 8, 99);
    expect(document.activeElement).toBe(rail);
    expect(app.fake.instances.map((instance) => instance.focused)).toEqual([false, false]);
    expect(second.commands('focus')).toEqual([]);
    expect(second.sent.filter((command) => command.op === 'requestOwnership')).toEqual([]);
  });

  it('a space click into a space whose shown tab has another id takes the focus and the input', async () => {
    const app = await mountApp();
    fireEvent.pointerDown(screen.getByRole('button', { name: 'beta' }));
    fireEvent.click(screen.getByRole('button', { name: 'beta' }), { detail: 1 });
    await waitFor(() => expect(app.layoutPort.calls.filter((call) => call.kind === 'watch')).toHaveLength(2));
    act(() => app.layoutPort.push(HOST_A, {
      ...layoutOf([layoutTab('lt-9', tile('b1', [pin('term-3')]))]), space: BETA,
    }));
    await act(async () => {});
    const stream = await streams(app, 1);
    await goLive(stream, 8, 99);
    expect(app.fake.instances.at(-1)?.focused).toBe(true);
    expect(stream.sent.filter((command) => command.op === 'requestOwnership')).toHaveLength(1);
  });

  it('a choice still waiting for its terminal takes nothing after the shown tab is closed elsewhere', async () => {
    const app = await mountApp({ tabs: [MAIN] });
    fireEvent.pointerDown(screen.getByRole('button', { name: 'beta' }));
    fireEvent.click(screen.getByRole('button', { name: 'beta' }), { detail: 1 });
    await waitFor(() => expect(app.layoutPort.calls.filter((call) => call.kind === 'watch')).toHaveLength(2));
    // The pinned tab waits for the host's terminal list, so the choice isn't settled yet.
    act(() => app.hostsPort.push(snapshot([host('mac', HOST_A, { kind: 'connected' }, [
      space(HOST_A, ALPHA, TERMINALS), space(HOST_A, BETA, BETA_TERMINALS),
    ], null)], '2')));
    const beta = (tabs: LayoutTab[], revision: string) =>
      act(() => app.layoutPort.push(HOST_A, { ...layoutOf(tabs, revision), space: BETA }));
    beta([layoutTab('main', tile('b1', [pin('term-3')])), layoutTab('lt-1', tile('b2', [pin('term-3')]))], '1');
    await act(async () => {});
    expect(app.terminalPort.streams).toHaveLength(0);
    beta([layoutTab('lt-1', tile('b2', [pin('term-3')]))], '2');
    await act(async () => {});
    act(() => app.hostsPort.push(hostsOf(TERMINALS, '3')));
    const stream = await streams(app, 1);
    await goLive(stream, 8, 99);
    expect(app.fake.instances.at(-1)?.focused).toBe(false);
    expect(stream.sent.filter((command) => command.op === 'requestOwnership')).toEqual([]);
  });

  it('a terminal chosen before a switch takes no input', async () => {
    const app = await mountApp({
      tabs: [layoutTab('main', tile('t1', [ACTIVE_TERMINAL_TAB])), layoutTab('lt-1', tile('r1', [ACTIVE_TERMINAL_TAB]))],
    });
    await goLive(await streams(app, 1), 7);
    fireEvent.change(screen.getByTestId('terminal-switcher'), { target: { value: 'term-2' } });
    await act(async () => {});
    const chosen = await streams(app, 2);
    await goToTab('Tab 2');
    const after = await streams(app, 3);
    await goLive(chosen, 8, 99);
    await goLive(after, 9, 99);
    for (const stream of [chosen, after]) {
      expect(stream.sent.filter((command) => command.op === 'requestOwnership')).toEqual([]);
    }
  });
});

describe('App layout tabs: work that finishes after a switch', () => {
  async function startShell(app: Mounted) {
    app.spawnPort.setSpawned('sh2' as TermId);
    fireEvent.click(inTile('t2').getByRole('button', { name: 'Add panel' }), { detail: 1 });
    fireEvent.click(document.querySelector('[data-chooser-option="herdr"]') as HTMLElement, { detail: 1 });
    await act(async () => {});
    const shell = await screen.findByRole('button', { name: /^Shell/ });
    await waitFor(() => expect(shell.getAttribute('aria-disabled')).not.toBe('true'));
    await act(async () => {
      fireEvent.click(shell, { detail: 1 });
    });
  }
  const listed = () => hostsOf([...TERMINALS, terminal('sh2', 'zsh', 'zsh', 'idle')], '2');

  it('a terminal started in one tab is pinned there silently once it is listed', async () => {
    const app = await mountApp({ state: stored({ focusedTile: 't1' }) });
    await startShell(app);
    await goToTab('Review');
    await focusTile('r2');
    const before = document.activeElement;
    act(() => app.hostsPort.push(listed()));
    await act(async () => {});
    expect(mutations(app)).toEqual([[{ op: 'add_panel', panel: pin('sh2'), tile: 't2' }]]);
    expect(written(app)).toMatchObject({
      shownTab: 'lt-1', focusedTile: 'r2', tabFocus: { main: 't2' }, activeTabs: { t2: pin('sh2') },
    });
    expect(drawnTiles()).toEqual(['r1', 'r2']);
    expect(document.activeElement).toBe(before);
  });

  it('a terminal whose tab was closed is pinned nowhere and made active', async () => {
    const app = await mountApp();
    await startShell(app);
    await goToTab('Review');
    await push(app, [REVIEW]);
    act(() => app.hostsPort.push(listed()));
    await waitFor(() => expect(written(app)?.activeTerminal).toBe('sh2'));
    expect(mutations(app).flat().filter((op) => op.op === 'add_panel' && op.panel === pin('sh2'))).toEqual([]);
  });

  it('a panel asked for in one tab that lands after a switch sets only that tab\'s focus', async () => {
    const app = await mountApp({ state: stored({ focusedTile: 't2' }) });
    openPalette();
    await choose('p4');
    expect(mutations(app)).toEqual([[{ op: 'add_panel', panel: 'p4', tile: 't2' }]]);
    await goToTab('Review');
    await push(app, [layoutTab('main', split(tile('t1', ['p1', 'p4'], 'p1'), tile('t2', ['p2']))), REVIEW]);
    expect(drawnTiles()).toEqual(['r1', 'r2']);
    expect(focusedTile()).toBe('r1');
    expect(written(app)).toMatchObject({
      shownTab: 'lt-1', focusedTile: 'r1', tabFocus: { main: 't1' }, activeTabs: { t1: 'p4' },
    });
  });

  it('showing a data panel of a hidden tab from the palette shows that tab', async () => {
    const app = await mountApp({ state: stored({ focusedTile: 't2' }) });
    openPalette();
    await choose('p3');
    expect(drawnTiles()).toEqual(['r1', 'r2']);
    expect(focusedTile()).toBe('r1');
    expect(written(app)).toMatchObject({ shownTab: 'lt-1', focusedTile: 'r1', tabFocus: { main: 't2' } });
    expect(mutations(app)).toEqual([]);
  });

  it('the palette\'s add panel entry and close entry act on the shown tab', async () => {
    const app = await mountApp({
      tabs: [layoutTab('main', tile('t1', [pin('term-1')])), layoutTab('lt-1', tile('r1', [pin('term-1')]))],
      state: stored({ shownTab: 'lt-1' }),
    });
    openPalette();
    await choose('Close panel');
    expect(mutations(app)).toEqual([[{ op: 'remove_panel', panel: pin('term-1'), tile: 'r1' }]]);
  });

  it('a rail terminal pinned only in a hidden tab is opened in the shown one, with no switch', async () => {
    const app = await mountApp({
      tabs: [layoutTab('main', tile('t1', [pin('term-2')])), layoutTab('lt-1', tile('r1'))],
      state: stored({ shownTab: 'lt-1' }),
    });
    fireEvent.click(document.querySelector('[data-term-id="term-2"] button') as Element);
    await act(async () => {});
    expect(mutations(app)).toEqual([[{ op: 'add_panel', panel: pin('term-2'), tile: 'r1' }]]);
    expect(drawnTiles()).toEqual(['r1']);
  });
});

describe('App layout tabs: a detail popup still pending', () => {
  const HASH = 'ab'.repeat(32);
  const kind = JSON.parse(readFileSync(
    resolve(import.meta.dirname, '../../../../crates/combined/src/core/kinds/issue-list.json'), 'utf8',
  )) as JsonObject;
  const record = {
    title: 'Zebra issue', url: 'https://github.com/other/repo/issues/7',
    ref: { backend: 'github', site: 'github.com', scope: 'other/repo', id: '7' },
    state: 'open', assignees: [], labels: [], updated_at: '2026-01-01T00:00:00Z',
  };
  const listPanel: PanelSummary = {
    ...summary('a'), renderer: 'records',
    plugin: {
      reference: 'a@1/list', kind: { id: 'a/list', hash: HASH }, manifestHash: 'manifest',
      refresh: { policy: 'manual', intervalSecs: null },
      announcement: {
        resultId: '10' as DecimalU64, generation: '1' as DecimalU64, targetGeneration: '1' as DecimalU64,
        descriptorHash: 'descriptor', recordType: 'plugin/items@1', bytes: 10, records: 1, errors: 0,
        recordsCapped: false, asOfMs: 1, finishedMs: 1, mark: 'current', freshPublication: true,
      },
    },
  };
  const views: readonly DetailView[] = [{
    panel: '@detail/2/0', title: 'Issue detail', state: 'fetching', error: null,
    plugin: { reference: 'linear@1/issue-detail', kind: null, manifestHash: null, refresh: null, announcement: null },
  }];

  /** A records panel in `main`, with a row clicked and its popup not yet open. */
  async function clickRow() {
    vi.stubGlobal('ResizeObserver', FakeResizeObserver);
    vi.spyOn(HTMLElement.prototype, 'clientWidth', 'get').mockReturnValue(640);
    vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockReturnValue(120);
    vi.spyOn(document, 'hasFocus').mockReturnValue(true);
    const panels = new MemoryPanelPort();
    const owners = holdDetailActivations(panels);
    const app = await mountApp({
      tabs: [layoutTab('main', tile('t1', ['a'])), layoutTab('lt-1', tile('r1'))], panels, summaries: [listPanel],
    });
    await waitFor(() => expect(panels.resultSends).toHaveLength(1));
    const result: PanelResultContent = {
      space: ALPHA, panel: 'a', resultId: '10' as DecimalU64, descriptorHash: 'descriptor', kindHash: HASH,
      descriptor: parseDescriptor({ record_type: 'plugin/items@1' })!,
      result: parseResult({ records: [record] })!, appended: '0' as DecimalU64, linesDropped: '0' as DecimalU64,
    };
    await act(async () => panels.resultSends[0]!.resolve(result));
    await waitFor(() => expect(panels.kindSends).toHaveLength(1));
    await act(async () => panels.kindSends[0]!.resolve(kind));
    const row = (await screen.findByText(record.title)).closest<HTMLElement>('[role="row"], [role="listitem"]')!;
    fireEvent.click(row);
    await act(async () => {});
    expect(owners).toHaveLength(1);
    return { app, owner: owners[0] as HeldDetail };
  }

  async function answer(app: Mounted, owner: HeldDetail) {
    owner.update(views);
    act(() => app.panels.emit({ ...owner.mutation!, kind: 'selection_reply', outcome: 'applied', valueJson: owner.mutation!.valueJson }));
    await act(async () => owner.adoption?.());
  }

  it('opens when nothing is switched', async () => {
    const { app, owner } = await clickRow();
    await answer(app, owner);
    expect(screen.queryByTestId('detail-modal')).not.toBeNull();
  });

  it('never opens after a palette switch', async () => {
    const { app, owner } = await clickRow();
    await goToTab('Tab 2');
    await answer(app, owner);
    expect(screen.queryByTestId('detail-modal')).toBeNull();
  });

  it('never opens after the shown tab is closed elsewhere', async () => {
    const { app, owner } = await clickRow();
    // The panel moved to the tab left, so only the closed tab ends the popup.
    await push(app, [layoutTab('lt-1', tile('r1', ['a']))]);
    await answer(app, owner);
    expect(screen.queryByTestId('detail-modal')).toBeNull();
  });
});
