import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it } from 'vitest';
import { type ClientState, defaultClientState, emptySpaceState } from '../../src/model/clientState';
import type { BackendView, HostsSnapshot, TerminalSummary } from '../../src/model/hosts';
import type { DecimalU64, HostId, TermId } from '../../src/model/ids';
import type { LayoutNode, LayoutSnapshot, LayoutTab } from '../../src/model/layout';
import { ACTIVE_TERMINAL_TAB, terminalTabId } from '../../src/model/terminalTabs';
import { App } from '../../src/shell/App';
import { applyLayoutOps } from '../support/applyLayoutOps';
import { fakeXtermFactory } from '../support/fakeXterm';
import { MemoryClientStatePort } from '../support/memoryClientStatePort';
import { MemoryHostsPort } from '../support/memoryHostsPort';
import { MemoryLayoutPort } from '../support/memoryLayoutPort';
import { MemoryPanelPort } from '../support/memoryPanelPort';
import { MemoryPromptPort } from '../support/memoryPromptPort';
import { MemorySpawnPort } from '../support/memorySpawnPort';
import { MemoryTerminalPort } from '../support/memoryTerminalPort';
import { HOST_A, agent, host, snapshot, space, terminal } from '../support/snapshots';
import { installTerminalDom } from '../support/terminalDom';
import { chooseIn } from '../support/select';

const PATH = '/src/alpha';
const INSTANCE = 'core-a';
const BACKEND: BackendView = { id: 'herdr-core', instance: INSTANCE };

const pin = (id: string): string => {
  const tab = terminalTabId(INSTANCE, id as TermId);
  if (tab === null) throw new Error('no tab ID');
  return tab;
};

const TERMINALS = [
  terminal('a1', 'claude', 'claude', 'idle', agent('idle')),
  terminal('term-1', 'build', 'make', 'running'),
  terminal('term-2', 'deploy', 'ship', 'idle'),
];

function hostsOf(terminals: TerminalSummary[] = TERMINALS, revision = '1'): HostsSnapshot {
  return snapshot([host('mac', HOST_A, { kind: 'connected' }, [space(HOST_A, PATH, terminals)], BACKEND)], revision);
}

const tile = (id: string, panels: string[] = []): LayoutNode => ({ type: 'tile', id, panels, active: panels[0] ?? null });
const split = (a: LayoutNode, b: LayoutNode): LayoutNode => ({ type: 'split', dir: 'h', ratio: 0.5, a, b });
const layoutTab = (id: string, root: LayoutNode): LayoutTab => ({ id, name: null, root });
const main = (a: LayoutNode, b: LayoutNode): LayoutTab => layoutTab('main', split(a, b));
const second = (root: LayoutNode): LayoutTab => layoutTab('lt-1', root);

const layoutOf = (tabs: LayoutTab[], revision = '1'): LayoutSnapshot => ({
  space: PATH, layoutRevision: revision as DecimalU64, tabs, readOnly: false, error: null, dropped: null,
});

const stored = (): ClientState => ({
  ...defaultClientState(),
  lastSpace: { spaceId: PATH, selectedAtMs: '5' as DecimalU64 },
  spaces: { [PATH]: { ...emptySpaceState(PATH), focusedTile: 't1', activeTerminal: 'a1' as TermId } },
});

async function mountApp(tabs: LayoutTab[]) {
  const panelPort = new MemoryPanelPort();
  const layoutPort = new MemoryLayoutPort();
  const hostsPort = new MemoryHostsPort(hostsOf());
  const clientStatePort = new MemoryClientStatePort(new Map<HostId, ClientState>([[HOST_A, stored()]]));
  const promptPort = new MemoryPromptPort();
  const spawnPort = new MemorySpawnPort(INSTANCE);
  render(
    <App
      port={hostsPort}
      clientStatePort={clientStatePort}
      layoutPort={layoutPort}
      panelPort={panelPort}
      promptPort={promptPort}
      spawnPort={spawnPort}
      terminalPort={new MemoryTerminalPort()}
      createAdapter={fakeXtermFactory().factory}
      newTileId={() => 't-new'}
    />,
  );
  await waitFor(() => expect(layoutPort.calls).toHaveLength(1));
  await waitFor(() => expect(panelPort.listenerCount()).toBe(2));
  act(() => layoutPort.push(HOST_A, layoutOf(tabs)));
  act(() => panelPort.emit({
    kind: 'list', nativeSession: '1' as DecimalU64, hostId: HOST_A, request: null,
    list: { space: PATH, panels: [], closedPanels: [], skipped: [], error: null },
  }));
  await act(async () => {});
  return { layoutPort, hostsPort, clientStatePort, promptPort, spawnPort };
}

