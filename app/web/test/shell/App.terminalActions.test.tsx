import { act, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { beforeEach, describe, expect, it } from 'vitest';
import { type ClientState, defaultClientState } from '../../src/model/clientState';
import type { BackendView, HostsSnapshot } from '../../src/model/hosts';
import type { DecimalU64, HostId, TermId } from '../../src/model/ids';
import type { LayoutNode, LayoutOp, LayoutSnapshot } from '../../src/model/layout';
import { terminalTabId } from '../../src/model/terminalTabs';
import { App } from '../../src/shell/App';
import { fakeXtermFactory } from '../support/fakeXterm';
import { MemoryClientStatePort } from '../support/memoryClientStatePort';
import { MemoryHostsPort } from '../support/memoryHostsPort';
import { MemoryLayoutPort, defaultLayoutSnapshot } from '../support/memoryLayoutPort';
import { MemoryTerminalActionPort } from '../support/memoryTerminalActionPort';
import { MemoryTerminalPort } from '../support/memoryTerminalPort';
import { HOST_A, host, snapshot, space, terminal } from '../support/snapshots';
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
        groupState: {},
      },
    },
  };
}

function layoutOf(root: LayoutNode): LayoutSnapshot {
  return { space: PATH, layoutRevision: '1' as DecimalU64, root, readOnly: false, error: null, dropped: null };
}

async function mountApp({ layout, withPort = true }: { layout?: LayoutSnapshot; withPort?: boolean } = {}) {
  const hostsPort = new MemoryHostsPort(hostsOf());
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

describe('App terminal actions', () => {
  it('Remove sends removeTerminal once, with no question', async () => {
    const { actions } = await mountApp();
    press('Remove terminal: done');
    await act(async () => {});
    expect(screen.queryByRole('alertdialog')).toBeNull();
    expect(callsOf(actions)).toEqual([['removeTerminal', HOST_A, PATH, 'term-3']]);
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
    expect(mutations(layoutPort)).toEqual([[{ op: 'remove_panel', panel: pinned }]]);
    expect(actions.calls).toEqual([]);
    expect(screen.queryByRole('alertdialog')).toBeNull();
  });
});
