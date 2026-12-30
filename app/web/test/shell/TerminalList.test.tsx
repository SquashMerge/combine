import { act, cleanup, fireEvent, render, screen, within } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';
import { App } from '../../src/shell/App';
import { TerminalList } from '../../src/shell/TerminalList';
import { terminalKey } from '../../src/model/agent';
import type { TermId } from '../../src/model/ids';
import { MemoryHostsPort } from '../support/memoryHostsPort';
import { MemoryLayoutPort } from '../support/memoryLayoutPort';
import { MemorySpawnPort } from '../support/memorySpawnPort';
import { MemoryTerminalPort } from '../support/memoryTerminalPort';
import { MemoryClientStatePort } from '../support/memoryClientStatePort';
import { HOST_A, HOST_B, agent, host, session, snapshot, space, terminal } from '../support/snapshots';

const connected = { kind: 'connected' } as const;

function sample() {
  return snapshot([
    host('mac', HOST_A, connected, [
      space(HOST_A, '/src/zed', [terminal('t3', 'last')]),
      space(HOST_A, '/src/alpha', [
        terminal('t2', 'second', 'cmd two', 'running'),
        terminal('t1', 'first', 'cmd one', 'waiting'),
      ]),
      space(HOST_A, '/src/empty'),
    ]),
    host('mini', HOST_B, { kind: 'reconnecting', attempt: 1 }, [
      space(HOST_B, '/src/mimir', [terminal('t4', 'remote')]),
    ]),
    host('bare', null, { kind: 'connecting' }),
  ]);
}

async function mount(port = new MemoryHostsPort(sample()), spawnPort?: MemorySpawnPort) {
  render(
    <App
      terminalPort={new MemoryTerminalPort()}
      layoutPort={new MemoryLayoutPort()}
      port={port}
      clientStatePort={new MemoryClientStatePort()}
      {...(spawnPort === undefined ? {} : { spawnPort })}
    />,
  );
  await screen.findByRole('navigation', { name: 'Spaces' });
  await act(async () => {});
}

const rail = () => screen.getByRole('navigation', { name: 'Spaces' });
const spaceButton = (host: string, name: string) =>
  within(screen.getByRole('region', { name: host })).getByRole('button', { name });
const disclosure = (folder: string) =>
  within(rail()).getByRole('button', { name: `Terminals in ${folder}` });
const terminalsOf = (folder: string) => screen.queryByRole('list', { name: `Terminals in ${folder}` });
const shownIds = () =>
  [...rail().querySelectorAll('li[data-term-id]')].map((row) => row.getAttribute('data-term-id'));
const allSpaces = () => within(rail()).getByRole('button', { name: 'All spaces' });

