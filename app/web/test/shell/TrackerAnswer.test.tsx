/** A space's number opens what waits there, and the popup answers it (#546). */
import { act, fireEvent, render, screen, within } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { HostView, Question, TrackerItem } from '../../src/model/hosts';
import type { DecimalU64 } from '../../src/model/ids';
import type { HoldReason } from '../../src/model/panelThreads';
import { SpaceRail } from '../../src/shell/SpaceRail';
import { MemoryHostsPort } from '../support/memoryHostsPort';
import { MemoryOpenUrlPort } from '../support/memoryOpenUrlPort';
import { MemoryTerminalActionPort } from '../support/memoryTerminalActionPort';
import { HOST_A, agent, snapshot, space, terminal } from '../support/snapshots';
import { TrackerHarness } from '../support/trackerHarness';
import { AGENT, NOW, OWNER, WIDGETS, answerOf, codex, item, question, trackerHost } from '../support/trackerItems';

const DROPPED = { kind: 'dropped', reason: 'connection closed', detail: null, retryInMs: 4000 } as const;
const OTHER = { hostId: HOST_A, path: '/src/other' };
const asks = (...questions: Question[]): Partial<HostView> => ({ questions, questionsTotal: questions.length });

function mount(tracker: TrackerItem[], patch: Partial<HostView> = {}, where: 'both' | 'rail' = 'rail') {
  const actions = new MemoryTerminalActionPort();
  const showQuestion = vi.fn();
  const draw = (host: HostView) => (
    <TrackerHarness
      in={where} hosts={[host]} port={actions} openUrlPort={new MemoryOpenUrlPort()} onShowQuestion={showQuestion}
      rail={(section, view, asked) => (
        <SpaceRail
          snapshot={snapshot([host])} selected={OTHER} port={new MemoryHostsPort(snapshot([host]))} onSelect={() => {}}
          waitingIn={view.waitingIn} onShowWaiting={asked} tracker={section}
        />
      )}
    />
  );
  const view = render(draw(trackerHost(tracker, patch)));
  return {
    actions, showQuestion,
    push: (next: TrackerItem[], over: Partial<HostView> = {}) => view.rerender(draw(trackerHost(next, over))),
  };
}

const click = (element: Element) => fireEvent.click(element, { detail: 1 });
const popup = () => screen.getByRole('dialog');
const closed = () => screen.queryByRole('dialog') === null;
const button = (name: string | RegExp) => within(popup()).getByRole('button', { name });
const names = () => [...popup().querySelectorAll('.tracker-actions button')].map((each) => each.textContent);
const off = (element: HTMLElement) => element.getAttribute('aria-disabled') === 'true';
const title = () => within(popup()).getByRole('heading', { level: 2 });
const says = () => within(popup()).getByRole('status').textContent;
const settle = () => act(async () => {});
const flag = () => screen.queryByRole('button', { name: / waiting for you in widgets$/ });
const position = () => popup().querySelector('.tracker-steps > span')?.textContent;
const field = () => within(popup()).queryByRole<HTMLTextAreaElement>('textbox');
const write = (text: string) => fireEvent.change(field()!, { target: { value: text } });
const send = () => button('Send answer');
const row = (name: string) => document.querySelector<HTMLElement>(`.tracker-place li[data-place] button[title^="${name}"]`)!;
const openRow = (name: string) => {
  act(() => row(name).focus());
  click(row(name));
};
const openFlag = () => {
  act(() => flag()!.focus());
  click(flag()!);
};
const keys = (how: object) => fireEvent.keyDown(field()!, { key: 'Enter', ...how });

afterEach(() => {
  vi.restoreAllMocks();
});

