import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { type ClientState, defaultClientState } from '../../src/model/clientState';
import type { AgentView, HostsSnapshot } from '../../src/model/hosts';
import type { DecimalU64, HostId, TermId } from '../../src/model/ids';
import type { LayoutNode, LayoutSnapshot } from '../../src/model/layout';
import { ACTIVE_TERMINAL_TAB } from '../../src/model/terminalTabs';
import { App } from '../../src/shell/App';
import { fakeXtermFactory } from '../support/fakeXterm';
import { MemoryClientStatePort } from '../support/memoryClientStatePort';
import { MemoryHostsPort } from '../support/memoryHostsPort';
import { MemoryLayoutPort, defaultLayoutSnapshot, oneTab } from '../support/memoryLayoutPort';
import { MemoryTerminalPort } from '../support/memoryTerminalPort';
import { HOST_A, agent, host, snapshot, space, terminal } from '../support/snapshots';
import { installTerminalDom } from '../support/terminalDom';

const ALPHA = '/src/alpha';
const BETA = '/src/beta';
const connected = { kind: 'connected' } as const;

interface Options {
  agents?: Record<string, AgentView | null>;
  number?: string;
  revision?: number;
}

/** alpha holds t1 and t2; beta holds t3. Each terminal's agent comes from `agents`. */
function hostsOf({ agents = {}, number = '1', revision = 1 }: Options = {}): HostsSnapshot {
  const t = (id: string, name: string) => terminal(id, name, name, 'running', agents[id] ?? null);
  const base = host(
    'mac',
    HOST_A,
    connected,
    [space(HOST_A, ALPHA, [t('t1', 'build'), t('t2', 'deploy')]), space(HOST_A, BETA, [t('t3', 'docs')])],
    { id: 'herdr-core', instance: 'core-a' },
  );
  return snapshot([{ ...base, connectionNumber: number as DecimalU64 }], String(revision));
}

function stored(activeTerminal: string | null): ClientState {
  return {
    ...defaultClientState(),
    lastSpace: { spaceId: ALPHA, selectedAtMs: '5' as DecimalU64 },
    spaces:
      activeTerminal === null
        ? {}
        : {
            [ALPHA]: {
              spaceId: ALPHA,
              focusedTile: null,
              activeTerminal: activeTerminal as TermId,
              activeTabs: {},
            },
          },
  };
}

function followActive(): LayoutSnapshot {
  const root: LayoutNode = { type: 'tile', id: 't1', panels: [ACTIVE_TERMINAL_TAB], active: ACTIVE_TERMINAL_TAB };
  return { space: ALPHA, layoutRevision: '1' as DecimalU64, tabs: oneTab(root), readOnly: false, error: null, dropped: null };
}

async function mountApp(initial: HostsSnapshot, layout: LayoutSnapshot | null = null, active: string | null = null) {
  const hostsPort = new MemoryHostsPort(initial);
  const layoutPort = new MemoryLayoutPort();
  const clientStatePort = new MemoryClientStatePort(new Map<HostId, ClientState>([[HOST_A, stored(active)]]));
  const view = render(
    <App
      port={hostsPort}
      clientStatePort={clientStatePort}
      layoutPort={layoutPort}
      terminalPort={new MemoryTerminalPort()}
      createAdapter={fakeXtermFactory().factory}
    />,
  );
  await screen.findByRole('navigation', { name: 'Spaces' });
  if (layout !== null) {
    await waitFor(() => expect(layoutPort.calls).toHaveLength(1));
    act(() => layoutPort.push(HOST_A, layout));
  } else {
    act(() => layoutPort.push(HOST_A, defaultLayoutSnapshot(ALPHA)));
  }
  await act(async () => {});
  return { hostsPort, view, clientStatePort };
}

const noticeTitles = () =>
  [...document.querySelectorAll('.agent-notice-title')].map((title) => title.textContent);
const spaceButton = (name: string) => within(screen.getByRole('region', { name: 'mac' })).getByRole('button', { name });
const termItem = (id: string) => document.querySelector(`[data-term-id="${id}"]`);
const push = async (port: MemoryHostsPort, next: HostsSnapshot) => {
  act(() => port.push(next));
  await act(async () => {});
};