describe('the rail’s nested terminals', () => {
  it('leads each entry with the glyph of its state and keeps its accessible name', async () => {
    await mount();
    fireEvent.click(spaceButton('mac', 'alpha'));
    const entries = [...(terminalsOf('alpha')?.querySelectorAll('button.terminal-entry') ?? [])];
    expect(entries.map((entry) => entry.firstElementChild?.getAttribute('data-glyph'))).toEqual([
      'filled-dot',
      'half-ring',
    ]);
    expect(entries.map((entry) => entry.getAttribute('aria-label'))).toEqual([
      'second, cmd two, running',
      'first, cmd one, waiting',
    ]);
    expect([...(entries[0]?.children ?? [])].map((child) => child.getAttribute('class'))).toEqual([
      'state-glyph',
      'name',
      'command',
      'state',
    ]);
  });

  it('is one column: the header holds the brand and All spaces, and there is no second column', async () => {
    await mount();
    const header = rail().querySelector('.rail-header');
    expect(header?.querySelector('.rail-brand')?.textContent).toBe('Combine');
    expect(within(header as HTMLElement).getByRole('button', { name: 'All spaces' })).toBeTruthy();
    expect(screen.queryByRole('region', { name: 'Terminals' })).toBeNull();
    expect(document.querySelectorAll('.shell > nav, .shell > section')).toHaveLength(1);
  });

  it('prompts to select a space, with every space closed', async () => {
    await mount();
    expect(within(rail()).getByText('Select a space to see its terminals.')).toBeTruthy();
    expect(shownIds()).toEqual([]);
    expect(disclosure('alpha').getAttribute('aria-expanded')).toBe('false');
  });

  it("opens the selected space's terminals under its row, with name, command, state", async () => {
    await mount();
    fireEvent.click(spaceButton('mac', 'alpha'));
    expect(disclosure('alpha').getAttribute('aria-expanded')).toBe('true');
    expect(within(rail()).queryByText('Select a space to see its terminals.')).toBeNull();
    const list = terminalsOf('alpha');
    expect(list?.closest('li[data-space-id]')?.querySelector('.space-button')?.textContent).toBe('alpha');
    const rows = [...(list?.querySelectorAll('li') ?? [])];
    expect(rows.map((r) => r.getAttribute('data-term-id'))).toEqual(['t2', 't1']);
    expect(rows[0]?.querySelector('.name')?.textContent).toBe('second');
    expect(rows[0]?.querySelector('.command')?.textContent).toBe('cmd two');
    expect(rows[0]?.querySelector('.state')?.textContent).toBe('running');
    expect(shownIds()).toEqual(['t2', 't1']);
    fireEvent.click(spaceButton('mac', 'empty'));
    expect(within(rail()).getByText('No terminals in this space.')).toBeTruthy();
    expect(shownIds()).toEqual([]);
  });

  it('opens a space that is not selected without selecting it', async () => {
    await mount();
    fireEvent.click(spaceButton('mac', 'alpha'));
    fireEvent.click(disclosure('zed'));
    expect(disclosure('zed').getAttribute('aria-expanded')).toBe('true');
    expect(shownIds()).toEqual(['t2', 't1', 't3']);
    expect(spaceButton('mac', 'alpha').getAttribute('aria-current')).toBe('true');
    expect(spaceButton('mac', 'zed').getAttribute('aria-current')).toBeNull();
    fireEvent.click(disclosure('zed'));
    expect(shownIds()).toEqual(['t2', 't1']);
  });

  it('picking a terminal in another space selects that space and marks the terminal', async () => {
    await mount();
    fireEvent.click(spaceButton('mac', 'alpha'));
    fireEvent.click(disclosure('zed'));
    fireEvent.click(within(terminalsOf('zed') as HTMLElement).getByRole('button', { name: /^last/ }));
    expect(spaceButton('mac', 'zed').getAttribute('aria-current')).toBe('true');
    expect(spaceButton('mac', 'alpha').getAttribute('aria-current')).toBeNull();
    expect(rail().querySelector('[data-term-id="t3"]')?.getAttribute('aria-current')).toBe('true');
  });

  it('closes the selected space when asked, and it stays closed until opened again', async () => {
    await mount();
    fireEvent.click(spaceButton('mac', 'alpha'));
    fireEvent.click(disclosure('alpha'));
    expect(disclosure('alpha').getAttribute('aria-expanded')).toBe('false');
    expect(shownIds()).toEqual([]);
    fireEvent.click(spaceButton('mac', 'alpha'));
    expect(shownIds()).toEqual([]);
    fireEvent.click(disclosure('alpha'));
    expect(shownIds()).toEqual(['t2', 't1']);
  });

  it('All spaces opens every space, by host then space, and turning it off restores the choice', async () => {
    await mount();
    fireEvent.click(spaceButton('mac', 'zed'));
    fireEvent.click(allSpaces());
    expect(allSpaces().getAttribute('aria-pressed')).toBe('true');
    expect(shownIds()).toEqual(['t2', 't1', 't3', 't4']);
    expect(within(rail()).getByText('No terminals in this space.')).toBeTruthy();
    expect((disclosure('alpha') as HTMLButtonElement).disabled).toBe(true);
    fireEvent.click(allSpaces());
    expect(allSpaces().getAttribute('aria-pressed')).toBe('false');
    expect(shownIds()).toEqual(['t3']);
  });

  it('dims rows of a host that is not connected', async () => {
    await mount();
    fireEvent.click(allSpaces());
    const dim = (id: string) => rail().querySelector(`[data-term-id="${id}"]`)?.getAttribute('data-dimmed');
    expect(dim('t1')).toBe('false');
    expect(dim('t4')).toBe('true');
  });

  it('prompts again when the selected space disappears', async () => {
    const port = new MemoryHostsPort(sample());
    await mount(port);
    fireEvent.click(spaceButton('mac', 'alpha'));
    expect(shownIds()).toEqual(['t2', 't1']);
    act(() =>
      port.push(
        snapshot([host('mac', HOST_A, connected, [space(HOST_A, '/src/zed', [terminal('t3', 'last')])])], '2'),
      ),
    );
    expect(shownIds()).toEqual([]);
    expect(within(rail()).getByText('Select a space to see its terminals.')).toBeTruthy();
    fireEvent.click(spaceButton('mac', 'zed'));
    expect(within(rail()).queryByText('Select a space to see its terminals.')).toBeNull();
  });

  it('says No terminals in this space for every open space when All spaces finds none', async () => {
    await mount(
      new MemoryHostsPort(
        snapshot([host('a', HOST_A, connected, [space(HOST_A, '/x'), space(HOST_A, '/y')])]),
      ),
    );
    fireEvent.click(allSpaces());
    expect(within(rail()).getAllByText('No terminals in this space.')).toHaveLength(2);
    expect(shownIds()).toEqual([]);
  });

  it('keeps a 60-character unbroken folder name to its own button, beside the +', async () => {
    const long = 'a'.repeat(30) + 'B'.repeat(30);
    await mount(
      new MemoryHostsPort(snapshot([host('a', HOST_A, connected, [space(HOST_A, `/src/${long}`)])])),
      new MemorySpawnPort(),
    );
    fireEvent.click(spaceButton('a', long));
    const button = spaceButton('a', long);
    // The full name stays the accessible name and the hover title shows the path.
    expect(button.getAttribute('title')).toBe(`/src/${long}`);
    const name = button.querySelector('.space-name');
    expect(name?.textContent).toBe(long);
    expect(button.firstElementChild).toBe(name);
    // The + is the row's own item after the space button, never inside the text's box.
    const row = button.closest('.space-row') as HTMLElement;
    const add = within(row).getByRole('button', { name: 'Add terminal' });
    expect(button.contains(add)).toBe(false);
    expect([...row.children].map((child) => child.className)).toEqual([
      'space-disclosure',
      'space-button',
      'rail-more',
      'button-primary add-terminal',
    ]);
    await act(async () => {
      fireEvent.click(add);
    });
    const shell = within(screen.getByRole('menu', { name: 'Add terminal' })).getByRole('menuitem', {
      name: /^Shell/,
    });
    expect(shell.querySelector('.detail code')?.textContent).toBe(long);
  });

  it('puts the + Add terminal on the selected space’s row only, and it opens the menu', async () => {
    await mount(new MemoryHostsPort(sample()), new MemorySpawnPort());
    expect(within(rail()).queryByRole('button', { name: 'Add terminal' })).toBeNull();
    fireEvent.click(spaceButton('mac', 'alpha'));
    const add = within(rail()).getByRole('button', { name: 'Add terminal' });
    expect(add.textContent).toBe('');
    expect(add.querySelector('svg')?.getAttribute('aria-hidden')).toBe('true');
    expect(add.classList.contains('button-primary')).toBe(true);
    expect(add.closest('li[data-space-id]')?.querySelector('.space-button')?.textContent).toBe('alpha');
    await act(async () => {
      fireEvent.click(add);
    });
    expect(add.getAttribute('aria-expanded')).toBe('true');
    const menu = screen.getByRole('menu', { name: 'Add terminal' });
    // In the window the + is in, not in its row.
    expect(menu.closest('li')).toBeNull();
    expect(menu.closest('.shell')).toBe(add.closest('.shell'));
    expect(within(menu).getByRole('menuitem', { name: /^Shell/ })).toBeTruthy();
    fireEvent.click(spaceButton('mac', 'zed'));
    expect(within(rail()).getAllByRole('button', { name: 'Add terminal' })).toHaveLength(1);
    expect(
      within(rail()).getByRole('button', { name: 'Add terminal' }).closest('li[data-space-id]')
        ?.querySelector('.space-button')?.textContent,
    ).toBe('zed');
    expect(screen.queryByRole('menu', { name: 'Add terminal' })).toBeNull();
  });

  it('drops the + and the palette entry when the selected space leaves the rail', async () => {
    const port = new MemoryHostsPort(sample());
    await mount(port, new MemorySpawnPort());
    fireEvent.click(spaceButton('mac', 'alpha'));
    expect(within(rail()).getByRole('button', { name: 'Add terminal' })).toBeTruthy();
    act(() =>
      port.push(
        snapshot([host('mac', HOST_A, connected, [space(HOST_A, '/src/zed', [terminal('t3', 'last')])])], '2'),
      ),
    );
    expect(within(rail()).queryByRole('button', { name: 'Add terminal' })).toBeNull();
    fireEvent.keyDown(window, { key: 'k', metaKey: true });
    await screen.findByRole('dialog', { name: 'Command palette' });
    const entries = [...document.querySelectorAll('[data-palette-entry]')].map((option) =>
      option.getAttribute('data-palette-entry'),
    );
    expect(entries).not.toContain('add-terminal');
    expect(entries.length).toBeGreaterThan(0);
  });

  it('disables the + on a space whose host is not connected', async () => {
    await mount(new MemoryHostsPort(sample()), new MemorySpawnPort());
    fireEvent.click(spaceButton('mini', 'mimir'));
    const add = within(rail()).getByRole('button', { name: 'Add terminal' }) as HTMLButtonElement;
    expect(add.disabled).toBe(true);
    expect(add.title).toBe("mini isn't connected");
  });
});

