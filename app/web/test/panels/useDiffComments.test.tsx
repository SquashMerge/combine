import { act, cleanup, renderHook } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { DecimalU64, HostId, TermId } from '../../src/model/ids';
import type {
  DiffAnchor, HoldReason, PanelRequest, PanelThread, ThreadMessage, ThreadPhase, ThreadSpace, ThreadTerminal,
} from '../../src/model/panelThreads';
import type { PanelList, PanelsEvent } from '../../src/model/panels';
import type { SpaceKey } from '../../src/model/space';
import { useDiffComments } from '../../src/panels/useDiffComments';
import { ThreadStore, unsentComments } from '../../src/shell/usePanelThreads';
import { MemoryPanelPort } from '../support/memoryPanelPort';

const SPACE: SpaceKey = { hostId: 'host-1' as HostId, path: '/work' };
const T8 = 'hc:t8' as TermId;
const T9 = 'hc:t9' as TermId;
const AGENT = { terminal: T8, app: 'codex' };
const ANCHOR: DiffAnchor = {
  type: 'diff', path: 'src/retry.ts', side: 'new', section: 0, start: 3, end: 4, blob: '1a2b3c4',
  lines: [{ text: 'retry()', changed: true, cut: false }], subject: null, lost: false,
};

type State = NonNullable<ThreadTerminal['agent']>['state'];
const terminal = (id: TermId, state: State, idleSinceMs?: number): ThreadTerminal => ({
  id, state: 'running', agent: { state, word: null, kind: null, progress: null, msg: null, app: null, turn: '1' as DecimalU64 },
  ...(idleSinceMs === undefined ? {} : { idleSinceMs }),
});
const user = (delivery: Extract<ThreadMessage, { from: 'user' }>['delivery']): ThreadMessage =>
  ({ from: 'user', text: 'Rerun it', atMs: 1, queuedMs: 1, delivery });
const agent = (kind: 'reply' | 'question' | 'done', text: string): ThreadMessage => ({ from: 'agent', text, atMs: 2, kind, by: AGENT });
const request = (phase: ThreadPhase, messages: ThreadMessage[], over: Partial<PanelRequest> = {}): PanelRequest => ({
  id: '5' as DecimalU64, origin: 'user', reached: true, phase, progress: null, messages, createdMs: 1, updatedMs: 2, anchor: ANCHOR, ...over,
});
const draft = (id: string, text = 'draft') => ({ id: id as DecimalU64, text, anchor: ANCHOR, createdMs: 1, updatedMs: 1 });
const thread = (requests: PanelRequest[], over: Partial<PanelThread> = {}): PanelThread =>
  ({ agent: AGENT, hold: null, otherApp: null, requests, drafts: [], ...over });

function mount(pushed: PanelThread, state: State | 'gone' = 'working', connected = true) {
  const port = new MemoryPanelPort();
  const store = new ThreadStore(port);
  const space: ThreadSpace = {
    terminals: state === 'gone' ? [] : [terminal(T8, state), terminal(T9, 'working')],
    agents: [{ id: T8, name: 'codex' }, { id: T9, name: 'claude' }],
    session: { connectionNumber: '1' as DecimalU64, instance: 'core-a' }, instance: 'core-a', lastAgent: null,
  };
  const threads = { store, space: () => space };
  let draws = 0;
  const hook = renderHook(({ online }) => {
    draws += 1;
    return useDiffComments(threads, SPACE.hostId, SPACE.path, 'p', null, online)!;
  }, { initialProps: { online: connected } });
  const push = (next: PanelThread) => act(() =>
    store.receive({ kind: 'thread', hostId: 'host-1', nativeSession: '1' as DecimalU64, space: '/work', panel: 'p', thread: next }));
  push(pushed);
  return {
    port, store, space, push, rerender: hook.rerender, draws: () => draws, comments: () => hook.result.current,
    cards: () => hook.result.current.cards!,
    press: (id: string, action: Parameters<NonNullable<ReturnType<typeof useDiffComments>>['act'] & object>[1]) =>
      act(() => hook.result.current.act!(id as DecimalU64, action)),
  };
}

afterEach(() => {
  cleanup();
  vi.useRealTimers();
});

