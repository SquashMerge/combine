import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { describe, expect, it } from 'vitest';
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
  createdMs: Number(id), updatedMs: Number(id), ...over,
});

const bound = { terminal: 'term-1' as TermId, app: 'codex' };
const thread = (requests: PanelRequest[] = [request('1')]): PanelThread => ({ agent: bound, hold: null, requests });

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
  return { panels, hostsPort, layoutPort, layout, answerWatch, push };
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
    expect(app.panels.threadRequests[0]?.request).toEqual({ space: ALPHA, panel: 'p1', text: 'Why?' });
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