describe('the rail’s agent badges', () => {
  const agentSnapshot = (agentView: ReturnType<typeof agent> | null, over: Record<string, unknown> = {}) =>
    snapshot([
      {
        ...host('mac', HOST_A, connected, [
          space(HOST_A, '/src/alpha', [terminal('t1', 'first', 'cmd one', 'running', agentView)]),
        ]),
        ...over,
      },
    ]);
  const entry = () => terminalsOf('alpha')?.querySelector('button.terminal-entry') as HTMLElement;

  async function open(snap = agentSnapshot(agent('blocked', { kind: 'permission', progress: 40, msg: 'Allow Bash?' }))) {
    await mount(new MemoryHostsPort(snap));
    fireEvent.click(spaceButton('mac', 'alpha'));
  }

  it('a row shows its agent state, the kind when blocked, and progress and msg as its tooltip', async () => {
    await open();
    const badge = entry().querySelector('.agent-badge');
    expect(entry().getAttribute('data-agent')).toBe('blocked');
    expect(badge?.querySelector('.agent-word')?.textContent).toBe('blocked (permission)');
    expect(badge?.firstElementChild?.getAttribute('data-glyph')).toBe('bang');
    expect(badge?.getAttribute('title')).toBe('40% · Allow Bash?');
    expect(badge?.getAttribute('data-attention')).toBe('true');
    expect(entry().getAttribute('aria-label')).toBe('first, cmd one, running, agent blocked (permission)');
  });

  it('agent null shows no badge', async () => {
    await open(agentSnapshot(null));
    expect(entry().querySelector('.agent-badge')).toBeNull();
    expect(entry().hasAttribute('data-agent')).toBe(false);
    expect(entry().getAttribute('aria-label')).toBe('first, cmd one, running');
  });

  it('unknown shows the program’s word with a dashed ring', async () => {
    await open(agentSnapshot(agent('unknown', { word: 'thinking' })));
    const badge = entry().querySelector('.agent-badge');
    expect(badge?.firstElementChild?.getAttribute('data-glyph')).toBe('dashed-ring');
    expect(badge?.textContent).toBe('thinking');
    expect(badge?.getAttribute('title')).toBeNull();
  });

  it('a host that isn’t live shows no agent badge', async () => {
    await open(agentSnapshot(agent('blocked'), { spacesLive: false }));
    expect(entry().querySelector('.agent-badge')).toBeNull();
    expect(entry().hasAttribute('data-agent')).toBe(false);
  });

  it('agent text renders as text only', async () => {
    await open(
      agentSnapshot(agent('unknown', { word: '<b>x</b>', msg: '<img src=x onerror=alert(1)>' })),
    );
    expect(entry().querySelector('img')).toBeNull();
    expect(entry().querySelector('b')).toBeNull();
    expect(entry().querySelector('.agent-word')?.textContent).toBe('<b>x</b>');
    expect(entry().querySelector('.agent-badge')?.getAttribute('title')).toBe('<img src=x onerror=alert(1)>');
  });
});