type Mounted = Awaited<ReturnType<typeof mountApp>>;

const mutations = (app: Mounted) => app.layoutPort.calls.flatMap((call) => (call.kind === 'mutate' ? [call.ops] : []));
const written = (app: Mounted) => app.clientStatePort.stored(HOST_A).spaces[PATH];
const drawnTiles = () => [...document.querySelectorAll('[data-tile-id]')].map((node) => node.getAttribute('data-tile-id'));
const inTile = (id: string) => within(document.querySelector(`[data-tile-id="${id}"]`) as HTMLElement);
const chooser = () => screen.queryByRole('dialog', { name: 'Add to this tile' });
const option = (key: string) => document.querySelector(`[data-chooser-option="${key}"]`) as HTMLElement;
const actionError = () => document.querySelector('.panel-action-error')?.textContent ?? null;

async function click(element: Element) {
  fireEvent.click(element, { detail: 1 });
  await act(async () => {});
}

const clickRail = (id: string) =>
  click(document.querySelector(`[data-term-id="${id}"] button`) as HTMLElement);

async function runCommand(label: string) {
  fireEvent.keyDown(window, { key: 'k', metaKey: true });
  const found = screen.getAllByRole('option').find((o) => o.querySelector('.label')?.textContent === label);
  if (found === undefined) throw new Error(`no option ${label}`);
  await click(found);
}

async function push(app: Mounted, tabs: LayoutTab[], revision = '2') {
  act(() => app.layoutPort.push(HOST_A, layoutOf(tabs, revision)));
  await act(async () => {});
}

const openChooser = (id: string) => click(inTile(id).getByRole('button', { name: 'Add panel' }));

async function describeFrom(id: string) {
  await click(document.querySelector('[data-tile-id="t1"] .tile-body') as Element);
  await openChooser(id);
  await click(option('describe'));
  fireEvent.change(screen.getByRole('textbox', { name: 'Describe the panel you want' }), { target: { value: 'a chart' } });
  await click(within(chooser() as HTMLElement).getByRole('button', { name: 'Send' }));
}

async function startShellFrom(id: string) {
  await openChooser(id);
  await click(option('herdr'));
  await click(await screen.findByRole('button', { name: /^Shell/ }));
}

async function list(app: Mounted, id: string) {
  act(() => app.hostsPort.push(hostsOf([...TERMINALS, terminal(id, 'zsh', 'zsh')], '2')));
  await act(async () => {});
}

beforeEach(() => {
  installTerminalDom();
});

afterEach(() => {
  cleanup();
});

const GONE = 'The tile is gone, and the text you wrote with it.';

