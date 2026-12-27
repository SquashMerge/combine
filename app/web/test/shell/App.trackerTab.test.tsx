/** The Tracker in a tile (#381). */
import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { type ClientState, defaultClientState, emptySpaceState } from '../../src/model/clientState';
import type { HostView, TrackerItem } from '../../src/model/hosts';
import type { DecimalU64, HostId, TermId } from '../../src/model/ids';
import type { LayoutNode, LayoutTab } from '../../src/model/layout';
import type { PanelSummary } from '../../src/model/panels';
import { parseDescriptor, parseResult } from '../../src/model/records';
import { filterTracker } from '../../src/model/tracker';
import { ACTIVE_TERMINAL_TAB, TRACKER_TAB } from '../../src/model/terminalTabs';
import { App } from '../../src/shell/App';
import { eventRecord } from '../support/eventLines';
import { fakeXtermFactory } from '../support/fakeXterm';
import { MemoryClientStatePort } from '../support/memoryClientStatePort';
import { MemoryHostsPort } from '../support/memoryHostsPort';
import { MemoryLayoutPort, oneTab } from '../support/memoryLayoutPort';
import { MemoryOpenUrlPort } from '../support/memoryOpenUrlPort';
import { MemoryPanelPort } from '../support/memoryPanelPort';
import { MemoryTerminalActionPort } from '../support/memoryTerminalActionPort';
import { MemoryTerminalPort } from '../support/memoryTerminalPort';
import { HOST_A, agent, snapshot, space, terminal } from '../support/snapshots';
import { installTerminalDom } from '../support/terminalDom';
import { AGENT, NOW, WIDGETS, codex, item, trackerHost } from '../support/trackerItems';

const HERE = '/src/alpha';
const BUILD = terminal('term-1', 'build', 'make', 'running');
const CLAUDE = terminal('term-2', 'claude', 'claude', 'running', agent('idle'));
const SPACES = [space(HOST_A, HERE, [CLAUDE, BUILD]), space(HOST_A, WIDGETS, [codex])];
const MINE = item(1, { title: 'From claude', space: HERE, owner: { terminal: CLAUDE.id, app: 'claude', presence: 'here' } });
const OTHERS = item(2, { title: 'From codex' });
const OLD = item(3, { title: 'From one that is gone', space: HERE, owner: { terminal: CLAUDE.id, app: 'claude', presence: 'gone' } });
const ITEMS = [MINE, OTHERS, OLD];

const tile = (id: string, panels: string[], active: string | null = panels[0] ?? null): LayoutNode => ({ type: 'tile', id, panels, active });
const split = (a: LayoutNode, b: LayoutNode): LayoutNode => ({ type: 'split', dir: 'h', ratio: 0.5, a, b });
const BESIDE = split(tile('t1', [ACTIVE_TERMINAL_TAB]), tile('t2', [TRACKER_TAB]));

const hostOf = (items: TrackerItem[], patch: Partial<HostView> = {}): HostView => trackerHost(items, { spaces: SPACES, ...patch });

