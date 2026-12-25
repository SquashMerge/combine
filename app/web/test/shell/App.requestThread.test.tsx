import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';
import { type ClientState, defaultClientState, emptySpaceState } from '../../src/model/clientState';
import type { BackendView, HostsSnapshot, TerminalSummary } from '../../src/model/hosts';
import type { DecimalU64, HostId, TermId } from '../../src/model/ids';
import type { LayoutNode, LayoutSnapshot, LayoutTab } from '../../src/model/layout';
import type { PanelRequest, PanelThread } from '../../src/model/panelThreads';
import type { PanelSummary } from '../../src/model/panels';
import { App } from '../../src/shell/App';
import { MemoryClientStatePort } from '../support/memoryClientStatePort';
import { MemoryHostsPort } from '../support/memoryHostsPort';
import { MemoryLayoutPort } from '../support/memoryLayoutPort';
import { MemoryPanelPort } from '../support/memoryPanelPort';
import { MemoryTerminalPort } from '../support/memoryTerminalPort';
import { agent, HOST_A, host, snapshot, space, terminal } from '../support/snapshots';

const ALPHA = '/src/alpha';
const BACKEND: BackendView = { id: 'herdr-core', instance: 'core-a' };
const AGENTS = [
  terminal('term-1', 'codex', 'codex', 'running', agent('working')),
  terminal('term-2', 'claude', 'claude', 'running', agent('working')),
];

function hostsOf(terminals: TerminalSummary[] = AGENTS): HostsSnapshot {
  return snapshot([host('mac', HOST_A, { kind: 'connected' }, [space(HOST_A, ALPHA, terminals)], BACKEND)]);
}

const tile = (id: string, panels: string[]): LayoutNode => ({ type: 'tile', id, panels, active: panels[0] ?? null });
const layoutTab = (id: string, root: LayoutNode, name: string | null = null): LayoutTab => ({ id, name, root });
const layoutOf = (tabs: LayoutTab[], revision: string, readOnly = false): LayoutSnapshot => ({
  space: ALPHA, layoutRevision: revision as DecimalU64, tabs, readOnly, error: null, dropped: null,
});

const MAIN = layoutTab('main', tile('t1', ['p1', 'p2']));
const REVIEW = layoutTab('lt-1', tile('r1', ['p3']), 'Review');

const summary = (id: string, lifetime: PanelSummary['lifetime'] = 'persistent'): PanelSummary => ({
  id, title: id, renderer: 'markdown', revision: '1' as DecimalU64, state: 'validated', error: null, createdBy: null,
  lifetime,
});

const request = (id: string, over: Partial<PanelRequest> = {}): PanelRequest => ({
  id: id as DecimalU64, origin: 'user', reached: true, phase: 'open', progress: null,
  messages: [{ from: 'user', text: `request ${id}`, atMs: 1, queuedMs: 1, delivery: 'sent' }],
  createdMs: Number(id), updatedMs: Number(id), anchor: null, ...over,
});

const bound = { terminal: 'term-1' as TermId, app: 'codex' };
const thread = (requests: PanelRequest[] = [request('1')]): PanelThread => ({ agent: bound, hold: null, otherApp: null, requests, drafts: [] });