describe('a space’s number', () => {
  const THREE = [item(1), item(2), item(4, { space: '/src/other' }), item(5, { status: 'todo' })];

  it('opens what has waited longest, and goes through what it counts', () => {
    mount(THREE, asks(question(3)));
    expect(flag()!.textContent).toBe('3 waiting for you in widgets');
    openFlag();
    expect([title().textContent, position(), document.activeElement === title()]).toEqual(['Item 1', '1 of 3', true]);
    expect([off(button('Previous')), off(button('Next'))]).toEqual([true, false]);
    act(() => button('Next').focus());
    click(button('Next'));
    expect([title().textContent, position()]).toEqual(['Item 2', '2 of 3']);
    expect(document.activeElement).toBe(button('Next'));
    click(button('Next'));
    expect([title().textContent, position(), off(button('Next'))]).toEqual(['Question on Release notes', '3 of 3', true]);
    click(button('Next'));
    expect(position()).toBe('3 of 3');
    expect(document.activeElement).toBe(button('Next'));
    expect(button('Next').tabIndex).toBe(0);
    click(button('Previous'));
    expect(title().textContent).toBe('Item 2');
  });

  it('a held key steps once', () => {
    mount(THREE);
    openFlag();
    expect(fireEvent.keyDown(button('Next'), { key: 'Enter' })).toBe(true);
    expect(fireEvent.keyDown(button('Next'), { key: 'Enter', repeat: true })).toBe(false);
  });

  it('has no steps for one, nor for a row, until there is more to go through', () => {
    const { push } = mount([item(1)]);
    openFlag();
    expect(position()).toBeUndefined();
    push([item(1), item(2)]);
    expect([title().textContent, position()]).toEqual(['Item 1', '1 of 2']);
    click(button('Close'));
    openRow('Item 1');
    expect(position()).toBeUndefined();
  });

  it('nothing moves by itself: one that is dealt with stays, and Next is the next that still waits', async () => {
    const { push } = mount([item(1), item(2), item(3), item(4)]);
    openFlag();
    click(button('Next'));
    act(() => button('Next').focus());
    const changes = [
      ['done', [item(1), item(2, { status: 'done', doneBy: 'user', statusMs: NOW }), item(3), item(4)], '3 more waiting', 'Item 1'],
      ['answered', [item(1), item(2, { answer: answerOf('queued') }), item(3), item(4)], '3 more waiting', 'Item 1'],
      ['gone', [item(1), item(3), item(4)], '3 more waiting', 'Item 1'],
      ['gone, with the one before it', [item(3), item(4)], '2 more waiting', null],
    ] as const;
    for (const [what, items, place, before] of changes) {
      push([...items]);
      expect([what, title().textContent, position()]).toEqual([what, 'Item 2', place]);
      expect(document.activeElement).toBe(button('Next'));
      expect(off(button('Previous'))).toBe(before === null);
    }
    click(button('Next'));
    expect([title().textContent, position()]).toEqual(['Item 3', '1 of 2']);
    // The last one goes, and one that was passed is behind it.
    click(button('Next'));
    push([item(3)]);
    expect([title().textContent, position(), off(button('Next')), off(button('Previous'))]).toEqual(['Item 4', '1 more waiting', true, false]);
    push([]);
    expect([position(), off(button('Next')), off(button('Previous'))]).toEqual(['Nothing else waiting', true, true]);
  });

  it('goes on from the place of one that was answered, also among some of the same moment', () => {
    const at = { statusMs: NOW };
    const [a, b, c] = [item(1, at), item(2, at), item(9, at)];
    const asked = question(3, { askedMs: NOW });
    const { push } = mount([a, b, c], asks(asked));
    openFlag();
    click(button('Next'));
    push([a, { ...b, status: 'in_progress' }, c], asks(asked));
    expect(title().textContent).toBe('Item 2');
    click(button('Next'));
    expect([title().textContent, position()]).toEqual(['Item 9', '2 of 3']);
    push([a, b], asks(asked));
    click(button('Previous'));
    expect(title().textContent).toBe('Item 2');
    click(button('Next'));
    push([a, b, c], asks());
    click(button('Previous'));
    expect(title().textContent).toBe('Item 9');
  });

  it('counts one that comes, and one that waits again at the end', () => {
    const { push } = mount([item(1), item(2)]);
    openFlag();
    push([item(1), item(2), item(9)]);
    expect([title().textContent, position()]).toEqual(['Item 1', '1 of 3']);
    push([item(1, { statusMs: NOW }), item(2), item(9)]);
    expect([title().textContent, position()]).toEqual(['Item 1', '3 of 3']);
  });

  it('says nothing of the others while the host is away, and goes on once it is back', () => {
    const { push } = mount([item(1), item(2)]);
    openFlag();
    push([item(1), item(2)], { connection: DROPPED });
    expect([position(), off(button('Next')), says()]).toEqual(['', true, 'mini is offline. This is how it was.']);
    push([item(1), item(2)]);
    expect([position(), off(button('Next'))]).toEqual(['1 of 2', false]);
  });

  it('the second half of its double click does nothing in the popup', () => {
    const { actions } = mount([item(1), item(2)]);
    openFlag();
    write('Yes');
    const backdrop = popup().parentElement!;
    for (const each of [backdrop, button('Next'), button('Done'), send(), field()!]) {
      expect(fireEvent.mouseDown(each, { detail: 2 })).toBe(false);
      fireEvent.click(each, { detail: 2 });
    }
    expect([closed(), title().textContent, actions.itemCalls]).toEqual([false, 'Item 1', []]);
    // Quick presses of the user's own in it count, each.
    click(button('Next'));
    fireEvent.click(button('Previous'), { detail: 2 });
    expect(title().textContent).toBe('Item 1');
  });

  it('has the focus again once the popup is closed, or its space when it has gone', () => {
    const { push } = mount([item(1), item(2)]);
    openFlag();
    click(button('Next'));
    fireEvent.keyDown(button('Next'), { key: 'Escape' });
    expect(closed()).toBe(true);
    expect(document.activeElement).toBe(flag());
    openFlag();
    push([]);
    click(button('Close'));
    expect(document.activeElement).toBe(screen.getByRole('button', { name: 'widgets' }));
    push([item(1)]);
    openFlag();
    push([]);
    push([item(1)]);
    click(button('Close'));
    expect(document.activeElement).toBe(flag());
  });
});