async function mountApp(root: LayoutNode | LayoutTab[], focusedTile = 't1', items = ITEMS) {
  const hostsPort = new MemoryHostsPort(snapshot([hostOf(items)]));
  const layoutPort = new MemoryLayoutPort();
  const actions = new MemoryTerminalActionPort();
  const terminalPort = new MemoryTerminalPort();
  const panelPort = new MemoryPanelPort();
  const state: ClientState = {
    ...defaultClientState(),
    lastSpace: { spaceId: HERE, selectedAtMs: '5' as DecimalU64 },
    spaces: { [HERE]: { ...emptySpaceState(HERE), focusedTile, activeTerminal: CLAUDE.id } },
  };
  render(
    <App
      port={hostsPort}
      clientStatePort={new MemoryClientStatePort(new Map<HostId, ClientState>([[HOST_A, state]]))}
      layoutPort={layoutPort}
      terminalPort={terminalPort}
      createAdapter={fakeXtermFactory().factory}
      terminalActionPort={actions}
      openUrlPort={new MemoryOpenUrlPort()}
      panelPort={panelPort}
      newTileId={() => 't-new'}
      now={() => NOW}
    />,
  );
  await waitFor(() => expect(layoutPort.calls).toHaveLength(1));
  let revision = 0;
  let answered = 1;
  const lay = async (next: LayoutNode | LayoutTab[]) => {
    revision += 1;
    // The layout answers the change that is out, if there is one.
    const sent = layoutPort.calls.filter((call) => call.kind !== 'unwatch').length;
    const request = sent > answered ? (String(sent) as DecimalU64) : null;
    answered = sent;
    act(() => layoutPort.push(HOST_A, {
      space: HERE, layoutRevision: String(revision) as DecimalU64, tabs: Array.isArray(next) ? next : oneTab(next), readOnly: false, error: null, dropped: null,
    }, request));
    await act(async () => {});
  };
  await lay(root);
  act(() => panelPort.emit({
    kind: 'list', nativeSession: '1' as DecimalU64, hostId: HOST_A, request: null,
    list: { space: HERE, panels: [], closedPanels: [], skipped: [], error: null },
  }));
  await act(async () => {});
  let snapshots = 1;
  const push = async (next: TrackerItem[], over: Partial<HostView> = {}) => {
    snapshots += 1;
    act(() => hostsPort.push(snapshot([hostOf(next, over)], String(snapshots))));
    await act(async () => {});
  };
  const mutations = () => layoutPort.calls.flatMap((call) => (call.kind === 'mutate' ? [call.ops] : []));
  return { hostsPort, layoutPort, panelPort, terminalPort, actions, lay, push, mutations };
}

const tileOf = (id: string) => document.querySelector<HTMLElement>(`[data-tile-id="${id}"]`)!;
const list = () => document.querySelector<HTMLElement>('.tracker-tile')!;
const titles = () => [...(list()?.querySelectorAll('.tracker-title') ?? [])].map((title) => title.textContent);
const filter = () => within(list()).getByRole('combobox', { name: 'Show' }) as HTMLSelectElement;
const choose = (value: string) => fireEvent.change(filter(), { target: { value } });
const click = async (element: Element) => {
  fireEvent.click(element, { detail: 1 });
  await act(async () => {});
};
const option = () => document.querySelector<HTMLElement>('[data-chooser-option="tracker"]')!;
const railTerminal = (id: string) => document.querySelector(`li[data-term-id="${id}"] button`)!;
const railCount = () => document.querySelector('.tracker .tracker-count')?.firstChild?.textContent;
const focusedTile = () => document.querySelector('.tile[aria-current="true"]')?.getAttribute('data-tile-id');
async function palette(kind: string) {
  fireEvent.keyDown(window, { key: 'k', metaKey: true });
  await screen.findByRole('listbox');
  return document.querySelector<HTMLElement>(`[data-palette-entry="${kind}"]`);
}

beforeEach(() => {
  installTerminalDom();
});
afterEach(() => {
  vi.restoreAllMocks();
  document.body.innerHTML = '';
});

