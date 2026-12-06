import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { type ClientState, defaultClientState } from '../../src/model/clientState';
import type { AgentView, HostsSnapshot } from '../../src/model/hosts';
import type { HostId } from '../../src/model/ids';
import { App } from '../../src/shell/App';
import { type HostRail, SpaceRail } from '../../src/shell/SpaceRail';
import { fakeXtermFactory } from '../support/fakeXterm';
import { DeferredClientStatePort } from '../support/deferredClientStatePort';
import { MemoryClientStatePort } from '../support/memoryClientStatePort';
import { MemoryHostsPort } from '../support/memoryHostsPort';
import { MemoryLayoutPort } from '../support/memoryLayoutPort';
import { MemorySpawnPort } from '../support/memorySpawnPort';
import { MemoryTerminalPort } from '../support/memoryTerminalPort';
import { installTerminalDom } from '../support/terminalDom';
import { HOST_A, HOST_B, agent, host, snapshot, space, terminal } from '../support/snapshots';

const connected = { kind: 'connected' } as const;
const COLLAPSED: HostRail = { spaceOrder: [], collapsed: true };

/** Host `mac` lists alpha (t1, t2) and beta (t3); host `mini` lists delta (t4). */
function hosts(agents: Record<string, AgentView | null> = {}, revision = '1'): HostsSnapshot {
  const t = (id: string, name: string) => terminal(id, name, name, 'running', agents[id] ?? null);
  const backend = { id: 'herdr-core', instance: 'core-a' };
  return snapshot(
    [
      host('mac', HOST_A, connected, [space(HOST_A, '/src/alpha', [t('t1', 'build'), t('t2', 'deploy')]), space(HOST_A, '/src/beta', [t('t3', 'docs')])], backend),
      host('mini', HOST_B, connected, [space(HOST_B, '/src/delta', [t('t4', 'lint')])], backend),
    ],
    revision,
  );
}

const section = (name: string) => screen.getByRole('region', { name });
const disclosure = (name: string) => within(section(name)).getByRole('button', { name: `Spaces on ${name}` });
const spaceButton = (hostName: string, name: string) => within(section(hostName)).queryByRole('button', { name });
const summary = (name: string) =>
  [...section(name).querySelectorAll('.host-attention > span')].map((part) => [
    part.getAttribute('data-state'),
    part.textContent,
  ]);