async function mountApp({ terminals = AGENTS, lifetime = 'persistent' as PanelSummary['lifetime'] } = {}) {
  const panels = new MemoryPanelPort();
  panels.autoAnswer((panel) => ({
    space: ALPHA, id: panel, revision: '1' as DecimalU64, renderer: 'markdown', source: `# ${panel}`, state: 'validated',
    error: null,
  }));
  const hostsPort = new MemoryHostsPort(hostsOf(terminals));
  const layoutPort = new MemoryLayoutPort();
  const state: ClientState = {
    ...defaultClientState(),
    lastSpace: { spaceId: ALPHA, selectedAtMs: '5' as DecimalU64 },
    spaces: { [ALPHA]: emptySpaceState(ALPHA) },
  };
  let watch = null as DecimalU64 | null;
  layoutPort.onWatch = (_host, _space, id) => {
    watch = id;
  };
  render(
    <App
      port={hostsPort}
      clientStatePort={new MemoryClientStatePort(new Map<HostId, ClientState>([[HOST_A, state]]))}
      layoutPort={layoutPort}
      terminalPort={new MemoryTerminalPort()}
      panelPort={panels}
      now={() => 9}
    />,
  );
  await waitFor(() => expect(layoutPort.calls).toHaveLength(1));
  await waitFor(() => expect(panels.listenerCount()).toBe(2));
  let revision = 1;
  const layout = async (tabs: LayoutTab[] = [MAIN, REVIEW], readOnly = false) => {
    revision += 1;
    act(() => layoutPort.push(HOST_A, layoutOf(tabs, String(revision), readOnly)));
    await act(async () => {});
  };
  /** The daemon answers the newest watch: the layout, then the panel list. */
  const answerWatch = async () => {
    await layout();
    act(() => panels.emit({
      kind: 'list', nativeSession: '1' as DecimalU64, hostId: HOST_A, request: watch,
      list: {
        space: ALPHA, panels: ['p1', 'p2', 'p3'].map((id) => summary(id, lifetime)), closedPanels: [], skipped: [],
        error: null,
      },
    }));
    await act(async () => {});
  };
  await answerWatch();
  const push = async (next: PanelThread | null, panel = 'p1') => {
    act(() => panels.emit({
      kind: 'thread', nativeSession: '1' as DecimalU64, hostId: HOST_A, space: ALPHA, panel, thread: next,
    }));
    await act(async () => {});
  };
  /** The daemon lists the fixed panels and these scratch records panels, which no tile holds. */
  const records = async (ids: string[]) => {
    act(() => panels.emit({
      kind: 'list', nativeSession: '1' as DecimalU64, hostId: HOST_A, request: null,
      list: {
        space: ALPHA, closedPanels: [], skipped: [], error: null,
        panels: [
          ...['p1', 'p2', 'p3'].map((id) => summary(id, lifetime)),
          ...ids.map((id): PanelSummary => ({ ...summary(id, 'scratch'), renderer: 'records' })),
        ],
      },
    }));
    await act(async () => {});
  };
  return { panels, hostsPort, layoutPort, layout, answerWatch, push, records };
}

const ask = () => fireEvent.click(screen.getByRole('button', { name: 'Ask about this panel' }));
const field = () => screen.getByTestId('thread-text') as HTMLTextAreaElement;
const box = () => screen.queryByTestId('thread-text');
const type = (text: string) => fireEvent.change(field(), { target: { value: text } });
const select = () => screen.getByTestId('thread-agent') as HTMLSelectElement;
const sendButton = () => screen.getByTestId('thread-send');
const off = (element: Element) => element.getAttribute('aria-disabled') === 'true';
const cmdEnter = () => fireEvent.keyDown(field(), { key: 'Enter', metaKey: true });
const summaryText = () => screen.queryByTestId('thread-summary')?.textContent ?? null;

async function panelTab(name: string) {
  fireEvent.click(screen.getByRole('tab', { name }));
  await act(async () => {});
}

const layoutTabNamed = (name: string) =>
  within(screen.getByRole('tablist', { name: 'Tabs of this space' })).getByRole('tab', { name });

async function goToLayoutTab(name: string) {
  fireEvent.click(layoutTabNamed(name));
  await act(async () => {});
}