describe('a terminal row’s action', () => {
  const rows = [
    terminal('t1', 'first', 'cmd one', 'running'),
    terminal('t2', 'second', 'cmd two', 'exited'),
    terminal('t3', 'third', 'cmd three', 'waiting'),
    terminal('t4', 'fourth', 'cmd four', 'idle'),
    terminal('t5', 'fifth', 'cmd five', 'unknown'),
  ];
  const alpha = space(HOST_A, '/src/alpha', rows);

  function list(
    props: Partial<React.ComponentProps<typeof TerminalList>> = {},
    connection: Parameters<typeof host>[2] = connected,
    change: Partial<ReturnType<typeof host>> = {},
  ) {
    return render(
      <TerminalList
        host={{ ...host('mac', HOST_A, connection, [alpha], { id: 'herdr-core', instance: 'core-a' }), ...change }}
        space={alpha}
        active={new Map()}
        seen={new Map()}
        onSelectTerminal={() => undefined}
        {...props}
      />,
    );
  }

  const row = (id: string) => document.querySelector(`li[data-term-id="${id}"]`) as HTMLElement;
  const action = (id: string) => row(id).querySelector('button.terminal-action') as HTMLButtonElement | null;

  it('an exited terminal’s row offers Remove terminal: <name> after its entry', () => {
    list({ onTerminalAction: () => undefined });
    const button = action('t2');
    expect(button?.getAttribute('aria-label')).toBe('Remove terminal: second');
    expect(button?.getAttribute('title')).toBe('Remove terminal: second');
    expect(button?.textContent).toBe('×');
    expect(button?.querySelector('[aria-hidden="true"]')?.textContent).toBe('×');
    expect(button?.previousElementSibling?.className).toBe('terminal-entry');
    expect(row('t2').getAttribute('data-actionable')).toBe('true');
  });

  it('a running row offers End terminal…: <name>', () => {
    list({ onTerminalAction: () => undefined });
    const button = action('t1');
    expect(button?.getAttribute('aria-label')).toBe('End terminal…: first');
    expect(button?.textContent).toBe('■');
    expect(button?.previousElementSibling?.className).toBe('terminal-entry');
  });

  it('waiting, idle and unknown rows offer nothing', () => {
    list({ onTerminalAction: () => undefined });
    for (const id of ['t3', 't4', 't5']) {
      expect(action(id)).toBeNull();
      expect(row(id).hasAttribute('data-actionable')).toBe(false);
    }
  });

  it('no action without a handler or while the host isn’t connected', () => {
    const bare = list();
    expect(document.querySelectorAll('button.terminal-action')).toHaveLength(0);
    bare.unmount();
    list({ onTerminalAction: () => undefined }, { kind: 'reconnecting', attempt: 1 });
    expect(document.querySelectorAll('button.terminal-action')).toHaveLength(0);
  });

  it('the button is focusable and follows the entry', () => {
    list({ onTerminalAction: () => undefined });
    const button = action('t1') as HTMLButtonElement;
    button.focus();
    expect(document.activeElement).toBe(button);
    expect(button.hasAttribute('tabindex')).toBe(false);
    expect([...row('t1').children].map((child) => child.tagName)).toEqual(['BUTTON', 'BUTTON']);
  });

  it('a keyboard click (detail 0) passes key, a pointer click passes pointer', () => {
    const onTerminalAction = vi.fn();
    list({ onTerminalAction });
    fireEvent.click(action('t1') as HTMLElement, { detail: 0 });
    fireEvent.click(action('t1') as HTMLElement, { detail: 1 });
    fireEvent.click(action('t2') as HTMLElement, { detail: 1 });
    expect(onTerminalAction.mock.calls.map(([t, kind, opener]) => [t.id, kind, opener])).toEqual([
      ['t1', 'end', 'key'],
      ['t1', 'end', 'pointer'],
      ['t2', 'remove', 'pointer'],
    ]);
  });

  it('a list kept from the last connection, or with no backend yet, offers no action', () => {
    list({ onTerminalAction: () => undefined }, connected, { spacesLive: false });
    expect(document.querySelectorAll('button.terminal-action')).toHaveLength(0);
    cleanup();
    list({ onTerminalAction: () => undefined }, connected, { backend: null });
    expect(document.querySelectorAll('button.terminal-action')).toHaveLength(0);
  });

  it('a busy terminal’s button is marked disabled, stays focusable and ignores a click', () => {
    const onTerminalAction = vi.fn();
    list({ onTerminalAction, busy: new Set([terminalKey(HOST_A, 't2' as TermId)]) });
    expect(action('t2')?.getAttribute('aria-disabled')).toBe('true');
    expect(action('t2')?.disabled).toBe(false);
    expect(action('t1')?.hasAttribute('aria-disabled')).toBe(false);
    fireEvent.click(action('t2') as HTMLElement, { detail: 1 });
    expect(onTerminalAction).not.toHaveBeenCalled();
  });
});

