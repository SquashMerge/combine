import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { afterEach, beforeEach, describe, expect, it, onTestFinished, vi } from 'vitest';
import {
  type ClientSpaceState, type ClientState, defaultClientState, emptySpaceState, parseClientState,
} from '../../src/model/clientState';
import type { BackendView, HostsSnapshot, TerminalSummary } from '../../src/model/hosts';
import type { DecimalU64, HostId, TermId } from '../../src/model/ids';
import type { LayoutNode, LayoutSnapshot, LayoutTab } from '../../src/model/layout';
import {
  type ClosedPanel, type DetailView, PanelRequestError, type PanelResultContent, type PanelSummary, type SpacePlugins,
} from '../../src/model/panels';
import { type JsonObject, parseDescriptor, parseResult } from '../../src/model/records';
import { ACTIVE_TERMINAL_TAB, terminalTabId } from '../../src/model/terminalTabs';
import '../../src/renderers/records/render';
import { App } from '../../src/shell/App';
import { shortcutLabel } from '../../src/shell/platform';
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
import { chooseIn } from '../support/select';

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
  closedPanels = [],
}: {
  tabs?: LayoutTab[]; state?: ClientState; panels?: MemoryPanelPort; summaries?: PanelSummary[];
  closedPanels?: ClosedPanel[];
} = {}) {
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
  await waitFor(() => expect(panels.listenerCount()).toBe(2));
  act(() => layoutPort.push(HOST_A, layoutOf(tabs)));
  act(() => panels.emit({
    kind: 'list', nativeSession: '1' as DecimalU64, hostId: HOST_A, request: watch,
    list: { space: ALPHA, panels: summaries, closedPanels, skipped: [], error: null },
  }));
  await act(async () => {});
  /** The panel list again, as the newest watch is answered; one with an error is partial. */
  const list = async (next: PanelSummary[], error: string | null = null) => {
    act(() => panels.emit({
      kind: 'list', nativeSession: '1' as DecimalU64, hostId: HOST_A, request: watch,
      list: { space: ALPHA, panels: next, closedPanels: [], skipped: [], error },
    }));
    await act(async () => {});
  };
  return { hostsPort, layoutPort, terminalPort, clientStatePort, spawnPort, panels, fake, list };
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

const strip = () => screen.getByRole('tablist', { name: 'Tabs of this space' });
const stripTab = (name: string) => within(strip()).getByRole('tab', { name });
const closeTabButton = (name: string) => screen.getByRole('button', { name: `Close tab ${name}` }) as HTMLButtonElement;
const newTabButton = () => screen.getByRole('button', { name: 'New tab' }) as HTMLButtonElement;
const question = () => screen.queryByRole('alertdialog');
const notices = () => [...document.querySelectorAll('.layout-notice')].map((node) => node.textContent);

async function press(element: Element, detail = 1) {
  fireEvent.click(element, { detail });
  await act(async () => {});
}

/** The daemon's reply to the last change sent: the layout that holds it. */
async function reply(app: Mounted, tabs: LayoutTab[], revision = '2') {
  // Watches and changes take request IDs in turn.
  const request = app.layoutPort.calls.filter((call) => call.kind !== 'unwatch').length;
  act(() => app.layoutPort.push(HOST_A, layoutOf(tabs, revision), String(request) as DecimalU64));
  await act(async () => {});
}

/** The tab an `add_tab` sent makes, as the daemon makes it. */
function added(app: Mounted): LayoutTab {
  const op = mutations(app).flat().find((candidate) => candidate.op === 'add_tab');
  if (op?.op !== 'add_tab') throw new Error('no add_tab sent');
  return layoutTab(op.newTab, tile(op.newTile, [ACTIVE_TERMINAL_TAB]));
}

async function goOffline(app: Mounted) {
  act(() => app.hostsPort.setConnection('mac', { kind: 'reconnecting', attempt: 1 }));
  act(() => app.layoutPort.emit({ kind: 'disconnected', hostId: HOST_A }));
  await act(async () => {});
}

function fieldOutsideTiles(): HTMLInputElement {
  const input = document.createElement('input');
  document.body.append(input);
  act(() => input.focus());
  return input;
}

const renameField = () => screen.queryByRole('textbox', { name: 'Tab name' }) as HTMLInputElement | null;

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
    chooseIn(screen.getByTestId('terminal-switcher'), 'term-2');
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

  it.each(['started', 'existing'])('a terminal put in a tile stays behind once the user has pressed elsewhere: %s', async (which) => {
    for (const moved of [false, true]) {
      const app = await mountApp({ state: stored({ focusedTile: 't2' }) });
      const id = which === 'started' ? 'sh2' : 'term-2';
      if (which === 'started') await startShell(app);
      else {
        await press(inTile('t2').getByRole('button', { name: 'Add panel' }));
        await press(document.querySelector('[data-chooser-option="herdr"]') as Element);
        await press(document.querySelector('[data-chooser-option="terminal:term-2"]') as Element);
      }
      if (moved) {
        fireEvent.mouseDown(document.querySelector('[data-tile-id="t1"] .tile-body') as Element, { detail: 1 });
        await focusTile('t1');
      }
      act(() => app.hostsPort.push(listed()));
      await act(async () => {});
      expect(mutations(app)).toEqual([[{ op: 'add_panel', panel: pin(id), tile: 't2' }]]);
      await reply(app, [layoutTab('main', split(tile('t1', ['p1']), tile('t2', ['p2', pin(id)], pin(id)))), REVIEW]);
      expect(focusedTile()).toBe(moved ? 't1' : 't2');
      expect(inTile('t2').getAllByRole('tab')).toHaveLength(2);
      if (moved) expect(selectedPanel('t2')).toBe('p2');
      else expect(selectedPanel('t2')).not.toBe('p2');
      cleanup();
    }
  });

  it('a terminal whose tab was left and then closed is pinned nowhere, and the active one stays', async () => {
    const app = await mountApp();
    await startShell(app);
    await goToTab('Review');
    await push(app, [REVIEW]);
    act(() => app.hostsPort.push(listed()));
    await act(async () => {});
    expect(written(app)?.activeTerminal).not.toBe('sh2');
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

  it('one asked for in a tab that was left by a press sets its focus, and not once the user is back', async () => {
    for (const back of [false, true]) {
      const app = await mountApp({ state: stored({ focusedTile: 't2' }) });
      openPalette();
      await choose('p4');
      fireEvent.mouseDown(screen.getByRole('tab', { name: /^Review/ }), { detail: 1 });
      await goToTab('Review');
      fireEvent.mouseDown(document.querySelector('[data-tile-id="r2"] .tile-body') as Element, { detail: 1 });
      if (back) await goToTab('Tab 1');
      await push(app, [layoutTab('main', split(tile('t1', ['p1', 'p4'], 'p4'), tile('t2', ['p2']))), REVIEW]);
      if (back) expect(focusedTile()).toBe('t2');
      else {
        expect(drawnTiles()).toEqual(['r1', 'r2']);
        expect(written(app)).toMatchObject({ shownTab: 'lt-1', tabFocus: { main: 't1' } });
      }
      cleanup();
    }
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

  it('the palette\'s add panel entry acts on the shown tab', async () => {
    const app = await mountApp({ state: stored({ shownTab: 'lt-1', focusedTile: 'r2' }) });
    openPalette();
    await choose('Add panel…');
    const chooser = screen.getByRole('dialog', { name: 'Add to this tile' });
    fireEvent.click(chooser.querySelector('[data-chooser-option="herdr"]') as HTMLElement, { detail: 1 });
    fireEvent.click(chooser.querySelector('[data-chooser-option="terminal:term-2"]') as HTMLElement, { detail: 1 });
    await act(async () => {});
    expect(mutations(app)).toEqual([[{ op: 'add_panel', panel: pin('term-2'), tile: 'r2' }]]);
  });

  it('the palette\'s close entry acts on the shown tab', async () => {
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

  /** A records panel in the first tab, or in the later one shown, with a row clicked and its popup not yet open. */
  async function clickRow({ shownTab = 'main', tabs, activeTabs = {}, beforeClick = async () => {}, arms = 1 }: {
    shownTab?: string; tabs?: LayoutTab[]; activeTabs?: Record<string, string>; beforeClick?: () => Promise<void>; arms?: number;
  } = {}) {
    vi.stubGlobal('ResizeObserver', FakeResizeObserver);
    vi.spyOn(HTMLElement.prototype, 'clientWidth', 'get').mockReturnValue(640);
    vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockReturnValue(120);
    vi.spyOn(document, 'hasFocus').mockReturnValue(true);
    const panels = new MemoryPanelPort();
    const owners = holdDetailActivations(panels);
    const holding = (id: string, tileId: string) => layoutTab(id, tile(tileId, id === shownTab ? ['a'] : []));
    const app = await mountApp({
      tabs: tabs ?? [holding('main', 't1'), holding('lt-1', 'r1')], state: stored({ shownTab, activeTabs }), panels, summaries: [listPanel],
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
    await beforeClick();
    fireEvent.click(row);
    await act(async () => {});
    expect(owners).toHaveLength(arms);
    return { app, owner: owners[0] as HeldDetail };
  }

  async function answer(app: Mounted, owner: HeldDetail) {
    owner.update(views);
    act(() => app.panels.emit({ ...owner.mutation!, kind: 'selection_reply', outcome: 'applied', valueJson: owner.mutation!.valueJson }));
    await act(async () => owner.adoption?.());
  }

  it('names the layout tab shown when the row was clicked', async () => {
    const { owner } = await clickRow({ shownTab: 'lt-1' });
    expect(owner.source).toMatchObject({ sourcePanel: 'a', layoutTab: 'lt-1', shownPanels: ['a'] });
  });

  it('names the panels this window shows, whatever the layout names as active, and no terminal', async () => {
    const { owner } = await clickRow({
      tabs: [
        layoutTab('main', split(tile('t1', ['a', 'p1'], 'p1'), split(tile('t2', [pin('term-1'), 'p2']), tile('t3', ['p4', 'p5']), 0.5), 0.5)),
        layoutTab('lt-1', tile('r1', ['p3'])),
      ],
      activeTabs: { t1: 'a', t3: 'p5' },
    });
    expect(owner.source).toMatchObject({ layoutTab: 'main', shownPanels: ['a', 'p5'] });
  });

  it('opens when nothing is switched', async () => {
    const { app, owner } = await clickRow();
    await answer(app, owner);
    expect(screen.queryByTestId('detail-modal')).not.toBeNull();
  });

  it('arms no popup for a row behind the close question of a tab', async () => {
    await clickRow({
      beforeClick: async () => {
        await press(closeTabButton('Tab 1'));
        expect(question()).not.toBeNull();
      },
      arms: 0,
    });
  });

  it('never opens after a palette switch', async () => {
    const { app, owner } = await clickRow();
    await goToTab('Tab 2');
    await answer(app, owner);
    expect(screen.queryByTestId('detail-modal')).toBeNull();
  });

  it('never opens after a shortcut step', async () => {
    const { app, owner } = await clickRow();
    fireEvent.keyDown(window, { key: '}', code: 'BracketRight', metaKey: true, shiftKey: true });
    await act(async () => {});
    await answer(app, owner);
    expect(screen.queryByTestId('detail-modal')).toBeNull();
  });

  it('never opens after a click on another tab', async () => {
    const { app, owner } = await clickRow();
    fireEvent.click(stripTab('Tab 2'), { detail: 1 });
    await act(async () => {});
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

describe('App layout tabs: the strip', () => {
  /** A terminal in `main`, another in `Review`. */
  const TERMS = [layoutTab('main', tile('t1', [pin('term-1')])), layoutTab('lt-1', tile('r1', [pin('term-2')]), 'Review')];

  it('a click on a tab takes the focus and the input of the terminal another viewer holds, as a space click', async () => {
    for (const detail of [1, 0]) {
      const app = await mountApp({ tabs: TERMS });
      await goLive(await streams(app, 1), 7);
      await press(stripTab('Review'), detail);
      expect(drawnTiles()).toEqual(['r1']);
      const second = await streams(app, 2);
      await goLive(second, 8, 99);
      expect(app.fake.instances.at(-1)?.focused).toBe(true);
      expect(second.sent.filter((command) => command.op === 'requestOwnership')).toHaveLength(1);
      cleanup();
    }
  });

  it('a click on the shown tab takes the input too', async () => {
    const app = await mountApp({ tabs: TERMS });
    const stream = await streams(app, 1);
    await goLive(stream, 8, 99);
    expect(stream.sent.filter((command) => command.op === 'requestOwnership')).toEqual([]);
    await press(stripTab('Tab 1'));
    expect(app.fake.instances.at(-1)?.focused).toBe(true);
    expect(stream.sent.filter((command) => command.op === 'requestOwnership')).toHaveLength(1);
  });

  it('a click on a tab that shows no terminal leaves the focus on its label', async () => {
    await mountApp();
    await press(stripTab('Review'));
    expect(document.activeElement).toBe(stripTab('Review'));
    expect(stripTab('Review').getAttribute('aria-selected')).toBe('true');
    expect(document.querySelector('.layout-tab-panel')?.getAttribute('aria-labelledby')).toBe(stripTab('Review').id);
  });

  it('a palette switch whose focus went with the old tab puts it on the shown label', async () => {
    await mountApp();
    act(() => inTile('t1').getByRole('tab', { name: 'p1' }).focus());
    await goToTab('Review');
    expect(document.activeElement).toBe(stripTab('Review'));
  });

  it('another window closing the shown tab shows the neighbour with a notice and takes no focus', async () => {
    const app = await mountApp({ tabs: TERMS });
    await goLive(await streams(app, 1), 7);
    // As xterm has it: a field inside the instance's element holds the keyboard.
    const keys = document.createElement('textarea');
    app.fake.instances[0]!.host.append(keys);
    act(() => keys.focus());
    expect(document.activeElement).toBe(keys);
    await push(app, [TERMS[1]!]);
    expect(drawnTiles()).toEqual(['r1']);
    expect(notices()).toEqual(['Tab 1 was closed in another window or by a file change. Showing Review.']);
    expect(document.activeElement).toBe(document.body);
    await goLive(await streams(app, 2), 8);
    expect(app.fake.instances.map((instance) => instance.focused)).not.toContain(true);
  });

  it('a field outside the tiles keeps the focus when the shown tab goes', async () => {
    const app = await mountApp();
    const input = fieldOutsideTiles();
    await push(app, [REVIEW]);
    expect(drawnTiles()).toEqual(['r1', 'r2']);
    expect(document.activeElement).toBe(input);
    input.remove();
  });

  it('a rename and a close question end, with nothing sent, when their tab is closed elsewhere', async () => {
    const app = await mountApp();
    fireEvent.doubleClick(stripTab('Tab 1'));
    expect(renameField()).not.toBeNull();
    await push(app, [REVIEW]);
    expect(renameField()).toBeNull();
    await push(app, TWO, '3');
    await press(closeTabButton('Review'));
    expect(question()).not.toBeNull();
    await push(app, [MAIN], '4');
    expect(question()).toBeNull();
    expect(mutations(app)).toEqual([]);
  });

  it('offline, tabs switch and the choice is stored, and nothing changes them', async () => {
    const app = await mountApp();
    await goOffline(app);
    await press(stripTab('Review'));
    expect(drawnTiles()).toEqual(['r1', 'r2']);
    expect(written(app)?.shownTab).toBe('lt-1');
    expect(newTabButton().disabled).toBe(true);
    expect(newTabButton().title).toBe('Host disconnected');
    expect(closeTabButton('Review').disabled).toBe(true);
    fireEvent.keyDown(stripTab('Review'), { key: 'F2' });
    fireEvent.keyDown(stripTab('Review'), { key: 'Delete' });
    expect(renameField()).toBeNull();
    expect(question()).toBeNull();
    openPalette();
    expect(optionNamed('Go to tab: Tab 1')).toBeDefined();
    for (const name of ['New tab', 'Rename tab…', 'Close tab…']) expect(optionNamed(name)).toBeUndefined();
  });

  it('a reconnect after an offline switch to a tab since closed shows that tab\'s neighbour', async () => {
    const third = layoutTab('lt-2', tile('n1'));
    const app = await mountApp({ tabs: [MAIN, REVIEW, third] });
    await goOffline(app);
    await press(stripTab('Review'));
    act(() => app.hostsPort.setConnection('mac', { kind: 'connected' }));
    await waitFor(() => expect(app.layoutPort.calls.filter((call) => call.kind === 'watch')).toHaveLength(2));
    await push(app, [MAIN, third]);
    expect(drawnTiles()).toEqual(['n1']);
  });

  it('a rename and a question close, with nothing sent, when the layout goes offline', async () => {
    const app = await mountApp();
    fireEvent.doubleClick(stripTab('Tab 1'));
    fireEvent.change(renameField()!, { target: { value: 'Work' } });
    await goOffline(app);
    expect(renameField()).toBeNull();
    act(() => app.hostsPort.setConnection('mac', { kind: 'connected' }));
    await waitFor(() => expect(app.layoutPort.calls.filter((call) => call.kind === 'watch')).toHaveLength(2));
    await push(app, TWO);
    await press(closeTabButton('Tab 1'));
    expect(question()).not.toBeNull();
    await goOffline(app);
    expect(question()).toBeNull();
    expect(mutations(app)).toEqual([]);
  });

  it('closing asks for a data panel or a pinned terminal, and closes anything else at once', async () => {
    const follow = layoutTab('lt-2', tile('f1', [ACTIVE_TERMINAL_TAB]), 'Follow');
    const pinned = layoutTab('lt-3', tile('q1', [pin('term-1')]), 'Pinned');
    const app = await mountApp({ tabs: [MAIN, follow, pinned] });
    await press(closeTabButton('Follow'));
    expect(question()).toBeNull();
    expect(mutations(app)).toEqual([[{ op: 'close_tab', tab: 'lt-2' }]]);
    await reply(app, [MAIN, pinned]);
    await press(closeTabButton('Pinned'));
    expect(question()?.textContent).toContain(
      'Its terminal keeps running. The tab goes away in every window that shows this space.');
    await press(screen.getByRole('button', { name: 'Cancel' }));
    await press(closeTabButton('Tab 1'));
    expect(screen.getByRole('alertdialog').textContent).toContain('Close Tab 1?');
    expect(question()?.textContent).toContain(
      `Closing it takes 2 panels off the screen. You can show them again from ${shortcutLabel('K')}.`);
    expect(mutations(app)).toHaveLength(1);
    await press(within(screen.getByRole('alertdialog')).getByRole('button', { name: 'Close tab' }));
    expect(mutations(app).at(-1)).toEqual([{ op: 'close_tab', tab: 'main' }]);
  });

  it('the question goes when a panel joins its tab', async () => {
    const app = await mountApp();
    await press(closeTabButton('Review'));
    expect(screen.getByRole('alertdialog').textContent).toContain('Close tab "Review"?');
    const grown = layoutTab('lt-1', split(tile('r1', ['p3']), tile('r2', ['p4']), 0.75), 'Review');
    await push(app, [MAIN, grown]);
    expect(question()).toBeNull();
    expect(mutations(app)).toEqual([]);
  });

  it('after a close, the neighbour\'s label takes the focus only from the closed tab or from nowhere', async () => {
    const empty = layoutTab('lt-2', tile('n1'), 'Empty');
    const other = layoutTab('lt-5', tile('n5'), 'Other');
    const app = await mountApp({ tabs: [MAIN, empty, other] });
    act(() => stripTab('Empty').focus());
    fireEvent.keyDown(stripTab('Empty'), { key: 'Delete' });
    await reply(app, [MAIN, other]);
    expect(document.activeElement).toBe(stripTab('Other'));
    expect(notices()).toEqual([]);
    const input = fieldOutsideTiles();
    await press(closeTabButton('Other'));
    await reply(app, [MAIN], '3');
    expect(document.activeElement).toBe(input);
    input.remove();
  });

  it('closing a tab between two others leaves the focus in a field outside', async () => {
    const other = layoutTab('lt-5', tile('n5'), 'Other');
    const app = await mountApp({ tabs: [MAIN, layoutTab('lt-2', tile('n1'), 'Empty'), other] });
    const input = fieldOutsideTiles();
    await press(closeTabButton('Empty'));
    await reply(app, [MAIN, other]);
    expect(document.activeElement).toBe(input);
    input.remove();
  });

  it('the close question keeps the palette shut', async () => {
    await mountApp();
    await press(closeTabButton('Review'));
    openPalette();
    expect(document.querySelector('.palette-backdrop')).toBeNull();
    expect(question()).not.toBeNull();
  });

  it('the close question ends, with nothing sent, when the layout turns read-only', async () => {
    const app = await mountApp();
    await press(closeTabButton('Review'));
    expect(question()).not.toBeNull();
    await push(app, TWO, '2', { readOnly: true });
    expect(question()).toBeNull();
    expect(mutations(app)).toEqual([]);
  });

  it('a refused tab change says which, in the action error', async () => {
    const app = await mountApp({ tabs: [MAIN, layoutTab('lt-2', tile('n1'))] });
    await press(closeTabButton('Tab 2'));
    const request = app.layoutPort.calls.filter((call) => call.kind !== 'unwatch').length;
    act(() => app.layoutPort.emit({
      kind: 'error', hostId: HOST_A, request: String(request) as DecimalU64, code: 'invalid_request', message: 'no',
    }));
    await act(async () => {});
    expect(document.querySelector('.panel-action-error')?.textContent).toBe("Couldn't close Tab 2: no");
    expect(notices()).toEqual([]);
  });

  it('closing a tab with a scratch records panel leaves the modal closed, and the palette lists it', async () => {
    const scratch: PanelSummary = { ...summary('s1'), renderer: 'records', lifetime: 'scratch' };
    const app = await mountApp({
      tabs: [MAIN, layoutTab('lt-1', tile('r1', ['s1']), 'Review')], summaries: [...PANELS, scratch],
    });
    await press(closeTabButton('Review'));
    await press(within(screen.getByRole('alertdialog')).getByRole('button', { name: 'Close tab' }));
    await reply(app, [MAIN]);
    expect(document.getElementById('records-modal-title')).toBeNull();
    openPalette();
    expect(optionNamed('s1')).toBeDefined();
  });

  it('a new records panel that takes a closed tab\'s panel ID opens the modal', async () => {
    const scratch: PanelSummary = { ...summary('s1'), renderer: 'records', lifetime: 'scratch' };
    const app = await mountApp({
      tabs: [MAIN, layoutTab('lt-1', tile('r1', ['s1']), 'Review')], summaries: [...PANELS, scratch],
    });
    await press(closeTabButton('Review'));
    await press(within(screen.getByRole('alertdialog')).getByRole('button', { name: 'Close tab' }));
    await reply(app, [MAIN]);
    await app.list(PANELS);
    await app.list([...PANELS, scratch]);
    expect(document.getElementById('records-modal-title')).not.toBeNull();
  });

  it('a partial list without a closed tab\'s records panel doesn\'t open the modal once it is listed again', async () => {
    const scratch: PanelSummary = { ...summary('s1'), renderer: 'records', lifetime: 'scratch' };
    const app = await mountApp({
      tabs: [MAIN, layoutTab('lt-1', tile('r1', ['s1']), 'Review')], summaries: [...PANELS, scratch],
    });
    await press(closeTabButton('Review'));
    await press(within(screen.getByRole('alertdialog')).getByRole('button', { name: 'Close tab' }));
    await reply(app, [MAIN]);
    await app.list(PANELS, 'the scratch panels could not be listed');
    await app.list([...PANELS, scratch]);
    expect(document.getElementById('records-modal-title')).toBeNull();
  });

  it('a scratch records panel a hidden tab holds opens no modal', async () => {
    const scratch: PanelSummary = { ...summary('s1'), renderer: 'records', lifetime: 'scratch' };
    await mountApp({ tabs: [MAIN, layoutTab('lt-1', tile('r1', ['s1']))], summaries: [...PANELS, scratch] });
    expect(document.getElementById('records-modal-title')).toBeNull();
  });

  it('the modal\'s pin adds no copy of a panel another tab came to hold', async () => {
    const scratch: PanelSummary = { ...summary('s1'), renderer: 'records', lifetime: 'scratch' };
    const app = await mountApp({ summaries: [...PANELS, scratch] });
    expect(document.getElementById('records-modal-title')).not.toBeNull();
    await press(screen.getByRole('button', { name: 'Pin' }));
    await push(app, [MAIN, layoutTab('lt-1', tile('r1', ['s1']), 'Review')]);
    await act(async () => app.panels.actions[0]!.resolve());
    expect(mutations(app)).toEqual([]);
  });

  it('a panel the daemon puts in front in a hidden tab replaces the tab chosen there', async () => {
    const hidden = (panels: string[], active: string) => layoutTab('lt-1', tile('r1', panels, active), 'Review');
    const app = await mountApp({
      tabs: [MAIN, hidden(['p3'], 'p3')], state: stored({ activeTabs: { r1: 'p3' } }),
    });
    await push(app, [MAIN, hidden(['p3', 'p4'], 'p4')]);
    await press(stripTab('Review'));
    expect(selectedPanel('r1')).toContain('p4');
  });

  it('a new tab is shown and takes the focus as a click, when the user did nothing else', async () => {
    const app = await mountApp({ tabs: [MAIN] });
    await press(newTabButton());
    expect(mutations(app)[0]?.[0]?.op).toBe('add_tab');
    expect(screen.queryByRole('tablist', { name: 'Tabs of this space' })).toBeNull();
    const tab = added(app);
    await reply(app, [MAIN, tab]);
    expect(stripTab('Tab 2').getAttribute('aria-selected')).toBe('true');
    expect(document.activeElement).toBe(stripTab('Tab 2'));
    const stream = await streams(app, 1);
    await goLive(stream, 8, 99);
    expect(app.fake.instances.at(-1)?.focused).toBe(true);
    expect(stream.sent.filter((command) => command.op === 'requestOwnership')).toHaveLength(1);
  });

  it('New tab in the palette shows the new tab and focuses no terminal', async () => {
    const app = await mountApp({ tabs: [MAIN] });
    openPalette();
    await choose('New tab');
    await reply(app, [MAIN, added(app)]);
    expect(drawnTiles()).toEqual(['t-new']);
    await goLive(await streams(app, 1), 8, 99);
    expect(app.fake.instances.at(-1)?.focused).toBe(false);
  });

  it.each(['another tab', 'another space'])('a new tab only appears when the user went to %s', async (where) => {
    const app = await mountApp();
    await press(newTabButton());
    const tab = added(app);
    if (where === 'another tab') await press(stripTab('Review'));
    else await press(screen.getByRole('button', { name: 'beta' }));
    const before = drawnTiles();
    await reply(app, [...TWO, tab]);
    expect(drawnTiles()).toEqual(before);
    if (where === 'another tab') {
      expect(stripTab('Tab 3').getAttribute('aria-selected')).toBe('false');
      expect(written(app)?.shownTab).toBe('lt-1');
    }
  });

  it('a new tab takes no focus after a later choice that has not moved it yet', async () => {
    const app = await mountApp({ tabs: [MAIN] });
    await press(newTabButton());
    const tab = added(app);
    const focus = document.activeElement;
    // A rail terminal not yet in a tile: the choice is made, and its focus waits for the pin.
    await press(document.querySelector('[data-term-id="term-2"] button') as Element);
    expect(document.activeElement).toBe(focus);
    await reply(app, [MAIN, tab]);
    expect(stripTab('Tab 2').getAttribute('aria-selected')).toBe('true');
    expect(document.activeElement).toBe(focus);
  });

  it('a new tab is shown but takes no focus the user moved elsewhere', async () => {
    const app = await mountApp();
    await press(newTabButton());
    const input = fieldOutsideTiles();
    await reply(app, [...TWO, added(app)]);
    expect(stripTab('Tab 3').getAttribute('aria-selected')).toBe('true');
    expect(document.activeElement).toBe(input);
    input.remove();
  });

  it('a rename is sent once, keeps the focus on the label, and unchanged or cancelled sends nothing', async () => {
    const app = await mountApp();
    fireEvent.doubleClick(stripTab('Review'));
    fireEvent.keyDown(renameField()!, { key: 'Enter' });
    await act(async () => {});
    expect(mutations(app)).toEqual([]);
    expect(document.activeElement).toBe(stripTab('Review'));
    openPalette();
    await choose('Rename tab…');
    expect(document.activeElement).toBe(renameField());
    fireEvent.change(renameField()!, { target: { value: 'x' } });
    fireEvent.keyDown(renameField()!, { key: 'Escape' });
    await act(async () => {});
    expect(mutations(app)).toEqual([]);
    fireEvent.doubleClick(stripTab('Tab 1'));
    fireEvent.change(renameField()!, { target: { value: '  Work  ' } });
    fireEvent.keyDown(renameField()!, { key: 'Enter' });
    await act(async () => {});
    expect(mutations(app)).toEqual([[{ op: 'rename_tab', tab: 'main', name: 'Work' }]]);
  });

  it('an emptied name goes back to Tab N', async () => {
    const app = await mountApp();
    fireEvent.doubleClick(stripTab('Review'));
    fireEvent.change(renameField()!, { target: { value: '   ' } });
    fireEvent.keyDown(renameField()!, { key: 'Enter' });
    await act(async () => {});
    expect(mutations(app)).toEqual([[{ op: 'rename_tab', tab: 'lt-1', name: null }]]);
  });

  it('a first name for the only tab keeps the strip and the focus through the reply', async () => {
    const app = await mountApp({ tabs: [MAIN] });
    openPalette();
    await choose('Rename tab…');
    fireEvent.change(renameField()!, { target: { value: 'Work' } });
    fireEvent.keyDown(renameField()!, { key: 'Enter' });
    await act(async () => {});
    expect(document.activeElement).toBe(stripTab('Tab 1'));
    await reply(app, [{ ...MAIN, name: 'Work' }]);
    expect(document.activeElement).toBe(stripTab('Work'));
  });

  it('a press on New tab during a rename of the only tab keeps the name and adds a tab', async () => {
    const app = await mountApp({ tabs: [MAIN] });
    openPalette();
    await choose('Rename tab…');
    fireEvent.change(renameField()!, { target: { value: 'Work' } });
    const add = newTabButton();
    expect(fireEvent.mouseDown(add)).toBe(false);
    await press(add);
    expect(renameField()).toBeNull();
    await reply(app, [{ ...MAIN, name: 'Work' }]);
    expect(mutations(app).map((ops) => ops[0]?.op)).toEqual(['rename_tab', 'add_tab']);
  });

  it('Escape on the only tab\'s name, and taking the name away, leave the focus on New tab', async () => {
    const app = await mountApp({ tabs: [MAIN] });
    openPalette();
    await choose('Rename tab…');
    fireEvent.keyDown(renameField()!, { key: 'Escape' });
    await act(async () => {});
    expect(document.activeElement).toBe(newTabButton());
    await push(app, [{ ...MAIN, name: 'Work' }]);
    fireEvent.doubleClick(stripTab('Work'));
    fireEvent.change(renameField()!, { target: { value: '' } });
    fireEvent.keyDown(renameField()!, { key: 'Enter' });
    await act(async () => {});
    expect(document.activeElement).toBe(stripTab('Work'));
    await reply(app, [MAIN], '3');
    expect(document.activeElement).toBe(newTabButton());
  });

  it.each([true, false])('a close that leaves one unnamed tab focuses New tab only from nowhere (%s)', async (nowhere) => {
    const app = await mountApp({ tabs: [MAIN, layoutTab('lt-2', tile('n1'))] });
    const input = nowhere ? null : fieldOutsideTiles();
    await press(closeTabButton('Tab 2'));
    await reply(app, [MAIN]);
    expect(document.activeElement).toBe(input ?? newTabButton());
    input?.remove();
  });

  it('a close whose layout arrives before its request ID still moves the focus', async () => {
    const other = layoutTab('lt-5', tile('n5'), 'Other');
    const app = await mountApp({ tabs: [MAIN, layoutTab('lt-2', tile('n1'), 'Empty'), other] });
    act(() => stripTab('Empty').focus());
    fireEvent.keyDown(stripTab('Empty'), { key: 'Delete' });
    // No await between: the layout is here before the send has answered with its request ID.
    const request = app.layoutPort.calls.filter((call) => call.kind !== 'unwatch').length;
    act(() => app.layoutPort.push(HOST_A, layoutOf([MAIN, other], '2'), String(request) as DecimalU64));
    await act(async () => {});
    expect(document.activeElement).toBe(stripTab('Other'));
  });

  it('a field left as it opened sends nothing, though another window renamed the tab', async () => {
    const app = await mountApp();
    fireEvent.doubleClick(stripTab('Review'));
    await push(app, [MAIN, { ...REVIEW, name: 'Theirs' }]);
    fireEvent.keyDown(renameField()!, { key: 'Enter' });
    await act(async () => {});
    expect(mutations(app)).toEqual([]);
  });

  it('the palette opens during a rename', async () => {
    await mountApp();
    fireEvent.doubleClick(stripTab('Review'));
    fireEvent.keyDown(renameField()!, { key: 'k', metaKey: true });
    await act(async () => {});
    expect(screen.queryByRole('combobox')).not.toBeNull();
  });

  it('the closed-elsewhere notice hides no later notice', async () => {
    const app = await mountApp({ tabs: [MAIN, REVIEW] });
    await push(app, [REVIEW]);
    await press(inTile('r1').getByRole('button', { name: 'Split right' }));
    const request = app.layoutPort.calls.filter((call) => call.kind !== 'unwatch').length;
    act(() => app.layoutPort.emit({
      kind: 'error', hostId: HOST_A, request: String(request) as DecimalU64, code: 'invalid_request', message: 'no room',
    }));
    await act(async () => {});
    expect(notices()).toEqual([
      'Tab 1 was closed in another window or by a file change. Showing Review.', 'no room',
    ]);
  });

  it('closing `main` here hides no notice when another space\'s `main` is closed elsewhere', async () => {
    const app = await mountApp({ tabs: [layoutTab('main', tile('t1')), REVIEW] });
    await press(closeTabButton('Tab 1'));
    await reply(app, [REVIEW]);
    expect(notices()).toEqual([]);
    await press(screen.getByRole('button', { name: 'beta' }));
    await waitFor(() => expect(app.layoutPort.calls.filter((call) => call.kind === 'watch')).toHaveLength(2));
    const beta = async (tabs: LayoutTab[], revision: string) => {
      act(() => app.layoutPort.push(HOST_A, { ...layoutOf(tabs, revision), space: BETA }));
      await act(async () => {});
    };
    await beta([layoutTab('main', tile('b1')), layoutTab('lt-9', tile('b2'))], '1');
    await beta([layoutTab('lt-9', tile('b2'))], '2');
    expect(notices()).toEqual(['Tab 1 was closed in another window or by a file change. Showing Tab 1.']);
  });
});

/** Cmd+Shift+] or [, as WebKit reports it: the shifted character, and the physical key. */
const step = (by: 1 | -1, init: object = {}) =>
  fireEvent.keyDown(window, {
    key: by === 1 ? '}' : '{', code: by === 1 ? 'BracketRight' : 'BracketLeft', metaKey: true, shiftKey: true, ...init,
  });

describe('App layout tabs: stepping with the shortcuts', () => {
  const TERMS = [layoutTab('main', tile('t1', [pin('term-1')])), layoutTab('lt-1', tile('r1', [pin('term-2')]), 'Review')];
  const sent = (stream: MemoryTerminalStream, op: string) => stream.sent.filter((command) => command.op === op);

  it('steps both ways, wraps, and acts once for a held key', async () => {
    const empty = layoutTab('lt-2', tile('n1'), 'Empty');
    await mountApp({ tabs: [MAIN, REVIEW, empty] });
    expect(step(-1)).toBe(false);
    await act(async () => {});
    expect(drawnTiles()).toEqual(['n1']);
    expect(document.activeElement).toBe(stripTab('Empty'));
    step(1);
    await act(async () => {});
    expect(drawnTiles()).toEqual(['t1', 't2']);
    expect(step(1, { repeat: true })).toBe(false);
    await act(async () => {});
    expect(drawnTiles()).toEqual(['t1', 't2']);
  });

  it('keeps the tab while the palette, a rename or a question is open', async () => {
    await mountApp();
    openPalette();
    step(1);
    fireEvent.keyDown(screen.getByRole('combobox'), { key: 'Escape' });
    await act(async () => {});
    expect(drawnTiles()).toEqual(['t1', 't2']);
    fireEvent.keyDown(stripTab('Review'), { key: 'F2' });
    await act(async () => {});
    step(1);
    await act(async () => {});
    expect(drawnTiles()).toEqual(['t1', 't2']);
    fireEvent.keyDown(renameField()!, { key: 'Escape' });
    await act(async () => {});
    await press(closeTabButton('Review'));
    expect(question()).not.toBeNull();
    step(1);
    await act(async () => {});
    expect(drawnTiles()).toEqual(['t1', 't2']);
  });

  it('focuses the label, then the terminal once this viewer has claimed it from nobody', async () => {
    vi.spyOn(document, 'hasFocus').mockReturnValue(true);
    const app = await mountApp({ tabs: TERMS });
    await goLive(await streams(app, 1), 7);
    step(1);
    await act(async () => {});
    const second = await streams(app, 2);
    sizeTerminals();
    act(() => {
      second.emit(attachedEvent(1, 8));
      second.emit(ownershipEvent(8, 4, null));
      second.emit(startedEvent(cursor(8, 1, 0)));
    });
    await act(async () => {});
    expect(document.activeElement).toBe(stripTab('Review'));
    expect(app.fake.instances.at(-1)?.focused).toBe(false);
    expect(sent(second, 'requestOwnership')).toEqual([{ op: 'requestOwnership', attachment: '8', ifVacant: '4' }]);
    act(() => second.emit(ownershipEvent(8, 5, 8)));
    await act(async () => {});
    expect(app.fake.instances.at(-1)?.focused).toBe(true);
  });

  it('leaves the focus on the label of a tab whose terminal another viewer holds, and takes nothing', async () => {
    vi.spyOn(document, 'hasFocus').mockReturnValue(true);
    const app = await mountApp({ tabs: TERMS });
    await goLive(await streams(app, 1), 7);
    step(1);
    await act(async () => {});
    const second = await streams(app, 2);
    await goLive(second, 8, 99);
    expect(document.activeElement).toBe(stripTab('Review'));
    expect(app.fake.instances.at(-1)?.focused).toBe(false);
    expect(sent(second, 'requestOwnership')).toEqual([]);
    expect(sent(second, 'focus')).toEqual([]);
  });

  it('keeps the tab while Settings is open', async () => {
    await mountApp();
    fireEvent.keyDown(window, { key: ',', metaKey: true });
    await act(async () => {});
    expect(screen.queryByRole('dialog')).not.toBeNull();
    step(1);
    await act(async () => {});
    expect(drawnTiles()).toEqual(['t1', 't2']);
  });

  it('keeps the tab while a tab is dragged', async () => {
    await mountApp();
    const at = (x: number) => ({ pointerId: 1, button: 0, buttons: 1, clientX: x, clientY: 0 });
    fireEvent.pointerDown(stripTab('Tab 1'), at(0));
    fireEvent.pointerMove(stripTab('Tab 1'), at(50));
    expect(document.querySelector('[data-dragging="true"]')).not.toBeNull();
    step(1);
    await act(async () => {});
    expect(drawnTiles()).toEqual(['t1', 't2']);
  });
});

describe('App layout tabs: reordering', () => {
  const moveRight = (name: string) => fireEvent.keyDown(stripTab(name), { key: 'ArrowRight', altKey: true });
  const announced = () => document.querySelector('[aria-live="polite"]')?.textContent;

  it('sends one move at a time, keeps the focus on the moved tab and says its place', async () => {
    const app = await mountApp();
    act(() => stripTab('Tab 1').focus());
    moveRight('Tab 1');
    moveRight('Tab 1');
    expect(mutations(app)).toEqual([[{ op: 'move_tab', tab: 'main', index: 1 }]]);
    await reply(app, [REVIEW, MAIN]);
    // The second press was dropped, not queued behind the first.
    expect(mutations(app)).toHaveLength(1);
    expect(document.activeElement).toBe(stripTab('Tab 2'));
    expect(announced()).toBe('Tab 1 moved to place 2 of 2');
  });

  it('says which tab a refused move was', async () => {
    const app = await mountApp();
    moveRight('Tab 1');
    const request = app.layoutPort.calls.filter((call) => call.kind !== 'unwatch').length;
    act(() => app.layoutPort.emit({
      kind: 'error', hostId: HOST_A, request: String(request) as DecimalU64, code: 'invalid_request', message: 'no',
    }));
    await act(async () => {});
    expect(document.querySelector('.panel-action-error')?.textContent).toBe("Couldn't move Tab 1: no");
  });

  it('drops another tab\'s move while one is unanswered', async () => {
    const other = layoutTab('lt-5', tile('n5'), 'Other');
    const app = await mountApp({ tabs: [MAIN, REVIEW, other] });
    moveRight('Tab 1');
    fireEvent.keyDown(stripTab('Other'), { key: 'ArrowLeft', altKey: true });
    await reply(app, [REVIEW, MAIN, other]);
    expect(mutations(app)).toHaveLength(1);
    expect(document.querySelector('.panel-action-error')).toBeNull();
  });

  it('sends another move after a refused one', async () => {
    const app = await mountApp();
    moveRight('Tab 1');
    const request = app.layoutPort.calls.filter((call) => call.kind !== 'unwatch').length;
    act(() => app.layoutPort.emit({
      kind: 'error', hostId: HOST_A, request: String(request) as DecimalU64, code: 'invalid_request', message: 'no',
    }));
    await act(async () => {});
    moveRight('Tab 1');
    await act(async () => {});
    expect(mutations(app)).toHaveLength(2);
  });
});

describe('App layout tabs: the mark', () => {
  const byAgent: PanelSummary = { ...summary('p9'), createdBy: { type: 'agent', slot: null } };
  const placed = [MAIN, layoutTab('lt-1', split(tile('r1', ['p3']), tile('r2', ['p9']), 0.75), 'Review')];
  const reviewTab = () => screen.getByRole('tab', { name: /Review/ });

  it('marks a hidden tab an agent places into, without switching or moving the focus', async () => {
    const app = await mountApp({ summaries: [...PANELS, byAgent] });
    const input = fieldOutsideTiles();
    expect(reviewTab().textContent).toBe('Review');
    await push(app, placed);
    expect(reviewTab().textContent).toBe('Review new');
    expect(drawnTiles()).toEqual(['t1', 't2']);
    expect(document.activeElement).toBe(input);
    expect(document.querySelector('[aria-live="polite"]')?.textContent).toBe('An agent added a panel to Review');
    input.remove();
    await press(reviewTab());
    expect(reviewTab().textContent).toBe('Review');
  });

  it('showing a marked tab offline clears its mark', async () => {
    const app = await mountApp({ summaries: [...PANELS, byAgent] });
    await push(app, placed);
    expect(reviewTab().textContent).toBe('Review new');
    await goOffline(app);
    await press(reviewTab());
    await press(stripTab('Tab 1'));
    expect(reviewTab().textContent).toBe('Review');
  });
});

describe('App layout tabs: what is said and what counts as placed here', () => {
  const byAgent: PanelSummary = { ...summary('p9'), createdBy: { type: 'agent', slot: null } };
  const inReview = [MAIN, layoutTab('lt-1', split(tile('r1', ['p3']), tile('r2', ['p9']), 0.75), 'Review')];
  const inMain = [layoutTab('main', split(tile('t1', ['p1']), tile('t2', ['p2', 'p9']), 0.25)), REVIEW];
  const announced = () => document.querySelector('[aria-live="polite"]')?.textContent;
  const tabNamed = (name: RegExp) => within(strip()).getByRole('tab', { name });

  it('says nothing again on returning to a space', async () => {
    const app = await mountApp({ summaries: [...PANELS, byAgent] });
    await push(app, inReview);
    expect(announced()).toBe('An agent added a panel to Review');
    const select = async (name: string, watches: number) => {
      await press(screen.getByRole('button', { name }));
      await waitFor(() => expect(app.layoutPort.calls.filter((call) => call.kind === 'watch')).toHaveLength(watches));
    };
    await select('beta', 2);
    act(() => app.layoutPort.push(HOST_A, { ...layoutOf([layoutTab('main', tile('b1'))]), space: BETA }));
    await select('alpha', 3);
    await push(app, inReview, '3');
    expect(announced()).toBe('');
    await app.list([...PANELS, byAgent]);
    expect(tabNamed(/Review/).textContent).toBe('Review new');
    expect(announced()).toBe('');
  });

  it('a second move that reads the same is said again', async () => {
    const app = await mountApp();
    const moveRight = () => fireEvent.keyDown(stripTab('Tab 1'), { key: 'ArrowRight', altKey: true });
    moveRight();
    await reply(app, [REVIEW, MAIN]);
    await push(app, TWO, '3');
    expect(announced()).toBe('Tab 1 moved to place 2 of 2');
    moveRight();
    await act(async () => {});
    expect(announced()).toBe('');
  });

  it('a panel this window shows is not marked, and one whose placing is refused is', async () => {
    for (const refused of [false, true]) {
      const app = await mountApp({ summaries: [...PANELS, byAgent] });
      openPalette();
      await choose('p9');
      if (refused) {
        const request = app.layoutPort.calls.filter((call) => call.kind !== 'unwatch').length;
        act(() => app.layoutPort.emit({
          kind: 'error', hostId: HOST_A, request: String(request) as DecimalU64, code: 'invalid_request', message: 'no',
        }));
        await push(app, inReview);
        expect(tabNamed(/Review/).textContent).toBe('Review new');
      } else {
        await press(stripTab('Review'));
        await push(app, inMain);
        expect(tabNamed(/Tab 1/).textContent).toBe('Tab 1');
      }
      cleanup();
    }
  });

  it('a panel this window reopens is not marked, and one whose reopen fails is', async () => {
    for (const refused of [false, true]) {
      const app = await mountApp({ closedPanels: [{ id: 'p9', title: null, renderer: 'markdown' }] });
      openPalette();
      await choose('p9');
      const [action] = app.panels.actions;
      expect(action?.kind).toBe('reopen');
      if (refused) await act(async () => action!.reject(new PanelRequestError(null, 'no')));
      else await press(stripTab('Review'));
      if (refused) await push(app, inReview);
      else await push(app, inMain);
      await app.list([...PANELS, byAgent]);
      const [name, text] = refused ? [/Review/, 'Review new'] as const : [/Tab 1/, 'Tab 1'] as const;
      expect(tabNamed(name).textContent).toBe(text);
      cleanup();
    }
  });

  it('a switch clears what was said', async () => {
    const app = await mountApp();
    fireEvent.keyDown(stripTab('Tab 1'), { key: 'ArrowRight', altKey: true });
    await reply(app, [REVIEW, MAIN]);
    expect(announced()).toBe('Tab 1 moved to place 2 of 2');
    step(1);
    await act(async () => {});
    expect(announced()).toBe('');
  });

  it('a panel placed here once, gone, then placed elsewhere by an agent is marked', async () => {
    const app = await mountApp({ summaries: [...PANELS, byAgent] });
    openPalette();
    await choose('p9');
    await reply(app, inMain);
    await push(app, TWO, '3');
    await push(app, inReview, '4');
    expect(tabNamed(/Review/).textContent).toBe('Review new');
  });

  it('a panel pinned from the records modal is not marked', async () => {
    const scratch: PanelSummary = { ...byAgent, renderer: 'records', lifetime: 'scratch' };
    const app = await mountApp({ summaries: [...PANELS, scratch] });
    await press(screen.getByRole('button', { name: 'Pin' }));
    await act(async () => app.panels.actions[0]!.resolve());
    expect(mutations(app)).toHaveLength(1);
    await press(stripTab('Review'));
    await push(app, inMain);
    expect(tabNamed(/Tab 1/).textContent).toBe('Tab 1');
  });
});

// #289, the criteria's paths that cross the strip, the palette and client state.
describe('App layout tabs: read-only, the palette and a restart', () => {
  it('a read-only layout switches by click and shortcut, and offers no change', async () => {
    const app = await mountApp();
    await push(app, TWO, '2', { readOnly: true });
    await press(stripTab('Review'));
    expect(drawnTiles()).toEqual(['r1', 'r2']);
    expect(written(app)?.shownTab).toBe('lt-1');
    fireEvent.keyDown(window, { key: '}', code: 'BracketRight', metaKey: true, shiftKey: true });
    await act(async () => {});
    expect(drawnTiles()).toEqual(['t1', 't2']);
    expect(newTabButton().disabled).toBe(true);
    expect(newTabButton().title).toBe('This layout is read-only');
    expect(closeTabButton('Review').disabled).toBe(true);
    fireEvent.keyDown(stripTab('Review'), { key: 'F2' });
    fireEvent.doubleClick(stripTab('Review'));
    fireEvent.keyDown(stripTab('Review'), { key: 'Delete' });
    fireEvent.keyDown(stripTab('Review'), { key: 'ArrowLeft', altKey: true });
    await act(async () => {});
    expect(renameField()).toBeNull();
    expect(question()).toBeNull();
    openPalette();
    expect(optionNamed('Go to tab: Review')).toBeDefined();
    for (const name of ['New tab', 'Rename tab…', 'Close tab…']) expect(optionNamed(name)).toBeUndefined();
    expect(mutations(app)).toEqual([]);
  });

  it('Close tab in the palette asks about the shown tab and closes that one', async () => {
    const app = await mountApp({ state: stored({ shownTab: 'lt-1' }) });
    openPalette();
    await choose('Close tab…');
    expect(question()?.textContent).toContain('Close tab "Review"?');
    await press(within(screen.getByRole('alertdialog')).getByRole('button', { name: 'Close tab' }));
    expect(mutations(app)).toEqual([[{ op: 'close_tab', tab: 'lt-1' }]]);
    await reply(app, [MAIN]);
    expect(drawnTiles()).toEqual(['t1', 't2']);
  });

  it('a panel shown or reopened from the palette goes to the shown tab\'s focused tile', async () => {
    const app = await mountApp({
      state: stored({ shownTab: 'lt-1', focusedTile: 'r2' }),
      closedPanels: [{ id: 'p9', title: null, renderer: 'markdown' }],
    });
    openPalette();
    await choose('p4');
    expect(mutations(app)).toEqual([[{ op: 'add_panel', panel: 'p4', tile: 'r2' }]]);
    openPalette();
    await choose('p9');
    expect(app.panels.actions).toMatchObject([{ kind: 'reopen', panel: 'p9', tile: 'r2' }]);
  });

  it('a restarted app shows the tab it showed, with every tab\'s focus', async () => {
    const first = await mountApp();
    await focusTile('t2');
    await press(stripTab('Review'));
    await focusTile('r2');
    const file = parseClientState(JSON.parse(JSON.stringify(first.clientStatePort.stored(HOST_A))));
    cleanup();
    await mountApp({ state: file });
    expect(drawnTiles()).toEqual(['r1', 'r2']);
    expect(focusedTile()).toBe('r2');
    await press(stripTab('Tab 1'));
    expect(focusedTile()).toBe('t2');
  });

  it('a rename in flight when the host goes is given up with no error, and not sent again', async () => {
    const app = await mountApp();
    fireEvent.doubleClick(stripTab('Review'));
    fireEvent.change(renameField()!, { target: { value: 'Logs' } });
    fireEvent.keyDown(renameField()!, { key: 'Enter' });
    await act(async () => {});
    expect(mutations(app)).toHaveLength(1);
    await goOffline(app);
    act(() => app.hostsPort.setConnection('mac', { kind: 'connected' }));
    await waitFor(() => expect(app.layoutPort.calls.filter((call) => call.kind === 'watch')).toHaveLength(2));
    await push(app, TWO);
    expect(mutations(app)).toHaveLength(1);
    expect(document.querySelector('.panel-action-error')).toBeNull();
    expect(stripTab('Review')).not.toBeNull();
  });
});

describe('App layout tabs: the Find bar', () => {
  it('a step closes the bar with its marks, and Cmd+F then finds in the new tab', async () => {
    const marks = new Map<string, unknown>();
    vi.stubGlobal('CSS', { ...globalThis.CSS, highlights: marks });
    vi.stubGlobal('Highlight', class extends Set<Range> { priority = 0; constructor(...r: Range[]) { super(r); } });
    const measure = Object.getOwnPropertyDescriptor(Range.prototype, 'getBoundingClientRect');
    onTestFinished(() => {
      if (measure === undefined) Reflect.deleteProperty(Range.prototype, 'getBoundingClientRect');
      else Object.defineProperty(Range.prototype, 'getBoundingClientRect', measure);
    });
    Range.prototype.getBoundingClientRect = () => ({ left: 0, top: 0, width: 0, height: 0, right: 0, bottom: 0 }) as DOMRect;
    const app = await mountApp({ state: stored({ focusedTile: 't1' }) });
    await waitFor(() => expect(document.querySelectorAll('.combine-markdown').length).toBe(2));
    const find = () => screen.queryByRole<HTMLInputElement>('textbox', { name: 'Find' });
    fireEvent.keyDown(document.activeElement ?? document.body, { key: 'f', metaKey: true });
    expect(find()?.closest('[data-tile-id]')?.getAttribute('data-tile-id')).toBe('t1');
    fireEvent.change(find()!, { target: { value: 'p' } });
    expect(marks.size).toBe(2);
    fireEvent.keyDown(find()!, { key: '}', code: 'BracketRight', metaKey: true, shiftKey: true });
    await act(async () => {});
    expect(drawnTiles()).toEqual(['r1', 'r2']);
    expect(find()).toBeNull();
    expect(marks.size).toBe(0);
    expect(document.activeElement).toBe(stripTab('Review'));
    await waitFor(() => expect(document.querySelectorAll('.combine-markdown').length).toBe(1));
    fireEvent.keyDown(document.activeElement!, { key: 'f', metaKey: true });
    expect(find()?.closest('[data-tile-id]')?.getAttribute('data-tile-id')).toBe('r1');
    fireEvent.change(find()!, { target: { value: 'p3' } });
    expect(marks.size).toBe(2);
    fireEvent.keyDown(find()!, { key: 'Escape' });
    expect(find()).toBeNull();
    expect(document.activeElement).toBe(stripTab('Review'));
    // A Markdown panel that no tile focuses, or a tab with none, leaves the key alone.
    await focusTile('r2');
    fireEvent.keyDown(document.body, { key: 'f', metaKey: true });
    expect(find()).toBeNull();
    expect(app.layoutPort.calls.filter((c) => c.kind === 'mutate')).toEqual([]);
  });
});