describe('request threads in the window', () => {
  it('draws a pushed question without moving the focus or opening anything', async () => {
    const app = await mountApp();
    const terminalInput = document.createElement('textarea');
    document.body.append(terminalInput);
    act(() => terminalInput.focus());
    await app.push(thread([request('1')]));
    await app.push(thread([request('1', {
      phase: 'waiting',
      messages: [{ from: 'agent', text: 'Which?', atMs: 2, kind: 'question', by: bound }],
    })]));
    expect(summaryText()).toBe('codex asksWhich?');
    expect(document.activeElement).toBe(terminalInput);
    expect(box()).toBeNull();
    expect(screen.queryByTestId('thread-request')).toBeNull();
    terminalInput.remove();
  });

  it('keeps the draft over a tab switch, a refusal and a changed session, and clears it when stored', async () => {
    const app = await mountApp();
    ask();
    type('Why?');
    await panelTab('p2');
    expect(box()).toBeNull();
    await panelTab('p1');
    expect(field().value).toBe('Why?');

    cmdEnter();
    await act(async () => app.panels.threadRequests[0]?.reject(new Error('The panel is closed.')));
    expect(field().value).toBe('Why?');

    cmdEnter();
    act(() => app.hostsPort.setConnection('mac', { kind: 'reconnecting', attempt: 1 }));
    await act(async () => app.panels.threadRequests[1]?.reject(new Error('The connection changed; nothing was sent.')));
    expect(field().value).toBe('Why?');

    act(() => app.hostsPort.setConnection('mac', { kind: 'connected' }));
    await act(async () => {});
    await app.answerWatch();
    cmdEnter();
    await act(async () => app.panels.threadRequests[2]?.resolve('1' as DecimalU64));
    expect(field().value).toBe('');
  });

  it('keeps a send that is out across a tab switch, and sends once', async () => {
    const app = await mountApp();
    ask();
    type('Why?');
    cmdEnter();
    await panelTab('p2');
    await panelTab('p1');
    expect(field().readOnly).toBe(true);
    cmdEnter();
    fireEvent.click(sendButton());
    expect(app.panels.threadRequests).toHaveLength(1);
    await act(async () => app.panels.threadRequests[0]?.resolve('1' as DecimalU64));
    expect(field().readOnly).toBe(false);
  });

  it('has the box open again, with draft and agent, back on its layout tab, and takes no focus', async () => {
    await mountApp();
    ask();
    type('Why?');
    fireEvent.change(select(), { target: { value: 'term-2' } });
    await goToLayoutTab('Review');
    expect(box()).toBeNull();
    const before = document.activeElement;
    await goToLayoutTab('Tab 1');
    expect(field().value).toBe('Why?');
    expect(select().value).toBe('term-2');
    expect(document.activeElement).not.toBe(field());
    expect(before).not.toBe(field());
  });

  it('keeps thread and draft when the panel moves to another layout tab, or its tab is closed', async () => {
    const app = await mountApp();
    await app.push(thread([request('1'), request('2')]));
    ask();
    type('Why?');
    await app.layout([layoutTab('main', tile('t1', ['p2'])), layoutTab('lt-1', tile('r1', ['p1', 'p3']), 'Review')]);
    await goToLayoutTab('Review');
    expect(field().value).toBe('Why?');
    expect(summaryText()).toContain('+1 more');

    fireEvent.click(screen.getByRole('button', { name: 'Close tab Review' }));
    await act(async () => {});
    expect(screen.queryByRole('alertdialog')?.textContent ?? '').not.toContain('request');
    await app.layout([layoutTab('main', tile('t1', ['p2']))]);
    expect(screen.queryByTestId('request-thread')).toBeNull();
    await app.layout([layoutTab('main', tile('t1', ['p1', 'p2']))]);
    expect(summaryText()).toContain('+1 more');
    expect(field().value).toBe('Why?');
  });

  it('offers no agent, and sends none, where the space has none', async () => {
    const app = await mountApp({ terminals: [terminal('term-9', 'shell', 'sh', 'running')] });
    ask();
    expect(select().selectedOptions[0]?.textContent).toBe('No agent yet');
    type('Why?');
    cmdEnter();
    expect(app.panels.threadRequests[0]?.request).toEqual({ space: ALPHA, panel: 'p1', text: 'Why?', key: expect.any(String) });
  });

  it.each([
    ['scratch', 'It also drops 2 unfinished requests.'],
    ['persistent', null],
  ] as const)('asks about a %s panel’s unfinished requests when its × closes it', async (lifetime, added) => {
    const app = await mountApp({ lifetime });
    await app.push(thread([request('1'), request('2'), request('3', { phase: 'done' })]));
    fireEvent.click(screen.getByRole('button', { name: 'Close panel p1' }), { detail: 1 });
    const text = screen.getByRole('alertdialog').textContent ?? '';
    if (added === null) expect(text).not.toContain('request');
    else expect(text).toContain(added);
  });

  it('names the unfinished requests when the palette closes a scratch panel', async () => {
    const app = await mountApp({ lifetime: 'scratch' });
    await app.push(thread([request('1'), request('2')]));
    fireEvent.keyDown(window, { key: 'k', metaKey: true });
    const option = screen.getAllByRole('option').find((o) => o.querySelector('.label')?.textContent === 'Close panel');
    fireEvent.click(option!);
    expect(screen.getByRole('alertdialog').textContent).toContain('It also drops 2 unfinished requests.');
  });

  it('takes a request from the box to the question, the answer and the result', async () => {
    const app = await mountApp();
    const terminalInput = document.createElement('textarea');
    document.body.append(terminalInput);
    const mine = (delivery: 'queued' | 'sent', text = 'Why?') =>
      ({ from: 'user' as const, text, atMs: 1, queuedMs: 1, delivery });
    const theirs = (kind: 'question' | 'done', text: string) =>
      ({ from: 'agent' as const, text, atMs: 2, kind, by: bound });
    ask();
    type('Why?');
    fireEvent.change(select(), { target: { value: 'term-1' } });
    cmdEnter();
    expect(app.panels.threadRequests[0]?.request).toEqual({ space: ALPHA, panel: 'p1', text: 'Why?', terminal: 'term-1', key: expect.any(String) });
    await app.push(thread([request('1', { messages: [mine('queued')], reached: false })]));
    await act(async () => app.panels.threadRequests[0]?.resolve('1' as DecimalU64));
    expect(field().value).toBe('');
    act(() => terminalInput.focus());

    await app.push({ ...thread([request('1', { messages: [mine('queued')], reached: false })]), hold: 'blocked' });
    expect(summaryText()).toBe('Waiting to sendcodex is waiting for an answer in its terminal');
    await app.push(thread([request('1', { messages: [mine('sent')] })]));
    expect(summaryText()).toBe('Sent to codex');
    await app.push(thread([request('1', { phase: 'working', progress: 'Reading the log', messages: [mine('sent')] })]));
    expect(summaryText()).toBe('WorkingReading the log');
    const asked = [mine('sent'), theirs('question', 'Which box?')];
    await app.push(thread([request('1', { phase: 'waiting', messages: asked })]));
    expect(summaryText()).toBe('codex asksWhich box?');
    expect(document.activeElement).toBe(terminalInput);

    fireEvent.click(screen.getByRole('button', { name: 'Show requests' }));
    fireEvent.click(within(screen.getByTestId('thread-request')).getByRole('button', { name: 'Answer' }));
    type('The left one');
    cmdEnter();
    expect(app.panels.threadRequests[1]?.request).toMatchObject({ panel: 'p1', text: 'The left one', replyTo: '1' });
    await act(async () => app.panels.threadRequests[1]?.resolve('1' as DecimalU64));
    expect(box()).toBeNull();

    await app.push(thread([request('1', {
      phase: 'done',
      messages: [...asked, mine('sent', 'The left one'), theirs('done', 'Fixed.')],
    })]));
    expect(summaryText()).toBe('Done');
    const row = screen.getByTestId('thread-request');
    expect(row.textContent).toContain('Fixed.');
    expect(within(row).queryAllByRole('button')).toHaveLength(0);
    expect(app.panels.threadRequests).toHaveLength(2);
    expect(app.panels.threadActions).toHaveLength(0);
    terminalInput.remove();
  });

  it('turns every button off offline, and still sends in a read-only layout', async () => {
    const app = await mountApp();
    await app.push(thread([request('1', {
      messages: [{ from: 'user', text: 'request 1', atMs: 1, queuedMs: 1, delivery: 'unsure' }],
    })]));
    ask();
    type('Why?');
    fireEvent.click(screen.getByRole('button', { name: 'Show requests' }));
    act(() => app.hostsPort.setConnection('mac', { kind: 'reconnecting', attempt: 1 }));
    act(() => app.layoutPort.emit({ kind: 'disconnected', hostId: HOST_A }));
    await act(async () => {});
    const row = () => screen.getByTestId('thread-request');
    expect(within(row()).getAllByRole('button').every(off)).toBe(true);
    expect(off(sendButton())).toBe(true);
    expect(field().value).toBe('Why?');
    expect((screen.getByRole('button', { name: 'Ask about this panel' }) as HTMLButtonElement).disabled).toBe(true);

    act(() => app.hostsPort.setConnection('mac', { kind: 'connected' }));
    await act(async () => {});
    await app.answerWatch();
    await app.layout([MAIN, REVIEW], true);
    expect(off(sendButton())).toBe(false);
    cmdEnter();
    expect(app.panels.threadRequests).toHaveLength(1);
  });
});