describe('the tracker in a tile', () => {
  it('is added from the chooser, and the focus is not in its list', async () => {
    const { mutations, lay } = await mountApp(split(tile('t1', [ACTIVE_TERMINAL_TAB]), tile('t2', [])));
    const plus = within(tileOf('t2')).getByRole('button', { name: 'Add panel' });
    await click(plus);
    expect(option().textContent).toBe('TrackerWhat your agents need from you');
    await click(option());
    expect(screen.queryByRole('dialog')).toBeNull();
    expect(document.activeElement).toBe(plus);
    expect(mutations()).toEqual([[{ op: 'add_panel', panel: TRACKER_TAB, tile: 't2' }]]);
    await lay(BESIDE);
    expect(titles()).toEqual(['From claude', 'From codex', 'From one that is gone']);
    expect(within(tileOf('t2')).getByRole('tab').textContent).toBe('Tracker');
    expect(within(tileOf('t2')).getByRole('button', { name: 'Close panel Tracker' }).title).toBe('Take the tracker out of this tile');
    expect(tileOf('t2').querySelector('.request-thread')).toBeNull();
    expect(focusedTile()).toBe('t2');
  });

  it('waits for the new tile of a split', async () => {
    const { mutations, lay } = await mountApp(tile('t1', [ACTIVE_TERMINAL_TAB]));
    await click(within(tileOf('t1')).getByRole('button', { name: 'Split right' }));
    expect(option().getAttribute('aria-disabled')).toBe('true');
    await click(option());
    expect(mutations()).toHaveLength(1);
    await lay(split(tile('t1', [ACTIVE_TERMINAL_TAB]), tile('t-new', [])));
    await click(option());
    expect(mutations().at(-1)).toEqual([{ op: 'add_panel', panel: TRACKER_TAB, tile: 't-new' }]);
  });

  it('is off in the chooser with the reason while the layout tab has one', async () => {
    const { mutations, lay } = await mountApp(BESIDE);
    await click(within(tileOf('t1')).getByRole('button', { name: 'Add panel' }));
    expect(option().getAttribute('aria-disabled')).toBe('true');
    expect(document.getElementById(option().getAttribute('aria-describedby')!)!.textContent).toBe('Already open in this layout');
    await click(option());
    expect(mutations()).toEqual([]);
    // One in another layout tab doesn't count.
    await lay([{ id: 'main', name: null, root: split(tile('t1', [ACTIVE_TERMINAL_TAB]), tile('t2', [])) }, { id: 'two', name: null, root: tile('t3', [TRACKER_TAB]) }]);
    expect(option().getAttribute('aria-disabled')).toBe('false');
  });

  it('is shown here from the palette, and moved from another tile', async () => {
    const { mutations, lay } = await mountApp(split(tile('t1', [ACTIVE_TERMINAL_TAB]), tile('t2', [])));
    await click((await palette('show-tracker'))!);
    expect(mutations()).toEqual([[{ op: 'add_panel', panel: TRACKER_TAB, tile: 't1' }]]);
    await lay(BESIDE);
    await click(tileOf('t1').querySelector('.tile-body')!);
    await click((await palette('show-tracker'))!);
    expect(mutations().at(-1)).toEqual([{ op: 'move_panel', panel: TRACKER_TAB, fromTile: 't2', toTile: 't1', index: 1 }]);
    await lay(tile('t1', [ACTIVE_TERMINAL_TAB, TRACKER_TAB], TRACKER_TAB));
    expect(titles()).toHaveLength(3);
    expect(await palette('show-tracker')).toBeNull();
  });

  it('goes out of the layout with no question, and with the layout tab', async () => {
    const { mutations, lay } = await mountApp(BESIDE);
    await click(within(tileOf('t2')).getByRole('button', { name: 'Close panel Tracker' }));
    expect(screen.queryByRole('alertdialog')).toBeNull();
    expect(mutations()).toEqual([[{ op: 'remove_panel', panel: TRACKER_TAB, tile: 't2' }]]);
    await lay([{ id: 'main', name: null, root: tile('t3', [TRACKER_TAB]) }, { id: 'two', name: 'Rest', root: tile('t4', []) }]);
    await click(screen.getByRole('button', { name: /^Close tab Tab 1/ }));
    expect(screen.queryByRole('alertdialog')).toBeNull();
    expect(mutations().at(-1)).toEqual([expect.objectContaining({ op: 'close_tab' })]);
  });

  it('is drawn before the host has named its terminals', async () => {
    const { push } = await mountApp(BESIDE);
    await push(ITEMS, { backend: null });
    expect(titles()).toHaveLength(3);
  });

  it('keeps its last list, dimmed, while the host is offline', async () => {
    const { push, layoutPort } = await mountApp(BESIDE);
    await push(ITEMS, { connection: { kind: 'dropped', reason: 'connection closed', detail: null, retryInMs: 4000 } });
    act(() => layoutPort.emit({ kind: 'disconnected', hostId: HOST_A }));
    await act(async () => {});
    expect(titles()).toHaveLength(3);
    expect(list().querySelectorAll('li[data-dimmed="true"]')).toHaveLength(3);
    expect(list().querySelectorAll('[data-act="done"]:not([aria-disabled="true"])')).toHaveLength(0);
  });

  it('shows all but the done ones open, and keeps what the user folds over a layout change', async () => {
    const { lay } = await mountApp(BESIDE, 't1', [
      item(1), item(2, { status: 'todo' }), item(3, { status: 'in_progress' }), item(4, { status: 'blocked' }), item(5, { status: 'done', doneBy: 'user' }),
    ]);
    expect(titles()).toEqual(['Item 1', 'Item 2', 'Item 3', 'Item 4']);
    await click(within(list()).getByRole('button', { name: /^To do/ }));
    choose('space');
    await lay(tile('t1', [ACTIVE_TERMINAL_TAB]));
    expect(list()).toBeNull();
    await lay(BESIDE);
    expect(filter().value).toBe('space');
    choose('all');
    expect(titles()).toEqual(['Item 1', 'Item 3', 'Item 4']);
    expect(within(document.querySelector<HTMLElement>('.tracker')!).getByRole('button', { name: /^To do/ }).getAttribute('aria-expanded')).toBe('true');
  });

  it('sends Done for its row', async () => {
    const { actions } = await mountApp(BESIDE);
    await click(within(list()).getAllByRole('button', { name: 'Done' })[1]!);
    expect(actions.itemCalls).toMatchObject([{ item: OTHERS.id, action: { type: 'done' } }]);
  });
});

