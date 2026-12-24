import { act, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { beforeEach, describe, expect, it } from 'vitest';
import { type ClientState, defaultClientState } from '../../src/model/clientState';
import type { BackendView, HostsSnapshot, TerminalSummary } from '../../src/model/hosts';
import type { DecimalU64, HostId, TermId } from '../../src/model/ids';
import type { LayoutNode, LayoutOp, LayoutSnapshot } from '../../src/model/layout';
import { terminalTabId } from '../../src/model/terminalTabs';
import { App } from '../../src/shell/App';
import { fakeXtermFactory } from '../support/fakeXterm';
import { MemoryClientStatePort } from '../support/memoryClientStatePort';
import { MemoryHostsPort } from '../support/memoryHostsPort';
import { MemoryLayoutPort, defaultLayoutSnapshot, oneTab } from '../support/memoryLayoutPort';
import { MemoryTerminalActionPort } from '../support/memoryTerminalActionPort';
import { MemoryTerminalPort } from '../support/memoryTerminalPort';
import { HOST_A, host, session, snapshot, space, terminal } from '../support/snapshots';
import { installTerminalDom } from '../support/terminalDom';

const PATH = '/src/alpha';
const INSTANCE = 'core-a';
const BACKEND: BackendView = { id: 'herdr-core', instance: INSTANCE };
const connected = { kind: 'connected' } as const;
const RUNNING = terminal('term-1', 'build', 'make', 'running');
const EXITED = terminal('term-3', 'done', 'true', 'exited');
const IDLE = terminal('term-2', 'deploy', 'ship', 'idle');
const TERMINALS = [RUNNING, IDLE, EXITED];

const tab = (id: string): string => {
  const result = terminalTabId(INSTANCE, id as TermId);
  if (result === null) throw new Error('no tab ID');
  return result;
};

function hostsOf(terminals = TERMINALS, revision = '1', connection: Parameters<typeof host>[2] = connected): HostsSnapshot {
  return snapshot([host('mac', HOST_A, connection, [space(HOST_A, PATH, terminals)], BACKEND)], revision);
}

/**
 * The host after a reconnect the app never rendered as offline: connection `number`, its list
 * either retained from the last connection (`live` false) or a live one from `instance`.
 */
function reconnected(
  terminals: TerminalSummary[],
  revision: string,
  { number, live, instance }: { number: string; live: boolean; instance: string },
): HostsSnapshot {
  const base = host('mac', HOST_A, connected, [space(HOST_A, PATH, terminals)], { ...BACKEND, instance });
  return snapshot([{ ...base, spacesLive: live, connectionNumber: number as DecimalU64 }], revision);
}

function stored(): ClientState {
  return {
    ...defaultClientState(),
    lastSpace: { spaceId: PATH, selectedAtMs: '5' as DecimalU64 },
    spaces: {
      [PATH]: {
        spaceId: PATH,
        focusedTile: null,
        activeTerminal: null,
        activeTabs: {},
      },
    },
  };
}

function layoutOf(root: LayoutNode): LayoutSnapshot {
  return { space: PATH, layoutRevision: '1' as DecimalU64, tabs: oneTab(root), readOnly: false, error: null, dropped: null };
}

async function mountApp({
  layout,
  withPort = true,
  terminals = TERMINALS,
}: { layout?: LayoutSnapshot; withPort?: boolean; terminals?: TerminalSummary[] } = {}) {
  const hostsPort = new MemoryHostsPort(hostsOf(terminals));
  const layoutPort = new MemoryLayoutPort();
  const actions = new MemoryTerminalActionPort();
  render(
    <App
      port={hostsPort}
      clientStatePort={new MemoryClientStatePort(new Map<HostId, ClientState>([[HOST_A, stored()]]))}
      layoutPort={layoutPort}
      terminalPort={new MemoryTerminalPort()}
      createAdapter={fakeXtermFactory().factory}
      newTileId={() => 't-new'}
      now={() => 9}
      {...(withPort ? { terminalActionPort: actions } : {})}
    />,
  );
  await waitFor(() => expect(layoutPort.listenerCount()).toBe(1));
  await waitFor(() => expect(layoutPort.calls).toHaveLength(1));
  act(() => layoutPort.push(HOST_A, layout ?? defaultLayoutSnapshot(PATH)));
  await act(async () => {});
  return { hostsPort, layoutPort, actions };
}

const mutations = (layoutPort: MemoryLayoutPort): LayoutOp[][] =>
  layoutPort.calls.flatMap((call) => (call.kind === 'mutate' ? [call.ops] : []));
const rowButton = (name: string) => screen.getByRole('button', { name }) as HTMLButtonElement;
const press = (name: string) => fireEvent.click(rowButton(name), { detail: 1 });
const callsOf = (actions: MemoryTerminalActionPort) =>
  actions.calls.map((call) => [call.method, call.hostId, call.space, call.terminal]);
const openPalette = () => fireEvent.keyDown(window, { key: 'k', metaKey: true });

beforeEach(() => {
  installTerminalDom();
});

describe('App stop events', () => {
  const SUBSCRIBED = terminal('term-1', 'build', 'make', 'running', null, 'prompt');
  const mark = () => document.querySelector('li[data-term-id="term-1"] [data-events-mark]');
  const stopEntry = () =>
    screen
      .queryAllByRole('option')
      .find((option) => option.querySelector('.label')?.textContent === 'Stop events: build');

  it('stop_events_sends_end_subscription_and_the_mark_clears_on_the_push', async () => {
    const { hostsPort, actions } = await mountApp({ terminals: [SUBSCRIBED, IDLE, EXITED] });
    expect(mark()?.getAttribute('data-events-mark')).toBe('prompt');
    openPalette();
    fireEvent.click(stopEntry() as Element);
    await act(async () => {});
    expect(actions.calls).toEqual([
      {
        method: 'endSubscription',
        hostId: HOST_A,
        space: PATH,
        terminal: 'term-1',
        expected: { connectionNumber: '1', instance: INSTANCE },
      },
    ]);
    expect(mark()).not.toBeNull();
    const focused = document.activeElement;
    act(() => hostsPort.push(hostsOf([terminal('term-1', 'build', 'make', 'running'), IDLE, EXITED], '2')));
    await act(async () => {});
    expect(mark()).toBeNull();
    expect(document.activeElement).toBe(focused);
    openPalette();
    expect(stopEntry()).toBeUndefined();
  });

  it('a_refused_stop_events_says_so', async () => {
    const { actions } = await mountApp({ terminals: [SUBSCRIBED, IDLE, EXITED] });
    actions.fail('the space lists no such terminal', 'unknown_terminal');
    openPalette();
    fireEvent.click(stopEntry() as Element);
    expect(await screen.findByText("Couldn't stop events for build: the space lists no such terminal")).toBeTruthy();
    expect(mark()).not.toBeNull();
  });

  it('stop_events_built_on_an_older_session_sends_nothing', async () => {
    const { hostsPort, actions } = await mountApp({ terminals: [SUBSCRIBED, IDLE, EXITED] });
    openPalette();
    const option = stopEntry() as HTMLElement;
    fireEvent.pointerDown(option);
    act(() =>
      hostsPort.push(reconnected([SUBSCRIBED, IDLE, EXITED], '2', { number: '2', live: true, instance: 'core-b' })),
    );
    await act(async () => {});
    fireEvent.click(option, { detail: 1 });
    await act(async () => {});
    expect(actions.calls).toEqual([]);
    // The new session's own entry works.
    if (stopEntry() === undefined) openPalette();
    fireEvent.click(stopEntry() as Element);
    await act(async () => {});
    expect(actions.calls).toEqual([
      {
        method: 'endSubscription',
        hostId: HOST_A,
        space: PATH,
        terminal: 'term-1',
        expected: { connectionNumber: '2', instance: 'core-b' },
      },
    ]);
  });
});

describe('App stop events for a session with no terminal', () => {
  const withSessions = (sessions: ReturnType<typeof session>[], revision: string) =>
    snapshot([host('mac', HOST_A, connected, [space(HOST_A, PATH, TERMINALS, 'alpha', sessions)], BACKEND)], revision);
  const stopEntry = () =>
    screen
      .queryAllByRole('option')
      .find((option) => option.querySelector('.label')?.textContent === 'Stop events: Fix the build (OpenCode)');
  const row = () => screen.queryByText('OpenCode: Fix the build');

  async function mountWithSession() {
    const mounted = await mountApp();
    act(() => mounted.hostsPort.push(withSessions([session('s12', 'Fix the build')], '2')));
    await act(async () => {});
    return mounted;
  }

  it('sends end_subscription with the session, and the row goes on the push', async () => {
    const { hostsPort, actions } = await mountWithSession();
    expect(row()).not.toBeNull();
    openPalette();
    fireEvent.click(stopEntry() as Element);
    await act(async () => {});
    expect(actions.calls).toEqual([
      {
        method: 'endSubscription',
        hostId: HOST_A,
        space: PATH,
        terminal: { session: 's12' },
        expected: { connectionNumber: '1', instance: INSTANCE },
      },
    ]);
    expect(row()).not.toBeNull();
    const focused = document.activeElement;
    act(() => hostsPort.push(withSessions([], '3')));
    await act(async () => {});
    expect(row()).toBeNull();
    expect(document.activeElement).toBe(focused);
  });

  it('a refusal names the session and not its ID', async () => {
    const { actions } = await mountWithSession();
    actions.fail('the space lists no such session');
    openPalette();
    fireEvent.click(stopEntry() as Element);
    expect(
      await screen.findByText("Couldn't stop events for Fix the build (OpenCode): the space lists no such session"),
    ).toBeTruthy();
  });

  it('two untitled sessions of one agent have a palette entry each, which stops its own', async () => {
    const { hostsPort, actions } = await mountApp();
    act(() => hostsPort.push(withSessions([session('s12'), session('s13')], '2')));
    await act(async () => {});
    expect(screen.getAllByText('OpenCode session')).toHaveLength(2);
    const entries = () =>
      screen
        .queryAllByRole('option')
        .filter((option) => option.querySelector('.label')?.textContent === 'Stop events: OpenCode session');
    const stopped = () => actions.calls.map((call) => ('terminal' in call ? call.terminal : null));

    openPalette();
    expect(entries()).toHaveLength(2);
    fireEvent.click(entries()[1] as Element);
    await act(async () => {});
    expect(stopped()).toEqual([{ session: 's13' }]);

    act(() => hostsPort.push(withSessions([session('s12')], '3')));
    await act(async () => {});
    openPalette();
    expect(entries()).toHaveLength(1);
    fireEvent.click(entries()[0] as Element);
    await act(async () => {});
    expect(stopped()).toEqual([{ session: 's13' }, { session: 's12' }]);
  });

  it('sends nothing for a session that left the list under the press', async () => {
    const { hostsPort, actions } = await mountWithSession();
    openPalette();
    const option = stopEntry() as HTMLElement;
    fireEvent.pointerDown(option);
    act(() => hostsPort.push(withSessions([], '3')));
    await act(async () => {});
    fireEvent.click(option, { detail: 1 });
    await act(async () => {});
    expect(actions.calls).toEqual([]);
  });
});

describe('App terminal actions', () => {
  it('Remove sends removeTerminal once, with no question', async () => {
    const { actions } = await mountApp();
    press('Remove terminal: done');
    await act(async () => {});
    expect(screen.queryByRole('alertdialog')).toBeNull();
    expect(callsOf(actions)).toEqual([['removeTerminal', HOST_A, PATH, 'term-3']]);
    expect(actions.calls[0]?.expected).toEqual({ connectionNumber: '1', instance: INSTANCE });
  });

  it("a refused remove shows Couldn't remove <name>: <message>", async () => {
    const { actions } = await mountApp();
    actions.fail('the terminal is still running; end it first', 'still_running');
    press('Remove terminal: done');
    expect(
      await screen.findByText("Couldn't remove done: the terminal is still running; end it first"),
    ).toBeTruthy();
    expect(rowButton('Remove terminal: done').hasAttribute('aria-disabled')).toBe(false);
  });

  it("a refused end shows Couldn't end <name>: <message> and the next action clears it", async () => {
    const { actions } = await mountApp();
    actions.fail('the host is busy');
    press('End terminal…: build');
    press('End');
    expect(await screen.findByText("Couldn't end build: the host is busy")).toBeTruthy();
    press('Remove terminal: done');
    await waitFor(() => expect(screen.queryByText("Couldn't end build: the host is busy")).toBeNull());
  });

  it('offers no action without a port', async () => {
    await mountApp({ withPort: false });
    expect(document.querySelectorAll('button.terminal-action')).toHaveLength(0);
  });

  it('offers an action on running and exited rows, and none on an idle one', async () => {
    await mountApp();
    expect(document.querySelectorAll('button.terminal-action')).toHaveLength(2);
    expect(document.querySelector('[data-term-id="term-2"] button.terminal-action')).toBeNull();
  });

  it('Cancel sends nothing', async () => {
    const { actions } = await mountApp();
    press('End terminal…: build');
    const dialog = screen.getByRole('alertdialog');
    expect(dialog.textContent).toContain('End terminal?');
    expect(dialog.textContent).toContain('Its program will be stopped.');
    expect(document.activeElement).toBe(rowButton('Cancel'));
    press('Cancel');
    await act(async () => {});
    expect(screen.queryByRole('alertdialog')).toBeNull();
    expect(actions.calls).toEqual([]);
  });

  it('End calls endTerminal once and its button is marked disabled while the call is out', async () => {
    const { actions } = await mountApp();
    actions.defer();
    press('End terminal…: build');
    press('End');
    expect(screen.queryByRole('alertdialog')).toBeNull();
    expect(callsOf(actions)).toEqual([['endTerminal', HOST_A, PATH, 'term-1']]);
    expect(actions.calls[0]?.expected).toEqual({ connectionNumber: '1', instance: INSTANCE });
    const button = rowButton('End terminal…: build');
    expect(button.getAttribute('aria-disabled')).toBe('true');
    fireEvent.click(button, { detail: 1 });
    expect(actions.calls).toHaveLength(1);
    expect(screen.queryByRole('alertdialog')).toBeNull();
    await act(async () => actions.resolve());
    expect(rowButton('End terminal…: build').hasAttribute('aria-disabled')).toBe(false);
  });

  it('End confirmed from the keyboard returns the focus to the row’s button while the call is out', async () => {
    const { actions } = await mountApp();
    actions.defer();
    const button = rowButton('End terminal…: build');
    button.focus();
    fireEvent.click(button, { detail: 0 });
    expect(document.activeElement).toBe(rowButton('Cancel'));
    fireEvent.click(rowButton('End'), { detail: 0 });
    expect(screen.queryByRole('alertdialog')).toBeNull();
    expect(callsOf(actions)).toEqual([['endTerminal', HOST_A, PATH, 'term-1']]);
    expect(document.activeElement).toBe(rowButton('End terminal…: build'));
    await act(async () => actions.resolve());
  });

  it('the question is dropped when the terminal stops running or leaves the list', async () => {
    const { hostsPort, actions } = await mountApp();
    press('End terminal…: build');
    screen.getByRole('alertdialog');
    act(() => hostsPort.push(hostsOf([terminal('term-1', 'build', 'make', 'exited'), IDLE, EXITED], '2')));
    await act(async () => {});
    expect(screen.queryByRole('alertdialog')).toBeNull();
    act(() => hostsPort.push(hostsOf(TERMINALS, '3')));
    press('End terminal…: build');
    screen.getByRole('alertdialog');
    act(() => hostsPort.push(hostsOf([IDLE, EXITED], '4')));
    await act(async () => {});
    expect(screen.queryByRole('alertdialog')).toBeNull();
    expect(actions.calls).toEqual([]);
  });

  it.each([
    ['its list is retained, before the new connection’s first live list', false, INSTANCE],
    ['a live list from another core names a different program under the same ID', true, 'core-b'],
  ])('an End question is dropped on a reconnect never rendered offline, when %s', async (_, live, instance) => {
    const { hostsPort, actions } = await mountApp();
    press('End terminal…: build');
    screen.getByRole('alertdialog');
    const other = live ? terminal('term-1', 'serve', 'npm start', 'running') : RUNNING;
    act(() => hostsPort.push(reconnected([other, IDLE, EXITED], '2', { number: '2', live, instance })));
    await act(async () => {});
    const end = screen.queryByRole('button', { name: 'End' });
    if (end !== null) fireEvent.click(end, { detail: 1 });
    expect(screen.queryByRole('alertdialog')).toBeNull();
    expect(actions.calls).toEqual([]);
  });

  it('an End question is dropped when the same connection’s backend instance changes', async () => {
    const { hostsPort, actions } = await mountApp();
    press('End terminal…: build');
    act(() => hostsPort.push(reconnected(TERMINALS, '2', { number: '1', live: true, instance: 'core-b' })));
    await act(async () => {});
    const end = screen.queryByRole('button', { name: 'End' });
    if (end !== null) fireEvent.click(end, { detail: 1 });
    expect(actions.calls).toEqual([]);
  });

  it('a retained list after a reconnect never rendered offline offers no action, and Remove sends nothing', async () => {
    const { hostsPort, actions } = await mountApp();
    const remove = rowButton('Remove terminal: done');
    act(() => hostsPort.push(reconnected(TERMINALS, '2', { number: '2', live: false, instance: INSTANCE })));
    await act(async () => {});
    expect(document.querySelectorAll('button.terminal-action')).toHaveLength(0);
    // A click that was already on its way, from the row rendered before the reconnect.
    fireEvent.click(remove, { detail: 1 });
    await act(async () => {});
    openPalette();
    const labels = screen.getAllByRole('option').map((option) => option.querySelector('.label')?.textContent);
    expect(labels).not.toContain('Remove terminal: done');
    expect(labels).not.toContain('End terminal…: build');
    expect(actions.calls).toEqual([]);
  });

  describe('a Remove begun on one session, finished after a live list from the next reuses the ID', () => {
    // Connection 2 on core B lists another exited program under term-3.
    const OTHER = terminal('term-3', 'other', 'false', 'exited');
    const replace = (hostsPort: MemoryHostsPort) => {
      act(() =>
        hostsPort.push(reconnected([RUNNING, IDLE, OTHER], '2', { number: '2', live: true, instance: 'core-b' })),
      );
    };
    const theNewSessionsOwnRemoveWorks = async (actions: MemoryTerminalActionPort) => {
      expect(actions.calls).toEqual([]);
      press('Remove terminal: other');
      await act(async () => {});
      expect(callsOf(actions)).toEqual([['removeTerminal', HOST_A, PATH, 'term-3']]);
      expect(actions.calls[0]?.expected).toEqual({ connectionNumber: '2', instance: 'core-b' });
    };

    it('a pointer press on the row button sends nothing', async () => {
      const { hostsPort, actions } = await mountApp();
      const button = rowButton('Remove terminal: done');
      fireEvent.pointerDown(button);
      fireEvent.mouseDown(button);
      replace(hostsPort);
      await act(async () => {});
      fireEvent.pointerUp(button);
      fireEvent.mouseUp(button);
      fireEvent.click(button, { detail: 1 });
      await act(async () => {});
      await theNewSessionsOwnRemoveWorks(actions);
    });

    it('a held Space on the focused row button sends nothing', async () => {
      const { hostsPort, actions } = await mountApp();
      const button = rowButton('Remove terminal: done');
      button.focus();
      fireEvent.keyDown(button, { key: ' ' });
      replace(hostsPort);
      await act(async () => {});
      fireEvent.keyUp(button, { key: ' ' });
      // A browser clicks the element that took the keydown when Space comes up.
      fireEvent.click(button, { detail: 0 });
      await act(async () => {});
      await theNewSessionsOwnRemoveWorks(actions);
    });

    it('a pointer press on the palette option sends nothing', async () => {
      const { hostsPort, actions } = await mountApp();
      openPalette();
      const option = screen
        .getAllByRole('option')
        .find((o) => o.querySelector('.label')?.textContent === 'Remove terminal: done') as HTMLElement;
      fireEvent.pointerDown(option);
      fireEvent.mouseDown(option);
      replace(hostsPort);
      await act(async () => {});
      fireEvent.pointerUp(option);
      fireEvent.mouseUp(option);
      fireEvent.click(option, { detail: 1 });
      await act(async () => {});
      expect(actions.calls).toEqual([]);
      if (screen.queryByRole('dialog', { name: 'Command palette' }) === null) openPalette();
      const fresh = screen
        .getAllByRole('option')
        .find((o) => o.querySelector('.label')?.textContent === 'Remove terminal: other') as HTMLElement;
      fireEvent.click(fresh, { detail: 1 });
      await act(async () => {});
      expect(callsOf(actions)).toEqual([['removeTerminal', HOST_A, PATH, 'term-3']]);
      expect(actions.calls[0]?.expected).toEqual({ connectionNumber: '2', instance: 'core-b' });
    });

    it('an End question asked on the old session is dropped, and its button sends nothing', async () => {
      const { hostsPort, actions } = await mountApp();
      const button = rowButton('End terminal…: build');
      fireEvent.pointerDown(button);
      act(() =>
        hostsPort.push(
          reconnected([terminal('term-1', 'serve', 'npm start', 'running'), IDLE, EXITED], '2', {
            number: '2',
            live: true,
            instance: 'core-b',
          }),
        ),
      );
      await act(async () => {});
      fireEvent.click(button, { detail: 1 });
      await act(async () => {});
      expect(screen.queryByRole('alertdialog')).toBeNull();
      expect(actions.calls).toEqual([]);
    });
  });

  describe('an End press whose program exits before release, in the same session', () => {
    const exit = (hostsPort: MemoryHostsPort) => {
      act(() => hostsPort.push(hostsOf([terminal('term-1', 'build', 'make', 'exited'), IDLE, EXITED], '2')));
    };
    const nothingThenAFreshRemoveWorks = async (actions: MemoryTerminalActionPort) => {
      expect(screen.queryByRole('alertdialog')).toBeNull();
      expect(actions.calls).toEqual([]);
      press('Remove terminal: build');
      await act(async () => {});
      expect(callsOf(actions)).toEqual([['removeTerminal', HOST_A, PATH, 'term-1']]);
      expect(actions.calls[0]?.expected).toEqual({ connectionNumber: '1', instance: INSTANCE });
    };

    it('a pointer press asks nothing and removes nothing', async () => {
      const { hostsPort, actions } = await mountApp();
      const button = rowButton('End terminal…: build');
      fireEvent.pointerDown(button);
      fireEvent.mouseDown(button);
      exit(hostsPort);
      await act(async () => {});
      fireEvent.pointerUp(button);
      fireEvent.mouseUp(button);
      fireEvent.click(button, { detail: 1 });
      await act(async () => {});
      await nothingThenAFreshRemoveWorks(actions);
    });

    it('a held Space asks nothing and removes nothing', async () => {
      const { hostsPort, actions } = await mountApp();
      const button = rowButton('End terminal…: build');
      button.focus();
      fireEvent.keyDown(button, { key: ' ' });
      exit(hostsPort);
      await act(async () => {});
      fireEvent.keyUp(button, { key: ' ' });
      fireEvent.click(button, { detail: 0 });
      await act(async () => {});
      await nothingThenAFreshRemoveWorks(actions);
    });
  });

  it('the question is dropped when the host disconnects', async () => {
    const { hostsPort, actions } = await mountApp();
    press('End terminal…: build');
    act(() => hostsPort.push(hostsOf(TERMINALS, '2', { kind: 'reconnecting', attempt: 1 })));
    await act(async () => {});
    expect(screen.queryByRole('alertdialog')).toBeNull();
    expect(actions.calls).toEqual([]);
  });

  it('End from the palette’s Enter waits for the key’s release', async () => {
    const { actions } = await mountApp();
    openPalette();
    const input = screen.getByRole('combobox', { name: 'Search spaces, terminals and panels' });
    fireEvent.change(input, { target: { value: 'End terminal' } });
    fireEvent.keyDown(input, { key: 'Enter' });
    screen.getByRole('alertdialog');
    fireEvent.click(rowButton('End'), { detail: 0 });
    fireEvent.click(rowButton('Cancel'), { detail: 0 });
    expect(screen.getByRole('alertdialog')).toBeTruthy();
    expect(actions.calls).toEqual([]);
    fireEvent.keyUp(document.body, { key: 'Enter' });
    fireEvent.click(rowButton('End'), { detail: 0 });
    expect(callsOf(actions)).toEqual([['endTerminal', HOST_A, PATH, 'term-1']]);
  });

  it('the palette offers End terminal…: and Remove terminal: for the selected space', async () => {
    const { actions } = await mountApp();
    openPalette();
    const labels = screen.getAllByRole('option').map((option) => option.querySelector('.label')?.textContent);
    expect(labels).toContain('End terminal…: build');
    expect(labels).toContain('Remove terminal: done');
    expect(labels).not.toContain('End terminal…: deploy');
    const remove = screen
      .getAllByRole('option')
      .find((option) => option.querySelector('.label')?.textContent === 'Remove terminal: done');
    fireEvent.click(remove as Element);
    await act(async () => {});
    expect(callsOf(actions)).toEqual([['removeTerminal', HOST_A, PATH, 'term-3']]);
  });

  it('a pinned tab of a removed terminal reads as gone', async () => {
    const pinned = tab('term-3');
    const { hostsPort } = await mountApp({
      layout: layoutOf({ type: 'tile', id: 't1', panels: [pinned], active: pinned }),
    });
    await act(async () => {});
    act(() => hostsPort.push(hostsOf([RUNNING], '2')));
    await act(async () => {});
    expect(screen.getByTestId('gone-terminal-message').textContent).toBe(
      'Terminal term-3 is gone. The host no longer lists it.',
    );
  });

  it('a terminal tab’s × removes only the tab', async () => {
    const pinned = tab('term-1');
    const { layoutPort, actions } = await mountApp({
      layout: layoutOf({ type: 'tile', id: 't1', panels: [pinned], active: pinned }),
    });
    await screen.findByTestId('terminal-panel');
    fireEvent.click(document.querySelector('[data-tile-id="t1"] button.tab-close') as Element);
    await act(async () => {});
    expect(mutations(layoutPort)).toEqual([[{ op: 'remove_panel', panel: pinned, tile: 't1' }]]);
    expect(actions.calls).toEqual([]);
    expect(screen.queryByRole('alertdialog')).toBeNull();
  });
});