describe('the answer box of an item', () => {
  it('sends what was written, once, to the agent the user saw', async () => {
    const { actions, push } = mount([item(1, { detail: 'Three or five?', postponedUntilMs: NOW - 1 })]);
    actions.defer();
    openRow('Item 1');
    expect(document.activeElement).toBe(title());
    expect(off(send())).toBe(true);
    write('Five.\nNot three.');
    act(() => field()!.focus());
    click(send());
    click(send());
    keys({ metaKey: true });
    const action = { type: 'answer', terminal: AGENT, wait: '77', text: 'Five.\nNot three.', postponed_until_ms: NOW - 1 };
    expect(actions.itemCalls.map(({ item: id, action: sent }) => [id, sent])).toEqual([['1', action]]);
    expect([off(send()), off(button('Done')), off(button('Postpone')), field()!.readOnly]).toEqual([true, true, true, true]);
    // The list may come before the reply.
    push([item(1, { answer: answerOf('queued', 'Five.\nNot three.') })]);
    expect(field()).not.toBeNull();
    await act(async () => actions.resolve());
    expect(field()).toBeNull();
    expect(document.activeElement).toBe(title());
    push([item(1)]);
    expect(field()!.value).toBe('');
  });

  it('Enter is a new line, and Cmd+Enter or Ctrl+Enter sends, but not in a composition or by a held key', async () => {
    const { actions } = mount([item(1)]);
    openRow('Item 1');
    write('Yes');
    expect(keys({})).toBe(true);
    keys({ metaKey: true, isComposing: true });
    keys({ metaKey: true, keyCode: 229 });
    keys({ metaKey: true, repeat: true });
    expect(actions.itemCalls).toEqual([]);
    keys({ ctrlKey: true });
    await settle();
    expect(actions.itemCalls).toHaveLength(1);
  });

  it('Escape in a composition leaves the popup, and one after it closes it and keeps the text', () => {
    mount([item(1), item(2)]);
    openRow('Item 1');
    write('Half a');
    fireEvent.keyDown(field()!, { key: 'Escape', isComposing: true });
    expect(closed()).toBe(false);
    fireEvent.keyDown(field()!, { key: 'Escape' });
    expect(closed()).toBe(true);
    openRow('Item 2');
    expect(field()!.value).toBe('');
    click(button('Close'));
    openRow('Item 1');
    expect(field()!.value).toBe('Half a');
  });

  it('keeps the text over Next, and while the host is away, when it can be written but not sent', () => {
    const { actions, push } = mount([item(1), item(2)]);
    openFlag();
    write('One');
    click(button('Next'));
    expect(field()!.value).toBe('');
    write('Two');
    click(button('Previous'));
    expect(field()!.value).toBe('One');
    push([item(1), item(2)], { connection: DROPPED });
    expect([field()!.value, field()!.readOnly, off(send())]).toEqual(['One', false, true]);
    expect(popup().querySelector('.tracker-answer .request-note')!.textContent).toBe('mini is offline');
    write('One more');
    click(send());
    push([item(1), item(2)]);
    expect([field()!.value, off(send()), actions.itemCalls]).toEqual(['One more', false, []]);
  });

  it('says a refusal by the box, keeps the text, and says it in the row once it is closed', async () => {
    const { actions } = mount([item(1)]);
    actions.fail('The item’s agent has changed', 'invalid_request');
    openRow('Item 1');
    write('Yes');
    click(send());
    await settle();
    expect(popup().querySelector('.tracker-answer [role="alert"]')!.textContent).toBe('The item’s agent has changed');
    expect([field()!.value, off(send())]).toEqual(['Yes', false]);
    click(button('Close'));
    expect(row('Item 1').closest('li')!.querySelector('[role="alert"]')!.textContent).toBe('The item’s agent has changed');
    openRow('Item 1');
    write('Yes!');
    expect(within(popup()).queryByRole('alert')).toBeNull();
  });

  it('takes the text away when the host has it though its reply was lost', async () => {
    const { actions, push } = mount([item(1)]);
    actions.fail('The host disconnected.');
    openRow('Item 1');
    write('Yes ');
    click(send());
    await settle();
    push([item(1, { answer: answerOf('sending', 'Yes ') })]);
    expect(field()).toBeNull();
    push([item(1)]);
    expect([field()!.value, within(popup()).queryByRole('alert')]).toEqual(['', null]);
    const long = 'é'.repeat(80);
    write(long);
    click(send());
    await settle();
    // Another answer, and then this one as a full list has it: 128 bytes, or less for a whole character.
    push([item(1, { answer: answerOf('sending', 'Yes ') })]);
    expect(field()!.value).toBe(long);
    push([item(1, { answer: answerOf('sending', `${'é'.repeat(62)}…`) })]);
    expect(field()).toBeNull();
  });

  it('keeps a text whose reply was lost when the same words answered another wait', async () => {
    const { actions, push } = mount([item(1)]);
    actions.fail('The host disconnected.');
    openRow('Item 1');
    write('Yes');
    click(send());
    await settle();
    const later = { wait: '78' as DecimalU64 };
    push([item(1, { ...later, answer: answerOf('sending', 'Yes') })]);
    push([item(1, later)]);
    expect(field()!.value).toBe('Yes');
    push([item(1, { ...later, answer: answerOf('sending', 'Yes'), answerTo: '77' as DecimalU64 })]);
    push([item(1, later)]);
    expect(field()!.value).toBe('');
  });

  it('leaves a text this window never sent, or that was refused or changed since, whatever comes', async () => {
    const { actions, push } = mount([item(1)]);
    const arrives = (words: string) => {
      push([item(1, { answer: answerOf('sending', words) })]);
      const kept = field()?.value;
      push([item(1)]);
      return kept;
    };
    openRow('Item 1');
    write('Yes, after the backup finishes');
    expect(arrives('Yes…')).toBe('Yes, after the backup finishes');
    expect(arrives('Yes, after the backup finishes')).toBe('Yes, after the backup finishes');
    actions.fail('The item’s agent has changed', 'invalid_request');
    click(send());
    await settle();
    expect(arrives('Yes…')).toBe('Yes, after the backup finishes');
    actions.fail('The host disconnected.');
    click(send());
    await settle();
    // Its reply was lost, and another window answered with an ellipsis of its own.
    expect(arrives('Yes…')).toBe('Yes, after the backup finishes');
    write('Yes, but not now');
    expect(arrives('Yes, after the backup finishes')).toBe('Yes, but not now');
  });

  const CHANGED = 'The question has changed since you wrote this. Read it again before you send.';
  const says = () => within(popup()).queryByRole('alert')?.textContent ?? null;

  it('says so when its question changes under the text, and sends it only by a press made after that', async () => {
    const { actions, push } = mount([item(1, { detail: 'Three or five?' })]);
    openRow('Item 1');
    write('Five');
    act(() => field()!.focus());
    const begun = send();
    expect(says()).toBeNull();
    // In the same millisecond, too.
    push([item(1, { detail: 'Deploy now?', wait: '78' as DecimalU64 })]);
    expect([says(), field()!.value, document.activeElement === field()]).toEqual([CHANGED, 'Five', true]);
    click(begun);
    expect(begun.isConnected).toBe(false);
    keys({ metaKey: true, repeat: true });
    expect(actions.itemCalls).toEqual([]);
    write('Five, and yes');
    expect(says()).toBe(CHANGED);
    // Once more.
    const second = send();
    push([item(1, { wait: '79' as DecimalU64 })]);
    expect([second.isConnected, says()]).toEqual([false, CHANGED]);
    click(send());
    await settle();
    expect(actions.itemCalls.map(({ action }) => action)).toEqual([{ type: 'answer', terminal: AGENT, wait: '79', text: 'Five, and yes' }]);
    expect(field()!.value).toBe('');
    write('More');
    expect(says()).toBeNull();
  });

  it('says so too of a text kept from an earlier question, until that is taken out', () => {
    const { push } = mount([item(1)]);
    openRow('Item 1');
    write('Five');
    click(button('Close'));
    push([item(1, { status: 'in_progress' })]);
    push([item(1, { wait: '78' as DecimalU64 })]);
    openRow('Item 1');
    expect([says(), field()!.value]).toEqual([CHANGED, 'Five']);
    write('');
    expect(says()).toBeNull();
    write('Yes');
    expect(says()).toBeNull();
  });

  it('a held key on its button sends once, also after a refusal', async () => {
    const { actions } = mount([item(1)]);
    actions.fail('The item’s agent has changed', 'invalid_request');
    openRow('Item 1');
    write('Yes');
    fireEvent.click(send(), { detail: 0 });
    await settle();
    expect(off(send())).toBe(false);
    for (const key of ['Enter', ' ']) {
      expect(fireEvent.keyDown(send(), { key, repeat: true })).toBe(false);
      expect(fireEvent.keyDown(send(), { key })).toBe(true);
    }
    expect(actions.itemCalls).toHaveLength(1);
  });

  const WITH = (promptRefusal: string | null, state: 'idle' | null = 'idle') => ({
    spaces: [space(HOST_A, WIDGETS, [{ ...codex, agent: state === null ? null : agent(state), promptRefusal }])],
  });
  it.each([
    ['gone', { owner: { ...OWNER, presence: 'gone' } }, {}, 'codex is gone'],
    ['in another space', { owner: { ...OWNER, presence: 'moved' } }, {}, 'codex moved to another space'],
    ['unknown', { owner: null }, {}, 'agent unknown'],
    ['one that takes no prompt', {}, WITH('codex takes no prompts here'), 'codex takes no prompts here'],
    ['one that reports nothing', {}, WITH(null, null), 'codex reports no status'],
    ['on an old list', {}, { trackerUnsent: true }, "The newest list couldn't be sent, so this may be old"],
  ] as const)('is off for an agent that is %s, with the words Start has for it', (_what, patch, over, reason) => {
    const { actions, push } = mount([item(1, patch as Partial<TrackerItem>)], over as Partial<HostView>);
    openRow('Item 1');
    write('Yes');
    click(send());
    keys({ metaKey: true });
    expect([off(send()), send().title, actions.itemCalls]).toEqual([true, reason, []]);
    expect(popup().querySelector('.tracker-answer .request-note')!.textContent).toBe(reason);
    push([item(1, { ...(patch as Partial<TrackerItem>), status: 'todo' })], over as Partial<HostView>);
    expect(button(/^Start/).title).toBe(reason);
  });

  it('refuses one too long, and counts bytes', () => {
    mount([item(1)]);
    openRow('Item 1');
    write('é'.repeat(4096));
    expect(off(send())).toBe(false);
    write(`${'é'.repeat(4096)}x`);
    expect(off(send())).toBe(true);
    expect(popup().textContent).toContain('Too long: at most 8192 bytes.');
    write(' \n ');
    expect(off(send())).toBe(true);
  });

  it.each(['todo', 'in_progress', 'blocked', 'done'] as const)('is not on one that is %s, nor on one that is put off', (status) => {
    const { push } = mount([item(1)]);
    openRow('Item 1');
    push([item(1, { status })]);
    expect(field()).toBeNull();
    push([item(1, { postponedUntilMs: NOW + 1000 })]);
    expect(field()).toBeNull();
  });

  it.each([
    ['goes', []],
    ['is done', [item(1, { status: 'done', doneBy: 'agent' })]],
  ] as const)('leaves its text to be copied when the item %s, with the focus where it was', async (_what, next) => {
    const copied = vi.fn(async () => {});
    Object.defineProperty(navigator, 'clipboard', { configurable: true, value: { writeText: copied } });
    const { push } = mount([item(1)]);
    openRow('Item 1');
    write('Half a thought');
    act(() => field()!.focus());
    push([...next]);
    expect([field()!.value, field()!.readOnly, document.activeElement === field()]).toEqual(['Half a thought', true, true]);
    expect(within(popup()).queryByRole('button', { name: 'Send answer' })).toBeNull();
    click(button('Copy text'));
    await settle();
    expect(copied).toHaveBeenCalledWith('Half a thought');
    // It waits again: so does the text.
    push([item(1)]);
    expect([field()!.value, field()!.readOnly]).toEqual(['Half a thought', false]);
  });

  it('Done closes the popup, but not over an answer that wasn’t sent', async () => {
    mount([item(1), item(2)]);
    openRow('Item 1');
    write('Half a thought');
    click(button('Done'));
    await settle();
    expect(closed()).toBe(false);
    // Blank text can't be sent, so nothing is lost with it.
    write(' \n');
    click(button('Done'));
    await settle();
    expect(closed()).toBe(true);
    openFlag();
    expect(position()).toBe('1 of 2');
    click(button('Done'));
    await settle();
    expect(closed()).toBe(true);
    expect(document.activeElement).toBe(flag());
  });

  it('a Done answered after Next closes nothing', async () => {
    const { actions } = mount([item(1), item(2)]);
    openFlag();
    actions.defer();
    click(button('Done'));
    click(button('Next'));
    await act(async () => actions.resolve());
    expect(title().textContent).toBe('Item 2');
  });

  it('a held key on the number opens once', () => {
    mount([item(1)]);
    expect(fireEvent.keyDown(flag()!, { key: 'Enter' })).toBe(true);
    expect(fireEvent.keyDown(flag()!, { key: 'Enter', repeat: true })).toBe(false);
  });

  it('forgets the text of an item that has gone once the popup is closed, not that of one it isn’t sure of', () => {
    const { push } = mount([item(1)]);
    openRow('Item 1');
    write('Kept');
    click(button('Close'));
    push([], { trackerUnsent: true });
    push([item(1)]);
    openRow('Item 1');
    expect(field()!.value).toBe('Kept');
    push([]);
    click(button('Close'));
    push([item(1)]);
    openRow('Item 1');
    expect(field()!.value).toBe('');
  });
});