describe('a press on the line of a row', () => {
  const line = (title: string) => [...list().querySelectorAll('li')].find((row) => row.textContent!.includes(title))!.querySelector('.tracker-line')!;
  const FROM_BUILD = item(4, { title: 'From build', space: HERE, owner: { terminal: BUILD.id, app: 'make', presence: 'here' } });

  it('shows the terminal in the tile that follows, not in one more tile', async () => {
    const { mutations } = await mountApp(BESIDE, 't2', [FROM_BUILD]);
    await click(line('From build'));
    expect(mutations()).toEqual([]);
    expect(focusedTile()).toBe('t1');
    expect(within(tileOf('t1')).getByRole('tab').textContent).toBe('Active: build');
  });

  it('also with a third tile focused, and by key', async () => {
    const { mutations } = await mountApp(split(BESIDE, tile('t3', ['notes'])), 't3', [FROM_BUILD, MINE]);
    await click(line('From build'));
    expect(mutations()).toEqual([]);
    expect(focusedTile()).toBe('t1');
    await click(tileOf('t3'));
    expect(focusedTile()).toBe('t3');
    fireEvent.click(line('From claude'), { detail: 0 });
    await act(async () => {});
    expect(mutations()).toEqual([]);
    expect(focusedTile()).toBe('t1');
    expect(within(tileOf('t1')).getByRole('tab').textContent).toBe('Active: claude');
  });

  it('but a press in the rail goes by the focused tile, the tracker or not', async () => {
    const { mutations } = await mountApp(BESIDE, 't2', [FROM_BUILD]);
    await click(railTerminal(BUILD.id));
    expect(mutations()[0]?.[0]).toMatchObject({ op: 'split_tile', tile: 't2' });
  });

  it('as does a press on a name in an Events panel, from the tile it is in', async () => {
    const summary: PanelSummary = {
      id: 'log', title: 'Events', renderer: 'records', revision: '1' as DecimalU64, state: 'validated', error: null, createdBy: null, lifetime: 'persistent',
      plugin: {
        reference: 'combine@1/events', kind: null, refresh: { policy: 'manual', intervalSecs: null }, manifestHash: null, topics: 'agent.*',
        announcement: {
          resultId: '1' as DecimalU64, generation: '1' as DecimalU64, targetGeneration: '1' as DecimalU64, descriptorHash: 'h', recordType: 'combine/log@1',
          bytes: 9, records: 2, errors: 0, recordsCapped: false, asOfMs: NOW, finishedMs: NOW, mark: 'current',
        },
      },
    };
    const { mutations, panelPort, lay } = await mountApp(split(tile('t1', [ACTIVE_TERMINAL_TAB]), split(tile('t2', ['log']), tile('t3', []))), 't3');
    act(() => panelPort.emit({
      kind: 'list', nativeSession: '1' as DecimalU64, hostId: HOST_A, request: null,
      list: { space: HERE, panels: [summary], closedPanels: [], skipped: [], error: null },
    }));
    const status = (terminal: string, name: string) => eventRecord('agent.status', `${name}: blocked`, { terminal, name, state: 'blocked' });
    const draw = async (pull: number) => {
      await waitFor(() => expect(panelPort.resultSends).toHaveLength(pull));
      act(() => panelPort.resultSends[pull - 1]!.resolve({
        space: HERE, panel: 'log', resultId: '1' as DecimalU64, descriptorHash: 'h', kindHash: null,
        descriptor: parseDescriptor({ record_type: 'combine/log@1' })!,
        // The second is a terminal of another space of the host, which no line of this one may lead to.
        result: parseResult({ records: [status(BUILD.id, 'builder'), status(codex.id, 'codex')] })!,
        appended: '0' as DecimalU64, linesDropped: '0' as DecimalU64,
      }));
      await waitFor(() => expect(document.querySelectorAll('.records-event-name')).toHaveLength(2));
    };
    await draw(1);
    const [here, elsewhere] = document.querySelectorAll('.records-event-name');
    expect(focusedTile()).toBe('t3');
    expect(elsewhere!.getAttribute('role')).toBeNull();
    await click(elsewhere!);
    expect(within(tileOf('t1')).getByRole('tab').textContent).toBe('Active: claude');
    await click(here!);
    expect(mutations()).toEqual([]);
    expect(focusedTile()).toBe('t1');
    expect(within(tileOf('t1')).getByRole('tab').textContent).toBe('Active: build');

    // With no tile that follows, it opens beside the panel, not beside the focused tile.
    await lay(split(tile('t2', ['log']), tile('t3', [])));
    await draw(2);
    await click(tileOf('t3'));
    await click(document.querySelector('.records-event-name')!);
    expect(mutations()).toMatchObject([[{ op: 'split_tile', tile: 't2' }, { op: 'add_panel', panel: `.terminal/core-a/${BUILD.id}`, tile: 't-new' }]]);
  });

  it('and a name of a line from before a reconnect leads nowhere when another backend has its ID', async () => {
    const summary = (result: string): PanelSummary => ({
      id: 'log', title: 'Events', renderer: 'records', revision: '1' as DecimalU64, state: 'validated', error: null, createdBy: null, lifetime: 'persistent',
      plugin: {
        reference: 'combine@1/events', kind: null, refresh: { policy: 'manual', intervalSecs: null }, manifestHash: null, topics: 'agent.*',
        announcement: {
          resultId: result as DecimalU64, generation: result as DecimalU64, targetGeneration: result as DecimalU64, descriptorHash: 'h', recordType: 'combine/log@1',
          bytes: 9, records: 1, errors: 0, recordsCapped: false, asOfMs: NOW, finishedMs: NOW, mark: 'current',
        },
      },
    });
    const root = split(tile('t2', ['log']), tile('t3', []));
    const { mutations, panelPort, layoutPort, lay, push } = await mountApp(root, 't3');
    const announce = (nativeSession: string, result: string) => act(() => panelPort.emit({
      kind: 'list', nativeSession: nativeSession as DecimalU64, hostId: HOST_A, request: null,
      list: { space: HERE, panels: [summary(result)], closedPanels: [], skipped: [], error: null },
    }));
    const answer = async (pull: number, instance: string) => {
      await waitFor(() => expect(panelPort.resultSends).toHaveLength(pull));
      await act(async () => panelPort.resultSends[pull - 1]!.resolve({
        space: HERE, panel: 'log', resultId: String(pull) as DecimalU64, descriptorHash: 'h', kindHash: null,
        descriptor: parseDescriptor({ record_type: 'combine/log@1' })!,
        result: parseResult({ records: [eventRecord('agent.status', 'builder: idle', { terminal: BUILD.id, instance, name: 'builder', state: 'idle' })] })!,
        appended: '0' as DecimalU64, linesDropped: '0' as DecimalU64,
      }));
    };
    const name = () => document.querySelector('.records-event-name')!;
    announce('1', '1');
    await answer(1, 'core-a');
    await waitFor(() => expect(name().getAttribute('role')).toBe('link'));

    await push(ITEMS, { connection: { kind: 'reconnecting', attempt: 1 } });
    act(() => layoutPort.emit({ kind: 'disconnected', hostId: HOST_A }));
    act(() => panelPort.emit({ kind: 'disconnected', nativeSession: '1' as DecimalU64, hostId: HOST_A }));
    await push(ITEMS, { connectionNumber: '2' as DecimalU64, backend: { id: 'herdr-core', instance: 'core-b' } });
    await lay(root);
    announce('2', '2');
    // The old line is still shown while the new result is on its way, and its ID is listed again.
    await waitFor(() => expect(panelPort.resultSends).toHaveLength(2));
    expect(name().textContent).toBe('builder');
    expect(name().getAttribute('role')).toBeNull();
    await click(name());
    expect(mutations()).toEqual([]);

    await answer(2, 'core-b');
    await waitFor(() => expect(name().getAttribute('role')).toBe('link'));
    await click(name());
    expect(mutations()).toMatchObject([[{ op: 'split_tile' }, { op: 'add_panel', panel: `.terminal/core-b/${BUILD.id}` }]]);
  });

  it('and the second half of a double click does not reach what the first one showed', async () => {
    await mountApp(tile('t1', [TRACKER_TAB, ACTIVE_TERMINAL_TAB]), 't1', [FROM_BUILD]);
    const got: string[] = [];
    const types = ['mousedown', 'mouseup', 'click', 'dblclick'] as const;
    const note = (event: MouseEvent) => got.push(event.type);
    for (const type of types) tileOf('t1').addEventListener(type, note);
    const send = (type: string, detail: number, target: Element = tileOf('t1').querySelector('.tile-body')!) =>
      fireEvent(target, new MouseEvent(type, { bubbles: true, cancelable: true, detail }));
    send('mousedown', 1, line('From build'));
    send('mouseup', 1, line('From build'));
    await click(line('From build'));
    expect(list()).toBeNull();
    got.length = 0;
    for (const type of types) send(type, 2);
    for (const type of ['mousedown', 'mouseup', 'click']) send(type, 3);
    expect(got).toEqual([]);
    // The next press, and a double click that begins there, are the terminal's.
    for (const type of ['mousedown', 'mouseup', 'click']) send(type, 1);
    for (const type of types) send(type, 2);
    expect(got).toEqual(['mousedown', 'mouseup', 'click', ...types]);
  });

  it('leaves a double click in the list to it, which selects a word of a detail', async () => {
    await mountApp(BESIDE, 't1', [{ ...MINE, detail: 'Words' }]);
    const title = within(list()).getByRole('button', { name: 'From claude' });
    await click(title);
    expect(fireEvent.mouseDown(await within(list()).findByText('Words'), { detail: 2 })).toBe(true);
  });

  it('and beside the tracker, not the focused tile, when no tile follows', async () => {
    const { mutations } = await mountApp(split(tile('t3', ['notes']), tile('t2', [TRACKER_TAB])), 't3', [FROM_BUILD]);
    await click(line('From build'));
    expect(mutations()).toMatchObject([[{ op: 'split_tile', tile: 't2' }, { op: 'add_panel', tile: 't-new' }]]);
  });

  it('and beside the tracker when no tile follows', async () => {
    const { mutations } = await mountApp(tile('t2', [TRACKER_TAB]), 't2', [FROM_BUILD]);
    await click(line('From build'));
    expect(mutations()).toEqual([[
      { op: 'split_tile', tile: 't2', dir: 'h', newTile: 't-new', ratio: 0.5, panel: null },
      { op: 'add_panel', panel: `.terminal/core-a/${BUILD.id}`, tile: 't-new' },
    ]]);
  });
});

