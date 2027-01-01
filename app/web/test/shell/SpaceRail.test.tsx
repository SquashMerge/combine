import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';
import type { HostView } from '../../src/model/hosts';
import { spaceKeyId } from '../../src/model/space';
import { App } from '../../src/shell/App';
import { SpaceRail } from '../../src/shell/SpaceRail';
import { MemoryHostsPort } from '../support/memoryHostsPort';
import { MemoryLayoutPort } from '../support/memoryLayoutPort';
import { MemoryTerminalPort } from '../support/memoryTerminalPort';
import { MemoryClientStatePort } from '../support/memoryClientStatePort';
import { HOST_A, HOST_B, agent, host, loadFixtureSnapshot, snapshot, space, terminal } from '../support/snapshots';

async function mount(port: MemoryHostsPort) {
  const view = render(<App terminalPort={new MemoryTerminalPort()} layoutPort={new MemoryLayoutPort()} port={port} clientStatePort={new MemoryClientStatePort()} />);
  await screen.findByRole('navigation', { name: 'Spaces' });
  return view;
}

const connected = { kind: 'connected' } as const;

describe('SpaceRail', () => {
  it('opens with the brand header: the logo, then the wordmark', () => {
    const hosts = snapshot([host('a', HOST_A, connected)]);
    const view = render(
      <SpaceRail snapshot={hosts} selected={null} port={new MemoryHostsPort(hosts)} onSelect={() => undefined} />,
    );
    const header = view.container.querySelector('nav[aria-label="Spaces"]')?.firstElementChild;
    expect(header?.className).toBe('rail-header');
    const brand = header?.firstElementChild;
    expect(brand?.className).toBe('rail-brand');
    const logo = brand?.querySelector('img[alt=""]');
    expect(logo?.getAttribute('src')).toMatch(/combine-icon-small\.svg$/);
    expect(brand?.textContent).toBe('Combine');
  });

  it.each([
    [{ kind: 'connected' }, 'check', 'Connected'],
    [{ kind: 'connecting' }, 'half-ring', 'Connecting…'],
    [{ kind: 'reconnecting', attempt: 2 }, 'half-ring', 'Reconnecting (attempt 2)…'],
    [
      { kind: 'dropped', reason: 'gone', detail: null, retryInMs: 1000 },
      'ring',
      'Dropped: gone. Retrying in 1 s.',
    ],
    [{ kind: 'failed', message: 'no route', detail: null }, 'cross', 'no route'],
  ] as const)('shows a %j host with its glyph before the unchanged text', (connection, glyph, text) => {
    const hosts = snapshot([host('a', HOST_A, connection)]);
    const view = render(
      <SpaceRail snapshot={hosts} selected={null} port={new MemoryHostsPort(hosts)} onSelect={() => undefined} />,
    );
    const status = view.container.querySelector('[role="status"]');
    expect(status?.firstElementChild?.getAttribute('data-glyph')).toBe(glyph);
    expect(status?.textContent).toBe(text);
  });

  it('marks read-only spaces', async () => {
    const hosts = snapshot([
      host('a', HOST_A, connected, [space(HOST_A, '/src/alpha'), space(HOST_A, '/src/beta')]),
    ]);
    const view = render(
      <SpaceRail
        snapshot={hosts}
        selected={null}
        port={new MemoryHostsPort(hosts)}
        readOnlySpaces={new Set([spaceKeyId({ hostId: HOST_A, path: '/src/beta' })])}
        onSelect={() => undefined}
      />,
    );
    const rail = within(view.container);
    expect(rail.getByRole('button', { name: /^beta/ }).getAttribute('data-read-only')).toBe('true');
    expect(rail.getByRole('button', { name: /^beta/ }).textContent).toContain('read-only');
    expect(rail.getByRole('button', { name: 'alpha' }).hasAttribute('data-read-only')).toBe(false);
  });

  it("lists each space by the daemon's name for it, with its path as the title, sorted by name", () => {
    const hosts = snapshot([
      host('a', HOST_A, connected, [
        space(HOST_A, '/src/trellis', [terminal('hc:t1', 'claude')], 'combine'),
        space(HOST_A, '/src/zeta', [], 'alpha'),
      ]),
    ]);
    const view = render(
      <SpaceRail snapshot={hosts} selected={null} port={new MemoryHostsPort(hosts)} onSelect={() => undefined} />,
    );
    const names = [...view.container.querySelectorAll('.space-name')].map((name) => name.textContent);
    expect(names).toEqual(['alpha', 'combine']);
    const button = within(view.container).getByRole('button', { name: 'combine' });
    expect(button.getAttribute('title')).toBe('/src/trellis');
    expect(within(view.container).queryByRole('button', { name: 'trellis' })).toBeNull();
  });

  it('shows an invalid hosts.json with its fix hint', async () => {
    const error = 'hosts.json has version 2; this Combine reads version 1';
    await mount(new MemoryHostsPort(snapshot([host('a', HOST_A, connected)], '1', error)));
    expect(screen.getByRole('alert').textContent).toBe(error);
    const hint = document.querySelector('.config-hint');
    expect(hint?.textContent).toBe('Fix /cfg/hosts.json and restart Combine. Combine has not changed the file.');
    expect(hint?.querySelector('code')?.textContent).toBe('/cfg/hosts.json');
    expect(document.querySelectorAll('section[data-connection]')).toHaveLength(0);
  });

  it('shows where to add hosts when there are none', async () => {
    await mount(new MemoryHostsPort(snapshot([])));
    const hints = [...document.querySelectorAll('.config-hint')].map((hint) => hint.textContent);
    expect(hints).toEqual(['Combine isn’t connected to a machine yet.', 'Add your machines to /cfg/hosts.json.']);
    expect(document.querySelector('.config-hint code')?.textContent).toBe('/cfg/hosts.json');
    expect(screen.queryByRole('button', { name: 'Set up this Mac' })).toBeNull();
  });

  it("shows a failed host's version mismatch message with Retry", async () => {
    const message = 'protocol version mismatch: client 1, daemon 2';
    const port = new MemoryHostsPort(
      snapshot([host('mini', null, { kind: 'failed', message, detail: null })]),
    );
    await mount(port);
    const section = screen.getByRole('region', { name: 'mini' });
    expect(within(section).getByRole('status').textContent).toBe(message);
    expect(section.querySelector('.detail')).toBeNull();
    fireEvent.click(within(section).getByRole('button', { name: 'Retry' }));
    expect(port.retryCalls).toEqual(['mini']);
  });

  it('shows a rejected Retry under the button, and clears it on the next try', async () => {
    const hosts = snapshot([host('mini', null, { kind: 'failed', message: 'nope', detail: null })]);
    const port = new MemoryHostsPort(hosts);
    const refusal = new Error('no host named "mini" in hosts.json');
    const results = [Promise.reject(refusal), new Promise<void>(() => undefined)];
    port.retryHost = () => results.shift() ?? Promise.resolve();
    render(<SpaceRail snapshot={hosts} selected={null} port={port} onSelect={() => undefined} />);
    const section = screen.getByRole('region', { name: 'mini' });
    fireEvent.click(within(section).getByRole('button', { name: 'Retry' }));
    expect((await within(section).findByRole('alert')).textContent).toBe(
      'Retry failed: no host named "mini" in hosts.json',
    );
    fireEvent.click(within(section).getByRole('button', { name: 'Retry' }));
    expect(within(section).queryByRole('alert')).toBeNull();
  });

  it("shows a failed host's SSH failure message and detail", async () => {
    const fixture = loadFixtureSnapshot();
    const work = fixture.hosts.find((h) => h.name === 'work-mbp');
    if (work === undefined || work.connection.kind !== 'failed') throw new Error('fixture');
    await mount(new MemoryHostsPort(fixture));
    const section = screen.getByRole('region', { name: 'work-mbp' });
    expect(within(section).getByRole('status').textContent).toBe(work.connection.message);
    expect(section.querySelector('.detail')?.textContent).toBe(
      'example@work-mbp.local: Permission denied (publickey).',
    );
    expect(within(section).getByRole('button', { name: 'Retry' })).toBeTruthy();
  });

  it('marks_the_subscribed_fixture_terminal_and_not_the_other', async () => {
    await mount(new MemoryHostsPort(loadFixtureSnapshot()));
    fireEvent.click(screen.getByRole('button', { name: 'Terminals in trellis app' }));
    const mark = document.querySelector('li[data-term-id="hc:t8"] [data-events-mark]');
    expect(mark?.getAttribute('data-events-mark')).toBe('prompt');
    expect(document.querySelector('li[data-term-id="hc:t9"] [data-events-mark]')).toBeNull();
  });

  it('shows Retry only for failed hosts', async () => {
    await mount(new MemoryHostsPort(loadFixtureSnapshot()));
    const retries = screen.getAllByRole('button', { name: 'Retry' });
    expect(retries).toHaveLength(1);
    expect(retries[0]?.closest('section')?.getAttribute('aria-label')).toBe('work-mbp');
  });

  it('says in plain words that a host’s Combine is of another version, with what helps', async () => {
    const other = (name: string, id: typeof HOST_A, combine: 'older' | 'newer', thisMac = false): HostView => ({
      ...host(name, id, { kind: 'failed', message: 'protocol version mismatch: client 34, daemon 33', detail: null }), thisMac, combine,
    });
    const update = vi.fn();
    const newerApp = vi.fn();
    const draw = (hosts: HostView[]) => (
      <SpaceRail snapshot={snapshot(hosts)} selected={null} port={new MemoryHostsPort(snapshot([]))} onSelect={() => {}}
        onSetUp={update} onNewerApp={newerApp} />
    );
    const { rerender } = render(draw([other('mini', HOST_A, 'older', true), other('laptop', HOST_B, 'older')]));
    const of = (name: string) => within(screen.getByRole('region', { name }));
    const buttons = (name: string) => of(name).getAllByRole('button').map((button) => button.textContent);
    expect(of('mini').getByRole('status').textContent).toBe('Combine on this Mac is older than this app.');
    expect(of('mini').getByRole('status').querySelector('[data-glyph="bang"]')).not.toBeNull();
    expect(buttons('mini')).toEqual(['Update this Mac…', 'Retry']);
    expect(of('laptop').getByRole('status').textContent).toBe('Combine on laptop is older than this app.');
    expect(buttons('laptop')).toEqual(['Retry']);
    fireEvent.click(of('mini').getByRole('button', { name: 'Update this Mac…' }));
    expect(update).toHaveBeenCalledOnce();
    rerender(draw([other('mini', HOST_A, 'newer', true)]));
    expect(of('mini').getByRole('status').textContent).toBe('Combine on this Mac is newer than this app.');
    expect(buttons('mini')).toEqual(['Get the newer app', 'Retry']);
    fireEvent.click(of('mini').getByRole('button', { name: 'Get the newer app' }));
    expect(newerApp).toHaveBeenCalledOnce();
  });

  it('keeps a removed host’s row, with nothing to press', () => {
    render(<SpaceRail snapshot={snapshot([host('mini', HOST_A, { kind: 'removed' })])} selected={null}
      port={new MemoryHostsPort(snapshot([]))} onSelect={() => {}} onSetUp={() => {}} />);
    const row = within(screen.getByRole('region', { name: 'mini' }));
    expect(row.getByRole('status').textContent).toBe('Removed. It goes when you open Combine again.');
    expect(row.queryByRole('button')).toBeNull();
  });

  it('renders one section per host in hosts.json order', async () => {
    await mount(
      new MemoryHostsPort(
        snapshot([host('zeta', null, { kind: 'connecting' }), host('alpha', HOST_A, connected), host('mid', null, { kind: 'connecting' })]),
      ),
    );
    const names = [...document.querySelectorAll('nav > section')].map((s) => s.getAttribute('aria-label'));
    expect(names).toEqual(['zeta', 'alpha', 'mid']);
  });

  it('lists spaces by folder name', async () => {
    await mount(
      new MemoryHostsPort(
        snapshot([
          host('a', HOST_A, connected, [
            space(HOST_A, '/src/Zed'),
            space(HOST_A, '/src/alpha'),
            space(HOST_A, '/src/Beta'),
          ]),
        ]),
      ),
    );
    const buttons = [...screen.getByRole('region', { name: 'a' }).querySelectorAll('button.space-button')];
    expect(buttons.map((b) => b.textContent)).toEqual(['alpha', 'Beta', 'Zed']);
    expect(buttons[0]?.getAttribute('title')).toBe('/src/alpha');
  });

  it('shows No spaces for a connected host without spaces', async () => {
    await mount(new MemoryHostsPort(snapshot([host('a', HOST_A, connected)])));
    expect(screen.getByText('No spaces')).toBeTruthy();
  });

  it('reads state through the injected port', async () => {
    const port = new MemoryHostsPort(snapshot([host('first', null, { kind: 'connecting' })]));
    await mount(port);
    expect(screen.getByRole('region', { name: 'first' })).toBeTruthy();
    act(() => port.push(snapshot([host('second', null, { kind: 'connecting' })], '2')));
    expect(screen.getByRole('region', { name: 'second' })).toBeTruthy();
    expect(screen.queryByRole('region', { name: 'first' })).toBeNull();
  });

  it("dims a dropped host's spaces and restores them after reconnect", async () => {
    const detail = 'ssh: connect to host mini port 22: Operation timed out';
    const port = new MemoryHostsPort(
      snapshot([host('mini', HOST_B, connected, [space(HOST_B, '/src/mimir')])]),
    );
    await mount(port);
    const dims = () => {
      const section = screen.getByRole('region', { name: 'mini' });
      return [
        section.getAttribute('data-dimmed'),
        within(section).getByRole('button', { name: 'mimir' }).getAttribute('data-dimmed'),
      ];
    };
    expect(dims()).toEqual(['false', 'false']);
    act(() =>
      port.setConnection('mini', { kind: 'dropped', reason: 'connection closed', detail, retryInMs: 4000 }),
    );
    expect(dims()).toEqual(['true', 'true']);
    expect(document.querySelector('.detail')?.textContent).toBe(detail);
    act(() => port.setConnection('mini', { kind: 'reconnecting', attempt: 1 }));
    expect(dims()).toEqual(['true', 'true']);
    act(() => port.setConnection('mini', connected));
    expect(dims()).toEqual(['false', 'false']);
  });

  it('selection is keyed by host ID and path', async () => {
    const mk = (nameB: string, revision: string) =>
      snapshot(
        [
          host('one', HOST_A, connected, [space(HOST_A, '/src/app')]),
          host(nameB, HOST_B, connected, [space(HOST_B, '/src/app')]),
        ],
        revision,
      );
    const port = new MemoryHostsPort(mk('two', '1'));
    await mount(port);
    const button = (name: string) =>
      within(screen.getByRole('region', { name })).getByRole('button', { name: 'app' });
    fireEvent.click(button('two'));
    expect(button('one').getAttribute('aria-current')).toBeNull();
    expect(button('two').getAttribute('aria-current')).toBe('true');
    act(() => port.push(mk('renamed', '2')));
    await waitFor(() => expect(button('renamed').getAttribute('aria-current')).toBe('true'));
    expect(button('one').getAttribute('aria-current')).toBeNull();
  });

  describe('attention badges', () => {
    const terminals = () => [
      terminal('t1', 'a', 'a', 'running', agent('blocked')),
      terminal('t2', 'b', 'b', 'running', agent('blocked')),
      terminal('t3', 'c', 'c', 'running', agent('error')),
      terminal('t4', 'd', 'd', 'running', agent('done')),
      terminal('t5', 'e', 'e', 'running', agent('unknown')),
      terminal('t6', 'f', 'f', 'running'),
    ];
    const badgeOf = (container: HTMLElement) => container.querySelector('.space-attention');

    it('a space row counts blocked, error and unviewed done', () => {
      const hosts = snapshot([host('a', HOST_A, connected, [space(HOST_A, '/src/alpha', terminals())])]);
      const view = render(
        <SpaceRail snapshot={hosts} selected={null} port={new MemoryHostsPort(hosts)} onSelect={() => undefined} />,
      );
      const badge = badgeOf(view.container);
      expect([...(badge?.children ?? [])].map((part) => [part.getAttribute('data-state'), part.textContent])).toEqual([
        ['blocked', '2 blocked'],
        ['error', '1 error'],
        ['done', '1 done'],
      ]);
      expect([...(badge?.querySelectorAll('.state-glyph') ?? [])].map((g) => g.getAttribute('data-glyph'))).toEqual([
        'bang',
        'cross',
        'check',
      ]);
      expect(badge?.previousElementSibling?.className).toBe('space-button');
    });

    it('says how much waits for the user beside it, as a button that shows it (#540)', () => {
      const hosts = snapshot([host('a', HOST_A, connected, [space(HOST_A, '/src/alpha', terminals()), space(HOST_A, '/src/beta')])]);
      const shown = vi.fn();
      const chosen = vi.fn();
      const view = render(
        <SpaceRail
          snapshot={hosts} selected={null} port={new MemoryHostsPort(hosts)} onSelect={chosen}
          waitingIn={new Map([[spaceKeyId({ hostId: HOST_A, path: '/src/alpha' }), 3]])} onShowWaiting={shown}
        />,
      );
      const waiting = within(view.container).getByRole('button', { name: '3 waiting for you in alpha' });
      expect(waiting.previousElementSibling).toBe(badgeOf(view.container));
      expect(waiting.querySelector('svg')?.getAttribute('data-glyph')).toBe('flag');
      expect(view.container.querySelectorAll('.space-waiting')).toHaveLength(1);
      fireEvent.click(waiting);
      expect(shown).toHaveBeenCalledWith({ hostId: HOST_A, path: '/src/alpha' }, waiting);
      expect(chosen).not.toHaveBeenCalled();
    });

    it('no badge without attention or on a host that isn’t live', () => {
      const quiet = snapshot([
        host('a', HOST_A, connected, [
          space(HOST_A, '/src/alpha', [terminal('t1', 'a', 'a', 'running', agent('working')), terminal('t2', 'b')]),
        ]),
      ]);
      const stale = snapshot([
        { ...host('a', HOST_A, connected, [space(HOST_A, '/src/alpha', terminals())]), spacesLive: false },
        host('b', HOST_B, { kind: 'dropped', reason: 'gone', detail: null, retryInMs: 1 }, [
          space(HOST_B, '/src/beta', terminals()),
        ]),
      ]);
      for (const hosts of [quiet, stale]) {
        const view = render(
          <SpaceRail snapshot={hosts} selected={null} port={new MemoryHostsPort(hosts)} onSelect={() => undefined} />,
        );
        expect(badgeOf(view.container)).toBeNull();
        view.unmount();
      }
    });
  });

  it('only the selected space’s rows get terminal actions, also with All spaces on', () => {
    const hosts = snapshot([
      host(
        'a',
        HOST_A,
        connected,
        [
          space(HOST_A, '/src/alpha', [terminal('t1', 'one', 'sh', 'running')]),
          space(HOST_A, '/src/beta', [terminal('t2', 'two', 'sh', 'exited')]),
        ],
        { id: 'herdr-core', instance: 'core-a' },
      ),
    ]);
    const calls: unknown[][] = [];
    const rail = (allSpaces: boolean) => (
      <SpaceRail
        snapshot={hosts}
        selected={{ hostId: HOST_A, path: '/src/alpha' }}
        port={new MemoryHostsPort(hosts)}
        onSelect={() => undefined}
        onSelectTerminal={() => undefined}
        allSpaces={allSpaces}
        onTerminalAction={(key, t, action, opener) => calls.push([key.path, t.id, action, opener])}
      />
    );
    const view = render(rail(false));
    expect(document.querySelectorAll('button.terminal-action')).toHaveLength(1);
    fireEvent.click(document.querySelector('li[data-term-id="t1"] button.terminal-action') as Element, { detail: 1 });
    expect(calls).toEqual([['/src/alpha', 't1', 'end', 'pointer']]);
    view.unmount();
    render(rail(true));
    expect(document.querySelectorAll('li[data-term-id]')).toHaveLength(2);
    expect([...document.querySelectorAll('button.terminal-action')].map((b) => b.getAttribute('aria-label'))).toEqual([
      'End terminal…: one',
    ]);
  });

  it('shows the Settings button last, only when it can be opened', () => {
    const hosts = snapshot([host('a', HOST_A, connected, [space(HOST_A, '/src/alpha', [])])]);
    const port = new MemoryHostsPort(hosts);
    const view = render(<SpaceRail snapshot={hosts} selected={null} port={port} onSelect={() => undefined} />);
    expect(screen.queryByRole('button', { name: 'Settings' })).toBeNull();
    view.unmount();
    const calls: string[] = [];
    const { container } = render(
      <SpaceRail
        snapshot={hosts}
        selected={null}
        port={port}
        onSelect={() => undefined}
        onOpenSettings={() => calls.push('open')}
      />,
    );
    const button = screen.getByRole('button', { name: 'Settings' });
    expect(container.querySelector('nav')?.lastElementChild).toBe(button);
    expect(button.className).toBe('rail-settings');
    fireEvent.click(button);
    expect(calls).toEqual(['open']);
  });
});
