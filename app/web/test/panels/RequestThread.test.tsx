import { act, cleanup, fireEvent, render, renderHook, screen, within } from '@testing-library/react';
import { useSyncExternalStore } from 'react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { DecimalU64, HostId, TermId } from '../../src/model/ids';
import type { CommentAnchor, DiffAnchor, HoldReason, PanelDraft, PanelRequest, PanelThread, PartAnchor, ItemText, PassageAnchor, ThreadMessage, ThreadPhase, ThreadTerminal, ThreadSpace } from '../../src/model/panelThreads';
import { EMPTY_THREAD_ENTRY } from '../../src/model/panelThreads';
import type { DrawnTexts } from '../../src/model/itemTexts';
import { type DrawnDiagram, type DrawnNote, noteBlockAt } from '../../src/model/passage';
import type { SpaceKey } from '../../src/model/space';
import { AskButton, RequestThread } from '../../src/panels/RequestThread';
import { THREAD_SWEEP_MS, ThreadStore, type ShellThreads, sendHint, usePanelThreads, unsentComments } from '../../src/shell/usePanelThreads';
import { diagram as chart, drawnNote } from '../support/drawnNote';
import { MemoryPanelPort } from '../support/memoryPanelPort';
import { agent as agentIn, host, snapshot, space, terminal as summaryOfTerminal } from '../support/snapshots';

const SPACE: SpaceKey = { hostId: 'host-1' as HostId, path: '/work' };
const T8 = 'hc:t8' as TermId;
const T9 = 'hc:t9' as TermId;
const AGENT = { terminal: T8, app: 'codex' };

type Delivery = Extract<ThreadMessage, { from: 'user' }>['delivery'];
type State = NonNullable<ThreadTerminal['agent']>['state'];

const user = (delivery: Delivery, text = 'Rerun the tests'): ThreadMessage =>
  ({ from: 'user', text, atMs: 1, queuedMs: 1, delivery });
const agent = (kind: 'reply' | 'question' | 'done', text: string, proven = true): ThreadMessage =>
  ({ from: 'agent', text, atMs: 2, kind, by: proven ? AGENT : null });

function request(phase: ThreadPhase, messages: ThreadMessage[], patch: Partial<PanelRequest> = {}): PanelRequest {
  return { id: '1' as DecimalU64, origin: 'user', reached: true, phase, progress: null, messages, createdMs: 1, updatedMs: 2, anchor: null, ...patch };
}

const thread = (requests: PanelRequest[], hold: HoldReason | null = null, bound: PanelThread['agent'] = AGENT): PanelThread =>
  ({ agent: bound, hold, otherApp: null, requests, drafts: [] });

function terminal(id: TermId, state: State, idleSinceMs?: number): ThreadTerminal {
  return {
    id,
    state: 'running',
    agent: { state, word: null, kind: null, progress: null, msg: null, app: null, turn: '1' as DecimalU64 },
    ...(idleSinceMs === undefined ? {} : { idleSinceMs }),
  };
}

/** The thread of `p`, or of the text left of it, as a tile draws it. */
function Drawn(props: Omit<Parameters<typeof RequestThread>[0], 'space' | 'panel'>) {
  const { store } = props.threads as ShellThreads;
  const name = useSyncExternalStore(store.subscribe, () => store.goneHomeless(SPACE, new Set()) ?? 'p');
  return <RequestThread {...props} space={SPACE} panel={name} />;
}

function mount({ offline = null, asks = false }: { offline?: string | null; asks?: boolean } = {}) {
  const port = new MemoryPanelPort();
  const store = new ThreadStore(port);
  const offered: ThreadSpace = {
    terminals: [terminal(T8, 'working'), terminal(T9, 'working')],
    agents: [{ id: T8, name: 'codex' }, { id: T9, name: 'claude' }],
    session: { connectionNumber: '1' as DecimalU64, instance: 'core-a' },
    instance: 'core-a',
    lastAgent: T9,
  };
  const threads: ShellThreads = { store, space: () => offered };
  const tree = (why: string | null) => (
    <div className="tile">
      {!asks && <AskButton threads={threads} space={SPACE} panel="p" />}
      <Drawn threads={threads} title="Flow" sendHint={sendHint()} offline={why} asks={asks} />
    </div>
  );
  const view = render(tree(offline));
  const redraw = (why: string | null = offline) => view.rerender(tree(why));
  /** The host pushes the panel's thread. */
  const push = (next: PanelThread | null) =>
    act(() => store.receive({ kind: 'thread', hostId: 'host-1', nativeSession: '1' as DecimalU64, space: '/work', panel: 'p', thread: next }));
  return { port, store, offered, push, redraw };
}

const summary = () => screen.getByTestId('thread-summary');
const box = () => screen.queryByTestId('thread-text') as HTMLTextAreaElement | null;
const field = () => screen.getByTestId('thread-text') as HTMLTextAreaElement;
const selects = () => screen.queryAllByTestId('thread-agent') as HTMLSelectElement[];
const select = () => screen.getByTestId('thread-agent') as HTMLSelectElement;
const chosen = () => select().selectedOptions[0]?.textContent;
const sendButton = () => screen.getByTestId('thread-send');
const off = (element: Element) => element.getAttribute('aria-disabled') === 'true';
const ask = () => fireEvent.click(screen.getByRole('button', { name: /^(Ask about this panel|Ask)$/ }));
const show = () => fireEvent.click(screen.getByRole('button', { name: 'Show requests' }));
const type = (text: string) => fireEvent.change(field(), { target: { value: text } });
const cmdEnter = (over: object = {}) => fireEvent.keyDown(field(), { key: 'Enter', metaKey: true, ...over });
const row = () => screen.getByTestId('thread-request');
const rowButtons = () => within(row()).queryAllByRole('button').map((button) => button.textContent);

afterEach(() => {
  cleanup();
  vi.useRealTimers();
});

