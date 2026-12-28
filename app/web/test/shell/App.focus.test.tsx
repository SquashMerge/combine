import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { type ClientState, type ClientSpaceState, defaultClientState } from '../../src/model/clientState';
import type { BackendView, HostsSnapshot, TerminalSummary } from '../../src/model/hosts';
import type { DecimalU64, HostId, TermId } from '../../src/model/ids';
import type { LayoutNode, LayoutSnapshot } from '../../src/model/layout';
import { ACTIVE_TERMINAL_TAB, terminalTabId } from '../../src/model/terminalTabs';
import { RESIZE_DEBOUNCE_MS } from '../../src/panels/attachmentMachine';
import { App } from '../../src/shell/App';
import { type FakeXterm, fakeXtermFactory } from '../support/fakeXterm';
import { MemoryClientStatePort } from '../support/memoryClientStatePort';
import { MemoryHostsPort } from '../support/memoryHostsPort';
import { MemoryLayoutPort, oneTab } from '../support/memoryLayoutPort';
import { MemoryOpenUrlPort } from '../support/memoryOpenUrlPort';
import { MemoryPanelPort } from '../support/memoryPanelPort';
import { MemorySpawnPort } from '../support/memorySpawnPort';
import { MemoryTerminalActionPort } from '../support/memoryTerminalActionPort';
import {
  MemoryTerminalPort,
  type MemoryTerminalStream,
  attachedEvent,
  connectionEvent,
  cursor,
  gapEvent,
  ownershipEvent,
  startedEvent,
} from '../support/memoryTerminalPort';
import { HOST_A, agent, host, snapshot, space, terminal } from '../support/snapshots';
import { FakeResizeObserver, installTerminalDom } from '../support/terminalDom';
import { item } from '../support/trackerItems';

// Selecting a space or a terminal puts the keyboard focus in the terminal (#295), and nothing
// automatic ever does.

const ALPHA = '/src/alpha';
const BETA = '/src/beta';
const INSTANCE = 'core-a';
const BACKEND: BackendView = { id: 'herdr-core', instance: INSTANCE };
const connected = { kind: 'connected' } as const;
const ALPHA_TERMINALS = [terminal('term-1', 'build', 'make', 'running'), terminal('term-2', 'deploy', 'ship', 'idle')];
const BETA_TERMINALS = [terminal('term-3', 'shell', 'sh', 'running')];

const pin = (id: string): string => {
  const tab = terminalTabId(INSTANCE, id as TermId);
  if (tab === null) throw new Error('no tab ID');
  return tab;
};

function hostsOf(
  beta: TerminalSummary[] = BETA_TERMINALS,
  revision = '1',
  alpha: TerminalSummary[] = ALPHA_TERMINALS,
  backend: BackendView = BACKEND,
): HostsSnapshot {
  return snapshot(
    [host('mac', HOST_A, connected, [space(HOST_A, ALPHA, alpha), space(HOST_A, BETA, beta)], backend)],
    revision,
  );
}

function spaceState(path: string, activeTerminal: string | null): ClientSpaceState {
  return { spaceId: path, focusedTile: null, activeTerminal: activeTerminal as TermId | null, activeTabs: {} };
}

function stored(betaActive: string | null = 'term-3'): ClientState {
  return {
    ...defaultClientState(),
    lastSpace: { spaceId: ALPHA, selectedAtMs: '5' as DecimalU64 },
    spaces: { [ALPHA]: spaceState(ALPHA, 'term-1'), [BETA]: spaceState(BETA, betaActive) },
  };
}

function tile(id: string, panels: string[], active: string | null = panels[0] ?? null): LayoutNode {
  return { type: 'tile', id, panels, active };
}

function layoutOf(path: string, root: LayoutNode, revision = '1'): LayoutSnapshot {
  return { space: path, layoutRevision: revision as DecimalU64, tabs: oneTab(root), readOnly: false, error: null, dropped: null };
}

const followActive = (path: string, revision = '1') => layoutOf(path, tile('main', [ACTIVE_TERMINAL_TAB]), revision);

interface Mounted {
  hostsPort: MemoryHostsPort;
  layoutPort: MemoryLayoutPort;
  terminalPort: MemoryTerminalPort;
  fake: ReturnType<typeof fakeXtermFactory>;
}

async function mountApp({
  hosts = hostsOf(),
  state = stored(),
  layout = followActive(ALPHA),
  withSpawn = false,
  withTracker = false,
}: { withTracker?: boolean; hosts?: HostsSnapshot; state?: ClientState; layout?: LayoutSnapshot; withSpawn?: boolean } = {}): Promise<Mounted> {
  const hostsPort = new MemoryHostsPort(hosts);
  const layoutPort = new MemoryLayoutPort();
  const terminalPort = new MemoryTerminalPort();
  const fake = fakeXtermFactory();
  render(
    <App
      port={hostsPort}
      clientStatePort={new MemoryClientStatePort(new Map<HostId, ClientState>([[HOST_A, state]]))}
      layoutPort={layoutPort}
      terminalPort={terminalPort}
      createAdapter={fake.factory}
      newTileId={() => 't-new'}
      now={() => 9}
      {...(withSpawn ? { spawnPort: new MemorySpawnPort(INSTANCE), panelPort: new MemoryPanelPort() } : {})}
      {...(withTracker ? { terminalActionPort: new MemoryTerminalActionPort(), openUrlPort: new MemoryOpenUrlPort() } : {})}
    />,
  );
  await waitFor(() => expect(layoutPort.listenerCount()).toBe(1));
  await waitFor(() => expect(layoutPort.calls).toHaveLength(1));
  act(() => layoutPort.push(HOST_A, layout));
  await act(async () => {});
  return { hostsPort, layoutPort, terminalPort, fake };
}

/** The newest stream that attached the terminal. */
async function streamFor(port: MemoryTerminalPort, id: string): Promise<MemoryTerminalStream> {
  let found: MemoryTerminalStream | undefined;
  await waitFor(() => {
    found = [...port.streams]
      .reverse()
      .find((stream) => stream.commands('attach').some((command) => command.op === 'attach' && command.terminal === id));
    expect(found).toBeDefined();
  });
  return found as MemoryTerminalStream;
}

/** The attach answers and its `started` creates the panel's instance, which is returned. */
async function goLive(fake: Mounted['fake'], stream: MemoryTerminalStream, attachment: number): Promise<FakeXterm> {
  const before = fake.instances.length;
  act(() => {
    stream.emit(attachedEvent(1, attachment));
    stream.emit(startedEvent(cursor(attachment, 1, 0)));
  });
  await act(async () => {});
  const instance = fake.instances[before];
  if (instance === undefined) throw new Error('no instance created');
  return instance;
}

/** A pointer click as a user makes it: press, release, click. */
function pointerClick(element: Element): void {
  fireEvent.pointerDown(element, { pointerId: 1, button: 0, buttons: 1 });
  fireEvent.pointerUp(element, { pointerId: 1, button: 0, buttons: 0 });
  fireEvent.click(element, { detail: 1 });
}

async function clickSpace(name: string): Promise<void> {
  pointerClick(screen.getByRole('button', { name }));
  await act(async () => {});
}

const layoutWatches = (port: MemoryLayoutPort) => port.calls.filter((call) => call.kind === 'watch').length;

beforeEach(() => {
  installTerminalDom();
});

afterEach(() => {
  (document.activeElement as HTMLElement | null)?.blur();
});