describe('the records modal with its box open', () => {
  /** A focused field inside what stands for a terminal. */
  function terminalField() {
    const around = document.createElement('div');
    around.className = 'terminal-panel';
    const input = document.createElement('textarea');
    around.append(input);
    document.body.append(around);
    act(() => input.focus());
    return { input, remove: () => around.remove() };
  }
  const dialog = () => screen.getByRole('dialog');
  const heading = () => within(dialog()).getByRole('heading').textContent;
  const askHere = () => fireEvent.click(within(dialog()).getByRole('button', { name: 'Ask' }));

  it('stays on its panel while another arrives, and moves on once the box is closed', async () => {
    const app = await mountApp();
    const terminal = terminalField();
    await app.records(['r9']);
    askHere();
    type('Half a sen');
    const box = field();
    await app.records(['r9', 'r1']);
    expect(heading()).toBe('r9');
    expect(field()).toBe(box);
    expect(document.activeElement).toBe(box);
    expect(dialog().textContent).toContain('1 more waiting');
    fireEvent.keyDown(box, { key: 'Escape' });
    await act(async () => {});
    expect(heading()).toBe('r1');
    terminal.remove();
  });

  it('keeps the text of a removed panel, to copy, and gives no terminal the focus', async () => {
    const written: string[] = [];
    Object.defineProperty(navigator, 'clipboard', {
      configurable: true,
      value: { writeText: (text: string) => { written.push(text); return Promise.resolve(); } },
    });
    const app = await mountApp();
    const terminal = terminalField();
    await app.records(['r1']);
    askHere();
    type('Half a sen');
    const box = field();
    await app.records([]);
    await app.push(null, 'r1');
    expect(dialog().textContent).toContain('This panel is gone.');
    expect(field()).toBe(box);
    expect(box.value).toBe('Half a sen');
    expect(box.readOnly).toBe(true);
    expect(document.activeElement).toBe(box);
    expect(screen.queryByTestId('thread-send')).toBeNull();
    fireEvent.click(within(dialog()).getByRole('button', { name: 'Copy text' }));
    expect(written).toEqual(['Half a sen']);
    await act(async () => {});
    expect(within(dialog()).getByText('Copied').getAttribute('aria-live')).toBe('polite');
    Object.defineProperty(navigator, 'clipboard', {
      configurable: true, value: { writeText: () => Promise.reject(new Error('not allowed')) },
    });
    await act(async () => { fireEvent.click(within(dialog()).getByRole('button', { name: 'Copy text' })); });
    expect(within(dialog()).getByText("Couldn't copy: not allowed")).toBeTruthy();
    // A new panel under the same ID waits its turn, and starts empty.
    fireEvent.click(within(dialog()).getByRole('button', { name: 'Close' }));
    await act(async () => {});
    expect(screen.queryByRole('dialog')).toBeNull();
    expect(app.panels.threadActions).toHaveLength(0);
    await app.records(['r1']);
    expect(box.isConnected).toBe(false);
    expect(screen.queryByTestId('thread-text')).toBeNull();
    terminal.remove();
  });

  it('closed by what arrives, hands the terminal nothing; closed by the user, gives the focus back', async () => {
    const app = await mountApp();
    const terminal = terminalField();
    await app.records(['r1']);
    askHere();
    await app.records([]);
    expect(screen.queryByRole('dialog')).toBeNull();
    expect(document.activeElement).not.toBe(terminal.input);

    act(() => terminal.input.focus());
    await app.records(['r2']);
    const close = within(dialog()).getByRole('button', { name: 'Close' });
    act(() => close.focus());
    fireEvent.click(close);
    await app.records([]);
    expect(document.activeElement).toBe(terminal.input);
    terminal.remove();
  });
});