describe('what a request says', () => {
  const sent = [user('sent')];
  const queued = [user('queued')];
  const working = { progress: 'Reading the log' };
  const cases: [string, PanelThread, State | 'gone', string, string | null, string[]][] = [
    ['done', thread([request('done', [user('sent'), agent('done', 'Reran.')])]), 'working', 'Done', 'Reran.', []],
    ['failed, never sent', thread([request('error', queued, { reached: false })]), 'working', "Couldn't do it", 'Not sent', []],
    ['closed', thread([request('closed', sent)]), 'working', 'Closed', 'Rerun the tests', []],
    ['done over unsure', thread([request('done', [user('unsure'), agent('done', 'Reran.')])]), 'working', 'Done', 'Reran.', []],
    ['a question', thread([request('waiting', [user('sent'), agent('question', 'Which?')])]), 'working', 'codex asks', 'Which?', ['Drop request', 'Answer']],
    ['an unproven question', thread([request('waiting', [user('sent'), agent('question', 'Which?', false)])]), 'working', 'The agent asks', 'Which?', ['Drop request', 'Answer']],
    ['a question over unsure', thread([request('waiting', [user('sent'), agent('question', 'Which?'), user('unsure')])]), 'working', 'codex asks', 'Which?', ['Drop request', 'Answer']],
    ['no agent', thread([request('open', queued)], 'no_agent', null), 'working', 'Choose an agent', null, ['Drop request', 'Send']],
    ['panel unavailable', thread([request('open', queued)], 'panel_unavailable'), 'working', 'Waiting to send', "Combine can't read this panel now", ['Drop request']],
    ['blocked', thread([request('open', queued)], 'blocked'), 'working', 'Waiting to send', 'codex is waiting for an answer in its terminal', ['Drop request']],
    ['not saved', thread([request('open', queued)], 'not_saved'), 'working', 'Waiting to send', "Combine can't save this request. It keeps trying.", ['Drop request']],
    ['busy', thread([request('open', queued)], 'busy'), 'working', 'Sending…', null, []],
    ['queued', thread([request('open', queued)]), 'working', 'Sending…', null, []],
    ['gone', thread([request('open', queued)], 'gone'), 'working', 'Not sent', "The agent's terminal is gone. Choose another agent.", ['Drop request', 'Send']],
    ['other program', thread([request('open', queued)], 'other_program'), 'working', 'Not sent', 'Another program runs in that terminal now', ['Drop request', 'Send']],
    ['old', thread([request('open', queued)], 'old'), 'working', 'Not sent', 'Written over a day ago', ['Drop request', 'Send to codex']],
    ['sending', thread([request('open', [user('sending')])]), 'working', 'Sending…', null, []],
    ['unsure', thread([request('open', [user('unsure')])]), 'working', 'May not have arrived', "Check the agent's terminal first: it may have been typed", ['Drop request', 'Send again']],
    ['terminal gone, sent', thread([request('open', sent)]), 'gone', 'The agent is gone', null, ['Drop request', 'Send again']],
    ['terminal gone, working', thread([request('working', sent, working)]), 'gone', 'The agent is gone', null, ['Drop request', 'Send again']],
    ['sent', thread([request('open', sent)]), 'working', 'Sent to codex', null, ['Drop request']],
    ['working', thread([request('working', sent, working)]), 'working', 'Working', 'Reading the log', ['Drop request']],
    ['blocked, sent', thread([request('open', sent)]), 'blocked', 'Sent to codex', 'codex is waiting in its terminal', ['Drop request']],
    ['blocked, working', thread([request('working', sent, working)]), 'blocked', 'Working', 'codex is waiting in its terminal', ['Drop request']],
    ['error, sent', thread([request('open', sent)]), 'error', 'Sent to codex', 'codex reports an error in its terminal', ['Drop request', 'Send again']],
    ['error, working', thread([request('working', sent, working)]), 'error', 'Working', 'codex reports an error in its terminal', ['Drop request', 'Send again']],
    ['unknown, sent', thread([request('open', sent)]), 'unknown', 'Sent to codex', "codex's status is unknown: look at its terminal", ['Drop request', 'Send again']],
    ['unknown, working', thread([request('working', sent, working)]), 'unknown', 'Working', "codex's status is unknown: look at its terminal", ['Drop request', 'Send again']],
  ];

  it.each(cases)('%s', (_name, pushed, state, label, note, buttons) => {
    const app = mount();
    app.offered.terminals = state === 'gone' ? [] : [terminal(T8, state)];
    app.push(pushed);
    expect(summary().querySelector('strong')?.textContent).toBe(label);
    expect(summary().querySelector('.request-note')?.textContent ?? null).toBe(note);
    expect(summary().querySelector('.request-spinner') !== null).toBe(label === 'Working');
    show();
    // The open list says the rest, so the line above keeps only the state.
    expect(summary().textContent).toBe(label);
    expect(row().querySelector('strong')?.textContent).toBe(label);
    expect(rowButtons()).toEqual(buttons);
  });

  it('is Working until the agent has been idle for 30 s, then has no answer yet', () => {
    vi.useFakeTimers({ now: 1_000_000 });
    const app = mount();
    // Idle for long before the request: the 30 s count from the last thing heard about it.
    app.offered.terminals = [terminal(T8, 'idle', 0)];
    app.push(thread([request('working', [user('sent')], { progress: 'Reading the log' })]));
    act(() => vi.advanceTimersByTime(29_999));
    expect(summary().textContent).toBe('WorkingReading the log');
    act(() => vi.advanceTimersByTime(1));
    expect(summary().querySelector('strong')?.textContent).toBe('No answer yet');
    // The same thread pushed again is not news.
    app.push(thread([request('working', [user('sent')], { progress: 'Reading the log' })]));
    expect(summary().querySelector('strong')?.textContent).toBe('No answer yet');
  });

  it('keeps the label and turns everything off offline', () => {
    const app = mount({ offline: 'Host disconnected' });
    app.push(thread([request('open', [user('unsure')])]));
    expect(summary().textContent).toBe('May not have arrivedHost disconnected');
    show();
    const buttons = within(row()).getAllByRole('button');
    expect(buttons.every(off)).toBe(true);
    for (const button of buttons) fireEvent.click(button);
    expect(app.port.threadActions).toHaveLength(0);
    // The text can still be written, so that nothing typed is lost.
    ask();
    type('Again?');
    expect(off(sendButton())).toBe(true);
    cmdEnter();
    expect(app.port.threadRequests).toHaveLength(0);
  });

  it('speaks for the most urgent request and counts the rest', () => {
    const app = mount();
    const of = (id: string, phase: ThreadPhase, messages: ThreadMessage[]) =>
      request(phase, messages, { id: id as DecimalU64, createdMs: Number(id), updatedMs: Number(id) });
    app.push(thread([
      of('1', 'waiting', [user('sent'), agent('question', 'Which?')]),
      of('2', 'open', [user('unsure')]),
      of('3', 'working', [user('sent')]),
    ]));
    expect(summary().textContent).toBe('codex asksWhich?+2 more');
    app.push(thread([of('2', 'open', [user('unsure')]), of('3', 'working', [user('sent')])]));
    expect(summary().querySelector('strong')?.textContent).toBe('May not have arrived');
    app.push(thread([of('1', 'done', [user('sent'), agent('done', 'First.')]), of('2', 'done', [user('sent'), agent('done', 'Second.')])]));
    expect(summary().textContent).toBe('DoneSecond.');
    // A push never opens the list or the box.
    expect(screen.queryByTestId('thread-request')).toBeNull();
    expect(box()).toBeNull();
  });

  it('lists a waiting question before newer requests, and Ask starts a new request below the list', () => {
    const app = mount();
    const of = (id: string, phase: ThreadPhase, messages: ThreadMessage[]) =>
      request(phase, messages, { id: id as DecimalU64, createdMs: Number(id), updatedMs: Number(id) });
    app.push(thread([
      of('1', 'waiting', [user('sent'), agent('question', 'Which?')]),
      of('2', 'open', [user('sent', 'Second')]),
      of('3', 'working', [user('sent', 'Third')]),
    ]));
    show();
    const rows = () => screen.getAllByTestId('thread-request').map((item) => item.querySelector('strong')?.textContent);
    expect(rows()).toEqual(['codex asks', 'Working', 'Sent to codex']);
    expect(box()).toBeNull();
    ask();
    expect(screen.getByText('New request')).toBeTruthy();
    expect(field().getAttribute('aria-label')).toBe('Request about Flow');
    const list = screen.getByRole('list', { name: 'Requests' });
    expect(list.compareDocumentPosition(field()) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    fireEvent.click(within(screen.getAllByTestId('thread-request')[0]!).getByRole('button', { name: 'Answer' }));
    expect(screen.getByText('Your answer to: Which?')).toBeTruthy();
  });

  it.each([
    ['has gone', thread([request('open', [user('unsure')])])],
    ['was never picked', thread([request('open', [user('unsure')])], null, null)],
  ])('leaves Send again off until an agent is chosen when the one it went to %s', async (_name, pushed) => {
    const app = mount();
    app.offered.terminals = [terminal(T9, 'working')];
    app.offered.agents = [{ id: T9, name: 'claude' }];
    app.push(pushed);
    show();
    expect(chosen()).toBe('Choose an agent');
    const again = within(row()).getByRole('button', { name: 'Send again' });
    expect(off(again)).toBe(true);
    fireEvent.click(again);
    expect(app.port.threadActions).toHaveLength(0);
    fireEvent.change(select(), { target: { value: T9 } });
    fireEvent.click(again);
    expect(app.port.threadActions[0]?.action).toEqual({ type: 'send', requests: ['1'], terminal: T9 });
  });

  it('draws what an agent wrote as typed', () => {
    const app = mount();
    const text = '<img src=x onerror=alert(1)> **bold** [link](http://x)\nsecond line';
    app.push(thread([request('open', [user('sent'), agent('reply', text)])]));
    show();
    const message = row().querySelector('[data-author="agent"]') as HTMLElement;
    expect(message.textContent).toBe(`codex${text}`);
    expect(message.querySelector('img, a, strong')).toBeNull();
  });

  it('drops a thread that a new watch doesn’t push again, and never one it does', () => {
    vi.useFakeTimers();
    const app = mount();
    const watched = () => act(() => app.store.receive({
      kind: 'list', hostId: 'host-1', nativeSession: '1' as DecimalU64, request: '4' as DecimalU64,
      list: { space: '/work', panels: [], closedPanels: [], skipped: [], error: null },
    }));
    const stored = thread([request('open', [user('sent')])]);
    app.push(stored);
    watched();
    app.push(stored);
    act(() => vi.advanceTimersByTime(THREAD_SWEEP_MS));
    expect(screen.queryByTestId('request-thread')).not.toBeNull();
    watched();
    act(() => vi.advanceTimersByTime(THREAD_SWEEP_MS - 1));
    expect(screen.queryByTestId('request-thread')).not.toBeNull();
    act(() => vi.advanceTimersByTime(1));
    expect(screen.queryByTestId('request-thread')).toBeNull();
    // A host lost in between leaves what was last heard, to be drawn offline.
    app.push(stored);
    watched();
    act(() => app.store.receive({ kind: 'disconnected', hostId: 'host-1', nativeSession: '1' as DecimalU64 }));
    act(() => vi.advanceTimersByTime(THREAD_SWEEP_MS));
    expect(screen.queryByTestId('request-thread')).not.toBeNull();
  });

  it('keeps an earlier thread off the screen until there is something to show', () => {
    const app = mount();
    expect(screen.queryByTestId('request-thread')).toBeNull();
    app.push(thread([request('open', [user('sent')])]));
    expect(screen.getByRole('region', { name: 'Requests on Flow' })).toBeTruthy();
    app.push(null);
    expect(screen.queryByTestId('request-thread')).toBeNull();
  });
});

describe('the box', () => {
  it('takes the focus on Ask, and gives it back on Escape, but not during composition', () => {
    const app = mount();
    const button = screen.getByRole('button', { name: 'Ask about this panel' });
    ask();
    expect(document.activeElement).toBe(field());
    expect(button.getAttribute('aria-expanded')).toBe('true');
    type('Half a');
    fireEvent.keyDown(field(), { key: 'Escape', isComposing: true });
    expect(box()).not.toBeNull();
    const beyond = vi.fn();
    window.addEventListener('keydown', beyond);
    fireEvent.keyDown(field(), { key: 'Escape' });
    window.removeEventListener('keydown', beyond);
    expect(box()).toBeNull();
    expect(beyond).not.toHaveBeenCalled();
    expect(document.activeElement).toBe(button);
    ask();
    expect(field().value).toBe('Half a');
    // A push redraws the box and takes no focus.
    act(() => button.focus());
    app.push(thread([request('open', [user('sent')])]));
    expect(document.activeElement).toBe(button);
  });

  it('starts at the bound agent, else the last-focused one, else no agent', () => {
    const bound = mount();
    bound.push(thread([], null, AGENT));
    ask();
    expect(chosen()).toBe('codex');
    cleanup();
    mount();
    ask();
    expect(chosen()).toBe('claude');
    cleanup();
    const none = mount();
    none.offered.agents = [];
    none.offered.lastAgent = null;
    ask();
    expect(chosen()).toBe('No agent yet');
  });

  it.each<[string, PanelThread['agent']]>([
    ['No agent yet', null],
    ['codex (gone)', AGENT],
  ])('with %s selected sends no terminal', (label, bound) => {
    const app = mount();
    app.offered.agents = [];
    app.offered.lastAgent = null;
    if (bound !== null) app.push(thread([], null, bound));
    ask();
    expect(chosen()).toBe(label);
    type('Why?');
    expect(screen.getByText('The request waits until an agent is chosen.')).toBeTruthy();
    expect(off(sendButton())).toBe(false);
    cmdEnter();
    expect(app.port.threadRequests[0]?.request).toEqual({ space: '/work', panel: 'p', text: 'Why?', key: expect.any(String) });
  });

  it.each([
    ['leaves the space', (offered: ThreadSpace) => { offered.agents = [{ id: T8, name: 'codex' }]; }],
    ['belongs to another backend instance', (offered: ThreadSpace) => { offered.instance = 'core-b'; }],
  ])('goes to Choose an agent when the chosen one %s, and keeps the draft', (_name, change) => {
    const app = mount();
    ask();
    type('Why?');
    change(app.offered);
    app.redraw();
    expect(chosen()).toBe('Choose an agent');
    expect(off(sendButton())).toBe(true);
    cmdEnter();
    expect(app.port.threadRequests).toHaveLength(0);
    expect(field().value).toBe('Why?');
    fireEvent.change(select(), { target: { value: T8 } });
    expect(off(sendButton())).toBe(false);
  });

  it('says how many waiting requests go along when it names an agent', () => {
    const app = mount();
    const waiting = (id: string) => request('open', [user('queued')], { id: id as DecimalU64 });
    app.push(thread([waiting('1'), waiting('2')], 'gone'));
    ask();
    fireEvent.change(select(), { target: { value: T8 } });
    expect(screen.getByText('Also sends 2 waiting requests')).toBeTruthy();
    fireEvent.change(select(), { target: { value: T9 } });
    expect(screen.getByText('Also sends 2 waiting requests')).toBeTruthy();
    app.offered.agents = [];
    app.redraw();
    fireEvent.change(select(), { target: { value: '' } });
    expect(screen.queryByText(/Also sends/)).toBeNull();
  });

  it.each([
    ['a held row', 'gone' as const, request('open', [user('queued')]), 'Send'],
    ['Send again', null, request('open', [user('unsure')]), 'Send again'],
  ])('says on %s how many other waiting requests go along', (_name, hold, first, label) => {
    const app = mount();
    const waiting = (id: string) => request('open', [user('queued')], { id: id as DecimalU64 });
    const also = () => within(rowOf(first.id)).queryByText(/Also sends/)?.textContent ?? null;
    const button = () => within(rowOf(first.id)).getByRole('button', { name: label });
    const rowOf = (id: DecimalU64) => document.querySelector(`[data-request="${id}"]`) as HTMLElement;
    app.push(thread([first], hold));
    show();
    if (hold !== null) fireEvent.change(select(), { target: { value: T9 } });
    expect(also()).toBeNull();
    expect(button().getAttribute('aria-describedby')).toBeNull();
    app.push(thread([first, waiting('2')], hold));
    expect(also()).toBe('Also sends 1 waiting request');
    app.push(thread([first, waiting('2'), waiting('3')], hold));
    expect(also()).toBe('Also sends 2 waiting requests');
    const described = button().getAttribute('aria-describedby')!;
    expect(document.getElementById(described)?.textContent).toBe('Also sends 2 waiting requests');
  });

  it('says nothing about others on a row that has no agent picked', () => {
    const app = mount();
    app.offered.lastAgent = null;
    const waiting = (id: string) => request('open', [user('queued')], { id: id as DecimalU64 });
    app.push(thread([waiting('1'), waiting('2')], 'no_agent', null));
    show();
    expect(screen.queryByText(/Also sends/)).toBeNull();
  });

  it('sends once while a send is out, with the text read-only and the buttons off', async () => {
    const app = mount();
    app.push(thread([request('open', [user('unsure')])]));
    ask();
    show();
    type('Why?');
    cmdEnter({ repeat: true });
    expect(app.port.threadRequests).toHaveLength(0);
    cmdEnter({ isComposing: true });
    expect(app.port.threadRequests).toHaveLength(0);
    cmdEnter();
    cmdEnter();
    fireEvent.click(sendButton());
    for (const button of within(row()).getAllByRole('button')) fireEvent.click(button);
    expect(app.port.threadRequests).toHaveLength(1);
    expect(app.port.threadActions).toHaveLength(0);
    expect(app.port.threadRequests[0]).toMatchObject({
      request: { space: '/work', panel: 'p', text: 'Why?', terminal: T8 },
      expected: { connectionNumber: '1', instance: 'core-a' },
    });
    expect(field().readOnly).toBe(true);
    expect(off(sendButton())).toBe(true);
    expect(within(row()).getAllByRole('button').every(off)).toBe(true);
    await act(async () => app.port.threadRequests[0]?.resolve('2' as DecimalU64));
    expect(field().readOnly).toBe(false);
    expect(field().value).toBe('');
    expect(within(row()).getAllByRole('button').some(off)).toBe(false);
  });

  it('keeps the draft and says why when the host refuses', async () => {
    const app = mount();
    ask();
    type('Why?');
    fireEvent.click(sendButton());
    await act(async () => app.port.threadRequests[0]?.reject(new Error('That panel is closed.')));
    expect(screen.getByRole('alert').textContent).toBe('That panel is closed.');
    expect(field().value).toBe('Why?');
    type('Why now?');
    expect(screen.queryByRole('alert')).toBeNull();
  });

  it('answers a question, and says when it was answered elsewhere', () => {
    const app = mount();
    const asked = request('waiting', [user('sent'), agent('question', 'Which?')], { id: '7' as DecimalU64 });
    app.push(thread([asked]));
    show();
    fireEvent.click(within(row()).getByRole('button', { name: 'Answer' }));
    expect(document.activeElement).toBe(field());
    expect(field().getAttribute('aria-label')).toBe('Answer about Flow');
    type('All');
    cmdEnter();
    expect(app.port.threadRequests[0]?.request).toMatchObject({ replyTo: '7', text: 'All', terminal: T8 });
    cleanup();
    const other = mount();
    other.push(thread([asked]));
    show();
    fireEvent.click(within(row()).getByRole('button', { name: 'Answer' }));
    type('All');
    other.push(thread([request('working', [user('sent'), agent('question', 'Which?'), user('sent', 'Some')], { id: '7' as DecimalU64 })]));
    expect(screen.getByText('That question was already answered.')).toBeTruthy();
    expect(off(sendButton())).toBe(true);
    expect(field().value).toBe('All');
    // Ask writes a new request, and leaves the answer's text for that question.
    ask();
    expect(field().value).toBe('');
  });

  it('turns Send off over 8192 bytes and for blank text', () => {
    mount();
    ask();
    type('  \n ');
    expect(off(sendButton())).toBe(true);
    type('é'.repeat(4096));
    expect(off(sendButton())).toBe(false);
    type(`${'é'.repeat(4096)}.`);
    expect(off(sendButton())).toBe(true);
    expect(screen.getByText('Too long: at most 8192 bytes.')).toBeTruthy();
  });

  it('sends the row’s action to the agent the row names', async () => {
    const app = mount();
    const actions = () => app.port.threadActions.map((sent) => sent.action);
    const press = async (name: string) => {
      fireEvent.click(within(row()).getByRole('button', { name }));
      await act(async () => app.port.threadActions.at(-1)?.resolve());
    };
    app.push(thread([request('open', [user('queued')])], 'old'));
    show();
    await press('Send to codex');
    app.push(thread([request('open', [user('unsure')])]));
    await press('Send again');
    await press('Drop request');
    // With no agent the row has its own select, and sends nothing until one is picked.
    app.offered.lastAgent = null;
    app.push(thread([request('open', [user('queued')])], 'no_agent', null));
    expect(selects()).toHaveLength(1);
    expect(chosen()).toBe('Choose an agent');
    fireEvent.click(within(row()).getByRole('button', { name: 'Send' }));
    expect(actions()).toHaveLength(3);
    fireEvent.change(select(), { target: { value: T9 } });
    await press('Send');
    expect(actions()).toEqual([
      { type: 'send', requests: [], terminal: T8 },
      { type: 'send', requests: ['1'], terminal: T8 },
      { type: 'close', id: '1' },
      { type: 'send', requests: [], terminal: T9 },
    ]);
  });
});

const of = (id: string, phase: ThreadPhase, messages: ThreadMessage[], patch: Partial<PanelRequest> = {}) =>
  request(phase, messages, { id: id as DecimalU64, createdMs: Number(id), updatedMs: Number(id), ...patch });
const rows = () => screen.getAllByTestId('thread-request');
const rowTexts = () => rows().map((item) => item.querySelector('[data-author="user"]')?.textContent);
const inRow = (at: number, name: string) => within(rows()[at]!).getByRole('button', { name }) as HTMLElement;
const listedPanels = (app: ReturnType<typeof mount>, ids: string[]) => act(() => app.store.receive({
  kind: 'list', hostId: 'host-1', nativeSession: '1' as DecimalU64, request: null,
  list: {
    space: '/work', closedPanels: [], skipped: [], error: null,
    panels: ids.map((id) => ({
      id, title: id, renderer: 'markdown' as const, revision: '1' as DecimalU64, state: 'validated' as const,
      error: null, createdBy: null, lifetime: 'persistent' as const,
    })),
  },
}));

describe('an open list', () => {
  it('keeps its rows where they are, with new ones at the end', () => {
    const app = mount();
    const first = of('1', 'open', [user('sent', 'one')]);
    const second = of('2', 'open', [user('sent', 'two')]);
    app.push(thread([first, second]));
    show();
    expect(rowTexts()).toEqual(['Youtwo', 'Youone']);
    const asked = of('1', 'waiting', [user('sent', 'one'), agent('question', 'Which?')]);
    app.push(thread([asked, second, of('3', 'open', [user('sent', 'three')])]));
    expect(rowTexts()).toEqual(['Youtwo', 'Youone', 'Youthree']);
    // Opened again, the question comes first.
    fireEvent.click(screen.getByRole('button', { name: 'Hide requests' }));
    show();
    expect(rowTexts()).toEqual(['Youone', 'Youthree', 'Youtwo']);
  });

  it('leaves the box and its error outside what scrolls, and quotes the question', async () => {
    const app = mount();
    app.push(thread([of('1', 'waiting', [user('sent'), agent('question', 'Which of them?')])]));
    show();
    fireEvent.click(inRow(0, 'Answer'));
    type('All');
    cmdEnter();
    await act(async () => app.port.threadRequests[0]?.reject(new Error('Refused.')));
    const list = screen.getByRole('list', { name: 'Requests' });
    expect(list.contains(field())).toBe(false);
    expect(list.contains(screen.getByRole('alert'))).toBe(false);
    expect(screen.getByText('Your answer to: Which of them?').className).toContain('request-heading');
  });

  it('announces the state alone, and keeps the count of the others', () => {
    const app = mount();
    app.push(thread([of('1', 'waiting', [user('sent'), agent('question', 'Secret?')]), of('2', 'open', [user('sent')])]));
    const announced = () => screen.getByRole('status').textContent;
    expect(announced()).toBe('codex asks');
    expect(summary().textContent).toBe('codex asksSecret?+1 more');
    show();
    expect(announced()).toBe('codex asks');
    expect(summary().textContent).toBe('codex asks+1 more');
  });
});

describe('what is typed and picked', () => {
  it('keeps one draft for a new request and one for each question', () => {
    const app = mount();
    const question = (id: string) => of(id, 'waiting', [user('sent'), agent('question', `Q${id}`)]);
    app.push(thread([question('1'), question('2')]));
    ask();
    type('new');
    show();
    fireEvent.click(inRow(0, 'Answer'));
    expect(field().value).toBe('');
    type('to two');
    fireEvent.click(inRow(1, 'Answer'));
    expect(field().value).toBe('');
    fireEvent.click(inRow(0, 'Answer'));
    expect(field().value).toBe('to two');
    ask();
    expect(field().value).toBe('new');
  });

  it('closes the box once an answer is sent, keeping the new request’s draft', async () => {
    const app = mount();
    app.push(thread([of('1', 'waiting', [user('sent'), agent('question', 'Which?')])]));
    ask();
    type('later');
    show();
    fireEvent.click(inRow(0, 'Answer'));
    type('All');
    cmdEnter();
    await act(async () => app.port.threadRequests[0]?.resolve('1' as DecimalU64));
    expect(box()).toBeNull();
    expect(document.activeElement).toBe(screen.getByRole('button', { name: 'Ask about this panel' }));
    ask();
    expect(field().value).toBe('later');
  });

  it.each([
    ['closed', () => fireEvent.keyDown(field(), { key: 'Escape' })],
    ['turned to a new request', () => ask()],
  ])('keeps a typed answer while the box is %s and the agent moves on', (_name, leave) => {
    const app = mount();
    const asks = of('1', 'waiting', [user('sent'), agent('question', 'Which?')]);
    app.push(thread([asks]));
    ask();
    show();
    fireEvent.click(inRow(0, 'Answer'));
    type('half an answer');
    leave();
    app.push(thread([of('1', 'working', [user('sent'), agent('reply', 'Looking.')])]));
    app.push(thread([asks]));
    fireEvent.click(inRow(0, 'Answer'));
    expect(field().value).toBe('half an answer');
  });

  it.each([
    ['taken', (app: ReturnType<typeof mount>) => app.port.threadRequests[0]?.resolve('1' as DecimalU64)],
    ['refused', (app: ReturnType<typeof mount>) => app.port.threadRequests[0]?.reject(new Error('gone'))],
  ])('leaves a remade panel’s send alone when the removed one’s is %s', async (_name, settle) => {
    const app = mount();
    const send = (text: string) => act(() => {
      app.store.open(SPACE, 'p', { terminal: T8, seen: null, instance: 'core-a' });
      app.store.setDraft(SPACE, 'p', text);
      void app.store.send(SPACE, 'p', T8, app.offered.session!);
    });
    listedPanels(app, ['p']);
    send('old words');
    listedPanels(app, []);
    listedPanels(app, ['p']);
    send('new words');
    await act(async () => settle(app));
    expect(app.store.entry(SPACE, 'p')).toMatchObject({ out: true, error: null, drafts: { '': 'new words' } });
    await act(async () => app.port.threadRequests[1]?.resolve('2' as DecimalU64));
    expect(app.store.entry(SPACE, 'p')).toMatchObject({ out: false, drafts: {} });
  });

  it.each([
    ['taken', (app: ReturnType<typeof mount>) => app.port.threadRequests[0]?.resolve('1' as DecimalU64)],
    ['refused', (app: ReturnType<typeof mount>) => app.port.threadRequests[0]?.reject(new Error('gone'))],
  ])('writes nothing for a removed panel when its send is %s', async (_name, settle) => {
    const app = mount();
    listedPanels(app, ['p']);
    act(() => {
      app.store.open(SPACE, 'p', { terminal: T8, seen: null, instance: 'core-a' });
      app.store.setDraft(SPACE, 'p', 'old words');
      void app.store.send(SPACE, 'p', T8, app.offered.session!);
    });
    listedPanels(app, []);
    await act(async () => settle(app));
    expect(app.store.entry(SPACE, 'p')).toBe(EMPTY_THREAD_ENTRY);
  });

  it('lets go of an entry that says no more than none', () => {
    const app = mount();
    app.push(thread([of('1', 'open', [user('sent')])]));
    expect(app.store.entry(SPACE, 'p')).not.toBe(EMPTY_THREAD_ENTRY);
    app.push(null);
    expect(app.store.entry(SPACE, 'p')).toBe(EMPTY_THREAD_ENTRY);
  });

  it('drops a row’s default once another program runs in the bound terminal', () => {
    const app = mount();
    app.offered.agents = [{ id: T9, name: 'claude' }];
    const held = thread([of('1', 'open', [user('queued')])], 'gone');
    app.push(held);
    show();
    expect(chosen()).toBe('claude');
    app.push({ ...held, otherApp: 'claude-code' });
    expect(chosen()).toBe('Choose an agent');
    expect(off(inRow(0, 'Send'))).toBe(true);
  });

  it('gives each row its own agent, apart from the box', () => {
    const app = mount();
    const held = (id: string) => of(id, 'open', [user('queued')]);
    app.push(thread([held('1'), held('2')], 'gone'));
    app.offered.agents = [{ id: T9, name: 'claude' }, { id: T8, name: 'codex' }];
    show();
    ask();
    const picks = () => screen.getAllByTestId('thread-agent') as HTMLSelectElement[];
    // Two rows, then the box: each starts at the bound agent.
    expect(picks().map((pick) => pick.value)).toEqual([T8, T8, T8]);
    fireEvent.change(picks()[0]!, { target: { value: T9 } });
    expect(picks().map((pick) => pick.value)).toEqual([T9, T8, T8]);
    fireEvent.change(picks()[2]!, { target: { value: T9 } });
    expect(picks().map((pick) => pick.value)).toEqual([T9, T8, T9]);
    fireEvent.click(inRow(1, 'Send'));
    expect(app.port.threadActions[0]?.action).toEqual({ type: 'send', requests: [], terminal: T8 });
  });

  it('preselects nothing where another program runs, and nothing for Send again', () => {
    const app = mount();
    app.push(thread([of('1', 'open', [user('queued')])], 'other_program'));
    show();
    expect(chosen()).toBe('Choose an agent');
    expect(off(inRow(0, 'Send'))).toBe(true);
    cleanup();
    const again = mount();
    again.offered.terminals = [terminal(T9, 'working')];
    again.offered.agents = [{ id: T9, name: 'claude' }];
    again.push(thread([of('1', 'open', [user('unsure')])]));
    ask();
    fireEvent.change(screen.getByTestId('thread-agent'), { target: { value: T9 } });
    show();
    expect((screen.getAllByTestId('thread-agent')[0] as HTMLSelectElement).selectedOptions[0]?.textContent)
      .toBe('Choose an agent');
    expect(off(inRow(0, 'Send again'))).toBe(true);
  });

  it('takes keyCode 229 for composition, for Escape and Cmd+Enter', () => {
    const app = mount();
    ask();
    type('Why?');
    fireEvent.keyDown(field(), { key: 'Escape', keyCode: 229 });
    expect(box()).not.toBeNull();
    cmdEnter({ keyCode: 229 });
    expect(app.port.threadRequests).toHaveLength(0);
  });

  it('forgets a removed panel with nothing typed, so another under its ID starts empty', () => {
    const app = mount();
    listedPanels(app, ['p']);
    app.push(thread([of('1', 'open', [user('sent')])]));
    ask();
    app.push(null);
    listedPanels(app, []);
    listedPanels(app, ['p']);
    expect(screen.queryByTestId('request-thread')).toBeNull();
    ask();
    expect(field().value).toBe('');
  });

  it.each([
    ['MacIntel', '\u2318\u21a9 sends'],
    ['Linux x86_64', 'Ctrl+Enter sends'],
  ])('says beside Send which keys send on %s', (name, hint) => {
    const platform = vi.spyOn(navigator, 'platform', 'get').mockReturnValue(name);
    mount();
    ask();
    expect(sendButton().nextElementSibling?.textContent).toBe(hint);
    platform.mockRestore();
  });
});

describe('a removed panel in a tile', () => {
  it.each([
    ['open', () => undefined],
    ['closed', () => fireEvent.keyDown(field(), { key: 'Escape' })],
  ])('keeps the text of the %s box, to copy or close', (_name, leave) => {
    const app = mount();
    listedPanels(app, ['p']);
    app.push(thread([of('1', 'open', [user('sent')])]));
    ask();
    type('old words');
    leave();
    listedPanels(app, []);
    expect(screen.getByRole('status').textContent).toBe('This panel is gone.');
    expect(field().value).toBe('old words');
    expect(field().readOnly).toBe(true);
    expect(screen.queryByTestId('thread-send')).toBeNull();
    expect(screen.getByRole('button', { name: 'Copy text' })).toBeTruthy();
    fireEvent.click(screen.getByRole('button', { name: 'Close' }));
    expect(screen.queryByTestId('request-thread')).toBeNull();
    ask();
    expect(field().value).toBe('');
  });

  it('keeps nothing of a panel the user closed', () => {
    const app = mount();
    listedPanels(app, ['p']);
    ask();
    type('old words');
    act(() => app.store.dismiss(SPACE, 'p'));
    listedPanels(app, []);
    expect(screen.queryByTestId('request-thread')).toBeNull();
  });
});

describe('row buttons', () => {
  const held = () => {
    const app = mount();
    app.push(thread([
      of('1', 'open', [user('queued', 'held')]),
      of('2', 'open', [user('sent', 'two')]),
      of('3', 'open', [user('sent', 'three')]),
    ], 'old'));
    show();
    return app;
  };

  it('moves a drop to the next Drop only, never to a button that sends', () => {
    held();
    // Newest first: three, two, then the held one, whose first button sends.
    const button = inRow(1, 'Drop request');
    button.focus();
    fireEvent.click(button);
    expect(document.activeElement).toBe(inRow(2, 'Drop request'));
  });

  it('leaves a sent row for the bubble, not for another row’s Drop', () => {
    const app = mount();
    app.push(thread([of('1', 'open', [user('sent', 'one')]), of('2', 'open', [user('queued')])], 'old'));
    show();
    const send = inRow(0, 'Send to codex');
    send.focus();
    fireEvent.click(send);
    expect(document.activeElement).toBe(screen.getByRole('button', { name: 'Ask about this panel' }));
  });

  it.each(['Enter', ' '])('presses once for a held %j', (key) => {
    held();
    for (const button of within(screen.getByRole('list')).getAllByRole('button')) {
      expect(fireEvent.keyDown(button, { key, repeat: true })).toBe(false);
      expect(fireEvent.keyDown(button, { key })).toBe(true);
    }
  });

  it('ignores a pointer click on a button a push has just moved', () => {
    vi.useFakeTimers({ now: 1_000_000 });
    // Each row is as tall as its messages, so a reply pushes the rows below it down.
    vi.spyOn(Element.prototype, 'getBoundingClientRect').mockImplementation(function (this: Element) {
      const row = this.closest('.request-row');
      let top = 0;
      for (let before = row?.previousElementSibling; before; before = before.previousElementSibling) {
        top += 40 * before.querySelectorAll('.request-message').length;
      }
      return { top, left: 0 } as DOMRect;
    });
    const app = mount();
    const first = of('1', 'open', [user('sent', 'one')]);
    const second = of('2', 'open', [user('sent', 'two')]);
    app.push(thread([first, second]));
    show();
    const click = (at: number, detail: number) => fireEvent.click(inRow(at, 'Drop request'), { detail });
    app.push(thread([first, of('2', 'working', [user('sent', 'two'), agent('reply', 'Reading.')])]));
    click(1, 1);
    expect(app.port.threadActions).toHaveLength(0);
    // The row above didn't move.
    click(0, 1);
    expect(app.port.threadActions).toHaveLength(1);
    cleanup();
    const later = mount();
    later.push(thread([first, second]));
    show();
    later.push(thread([first, of('2', 'working', [user('sent', 'two'), agent('reply', 'Reading.')])]));
    // The keyboard isn't held back.
    click(1, 0);
    expect(later.port.threadActions).toHaveLength(1);
    cleanup();
    const settled = mount();
    settled.push(thread([first, second]));
    show();
    settled.push(thread([first, of('2', 'working', [user('sent', 'two'), agent('reply', 'Reading.')])]));
    act(() => vi.advanceTimersByTime(500));
    click(1, 1);
    expect(settled.port.threadActions).toHaveLength(1);
    vi.restoreAllMocks();
  });

  it.each([
    ['another program runs there', 'other_program', 'queued', 'Send'],
    ['it may have been typed', null, 'unsure', 'Send again'],
  ] as const)('doesn’t take a held row’s default for a pick once %s', (_name, hold, delivery, button) => {
    const app = mount();
    app.push(thread([of('1', 'open', [user('queued')])], 'gone'));
    show();
    expect(chosen()).toBe('codex');
    app.offered.terminals = [terminal(T9, 'working')];
    app.push(thread([of('1', 'open', [user(delivery)])], hold, delivery === 'unsure' ? null : AGENT));
    expect(chosen()).toBe('Choose an agent');
    expect(off(inRow(0, button))).toBe(true);
  });
});

describe('a send of one’s own', () => {
  it('scrolls the open list to the request, once it is there', async () => {
    vi.spyOn(Element.prototype, 'getBoundingClientRect').mockImplementation(function (this: Element) {
      return { top: this.matches('[data-request="2"]') ? 300 : 0, left: 0 } as DOMRect;
    });
    const app = mount();
    const first = of('1', 'open', [user('sent', 'one')]);
    app.push(thread([first]));
    show();
    ask();
    type('two');
    cmdEnter();
    await act(async () => app.port.threadRequests[0]?.resolve('2' as DecimalU64));
    const list = screen.getByRole('list', { name: 'Requests' });
    expect(list.scrollTop).toBe(0);
    app.push(thread([first, of('2', 'open', [user('sent', 'two')])]));
    expect(list.scrollTop).toBe(300);
    list.scrollTop = 7;
    app.push(thread([first, of('2', 'working', [user('sent', 'two')])]));
    expect(list.scrollTop).toBe(7);
    vi.restoreAllMocks();
  });

  it('leaves the focus in the thread after a mouse click on Send', async () => {
    const app = mount();
    app.push(thread([of('1', 'waiting', [user('sent'), agent('question', 'Which?')])]));
    ask();
    type('Why?');
    // WebKit takes the focus from the field and gives it to no button.
    act(() => field().blur());
    fireEvent.click(sendButton(), { detail: 1 });
    expect(document.activeElement).toBe(field());
    await act(async () => app.port.threadRequests[0]?.resolve('2' as DecimalU64));
    show();
    fireEvent.click(inRow(0, 'Answer'));
    type('All');
    act(() => field().blur());
    fireEvent.click(sendButton(), { detail: 1 });
    await act(async () => app.port.threadRequests[1]?.resolve('1' as DecimalU64));
    expect(document.activeElement).toBe(screen.getByRole('button', { name: 'Ask about this panel' }));
  });
});

describe('the focus', () => {
  const two = () => {
    const app = mount();
    app.push(thread([of('1', 'open', [user('sent', 'one')]), of('2', 'open', [user('sent', 'two')])]));
    show();
    return app;
  };
  const drop = (at: number) => {
    const button = inRow(at, 'Drop request');
    expect(button.title).toBe("The agent isn't stopped");
    button.focus();
    fireEvent.click(button);
  };

  it('goes to the next row’s button, then the box, then the bubble, as a request is dropped', async () => {
    const app = two();
    drop(0);
    expect(document.activeElement).toBe(inRow(1, 'Drop request'));
    await act(async () => app.port.threadActions[0]?.resolve());
    drop(1);
    expect(document.activeElement).toBe(screen.getByRole('button', { name: 'Ask about this panel' }));
    await act(async () => app.port.threadActions[1]?.resolve());
    ask();
    drop(1);
    expect(document.activeElement).toBe(field());
  });

  it('is left where it is by a click that didn’t take it', () => {
    two();
    const outside = document.createElement('input');
    document.body.append(outside);
    outside.focus();
    fireEvent.click(inRow(0, 'Drop request'));
    expect(document.activeElement).toBe(outside);
    outside.remove();
  });

  it('stays in the thread on Escape offline, where the bubble is off', () => {
    const port = new MemoryPanelPort();
    const store = new ThreadStore(port);
    const offered: ThreadSpace = { terminals: [], agents: [], session: null, instance: null, lastAgent: null };
    const threads: ShellThreads = { store, space: () => offered };
    render(
      <div className="tile">
        <AskButton threads={threads} space={SPACE} panel="p" disabledTitle="Host disconnected" />
        <RequestThread threads={threads} space={SPACE} panel="p" title="Flow" sendHint={sendHint()} offline="Host disconnected" />
      </div>,
    );
    act(() => store.receive({
      kind: 'thread', hostId: 'host-1', nativeSession: '1' as DecimalU64, space: '/work', panel: 'p',
      thread: thread([of('1', 'open', [user('sent')])]),
    }));
    act(() => store.open(SPACE, 'p', { terminal: null, seen: null, instance: null }));
    fireEvent.keyDown(field(), { key: 'Escape' });
    expect(document.activeElement).toBe(screen.getByRole('button', { name: 'Show requests' }));
  });
});

it('counts each request’s 30 s from its own last change', () => {
  vi.useFakeTimers({ now: 1_000_000 });
  const app = mount();
  app.offered.terminals = [terminal(T8, 'idle', 0)];
  const first = of('1', 'open', [user('sent', 'one')]);
  app.push(thread([first]));
  show();
  act(() => vi.advanceTimersByTime(29_000));
  app.push(thread([first, of('2', 'open', [user('sent', 'two')])]));
  act(() => vi.advanceTimersByTime(1_000));
  const labels = rows().map((item) => item.querySelector('strong')?.textContent);
  expect(labels).toEqual(['No answer yet', 'Sent to codex']);
});

describe('the click guard', () => {
  /** Each row is as tall as its messages and its note, so either pushes the rows below down. */
  const layOut = () => vi.spyOn(Element.prototype, 'getBoundingClientRect').mockImplementation(function (this: Element) {
    let top = 0;
    const row = this.closest('.request-row');
    for (let before = row?.previousElementSibling; before; before = before.previousElementSibling) {
      top += 40 * before.querySelectorAll('.request-message, .request-note').length;
    }
    top += 40 * (row?.querySelectorAll('.request-status .request-note').length ?? 0);
    return { top, left: 0 } as DOMRect;
  });
  const sent = () => [of('1', 'open', [user('sent', 'one')]), of('2', 'open', [user('sent', 'two')])];
  const start = () => {
    vi.useFakeTimers({ now: 1_000_000 });
    layOut();
    const app = mount();
    return app;
  };
  const press = (at: number, detail = 1, name = 'Drop request') => fireEvent.click(inRow(at, name), { detail });
  afterEach(() => vi.restoreAllMocks());

  it('keeps Drop first in its row', () => {
    const app = mount();
    app.push(thread([of('1', 'open', [user('unsure')]), of('2', 'open', [user('queued')])], 'gone'));
    show();
    for (const row_ of rows()) {
      expect(row_.querySelector('.request-buttons')?.firstElementChild?.textContent).toBe('Drop request');
    }
  });

  it.each(['error', 'unknown'] as const)('holds back a click when the agent turns %s', (state) => {
    const app = start();
    app.push(thread(sent()));
    show();
    app.offered.terminals = [terminal(T8, state)];
    app.redraw();
    press(1);
    expect(app.port.threadActions).toHaveLength(0);
    act(() => vi.advanceTimersByTime(500));
    press(1);
    expect(app.port.threadActions).toHaveLength(1);
  });

  it('holds back a click when the 30 s tick moves a button', () => {
    const app = start();
    app.offered.terminals = [terminal(T8, 'idle', 0)];
    app.push(thread(sent()));
    show();
    act(() => vi.advanceTimersByTime(30_000));
    press(1);
    expect(app.port.threadActions).toHaveLength(0);
  });

  it('takes a quick click after the user’s own drop, opening or box', async () => {
    const app = start();
    const [first, second] = sent();
    app.push(thread([first!, second!]));
    show();
    press(1);
    // Its push moves the row below before the call resolves, and only that request changed.
    app.push(thread([of('1', 'closed', [user('sent', 'one'), agent('reply', 'x')]), second!]));
    await act(async () => app.port.threadActions[0]?.resolve());
    ask();
    press(0);
    expect(app.port.threadActions).toHaveLength(2);
  });

  it('takes a quick click when the push of one’s own drop comes after its reply', async () => {
    const app = start();
    const [first, second] = sent();
    app.push(thread([first!, second!]));
    show();
    press(0);
    await act(async () => app.port.threadActions[0]?.resolve());
    app.push(thread([first!, of('2', 'closed', [user('sent', 'two'), agent('reply', 'x')])]));
    press(1);
    expect(app.port.threadActions).toHaveLength(2);
  });

  it('holds back again once the drop’s own change has been drawn', async () => {
    const app = start();
    const [first, second] = sent();
    app.push(thread([first!, second!]));
    show();
    press(0);
    await act(async () => app.port.threadActions[0]?.resolve());
    app.push(thread([first!, of('2', 'closed', [user('sent', 'two'), agent('reply', 'x')])]));
    app.push(thread([first!, of('2', 'closed', [user('sent', 'two'), agent('reply', 'x'), agent('reply', 'y')])]));
    press(1);
    expect(app.port.threadActions).toHaveLength(1);
  });

  /** The list opens newest first, so a row grows above the one that is then pressed. */
  const replied = (id: string, ...replies: string[]) =>
    of(id, 'open', [user('sent', id === '2' ? 'two' : 'three'), ...replies.map((text) => agent('reply', text))]);

  it('holds back after a refused drop', async () => {
    const app = start();
    const [first] = sent();
    app.push(thread(sent()));
    show();
    press(0);
    await act(async () => app.port.threadActions[0]?.reject(new Error('no')));
    app.push(thread([first!, replied('2', 'x')]));
    press(1);
    expect(app.port.threadActions).toHaveLength(1);
  });

  it('holds back the change after one’s own send that was drawn before its reply', async () => {
    const app = start();
    app.push(thread(sent()));
    show();
    ask();
    type('three');
    cmdEnter();
    const fourth = of('4', 'open', [user('sent', 'four')]);
    app.push(thread([...sent(), replied('3')]));
    await act(async () => app.port.threadRequests[0]?.resolve('3' as DecimalU64));
    app.push(thread([...sent(), replied('3'), fourth]));
    act(() => vi.advanceTimersByTime(500));
    app.push(thread([...sent(), replied('3', 'x'), fourth]));
    press(3);
    expect(app.port.threadActions).toHaveLength(0);
  });

  it('takes a quick click on a row one’s own new request moved, drawn before its reply', async () => {
    const app = start();
    app.push(thread(sent()));
    show();
    ask();
    type('three');
    cmdEnter();
    app.push(thread([...sent(), of('3', 'open', [user('sent', 'three')])]));
    await act(async () => app.port.threadRequests[0]?.resolve('3' as DecimalU64));
    press(2);
    expect(app.port.threadActions).toHaveLength(1);
  });

  it('holds back another request’s change while an action is out', async () => {
    const app = start();
    app.push(thread([...sent(), replied('3')]));
    show();
    press(2);
    app.push(thread([...sent(), replied('3', 'x')]));
    await act(async () => app.port.threadActions[0]?.resolve());
    press(1);
    expect(app.port.threadActions).toHaveLength(1);
  });

  it('stops expecting one’s own change a second after the reply', async () => {
    const app = start();
    const [first] = sent();
    app.push(thread(sent()));
    show();
    press(0);
    await act(async () => app.port.threadActions[0]?.resolve());
    act(() => vi.advanceTimersByTime(1_001));
    app.push(thread([first!, replied('2', 'x')]));
    press(1);
    expect(app.port.threadActions).toHaveLength(1);
  });

  it('takes a quick click after one’s own answer, pushed before its reply', async () => {
    const app = start();
    const [first] = sent();
    const question = [user('sent', 'two'), agent('question', 'Which?')];
    app.push(thread([first!, of('2', 'waiting', question)]));
    show();
    fireEvent.click(inRow(0, 'Answer'));
    type('that');
    cmdEnter();
    app.push(thread([first!, of('2', 'open', [...question, user('sent', 'that')])]));
    // Every row's buttons are off until the call is back, well within the 500 ms of that push.
    await act(async () => app.port.threadRequests[0]?.resolve('2' as DecimalU64));
    press(1);
    expect(app.port.threadActions).toHaveLength(1);
  });

  it('presses nothing on a double-click’s second click', () => {
    const app = start();
    app.push(thread(sent()));
    show();
    press(0, 2);
    expect(app.port.threadActions).toHaveLength(0);
  });
});

it('says the agent where its app has no name', () => {
  const unnamed = { terminal: T8, app: '' };
  const app = mount();
  const said = () => summary().textContent;
  app.push(thread([request('waiting', [user('sent'), { from: 'agent', text: 'Which?', atMs: 2, kind: 'question', by: unnamed }])], null, unnamed));
  expect(said()).toBe('The agent asksWhich?');
  show();
  expect(row().querySelectorAll('.request-author')[1]?.textContent).toBe('The agent');
  fireEvent.click(screen.getByRole('button', { name: 'Hide requests' }));
  app.push(thread([request('open', [user('sent')])], null, unnamed));
  expect(said()).toBe('Sent to the agent');
  app.push(thread([request('open', [user('queued')])], 'old', unnamed));
  show();
  expect(rowButtons()).toContain('Send to the agent');
  app.push(thread([request('open', [user('queued')])], 'blocked', unnamed));
  expect(row().textContent).toContain('The agent is waiting for an answer in its terminal');
  for (const [state, note] of [
    ['blocked', 'The agent is waiting in its terminal'],
    ['error', 'The agent reports an error in its terminal'],
    ['unknown', "The agent's status is unknown: look at its terminal"],
  ] as const) {
    app.offered.terminals = [terminal(T8, state)];
    app.push(thread([request('open', [user('sent')])], null, unnamed));
    expect(row().textContent).toContain(note);
  }
  vi.useFakeTimers({ now: 1_000_000 });
  app.offered.terminals = [terminal(T8, 'idle', 0)];
  app.push(thread([request('open', [user('sent', 'Again')])], null, unnamed));
  act(() => vi.advanceTimersByTime(30_000));
  expect(row().textContent).toContain("The agent is idle and hasn't answered.");
  app.offered.agents = [];
  ask();
  expect(chosen()).toBe('The agent (gone)');
});

it('keeps nothing of what the user closed, and what is typed once the panel is back', () => {
  const app = mount();
  const listing = (open: string[], closed: string[]) => act(() => app.store.receive({
    kind: 'list', hostId: 'host-1', nativeSession: '1' as DecimalU64, request: null,
    list: {
      space: '/work', skipped: [], error: null,
      closedPanels: closed.map((id) => ({ id, title: id, renderer: 'markdown' as const })),
      panels: open.map((id) => ({
        id, title: id, renderer: 'markdown' as const, revision: '1' as DecimalU64, state: 'validated' as const,
        error: null, createdBy: null, lifetime: 'persistent' as const,
      })),
    },
  }));
  listing(['p'], []);
  ask();
  type('old words');
  act(() => app.store.dismiss(SPACE, 'p'));
  listing([], ['p']);
  listing(['p'], []);
  expect(box()).toBeNull();
  ask();
  expect(field().value).toBe('');
  type('old words');
  listing([], []);
  expect(field().value).toBe('old words');
});

it('starts at the last-focused agent where the bound one is gone', () => {
  const app = mount();
  app.offered.agents = [{ id: T9, name: 'claude' }];
  app.push(thread([of('1', 'open', [user('queued', 'held')])], 'gone'));
  ask();
  expect(chosen()).toBe('claude');
  expect(off(sendButton())).toBe(true);
  type('hello');
  expect(off(sendButton())).toBe(false);
  show();
  expect((within(row()).getByTestId('thread-agent') as HTMLSelectElement).value).toBe(T9);
});

it.each(['working', 'done'] as const)('speaks for the newer of two %s requests of the same time', (phase) => {
  const app = mount();
  const tied = { createdMs: 5, updatedMs: 5 };
  app.push(thread([
    of('1', phase, [user('sent', 'older'), agent('reply', 'older reply')], { ...tied, progress: 'older step' }),
    of('2', phase, [user('sent', 'newer'), agent('reply', 'newer reply')], { ...tied, progress: 'newer step' }),
  ]));
  expect(summary().textContent).toContain(phase === 'done' ? 'newer reply' : 'newer step');
});

it('lets go of the picks and answers of requests that are gone', () => {
  const app = mount();
  const asks = of('1', 'waiting', [user('sent'), agent('question', 'Which?')]);
  app.push(thread([asks, of('2', 'open', [user('queued')])], 'gone'));
  act(() => {
    app.store.open(SPACE, 'p', { terminal: T8, seen: null, instance: 'core-a' }, '1' as DecimalU64);
    app.store.setDraft(SPACE, 'p', 'this one');
    app.store.close(SPACE, 'p');
    app.store.chooseRow(SPACE, 'p', '2' as DecimalU64, { terminal: T9, seen: null, instance: 'core-a', byUser: true });
  });
  app.push(thread([asks]));
  expect(app.store.entry(SPACE, 'p').rows).toEqual({});
  expect(app.store.entry(SPACE, 'p').drafts).toEqual({ 1: 'this one' });
  app.push(thread([of('1', 'done', asks.messages)]));
  expect(app.store.entry(SPACE, 'p').drafts).toEqual({});
});

it('lets go of a typed answer to a request the host no longer lists', () => {
  const app = mount();
  app.push(thread([of('1', 'waiting', [user('sent'), agent('question', 'Which?')])]));
  act(() => {
    app.store.open(SPACE, 'p', { terminal: T8, seen: null, instance: 'core-a' }, '1' as DecimalU64);
    app.store.setDraft(SPACE, 'p', 'this one');
    app.store.close(SPACE, 'p');
  });
  app.push(thread([of('2', 'open', [user('queued')])]));
  expect(app.store.entry(SPACE, 'p').drafts).toEqual({});
});

it.each(['closes', 'turns to a new request'])('keeps the answer to a finished question until the box %s', (how) => {
  const app = mount();
  const asks = of('1', 'waiting', [user('sent'), agent('question', 'Which?')]);
  const choice = { terminal: T8, seen: null, instance: 'core-a' };
  app.push(thread([asks]));
  act(() => {
    app.store.open(SPACE, 'p', choice, '1' as DecimalU64);
    app.store.setDraft(SPACE, 'p', 'this one');
  });
  app.push(thread([of('1', 'done', asks.messages)]));
  expect(app.store.entry(SPACE, 'p').drafts).toEqual({ 1: 'this one' });
  act(() => {
    if (how === 'closes') app.store.close(SPACE, 'p');
    else app.store.open(SPACE, 'p', choice);
  });
  expect(app.store.entry(SPACE, 'p').drafts).toEqual({});
});

it('counts an idle agent of a restarted backend from when it is seen', () => {
  vi.useFakeTimers({ now: 1_000 });
  const snapshotOn = (instance: string) => snapshot([host('mac', 'host-1' as HostId, { kind: 'connected' }, [
    space('host-1' as HostId, '/work', [summaryOfTerminal(T8, 'codex', 'codex', 'running', agentIn('idle'))]),
  ], { id: 'herdr-core', instance })]);
  const port = new MemoryPanelPort();
  const hook = renderHook(({ instance }) => usePanelThreads(port, snapshotOn(instance), new Map()), {
    initialProps: { instance: 'core-a' },
  });
  const since = () => hook.result.current!.space(SPACE).terminals[0]!.idleSinceMs;
  expect(since()).toBe(1_000);
  vi.setSystemTime(60_000);
  hook.rerender({ instance: 'core-b' });
  expect(since()).toBe(60_000);
  vi.useRealTimers();
});

it('counts an idle agent that left the list from when it is seen again', () => {
  vi.useFakeTimers({ now: 1_000 });
  const listing = (listed: boolean) => snapshot([host('mac', 'host-1' as HostId, { kind: 'connected' }, [
    space('host-1' as HostId, '/work', listed ? [summaryOfTerminal(T8, 'codex', 'codex', 'running', agentIn('idle'))] : []),
  ], { id: 'herdr-core', instance: 'core-a' })]);
  const port = new MemoryPanelPort();
  const hook = renderHook(({ shown }) => usePanelThreads(port, shown, new Map()), {
    initialProps: { shown: listing(true) },
  });
  hook.rerender({ shown: listing(false) });
  vi.setSystemTime(60_000);
  hook.rerender({ shown: listing(true) });
  expect(hook.result.current!.space(SPACE).terminals[0]!.idleSinceMs).toBe(60_000);
  vi.useRealTimers();
});

describe('the click guard when the list moves for another reason', () => {
  let shift = 0;
  const layOut = () => vi.spyOn(Element.prototype, 'getBoundingClientRect').mockImplementation(function (this: Element) {
    return { top: shift, left: 0 } as DOMRect;
  });
  afterEach(() => {
    shift = 0;
    vi.restoreAllMocks();
    vi.useRealTimers();
  });
  const start = () => {
    vi.useFakeTimers({ now: 1_000_000 });
    layOut();
    const app = mount();
    app.push(thread([of('1', 'open', [user('sent', 'one')])]));
    show();
    return app;
  };

  it('holds back a click after a redraw that changed no row', () => {
    const app = start();
    shift = 30;
    app.redraw();
    fireEvent.click(inRow(0, 'Drop request'), { detail: 1 });
    expect(app.port.threadActions).toHaveLength(0);
    act(() => vi.advanceTimersByTime(500));
    fireEvent.click(inRow(0, 'Drop request'), { detail: 1 });
    expect(app.port.threadActions).toHaveLength(1);
  });

  it('takes a click after the user’s own scroll or box', () => {
    const app = start();
    shift = -30;
    fireEvent.scroll(screen.getByRole('list', { name: 'Requests' }));
    app.redraw();
    shift = 10;
    ask();
    fireEvent.click(inRow(0, 'Drop request'), { detail: 1 });
    expect(app.port.threadActions).toHaveLength(1);
  });

  it('holds back a click after the panel around it changed size', () => {
    let resized = () => {};
    vi.stubGlobal('ResizeObserver', class {
      constructor(notify: () => void) { resized = notify; }
      observe() {}
      disconnect() {}
    });
    const app = start();
    shift = 30;
    act(() => resized());
    fireEvent.click(inRow(0, 'Drop request'), { detail: 1 });
    expect(app.port.threadActions).toHaveLength(0);
    vi.unstubAllGlobals();
  });
});

describe('another program in the terminal of the bound agent', () => {
  /** codex quit, and claude-code started where it ran. */
  const swapped = (requests: PanelRequest[], hold: HoldReason | null = null): PanelThread =>
    ({ ...thread(requests, hold), otherApp: 'claude-code' });
  const said = () => summary().textContent;
  const pickRow = () => within(row()).getByTestId('thread-agent') as HTMLSelectElement;

  it.each([
    ['sent', 'sent' as const, 'open' as const, null, 'Send again'],
    ['working', 'sent' as const, 'working' as const, null, 'Send again'],
    ['unsure', 'unsure' as const, 'open' as const, null, 'Send again'],
    ['queued', 'queued' as const, 'open' as const, 'old' as const, 'Send'],
  ])('types a %s request nowhere until the user picks in its row', (_name, delivery, phase, hold, name) => {
    const app = mount();
    const requests = [of('1', phase, [user(delivery, 'one')])];
    app.push(thread(requests, hold));
    show();
    app.push(swapped(requests, hold));
    expect(row().textContent).toContain('claude-code runs there now');
    expect(row().querySelector('.request-status')!.textContent).not.toContain('codex');
    const press = () => inRow(0, name);
    expect(off(press())).toBe(true);
    fireEvent.click(press(), { detail: 0 });
    expect(app.port.threadActions).toHaveLength(0);
    expect(pickRow().selectedOptions[0]?.textContent).toBe('Choose an agent');
    fireEvent.change(pickRow(), { target: { value: T8 } });
    fireEvent.click(press(), { detail: 0 });
    expect(app.port.threadActions.map((call) => call.action)).toMatchObject([{ type: 'send', terminal: T8 }]);
  });

  it('says so in the closed line, for a reply and a program with no name too', () => {
    const app = mount();
    app.push(swapped([of('1', 'working', [user('sent'), agent('reply', 'Reading.')])]));
    expect(said()).toBe('Sentclaude-code runs there now');
    app.push({ ...thread([of('1', 'open', [user('sent')])]), otherApp: '' });
    expect(said()).toBe('SentAnother program runs there now');
    app.push(swapped([of('1', 'waiting', [user('sent'), agent('question', 'Which?')])]));
    expect(said()).toBe('QuestionWhich?');
  });

  it('starts the box at Choose an agent, also where it was opened or picked before', () => {
    const app = mount();
    const requests = [of('1', 'open', [user('sent', 'one')])];
    app.push(thread(requests));
    ask();
    type('more');
    fireEvent.change(select(), { target: { value: T9 } });
    fireEvent.change(select(), { target: { value: T8 } });
    app.push(swapped(requests));
    expect(chosen()).toBe('Choose an agent');
    expect(off(sendButton())).toBe(true);
    cmdEnter();
    expect(app.port.threadRequests).toHaveLength(0);
    fireEvent.change(select(), { target: { value: T8 } });
    expect(off(sendButton())).toBe(false);
    // Yet another program: that pick was for the one before.
    app.push({ ...thread(requests), otherApp: 'gemini' });
    expect(off(sendButton())).toBe(true);
  });

  it('starts a box first opened afterwards at Choose an agent, with no other agent in its place', () => {
    const app = mount();
    app.offered.agents = [{ id: T9, name: 'claude' }];
    app.push(swapped([of('1', 'open', [user('sent', 'one')])]));
    ask();
    type('more');
    expect(chosen()).toBe('Choose an agent');
    expect([...select().options].map((option) => option.textContent)).toEqual(['Choose an agent', 'claude']);
    expect(off(sendButton())).toBe(true);
  });
});

const lines = (start: number, over: Partial<DiffAnchor> = {}): DiffAnchor => ({
  type: 'diff', path: 'src/retry.ts', side: 'new', section: 0, start, end: start, blob: '1a2b3c4',
  lines: [{ text: 'retry()', changed: true, cut: false }], subject: null, lost: false, ...over,
});
const draftOn = (id: string, text: string, anchor: CommentAnchor): PanelDraft =>
  ({ id: id as DecimalU64, text, anchor, createdMs: 1, updatedMs: 1 });
const holding = (drafts: PanelDraft[], requests: PanelRequest[] = [], bound: PanelThread['agent'] = AGENT): PanelThread =>
  ({ ...thread(requests, null, bound), drafts });

/** The box on lines just picked. */
const pick = (app: ReturnType<typeof mount>, anchor: CommentAnchor, extended = false) => act(() => {
  app.store.pick(SPACE, 'p', anchor, 'pointer', extended, { terminal: T8, seen: null, instance: 'core-a' }, app.offered.session);
});
const press = async (name: string | RegExp, detail = 1) => {
  await act(async () => { fireEvent.click(screen.getByRole('button', { name }), { detail }); });
};
const settleCall = async (run: () => void) => { await act(async () => { run(); }); };
const draftRows = () => screen.queryAllByTestId('thread-draft');

describe('comments in the box', () => {
  it('24: Add comment, Cmd+Enter, Send now, Save and Delete make one call each, with the buttons off meanwhile', async () => {
    const app = mount();
    pick(app, lines(12, { end: 14 }));
    expect(screen.getByText('src/retry.ts, new lines 12–14')).toBeTruthy();
    expect(document.activeElement).toBe(field());
    type('Use backoff');
    await press('Add comment');
    await press('Add comment');
    expect(app.port.threadDrafts).toHaveLength(1);
    expect(app.port.threadDrafts[0]!.draft).toEqual({ space: '/work', panel: 'p', text: 'Use backoff', anchor: lines(12, { end: 14 }), key: expect.stringMatching(/^[0-9a-f]{32}$/) });
    expect(field().readOnly).toBe(true);
    expect([off(screen.getByTestId('comment-save')), off(sendButton())]).toEqual([true, true]);
    await settleCall(() => app.port.threadDrafts[0]!.resolve('7' as DecimalU64));
    expect(box()).toBeNull();

    pick(app, lines(20));
    type('By key');
    cmdEnter();
    cmdEnter({ repeat: true });
    cmdEnter();
    expect(app.port.threadDrafts).toHaveLength(2);
    expect(app.port.threadActions).toHaveLength(0);
    await settleCall(() => app.port.threadDrafts[1]!.resolve('8' as DecimalU64));

    pick(app, lines(30));
    type('Now please');
    await press('Send now');
    await press('Send now');
    await settleCall(() => app.port.threadDrafts[2]!.resolve('9' as DecimalU64));
    expect(app.port.threadDrafts).toHaveLength(3);
    expect(app.port.threadActions.map((call) => call.action)).toEqual([
      { type: 'send_drafts', drafts: [{ id: '9', place: { type: 'unchecked' } }], terminal: T8 },
    ]);
    await settleCall(() => app.port.threadActions[0]!.resolve());
    expect(box()).toBeNull();

    app.push(holding([draftOn('7', 'Use backoff', lines(12))]));
    show();
    await press('Edit');
    expect(field().value).toBe('Use backoff');
    type('Use jitter');
    await press('Save');
    await press('Save');
    expect(app.port.threadDrafts.slice(3).map((call) => call.draft)).toEqual([
      { space: '/work', panel: 'p', text: 'Use jitter', id: '7' },
    ]);
    await settleCall(() => app.port.threadDrafts[3]!.resolve('7' as DecimalU64));

    await press('Edit');
    const remove = () => within(screen.getByTestId('thread-text').closest<HTMLElement>('.request-box')!)
      .getByRole('button', { name: 'Delete' });
    await act(async () => { fireEvent.click(remove(), { detail: 1 }); });
    await act(async () => { fireEvent.click(remove(), { detail: 1 }); });
    expect(app.port.threadActions.slice(1).map((call) => call.action)).toEqual([{ type: 'remove', id: '7' }]);
    await settleCall(() => app.port.threadActions[1]!.resolve());
    expect(box()).toBeNull();
  });

  it('25: text left by Escape or by picking other lines is saved as a draft, and a range made longer keeps it', async () => {
    const app = mount();
    pick(app, lines(12));
    type('First');
    pick(app, lines(12, { end: 15 }), true);
    expect(field().value).toBe('First');
    expect(screen.getByText('src/retry.ts, new lines 12–15')).toBeTruthy();
    expect(app.port.threadDrafts).toHaveLength(0);
    pick(app, lines(40));
    expect(app.port.threadDrafts.map((call) => call.draft)).toEqual([
      { space: '/work', panel: 'p', text: 'First', anchor: lines(12, { end: 15 }), key: expect.stringMatching(/^[0-9a-f]{32}$/) },
    ]);
    await settleCall(() => app.port.threadDrafts[0]!.resolve('7' as DecimalU64));
    expect(field().value).toBe('');
    expect(screen.getByText('src/retry.ts, new line 40')).toBeTruthy();
    type('Second');
    await settleCall(() => fireEvent.keyDown(field(), { key: 'Escape' }));
    expect(app.port.threadDrafts.map((call) => call.draft.text)).toEqual(['First', 'Second']);
    await settleCall(() => app.port.threadDrafts[1]!.resolve('8' as DecimalU64));
    expect(box()).toBeNull();
  });

  it('26: an empty comment leaves nothing, an edit left empty changes nothing, and Escape while composing stays', async () => {
    const app = mount();
    pick(app, lines(12));
    type('  ');
    await settleCall(() => fireEvent.keyDown(field(), { key: 'Escape' }));
    expect(box()).toBeNull();
    app.push(holding([draftOn('7', 'Use backoff', lines(12))]));
    show();
    await press('Edit');
    type('');
    await settleCall(() => fireEvent.keyDown(field(), { key: 'Escape' }));
    expect(box()).toBeNull();
    expect(draftRows()[0]!.textContent).toContain('Use backoff');
    pick(app, lines(20));
    type('にほ');
    fireEvent.keyDown(field(), { key: 'Escape', isComposing: true });
    expect(field().value).toBe('にほ');
    expect(app.port.threadDrafts).toHaveLength(0);
    expect(app.port.threadActions).toHaveLength(0);
  });

  it('27: a refused save keeps the box and its text, and a lost one is saved again under its key', async () => {
    const app = mount();
    pick(app, lines(12));
    type('Keep me');
    await press('Add comment');
    await settleCall(() => app.port.threadDrafts[0]!.reject(new Error('the panel has 50 drafts')));
    expect(field().value).toBe('Keep me');
    expect(screen.getByRole('alert').textContent).toContain('the panel has 50 drafts');
    app.redraw('Offline');
    expect(off(screen.getByTestId('comment-save'))).toBe(true);
    await settleCall(() => fireEvent.keyDown(field(), { key: 'Escape' }));
    expect(field().value).toBe('Keep me');
    app.redraw(null);
    await press('Add comment');
    await settleCall(() => app.port.threadDrafts[1]!.reject(new Error('connection lost')));
    // Saved again as the same comment, which the host stores once.
    await press('Add comment');
    expect(app.port.threadDrafts[2]!.draft.key).toBe(app.port.threadDrafts[0]!.draft.key);
    await settleCall(() => app.port.threadDrafts[2]!.resolve('8' as DecimalU64));
    expect(box()).toBeNull();
  });

  it('27: a path too long to quote is refused in the box', async () => {
    const app = mount();
    pick(app, lines(12, { path: `${'é'.repeat(511)}a` }));
    expect(screen.getByText(/too long to quote/)).toBeTruthy();
    expect(field().readOnly).toBe(true);
    expect([off(screen.getByTestId('comment-save')), off(sendButton())]).toEqual([true, true]);
    await press('Add comment');
    await press('Send now');
    await settleCall(() => fireEvent.keyDown(field(), { key: 'Escape' }));
    expect(box()).toBeNull();
    expect(app.port.threadDrafts).toHaveLength(0);
    pick(app, lines(12, { path: 'é'.repeat(511) }));
    expect(screen.queryByText(/too long to quote/)).toBeNull();
  });

  it('28: drafts of this diff and of another are counted and sent apart, in the order of the diff', async () => {
    const app = mount();
    const here = { id: 'pr/1', label: 'acme/widgets#1' };
    const there = { id: 'pr/11', label: 'acme/widgets#11' };
    act(() => app.store.report(SPACE, 'p', {
      files: [{ path: 'b.ts', patch: '' }, { path: 'a.ts', patch: '' }] as never, subject: here, complete: true,
    }));
    app.push(holding([
      draftOn('1', 'on a', lines(1, { path: 'a.ts', subject: here })),
      draftOn('2', 'elsewhere', lines(1, { path: 'b.ts', subject: there })),
      draftOn('3', 'on b', lines(9, { path: 'b.ts', subject: here })),
    ]));
    expect(screen.getByTestId('thread-state').textContent).toBe('2 comments not sent');
    expect(screen.getByRole('button', { name: 'Send 2 to codex' })).toBeTruthy();
    show();
    expect(draftRows().map((item) => item.querySelector('.request-message')!.textContent)).toEqual(['on b', 'on a', 'elsewhere']);
    expect(screen.getByText('acme/widgets#11')).toBeTruthy();
    await press('Send 1 to codex');
    await settleCall(() => app.port.threadActions[0]!.resolve());
    await press('Send 2 to codex');
    expect(app.port.threadActions.map((call) => (call.action as { drafts: { id: string }[] }).drafts.map((one) => one.id)))
      .toEqual([['2'], ['3', '1']]);
  });

  it('28: with no agent known the line offers to choose one, which opens the list', async () => {
    const app = mount();
    app.offered.lastAgent = null;
    app.push(holding([draftOn('1', 'one', lines(1)), draftOn('2', 'two', lines(2))], [], null));
    expect(screen.getByTestId('thread-state').textContent).toBe('2 comments not sent');
    await press('Choose an agent');
    expect(app.port.threadActions).toHaveLength(0);
    expect(screen.getByRole('button', { name: 'Send 2' })).toBeTruthy();
    fireEvent.change(select(), { target: { value: T9 } });
    await press('Send 2 to claude');
    expect(app.port.threadActions[0]!.action).toEqual({
      type: 'send_drafts', terminal: T9,
      drafts: [{ id: '1', place: { type: 'unchecked' } }, { id: '2', place: { type: 'unchecked' } }],
    });
  });

  it('a sent comment names its lines, and a finished one can only be removed', async () => {
    const app = mount();
    app.push(holding([], [request('done', [user('sent')], { anchor: lines(12) })]));
    show();
    expect(row().textContent).toContain('src/retry.ts, new line 12');
    expect(rowButtons()).toEqual(['Remove']);
    await press('Remove');
    expect(app.port.threadActions[0]!.action).toEqual({ type: 'remove', id: '1' });
  });

  it.each([
    ['nobody had picked', () => undefined],
    ['the agent was picked before', () => {
      show();
      fireEvent.change(select(), { target: { value: T9 } });
      fireEvent.change(select(), { target: { value: T8 } });
      fireEvent.click(screen.getByRole('button', { name: 'Hide requests' }));
    }],
  ])('sends no comment to another program without a pick made knowing it, when %s', async (_name, before) => {
    const app = mount();
    const held = holding([draftOn('1', 'one', lines(1))]);
    app.push(held);
    before();
    app.push({ ...held, otherApp: 'claude-code' });
    expect(screen.queryByRole('button', { name: /^Send 1/ })).toBeNull();
    await press('Choose an agent');
    expect(chosen()).toBe('Choose an agent');
    expect([...select().options].map((option) => option.textContent)).not.toContain('codex (gone)');
    expect(off(screen.getByRole('button', { name: 'Send 1' }))).toBe(true);
    expect(off(within(draftRows()[0]!).getByRole('button', { name: 'Send' }))).toBe(true);
    fireEvent.change(select(), { target: { value: T8 } });
    await press('Send 1 to codex');
    expect(app.port.threadActions[0]!.action).toMatchObject({ type: 'send_drafts', terminal: T8 });
  });

  it('says what else goes along on every button that sends comments', () => {
    const app = mount();
    const here = { id: 'pr/1', label: 'acme/widgets#1' };
    const there = { id: 'pr/2', label: 'acme/widgets#2' };
    act(() => app.store.report(SPACE, 'p', { files: [] as never, subject: here, complete: true }));
    const drafts = [draftOn('1', 'one', lines(1, { subject: here })), draftOn('2', 'two', lines(2, { subject: there }))];
    const described = (button: Element) =>
      document.getElementById(button.getAttribute('aria-describedby') ?? '')?.textContent ?? null;
    app.push(holding(drafts));
    expect(screen.queryByText(/Also sends/)).toBeNull();
    app.push(holding(drafts, [request('open', [user('queued')], { id: '9' as DecimalU64 })]));
    const said = 'Also sends 1 waiting request';
    expect(described(screen.getByRole('button', { name: 'Send 1 to codex' }))).toBe(said);
    show();
    for (const button of screen.getAllByRole('button', { name: 'Send 1 to codex' })) expect(described(button)).toBe(said);
    expect(screen.getAllByRole('button', { name: 'Send 1 to codex' })).toHaveLength(2);
    for (const item of draftRows()) expect(described(within(item).getByRole('button', { name: 'Send' }))).toBe(said);
  });

  it('leaves a remade panel’s box alone when the removed one’s Send now is stored', async () => {
    const app = mount();
    const write = (anchor: DiffAnchor, text: string, send?: { terminal: TermId }) => {
      pick(app, anchor);
      act(() => {
        app.store.setDraft(SPACE, 'p', text);
        void app.store.saveComment(SPACE, 'p', app.offered.session!, send);
      });
    };
    listedPanels(app, ['p']);
    write(lines(1), 'old comment', { terminal: T8 });
    listedPanels(app, []);
    listedPanels(app, ['p']);
    write(lines(2), 'new comment');
    await settleCall(() => app.port.threadDrafts[0]!.resolve('7' as DecimalU64));
    expect(app.port.threadActions).toHaveLength(0);
    expect(app.store.entry(SPACE, 'p')).toMatchObject({ out: true, comment: { id: null }, drafts: { comment: 'new comment' } });
  });

  /** The panel draws this diff. */
  const drawing = (app: ReturnType<typeof mount>, files: { path: string; patch: string }[], complete = true) =>
    act(() => app.store.report(SPACE, 'p', { files: files.map((file) => ({ node: 'diff' as const, ...file })), subject: null, complete }));
  const PATCH = 'index 0000001..1a2b3c4 100644\n@@ -1,2 +1,3 @@\n one\n+retry()\n two\n';
  const placeButton = (at: Element) => at.querySelector<HTMLButtonElement>('.request-place button');

  it('43: a place is a button only where the diff has the file, with the lines’ present numbers', async () => {
    const app = mount();
    const gone = vi.fn();
    act(() => { app.store.reach(SPACE, 'p', gone); });
    app.push(holding([draftOn('1', 'one', lines(2)), draftOn('2', 'two', lines(9)), draftOn('3', 'three', lines(1, { path: 'no.ts' }))]));
    show();
    // With no diff drawn there is nowhere to go.
    expect(draftRows().map(placeButton)).toEqual([null, null, null]);
    drawing(app, [{ path: 'src/retry.ts', patch: PATCH }]);
    const [first, second, third] = draftRows();
    expect(placeButton(first!)!.textContent).toBe('src/retry.ts, new line 2');
    expect(first!.querySelector('.combine-view__diff-quote')).toBeNull();
    expect(second!.textContent).toContain('These lines are no longer part of the diff');
    expect(second!.querySelector('.combine-view__diff-quote')!.textContent).toBe('retry()');
    expect([placeButton(third!), third!.textContent!.includes('This file is no longer in the diff')]).toEqual([null, true]);
    fireEvent.click(placeButton(first!)!);
    expect(gone).toHaveBeenCalledWith(lines(2), undefined);
    expect(document.activeElement).toBe(placeButton(first!));
    drawing(app, [{ path: 'src/retry.ts', patch: PATCH.replace('1a2b3c4', '9a9b9c9').replace(' one', ' zero\n one') }], false);
    expect(placeButton(draftRows()[0]!)!.textContent).toBe('src/retry.ts, new line 3');
    expect(draftRows()[2]!.textContent).toContain("This file isn't loaded yet");
    drawing(app, [{ path: 'src/retry.ts', patch: PATCH.replace('1a2b3c4', '9a9b9c9').replace('retry()', 'again()') }]);
    expect(draftRows()[0]!.textContent).toContain('Outdated');
  });

  it('43: forgets the way to a diff that is no longer drawn', () => {
    const app = mount();
    const gone = vi.fn();
    const next = vi.fn();
    const leave = app.store.reach(SPACE, 'p', gone);
    const leaveNext = app.store.reach(SPACE, 'p', next);
    leave();
    app.store.goTo(SPACE, 'p', lines(1));
    leaveNext();
    app.store.goTo(SPACE, 'p', lines(1));
    expect([gone.mock.calls.length, next.mock.calls.length]).toEqual([0, 1]);
  });
});

describe('comments, after review', () => {
  type App_ = ReturnType<typeof mount>;
  const entry = (app: App_) => app.store.entry(SPACE, 'p');
  const sentOn = (id: string, text: string, anchor = lines(12)) => request('open', [user('queued', text)], { id: id as DecimalU64, anchor });
  const actions = (app: App_) => app.port.threadActions.map((call) => call.action);
  const saves = (app: App_) => app.port.threadDrafts.map((call) => call.draft);
  const resolveSave = (app: App_, at: number, id = '1', differs = false) =>
    settleCall(() => app.port.threadDrafts[at]!.resolve(id as DecimalU64, differs));
  const lose = (call: { reject: (cause: Error) => void } | undefined) => settleCall(() => call!.reject(new Error('connection lost')));
  const reconnect = (app: App_) => {
    app.offered.session = { connectionNumber: '2' as DecimalU64, instance: 'core-a' };
    app.redraw();
  };
  const write = (app: App_, text = 'Keep me') => {
    pick(app, lines(12));
    type(text);
  };

  it('after a lost reply, saves again under the same key on any connection', async () => {
    const app = mount();
    write(app);
    await press('Add comment');
    await lose(app.port.threadDrafts[0]);
    reconnect(app);
    type('Keep me too');
    await press('Add comment');
    expect(saves(app)[1]).toMatchObject({ key: saves(app)[0]!.key, text: 'Keep me too' });
    expect(saves(app)[1]).not.toHaveProperty('id');
  });

  it('gives each comment a key of its own', async () => {
    const app = mount();
    write(app);
    await press('Add comment');
    await resolveSave(app, 0);
    write(app);
    await press('Add comment');
    expect(saves(app)[1]!.key).not.toBe(saves(app)[0]!.key);
  });

  it('Send now whose save reply is lost leaves the box, and says why', async () => {
    const app = mount();
    write(app);
    await press('Send now');
    await lose(app.port.threadDrafts[0]);
    expect(field().value).toBe('Keep me');
    expect(screen.getByRole('alert').textContent).toContain('connection lost');
    expect(actions(app)).toHaveLength(0);
  });

  it('Send now whose send never arrived sends the stored draft again', async () => {
    const app = mount();
    write(app);
    await press('Send now');
    await resolveSave(app, 0);
    app.push(holding([draftOn('1', 'Keep me', lines(12))]));
    await lose(app.port.threadActions[0]);
    expect(field().value).toBe('Keep me');
    await press('Send now');
    expect(saves(app)[1]).toMatchObject({ id: '1' });
  });

  it('Send now again, on a comment sent with these words, is plain success', async () => {
    const app = mount();
    write(app);
    await press('Send now');
    await resolveSave(app, 0);
    await lose(app.port.threadActions[0]);
    await press('Send now');
    // No push has come: the host alone knows.
    await resolveSave(app, 1);
    await settleCall(() => app.port.threadActions[1]!.resolve());
    expect(box()).toBeNull();
    expect(screen.queryByRole('alert')).toBeNull();
  });

  /** A box whose words the host refuses, since the comment was sent with others. */
  const refused = async (app: App_) => {
    write(app);
    await press('Send now');
    await resolveSave(app, 0);
    await lose(app.port.threadActions[0]);
    type('One more thing');
  };
  const kept = () => {
    expect(field().value).toBe('One more thing');
    expect(screen.getByRole('alert').textContent).toContain('already sent');
  };

  it('words for a comment already sent stay when other lines are picked, and are then a new comment', async () => {
    const app = mount();
    await refused(app);
    pick(app, lines(40));
    await resolveSave(app, 1, '1', true);
    kept();
    expect(screen.getByText('src/retry.ts, new line 12')).toBeTruthy();
    pick(app, lines(40));
    expect(saves(app)[2]).toMatchObject({ text: 'One more thing', anchor: lines(12) });
    expect(saves(app)[2]!.key).not.toBe(saves(app)[0]!.key);
    await resolveSave(app, 2, '2');
    expect(screen.getByText('src/retry.ts, new line 40')).toBeTruthy();
  });

  it('words for a comment already sent stay when another draft’s Edit is pressed', async () => {
    const app = mount();
    await refused(app);
    app.push(holding([draftOn('9', 'other', lines(3))]));
    show();
    await press('Edit');
    await resolveSave(app, 1, '1', true);
    kept();
  });

  it('words for a comment already sent are kept when its panel is closed', async () => {
    const app = mount();
    app.push(holding([]));
    await refused(app);
    await act(async () => {
      app.store.dismiss(SPACE, 'p');
      void app.store.saveForClose(SPACE, 'p');
    });
    await resolveSave(app, 1, '1', true);
    act(() => app.store.receive({
      kind: 'list', hostId: 'host-1', nativeSession: '1' as DecimalU64, request: null,
      list: { space: '/work', panels: [], closedPanels: [{ id: 'p' } as never], skipped: [], error: null },
    }));
    const gone = app.store.goneHomeless(SPACE, new Set());
    expect(Object.values(app.store.entry(SPACE, gone!).drafts)).toEqual(['One more thing']);
  });

  it('Send now with words for a comment already sent sends nothing', async () => {
    const app = mount();
    await refused(app);
    await press('Send now');
    await resolveSave(app, 1, '1', true);
    kept();
    expect(actions(app)).toHaveLength(1);
  });

  const asked = (app: App_) => app.port.threadRequests.map((call) => call.request);
  const settleAsk = (app: App_, at: number, differs = false) =>
    settleCall(() => app.port.threadRequests[at]!.resolve('1' as DecimalU64, differs));

  it('Ask keeps its key until the host has the request, then takes another', async () => {
    const app = mount();
    ask();
    type('Why?');
    cmdEnter();
    await lose(app.port.threadRequests[0]);
    cmdEnter();
    expect(asked(app)[1]!.key).toBe(asked(app)[0]!.key);
    await settleAsk(app, 1);
    type('And?');
    cmdEnter();
    expect(asked(app)[2]!.key).not.toBe(asked(app)[0]!.key);
  });

  it('Ask keeps other words than the host already has, and sends them as a new request', async () => {
    const app = mount();
    ask();
    type('Why?');
    cmdEnter();
    await lose(app.port.threadRequests[0]);
    type('Why so?');
    cmdEnter();
    await settleAsk(app, 1, true);
    expect(field().value).toBe('Why so?');
    expect(screen.getByRole('alert').textContent).toContain('already sent');
    cmdEnter();
    expect(asked(app)[2]!.key).not.toBe(asked(app)[0]!.key);
  });

  it('an emptied Ask is over, so the same words later are a new request', async () => {
    const app = mount();
    ask();
    type('Why?');
    cmdEnter();
    await lose(app.port.threadRequests[0]);
    type('');
    type('Why?');
    cmdEnter();
    expect(asked(app)[1]!.key).not.toBe(asked(app)[0]!.key);
  });

  it('answering a question leaves Ask’s key', async () => {
    const app = mount();
    ask();
    type('Why?');
    cmdEnter();
    await lose(app.port.threadRequests[0]);
    act(() => app.store.open(SPACE, 'p', { terminal: T8, seen: null, instance: 'core-a' }, '5' as DecimalU64));
    act(() => app.store.setDraft(SPACE, 'p', 'This one'));
    act(() => { void app.store.send(SPACE, 'p', T8, app.offered.session!); });
    await settleAsk(app, 1);
    expect(app.store.entry(SPACE, 'p').askKey).toBe(asked(app)[0]!.key);
  });

  it('a draft sent elsewhere while open for editing is saved by its number, not as a new comment', async () => {
    const app = mount();
    app.push(holding([draftOn('1', 'old words', lines(12))]));
    show();
    await press('Edit');
    type('new words');
    app.push(holding([], [sentOn('1', 'old words')]));
    await press('Save');
    expect(saves(app)).toEqual([{ space: '/work', panel: 'p', text: 'new words', id: '1' }]);
  });

  it('counts a comment stored under a lost reply once', async () => {
    const app = mount();
    write(app);
    await press('Add comment');
    await lose(app.port.threadDrafts[0]);
    app.push(holding([draftOn('1', 'Keep me', lines(12))]));
    expect(unsentComments(entry(app))).toBe(1);
  });

  const editing = async (app: App_) => {
    app.push(holding([draftOn('1', 'old words', lines(12))]));
    show();
    await press('Edit');
  };

  it('Send on a draft edited in the box stores the words first and sends once', async () => {
    const app = mount();
    await editing(app);
    type('new words');
    act(() => { void app.store.sendDrafts(SPACE, 'p', ['1' as DecimalU64], T8, app.offered.session!); });
    expect(actions(app)).toHaveLength(0);
    expect(saves(app)).toMatchObject([{ id: '1', text: 'new words' }]);
    await resolveSave(app, 0);
    expect(actions(app)).toMatchObject([{ type: 'send_drafts', drafts: [{ id: '1' }] }]);
    await settleCall(() => app.port.threadActions[0]!.resolve());
    expect(box()).toBeNull();
  });

  it('Send on a draft open unchanged closes the box, and nothing is stored again', async () => {
    const app = mount();
    await editing(app);
    act(() => { void app.store.sendDrafts(SPACE, 'p', ['1' as DecimalU64], T8, app.offered.session!); });
    await settleCall(() => app.port.threadActions[0]!.resolve());
    expect(box()).toBeNull();
    expect(saves(app)).toHaveLength(0);
  });

  it('a box left unchanged on a draft another window sent closes with nothing stored', async () => {
    const app = mount();
    await editing(app);
    app.push(holding([], [sentOn('1', 'old words')]));
    await settleCall(() => fireEvent.keyDown(field(), { key: 'Escape' }));
    expect(box()).toBeNull();
    expect(saves(app)).toHaveLength(0);
  });

  it('once it has written, an edit put back as it was opened is written again', async () => {
    const app = mount();
    await editing(app);
    type('new words');
    await press('Save');
    await lose(app.port.threadDrafts[0]);
    app.push(holding([draftOn('1', 'new words', lines(12))]));
    type('old words');
    await press('Save');
    expect(saves(app)[1]).toMatchObject({ id: '1', text: 'old words' });
  });

  it('a draft deleted elsewhere while its save is out is saved as a new one next', async () => {
    const app = mount();
    await editing(app);
    type('new words');
    await press('Save');
    app.push(holding([]));
    await settleCall(() => app.port.threadDrafts[0]!.reject(new Error('there is no draft 1')));
    await press('Save');
    expect(saves(app)[1]).toMatchObject({ text: 'new words', key: expect.any(String) });
    expect(saves(app)[1]).not.toHaveProperty('id');
  });

  it.each(['Send 2', 'Delete'])('%s gives the focus back when it closes the box', async (how) => {
    const app = mount();
    app.push(holding([draftOn('1', 'old words', lines(12)), draftOn('2', 'more', lines(20))]));
    show();
    await act(async () => { fireEvent.click(within(draftRows()[0]!).getByRole('button', { name: 'Edit' })); });
    if (how === 'Send 2') await act(async () => { fireEvent.click(screen.getByRole('button', { name: 'Hide requests' })); });
    field().blur();
    const inBox = within(field().closest<HTMLElement>('.request-box')!);
    const button = how === 'Delete' ? inBox.getByRole('button', { name: 'Delete' })
      : screen.getAllByRole('button', { name: /^Send 2/ })[0]!;
    await act(async () => { fireEvent.click(button, { detail: 1 }); });
    await settleCall(() => app.port.threadActions[0]!.resolve());
    expect(box()).toBeNull();
    expect(document.activeElement).not.toBe(document.body);
  });

  it('an edit left as it was opened writes nothing over newer words', async () => {
    const app = mount();
    await editing(app);
    app.push(holding([draftOn('1', 'better words', lines(12))]));
    await settleCall(() => fireEvent.keyDown(field(), { key: 'Escape' }));
    expect(box()).toBeNull();
    expect(saves(app)).toHaveLength(0);
  });

  it('Edit puts the caret after the text', async () => {
    const app = mount();
    await editing(app);
    expect([field().selectionStart, document.activeElement]).toEqual(['old words'.length, field()]);
  });

  it('a removed panel keeps the request and the comment', () => {
    const app = mount({ asks: true });
    listedPanels(app, ['p']);
    ask();
    type('a request');
    write(app, 'a comment');
    listedPanels(app, []);
    const gone = app.store.goneIn(SPACE, 'x') ?? app.store.goneHomeless(SPACE, new Set())!;
    expect(Object.values(app.store.entry(SPACE, gone).drafts)).toEqual(['a comment\n\na request']);
  });

  it('a thread no longer drawn saves nothing for a panel being closed', async () => {
    const app = mount();
    const left = app.store.mounted(SPACE, 'p', () => app.offered.session);
    write(app);
    app.store.dismiss(SPACE, 'p');
    cleanup();
    left();
    await act(async () => {});
    expect(saves(app)).toHaveLength(0);
  });

  it('other diffs are grouped by diff, not by label', () => {
    const app = mount();
    act(() => app.store.report(SPACE, 'p', { files: [], subject: { id: 'pr/1', label: 'one' }, complete: true }));
    app.push(holding([
      draftOn('1', 'a', lines(1, { subject: { id: 'pr/2', label: 'same' } })),
      draftOn('2', 'b', lines(2, { subject: { id: 'pr/3', label: 'same' } })),
    ]));
    show();
    expect(screen.getAllByRole('button', { name: 'Send 1 to codex' })).toHaveLength(2);
  });

  it('with drafts of another diff only, the list still has the agent select', () => {
    const app = mount();
    act(() => app.store.report(SPACE, 'p', { files: [], subject: { id: 'pr/1', label: 'one' }, complete: true }));
    app.push(holding([draftOn('1', 'a', lines(1, { subject: { id: 'pr/2', label: 'two' } }))], [], null));
    show();
    expect(selects()).toHaveLength(1);
  });

  it('keeps Send off while the select says to choose an agent', () => {
    const app = mount();
    app.push(holding([draftOn('1', 'a', lines(1))]));
    act(() => app.store.choose(SPACE, 'p', { terminal: null, seen: null, instance: 'core-a' }));
    show();
    expect(chosen()).toBe('Choose an agent');
    expect(off(screen.getByRole('button', { name: 'Send 1' }))).toBe(true);
    expect(off(within(draftRows()[0]!).getByRole('button', { name: 'Send' }))).toBe(true);
  });

  it.each([['the closed line', false], ['the list’s head', true]])(
    'ignores a click on %s’s send button just after a redraw moved it', async (_name, open) => {
      // The buttons lie lower once the second comment is drawn.
      vi.spyOn(Element.prototype, 'getBoundingClientRect')
        .mockImplementation(() => ({ top: document.body.textContent!.includes('Send 2') ? 40 : 0, left: 0 }) as DOMRect);
      const app = mount();
      app.push(holding([draftOn('1', 'a', lines(1))]));
      if (open) show();
      app.push(holding([draftOn('1', 'a', lines(1)), draftOn('2', 'b', lines(2))]));
      await press('Send 2 to codex');
      expect(actions(app)).toHaveLength(0);
      vi.restoreAllMocks();
    });
});

it('a comment over 8,192 bytes is not saved, whatever asks for it', async () => {
  const app = mount();
  pick(app, lines(1));
  type('x'.repeat(8_193));
  expect(off(screen.getByRole('button', { name: 'Add comment' }))).toBe(true);
  await press('Add comment');
  cmdEnter();
  expect(app.port.threadDrafts).toHaveLength(0);
  type('x'.repeat(8_192));
  await press('Add comment');
  expect(app.port.threadDrafts).toHaveLength(1);
});

describe('16: comments on a text or a diagram', () => {
  const placeButton = (at: Element) => at.querySelector<HTMLButtonElement>('.request-place button');
  const passage = (text: string, over: Partial<PassageAnchor> = {}): PassageAnchor => ({
    type: 'passage', file: null, start: 1, end: 1, text, cut: false, before: '', after: '', only: { text: true, before: true, after: true, both: true, gap: true }, lost: false, ...over,
  });
  const part: PartAnchor = { type: 'part', kind: 'node', id: 'B', text: 'Retry?', cut: false, lost: false };
  /** A text of one paragraph a line. */
  const text = (file: string | null, ...blocks: string[]): DrawnNote => {
    let start = 0;
    return {
      type: 'passage', file, text: blocks.join('\n'),
      blocks: blocks.map((block, at) => {
        const from = start;
        start += block.length + 1;
        return { start: from, end: start, first: 2 * at + 1, last: 2 * at + 1, code: false, cell: false };
      }),
      diagrams: [],
    };
  };
  const diagram = (label: string): DrawnDiagram => ({ type: 'part', parts: [{ kind: 'node', id: 'B', text: label }] });
  const draw = (app: ReturnType<typeof mount>, key: string, drawn: DrawnNote | DrawnDiagram | DrawnTexts | null) =>
    act(() => app.store.reportText(SPACE, 'p', key, drawn));
  const messages = () => draftRows().map((item) => item.querySelector('.request-message')!.textContent);
  const sent = (app: ReturnType<typeof mount>) =>
    app.port.threadActions.flatMap(({ action }) => (action.type === 'send_drafts' ? action.drafts.map(({ id, place }) => [id, place]) : []));

  it('are listed in the order of the text, with their lines now and their words once they are gone', () => {
    const app = mount();
    app.push(holding([
      draftOn('1', 'on two', passage('two', { before: 'first\n', after: '\nA para' })), draftOn('2', 'on gone', passage('gone')),
      draftOn('3', 'on one', passage('first', { start: 5, end: 5, after: '\ntwo' })),
      draftOn('4', 'on old', passage('old', { before: 'A paragraph that is long enough.\n', after: '\nAnother one that is long enough.' })),
    ]));
    show();
    // Nothing drawn says nothing, and leads nowhere.
    expect(messages()).toEqual(['on two', 'on gone', 'on old', 'on one']);
    expect(draftRows().map(placeButton)).toEqual([null, null, null, null]);
    expect(document.querySelector('.combine-view__diff-quote')).toBeNull();
    draw(app, '1', text(null, 'first', 'two', 'A paragraph that is long enough.', 'new', 'Another one that is long enough.'));
    expect(messages()).toEqual(['on one', 'on two', 'on old', 'on gone']);
    expect(draftRows().map((item) => item.querySelector('.request-place')!.textContent)).toEqual([
      'Line 1 of this note', 'Line 3 of this note', 'Line 7 of this noteChanged since', 'Line 1 of this noteNo longer in the text',
    ]);
    expect(draftRows().map((item) => item.querySelector('.combine-view__diff-quote')?.textContent)).toEqual([undefined, undefined, 'old', 'gone']);
    expect(draftRows().map((item) => placeButton(item)?.title)).toEqual(['Show in the text', 'Show in the text', 'Show in the text', undefined]);
  });

  it('of another file are grouped apart, sent apart unchecked, and found again', async () => {
    const app = mount();
    const old = passage('We wait.', { file: 'docs/old.md' });
    app.push(holding([draftOn('1', 'on old', old), draftOn('2', 'on own', passage('We wait.')), draftOn('3', 'on plan', passage('We wait.', { file: 'docs/plan.md', before: 'Top.\n' }))]));
    draw(app, 'docs/plan.md 1', text('docs/plan.md', 'Top.', 'We wait.'));
    expect(screen.getByTestId('thread-state').textContent).toBe('1 comment not sent');
    show();
    expect(messages()).toEqual(['on plan', 'on old', 'on own']);
    expect(screen.getByText('In docs/old.md')).toBeTruthy();
    expect(screen.getByText("In this panel's earlier text")).toBeTruthy();
    const sends = () => screen.getAllByRole('button', { name: 'Send 1 to codex' });
    expect(sends()).toHaveLength(3);
    for (const at of [0, 1, 2]) {
      await act(async () => { fireEvent.click(sends()[at]!, { detail: 1 }); });
      await settleCall(() => app.port.threadActions.at(-1)!.resolve());
    }
    expect(sent(app).sort()).toEqual([
      ['1', { type: 'unchecked' }], ['2', { type: 'unchecked' }], ['3', { type: 'at', start: 3, end: 3, section: 0, blob: null }],
    ]);
    // Back to the panel's own text.
    draw(app, ' 2', text(null, 'We wait.'));
    expect(messages()[0]).toBe('on own');
    expect(placeButton(draftRows()[0]!)!.textContent).toBe('Line 1 of this note');
    expect(screen.getByText('In docs/plan.md')).toBeTruthy();
  });

  it('515: on texts of a record say which text they are on, where they went, and what isn’t known', async () => {
    const app = mount();
    const subject = { id: '0123456789abcdef', label: 'acme/widgets#12' };
    const on = (words: string, of: Partial<ItemText>): PassageAnchor =>
      passage(words, { of: { subject, part: 'comment', id: 'c1', author: 'ann', url: null, ...of } });
    app.push(holding([
      draftOn('1', 'on second', on('We wait.', { id: 'c2', author: 'bo' })), draftOn('2', 'on first', on('We wait.', {})),
      draftOn('3', 'on description', { ...on('Slow.', { part: 'description', id: null, author: null }), before: 'Top.\n' }),
      draftOn('4', 'on removed', on('We wait.', { id: 'c3' })), draftOn('5', 'on review', on('We wait.', { part: 'review', id: 'r1' })),
      draftOn('6', 'on edited', on('Now.', {})), draftOn('7', 'on another', on('We wait.', { subject: { id: 'fedcba9876543210', label: 'acme/widgets#13' } })),
      draftOn('8', 'on note', passage('We wait.')),
    ]));
    draw(app, '1', {
      type: 'texts', subject, complete: { comment: true, review: false },
      texts: [
        { part: 'description', id: null, note: text(null, 'Top.', 'Slow.') },
        { part: 'comment', id: 'c1', note: text(null, 'We wait.') }, { part: 'comment', id: 'c2', note: text(null, 'We wait.') },
      ],
    });
    show();
    expect(messages()).toEqual(['on description', 'on first', 'on edited', 'on second', 'on removed', 'on review', 'on another', 'on note']);
    expect(draftRows().slice(0, 6).map((item) => item.querySelector('.request-place')!.textContent)).toEqual([
      'The description', "ann's comment", "ann's commentNo longer in the text", "bo's comment",
      "ann's commentThis comment is no longer there", "ann's reviewThis review isn't loaded",
    ]);
    expect(draftRows().map((item) => placeButton(item)?.title)).toEqual([
      'Show in the text', 'Show in the text', undefined, 'Show in the text', undefined, undefined, undefined, undefined,
    ]);
    expect(screen.getByText('acme/widgets#13')).toBeTruthy();
    expect(screen.getByText("In this panel's earlier text")).toBeTruthy();
    await press('Send 6 to codex');
    await settleCall(() => app.port.threadActions[0]!.resolve());
    const at = (line: number) => ({ type: 'at', start: line, end: line, section: 0, blob: null });
    expect(sent(app).sort()).toEqual([
      ['1', at(1)], ['2', at(1)], ['3', at(3)], ['4', { type: 'lost' }], ['5', { type: 'unchecked' }], ['6', { type: 'lost' }],
    ]);
  });

  it('515, 4: on a passage of a record that was rewritten where it stood say so, and are sent as lost', async () => {
    const app = mount();
    const subject = { id: '0123456789abcdef', label: 'acme/widgets#12' };
    const [near, next] = ['A paragraph that is long enough.', 'Another one that is long enough.'];
    const anchor = passage('We wait.', { before: `${near}\n`, after: `\n${next}`, of: { subject, part: 'comment', id: 'c1', author: 'ann', url: null } });
    app.push(holding([draftOn('1', 'Why?', anchor)]));
    draw(app, '1', { type: 'texts', subject, complete: { comment: true, review: true }, texts: [{ part: 'comment', id: 'c1', note: text(null, near, 'We stop.', next) }] });
    show();
    expect(draftRows()[0]!.querySelector('.request-place')!.textContent).toBe("ann's commentChanged since");
    await press('Send 1 to codex');
    await settleCall(() => app.port.threadActions[0]!.resolve());
    expect(sent(app)).toEqual([['1', { type: 'lost' }]]);
  });

  it('515: the box names the record it is on while the panel shows another one', async () => {
    const app = mount();
    const [subject, other] = [{ id: '0123456789abcdef', label: 'acme/widgets#12' }, { id: 'fedcba9876543210', label: 'acme/widgets#13' }];
    const show = (of: ItemText['subject'], key: string) => draw(app, key, {
      type: 'texts', subject: of, complete: { comment: true, review: true }, texts: [{ part: 'description', id: null, note: text(null, 'We wait.') }],
    });
    show(subject, '1');
    pick(app, passage('We wait.', { of: { subject, part: 'description', id: null, author: null, url: null } }));
    const place = () => document.querySelector('.request-box .request-place')!.textContent;
    expect(place()).toBe('The description');
    show(other, '2');
    expect(place()).toBe('The descriptionacme/widgets#12');
    show(subject, '3');
    expect(place()).toBe('The description');
  });

  it('515, 9: on another record’s text are sent from their own group, and not as lost', async () => {
    const app = mount();
    const [subject, other] = [{ id: '0123456789abcdef', label: 'acme/widgets#12' }, { id: 'fedcba9876543210', label: 'acme/widgets#13' }];
    const on = (of: ItemText['subject']) => passage('We wait.', { of: { subject: of, part: 'comment', id: 'c1', author: 'ann', url: null } });
    app.push(holding([draftOn('1', 'on this', on(subject)), draftOn('2', 'on another', on(other))]));
    // The shown record has a comment with the same ID and the same words.
    draw(app, '1', { type: 'texts', subject, complete: { comment: true, review: true }, texts: [{ part: 'comment', id: 'c1', note: text(null, 'We wait.') }] });
    show();
    const group = screen.getByText('acme/widgets#13').closest('li')!;
    await act(async () => { fireEvent.click(within(group).getByRole('button', { name: 'Send 1 to codex' }), { detail: 1 }); });
    await settleCall(() => app.port.threadActions[0]!.resolve());
    expect(sent(app)).toEqual([['2', { type: 'unchecked' }]]);
  });

  it('16: of a Markdown panel that is a diagram now, and of a diagram that is a diff now', async () => {
    const app = mount();
    app.push(holding([draftOn('1', 'on text', passage('We wait.')), draftOn('2', 'on node', part), draftOn('3', 'on lines', lines(1))]));
    show();
    draw(app, '1', diagram('Try again?'));
    expect(messages()).toEqual(['on node', 'on lines', 'on text']);
    expect(draftRows()[0]!.querySelector('.request-place')!.textContent).toBe('Node B, "Retry?"Now "Try again?"');
    expect(placeButton(draftRows()[0]!)!.title).toBe('Show in the diagram');
    expect(screen.getByText("In this panel's earlier text")).toBeTruthy();
    expect(screen.getByText('Another diff')).toBeTruthy();
    await act(async () => { fireEvent.click(screen.getAllByRole('button', { name: 'Send 1 to codex' })[0]!, { detail: 1 }); });
    await settleCall(() => app.port.threadActions[0]!.resolve());
    // The daemon takes no lines for a part.
    expect(sent(app)).toEqual([['2', { type: 'unchecked' }]]);
    draw(app, '2', { type: 'part', parts: [] });
    expect(draftRows()[0]!.textContent).toContain('No longer in the diagram');
    act(() => app.store.report(SPACE, 'p', { files: [], subject: null, complete: true }));
    expect(messages()[0]).toBe('on lines');
    expect(screen.getByText('In an earlier diagram')).toBeTruthy();
  });

  it('501: of a part of a document’s diagram are listed among the passages, and sent with the block’s lines', async () => {
    const app = mount();
    const LOAD = { A: 'Load', B: 'Retry?' };
    const place = (id: string, label: string): PartAnchor => ({
      type: 'part', kind: 'node', id, text: label, cut: false, lost: false,
      note: noteBlockAt(drawnNote(['First.', chart(LOAD), 'Last.']), 0, { kind: 'node', id }),
    });
    app.push(holding([
      draftOn('1', 'on last', passage('Last.', { before: '\n' })), draftOn('2', 'on B', place('B', 'Retry?')), draftOn('3', 'on A', place('A', 'Load')),
      draftOn('4', 'on first', passage('First.', { after: '\n' })),
    ]));
    draw(app, '1', drawnNote(['First.', chart(LOAD), 'Last.']));
    show();
    expect(messages()).toEqual(['on first', 'on A', 'on B', 'on last']);
    draw(app, '2', drawnNote(['First.', chart({ ...LOAD, B: 'Again?' }), 'Last.']));
    const said = () => draftRows().map((item) => item.querySelector('.request-place')!.textContent);
    expect(said().slice(1, 3)).toEqual(['Node A, "Load"', 'Node B, "Retry?"Now "Again?"']);
    await press('Send 4 to codex');
    await settleCall(() => app.port.threadActions[0]!.resolve());
    draw(app, '3', drawnNote(['First.', chart({ ...LOAD, C: 'c' }, false), 'Last.']));
    expect(said().slice(1, 3).sort()).toEqual(['Node A, "Load"Its diagram can\'t be drawn now', 'Node B, "Retry?"Its diagram can\'t be drawn now']);
    expect(placeButton(draftRows()[1]!)!.title).toBe('Show in the diagram');
    await press('Send 4 to codex');
    await settleCall(() => app.port.threadActions[1]!.resolve());
    draw(app, '4', drawnNote(['First.', 'Last.']));
    expect(draftRows().filter((item) => item.textContent.includes('No longer in the diagram'))).toHaveLength(2);
    await press('Send 4 to codex');
    const places = sent(app).filter(([id]) => id === '2' || id === '3').map(([id, at]) => `${String(id)} ${JSON.stringify(at)}`).sort();
    const at = (end: number) => `{"type":"at","start":4,"end":${end},"section":0,"blob":null}`;
    expect(places).toEqual([
      `3 ${at(6)}`, '2 {"type":"relabelled","start":4,"end":6}', `3 ${at(7)}`, `2 ${at(7)}`, '2 {"type":"lost"}', '3 {"type":"lost"}',
    ].sort());
  });

  it('are sent as lost once their words changed or are gone, and unchecked while nothing is drawn', async () => {
    const app = mount();
    const changed = passage('old', { before: 'A paragraph that is long enough.\n', after: '\nAnother one that is long enough.' });
    app.push(holding([draftOn('1', 'on gone', passage('gone')), draftOn('2', 'on old', changed)]));
    await press('Send 2 to codex');
    await settleCall(() => app.port.threadActions[0]!.resolve());
    draw(app, '1', text(null, 'A paragraph that is long enough.', 'new', 'Another one that is long enough.'));
    await press('Send 2 to codex');
    expect(sent(app).map(([, place]) => place)).toEqual([
      { type: 'unchecked' }, { type: 'unchecked' }, { type: 'lost' }, { type: 'lost' },
    ]);
  });

  it('a repeated report changes nothing, and only its own kind takes a drawing away', () => {
    const app = mount();
    const change = () => app.store.entry(SPACE, 'p').shown;
    draw(app, '1', text(null, 'one'));
    const first = change();
    draw(app, '1', text(null, 'one'));
    act(() => app.store.report(SPACE, 'p', null));
    expect(change()).toBe(first);
    draw(app, '2', text(null, 'one'));
    expect(change()!.change).toBeGreaterThan(first!.change);
    act(() => app.store.report(SPACE, 'p', { files: [], subject: null, complete: true }));
    draw(app, '', null);
    expect(change()!.subject).toBe('diff:');
    act(() => app.store.report(SPACE, 'p', null));
    draw(app, '2', text(null, 'one'));
    draw(app, '', null);
    expect(change()).toBeNull();
  });

  it('a comment written on a passage is saved with it, and a second selection starts another', async () => {
    const app = mount();
    const gone = vi.fn();
    act(() => { app.store.reach(SPACE, 'p', gone); });
    draw(app, '1', text(null, 'one', 'two'));
    const one = passage('one', { after: '\ntwo' });
    pick(app, one);
    expect(screen.getByText('Line 1 of this note')).toBeTruthy();
    expect(field().getAttribute('aria-label')).toBe('Comment on line 1 of this note');
    type('First');
    // A longer selection is another passage, not the same one made longer.
    pick(app, passage('one\ntwo', { end: 3 }), true);
    expect(app.port.threadDrafts[0]!.draft).toMatchObject({ text: 'First', anchor: one });
    await settleCall(() => app.port.threadDrafts[0]!.resolve('7' as DecimalU64));
    expect(field().value).toBe('');
    type('Now');
    await press('Send now');
    await settleCall(() => app.port.threadDrafts[1]!.resolve('8' as DecimalU64));
    expect(sent(app)).toEqual([['8', { type: 'at', start: 1, end: 3, section: 0, blob: null }]]);
    app.push(holding([draftOn('7', 'First', one)]));
    show();
    fireEvent.click(placeButton(draftRows()[0]!)!);
    expect(gone).toHaveBeenCalledWith(one, undefined);
  });

  it('the box shows the words with the text around them, which the keyboard can scroll', () => {
    const app = mount();
    pick(app, passage('We wait', { before: 'A failure is sent again. ', after: ' twice.', cut: true }));
    const words = document.querySelector<HTMLElement>('.request-words')!;
    expect(words.textContent).toBe('A failure is sent again. We wait\u2026 twice.');
    expect([...words.querySelectorAll('span')].map((each) => each.textContent)).toEqual(['A failure is sent again. ', ' twice.']);
    expect(words.tabIndex).toBe(0);
    pick(app, lines(1));
    expect(document.querySelector('.request-words')).toBeNull();
  });

  it('on a part whose ID is too long to quote is refused in the box', () => {
    const app = mount();
    pick(app, { ...part, id: `${'é'.repeat(255)}a` });
    expect(screen.getByText(/^This part's ID is too long to quote/)).toBeTruthy();
    expect(field().readOnly).toBe(true);
  });
});