describe('App focus on a user choice (#295)', () => {
  it('restoring the last space at start takes no focus', async () => {
    const { terminalPort, fake } = await mountApp();
    const stream = await streamFor(terminalPort, 'term-1');
    const instance = await goLive(fake, stream, 7);
    expect(instance.focused).toBe(false);
    expect(stream.commands('focus')).toEqual([]);
  });

  it("clicking a space focuses the terminal its focused tile shows, once that terminal is live", async () => {
    const { layoutPort, terminalPort, fake } = await mountApp();
    await goLive(fake, await streamFor(terminalPort, 'term-1'), 7);
    await clickSpace('beta');
    await waitFor(() => expect(layoutWatches(layoutPort)).toBe(2));
    act(() => layoutPort.push(HOST_A, followActive(BETA)));
    await act(async () => {});
    const stream = await streamFor(terminalPort, 'term-3');
    expect(stream.commands('focus')).toEqual([]);
    const instance = await goLive(fake, stream, 8);
    expect(instance.focused).toBe(true);
    // DOM focus sends `focus`: the viewer the user just chose becomes herdr-core's active one.
    expect(stream.commands('focus')).toEqual([{ op: 'focus', attachment: '8' }]);
  });

  it.each([[false], [true]])("the terminal of a space whose number was pressed takes no focus from its popup, however late (the space clicked first: %s)", async (first) => {
    const hosts = hostsOf();
    hosts.hosts[0]!.tracker = [item(1, { space: BETA })];
    const { layoutPort, terminalPort, fake } = await mountApp({ hosts, withTracker: true });
    await goLive(fake, await streamFor(terminalPort, 'term-1'), 7);
    if (first) await clickSpace('beta');
    const number = screen.getByRole('button', { name: '1 waiting for you in beta' });
    act(() => number.focus());
    pointerClick(number);
    const title = within(screen.getByRole('dialog')).getByRole('heading', { level: 2 });
    await waitFor(() => expect(layoutWatches(layoutPort)).toBe(2));
    act(() => layoutPort.push(HOST_A, followActive(BETA)));
    await act(async () => {});
    const stream = await streamFor(terminalPort, 'term-3');
    const instance = await goLive(fake, stream, 8);
    expect(document.activeElement).toBe(title);
    fireEvent.keyDown(title, { key: 'Escape' });
    await act(async () => {});
    expect(document.activeElement).toBe(number);
    expect([instance.focused, stream.commands('focus')]).toEqual([false, []]);
  });

  it('clicking the selected space focuses its live terminal at once', async () => {
    const { terminalPort, fake } = await mountApp();
    const stream = await streamFor(terminalPort, 'term-1');
    const instance = await goLive(fake, stream, 7);
    expect(instance.focused).toBe(false);
    await clickSpace('alpha');
    expect(instance.focused).toBe(true);
    expect(stream.commands('focus')).toHaveLength(1);
  });

  it('focuses the focused tile only, not another tile showing a terminal', async () => {
    const root: LayoutNode = { type: 'split', dir: 'h', ratio: 0.5, a: tile('t1', [pin('term-1')]), b: tile('t2', [pin('term-2')]) };
    const state = stored();
    const { terminalPort, fake } = await mountApp({
      state: { ...state, spaces: { ...state.spaces, [ALPHA]: { ...spaceState(ALPHA, 'term-1'), focusedTile: 't2' } } },
      layout: layoutOf(ALPHA, root),
    });
    const first = await goLive(fake, await streamFor(terminalPort, 'term-1'), 7);
    const second = await goLive(fake, await streamFor(terminalPort, 'term-2'), 8);
    await clickSpace('alpha');
    expect(first.focused).toBe(false);
    expect(second.focused).toBe(true);
  });

  it('picking a terminal from the follow-active dropdown focuses it once it is live', async () => {
    const { terminalPort, fake } = await mountApp();
    const old = await goLive(fake, await streamFor(terminalPort, 'term-1'), 7);
    fireEvent.change(screen.getByTestId('terminal-switcher'), { target: { value: 'term-2' } });
    await act(async () => {});
    const stream = await streamFor(terminalPort, 'term-2');
    const instance = await goLive(fake, stream, 8);
    expect(old.focused).toBe(false);
    expect(instance.focused).toBe(true);
    expect(stream.commands('focus')).toEqual([{ op: 'focus', attachment: '8' }]);
  });

  it('picking a terminal from a pinned tab\'s dropdown focuses it once the re-pin is shown, never the old pin', async () => {
    const { layoutPort, terminalPort, fake } = await mountApp({ layout: layoutOf(ALPHA, tile('main', [pin('term-1')])) });
    const oldStream = await streamFor(terminalPort, 'term-1');
    const old = await goLive(fake, oldStream, 7);
    fireEvent.change(screen.getByTestId('terminal-switcher'), { target: { value: 'term-2' } });
    await act(async () => {});
    expect(old.focused).toBe(false);
    // The re-pin's own reply: the watch was request 1, the re-pin is request 2.
    act(() => layoutPort.push(HOST_A, layoutOf(ALPHA, tile('main', [pin('term-2')]), '2'), '2' as DecimalU64));
    await act(async () => {});
    const stream = await streamFor(terminalPort, 'term-2');
    const instance = await goLive(fake, stream, 8);
    expect(instance.focused).toBe(true);
    expect(oldStream.commands('focus')).toEqual([]);
  });
});