describe('the focus, when a thread leaves the screen', () => {
  it('goes to the panel tab the user clicked', async () => {
    await mountApp();
    ask();
    await panelTab('p2');
    expect(document.activeElement).toBe(screen.getByRole('tab', { name: 'p2' }));
  });

  it('goes to the + of the tile a dragged panel lands in', async () => {
    const rect = (left: number, top: number, width: number, height: number) =>
      ({ left, top, width, height, right: left + width, bottom: top + height, x: left, y: top }) as DOMRect;
    const geometry = vi.spyOn(Element.prototype, 'getBoundingClientRect').mockImplementation(function (this: Element) {
      const tile = this.closest('.tile');
      if (tile === null) return rect(0, 0, 0, 0);
      const left = [...document.querySelectorAll('.tile')].indexOf(tile) * 400;
      if (this.matches('.tile-bar')) return rect(left, 0, 400, 40);
      if (this.matches('.tile-body')) return rect(left, 40, 400, 300);
      return this.matches('.tab-wrap') ? rect(left, 0, 80, 40) : rect(left, 0, 400, 340);
    });
    const app = await mountApp();
    const split = (a: LayoutNode, b: LayoutNode): LayoutNode => ({ type: 'split', dir: 'h', ratio: 0.5, a, b });
    await app.layout([layoutTab('main', split(tile('t1', ['p1', 'p2']), tile('t2', ['p3'])))]);
    fireEvent.click(screen.getAllByRole('button', { name: 'Ask about this panel' })[0]!);
    const tab = screen.getByRole('tab', { name: 'p1' });
    fireEvent.pointerDown(tab, { pointerId: 1, button: 0, buttons: 1, clientX: 40, clientY: 20 });
    fireEvent.pointerMove(tab, { pointerId: 1, buttons: 1, clientX: 600, clientY: 190 });
    fireEvent.pointerUp(tab, { pointerId: 1, button: 0, buttons: 0, clientX: 600, clientY: 190 });
    await act(async () => {});
    expect(document.activeElement).toBe(field());
    act(() => app.layoutPort.push(
      HOST_A,
      layoutOf([layoutTab('main', split(tile('t1', ['p2']), { ...tile('t2', ['p3', 'p1']), active: 'p1' } as LayoutNode))], '9'),
      '2' as DecimalU64,
    ));
    await act(async () => {});
    const landed = document.querySelector('[data-tile-id="t2"]')!;
    expect(landed.contains(document.activeElement)).toBe(true);
    expect(document.activeElement?.getAttribute('aria-label')).toBe('Add panel');
    geometry.mockRestore();
  });
});

