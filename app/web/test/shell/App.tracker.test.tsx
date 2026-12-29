import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { type ClientState, defaultClientState, emptySpaceState } from '../../src/model/clientState';
import type { HostView, TrackerItem } from '../../src/model/hosts';
import type { DecimalU64, HostId } from '../../src/model/ids';
import { App } from '../../src/shell/App';
import { TrackerList } from '../../src/shell/TrackerList';
import { fakeXtermFactory } from '../support/fakeXterm';
import { MemoryClientStatePort } from '../support/memoryClientStatePort';
import { MemoryHostsPort } from '../support/memoryHostsPort';
import { MemoryLayoutPort, defaultLayoutSnapshot } from '../support/memoryLayoutPort';
import { MemoryOpenUrlPort } from '../support/memoryOpenUrlPort';
import { MemoryPanelPort } from '../support/memoryPanelPort';
import { MemoryTerminalActionPort } from '../support/memoryTerminalActionPort';
import { MemoryTerminalPort } from '../support/memoryTerminalPort';
import { HOST_A, agent, snapshot, space, terminal } from '../support/snapshots';
import { installTerminalDom } from '../support/terminalDom';
import { AGENT, NOW, OWNER, WIDGETS, codex, item, startOf, trackerHost } from '../support/trackerItems';

vi.mock('../../src/shell/TrackerList', async (load) => {
  const real = await load<typeof import('../../src/shell/TrackerList')>();
  return { ...real, TrackerList: vi.fn(real.TrackerList) };
});

const HERE = '/src/alpha';
const BUILD = terminal('term-1', 'build', 'make', 'running');

/** The space shown is `/src/alpha`; the agent's terminal is in `/src/widgets` unless `spaces` says otherwise. */
const hostOf = (tracker: TrackerItem[], patch: Partial<HostView> = {}): HostView =>
  trackerHost(tracker, { spaces: [space(HOST_A, HERE, [BUILD]), space(HOST_A, WIDGETS, [codex])], ...patch });

async function mountApp(tracker: TrackerItem[], patch: Partial<HostView> = {}, now = () => NOW) {
  const hostsPort = new MemoryHostsPort(snapshot([hostOf(tracker, patch)]));
  const layoutPort = new MemoryLayoutPort();
  const actions = new MemoryTerminalActionPort();
  const panelPort = new MemoryPanelPort();
  const pages = new MemoryOpenUrlPort();
  const state: ClientState = {
    ...defaultClientState(),
    lastSpace: { spaceId: HERE, selectedAtMs: '5' as DecimalU64 },
    spaces: { [HERE]: emptySpaceState(HERE) },
  };
  render(
    <App
      port={hostsPort}
      clientStatePort={new MemoryClientStatePort(new Map<HostId, ClientState>([[HOST_A, state]]))}
      layoutPort={layoutPort}
      terminalPort={new MemoryTerminalPort()}
      createAdapter={fakeXtermFactory().factory}
      terminalActionPort={actions}
      openUrlPort={pages}
      panelPort={panelPort}
      now={now}
    />,
  );
  await waitFor(() => expect(layoutPort.calls).toHaveLength(1));
  act(() => layoutPort.push(HOST_A, defaultLayoutSnapshot(HERE)));
  await act(async () => {});
  let revision = 1;
  const push = async (next: TrackerItem[], over: Partial<HostView> = {}) => {
    revision += 1;
    act(() => hostsPort.push(snapshot([hostOf(next, over)], String(revision))));
    await act(async () => {});
  };
  return { push, actions, pages, layoutPort, panelPort };
}

const tracker = () => screen.getByRole('region', { name: 'Tracker' });
const inTracker = (name: string | RegExp) => within(tracker()).getByRole('button', { name });
const shownSpace = () => document.querySelector('.space-button[aria-current="true"] .space-name')?.textContent;
const shownTerminal = () => document.querySelector('li[data-term-id][aria-current="true"]')?.getAttribute('data-term-id');
const click = (element: Element) => fireEvent.click(element, { detail: 1 });

beforeEach(() => {
  installTerminalDom();
});
afterEach(() => {
  vi.restoreAllMocks();
});