describe('App focus for an existing terminal picked in the tile chooser (#322)', () => {
  // A follow-active tile showing term-1, and an empty tile beside it.
  const besideEmpty = (revision = '1', side: string[] = []) =>
    layoutOf(
      ALPHA,
      { type: 'split', dir: 'h', ratio: 0.5, a: tile('main', [ACTIVE_TERMINAL_TAB]), b: tile('side', side) },
      revision,
    );

  async function pickInSide() {
    const mounted = await mountApp({ layout: besideEmpty(), withSpawn: true });
    await goLive(mounted.fake, await streamFor(mounted.terminalPort, 'term-1'), 7);
    const side = within(document.querySelector('[data-tile-id="side"]') as HTMLElement);
    fireEvent.click(side.getByRole('button', { name: 'Add panel' }), { detail: 1 });
    fireEvent.click(document.querySelector('[data-chooser-option="herdr"]') as HTMLElement, { detail: 1 });
    await act(async () => {});
    const row = document.querySelector('[data-chooser-option="terminal:term-2"]') as HTMLElement;
    expect(row.getAttribute('aria-disabled')).toBeNull();
    fireEvent.click(row, { detail: 1 });
    await act(async () => {});
    expect(screen.queryByRole('dialog', { name: 'Add to this tile' })).toBeNull();
    expect(mounted.layoutPort.calls.at(-1)).toMatchObject({
      kind: 'mutate',
      ops: [{ op: 'add_panel', panel: pin('term-2'), tile: 'side' }],
    });
    return mounted;
  }

  it('the pin, once applied, shows the terminal in the tile and focuses it', async () => {
    const { layoutPort, terminalPort, fake } = await pickInSide();
    // The pin's own reply: the watch was request 1, the pin is request 2.
    act(() => layoutPort.push(HOST_A, besideEmpty('2', [pin('term-2')]), '2' as DecimalU64));
    await act(async () => {});
    const stream = await streamFor(terminalPort, 'term-2');
    const instance = await goLive(fake, stream, 8);
    expect(instance.focused).toBe(true);
    expect(stream.commands('focus')).toEqual([{ op: 'focus', attachment: '8' }]);
  });

  it('a refused pin ends its request: a later layout pinning the terminal there takes no focus', async () => {
    const { layoutPort, terminalPort, fake } = await pickInSide();
    act(() =>
      layoutPort.emit({ kind: 'error', hostId: HOST_A, request: '2' as DecimalU64, code: 'invalid_op', message: 'Pin refused' }),
    );
    await act(async () => {});
    act(() => layoutPort.push(HOST_A, besideEmpty('2', [pin('term-2')])));
    await act(async () => {});
    const stream = await streamFor(terminalPort, 'term-2');
    const instance = await goLive(fake, stream, 8);
    expect(instance.focused).toBe(false);
    expect(stream.commands('focus')).toEqual([]);
  });

  it.each([
    ['moved to another space', () => hostsOf([...BETA_TERMINALS, ALPHA_TERMINALS[1] as TerminalSummary], '2', [ALPHA_TERMINALS[0] as TerminalSummary])],
    ['gone', () => hostsOf(BETA_TERMINALS, '2', [ALPHA_TERMINALS[0] as TerminalSummary])],
    ['listed by another backend instance', () => hostsOf(BETA_TERMINALS, '2', ALPHA_TERMINALS, { id: 'herdr-core', instance: 'core-b' })],
  ])('a row drawn before its terminal was %s places nothing and moves no focus', async (_case, next) => {
    const mounted = await mountApp({ layout: besideEmpty(), withSpawn: true });
    const side = within(document.querySelector('[data-tile-id="side"]') as HTMLElement);
    fireEvent.click(side.getByRole('button', { name: 'Add panel' }), { detail: 1 });
    fireEvent.click(document.querySelector('[data-chooser-option="herdr"]') as HTMLElement, { detail: 1 });
    await act(async () => {});
    const row = document.querySelector('[data-chooser-option="terminal:term-2"]') as HTMLElement;
    row.focus();
    const before = mounted.layoutPort.calls.length;
    // The hosts update reaches the app, and the click comes before React draws it.
    mounted.hostsPort.push(next());
    expect(row.isConnected).toBe(true);
    fireEvent.click(row, { detail: 1 });
    expect(mounted.layoutPort.calls).toHaveLength(before);
    await act(async () => {});
    expect(mounted.layoutPort.calls).toHaveLength(before);
    expect(document.activeElement === row || !row.isConnected).toBe(true);
  });

  it('a terminal another tile already pins is marked and places nothing', async () => {
    const { layoutPort } = await mountApp({
      layout: layoutOf(ALPHA, {
        type: 'split',
        dir: 'h',
        ratio: 0.5,
        a: tile('main', [pin('term-2')]),
        b: tile('side', []),
      }),
      withSpawn: true,
    });
    const side = within(document.querySelector('[data-tile-id="side"]') as HTMLElement);
    fireEvent.click(side.getByRole('button', { name: 'Add panel' }), { detail: 1 });
    fireEvent.click(document.querySelector('[data-chooser-option="herdr"]') as HTMLElement, { detail: 1 });
    await act(async () => {});
    const row = document.querySelector('[data-chooser-option="terminal:term-2"]') as HTMLElement;
    expect(row.getAttribute('aria-disabled')).toBe('true');
    expect(screen.getByText('Already open in this layout')).toBeTruthy();
    const before = layoutPort.calls.length;
    fireEvent.click(row, { detail: 1 });
    await act(async () => {});
    expect(layoutPort.calls).toHaveLength(before);
    expect(screen.getByRole('dialog', { name: 'Add to this tile' })).toBeTruthy();
  });
});

describe('App focus never moves on its own (#295)', () => {
  it('a space whose focused tile shows no terminal focuses nothing, nor the terminal auto-opened there later', async () => {
    const { hostsPort, layoutPort, terminalPort, fake } = await mountApp({ hosts: hostsOf([]), state: stored(null) });
    await clickSpace('beta');
    await waitFor(() => expect(layoutWatches(layoutPort)).toBe(2));
    act(() => layoutPort.push(HOST_A, followActive(BETA)));
    await act(async () => {});
    expect(screen.getByText('No active terminal. Pick one in the rail.')).toBeTruthy();
    // A terminal starts in the space: the app makes it the active one, and the tile shows it.
    act(() => hostsPort.push(hostsOf([terminal('term-5', 'agent', 'claude', 'running')], '2')));
    await act(async () => {});
    const stream = await streamFor(terminalPort, 'term-5');
    const instance = await goLive(fake, stream, 8);
    expect(instance.focused).toBe(false);
    expect(stream.commands('focus')).toEqual([]);
  });

  it('a panel an agent puts in front of the tile before the terminal is live drops the request', async () => {
    const { layoutPort, terminalPort, fake } = await mountApp();
    await clickSpace('beta');
    await waitFor(() => expect(layoutWatches(layoutPort)).toBe(2));
    act(() => layoutPort.push(HOST_A, followActive(BETA)));
    await act(async () => {});
    await streamFor(terminalPort, 'term-3');
    // The agent's panel takes the front of the tile, then goes; the terminal shows again.
    act(() => layoutPort.push(HOST_A, layoutOf(BETA, tile('main', [ACTIVE_TERMINAL_TAB, 'agent-notes'], 'agent-notes'), '2')));
    await act(async () => {});
    expect(screen.queryByTestId('terminal-panel')).toBeNull();
    act(() => layoutPort.push(HOST_A, followActive(BETA, '3')));
    await act(async () => {});
    const stream = await streamFor(terminalPort, 'term-3');
    const instance = await goLive(fake, stream, 9);
    expect(instance.focused).toBe(false);
    expect(stream.commands('focus')).toEqual([]);
  });

  it('a reconnect never takes the focus', async () => {
    const { hostsPort, layoutPort, terminalPort, fake } = await mountApp();
    await clickSpace('beta');
    await waitFor(() => expect(layoutWatches(layoutPort)).toBe(2));
    act(() => layoutPort.push(HOST_A, followActive(BETA)));
    await act(async () => {});
    const stream = await streamFor(terminalPort, 'term-3');
    act(() => hostsPort.setConnection('mac', { kind: 'reconnecting', attempt: 1 }));
    act(() => stream.emit(connectionEvent(false)));
    await act(async () => {});
    act(() => hostsPort.setConnection('mac', connected));
    act(() => stream.emit(connectionEvent(true)));
    await act(async () => {});
    const instance = await goLive(fake, stream, 8);
    expect(instance.focused).toBe(false);
    expect(stream.commands('focus')).toEqual([]);
  });
});

