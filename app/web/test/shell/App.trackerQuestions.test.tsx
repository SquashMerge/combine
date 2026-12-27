import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { type ClientState, defaultClientState, emptySpaceState } from '../../src/model/clientState';
import type { HostView, Question } from '../../src/model/hosts';
import type { DecimalU64, HostId, TermId } from '../../src/model/ids';
import type { LayoutNode, LayoutTab } from '../../src/model/layout';
import type { PanelRequest, PanelThread } from '../../src/model/panelThreads';
import type { PanelList, PanelSummary } from '../../src/model/panels';
import { layoutTabLabel } from '../../src/model/layoutTabs';
import { App } from '../../src/shell/App';
import { fakeXtermFactory } from '../support/fakeXterm';
import { MemoryClientStatePort } from '../support/memoryClientStatePort';
import { MemoryHostsPort } from '../support/memoryHostsPort';
import { MemoryLayoutPort } from '../support/memoryLayoutPort';
import { MemoryOpenUrlPort } from '../support/memoryOpenUrlPort';
import { MemoryPanelPort } from '../support/memoryPanelPort';
import { MemoryTerminalActionPort } from '../support/memoryTerminalActionPort';
import { MemoryTerminalPort } from '../support/memoryTerminalPort';
import { HOST_A, agent, host, snapshot, space, terminal } from '../support/snapshots';
import { installTerminalDom } from '../support/terminalDom';
import { NOW, question } from '../support/trackerItems';

const ALPHA = '/src/alpha';
const BETA = '/src/beta';
const AGENTS = [terminal('term-1', 'codex', 'codex', 'running', agent('working'))];

const tile = (id: string, panels: string[]): LayoutNode => ({ type: 'tile', id, panels, active: panels[0] ?? null });
const layoutTab = (id: string, root: LayoutNode, name: string | null = null): LayoutTab => ({ id, name, root });
const ALPHA_TABS = [layoutTab('main', tile('t1', ['p1', 'p2'])), layoutTab('lt-1', tile('r1', ['p3']), 'Review')];
const BETA_TABS = [layoutTab('main', tile('b1', ['q1']))];

const summary = (id: string, renderer: PanelSummary['renderer'] = 'markdown', lifetime: PanelSummary['lifetime'] = 'persistent'): PanelSummary => ({
  id, title: id, renderer, revision: '1' as DecimalU64, state: 'validated', error: null, createdBy: null, lifetime,
});

/** A request the agent answered with a question. */
const asked = (id: string): PanelRequest => ({
  id: id as DecimalU64, origin: 'user', reached: true, phase: 'waiting', progress: null,
  messages: [
    { from: 'user', text: `request ${id}`, atMs: 1, queuedMs: 1, delivery: 'sent' },
    { from: 'agent', text: `Question ${id}`, atMs: 2, by: null, kind: 'question' },
  ],
  createdMs: 1, updatedMs: 2, anchor: null,
});
const thread = (id: string): PanelThread => ({
  agent: { terminal: 'term-1' as TermId, app: 'codex' }, hold: null, otherApp: null, requests: [asked(id)], drafts: [],
});

const asks = (number: number, panel: string, path = ALPHA): Question =>
  question(number, { space: path, panel, title: panel, agent: { terminal: 'term-1' as TermId, app: 'codex', presence: 'here' } });

function hostOf(questions: Question[]): HostView {
  const spaces = [space(HOST_A, ALPHA, AGENTS), space(HOST_A, BETA, [])];
  return {
    ...host('mac', HOST_A, { kind: 'connected' }, spaces, { id: 'herdr-core', instance: 'core-a' }),
    tracker: [], questions, questionsTotal: questions.length,
  };
}