describe('a panel made again under the ID of one that was removed', () => {
  async function removeAndMakeAgain(app: Awaited<ReturnType<typeof mountApp>>) {
    act(() => app.panels.emit({
      kind: 'list', nativeSession: '1' as DecimalU64, hostId: HOST_A, request: null,
      list: { space: ALPHA, closedPanels: [], skipped: [], error: null, panels: [summary('p2'), summary('p3')] },
    }));
    await act(async () => {});
    act(() => app.panels.emit({
      kind: 'list', nativeSession: '1' as DecimalU64, hostId: HOST_A, request: null,
      list: {
        space: ALPHA, closedPanels: [], skipped: [], error: null,
        panels: [summary('p1'), summary('p2'), summary('p3')],
      },
    }));
    await act(async () => {});
  }

  it('has a thread of its own, with the removed one’s text in a line above', async () => {
    const app = await mountApp();
    ask();
    type('old draft');
    await removeAndMakeAgain(app);
    expect(screen.queryByText('This panel is gone.')).toBeNull();
    expect(screen.getByTestId('removed-text')).toBeTruthy();
    ask();
    expect(field().value).toBe('');
    expect(field().readOnly).toBe(false);
    fireEvent.click(within(screen.getByTestId('removed-text')).getByRole('button', { name: 'Discard' }));
    expect(screen.queryByTestId('removed-text')).toBeNull();
    expect(box()).not.toBeNull();
  });

  it('closes the removed one’s text in the modal and then shows the new panel', async () => {
    const app = await mountApp();
    await app.records(['r9']);
    const dialog = () => screen.getByRole('dialog');
    fireEvent.click(within(dialog()).getByRole('button', { name: 'Ask' }));
    type('old draft');
    await app.records([]);
    await app.records(['r9']);
    expect(dialog().textContent).toContain('This panel is gone.');
    expect(field().value).toBe('old draft');
    fireEvent.click(within(dialog()).getByRole('button', { name: 'Close' }));
    await act(async () => {});
    expect(dialog().textContent).not.toContain('This panel is gone.');
    fireEvent.click(within(dialog()).getByRole('button', { name: 'Ask' }));
    expect(field().value).toBe('');
    expect(field().readOnly).toBe(false);
  });

  it('moves the focus to the tab when the kept text’s line has it and goes', async () => {
    const app = await mountApp();
    ask();
    type('old draft');
    await removeAndMakeAgain(app);
    const copy = within(screen.getByTestId('removed-text')).getByRole('button', { name: 'Copy text' });
    act(() => copy.focus());
    await panelTab('p2');
    expect(document.activeElement).toBe(screen.getByRole('tab', { name: 'p2' }));
  });

  it('drops what was typed when the user closes it as a persistent panel', async () => {
    const app = await mountApp();
    ask();
    type('my draft');
    fireEvent.click(screen.getByRole('button', { name: 'Close panel p1' }), { detail: 1 });
    const question = screen.queryByRole('alertdialog');
    if (question !== null) fireEvent.click(within(question).getByRole('button', { name: 'Close' }));
    await act(async () => {});
    const list = (open: string[], closed: string[]) => act(() => app.panels.emit({
      kind: 'list', nativeSession: '1' as DecimalU64, hostId: HOST_A, request: null,
      list: {
        space: ALPHA, skipped: [], error: null, panels: open.map((id) => summary(id)),
        closedPanels: closed.map((id) => ({ id, title: id, renderer: 'markdown' as const })),
      },
    }));
    list(['p2', 'p3'], ['p1']);
    list(['p1', 'p2', 'p3'], []);
    await act(async () => {});
    await panelTab('p1');
    expect(box()).toBeNull();
  });
});