describe('App focus request goes stale (#295)', () => {
  it('lapses at a later pointer press elsewhere', async () => {
    const { layoutPort, terminalPort, fake } = await mountApp();
    await clickSpace('beta');
    await waitFor(() => expect(layoutWatches(layoutPort)).toBe(2));
    act(() => layoutPort.push(HOST_A, followActive(BETA)));
    await act(async () => {});
    const stream = await streamFor(terminalPort, 'term-3');
    pointerClick(screen.getByRole('button', { name: 'All spaces' }));
    await act(async () => {});
    const instance = await goLive(fake, stream, 8);
    expect(instance.focused).toBe(false);
    expect(stream.commands('focus')).toEqual([]);
  });

  it('lapses when the user puts the focus in a field, which keeps it', async () => {
    const { layoutPort, terminalPort, fake } = await mountApp();
    await clickSpace('beta');
    await waitFor(() => expect(layoutWatches(layoutPort)).toBe(2));
    const field = document.createElement('input');
    document.body.appendChild(field);
    field.focus();
    act(() => layoutPort.push(HOST_A, followActive(BETA)));
    await act(async () => {});
    const instance = await goLive(fake, await streamFor(terminalPort, 'term-3'), 8);
    expect(instance.focused).toBe(false);
    expect(document.activeElement).toBe(field);
    field.remove();
  });

  it('a second space click replaces the first: only the last space clicked takes the focus', async () => {
    const { layoutPort, terminalPort, fake } = await mountApp();
    await goLive(fake, await streamFor(terminalPort, 'term-1'), 7);
    await clickSpace('beta');
    await waitFor(() => expect(layoutWatches(layoutPort)).toBe(2));
    act(() => layoutPort.push(HOST_A, followActive(BETA)));
    await act(async () => {});
    const betaStream = await streamFor(terminalPort, 'term-3');
    await clickSpace('alpha');
    await waitFor(() => expect(layoutWatches(layoutPort)).toBe(3));
    // Beta's attach answers late, after its panel is gone: nothing takes the focus there.
    act(() => {
      betaStream.emit(attachedEvent(1, 8));
      betaStream.emit(startedEvent(cursor(8, 1, 0)));
    });
    act(() => layoutPort.push(HOST_A, followActive(ALPHA, '2')));
    await act(async () => {});
    const stream = await streamFor(terminalPort, 'term-1');
    const instance = await goLive(fake, stream, 9);
    expect(instance.focused).toBe(true);
    expect(fake.instances.filter((candidate) => candidate.focused)).toEqual([instance]);
    expect(betaStream.commands('focus')).toEqual([]);
  });

  it('lapses when the window has lost the focus by the time the terminal is live', async () => {
    const hasFocus = vi.spyOn(document, 'hasFocus');
    try {
      const { layoutPort, terminalPort, fake } = await mountApp();
      await clickSpace('beta');
      await waitFor(() => expect(layoutWatches(layoutPort)).toBe(2));
      act(() => layoutPort.push(HOST_A, followActive(BETA)));
      await act(async () => {});
      const stream = await streamFor(terminalPort, 'term-3');
      hasFocus.mockReturnValue(false);
      const instance = await goLive(fake, stream, 8);
      expect(instance.focused).toBe(false);
      hasFocus.mockReturnValue(true);
      window.dispatchEvent(new FocusEvent('focus'));
      expect(instance.focused).toBe(false);
      expect(stream.commands('focus')).toEqual([]);
    } finally {
      hasFocus.mockRestore();
    }
  });
});

describe('App focus request ends on a window blur, a retired attach or a refused re-pin (#295)', () => {
  /** A window blur and return, as when the user switches to another app and back. */
  function blurAndReturn(hasFocus: ReturnType<typeof vi.spyOn>): void {
    hasFocus.mockReturnValue(false);
    act(() => window.dispatchEvent(new FocusEvent('blur')));
    hasFocus.mockReturnValue(true);
    act(() => window.dispatchEvent(new FocusEvent('focus')));
  }

  it('a window blur while the space waits for its layout ends the request, even once the window is back', async () => {
    const hasFocus = vi.spyOn(document, 'hasFocus').mockReturnValue(true);
    try {
      const { layoutPort, terminalPort, fake } = await mountApp();
      const button = screen.getByRole('button', { name: 'beta' });
      button.focus();
      await clickSpace('beta');
      await waitFor(() => expect(layoutWatches(layoutPort)).toBe(2));
      blurAndReturn(hasFocus);
      act(() => layoutPort.push(HOST_A, followActive(BETA)));
      await act(async () => {});
      const stream = await streamFor(terminalPort, 'term-3');
      const instance = await goLive(fake, stream, 8);
      expect(instance.focused).toBe(false);
      expect(stream.commands('focus')).toEqual([]);
    } finally {
      hasFocus.mockRestore();
    }
  });

  it('a window blur while the attach is pending ends the request, even once the window is back', async () => {
    const hasFocus = vi.spyOn(document, 'hasFocus').mockReturnValue(true);
    try {
      const { layoutPort, terminalPort, fake } = await mountApp();
      const button = screen.getByRole('button', { name: 'beta' });
      button.focus();
      await clickSpace('beta');
      await waitFor(() => expect(layoutWatches(layoutPort)).toBe(2));
      act(() => layoutPort.push(HOST_A, followActive(BETA)));
      await act(async () => {});
      const stream = await streamFor(terminalPort, 'term-3');
      blurAndReturn(hasFocus);
      const instance = await goLive(fake, stream, 8);
      expect(instance.focused).toBe(false);
      expect(stream.commands('focus')).toEqual([]);
    } finally {
      hasFocus.mockRestore();
    }
  });

  it('clicking the selected space while its terminal attaches focuses it once live', async () => {
    const { terminalPort, fake } = await mountApp();
    const stream = await streamFor(terminalPort, 'term-1');
    await clickSpace('alpha');
    const instance = await goLive(fake, stream, 7);
    expect(instance.focused).toBe(true);
    expect(stream.commands('focus')).toEqual([{ op: 'focus', attachment: '7' }]);
  });

  it('an attachment gap before the first started ends the request: the automatic reattach takes no focus', async () => {
    const { terminalPort, fake } = await mountApp();
    const stream = await streamFor(terminalPort, 'term-1');
    await clickSpace('alpha');
    act(() => {
      stream.emit(attachedEvent(1, 7));
      stream.emit(gapEvent(7, null));
    });
    await act(async () => {});
    expect(stream.commands('attach')).toHaveLength(2);
    const instance = await goLive(fake, stream, 8);
    expect(instance.focused).toBe(false);
    expect(stream.commands('focus')).toEqual([]);
  });

  it('a refused re-pin ends its request: a later layout showing that terminal in the tile takes no focus', async () => {
    const { layoutPort, terminalPort, fake } = await mountApp({ layout: layoutOf(ALPHA, tile('main', [pin('term-1')])) });
    await goLive(fake, await streamFor(terminalPort, 'term-1'), 7);
    fireEvent.change(screen.getByTestId('terminal-switcher'), { target: { value: 'term-2' } });
    await act(async () => {});
    const mutate = layoutPort.calls.findIndex((call) => call.kind === 'mutate');
    expect(mutate).toBeGreaterThan(-1);
    // The watch was request 1; the re-pin is request 2.
    act(() =>
      layoutPort.emit({ kind: 'error', hostId: HOST_A, request: '2' as DecimalU64, code: 'invalid_op', message: 'Repin refused' }),
    );
    await act(async () => {});
    expect(screen.getByText('Repin refused')).toBeTruthy();
    // Later, unrelated to the pick, a layout shows that terminal in the tile.
    act(() => layoutPort.push(HOST_A, layoutOf(ALPHA, tile('main', [pin('term-2')]), '2')));
    await act(async () => {});
    const stream = await streamFor(terminalPort, 'term-2');
    const instance = await goLive(fake, stream, 8);
    expect(instance.focused).toBe(false);
    expect(stream.commands('focus')).toEqual([]);
  });

  it('a layout that goes offline ends a re-pin\'s request: the layout shown again later takes no focus', async () => {
    const { layoutPort, terminalPort, fake } = await mountApp({ layout: layoutOf(ALPHA, tile('main', [pin('term-1')])) });
    await goLive(fake, await streamFor(terminalPort, 'term-1'), 7);
    fireEvent.change(screen.getByTestId('terminal-switcher'), { target: { value: 'term-2' } });
    await act(async () => {});
    act(() => layoutPort.emit({ kind: 'disconnected', hostId: HOST_A }));
    await act(async () => {});
    act(() => layoutPort.push(HOST_A, layoutOf(ALPHA, tile('main', [pin('term-2')]), '2')));
    await act(async () => {});
    const stream = await streamFor(terminalPort, 'term-2');
    const instance = await goLive(fake, stream, 8);
    expect(instance.focused).toBe(false);
    expect(stream.commands('focus')).toEqual([]);
  });
});

