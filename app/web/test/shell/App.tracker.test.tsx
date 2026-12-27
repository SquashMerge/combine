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
      panelPort={new MemoryPanelPort()}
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
  return { push, actions, pages, layoutPort };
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
    click(inTracker(/^Waiting for you/));
    await push([item(1), item(2)]);
    expect(inTracker('▸Waiting for you (2)'.slice(1)).getAttribute('aria-expanded')).toBe('false');
    expect(tracker().querySelector('li')).toBeNull();
  });
});

describe('looking isnt starting', () => {
  const TODO = item(1, { status: 'todo' });
  const line = () => inTracker(/^(widgets|alpha) ·/);

  it('shows the agent terminal of another space as a click on its rail row does', async () => {
    const { actions } = await mountApp([TODO]);
    expect(shownSpace()).toBe('alpha');
    click(line());
    await act(async () => {});
    expect([shownSpace(), shownTerminal()]).toEqual(['widgets', AGENT]);
    expect(actions.itemCalls).toEqual([]);
  });

  it('shows the terminal in the space already shown', async () => {
    const spaces = [space(HOST_A, HERE, [BUILD, codex])];
    const { actions } = await mountApp([item(1, { status: 'todo', space: HERE })], { spaces });
    expect(shownTerminal()).not.toBe(AGENT);
    click(line());
    await act(async () => {});
    expect([shownSpace(), shownTerminal()]).toEqual(['alpha', AGENT]);
    expect(actions.itemCalls).toEqual([]);
  });

  it('shows the space when the terminal is gone', async () => {
    const spaces = [space(HOST_A, HERE, [BUILD]), space(HOST_A, WIDGETS)];
    await mountApp([item(1, { owner: { ...OWNER, presence: 'gone' } })], { spaces });
    click(line());
    await act(async () => {});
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
    const link = inTracker('example/widgets#412');
    expect(link.title).toBe(URL);
    click(link);
    expect(pages.urls).toEqual([URL]);
    await push([LINKED], { connection: { kind: 'dropped', reason: 'connection closed', detail: null, retryInMs: 4000 } });
    click(inTracker('example/widgets#412'));
    expect(pages.urls).toEqual([URL, URL]);
  });

  it('or says that it did not', async () => {
    const { pages } = await mountApp([LINKED]);
    pages.openUrl = () => Promise.resolve(false);
    click(inTracker('example/widgets#412'));
    expect((await within(tracker()).findByRole('alert')).textContent).toBe("Couldn't open the page in the browser.");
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
  at += 29_000;
  await push([{ ...started }]);
  expect(tracker().textContent).toContain('Sent to codex');
  at += 2_000;
  await push([{ ...started }]);
  expect(tracker().textContent).toContain('No answer yet');
});