describe('a tile whose panel is removed while its box holds text', () => {
  /** The daemon removes `p1`: it leaves the list and the layout. */
  async function removeP1(app: Awaited<ReturnType<typeof mountApp>>, main: LayoutNode | null) {
    act(() => app.panels.emit({
      kind: 'list', nativeSession: '1' as DecimalU64, hostId: HOST_A, request: null,
      list: { space: ALPHA, panels: [summary('p2'), summary('p3')], closedPanels: [], skipped: [], error: null },
    }));
    await act(async () => {});
    await app.layout(main === null ? [REVIEW] : [layoutTab('main', main), REVIEW]);
  }

  it('keeps the text in the tile, over the panel it now shows', async () => {
    const app = await mountApp();
    ask();
    type('Half a sen');
    const box = field();
    await removeP1(app, tile('t1', ['p2']));
    expect(field()).toBe(box);
    expect(box.value).toBe('Half a sen');
    expect(document.activeElement).toBe(box);
    expect(screen.getByTestId('request-thread').textContent).toContain('This panel is gone.');
    expect(screen.queryByRole('dialog')).toBeNull();
    fireEvent.click(screen.getByRole('button', { name: 'Close' }));
    expect(screen.queryByTestId('request-thread')).toBeNull();
  });

  it('keeps it in the modal once no tile is left for it', async () => {
    const app = await mountApp();
    ask();
    type('Half a sen');
    await removeP1(app, null);
    const dialog = screen.getByRole('dialog');
    expect(dialog.textContent).toContain('This panel is gone.');
    expect(within(dialog).getByTestId('thread-text')).toHaveProperty('value', 'Half a sen');
    fireEvent.click(within(dialog).getByRole('button', { name: 'Close' }));
    await act(async () => {});
    expect(screen.queryByRole('dialog')).toBeNull();
  });

  it('keeps nothing when the user closed it', async () => {
    const app = await mountApp({ lifetime: 'scratch' });
    ask();
    type('Half a sen');
    fireEvent.click(screen.getByRole('button', { name: 'Close panel p1' }), { detail: 1 });
    fireEvent.click(within(screen.getByRole('alertdialog')).getByRole('button', { name: 'Close and delete' }));
    await removeP1(app, tile('t1', ['p2']));
    expect(screen.queryByTestId('request-thread')).toBeNull();
    expect(screen.queryByRole('dialog')).toBeNull();
  });
});