describe('App focus request and event ordering (#295)', () => {
  /** Picks term-2 on a tab pinned to term-1, whose old pin is live; the re-pin is request 2. */
  async function pickOnPinnedTab(): Promise<Mounted> {
    const mounted = await mountApp({ layout: layoutOf(ALPHA, tile('main', [pin('term-1')])) });
    await goLive(mounted.fake, await streamFor(mounted.terminalPort, 'term-1'), 7);
    fireEvent.change(screen.getByTestId('terminal-switcher'), { target: { value: 'term-2' } });
    await act(async () => {});
    expect(mounted.layoutPort.calls.filter((call) => call.kind === 'mutate')).toHaveLength(1);
    return mounted;
  }

  it('a layout disconnect batched with a fresh layout showing the re-pin ends its request', async () => {
    const { layoutPort, terminalPort, fake } = await pickOnPinnedTab();
    act(() => {
      layoutPort.emit({ kind: 'disconnected', hostId: HOST_A });
      layoutPort.push(HOST_A, layoutOf(ALPHA, tile('main', [pin('term-2')]), '2'));
    });
    await act(async () => {});
    const stream = await streamFor(terminalPort, 'term-2');
    const instance = await goLive(fake, stream, 8);
    expect(instance.focused).toBe(false);
    expect(stream.commands('focus')).toEqual([]);
  });

  it('a layout disconnect batched with the clicked space\'s fresh layout ends its request', async () => {
    const { layoutPort, terminalPort, fake } = await mountApp();
    await clickSpace('beta');
    await waitFor(() => expect(layoutWatches(layoutPort)).toBe(2));
    act(() => {
      layoutPort.emit({ kind: 'disconnected', hostId: HOST_A });
      layoutPort.push(HOST_A, followActive(BETA));
    });
    await act(async () => {});
    const stream = await streamFor(terminalPort, 'term-3');
    const instance = await goLive(fake, stream, 8);
    expect(instance.focused).toBe(false);
    expect(stream.commands('focus')).toEqual([]);
  });

  it('a layout disconnect batched with a fresh layout ends a follow-active pick waiting for its attach', async () => {
    const { layoutPort, terminalPort, fake } = await mountApp();
    await goLive(fake, await streamFor(terminalPort, 'term-1'), 7);
    fireEvent.change(screen.getByTestId('terminal-switcher'), { target: { value: 'term-2' } });
    await act(async () => {});
    const stream = await streamFor(terminalPort, 'term-2');
    act(() => {
      layoutPort.emit({ kind: 'disconnected', hostId: HOST_A });
      layoutPort.push(HOST_A, followActive(ALPHA, '2'));
    });
    await act(async () => {});
    const instance = await goLive(fake, stream, 8);
    expect(instance.focused).toBe(false);
    expect(stream.commands('focus')).toEqual([]);
  });

  it('a host reconnect React never drew as a drop (a new connection number) ends the request', async () => {
    const { hostsPort, layoutPort, terminalPort, fake } = await mountApp();
    await clickSpace('beta');
    await waitFor(() => expect(layoutWatches(layoutPort)).toBe(2));
    const reconnected = hostsOf(BETA_TERMINALS, '2');
    act(() => {
      hostsPort.setConnection('mac', { kind: 'reconnecting', attempt: 1 });
      hostsPort.push({
        ...reconnected,
        revision: '3' as DecimalU64,
        hosts: reconnected.hosts.map((candidate) => ({ ...candidate, connectionNumber: '2' as DecimalU64 })),
      });
    });
    await act(async () => {});
    act(() => layoutPort.push(HOST_A, followActive(BETA)));
    await act(async () => {});
    const stream = await streamFor(terminalPort, 'term-3');
    const instance = await goLive(fake, stream, 8);
    expect(instance.focused).toBe(false);
    expect(stream.commands('focus')).toEqual([]);
  });

  it('a layout from another writer showing the chosen pin before the re-pin is refused never takes the focus', async () => {
    const { layoutPort, terminalPort, fake } = await pickOnPinnedTab();
    // Another writer's revision 2 replaces the old pin with the chosen one, unasked.
    act(() => layoutPort.push(HOST_A, layoutOf(ALPHA, tile('main', [pin('term-2')]), '2')));
    await act(async () => {});
    const stream = await streamFor(terminalPort, 'term-2');
    const instance = await goLive(fake, stream, 8);
    expect(instance.focused).toBe(false);
    act(() =>
      layoutPort.emit({ kind: 'error', hostId: HOST_A, request: '2' as DecimalU64, code: 'stale_layout', message: 'Stale layout' }),
    );
    await act(async () => {});
    expect(screen.getByText("Layout changed elsewhere; your change wasn't applied.")).toBeTruthy();
    expect(instance.focused).toBe(false);
    expect(stream.commands('focus')).toEqual([]);
  });

  it('a stale re-pin retried while the tile still holds the old pin focuses the chosen terminal once applied', async () => {
    const { layoutPort, terminalPort, fake } = await pickOnPinnedTab();
    // Another writer's revision 2 adds a tab; the tile still holds the old pin.
    act(() => layoutPort.push(HOST_A, layoutOf(ALPHA, tile('main', [pin('term-1'), 'notes'], pin('term-1')), '2')));
    act(() =>
      layoutPort.emit({ kind: 'error', hostId: HOST_A, request: '2' as DecimalU64, code: 'stale_layout', message: 'Stale layout' }),
    );
    await act(async () => {});
    await waitFor(() => expect(layoutPort.calls.filter((call) => call.kind === 'mutate')).toHaveLength(2));
    // The retry is request 3; its reply holds the re-pin.
    act(() =>
      layoutPort.push(HOST_A, layoutOf(ALPHA, tile('main', [pin('term-2'), 'notes'], pin('term-2')), '3'), '3' as DecimalU64),
    );
    await act(async () => {});
    const stream = await streamFor(terminalPort, 'term-2');
    const instance = await goLive(fake, stream, 8);
    expect(instance.focused).toBe(true);
    expect(stream.commands('focus')).toEqual([{ op: 'focus', attachment: '8' }]);
  });
});