describe('an item takes no focus', () => {
  const changes = async (push: (next: TrackerItem[]) => Promise<void>) => {
    const focused = document.activeElement;
    const before = shownSpace();
    await push([item(1)]);
    expect(document.activeElement).toBe(focused);
    await push([item(1, { title: 'Changed', detail: 'More' }), item(2)]);
    expect(document.activeElement).toBe(focused);
    await push([item(2)]);
    expect(document.activeElement).toBe(focused);
    expect(shownSpace()).toBe(before);
    expect(screen.queryByRole('dialog')?.contains(focused) ?? true).toBe(true);
    expect(document.querySelector('.agent-notice')).toBeNull();
    return focused;
  };

  it('while the user types in a terminal', async () => {
    const { push } = await mountApp([]);
    // Stands in for xterm's own text area, which the fake terminal doesn't have.
    const typed = document.createElement('textarea');
    document.querySelector('.terminal-view')!.append(typed);
    act(() => typed.focus());
    typed.value = 'half a comm';
    expect(await changes(push)).toBe(typed);
    expect(typed.value).toBe('half a comm');
  });

  it('while a dialog has the focus', async () => {
    const { push } = await mountApp([]);
    fireEvent.keyDown(window, { key: 'k', metaKey: true });
    expect((await changes(push))?.tagName).toBe('INPUT');
  });

  it('while the focus is on a row of the rail, which keeps its place in the page', async () => {
    const { push } = await mountApp([]);
    const row = document.querySelector<HTMLElement>('.space-button')!;
    act(() => row.focus());
    expect(await changes(push)).toBe(row);
    expect(row.isConnected).toBe(true);
  });

  it('and opens no group the user closed', async () => {
    const { push } = await mountApp([item(1)]);
    click(inTracker('All'));
    click(inTracker(/^Waiting for you/));
    await push([item(1), item(2)]);
    expect(inTracker('▸Waiting for you (2)'.slice(1)).getAttribute('aria-expanded')).toBe('false');
    expect(tracker().querySelector('li')).toBeNull();
  });
});

describe('looking isnt starting', () => {
  const TODO = item(1, { status: 'todo' });
  /** From the item's row in the rail, through its popup. */
  const go = async (name: string) => {
    click(inTracker('All'));
    click(inTracker(/^Item 1/));
    click(within(screen.getByRole('dialog')).getByRole('button', { name }));
    await act(async () => {});
    expect(screen.queryByRole('dialog')).toBeNull();
  };

  it('shows the agent terminal of another space as a click on its rail row does', async () => {
    const { actions } = await mountApp([TODO]);
    expect(shownSpace()).toBe('alpha');
    await go('Go to terminal');
    expect([shownSpace(), shownTerminal()]).toEqual(['widgets', AGENT]);
    expect(actions.itemCalls).toEqual([]);
  });

  it('shows the terminal in the space already shown', async () => {
    const spaces = [space(HOST_A, HERE, [BUILD, codex])];
    const { actions } = await mountApp([item(1, { status: 'todo', space: HERE })], { spaces });
    expect(shownTerminal()).not.toBe(AGENT);
    await go('Go to terminal');
    expect([shownSpace(), shownTerminal()]).toEqual(['alpha', AGENT]);
    expect(actions.itemCalls).toEqual([]);
  });

  it('shows the space when the terminal is gone', async () => {
    const spaces = [space(HOST_A, HERE, [BUILD]), space(HOST_A, WIDGETS)];
    await mountApp([item(1, { owner: { ...OWNER, presence: 'gone' } })], { spaces });
    await go('Go to space');
    expect(shownSpace()).toBe('widgets');
  });
});

it('is not drawn again while the user goes from terminal to terminal', async () => {
  const idle = terminal('term-3', 'Claude', 'claude', 'running', agent('idle'));
  const spaces = [space(HOST_A, HERE, [BUILD, codex, idle])];
  await mountApp([item(1, { status: 'todo', space: HERE })], { spaces });
  const drawn = vi.mocked(TrackerList);
  drawn.mockClear();
  for (const id of ['term-3', AGENT, 'term-1']) {
    click(document.querySelector(`li[data-term-id="${id}"] button`)!);
    await act(async () => {});
    expect(shownTerminal()).toBe(id);
  }
  expect(drawn).not.toHaveBeenCalled();
});