describe('the filter follows', () => {
  it('each choice, and the rail and its number stay', async () => {
    await mountApp(BESIDE);
    const rail = document.querySelector('.tracker')!.textContent;
    choose('space');
    expect(titles()).toEqual(['From claude', 'From one that is gone']);
    choose('agent');
    expect(titles()).toEqual(['From claude']);
    expect(document.querySelector('.tracker')!.textContent).toBe(rail);
    expect(railCount()).toBe('3');
    choose('all');
    expect(titles()).toHaveLength(3);
  });

  it('and starts each list at its top', async () => {
    await mountApp(BESIDE);
    const body = list().querySelector('.tracker-body')!;
    body.scrollTop = 40;
    choose('space');
    expect(body.scrollTop).toBe(0);
    body.scrollTop = 40;
    choose('agent');
    expect(body.scrollTop).toBe(0);
    body.scrollTop = 40;
    await click(railTerminal(BUILD.id));
    expect(body.scrollTop).toBe(0);
  });

  it('and no key meant for a row that goes', async () => {
    const { push } = await mountApp(BESIDE);
    act(() => within(list()).getByRole('button', { name: 'From codex' }).focus());
    await push([MINE, OLD]);
    expect(document.activeElement).toBe(list().querySelector('.tracker-body'));
    expect(titles()).toHaveLength(2);
  });

  it('the agent selected', async () => {
    const { push } = await mountApp(BESIDE);
    choose('agent');
    await click(railTerminal(BUILD.id));
    expect(titles()).toEqual([]);
    expect(within(list()).getByRole('status').textContent).toBe('No agent is selected. Click the terminal of one in the rail.');
    await click(railTerminal(CLAUDE.id));
    expect(titles()).toEqual(['From claude']);
    await push([OTHERS]);
    expect(within(list()).getByRole('status').textContent).toBe('Nothing from claude.');
    expect(document.activeElement).toBe(document.body);
  });

  it('the space selected', async () => {
    const { layoutPort } = await mountApp(BESIDE);
    choose('space');
    await click(screen.getByRole('button', { name: 'widgets' }));
    act(() => layoutPort.push(HOST_A, {
      space: WIDGETS, layoutRevision: '1' as DecimalU64, tabs: oneTab(tile('w1', [TRACKER_TAB])), readOnly: false, error: null, dropped: null,
    }));
    await act(async () => {});
    expect(titles()).toEqual(['From codex']);
    choose('agent');
    await click(railTerminal(AGENT as TermId));
    expect(titles()).toEqual(['From codex']);
  });

  it('and an item opened stays open while another choice leaves it out', async () => {
    await mountApp(BESIDE);
    const title = () => within(list()).getByRole('button', { name: 'From codex' });
    await click(title());
    choose('space');
    expect(titles()).not.toContain('From codex');
    choose('all');
    expect(title().getAttribute('aria-expanded')).toBe('true');
  });

  it('the host of a list that could not be sent', () => {
    const other = { hostId: 'other' as HostId, text: 'Theirs' };
    const view = { unsent: [other, { hostId: HOST_A, text: 'Ours' }], waiting: 0, groups: [] };
    const at = { space: SPACES[0]!.key, agent: null };
    expect(filterTracker(view, 'all', at).unsent).toHaveLength(2);
    for (const filter of ['space', 'agent'] as const) expect(filterTracker(view, filter, at).unsent.map(({ text }) => text)).toEqual(['Ours']);
  });

  it('says so when it lists nothing', async () => {
    await mountApp(BESIDE, 't1', []);
    expect(within(list()).getByRole('status').textContent).toBe(
      'Nothing yet. When an agent asks you for a decision, a review or an answer on a panel, or suggests work, it shows here.',
    );
    choose('space');
    expect(within(list()).getByRole('status').textContent).toBe('Nothing from the agents of this space.');
  });

  it('but never that there is nothing when a list could not be sent', async () => {
    const { push } = await mountApp(BESIDE);
    await push([], { trackerUnsent: true });
    for (const filter of ['all', 'space', 'agent']) {
      choose(filter);
      expect(list().textContent).toContain("The list of mini couldn't be sent.");
      expect(within(list()).queryByRole('status')).toBeNull();
    }
  });
});