describe('App focus request made stale in the commit that would deliver it (#295)', () => {
  /**
   * Picks term-2 on a tab pinned to term-1 while the re-pin's mutation call stays unsettled. The
   * daemon's reply, showing the chosen pin, arrives first (the queue holds such an early reply), and
   * the chosen terminal goes live unfocused. `settle` lets the call's promise settle, which applies
   * the re-pin and makes the request eligible.
   */
  async function repinAnsweredEarly() {
    const mounted = await mountApp({ layout: layoutOf(ALPHA, tile('main', [pin('term-1')])) });
    await goLive(mounted.fake, await streamFor(mounted.terminalPort, 'term-1'), 7);
    const mutate = mounted.layoutPort.mutateLayout.bind(mounted.layoutPort);
    let settle: (() => void) | null = null;
    vi.spyOn(mounted.layoutPort, 'mutateLayout').mockImplementation(async (...args) => {
      const request = await mutate(...args);
      await new Promise<void>((resolve) => {
        settle = resolve;
      });
      return request;
    });
    fireEvent.change(screen.getByTestId('terminal-switcher'), { target: { value: 'term-2' } });
    await act(async () => {});
    const revised = layoutOf(ALPHA, tile('main', [pin('term-2')]), '2');
    // The re-pin's own reply (request 2) arrives before the call's promise gives its request ID.
    act(() => mounted.layoutPort.push(HOST_A, revised, '2' as DecimalU64));
    await act(async () => {});
    const stream = await streamFor(mounted.terminalPort, 'term-2');
    const instance = await goLive(mounted.fake, stream, 8);
    expect(instance.focused).toBe(false);
    expect(settle).not.toBeNull();
    return { ...mounted, stream, instance, revised, settle: () => (settle as unknown as () => void)() };
  }

  afterEach(() => {
    vi.restoreAllMocks();
  });

  it('control: once the call settles with no disconnect, the applied re-pin focuses the live terminal', async () => {
    const { stream, instance, settle } = await repinAnsweredEarly();
    await act(async () => {
      settle();
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(instance.focused).toBe(true);
    expect(stream.commands('focus')).toEqual([{ op: 'focus', attachment: '8' }]);
  });

  it.each(['the offline layout', 'a fresh layout'])(
    'a layout disconnect in the commit that applies the re-pin gives the live terminal nothing (%s)',
    async (scenario) => {
      const { layoutPort, stream, instance, revised, settle } = await repinAnsweredEarly();
      await act(async () => {
        settle();
        await Promise.resolve();
        await Promise.resolve();
        layoutPort.emit({ kind: 'disconnected', hostId: HOST_A });
        if (scenario === 'a fresh layout') layoutPort.push(HOST_A, revised);
      });
      expect(instance.focused).toBe(false);
      expect(stream.commands('focus')).toEqual([]);
    },
  );

  it('a terminal stream that reports the drop first sends no FOCUS, and its xterm takes no DOM focus either', async () => {
    const { layoutPort, stream, instance, settle } = await repinAnsweredEarly();
    await act(async () => {
      settle();
      await Promise.resolve();
      await Promise.resolve();
      stream.emit(connectionEvent(false));
      layoutPort.emit({ kind: 'disconnected', hostId: HOST_A });
    });
    expect(instance.focused).toBe(false);
    expect(stream.commands('focus')).toEqual([]);
  });

  it('a follow-active pick waiting for its attach takes no focus when a layout disconnect and its started share a batch', async () => {
    const { layoutPort, terminalPort, fake } = await mountApp();
    await goLive(fake, await streamFor(terminalPort, 'term-1'), 7);
    fireEvent.change(screen.getByTestId('terminal-switcher'), { target: { value: 'term-2' } });
    await act(async () => {});
    const stream = await streamFor(terminalPort, 'term-2');
    await act(async () => {
      layoutPort.emit({ kind: 'disconnected', hostId: HOST_A });
      layoutPort.push(HOST_A, followActive(ALPHA, '2'));
      stream.emit(attachedEvent(1, 8));
      stream.emit(startedEvent(cursor(8, 1, 0)));
      await Promise.resolve();
    });
    expect(fake.instances).toHaveLength(2);
    expect(fake.instances[1]?.focused).toBe(false);
    expect(stream.commands('focus')).toEqual([]);
  });
});

describe('App focus request checked as it is claimed (#295)', () => {
  /**
   * Runs `events` as the app gets them, with React rendering in its own task afterwards rather
   * than inside `act`: what a panel claims meanwhile is checked against events React hasn't drawn.
   */
  async function beforeReactRenders(events: () => Promise<void>): Promise<void> {
    const flags = globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean };
    flags.IS_REACT_ACT_ENVIRONMENT = false;
    try {
      await events();
    } finally {
      flags.IS_REACT_ACT_ENVIRONMENT = true;
    }
    await act(async () => {});
  }

  const microtasks = async (): Promise<void> => {
    for (let i = 0; i < 5; i += 1) await Promise.resolve();
  };

  it('a layout disconnect handled before the started of a pick waiting in its panel ends the claim', async () => {
    const { layoutPort, terminalPort, fake } = await mountApp();
    await goLive(fake, await streamFor(terminalPort, 'term-1'), 7);
    fireEvent.change(screen.getByTestId('terminal-switcher'), { target: { value: 'term-2' } });
    await act(async () => {});
    const stream = await streamFor(terminalPort, 'term-2');
    act(() => stream.emit(attachedEvent(1, 8)));
    await act(async () => {});
    let seen: { focused: boolean | undefined; focus: unknown[] } | null = null;
    await beforeReactRenders(async () => {
      layoutPort.emit({ kind: 'disconnected', hostId: HOST_A });
      await microtasks();
      stream.emit(startedEvent(cursor(8, 1, 0)));
      await microtasks();
      seen = { focused: fake.instances[1]?.focused, focus: stream.commands('focus') };
    });
    expect(seen).toEqual({ focused: false, focus: [] });
    expect(fake.instances[1]?.focused).toBe(false);
  });

  /**
   * Picks term-2 on the follow-active tab and delivers its `attached`; then, with React rendering in
   * its own task, `event` and the `started` arrive before React can draw `event`.
   */
  async function claimAfter(event: (mounted: Mounted) => void, over: { state?: ClientState; layout?: LayoutSnapshot } = {}) {
    const mounted = await mountApp(over);
    await goLive(mounted.fake, await streamFor(mounted.terminalPort, 'term-1'), 7);
    fireEvent.change(screen.getByTestId('terminal-switcher'), { target: { value: 'term-2' } });
    await act(async () => {});
    const stream = await streamFor(mounted.terminalPort, 'term-2');
    act(() => stream.emit(attachedEvent(1, 8)));
    await act(async () => {});
    let seen: { focused: boolean | undefined; focus: unknown[] } | null = null;
    await beforeReactRenders(async () => {
      event(mounted);
      await microtasks();
      stream.emit(startedEvent(cursor(8, 1, 0)));
      await microtasks();
      seen = { focused: mounted.fake.instances[1]?.focused, focus: stream.commands('focus') };
    });
    return { seen, stream, fake: mounted.fake };
  }

  /** Alpha's tile holds the follow-active tab and notes, and the user chose the terminal's tab. */
  const chosenTab = {
    state: {
      ...stored(),
      spaces: {
        ...stored().spaces,
        [ALPHA]: { ...spaceState(ALPHA, 'term-1'), activeTabs: { main: ACTIVE_TERMINAL_TAB } },
      },
    },
    layout: layoutOf(ALPHA, tile('main', [ACTIVE_TERMINAL_TAB, 'notes'], 'notes')),
  };

  it.each([
    ['a newer layout removes the tile', ({ layoutPort }: Mounted) => layoutPort.push(HOST_A, layoutOf(ALPHA, tile('replacement', []), '2'))],
    [
      'a newer layout puts an agent panel in front of the terminal',
      ({ layoutPort }: Mounted) =>
        layoutPort.push(HOST_A, layoutOf(ALPHA, tile('main', [ACTIVE_TERMINAL_TAB, 'agent-notes'], 'agent-notes'), '2')),
    ],
    ['a newer hosts snapshot says the host is reconnecting', ({ hostsPort }: Mounted) => hostsPort.setConnection('mac', { kind: 'reconnecting', attempt: 1 })],
  ])('the newest accepted event stops the claim before React draws it: %s', async (_name, event) => {
    const { seen, fake } = await claimAfter(event);
    expect(seen).toEqual({ focused: false, focus: [] });
    expect(fake.instances[1]?.focused).toBe(false);
  });

  it('the daemon putting a panel in front of a tab the user chose stops the claim before React draws it', async () => {
    const { seen } = await claimAfter(
      ({ layoutPort }) =>
        layoutPort.push(HOST_A, layoutOf(ALPHA, tile('main', [ACTIVE_TERMINAL_TAB, 'notes', 'agent-notes'], 'agent-notes'), '2')),
      chosenTab,
    );
    expect(seen).toEqual({ focused: false, focus: [] });
  });

  it('control: newer events that leave the request standing let the claim take the focus, once', async () => {
    const { seen, stream, fake } = await claimAfter(({ layoutPort, hostsPort }) => {
      // Another layout revision that still shows the terminal in front, and another hosts revision.
      layoutPort.push(HOST_A, layoutOf(ALPHA, tile('main', [ACTIVE_TERMINAL_TAB, 'notes'], ACTIVE_TERMINAL_TAB), '2'));
      hostsPort.setConnection('mac', connected);
    });
    expect(seen).toEqual({ focused: true, focus: [{ op: 'focus', attachment: '8' }] });
    expect(stream.commands('focus')).toHaveLength(1);
    expect(fake.instances.filter((instance) => instance.focused)).toHaveLength(1);
  });

  it('control: a tab the user chose stays in front through a newer layout, and the claim takes the focus', async () => {
    const { seen } = await claimAfter(
      ({ layoutPort }) => layoutPort.push(HOST_A, layoutOf(ALPHA, tile('main', [ACTIVE_TERMINAL_TAB, 'notes'], 'notes'), '2')),
      chosenTab,
    );
    expect(seen).toEqual({ focused: true, focus: [{ op: 'focus', attachment: '8' }] });
  });

  it('control: with no disconnect, the same started takes the focus as it is claimed', async () => {
    const { terminalPort, fake } = await mountApp();
    await goLive(fake, await streamFor(terminalPort, 'term-1'), 7);
    fireEvent.change(screen.getByTestId('terminal-switcher'), { target: { value: 'term-2' } });
    await act(async () => {});
    const stream = await streamFor(terminalPort, 'term-2');
    act(() => stream.emit(attachedEvent(1, 8)));
    await act(async () => {});
    await beforeReactRenders(async () => {
      stream.emit(startedEvent(cursor(8, 1, 0)));
      await microtasks();
    });
    expect(fake.instances[1]?.focused).toBe(true);
    expect(stream.commands('focus')).toEqual([{ op: 'focus', attachment: '8' }]);
  });
});

// The same two user actions also take input from another viewer (#311); nothing else does.
describe('App selection takes input (#311)', () => {
  /** Another viewer's attachment, outside this window. */
  const OTHER = 99;

  /** Measures every terminal tile at 800x340, which fits 100x20 cells. */
  function sizeTerminalViews(): void {
    act(() => {
      for (const view of document.querySelectorAll('.terminal-view')) FakeResizeObserver.resize(view, 800, 340);
    });
  }

  /** The attach answers, another viewer owns the terminal, and `started` creates the instance. */
  async function liveOwnedByOther(stream: MemoryTerminalStream, attachment: number): Promise<void> {
    sizeTerminalViews();
    act(() => {
      stream.emit(attachedEvent(1, attachment));
      stream.emit(ownershipEvent(attachment, 4, OTHER));
      stream.emit(startedEvent(cursor(attachment, 1, 0)));
    });
    await act(async () => {});
  }

  const claims = (stream: MemoryTerminalStream) =>
    stream.sent.filter((command) => command.op === 'resize' || command.op === 'requestOwnership');

  const takesInput = (attachment: number) => [
    { op: 'resize', attachment: String(attachment), size: { cols: 100, rows: 20 }, ownershipGeneration: '4' },
    { op: 'requestOwnership', attachment: String(attachment), ifVacant: null },
  ];

  it('clicking a space takes input for the terminal its focused tile shows: resize, then request_ownership', async () => {
    const { layoutPort, terminalPort, fake } = await mountApp();
    await goLive(fake, await streamFor(terminalPort, 'term-1'), 7);
    await clickSpace('beta');
    await waitFor(() => expect(layoutWatches(layoutPort)).toBe(2));
    act(() => layoutPort.push(HOST_A, followActive(BETA)));
    await act(async () => {});
    const stream = await streamFor(terminalPort, 'term-3');
    await liveOwnedByOther(stream, 8);
    expect(claims(stream)).toEqual(takesInput(8));
    expect(fake.instances.at(-1)?.focused).toBe(true);
  });

  it('picking a terminal from the follow-active dropdown takes input for it', async () => {
    const { terminalPort, fake } = await mountApp();
    const oldStream = await streamFor(terminalPort, 'term-1');
    await goLive(fake, oldStream, 7);
    fireEvent.change(screen.getByTestId('terminal-switcher'), { target: { value: 'term-2' } });
    await act(async () => {});
    const stream = await streamFor(terminalPort, 'term-2');
    await liveOwnedByOther(stream, 8);
    expect(claims(stream)).toEqual(takesInput(8));
    expect(claims(oldStream)).toEqual([]);
  });

  it('an ownership delivered after the instance took the focus and the App let the request go still takes input, once', async () => {
    const { terminalPort, fake } = await mountApp();
    await goLive(fake, await streamFor(terminalPort, 'term-1'), 7);
    fireEvent.change(screen.getByTestId('terminal-switcher'), { target: { value: 'term-2' } });
    await act(async () => {});
    const stream = await streamFor(terminalPort, 'term-2');
    sizeTerminalViews();
    act(() => stream.emit(attachedEvent(1, 8)));
    await act(async () => {});
    act(() => stream.emit(startedEvent(cursor(8, 1, 0))));
    await act(async () => {});
    // The instance took the focus, the request ended, and the App rendered without it.
    expect(fake.instances.at(-1)?.focused).toBe(true);
    await act(async () => {});
    expect(claims(stream)).toEqual([]);
    act(() => stream.emit(ownershipEvent(8, 4, OTHER)));
    await act(async () => {});
    expect(claims(stream)).toEqual(takesInput(8));
    act(() => stream.emit(ownershipEvent(8, 5, OTHER + 1)));
    await act(async () => {});
    expect(claims(stream)).toEqual(takesInput(8));
  });

  /**
   * Two tiles: t1, focused, pins term-2; t2 shows the follow-active term-1. A click on the selected
   * space asks t1's term-2, which takes the focus while its first `ownership` is still to come.
   */
  async function choiceCompletedInPinnedTile(): Promise<Mounted & { old: MemoryTerminalStream }> {
    const root: LayoutNode = {
      type: 'split',
      dir: 'h',
      ratio: 0.5,
      a: tile('t1', [pin('term-2')]),
      b: tile('t2', [ACTIVE_TERMINAL_TAB]),
    };
    const state = stored();
    const mounted = await mountApp({
      state: { ...state, spaces: { ...state.spaces, [ALPHA]: { ...spaceState(ALPHA, 'term-1'), focusedTile: 't1' } } },
      layout: layoutOf(ALPHA, root),
    });
    const old = await streamFor(mounted.terminalPort, 'term-2');
    sizeTerminalViews();
    await clickSpace('alpha');
    act(() => old.emit(attachedEvent(1, 7)));
    await act(async () => {});
    act(() => old.emit(startedEvent(cursor(7, 1, 0))));
    await act(async () => {});
    await act(async () => {});
    expect(mounted.fake.instances.at(-1)?.focused).toBe(true);
    expect(claims(old)).toEqual([]);
    return { ...mounted, old };
  }

  it('control: with no newer selection, the completed choice in the pinned tile takes input at its late ownership', async () => {
    const { old } = await choiceCompletedInPinnedTile();
    act(() => old.emit(ownershipEvent(7, 4, OTHER)));
    await act(async () => {});
    expect(claims(old)).toEqual(takesInput(7));
  });

  it("a newer pick in another tile ends a completed choice: the old tile's late ownership takes nothing back", async () => {
    const { terminalPort, old } = await choiceCompletedInPinnedTile();
    // The same terminal, picked in t2's follow-active dropdown.
    const switchers = screen.getAllByTestId('terminal-switcher');
    expect(switchers).toHaveLength(2);
    fireEvent.change(switchers[1] as HTMLElement, { target: { value: 'term-2' } });
    await act(async () => {});
    const newer = await streamFor(terminalPort, 'term-2');
    expect(newer).not.toBe(old);
    sizeTerminalViews();
    act(() => {
      newer.emit(attachedEvent(1, 8));
      newer.emit(ownershipEvent(8, 5, OTHER));
      newer.emit(startedEvent(cursor(8, 1, 0)));
    });
    await act(async () => {});
    expect(claims(newer)).toEqual([
      { op: 'resize', attachment: '8', size: { cols: 100, rows: 20 }, ownershipGeneration: '5' },
      { op: 'requestOwnership', attachment: '8', ifVacant: null },
    ]);
    // The newer attachment took input; the old one's first ownership names it as the owner.
    act(() => old.emit(ownershipEvent(7, 6, 8)));
    await act(async () => {});
    expect(claims(old)).toEqual([]);
  });

  it('a terminal chosen from the palette ends a completed choice', async () => {
    const { old } = await choiceCompletedInPinnedTile();
    fireEvent.keyDown(window, { key: 'k', metaKey: true });
    const palette = await screen.findByRole('dialog', { name: 'Command palette' });
    fireEvent.change(within(palette).getByRole('combobox'), { target: { value: 'build' } });
    const option = within(palette)
      .getAllByRole('option')
      .find((candidate) => candidate.getAttribute('data-palette-entry') === 'focus-terminal');
    if (option === undefined) throw new Error('no terminal entry');
    fireEvent.click(option);
    await act(async () => {});
    act(() => old.emit(ownershipEvent(7, 4, OTHER)));
    await act(async () => {});
    expect(claims(old)).toEqual([]);
  });

  it("picking a terminal from a pinned tab's dropdown takes input for it once the re-pin is shown", async () => {
    const { layoutPort, terminalPort, fake } = await mountApp({ layout: layoutOf(ALPHA, tile('main', [pin('term-1')])) });
    await goLive(fake, await streamFor(terminalPort, 'term-1'), 7);
    fireEvent.change(screen.getByTestId('terminal-switcher'), { target: { value: 'term-2' } });
    await act(async () => {});
    act(() => layoutPort.push(HOST_A, layoutOf(ALPHA, tile('main', [pin('term-2')]), '2'), '2' as DecimalU64));
    await act(async () => {});
    const stream = await streamFor(terminalPort, 'term-2');
    await liveOwnedByOther(stream, 8);
    expect(claims(stream)).toEqual(takesInput(8));
  });

  it('clicking the selected space whose terminal this panel already owns sends neither', async () => {
    const { terminalPort, fake } = await mountApp();
    const stream = await streamFor(terminalPort, 'term-1');
    await goLive(fake, stream, 7);
    // Becoming the owner starts the usual resize debounce. Fake timers let the test send that
    // resize before the click, so a real timer can't land it after the click instead.
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
    try {
      sizeTerminalViews();
      act(() => stream.emit(ownershipEvent(7, 4, 7)));
      await act(async () => {});
      act(() => vi.advanceTimersByTime(RESIZE_DEBOUNCE_MS));
      await act(async () => {});
      const beforeClick = claims(stream);
      expect(beforeClick).toEqual([
        { op: 'resize', attachment: '7', size: { cols: 100, rows: 20 }, ownershipGeneration: '4' },
      ]);
      await clickSpace('alpha');
      // Any resize the click scheduled would be sent once its debounce runs out.
      act(() => vi.advanceTimersByTime(RESIZE_DEBOUNCE_MS));
      await act(async () => {});
      expect(fake.instances[0]?.focused).toBe(true);
      expect(claims(stream)).toEqual(beforeClick);
    } finally {
      vi.useRealTimers();
    }
  });

  it('clicking the selected space whose live terminal another viewer owns takes input at once', async () => {
    const { terminalPort } = await mountApp();
    const stream = await streamFor(terminalPort, 'term-1');
    await liveOwnedByOther(stream, 7);
    expect(claims(stream)).toEqual([]);
    await clickSpace('alpha');
    expect(claims(stream)).toEqual(takesInput(7));
  });

  it('restoring the last space at start takes no input', async () => {
    const { terminalPort } = await mountApp();
    const stream = await streamFor(terminalPort, 'term-1');
    await liveOwnedByOther(stream, 7);
    expect(claims(stream)).toEqual([]);
  });

  it('selecting a space from the palette takes no input', async () => {
    const { layoutPort, terminalPort } = await mountApp();
    await liveOwnedByOther(await streamFor(terminalPort, 'term-1'), 7);
    fireEvent.keyDown(window, { key: 'k', metaKey: true });
    const palette = await screen.findByRole('dialog', { name: 'Command palette' });
    fireEvent.change(within(palette).getByRole('combobox'), { target: { value: 'beta' } });
    fireEvent.keyDown(within(palette).getByRole('combobox'), { key: 'Enter' });
    await act(async () => {});
    await waitFor(() => expect(layoutWatches(layoutPort)).toBe(2));
    act(() => layoutPort.push(HOST_A, followActive(BETA)));
    await act(async () => {});
    const stream = await streamFor(terminalPort, 'term-3');
    await liveOwnedByOther(stream, 8);
    expect(claims(stream)).toEqual([]);
  });

  it('opening a terminal from a notice takes no input', async () => {
    const blocked = [terminal('term-3', 'shell', 'sh', 'running', agent('blocked'))];
    const { layoutPort, terminalPort } = await mountApp({ hosts: hostsOf(blocked) });
    await liveOwnedByOther(await streamFor(terminalPort, 'term-1'), 7);
    fireEvent.click(await screen.findByText('Blocked: shell'));
    await act(async () => {});
    await waitFor(() => expect(layoutWatches(layoutPort)).toBe(2));
    act(() => layoutPort.push(HOST_A, followActive(BETA)));
    await act(async () => {});
    const stream = await streamFor(terminalPort, 'term-3');
    await liveOwnedByOther(stream, 8);
    expect(claims(stream)).toEqual([]);
  });
});