describe('how an answer stands', () => {
  const WORDS = 'Take <b>five</b>\n[now](https://a.example)';
  it.each([
    ['queued', null, 'Sending…', ['Go to terminal', 'Drop answer', 'Postpone', 'Done'], 0],
    ['queued', 'blocked', 'Waiting to send', ['Go to terminal', 'Drop answer', 'Postpone', 'Done'], 0],
    ['sending', null, 'Sending…', ['Go to terminal', 'Postpone', 'Done'], 0],
    ['queued', 'old', 'Not sent', ['Go to terminal', 'Send again', 'Drop answer', 'Postpone', 'Done'], 1],
    ['queued', 'gone', 'Not sent', ['Go to terminal', 'Send again', 'Drop answer', 'Postpone', 'Done'], 1],
    ['unsure', null, 'May not have arrived', ['Go to terminal', 'Send again', 'Drop answer', 'Postpone', 'Done'], 1],
  ] as const)('that is %s (%s)', async (delivery, hold: HoldReason | null, label, buttons, waiting) => {
    const { actions } = mount([item(1, { answer: answerOf(delivery, WORDS, { hold }) })], {}, 'both');
    expect(document.querySelector('.tracker-count')?.textContent ?? '0').toMatch(new RegExp(`^${waiting}`));
    expect(flag() === null).toBe(waiting === 0);
    expect(document.querySelector('.tracker-place h3')!.textContent).toContain(`(${waiting})`);
    openRow('Item 1');
    expect(row('Item 1').title).toContain(label);
    expect(popup().textContent).toContain(label);
    expect(popup().querySelector('.tracker-words')!.textContent).toBe(`Your answer: ${WORDS}`);
    expect(popup().querySelector('.tracker-words b, .tracker-words a')).toBeNull();
    expect(document.querySelector('.tracker-tile .tracker-words')!.textContent).toBe(`Your answer: ${WORDS}`);
    expect([names(), field()]).toEqual([buttons, null]);
    for (const [name, action] of [['Send again', { type: 'send_answer_again', terminal: AGENT }], ['Drop answer', { type: 'drop_answer' }]] as const) {
      if (!(buttons as readonly string[]).includes(name)) continue;
      click(button(name));
      await settle();
      expect(actions.itemCalls.at(-1)!.action).toEqual({ ...action, sent: { request: '1', press: '1', delivery } });
    }
  });

  it('can be sent again and dropped once for each press of a key, and only as the answer that was pressed', async () => {
    const old = (id: string) => {
      const thread = answerOf('queued', WORDS, { hold: 'old' });
      const answer = { ...thread, requests: thread.requests.map((request) => ({ ...request, id: id as DecimalU64 })) };
      return item(1, { status: 'in_progress', answer });
    };
    const { actions, push } = mount([old('5')]);
    click(screen.getByRole('button', { name: /^In progress/ }));
    openRow('Item 1');
    for (const name of ['Send again', 'Drop answer']) {
      expect(fireEvent.keyDown(button(name), { key: 'Enter', repeat: true })).toBe(false);
    }
    const begun = [button('Send again'), button('Drop answer')];
    push([old('6')]);
    begun.forEach(click);
    expect(actions.itemCalls).toEqual([]);
    click(button('Send again'));
    await settle();
    expect(actions.itemCalls.map(({ action }) => action)).toEqual([{
      type: 'send_answer_again', terminal: AGENT, sent: { request: '6', press: '6', delivery: 'queued' },
    }]);
  });

  it('says that it answers what was asked before, once the item asks anew', () => {
    const answer = answerOf('queued', 'Five', { hold: 'blocked' });
    const words = () => popup().querySelector('.tracker-words')!.textContent;
    const { push } = mount([item(1, { answer })]);
    openRow('Item 1');
    expect(words()).toBe('Your answer: Five');
    push([item(1, { answer, wait: '78' as DecimalU64, answerTo: '77' as DecimalU64 })]);
    expect([words(), field(), flag()]).toEqual(['Your answer to what it asked before: Five', null, null]);
    push([item(1, { status: 'in_progress', answer, wait: '78' as DecimalU64, answerTo: '77' as DecimalU64 })]);
    expect(words()).toBe('Your answer: Five');
  });

  it('that was sent shows on the item, which waits again with a new box', () => {
    const { push } = mount([item(1, { status: 'in_progress', answer: answerOf('sent', WORDS) })]);
    click(screen.getByRole('button', { name: /^In progress/ }));
    openRow('Item 1');
    expect(popup().textContent).toContain('Sent to codex');
    expect([names(), field()]).toEqual([['Go to terminal', 'Postpone', 'Done'], null]);
    // Before the host has set the status.
    push([item(1, { answer: answerOf('sent', WORDS) })]);
    expect([popup().textContent!.includes('Sent to codex'), field(), flag()]).toEqual([true, null, null]);
    push([item(1)]);
    expect(popup().textContent).not.toContain('Sent to codex');
    expect(field()).not.toBeNull();
    expect(flag()).not.toBeNull();
  });

  it('that is over is named by the next one, which takes its place', async () => {
    const thread = answerOf('unsure');
    const over = { ...thread, requests: thread.requests.map((request) => ({ ...request, phase: 'done' as const })) };
    const { actions } = mount([item(1, { answer: over, answerPress: '9007199254740993' as DecimalU64 })]);
    openRow('Item 1');
    write('Six');
    click(send());
    await settle();
    expect(actions.itemCalls.map(({ action }) => action)).toEqual([{
      type: 'answer', terminal: AGENT, wait: '77', text: 'Six',
      replaces: { request: '1', press: '9007199254740993', delivery: 'unsure' },
    }]);
  });

  it('is said again when it needs the user', () => {
    const { push } = mount([item(1, { answer: answerOf('sending') })]);
    const said = () => [...document.querySelectorAll('nav > [role="status"]')].at(-1)!.textContent;
    push([item(1, { answer: answerOf('unsure') })]);
    expect(said()).toBe('Tracker: 1 waiting for you');
    push([item(1, { answer: answerOf('sending') })]);
    expect(said()).toBe('Tracker: 0 waiting for you');
  });
});