describe('collapsing a host in the rail', () => {
  it('the host header has a disclosure that hides and shows its spaces', () => {
    const snap = hosts();
    const toggles: [HostId, boolean][] = [];
    const rail = (rails: ReadonlyMap<HostId, HostRail>) => (
      <SpaceRail
        snapshot={snap}
        selected={null}
        port={new MemoryHostsPort(snap)}
        onSelect={() => undefined}
        rails={rails}
        onToggleHost={(hostId, collapsed) => toggles.push([hostId, collapsed])}
      />
    );
    const view = render(rail(new Map()));
    const button = disclosure('mac');
    expect(button.tagName).toBe('BUTTON');
    expect(button.getAttribute('type')).toBe('button');
    expect(button.getAttribute('aria-expanded')).toBe('true');
    expect(button.textContent).toBe('▾');
    const list = document.getElementById(button.getAttribute('aria-controls') ?? '');
    expect(list?.tagName).toBe('UL');
    expect(list?.hidden).toBe(false);
    expect(spaceButton('mac', 'alpha')).not.toBeNull();
    fireEvent.click(button);
    expect(toggles).toEqual([[HOST_A, true]]);

    view.rerender(rail(new Map([[HOST_A, COLLAPSED]])));
    expect(disclosure('mac')).toBe(button);
    expect(button.getAttribute('aria-expanded')).toBe('false');
    expect(button.textContent).toBe('▸');
    expect(list?.hidden).toBe(true);
    expect(spaceButton('mac', 'alpha')).toBeNull();
    expect(spaceButton('mac', 'beta')).toBeNull();
    expect(section('mac').getAttribute('data-collapsed')).toBe('true');
    // The status line stays, and the other host is untouched.
    expect(within(section('mac')).getByRole('status').textContent).toBe('Connected');
    expect(spaceButton('mini', 'delta')).not.toBeNull();
    fireEvent.click(button);
    expect(toggles).toEqual([
      [HOST_A, true],
      [HOST_A, false],
    ]);
  });

  it('a host with no host ID yet has no disclosure and stays expanded', () => {
    const snap = snapshot([host('new', null, { kind: 'connecting' }), host('mac', HOST_A, connected, [space(HOST_A, '/src/alpha')])]);
    render(
      <SpaceRail
        snapshot={snap}
        selected={null}
        port={new MemoryHostsPort(snap)}
        onSelect={() => undefined}
        onToggleHost={() => undefined}
      />,
    );
    expect(within(section('new')).queryByRole('button', { name: 'Spaces on new' })).toBeNull();
    expect(disclosure('mac')).toBeTruthy();
  });

  it('a collapsed host’s header sums its spaces’ attention, so an alert is never hidden', () => {
    const snap = hosts({
      t1: agent('blocked'),
      t2: agent('done'),
      t3: agent('blocked', { kind: 'question' }),
      t4: agent('error'),
    });
    const rail = (rails: ReadonlyMap<HostId, HostRail>, shown = snap) => (
      <SpaceRail
        snapshot={shown}
        selected={null}
        port={new MemoryHostsPort(shown)}
        onSelect={() => undefined}
        rails={rails}
        onToggleHost={() => undefined}
      />
    );
    const view = render(rail(new Map()));
    // Expanded, the rows carry the badges and the header has none.
    expect(section('mac').querySelector('.host-attention')).toBeNull();
    view.rerender(rail(new Map([[HOST_A, COLLAPSED]])));
    expect(summary('mac')).toEqual([
      ['blocked', '2 blocked'],
      ['done', '1 done'],
    ]);
    expect(
      [...section('mac').querySelectorAll('.host-attention .state-glyph')].map((glyph) => glyph.getAttribute('data-glyph')),
    ).toEqual(['bang', 'check']);
    expect(section('mini').querySelector('.host-attention')).toBeNull();
    view.rerender(rail(new Map([[HOST_B, COLLAPSED]])));
    expect(summary('mini')).toEqual([['error', '1 error']]);
    // A host that isn't live counts nothing, as its rows wouldn't.
    const dropped = snapshot([
      host('mac', HOST_A, { kind: 'dropped', reason: 'gone', detail: null, retryInMs: 1 }, snap.hosts[0]!.spaces),
    ]);
    view.rerender(rail(new Map([[HOST_A, COLLAPSED]]), dropped));
    expect(section('mac').querySelector('.host-attention')).toBeNull();
  });

  it('a collapsed failed host still shows its failure and Retry', () => {
    const snap = snapshot([
      host('mac', HOST_A, { kind: 'failed', message: 'no route', detail: 'ssh: timed out' }, [space(HOST_A, '/src/alpha')]),
    ]);
    const port = new MemoryHostsPort(snap);
    render(
      <SpaceRail
        snapshot={snap}
        selected={null}
        port={port}
        onSelect={() => undefined}
        rails={new Map([[HOST_A, COLLAPSED]])}
        onToggleHost={() => undefined}
      />,
    );
    expect(within(section('mac')).getByRole('status').textContent).toBe('no route');
    expect(section('mac').querySelector('.detail')?.textContent).toBe('ssh: timed out');
    fireEvent.click(within(section('mac')).getByRole('button', { name: 'Retry' }));
    expect(port.retryCalls).toEqual(['mac']);
  });

  it('All spaces doesn’t open a collapsed host', () => {
    const snap = hosts();
    render(
      <SpaceRail
        snapshot={snap}
        selected={null}
        port={new MemoryHostsPort(snap)}
        onSelect={() => undefined}
        onSelectTerminal={() => undefined}
        allSpaces
        rails={new Map([[HOST_A, COLLAPSED]])}
        onToggleHost={() => undefined}
      />,
    );
    expect(disclosure('mac').getAttribute('aria-expanded')).toBe('false');
    expect(within(section('mac')).queryByRole('button', { name: 'build' })).toBeNull();
    expect(within(section('mini')).getByRole('button', { name: /lint/ })).toBeTruthy();
  });
});