describe('App layout tabs: a terminal pinned in two of them', () => {
  const both = [main(tile('t1', [pin('term-1')]), tile('t2')), second(tile('r1', [pin('term-1')]))];

  it('closing one copy leaves the other', async () => {
    const app = await mountApp(both);
    await click(inTile('t1').getByRole('button', { name: 'Close panel build' }));
    expect(mutations(app)).toEqual([[{ op: 'remove_panel', panel: pin('term-1'), tile: 't1' }]]);
  });

  it('re-pinning one copy leaves the other', async () => {
    const app = await mountApp(both);
    chooseIn(inTile('t1').getByTestId('terminal-switcher'), 'term-2');
    await act(async () => {});
    expect(mutations(app)).toEqual([[
      { op: 'add_panel', panel: pin('term-2'), tile: 't1' },
      { op: 'remove_panel', panel: pin('term-1'), tile: 't1' },
    ]]);
  });

  it('a rail click on one pinned only in a hidden tab pins it in the shown tab, with no switch', async () => {
    const app = await mountApp([main(tile('t1'), tile('t2')), second(tile('r1', [pin('term-1')]))]);
    await clickRail('term-1');
    expect(mutations(app)).toEqual([[{ op: 'add_panel', panel: pin('term-1'), tile: 't1' }]]);
    expect(drawnTiles()).toEqual(['t1', 't2']);
    expect(written(app)?.shownTab).toBe('main');
  });

  it('a rail click on one the shown tab holds goes to that copy', async () => {
    const app = await mountApp([main(tile('t1'), tile('t2', [pin('term-1')])), second(tile('r1', [pin('term-1')]))]);
    await clickRail('term-1');
    expect(mutations(app)).toEqual([]);
    expect(written(app)).toMatchObject({ shownTab: 'main', focusedTile: 't2' });
  });

  it('the chooser and the dropdown call open only what the shown tab holds', async () => {
    const app = await mountApp([main(tile('t1', [pin('term-2')]), tile('t2')), second(tile('r1', [pin('term-1')]))]);
    const switcher = inTile('t1').getByTestId('terminal-switcher');
    expect(within(switcher).queryByRole('option', { name: /already open/ })).toBeNull();
    await openChooser('t2');
    await click(option('herdr'));
    expect(option('terminal:term-2').getAttribute('aria-disabled')).toBe('true');
    expect(option('terminal:term-1').getAttribute('aria-disabled')).toBeNull();
    await click(option('terminal:term-1'));
    expect(mutations(app)).toEqual([[{ op: 'add_panel', panel: pin('term-1'), tile: 't2' }]]);
  });

  it('show the active terminal here leaves a hidden tab\'s follow-active tab where it is', async () => {
    const app = await mountApp([main(tile('t1'), tile('t2')), second(tile('r1', [ACTIVE_TERMINAL_TAB]))]);
    await runCommand('Show the active terminal here');
    expect(mutations(app)).toEqual([[{ op: 'add_panel', panel: ACTIVE_TERMINAL_TAB, tile: 't1' }]]);
  });

  it('show the active terminal here moves the shown tab\'s own follow-active tab', async () => {
    const app = await mountApp([
      main(tile('t1'), tile('t2', [ACTIVE_TERMINAL_TAB])),
      second(tile('r1', [ACTIVE_TERMINAL_TAB])),
    ]);
    await runCommand('Show the active terminal here');
    expect(mutations(app)).toEqual([
      [{ op: 'move_panel', panel: ACTIVE_TERMINAL_TAB, fromTile: 't2', toTile: 't1', index: 0 }],
    ]);
  });

  it('show the active terminal here makes it the tile\'s shown tab, with nothing sent when the tile holds it', async () => {
    const both: LayoutNode = { type: 'tile', id: 't1', panels: [ACTIVE_TERMINAL_TAB, pin('term-1')], active: pin('term-1') };
    const app = await mountApp([main(both, tile('t2')), second(tile('r1'))]);
    await runCommand('Show the active terminal here');
    expect(mutations(app)).toEqual([]);
    expect(written(app)).toMatchObject({ focusedTile: 't1', activeTabs: { t1: ACTIVE_TERMINAL_TAB } });
    expect(document.querySelector('[data-tile-id="t1"] [role="tab"][aria-selected="true"]')?.getAttribute('data-panel-id'))
      .toBe(ACTIVE_TERMINAL_TAB);
  });

  it('a second show before the first is answered takes the tab from where the first put it', async () => {
    const tabs = [main(tile('t1'), split(tile('t2', [ACTIVE_TERMINAL_TAB]), tile('t3'))), second(tile('r1'))];
    const app = await mountApp(tabs);
    await runCommand('Show the active terminal here');
    await click(document.querySelector('[data-tile-id="t3"] .tile-body') as Element);
    await runCommand('Show the active terminal here');
    const [first] = mutations(app);
    expect(first).toEqual([{ op: 'move_panel', panel: ACTIVE_TERMINAL_TAB, fromTile: 't2', toTile: 't1', index: 0 }]);
    const request = app.layoutPort.calls.filter((call) => call.kind !== 'unwatch').length;
    act(() => app.layoutPort.push(HOST_A, layoutOf(applyLayoutOps(tabs, first!), '2'), String(request) as DecimalU64));
    await act(async () => {});
    expect(mutations(app)[1]).toEqual(
      [{ op: 'move_panel', panel: ACTIVE_TERMINAL_TAB, fromTile: 't1', toTile: 't3', index: 0 }],
    );
  });

  it('the chooser in the second layout tab calls open what that tab holds', async () => {
    const app = await mountApp([main(tile('t1', [pin('term-1')]), tile('t2')), second(tile('r1', [pin('term-2')]))]);
    await runCommand('Go to tab: Tab 2');
    await openChooser('r1');
    await click(option('herdr'));
    expect(option('terminal:term-2').getAttribute('aria-disabled')).toBe('true');
    expect(option('terminal:term-1').getAttribute('aria-disabled')).toBeNull();
  });

  it('a started terminal listed after a switch is pinned in its own tab, silently', async () => {
    const app = await mountApp([main(tile('t1'), tile('t2')), second(tile('r1'))]);
    app.spawnPort.setSpawned('sh2' as TermId);
    await startShellFrom('t2');
    await runCommand('Go to tab: Tab 2');
    await list(app, 'sh2');
    expect(mutations(app)).toEqual([[{ op: 'add_panel', panel: pin('sh2'), tile: 't2' }]]);
    expect(drawnTiles()).toEqual(['r1']);
    expect(written(app)).toMatchObject({ shownTab: 'lt-1', tabFocus: { main: 't2' }, activeTabs: { t2: pin('sh2') } });
  });
});