async function mountApp(questions: Question[]) {
  const panels = new MemoryPanelPort();
  panels.autoAnswer((panel) => ({
    space: ALPHA, id: panel, revision: '1' as DecimalU64, renderer: 'markdown', source: `# ${panel}`, state: 'validated', error: null,
  }));
  const hostsPort = new MemoryHostsPort(snapshot([hostOf(questions)]));
  const layoutPort = new MemoryLayoutPort();
  const state: ClientState = {
    ...defaultClientState(),
    lastSpace: { spaceId: ALPHA, selectedAtMs: '5' as DecimalU64 },
    spaces: { [ALPHA]: emptySpaceState(ALPHA), [BETA]: emptySpaceState(BETA) },
  };
  let watched = { space: ALPHA, request: null as DecimalU64 | null };
  layoutPort.onWatch = (_host, path, request) => {
    watched = { space: path, request };
  };
  render(
    <App
      port={hostsPort}
      clientStatePort={new MemoryClientStatePort(new Map<HostId, ClientState>([[HOST_A, state]]))}
      layoutPort={layoutPort}
      terminalPort={new MemoryTerminalPort()}
      createAdapter={fakeXtermFactory().factory}
      terminalActionPort={new MemoryTerminalActionPort()}
      openUrlPort={new MemoryOpenUrlPort()}
      panelPort={panels}
      now={() => NOW}
    />,
  );
  await waitFor(() => expect(layoutPort.calls).toHaveLength(1));
  await waitFor(() => expect(panels.listenerCount()).toBe(2));
  let revision = 1;
  const layout = async (tabs: LayoutTab[]) => {
    revision += 1;
    act(() => layoutPort.push(HOST_A, {
      space: watched.space, layoutRevision: String(revision) as DecimalU64, tabs, readOnly: false, error: null, dropped: null,
    }));
    await act(async () => {});
  };
  const list = async (ids: (string | PanelSummary)[], closed: string[] = [], request = watched.request) => {
    const value: PanelList = {
      space: watched.space, skipped: [], error: null,
      panels: ids.map((id) => (typeof id === 'string' ? summary(id) : id)),
      closedPanels: closed.map((id) => ({ id, title: id, renderer: 'markdown' as const })),
    };
    act(() => panels.emit({ kind: 'list', nativeSession: '1' as DecimalU64, hostId: HOST_A, request, list: value }));
    await act(async () => {});
  };
  const push = async (panel: string, id: string) => {
    act(() => panels.emit({
      kind: 'thread', nativeSession: '1' as DecimalU64, hostId: HOST_A, space: watched.space, panel, thread: thread(id),
    }));
    await act(async () => {});
  };
  await layout(ALPHA_TABS);
  await list(['p1', 'p2', 'p3']);
  /** The daemon answers the watch of the space just selected. */
  const answer = async () => {
    await layout(BETA_TABS);
    await list(['q1']);
  };
  /** The host's next snapshot. */
  let sent = 1;
  const hosts = async (next: Question[]) => {
    sent += 1;
    act(() => hostsPort.push(snapshot([hostOf(next)], String(sent))));
    await act(async () => {});
  };
  return { panels, layoutPort, layout, list, push, answer, hosts };
}

const row = (number: number) => screen.getByRole('button', { name: new RegExp(`^Question: Question ${number} `) });
const click = async (element: Element) => {
  fireEvent.mouseDown(element, { detail: 1 });
  fireEvent.click(element, { detail: 1 });
  await act(async () => {});
};
/** From the rail's row, of any space, through its popup. */
const press = async (number: number) => {
  await click(screen.getByRole('button', { name: 'All' }));
  await click(row(number));
  await click(within(screen.getByRole('dialog')).getByRole('button', { name: 'Answer on the panel' }));
};
const answerButton = () => screen.queryByRole('button', { name: 'Answer' });
const shownSpace = () => document.querySelector('.space-button[aria-current="true"] .space-name')?.textContent;
const shownPanelTab = () => [...document.querySelectorAll('.tile [role="tab"][aria-selected="true"]')].map((tab) => tab.textContent);
/** Stands in for a field the user writes in: the fake terminal has no text area of its own. */
function typing(text: string): HTMLTextAreaElement {
  const field = document.createElement('textarea');
  document.querySelector('.shell')!.append(field);
  act(() => field.focus());
  field.value = text;
  return field;
}

beforeEach(() => {
  installTerminalDom();
});
afterEach(() => {
  vi.restoreAllMocks();
});