describe('41: what the cards say', () => {
  const sent = [user('sent')];
  const queued = [user('queued')];
  const held = (hold: HoldReason, messages = queued) => thread([request('open', messages)], { hold });
  const cases: [string, PanelThread, State | 'gone', string, string | null, string | null, string[]][] = [
    ['done', thread([request('done', [...sent, agent('done', 'Reran.')])]), 'working', 'Done', 'Reran.', null, ['Remove']],
    ['failed', thread([request('error', queued, { reached: false })]), 'working', "Couldn't do it", null, 'Not sent', ['Remove']],
    ['asks', thread([request('waiting', [...sent, agent('question', 'Which?')])]), 'working', 'codex asks', 'Which?', null, ['Drop request', 'Answer']],
    ['no agent', thread([request('open', queued)], { hold: 'no_agent', agent: null }), 'working', 'Choose an agent', null, null, ['Drop request', 'Choose an agent']],
    ['blocked', held('blocked'), 'working', 'Waiting to send', null, 'codex is waiting for an answer in its terminal', ['Drop request']],
    ['gone', held('gone'), 'working', 'Not sent', null, "The agent's terminal is gone. Choose another agent.", ['Drop request', 'Choose an agent']],
    ['old', held('old'), 'working', 'Not sent', null, 'Written over a day ago', ['Drop request', 'Send to codex']],
    ['sending', thread([request('open', [user('sending')])]), 'working', 'Sending…', null, null, []],
    ['sent', thread([request('open', sent)]), 'working', 'Sent to codex', null, null, ['Drop request']],
    ['working', thread([request('working', sent, { progress: 'Reading' })]), 'working', 'Working', null, 'Reading', ['Drop request']],
    ['answered and working', thread([request('working', [...sent, agent('reply', 'On it.')], { progress: 'Reading' })]), 'working', 'Working', 'On it.', 'Reading', ['Drop request']],
  ];
  it.each(cases)('%s', (_name, pushed, state, label, said, note, buttons) => {
    const [card] = mount(pushed, state).cards();
    expect([card!.text, card!.label, card!.said, card!.note]).toEqual(['Rerun it', label, said === null ? null : { by: 'codex', text: said }, note]);
    expect(card!.buttons.map((button) => button.label)).toEqual(buttons);
    expect([card!.finished, card!.waiting]).toEqual([['done', 'failed'].includes(_name), _name === 'asks']);
  });

  it('draws no closed one and no plain request, and drafts among the rest in the order made', () => {
    const app = mount(thread([
      request('closed', sent, { id: '2' as DecimalU64 }), request('open', sent, { id: '3' as DecimalU64, anchor: null }),
      request('open', sent, { id: '10' as DecimalU64 }),
    ], { drafts: [draft('9'), draft('11')] }));
    expect(app.cards().map(({ id }) => id)).toEqual(['9', '10', '11']);
    expect(app.cards()[0]!.buttons.map(({ label }) => label)).toEqual(['Edit', 'Delete', 'Send to codex']);
  });

  it('is off offline, and says when a sent one has no answer yet', () => {
    vi.useFakeTimers({ now: 1_000_000 });
    const app = mount(thread([request('open', sent)]));
    app.space.terminals = [terminal(T8, 'idle', 1_000_000)];
    app.push(thread([request('working', sent)]));
    expect([app.cards()[0]!.label, app.comments().cardsOff]).toEqual(['Working', false]);
    act(() => { vi.advanceTimersByTime(30_000); });
    expect(app.cards()[0]!.label).toBe('No answer yet');
    app.rerender({ online: false });
    expect(app.comments().cardsOff).toBe(true);
    expect(app.comments().pick).toBeUndefined();
  });
});

describe('38: what draws again', () => {
  it('keeps a card that says the same, and draws nothing for text typed in the box', () => {
    const app = mount(thread([request('open', [user('sent')])], { drafts: [draft('9')] }));
    const [first, second] = app.cards();
    app.push(thread([request('open', [user('sent')])], { drafts: [draft('9', 'other')] }));
    expect(app.cards()[0]).toBe(first);
    expect(app.cards()[1]).not.toBe(second);
    act(() => app.store.pick(SPACE, 'p', ANCHOR, 'pointer', false, { terminal: T8, seen: null, instance: 'core-a' }, app.space.session));
    const drawn = app.draws();
    act(() => app.store.setDraft(SPACE, 'p', 'Why?'));
    expect(app.store.entry(SPACE, 'p').drafts).not.toEqual({});
    expect(app.draws()).toBe(drawn);
  });
});