describe('collapsed hosts in the app', () => {
  beforeEach(() => {
    installTerminalDom();
    vi.spyOn(document, 'hasFocus').mockReturnValue(true);
  });

  afterEach(() => {
    vi.restoreAllMocks();
  });

  async function mountApp(states: ReadonlyMap<HostId, ClientState> = new Map(), start = hosts()) {
    const hostsPort = new MemoryHostsPort(start);
    const clientStatePort = new MemoryClientStatePort(states);
    const view = render(
      <App
        port={hostsPort}
        clientStatePort={clientStatePort}
        layoutPort={new MemoryLayoutPort()}
        spawnPort={new MemorySpawnPort()}
        terminalPort={new MemoryTerminalPort()}
        createAdapter={fakeXtermFactory().factory}
      />,
    );
    await screen.findByRole('navigation', { name: 'Spaces' });
    await act(async () => {});
    return { hostsPort, clientStatePort, view };
  }

  const collapsedWrites = (port: MemoryClientStatePort) =>
    port.writes.flatMap((write) => (write.kind === 'collapsed' ? [[write.hostId, write.collapsed]] : []));

  async function runPalette(query: string) {
    fireEvent.keyDown(window, { key: 'k', metaKey: true });
    await screen.findByRole('dialog', { name: 'Command palette' });
    fireEvent.change(screen.getByRole('combobox'), { target: { value: query } });
    await act(async () => {
      fireEvent.keyDown(screen.getByRole('combobox'), { key: 'Enter' });
    });
  }

  it('collapsing is stored per host and restored after a restart; expanding leaves it out', async () => {
    const first = await mountApp();
    fireEvent.click(disclosure('mac'));
    expect(disclosure('mac').getAttribute('aria-expanded')).toBe('false');
    expect(spaceButton('mac', 'alpha')).toBeNull();
    expect(disclosure('mini').getAttribute('aria-expanded')).toBe('true');
    expect(collapsedWrites(first.clientStatePort)).toEqual([[HOST_A, true]]);
    expect(first.clientStatePort.stored(HOST_A).collapsed).toBe(true);
    first.view.unmount();

    const second = await mountApp(new Map([[HOST_A, first.clientStatePort.stored(HOST_A)]]));
    await waitFor(() => expect(disclosure('mac').getAttribute('aria-expanded')).toBe('false'));
    expect(spaceButton('mac', 'alpha')).toBeNull();
    expect(second.clientStatePort.writes).toEqual([]);
    fireEvent.click(disclosure('mac'));
    expect(spaceButton('mac', 'alpha')).not.toBeNull();
    expect(collapsedWrites(second.clientStatePort)).toEqual([[HOST_A, false]]);
    expect('collapsed' in second.clientStatePort.stored(HOST_A)).toBe(false);
  });

  it('an older file without the field shows the host expanded', async () => {
    await mountApp(new Map([[HOST_A, defaultClientState()]]));
    expect(disclosure('mac').getAttribute('aria-expanded')).toBe('true');
    expect(spaceButton('mac', 'alpha')).not.toBeNull();
  });

  it('selecting a space of a collapsed host from the palette expands it, and stores that', async () => {
    const { clientStatePort } = await mountApp(new Map([[HOST_A, { ...defaultClientState(), collapsed: true }]]));
    await waitFor(() => expect(spaceButton('mac', 'beta')).toBeNull());
    await runPalette('beta');
    expect(disclosure('mac').getAttribute('aria-expanded')).toBe('true');
    expect(spaceButton('mac', 'beta')?.getAttribute('aria-current')).toBe('true');
    expect(collapsedWrites(clientStatePort)).toEqual([[HOST_A, false]]);
    expect('collapsed' in clientStatePort.stored(HOST_A)).toBe(false);
  });

  it('selecting a terminal of a collapsed host from the palette expands it', async () => {
    const { clientStatePort } = await mountApp(new Map([[HOST_B, { ...defaultClientState(), collapsed: true }]]));
    await waitFor(() => expect(disclosure('mini').getAttribute('aria-expanded')).toBe('false'));
    await runPalette('lint');
    expect(disclosure('mini').getAttribute('aria-expanded')).toBe('true');
    expect(document.querySelector('[data-term-id="t4"]')?.getAttribute('aria-current')).toBe('true');
    expect(collapsedWrites(clientStatePort)).toEqual([[HOST_B, false]]);
  });

  it('a notice for a collapsed host shows in its header, and clicking it expands the host', async () => {
    const { hostsPort, clientStatePort } = await mountApp(
      new Map([[HOST_A, { ...defaultClientState(), collapsed: true }]]),
      hosts({ t3: agent('working') }),
    );
    await waitFor(() => expect(disclosure('mac').getAttribute('aria-expanded')).toBe('false'));
    act(() => hostsPort.push(hosts({ t3: agent('blocked') }, '2')));
    await act(async () => {});
    expect(summary('mac')).toEqual([['blocked', '1 blocked']]);
    fireEvent.click(screen.getByText('Blocked: docs'));
    await act(async () => {});
    expect(disclosure('mac').getAttribute('aria-expanded')).toBe('true');
    expect(spaceButton('mac', 'beta')?.getAttribute('aria-current')).toBe('true');
    expect(section('mac').querySelector('.host-attention')).toBeNull();
    expect(collapsedWrites(clientStatePort)).toEqual([[HOST_A, false]]);
  });

  it('the palette’s Add terminal expands the selected space’s collapsed host and opens the menu', async () => {
    await mountApp();
    fireEvent.click(spaceButton('mac', 'alpha') as HTMLElement);
    await act(async () => {});
    fireEvent.click(disclosure('mac'));
    expect(screen.queryByRole('button', { name: 'Add terminal' })).toBeNull();
    await runPalette('add terminal');
    expect(disclosure('mac').getAttribute('aria-expanded')).toBe('true');
    await waitFor(() => expect(document.activeElement).toBe(screen.getByRole('menuitem', { name: /^Shell/ })));
  });

  it('a collapse made before the host’s client state loads is shown, then stored', async () => {
    const clientStatePort = new DeferredClientStatePort();
    render(
      <App
        port={new MemoryHostsPort(hosts())}
        clientStatePort={clientStatePort}
        layoutPort={new MemoryLayoutPort()}
        terminalPort={new MemoryTerminalPort()}
      />,
    );
    await screen.findByRole('navigation', { name: 'Spaces' });
    fireEvent.click(disclosure('mac'));
    expect(disclosure('mac').getAttribute('aria-expanded')).toBe('false');
    expect(clientStatePort.writes).toEqual([]);
    await act(async () => clientStatePort.resolve(HOST_A, defaultClientState()));
    expect(disclosure('mac').getAttribute('aria-expanded')).toBe('false');
    expect(clientStatePort.writes).toEqual([{ kind: 'collapsed', hostId: HOST_A, collapsed: true }]);
  });

  it('a selection after a held collapse wins: the host loads expanded', async () => {
    const clientStatePort = new DeferredClientStatePort();
    render(
      <App
        port={new MemoryHostsPort(hosts())}
        clientStatePort={clientStatePort}
        layoutPort={new MemoryLayoutPort()}
        terminalPort={new MemoryTerminalPort()}
      />,
    );
    await screen.findByRole('navigation', { name: 'Spaces' });
    fireEvent.click(spaceButton('mac', 'alpha') as HTMLElement);
    fireEvent.click(disclosure('mac'));
    await runPalette('beta');
    expect(disclosure('mac').getAttribute('aria-expanded')).toBe('true');
    await act(async () => clientStatePort.resolve(HOST_A, { ...defaultClientState(), collapsed: true }));
    expect(disclosure('mac').getAttribute('aria-expanded')).toBe('true');
    expect(spaceButton('mac', 'beta')?.getAttribute('aria-current')).toBe('true');
    expect(clientStatePort.writes.filter((write) => write.kind === 'collapsed')).toEqual([
      { kind: 'collapsed', hostId: HOST_A, collapsed: false },
    ]);
  });

  it('collapsing moves no focus', async () => {
    await mountApp();
    const button = disclosure('mac');
    button.focus();
    fireEvent.click(button);
    expect(document.activeElement).toBe(button);
  });
});