describe('a question', () => {
  const LONG = `Which one?\n\n1. <b>Three</b>\n${'2. Five, as long as it takes. '.repeat(20)}`;

  it('shows all of its text, a row one line of it, and says when it is cut', () => {
    const { push } = mount([], asks(question(1, { text: LONG })));
    expect(document.querySelector('.tracker-open-title')!.textContent).toMatch(/^Which one\? 1\. <b>Three<\/b> 2\. Five.{200,}…$/);
    openRow('Which one');
    expect(popup().querySelector('.tracker-plain')!.textContent).toBe(LONG);
    expect(popup().textContent).not.toContain('longer than this');
    push([], asks(question(1, { text: LONG, cut: true })));
    expect(popup().textContent).toContain('The question is longer than this. Its panel shows all of it.');
  });

  it('is answered there, through its panel, and then says that it was', async () => {
    const { actions, push, showQuestion } = mount([], asks(question(1), question(2)));
    openFlag();
    write('Five');
    click(send());
    expect(names()).toContain('Answer on the panel');
    await settle();
    expect(actions.questionCalls).toEqual([
      { hostId: HOST_A, space: WIDGETS, panel: 'notes', question: '1', asking: 1, terminal: AGENT, text: 'Five', expected: { connectionNumber: expect.any(String), instance: 'core-a' } },
    ]);
    const answered = 'You answered this question. Its panel shows how the answer stands.';
    expect([says(), field()]).toEqual([answered, null]);
    push([], asks(question(2)));
    expect([says(), field(), position()]).toEqual([answered, null, '1 more waiting']);
    // Asked anew on the same request.
    push([], asks(question(2), question(1, { asking: 3, text: 'And then?' })));
    expect([says(), field()!.value, position()]).toEqual(['', '', '1 of 2']);
    click(button('Answer on the panel'));
    expect(showQuestion).toHaveBeenCalledTimes(1);
  });

  it('that is followed by another of its request keeps the text, and says that it was for the first', async () => {
    const { actions, push } = mount([], asks(question(1)));
    openRow('Question 1');
    write('Three');
    const begun = send();
    push([], asks(question(1, { asking: 3, text: 'Deploy now?' })));
    expect(within(popup()).getByRole('alert').textContent).toMatch(/^The question has changed since you wrote this\./);
    click(begun);
    expect([actions.questionCalls, field()!.value]).toEqual([[], 'Three']);
    write('Yes');
    click(send());
    await settle();
    expect(actions.questionCalls.map(({ question: of, asking, text }) => [of, asking, text])).toEqual([['1', 3, 'Yes']]);
  });

  it('keeps the text on a refusal, and when it was answered elsewhere', async () => {
    const { actions, push } = mount([], asks(question(1)));
    actions.fail('That question was already answered', 'invalid_request');
    openRow('Question 1');
    write('Five');
    click(send());
    await settle();
    push([]);
    expect(says()).toBe("This question doesn't wait for an answer any more.");
    expect(within(popup()).getByRole('alert').textContent).toBe('That question was already answered');
    expect([field()!.value, field()!.readOnly]).toEqual(['Five', true]);
    expect(button('Copy text')).toBeDefined();
  });

  it('is off when its agent can’t be told, with the way to its panel', () => {
    const gone = terminal(AGENT, 'codex', 'codex', 'exited');
    mount([], { ...asks(question(1)), spaces: [space(HOST_A, WIDGETS, [gone])] });
    openRow('Question 1');
    write('Five');
    expect([off(send()), send().title, off(button('Answer on the panel'))]).toEqual([true, 'codex is gone', false]);
  });
});