describe('41: the buttons', () => {
  it('sends, deletes and edits a draft', () => {
    const app = mount(thread([], { drafts: [draft('9')] }));
    app.press('9', 'send_draft');
    expect(app.port.threadActions[0]!.action).toEqual({
      type: 'send_drafts', terminal: T8, drafts: [{ id: '9', place: { type: 'unchecked' } }],
    });
    expect(app.comments().cardsOff).toBe(true);
    const other = mount(thread([], { drafts: [draft('9')] }));
    other.press('9', 'remove');
    expect(other.port.threadActions[0]!.action).toEqual({ type: 'remove', id: '9' });
    const third = mount(thread([], { drafts: [draft('9')] }));
    third.press('9', 'edit');
    expect(third.store.entry(SPACE, 'p')).toMatchObject({ open: true, comment: { id: '9' } });
  });

  it('drops and sends again to the agent the thread has', () => {
    const app = mount(thread([request('open', [user('unsure')])]));
    app.press('5', 'send_again');
    expect(app.port.threadActions[0]!.action).toEqual({ type: 'send', requests: ['5'], terminal: T8 });
    const other = mount(thread([request('open', [user('sent')])]));
    other.press('5', 'close');
    expect(other.port.threadActions[0]!.action).toEqual({ type: 'close', id: '5' });
  });

  it('answers in the box, and opens the list at the comment without touching an open one’s order', () => {
    const plain = [request('open', [user('sent')], { id: '1' as DecimalU64, anchor: null }), request('open', [user('sent')], { id: '2' as DecimalU64, anchor: null })];
    const app = mount(thread([...plain, request('waiting', [user('sent'), agent('question', 'Which?')])]));
    app.press('5', 'answer');
    expect(app.store.entry(SPACE, 'p')).toMatchObject({ open: true, replyTo: '5' });
    app.press('5', 'show');
    expect(app.store.entry(SPACE, 'p')).toMatchObject({ expanded: true, scrollTo: '5', order: ['2', '1'] });
    act(() => app.store.scrolled(SPACE, 'p'));
    app.push(thread([...plain, request('open', [user('sent')], { id: '3' as DecimalU64, anchor: null }), request('open', [user('sent')])]));
    const { order } = app.store.entry(SPACE, 'p');
    app.press('5', 'show');
    expect(app.store.entry(SPACE, 'p').order).toEqual(order);
  });

  it('names no agent where none is known, and leaves the pick to the list', () => {
    const app = mount(thread([], { drafts: [draft('9')], agent: null }));
    expect(app.cards()[0]!.buttons.at(-1)).toEqual({ action: 'show', label: 'Choose an agent' });
    app.press('9', 'send_draft');
    expect(app.port.threadActions).toHaveLength(0);
  });
});

describe('39: a review thread', () => {
  const ABOUT = { url: 'https://git.example/r1', said: [{ author: 'alice', text: 'Why?', cut: false }], left: 0 };
  const REVIEWED: DiffAnchor = { ...ANCHOR, about: ABOUT };
  const entry = (app: ReturnType<typeof mount>) => app.store.entry(SPACE, 'p');

  it('opens the box with its text, and the same press again keeps what was typed', async () => {
    const app = mount(thread([]));
    act(() => app.comments().address!(REVIEWED, 'pointer'));
    expect(entry(app)).toMatchObject({ open: true, wantsFocus: true, comment: { id: null, by: 'pointer', anchor: REVIEWED }, drafts: { comment: 'Address this comment.' } });
    expect(app.comments().picked).toEqual({ anchor: REVIEWED, fixed: true });
    act(() => app.store.setDraft(SPACE, 'p', 'Do it'));
    act(() => app.comments().address!(REVIEWED, 'pointer'));
    expect(entry(app).drafts).toEqual({ comment: 'Do it' });
    await act(async () => { void app.store.saveComment(SPACE, 'p', app.space.session!, { terminal: T8 }); });
    expect(app.port.threadDrafts[0]!.draft).toMatchObject({ text: 'Do it', anchor: { about: ABOUT } });
  });

  it('42: saves the text on other lines first, those of the user’s own comment on the same lines too', async () => {
    const app = mount(thread([]));
    act(() => app.comments().pick!(ANCHOR, { by: 'pointer', extended: false }));
    act(() => app.store.setDraft(SPACE, 'p', 'My own'));
    act(() => app.comments().address!(REVIEWED, 'pointer'));
    expect(app.port.threadDrafts.map(({ draft: { text, anchor } }) => [text, (anchor as DiffAnchor).about])).toEqual([['My own', undefined]]);
    await act(async () => { app.port.threadDrafts[0]!.resolve('9' as DecimalU64); });
    expect(entry(app)).toMatchObject({ comment: { anchor: REVIEWED }, drafts: { comment: 'Address this comment.' } });
  });

  it('keeps its lines whatever says they were made longer', () => {
    const app = mount(thread([]));
    act(() => app.comments().address!(REVIEWED, 'pointer'));
    act(() => app.store.setDraft(SPACE, 'p', 'Do it'));
    act(() => app.comments().pick!({ ...ANCHOR, end: 9 }, { by: 'pointer', extended: true }));
    expect(app.port.threadDrafts[0]!.draft.anchor).toEqual(REVIEWED);
  });

  it('is dropped by leaving it as it opened, and saved so by Add comment', async () => {
    const app = mount(thread([]));
    const { session } = app.space;
    const address = () => act(() => app.comments().address!(REVIEWED, 'pointer'));
    address();
    expect(unsentComments(entry(app))).toBe(0);
    act(() => app.store.leave(SPACE, 'p', session));
    expect(entry(app)).toMatchObject({ open: false, comment: null, drafts: {} });
    // Other lines picked are left with nothing to save.
    address();
    act(() => app.comments().pick!({ ...ANCHOR, start: 9, end: 9 }, { by: 'pointer', extended: false }));
    expect(entry(app)).toMatchObject({ comment: { anchor: { start: 9 } }, drafts: { comment: '' } });
    expect(app.port.threadDrafts).toHaveLength(0);
    address();
    await act(async () => { void app.store.saveComment(SPACE, 'p', session!); });
    expect(app.port.threadDrafts[0]!.draft).toMatchObject({ text: 'Address this comment.', anchor: { about: ABOUT } });
    // The user wanted it: once a save has failed, leaving tries again.
    await act(async () => { app.port.threadDrafts[0]!.reject(new Error('Gone')); });
    act(() => app.store.leave(SPACE, 'p', session));
    expect(app.port.threadDrafts).toHaveLength(2);
  });

  it.each([['Address this comment.', false], ['Do it', true]])('keeps %j of a panel that was removed: %s', (text, kept) => {
    const app = mount(thread([]));
    const list = (panels: PanelList['panels']) => act(() => app.store.receive({
      kind: 'list', hostId: 'host-1', nativeSession: '1' as DecimalU64, request: null,
      list: { space: '/work', panels, closedPanels: [], skipped: [], error: null } as unknown as PanelList,
    } as PanelsEvent));
    list([{ id: 'p', state: 'validated' }] as unknown as PanelList['panels']);
    act(() => app.comments().address!(REVIEWED, 'pointer'));
    act(() => app.store.setDraft(SPACE, 'p', text));
    list([]);
    expect(app.store.goneHomeless(SPACE, new Set()) !== null).toBe(kept);
  });

  it('44: can’t be handed over offline', () => {
    expect(mount(thread([]), 'working', false).comments().address).toBeUndefined();
  });
});