describe('kept text beside another panel’s open thread', () => {
  const without = (ids: string[]) => ({
    space: ALPHA, closedPanels: [], skipped: [], error: null, panels: ids.map((id) => summary(id)),
  });
  async function remove(app: Awaited<ReturnType<typeof mountApp>>) {
    act(() => app.panels.emit({
      kind: 'list', nativeSession: '1' as DecimalU64, hostId: HOST_A, request: null, list: without(['p2', 'p3']),
    }));
    await act(async () => {});
    await app.layout([layoutTab('main', tile('t1', ['p2'])), REVIEW]);
  }

  it('is one line above it, and leaves its box, the focus and Ask alone', async () => {
    const app = await mountApp();
    ask();
    type('old draft');
    fireEvent.keyDown(field(), { key: 'Escape' });
    await panelTab('p2');
    ask();
    type('typing');
    const box = field();
    await remove(app);
    expect(field()).toBe(box);
    expect(box.value).toBe('typing');
    expect(box.readOnly).toBe(false);
    expect(document.activeElement).toBe(box);
    expect(screen.getByTestId('removed-text').textContent).toContain('Text for a removed panel');
    ask();
    expect(field()).toBe(box);
    fireEvent.click(within(screen.getByTestId('removed-text')).getByRole('button', { name: 'Discard' }));
    expect(screen.queryByTestId('removed-text')).toBeNull();
    expect(field()).toBe(box);
  });

  it('stays above the line of a panel with requests of its own as its box closes', async () => {
    const app = await mountApp();
    ask();
    type('old draft');
    fireEvent.keyDown(field(), { key: 'Escape' });
    await panelTab('p2');
    ask();
    type('Why?');
    cmdEnter();
    await act(async () => app.panels.threadRequests[0]?.resolve('1' as DecimalU64));
    act(() => app.panels.emit({
      kind: 'thread', nativeSession: '1' as DecimalU64, hostId: HOST_A, space: ALPHA, panel: 'p2', thread: thread(),
    }));
    await remove(app);
    fireEvent.keyDown(field(), { key: 'Escape' });
    expect(screen.getByTestId('removed-text').textContent).toContain('Text for a removed panel');
    expect(screen.getByTestId('thread-summary')).toBeTruthy();
  });

  it('takes the thread’s place only while no box is open there, so Ask stays live', async () => {
    const app = await mountApp();
    ask();
    type('old draft');
    fireEvent.keyDown(field(), { key: 'Escape' });
    await panelTab('p2');
    await remove(app);
    expect(field().value).toBe('old draft');
    ask();
    expect(field().value).toBe('');
    expect(screen.getByTestId('removed-text')).toBeTruthy();
  });

  it('is a line in the modal too', async () => {
    const app = await mountApp();
    ask();
    type('old draft');
    await app.records(['r9']);
    const dialog = screen.getByRole('dialog');
    fireEvent.click(within(dialog).getByRole('button', { name: 'Ask' }));
    const box = within(dialog).getByTestId('thread-text');
    act(() => app.panels.emit({
      kind: 'list', nativeSession: '1' as DecimalU64, hostId: HOST_A, request: null,
      list: { ...without(['p2', 'p3']), panels: [summary('p2'), summary('p3'), { ...summary('r9', 'scratch'), renderer: 'records' }] },
    }));
    await act(async () => {});
    await app.layout([REVIEW]);
    expect(within(dialog).getByTestId('removed-text')).toBeTruthy();
    expect(within(dialog).getByTestId('thread-text')).toBe(box);
    expect(within(dialog).getByRole('heading').textContent).toBe('r9');
  });
});

it('waits above a modal thread whose list is open', async () => {
  const app = await mountApp();
  ask();
  type('old draft');
  await app.records(['r9']);
  await app.push(thread(), 'r9');
  const dialog = screen.getByRole('dialog');
  fireEvent.click(within(dialog).getByRole('button', { name: 'Show requests' }));
  act(() => app.panels.emit({
    kind: 'list', nativeSession: '1' as DecimalU64, hostId: HOST_A, request: null,
    list: {
      space: ALPHA, closedPanels: [], skipped: [], error: null,
      panels: [summary('p2'), summary('p3'), { ...summary('r9', 'scratch'), renderer: 'records' }],
    },
  }));
  await act(async () => {});
  await app.layout([REVIEW]);
  expect(within(dialog).getByRole('heading').textContent).toBe('r9');
  expect(within(dialog).getByTestId('removed-text')).toBeTruthy();
});

it('keeps the text of a panel whose close was refused, when it is removed later', async () => {
  const app = await mountApp({ lifetime: 'scratch' });
  app.panels.closePanel = () => Promise.reject(new Error('no'));
  ask();
  type('old words');
  fireEvent.click(screen.getByRole('button', { name: 'Close panel p1' }), { detail: 1 });
  fireEvent.click(within(screen.getByRole('alertdialog')).getByRole('button', { name: 'Close and delete' }));
  await act(async () => {});
  act(() => app.panels.emit({
    kind: 'list', nativeSession: '1' as DecimalU64, hostId: HOST_A, request: null,
    list: { space: ALPHA, closedPanels: [], skipped: [], error: null, panels: [summary('p2'), summary('p3')] },
  }));
  await act(async () => {});
  expect(field().value).toBe('old words');
});