describe('a terminal row’s events mark', () => {
  const MARK = 'Combine types events here';
  const INBOX_MARK = "Combine sends events to this agent's inbox";
  const marked = (delivery: 'prompt' | 'stream' | 'inbox' | null) =>
    space(HOST_A, '/src/alpha', [
      terminal('t1', 'agent', 'claude', 'running', null, delivery),
      terminal('t2', 'plain', 'zsh', 'running'),
    ]);

  function list(
    shown: ReturnType<typeof space>,
    change: Partial<ReturnType<typeof host>> = {},
    connection: Parameters<typeof host>[2] = connected,
  ) {
    const element = (current: ReturnType<typeof space>) => (
      <TerminalList
        host={{ ...host('mac', HOST_A, connection, [current]), ...change }}
        space={current}
        active={new Map()}
        seen={new Map()}
        onSelectTerminal={() => undefined}
      />
    );
    const view = render(element(shown));
    return { ...view, show: (next: ReturnType<typeof space>) => view.rerender(element(next)) };
  }

  const entry = (id: string) =>
    document.querySelector(`li[data-term-id="${id}"] button.terminal-entry`) as HTMLButtonElement;
  const markOf = (id: string) => document.querySelector(`li[data-term-id="${id}"] [data-events-mark]`);

  it.each([
    ['prompt', MARK],
    ['stream', MARK],
    ['inbox', INBOX_MARK],
  ] as const)('a_subscribed_terminal_is_marked (%s)', (delivery, words) => {
    list(marked(delivery));
    const button = entry('t1');
    const mark = document.getElementById(button.getAttribute('aria-describedby') ?? '');
    expect(mark).not.toBeNull();
    expect(mark?.getAttribute('data-events-mark')).toBe(delivery);
    expect(mark?.getAttribute('role')).toBe('img');
    expect(mark?.getAttribute('aria-label')).toBe(words);
    expect(mark?.getAttribute('title')).toBe(words);
    expect(mark?.parentElement).toBe(button.parentElement);
    expect(button.contains(mark)).toBe(false);
    expect(button.getAttribute('aria-label')).toBe('agent, claude, running');
  });

  it('a_marked_row_without_an_action_button_lays_its_mark_out_beside_the_entry', () => {
    list(marked('prompt'));
    const row = (id: string) => document.querySelector(`li[data-term-id="${id}"]`) as HTMLElement;
    expect(row('t1').querySelector('button.terminal-action')).toBeNull();
    expect(row('t1').hasAttribute('data-actionable')).toBe(false);
    // shell.css lays out a `data-marked` row as a flex line, so the mark sits after the entry.
    expect(row('t1').getAttribute('data-marked')).toBe('true');
    expect(entry('t1').nextElementSibling).toBe(markOf('t1'));
    expect(row('t2').hasAttribute('data-marked')).toBe(false);
  });

  it('an_unsubscribed_terminal_has_no_mark', () => {
    list(marked('prompt'));
    expect(markOf('t2')).toBeNull();
    expect(entry('t2').hasAttribute('aria-describedby')).toBe(false);
  });

  it('no_mark_when_the_host_list_is_not_live', () => {
    list(marked('prompt'), { spacesLive: false });
    expect(markOf('t1')).toBeNull();
    expect(entry('t1').hasAttribute('aria-describedby')).toBe(false);
  });

  it('a_focused_row_keeps_the_focus_as_its_mark_comes_and_goes', () => {
    const { show } = list(marked(null));
    entry('t1').focus();
    expect(document.activeElement).toBe(entry('t1'));
    show(marked('stream'));
    expect(markOf('t1')).not.toBeNull();
    expect(document.activeElement).toBe(entry('t1'));
    show(marked(null));
    expect(markOf('t1')).toBeNull();
    expect(document.activeElement).toBe(entry('t1'));
  });

  const unlinked = (terminals = marked(null).terminals) =>
    space(HOST_A, '/src/alpha', terminals, 'alpha', [session('s12', 'Fix the build'), session('s13')]);
  const sessionRows = () => [...document.querySelectorAll<HTMLElement>('li.session-row')];

  it('an_unlinked_session_has_a_row_under_the_terminals', () => {
    list(unlinked());
    const rows = sessionRows();
    expect(rows.map((row) => row.querySelector('.name')?.textContent)).toEqual([
      'OpenCode: Fix the build',
      'OpenCode session',
    ]);
    expect([...(rows[0]?.parentElement?.children ?? [])].slice(-2)).toEqual(rows);
    for (const row of rows) {
      expect(row.getAttribute('title')).toBe(
        "Gets this space's events in its inbox; not matched to a terminal. Stop it from the command palette.",
      );
      expect(within(row).getByRole('img', { name: INBOX_MARK }).getAttribute('data-events-mark')).toBe('inbox');
      expect(row.querySelector('button, [tabindex]')).toBeNull();
    }
    expect(document.body.textContent).not.toMatch(/s1[23]/);
  });

  it('a_space_with_sessions_and_no_terminals_still_shows_them', () => {
    list(unlinked([]));
    expect(sessionRows()).toHaveLength(2);
    expect(screen.queryByText('No terminals in this space.')).toBeNull();
  });

  it('marks_and_session_rows_come_from_the_first_listing_after_a_reconnect', () => {
    const shown = unlinked(marked('inbox').terminals);
    const element = (spacesLive: boolean) => (
      <TerminalList
        host={{ ...host('mac', HOST_A, connected, [shown]), spacesLive }}
        space={shown}
        active={new Map()}
        seen={new Map()}
        onSelectTerminal={() => undefined}
      />
    );
    const view = render(element(false));
    expect(markOf('t1')).toBeNull();
    expect(sessionRows()).toEqual([]);
    view.rerender(element(true));
    expect(markOf('t1')?.getAttribute('aria-label')).toBe(INBOX_MARK);
    expect(sessionRows()).toHaveLength(2);
    expect(document.activeElement).toBe(document.body);
  });
});