describe('App layout tabs: a chooser whose tile leaves the shown tab', () => {
  const start = [main(tile('t1', [ACTIVE_TERMINAL_TAB]), tile('t2')), second(tile('r1'))];
  const tileMoved = [layoutTab('main', tile('t1', [ACTIVE_TERMINAL_TAB])), second(split(tile('r1'), tile('t2')))];
  const tileClosed = [layoutTab('main', tile('t1', [ACTIVE_TERMINAL_TAB])), second(tile('r1'))];

  it('keeps a Describe that is out, and says the agent did not start', async () => {
    const app = await mountApp(start);
    app.promptPort.defer();
    await describeFrom('t2');
    await push(app, tileClosed);
    expect(chooser()).not.toBeNull();
    await act(async () => app.promptPort.resolve('unsubmitted'));
    expect(chooser()).toBeNull();
    expect(actionError()).toBe(`Typed into claude, but no start was seen. It may still have arrived: look at its terminal. ${GONE}`);
  });

  it('closes on a Describe that was sent, with no notice', async () => {
    const app = await mountApp(start);
    app.promptPort.defer();
    await describeFrom('t2');
    await push(app, tileClosed);
    expect(chooser()).not.toBeNull();
    await act(async () => app.promptPort.resolve('sent'));
    expect(chooser()).toBeNull();
    expect(actionError()).toBeNull();
  });

  it('shows a held Describe outside the dialog', async () => {
    const app = await mountApp(start);
    app.promptPort.defer();
    await describeFrom('t2');
    await push(app, tileClosed);
    await act(async () => app.promptPort.resolve('held'));
    expect(chooser()).toBeNull();
    expect(actionError()).toBe(`claude is waiting on something; try again when it's idle. ${GONE}`);
  });

  it('shows a failed Describe outside the dialog', async () => {
    const app = await mountApp(start);
    app.promptPort.defer();
    await describeFrom('t2');
    await push(app, tileClosed);
    await act(async () => app.promptPort.reject('gone'));
    expect(chooser()).toBeNull();
    expect(actionError()).toBe(`Couldn't send to claude: gone ${GONE}`);
  });

  it('pins a start that was out, in its tile\'s new tab', async () => {
    const app = await mountApp(start);
    app.spawnPort.deferSpawn();
    await startShellFrom('t2');
    await push(app, tileMoved);
    expect(chooser()).not.toBeNull();
    await act(async () => app.spawnPort.resolveSpawn('sh2' as TermId));
    expect(chooser()).toBeNull();
    await list(app, 'sh2');
    expect(mutations(app)).toEqual([[{ op: 'add_panel', panel: pin('sh2'), tile: 't2' }]]);
    expect(drawnTiles()).toEqual(['t1']);
  });

  it('shows a failed start outside the dialog', async () => {
    const app = await mountApp(start);
    app.spawnPort.deferSpawn();
    await startShellFrom('t2');
    await push(app, tileClosed);
    await act(async () => app.spawnPort.rejectSpawn('no shell'));
    expect(chooser()).toBeNull();
    expect(actionError()).toBe('Couldn\'t add the terminal: no shell');
  });

  it('repeats no failure it showed once its tile had come back', async () => {
    const app = await mountApp(start);
    app.promptPort.defer();
    await describeFrom('t2');
    await push(app, tileClosed);
    await push(app, start, '3');
    await act(async () => app.promptPort.resolve('held'));
    expect(chooser()).not.toBeNull();
    await push(app, tileClosed, '4');
    expect(chooser()).toBeNull();
    expect(actionError()).toBeNull();
  });

  it('gives the focus back to the opener when it closes because its tile left', async () => {
    const app = await mountApp(start);
    const opener = screen.getByRole('tab', { name: 'Tab 1' });
    act(() => opener.focus());
    await openChooser('t2');
    expect(chooser()?.contains(document.activeElement)).toBe(true);
    await push(app, tileClosed);
    expect(chooser()).toBeNull();
    expect(document.activeElement).toBe(opener);
  });

  it('closes at once with nothing out, and repeats no earlier failure', async () => {
    const app = await mountApp(start);
    app.promptPort.setOutcome('held');
    await describeFrom('t2');
    expect(chooser()).not.toBeNull();
    await push(app, tileClosed);
    expect(chooser()).toBeNull();
    expect(actionError()).toBeNull();
  });
});