beforeEach(() => {
  installTerminalDom();
  vi.spyOn(document, 'hasFocus').mockReturnValue(true);
});

afterEach(() => {
  vi.restoreAllMocks();
});

describe('App agent status', () => {
  it('a terminal turning blocked shows one notice; the same state again shows no second', async () => {
    const { hostsPort } = await mountApp(hostsOf({ agents: { t1: agent('working') } }));
    expect(noticeTitles()).toEqual([]);
    await push(hostsPort, hostsOf({ agents: { t1: agent('blocked', { kind: 'permission' }) }, revision: 2 }));
    expect(noticeTitles()).toEqual(['Blocked: build']);
    expect(document.querySelector('.agent-notice-detail')?.textContent).toBe('mac alpha permission');
    await push(hostsPort, hostsOf({ agents: { t1: agent('blocked', { kind: 'permission' }) }, revision: 3 }));
    expect(noticeTitles()).toEqual(['Blocked: build']);
    await push(hostsPort, hostsOf({ agents: { t1: agent('working') }, revision: 4 }));
    expect(noticeTitles()).toEqual([]);
  });

  it('no notice for the terminal in the focused tile of a focused window, one when the window is blurred', async () => {
    const working = { t1: agent('working') };
    const { hostsPort } = await mountApp(hostsOf({ agents: working }), followActive(), 't1');
    await push(hostsPort, hostsOf({ agents: { t1: agent('blocked') }, revision: 2 }));
    expect(noticeTitles()).toEqual([]);
    await push(hostsPort, hostsOf({ agents: working, revision: 3 }));
    act(() => {
      fireEvent.blur(window);
    });
    await push(hostsPort, hostsOf({ agents: { t1: agent('blocked') }, revision: 4 }));
    expect(noticeTitles()).toEqual(['Blocked: build']);
    act(() => {
      fireEvent.focus(window);
    });
    await act(async () => {});
    expect(noticeTitles()).toEqual([]);
  });

  it('an agent already blocked when the app starts shows a notice; clicking it opens the terminal', async () => {
    await mountApp(hostsOf({ agents: { t3: agent('blocked', { kind: 'question' }), t2: agent('error'), t1: agent('working') } }));
    expect(noticeTitles()).toEqual(['Blocked: docs', 'Error: deploy']);
    expect(spaceButton('alpha').getAttribute('aria-current')).toBe('true');
    fireEvent.click(screen.getByText('Blocked: docs'));
    await act(async () => {});
    expect(spaceButton('beta').getAttribute('aria-current')).toBe('true');
    expect(termItem('t3')?.getAttribute('aria-current')).toBe('true');
  });

  it('an agent already blocked at start in the focused tile of a focused window shows no notice', async () => {
    await mountApp(hostsOf({ agents: { t1: agent('blocked') } }), followActive(), 't1');
    expect(noticeTitles()).toEqual([]);
  });

  it('a reconnect announces an agent that turned blocked while away, even when the drop was never rendered', async () => {
    const { hostsPort } = await mountApp(hostsOf({ agents: { t1: agent('working') } }));
    act(() => {
      hostsPort.push(hostsOf({ agents: { t1: agent('working') }, number: '1', revision: 2 }));
      hostsPort.push(hostsOf({ agents: { t1: agent('blocked') }, number: '2', revision: 3 }));
    });
    await act(async () => {});
    expect(noticeTitles()).toEqual(['Blocked: build']);
    await push(hostsPort, hostsOf({ agents: { t1: agent('error') }, number: '2', revision: 4 }));
    expect(noticeTitles()).toEqual(['Error: build']);
  });

  it('a reconnect to the same core does not announce an agent that stayed blocked again', async () => {
    const { hostsPort } = await mountApp(hostsOf({ agents: { t1: agent('working') } }));
    await push(hostsPort, hostsOf({ agents: { t1: agent('blocked') }, revision: 2 }));
    expect(noticeTitles()).toEqual(['Blocked: build']);
    act(() => {
      hostsPort.push(hostsOf({ agents: { t1: agent('blocked') }, number: '1', revision: 3 }));
      hostsPort.push(hostsOf({ agents: { t1: agent('blocked') }, number: '2', revision: 4 }));
    });
    await act(async () => {});
    expect(noticeTitles()).toEqual([]);
  });

  it("a notice goes when a new connection arrives, and a replacement core's blocked agent gets its own", async () => {
    const { hostsPort } = await mountApp(hostsOf({ agents: { t1: agent('working') } }));
    await push(hostsPort, hostsOf({ agents: { t1: agent('blocked') }, revision: 2 }));
    expect(noticeTitles()).toEqual(['Blocked: build']);
    // The new core reuses t1, now in beta and still blocked; the drop and the reconnect land together.
    const reused = host(
      'mac',
      HOST_A,
      connected,
      [space(HOST_A, ALPHA, []), space(HOST_A, BETA, [terminal('t1', 'other', 'other', 'running', agent('blocked'))])],
      { id: 'herdr-core', instance: 'core-b' },
    );
    act(() => {
      hostsPort.push(hostsOf({ agents: { t1: agent('blocked') }, number: '1', revision: 3 }));
      hostsPort.push(snapshot([{ ...reused, connectionNumber: '2' as DecimalU64 }], '4'));
    });
    await act(async () => {});
    // The old core's notice is gone; the new core's t1 is another terminal, already blocked.
    expect(noticeTitles()).toEqual(['Blocked: other']);
  });

  it('clicking a notice selects the space and makes the terminal active', async () => {
    const { hostsPort } = await mountApp(hostsOf({ agents: { t3: agent('working') } }));
    expect(spaceButton('alpha').getAttribute('aria-current')).toBe('true');
    await push(hostsPort, hostsOf({ agents: { t3: agent('blocked') }, revision: 2 }));
    fireEvent.click(screen.getByText('Blocked: docs'));
    await act(async () => {});
    expect(spaceButton('beta').getAttribute('aria-current')).toBe('true');
    expect(spaceButton('alpha').getAttribute('aria-current')).toBeNull();
    expect(termItem('t3')?.getAttribute('aria-current')).toBe('true');
    expect(noticeTitles()).toEqual([]);
  });

  it('a Blocked: palette entry focuses the terminal', async () => {
    await mountApp(hostsOf({ agents: { t3: agent('blocked', { kind: 'question' }) } }));
    fireEvent.keyDown(window, { key: 'k', metaKey: true });
    await screen.findByRole('dialog', { name: 'Command palette' });
    fireEvent.change(screen.getByRole('combobox'), { target: { value: 'Blocked' } });
    const options = within(screen.getByRole('listbox')).getAllByRole('option');
    expect(options).toHaveLength(1);
    expect(options[0]?.textContent).toContain('Blocked: docs');
    expect(options[0]?.textContent).toContain('question');
    fireEvent.keyDown(screen.getByRole('combobox'), { key: 'Enter' });
    await act(async () => {});
    expect(spaceButton('beta').getAttribute('aria-current')).toBe('true');
    expect(termItem('t3')?.getAttribute('aria-current')).toBe('true');
  });

  it('a done badge stays until the terminal is viewed and returns after a remount', async () => {
    const done = hostsOf({ agents: { t1: agent('done', { turn: '4' as DecimalU64 }) } });
    const attention = () => document.querySelector('[data-space-id$="alpha"] .space-attention')?.textContent ?? null;
    const first = await mountApp(done);
    expect(attention()).toBe('1 done');
    await push(first.hostsPort, hostsOf({ agents: { t1: agent('done', { turn: '4' as DecimalU64 }) }, revision: 2 }));
    expect(attention()).toBe('1 done');
    fireEvent.click(spaceButton('alpha'));
    fireEvent.click(within(document.querySelector('[data-term-id="t1"]') as HTMLElement).getByRole('button', { name: /^build/ }));
    await act(async () => {});
    expect(attention()).toBeNull();
    await push(first.hostsPort, hostsOf({ agents: { t1: agent('done', { turn: '4' as DecimalU64 }) }, revision: 3 }));
    expect(attention()).toBeNull();
    await push(first.hostsPort, hostsOf({ agents: { t1: agent('done', { turn: '5' as DecimalU64 }) }, revision: 4 }));
    expect(attention()).toBe('1 done');
    first.view.unmount();
    await mountApp(done);
    expect(attention()).toBe('1 done');
  });
});