describe('a link opens the page', () => {
  const URL = 'https://github.com/example/widgets/pull/412';
  const LINKED = item(1, { links: [{ url: URL }] });

  it('that it names, once, and also while the host is offline', async () => {
    const { pages, push } = await mountApp([LINKED]);
    click(inTracker('All'));
    click(inTracker(new RegExp(`^${LINKED.title}`)));
    const popup = within(screen.getByRole('dialog'));
    const link = popup.getByRole('button', { name: 'example/widgets#412' });
    expect(link.title).toBe(URL);
    click(link);
    expect(pages.urls).toEqual([URL]);
    await push([LINKED], { connection: { kind: 'dropped', reason: 'connection closed', detail: null, retryInMs: 4000 } });
    click(popup.getByRole('button', { name: 'example/widgets#412' }));
    expect(pages.urls).toEqual([URL, URL]);
  });

  it('or says that it did not', async () => {
    const { pages } = await mountApp([LINKED]);
    pages.openUrl = () => Promise.resolve(false);
    click(inTracker('All'));
    click(inTracker(new RegExp(`^${LINKED.title}`)));
    const popup = within(screen.getByRole('dialog'));
    click(popup.getByRole('button', { name: 'example/widgets#412' }));
    expect((await popup.findByRole('alert')).textContent).toBe("Couldn't open the page in the browser.");
    // The row says it too, once the popup is closed.
    click(popup.getByRole('button', { name: 'Close' }));
    expect(within(tracker()).getByRole('alert').textContent).toBe("Couldn't open the page in the browser.");
  });
});

it('the tracker is under the hosts, which scroll by themselves, and over Settings', async () => {
  await mountApp([item(1)]);
  const rail = document.querySelector('nav[aria-label="Spaces"]')!;
  const parts = [...rail.children].filter((part) => !part.classList.contains('visually-hidden'));
  expect(parts.map((part) => part.className)).toEqual(['rail-scroll', 'tracker-place', 'rail-settings']);
  expect(parts[0]!.querySelector('section[data-connection]')).not.toBeNull();
});

it('an agent idle long before the Start has its 30 seconds to answer it', async () => {
  let at = NOW;
  vi.spyOn(Date, 'now').mockImplementation(() => at);
  const { push } = await mountApp([item(1, { status: 'todo' })], {}, () => at);
  at += 60_000;
  const start = startOf({
    reached: true, updatedMs: 5, messages: [{ from: 'user', text: 'Start it', atMs: 5, queuedMs: 5, delivery: 'sent' }],
  });
  const started = item(1, { status: 'todo', start });
  await push([started]);
  click(inTracker('All'));
  click(inTracker(/^Item 1/));
  const popup = screen.getByRole('dialog');
  at += 29_000;
  await push([{ ...started }]);
  expect(popup.textContent).toContain('Sent to codex');
  at += 2_000;
  await push([{ ...started }]);
  expect(popup.textContent).toContain('No answer yet');
});