describe('a press on a question (#503)', () => {
  it('shows the panel’s tab, opens its thread and focuses Answer, not the box', async () => {
    const { push } = await mountApp([asks(4, 'p2')]);
    await push('p2', '4');
    expect(shownPanelTab()).toEqual(['p1']);
    await press(4);
    expect(shownPanelTab()).toEqual(['p2']);
    expect(document.activeElement).toBe(answerButton());
    expect(screen.queryByTestId('thread-text')).toBeNull();
  });

  it('goes to another layout tab', async () => {
    const { push } = await mountApp([asks(4, 'p3')]);
    await push('p3', '4');
    await press(4);
    expect(shownPanelTab()).toEqual(['p3']);
    expect(document.activeElement).toBe(answerButton());
  });

  it('waits for another space’s layout, panels and thread', async () => {
    const { answer, push } = await mountApp([asks(4, 'q1', BETA)]);
    await press(4);
    expect(shownSpace()).toBe('beta');
    await answer();
    expect(answerButton()).toBeNull();
    await push('q1', '4');
    expect(document.activeElement).toBe(answerButton());
  });

  it('is not dropped by the second half of a double click', async () => {
    const { answer, push } = await mountApp([asks(4, 'q1', BETA)]);
    await press(4);
    fireEvent.mouseDown(document.body, { detail: 2 });
    await answer();
    await push('q1', '4');
    expect(document.activeElement).toBe(answerButton());
  });

  it.each([
    ['types', (field: HTMLElement) => fireEvent.keyDown(field, { key: 'a' })],
    ['dictates', (field: HTMLElement) => fireEvent(field, new InputEvent('beforeinput', { bubbles: true }))],
    ['presses elsewhere', (field: HTMLElement) => fireEvent.mouseDown(field, { detail: 1 })],
  ])('is dropped when the user %s while the other space loads', async (_what, move) => {
    const { answer, push } = await mountApp([asks(4, 'q1', BETA)]);
    await press(4);
    const field = typing('half a comm');
    move(field);
    await answer();
    await push('q1', '4');
    expect(document.activeElement).toBe(field);
    expect(field.value).toBe('half a comm');
    expect(answerButton()).toBeNull();
  });

  it('is dropped when the user goes back to the space they came from', async () => {
    const { layout, list, push } = await mountApp([asks(4, 'q1', BETA)]);
    await press(4);
    const alpha = screen.getByRole('button', { name: /^alpha/ });
    fireEvent.mouseDown(alpha, { detail: 1 });
    fireEvent.click(alpha, { detail: 1 });
    await act(async () => {});
    await layout(ALPHA_TABS);
    await list(['p1', 'p2', 'p3']);
    await push('p1', '4');
    expect(shownSpace()).toBe('alpha');
    expect(document.activeElement).not.toBe(answerButton());
  });

  it('keeps the words in the box of another panel', async () => {
    const { push } = await mountApp([asks(4, 'p3')]);
    fireEvent.click(screen.getByRole('button', { name: 'Ask about this panel' }));
    fireEvent.change(screen.getByTestId('thread-text'), { target: { value: 'half a question' } });
    await push('p3', '4');
    await press(4);
    expect(document.activeElement).toBe(answerButton());
    fireEvent.click(screen.getByRole('tab', { name: layoutTabLabel(ALPHA_TABS[0]!, 0) }));
    await act(async () => {});
    expect((screen.getByTestId('thread-text') as HTMLTextAreaElement).value).toBe('half a question');
  });

  it('puts a panel no tile holds into the focused tile', async () => {
    const { layoutPort, layout, list, push } = await mountApp([asks(4, 'p4')]);
    await list(['p1', 'p2', 'p3', 'p4'], [], null);
    await press(4);
    expect(layoutPort.calls.filter((call) => call.kind === 'mutate').at(-1)).toMatchObject({
      ops: [expect.objectContaining({ panel: 'p4' })],
    });
    await push('p4', '4');
    await layout([layoutTab('main', tile('t1', ['p1', 'p2', 'p4'])), ALPHA_TABS[1]!]);
    expect(shownPanelTab()).toEqual(['p4']);
    expect(document.activeElement).toBe(answerButton());
  });

  it('reopens a closed panel', async () => {
    const { panels, layout, list, push } = await mountApp([asks(4, 'p4')]);
    const reopen = vi.spyOn(panels, 'reopenPanel').mockResolvedValue();
    await list(['p1', 'p2', 'p3'], ['p4'], null);
    await press(4);
    expect(reopen).toHaveBeenCalledTimes(1);
    expect(reopen).toHaveBeenCalledWith(HOST_A, ALPHA, 'p4', 't1');
    await list(['p1', 'p2', 'p3', 'p4'], [], null);
    await layout([layoutTab('main', tile('t1', ['p1', 'p2', 'p4'])), ALPHA_TABS[1]!]);
    await push('p4', '4');
    expect(document.activeElement).toBe(answerButton());
  });

  it('opens the records modal on the panel asked for, with its thread', async () => {
    const records = (id: string) => summary(id, 'records', 'scratch');
    const { layout, list, push } = await mountApp([asks(4, 'r2', BETA)]);
    await press(4);
    await layout(BETA_TABS);
    // Both came at once, and by itself the modal would show `r1`.
    await list(['q1', records('r1'), records('r2')]);
    await push('r2', '4');
    const dialog = screen.getByRole('dialog');
    expect(dialog.textContent).toContain('r2');
    expect(document.activeElement).toBe(within(dialog).getByRole('button', { name: 'Answer' }));
  });

  it('says when the panel is not there any more, and focuses nothing', async () => {
    await mountApp([asks(4, 'nowhere')]);
    await press(4);
    expect(within(row(4).closest('li')!).getByRole('alert').textContent).toBe("This panel isn't there any more");
  });

  const gone = (number: number) => within(row(number).closest('li')!).queryByRole('alert');

  it('says so for a panel a tile still holds after it went', async () => {
    const { list } = await mountApp([asks(4, 'p2')]);
    await list(['p1', 'p3'], [], null);
    await press(4);
    expect(gone(4)).not.toBeNull();
    expect(shownPanelTab()).toEqual(['p1']);
    const field = typing('half');
    await list(['p1', 'p2', 'p3'], [], null);
    expect(document.activeElement).toBe(field);
  });

  it('is dropped when another space is shown by something that is no press', async () => {
    const { layout, list, push, answer } = await mountApp([asks(4, 'q1', BETA)]);
    await press(4);
    fireEvent.click(screen.getByRole('button', { name: /^alpha/ }));
    await act(async () => {});
    await layout(ALPHA_TABS);
    await list(['p1', 'p2', 'p3']);
    fireEvent.click(screen.getByRole('button', { name: /^beta/ }));
    await act(async () => {});
    await answer();
    await push('q1', '4');
    expect(document.activeElement).not.toBe(answerButton());
  });

  it('leaves the focus in the records modal of another panel', async () => {
    const { layout, list, push } = await mountApp([asks(4, 'q1', BETA)]);
    await press(4);
    await layout(BETA_TABS);
    await list(['q1', summary('r1', 'records', 'scratch')]);
    await push('q1', '4');
    const dialog = screen.getByRole('dialog');
    expect(document.activeElement?.textContent).not.toBe('Answer');
    expect(dialog.textContent).toContain('r1');
  });

  it('focuses Answer once, not at each redraw', async () => {
    const { push } = await mountApp([asks(4, 'p1')]);
    await push('p1', '4');
    await press(4);
    const field = typing('half');
    await push('p1', '4');
    expect(document.activeElement).toBe(field);
  });

  it.each([
    ['put into a tile', [] as string[]],
    ['reopened', ['p4']],
  ])('says so, and drops the press, for a panel that goes while it is %s', async (_how, closed) => {
    const { panels, layout, list, push } = await mountApp([asks(4, 'p4')]);
    vi.spyOn(panels, 'reopenPanel').mockResolvedValue();
    await list(closed.length === 0 ? ['p1', 'p2', 'p3', 'p4'] : ['p1', 'p2', 'p3'], closed, null);
    await press(4);
    await list(['p1', 'p2', 'p3'], [], null);
    expect(gone(4)).not.toBeNull();
    // One made again under its name doesn't come up by itself.
    await list(['p1', 'p2', 'p3', 'p4'], [], null);
    await layout([layoutTab('main', tile('t1', ['p1', 'p2', 'p4'])), ALPHA_TABS[1]!]);
    await push('p4', '4');
    expect(answerButton()).toBeNull();
    expect(shownPanelTab()).toEqual(['p1']);
  });

  it('is dropped when the reopen is refused', async () => {
    const { panels, layout, list, push } = await mountApp([asks(4, 'p4')]);
    vi.spyOn(panels, 'reopenPanel').mockRejectedValue(new Error('no'));
    await list(['p1', 'p2', 'p3'], ['p4'], null);
    await press(4);
    await list(['p1', 'p2', 'p3', 'p4'], [], null);
    await layout([layoutTab('main', tile('t1', ['p1', 'p2', 'p4'])), ALPHA_TABS[1]!]);
    await push('p4', '4');
    expect(answerButton()).toBeNull();
  });

  it('forgets that a panel was gone once its row has left the list', async () => {
    const { hosts } = await mountApp([asks(4, 'nowhere')]);
    await press(4);
    expect(gone(4)).not.toBeNull();
    await hosts([]);
    await hosts([asks(4, 'nowhere')]);
    expect(gone(4)).toBeNull();
  });

  it('takes no focus without a press', async () => {
    const { push } = await mountApp([asks(4, 'p1')]);
    const field = typing('half');
    await push('p1', '4');
    expect(document.activeElement).toBe(field);
  });
});