describe('another program where the agent was', () => {
  const sent = request('open', [user('sent')], { id: '5' as DecimalU64 });
  const swapped = thread([sent], { drafts: [draft('7')], otherApp: 'claude-code' });
  const actions = (shown: ReturnType<typeof mount>) =>
    shown.cards().map((card) => card.buttons.map(({ action, label }) => `${action}:${label}`));

  it('leaves every send from a card to the list, until a pick made knowing it', () => {
    const shown = mount(swapped);
    expect(actions(shown)).toEqual([
      ['close:Drop request', 'show:Choose an agent'],
      ['edit:Edit', 'remove:Delete', 'show:Choose an agent'],
    ]);
    act(() => shown.store.choose(SPACE, 'p', { terminal: T8, seen: null, instance: 'core-a' }));
    shown.press('7', 'send_draft');
    expect(shown.port.threadActions).toHaveLength(0);
    act(() => shown.store.choose(SPACE, 'p', { terminal: T8, seen: 'claude-code', instance: 'core-a' }));
    expect(actions(shown)[1]).toContain('send_draft:Send to codex');
  });

  it('says on a card that sends what else goes along', () => {
    const queued = request('open', [user('queued')], { id: '9' as DecimalU64, anchor: null });
    const shown = mount(thread([queued], { drafts: [draft('7')] }));
    expect(shown.cards().map((card) => card.also)).toEqual(['Also sends 1 waiting request']);
    shown.push(thread([], { drafts: [draft('7')] }));
    expect(shown.cards().map((card) => card.also)).toEqual([undefined]);
  });
});

it('17: leaves out what is on a passage or a part, which no diff draws', () => {
  const passage = {
    type: 'passage' as const, file: null, start: 1, end: 1, text: 'one', cut: false, before: '', after: '', only: { text: true, before: true, after: true, both: true, gap: true }, lost: false,
  };
  const app = mount(thread([request('open', [user('sent')], { anchor: passage })], { drafts: [{ ...draft('6'), anchor: passage }, draft('7')] }));
  expect(app.cards().map(({ id }) => id)).toEqual(['7']);
  act(() => app.store.pick(SPACE, 'p', passage, 'pointer', false, { terminal: T8, seen: null, instance: 'core-a' }, app.space.session));
  expect(app.comments().picked).toBeNull();
  const go = vi.fn();
  app.comments().reach!(go);
  app.store.goTo(SPACE, 'p', passage);
  app.store.goTo(SPACE, 'p', ANCHOR);
  expect(go.mock.calls).toEqual([[ANCHOR, undefined]]);
});