describe('the number on a space (#540)', () => {
  const ITEMS = [item(1), item(2), item(3, { space: HERE }), item(4, { status: 'todo' })];
  const number = (name: string) => screen.queryByRole('button', { name: new RegExp(` waiting for you in ${name}$`) });
  const lines = () => [...tracker().querySelectorAll('.tracker-open-title')].map((line) => line.textContent);

  it('is by the rule of the Tracker’s own, and goes with the host', async () => {
    const { push } = await mountApp(ITEMS);
    expect([number('alpha')?.textContent, number('widgets')?.textContent]).toEqual(['1 waiting for you in alpha', '2 waiting for you in widgets']);
    expect(tracker().querySelector('.tracker-count')!.textContent).toBe('3 waiting for you');
    await push([item(1, { postponedUntilMs: NOW + 60_000 }), item(2, { status: 'done', doneBy: 'agent' })]);
    expect([number('alpha'), number('widgets')]).toEqual([null, null]);
    await push(ITEMS, { connection: { kind: 'dropped', reason: 'connection closed', detail: null, retryInMs: 4000 } });
    expect([number('alpha'), number('widgets')]).toEqual([null, null]);
  });

  it('selects the space, shows its items, however the Tracker was left, and opens what has waited longest', async () => {
    const { actions } = await mountApp(ITEMS);
    click(inTracker('All'));
    click(inTracker(/^Waiting for you/));
    click(inTracker(/^Tracker/));
    const pressed = number('widgets')!;
    act(() => pressed.focus());
    fireEvent.click(pressed, { detail: 0 });
    await act(async () => {});
    expect(shownSpace()).toBe('widgets');
    expect(inTracker(/^Tracker/).getAttribute('aria-expanded')).toBe('true');
    expect(inTracker('This space').getAttribute('aria-pressed')).toBe('true');
    expect(lines()).toEqual(['Item 1', 'Item 2', 'Item 4']);
    const popup = screen.getByRole('dialog');
    expect(within(popup).getByRole('heading', { level: 2 })).toBe(document.activeElement);
    expect(document.activeElement!.textContent).toBe('Item 1');
    expect(popup.textContent).toContain('1 of 2');
    click(within(popup).getByRole('button', { name: 'Next' }));
    fireEvent.change(within(popup).getByRole('textbox'), { target: { value: 'Five' } });
    click(within(popup).getByRole('button', { name: 'Send answer' }));
    await act(async () => {});
    expect(actions.itemCalls.map(({ item: id, action }) => [id, action])).toEqual([['2', { type: 'answer', terminal: AGENT, wait: '77', text: 'Five' }]]);
    click(within(popup).getByRole('button', { name: 'Close' }));
    expect(document.activeElement).toBe(pressed);
  });

  it('closes the times to postpone to with the next item', async () => {
    await mountApp(ITEMS);
    click(number('widgets')!);
    await act(async () => {});
    const popup = screen.getByRole('dialog');
    const times = () => within(popup).queryByRole('group', { name: /^Postpone/ });
    for (const step of ['Next', 'Previous']) {
      click(within(popup).getByRole('button', { name: 'Postpone' }));
      expect(times()).not.toBeNull();
      click(within(popup).getByRole('button', { name: step }));
      expect(times()).toBeNull();
    }
  });

  it('leaves the focus on the space when it goes at 0', async () => {
    const { push } = await mountApp(ITEMS);
    act(() => number('widgets')!.focus());
    await push([item(3, { space: HERE })]);
    expect(number('widgets')).toBeNull();
    expect(document.activeElement).toBe(screen.getByRole('button', { name: 'widgets' }));
    expect(shownSpace()).toBe('alpha');
    // Of a space without the focus it takes none.
    await push([]);
    expect(document.activeElement).toBe(screen.getByRole('button', { name: 'widgets' }));
  });

  it('and the second half of a double click on it opens no other item', async () => {
    await mountApp(ITEMS);
    click(number('widgets')!);
    await act(async () => {});
    fireEvent.click(inTracker(/^Item 2/), { detail: 2 });
    expect(within(screen.getByRole('dialog')).getByRole('heading', { level: 2 }).textContent).toBe('Item 1');
  });
});

describe('the popup of an item (#540)', () => {
  const openOne = () => {
    click(inTracker('All'));
    click(inTracker(/^Item 1/));
    return screen.getByRole('dialog');
  };

  it('has the window under it still, and the palette stays away', async () => {
    await mountApp([item(1)]);
    const popup = openOne();
    const shell = document.querySelector<HTMLElement>('.shell')!;
    expect(shell.hasAttribute('inert')).toBe(true);
    fireEvent.keyDown(window, { key: 'k', metaKey: true });
    expect(screen.queryByRole('listbox')).toBeNull();
    fireEvent.keyDown(popup, { key: 'Escape' });
    expect(shell.hasAttribute('inert')).toBe(false);
    expect(document.activeElement).toBe(inTracker(/^Item 1/));
  });

  it('stays through whatever arrives, also a records panel, which waits for it', async () => {
    const { push, panelPort } = await mountApp([item(1)]);
    const popup = openOne();
    const focused = document.activeElement;
    act(() => panelPort.emit({
      kind: 'list', nativeSession: '1' as DecimalU64, hostId: HOST_A, request: null,
      list: {
        space: HERE, closedPanels: [], skipped: [], error: null,
        panels: [{ id: 'log', title: 'Log', renderer: 'records', revision: '1' as DecimalU64, state: 'validated', error: null, createdBy: null, lifetime: 'scratch' }],
      },
    }));
    await push([item(1), item(2)]);
    expect(screen.getAllByRole('dialog')).toEqual([popup]);
    expect(document.activeElement).toBe(focused);
    fireEvent.keyDown(popup, { key: 'Escape' });
    expect(screen.getByRole('dialog').textContent).toContain('Log');
  });

  it('follows its item though another space is not selected, and keeps to the one opened', async () => {
    const { push } = await mountApp([item(1), item(2, { space: HERE })]);
    const popup = openOne();
    await push([item(1, { title: 'Changed' }), item(2, { space: HERE })]);
    expect(within(popup).getByRole('heading', { level: 2 }).textContent).toBe('Changed');
    expect(shownSpace()).toBe('alpha');
  });
});
