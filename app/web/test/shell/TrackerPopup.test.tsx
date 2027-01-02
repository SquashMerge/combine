/** One Tracker item or question in its popup (#540). */
import { act, fireEvent, render, screen, within } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { HostView, TrackerItem } from '../../src/model/hosts';
import { MemoryOpenUrlPort } from '../support/memoryOpenUrlPort';
import { MemoryTerminalActionPort } from '../support/memoryTerminalActionPort';
import { HOST_A, space } from '../support/snapshots';
import { TrackerHarness } from '../support/trackerHarness';
import { AGENT, NOW, OWNER, WIDGETS, item, question, startOf, trackerHost } from '../support/trackerItems';

const DROPPED = { kind: 'dropped', reason: 'connection closed', detail: null, retryInMs: 4000 } as const;
const HOUR = 3_600_000;

function mount(tracker: TrackerItem[], patch: Partial<HostView> = {}, where: 'rail' | 'tile' = 'rail') {
  const actions = new MemoryTerminalActionPort();
  const pages = new MemoryOpenUrlPort();
  const showTerminal = vi.fn();
  const showSpace = vi.fn();
  const showQuestion = vi.fn();
  const showLink = vi.fn(async (): Promise<string | null> => null);
  const draw = (hosts: HostView[]) => (
    <>
      <textarea aria-label="elsewhere" />
      <TrackerHarness
        in={where} hosts={hosts} port={actions} openUrlPort={pages} onShowTerminal={showTerminal} onShowSpace={showSpace}
        onShowQuestion={showQuestion} onShowLink={showLink}
      />
    </>
  );
  const view = render(draw([trackerHost(tracker, patch)]));
  return {
    actions, pages, showTerminal, showSpace, showQuestion, showLink,
    push: (next: TrackerItem[], over: Partial<HostView> = {}) => view.rerender(draw([trackerHost(next, over)])),
  };
}

const click = (element: Element) => fireEvent.click(element, { detail: 1 });
const row = (title: string) => document.querySelector<HTMLElement>(`li[data-place] button[title^="${title}"]`)!;
const open = (title: string) => {
  act(() => row(title).focus());
  click(row(title));
  return popup();
};
const popup = () => screen.getByRole('dialog');
const closed = () => screen.queryByRole('dialog') === null;
const button = (name: string | RegExp) => within(popup()).getByRole('button', { name });
const names = () => [...popup().querySelectorAll('.tracker-actions button')].map((each) => each.textContent);
const off = (element: HTMLElement) => element.getAttribute('aria-disabled') === 'true';
const heading = () => within(popup()).getByRole('heading', { level: 2 });
const says = () => within(popup()).getByRole('status').textContent;
const settle = () => act(async () => {});

afterEach(() => {
  // A press in a tile is followed on the window until the next one.
  fireEvent.mouseDown(document.body, { detail: 1 });
  vi.restoreAllMocks();
});

describe('what it shows', () => {
  const TITLE = 'Review <b>this</b> & [that](https://example.com)';
  const DETAIL = 'Two **parts**.\n\n<script>alert(1)</script><img src=x onerror=alert(1)>\n\n[the page](https://example.com/plan) [other](javascript:alert(1))';

  it('has the whole title as text, the detail without HTML, and where, whose and how old it is', async () => {
    const { pages } = mount([item(1, { title: TITLE, detail: DETAIL })]);
    open('Review');
    expect(heading().textContent).toBe(TITLE);
    expect(heading().querySelector('*')).toBeNull();
    expect(document.activeElement).toBe(heading());
    expect([...popup().querySelectorAll('dd')].map((each) => each.textContent)).toEqual(['widgets', 'mini', 'codex, idle', 'Written 2 h ago, checked 12 min ago']);
    expect((await screen.findByText('parts')).tagName).toBe('STRONG');
    const detail = popup().querySelector('.tracker-detail')!;
    expect(detail.querySelector('script, img, b')).toBeNull();
    for (const link of detail.querySelectorAll('a')) fireEvent.click(link);
    await settle();
    expect(pages.urls).toEqual(['https://example.com/plan']);
    expect(closed()).toBe(false);
  });

  it.each([
    ['waiting_on_operator', 'Waiting for you', ['Go to terminal', 'Postpone', 'Done']],
    ['todo', 'To do', ['Go to terminal', 'Start', 'Postpone', 'Done']],
    ['in_progress', 'In progress', ['Go to terminal', 'Postpone', 'Done']],
    ['blocked', 'Blocked', ['Go to terminal', 'Postpone', 'Done']],
    ['done', 'Done', ['Go to terminal', 'Reopen']],
  ] as const)('has the actions of an item that is %s', (status, label, expected) => {
    mount([item(1, { status, doneBy: status === 'done' ? 'user' : null })], {}, 'tile');
    if (status === 'done') click(screen.getByRole('button', { name: /^Done \(/ }));
    open('Item 1');
    expect(popup().querySelector('.tracker-stands')!.textContent).toBe(label);
    expect(names()).toEqual(expected);
    if (status === 'done') expect(popup().textContent).toContain('Done by you');
  });

  it.each(['waiting_on_operator', 'todo', 'in_progress', 'blocked'] as const)('has those of one that is %s and postponed', (status) => {
    mount([item(1, { status, postponedUntilMs: NOW + HOUR })]);
    click(screen.getByRole('button', { name: /^Postponed \(/ }));
    open('Item 1');
    expect(popup().querySelector('.tracker-stands')!.textContent).toBe('Postponed');
    expect(popup().textContent).toMatch(/until /);
    expect(names()).toEqual(['Go to terminal', 'Bring back', 'Done']);
  });

  it('has those of a Start that is unsure', () => {
    const { actions } = mount([item(1, { status: 'todo', start: startOf({
      messages: [{ from: 'user', text: 'Start it', atMs: NOW, queuedMs: NOW, delivery: 'unsure' }],
    }) })]);
    open('Item 1');
    expect(popup().textContent).toContain('May not have arrived');
    expect(names()).toEqual(['Go to terminal', 'Send again', 'Drop request', 'Postpone', 'Done']);
    click(button('Drop request'));
    expect(actions.itemCalls.map(({ action }) => action)).toEqual([{ type: 'drop_start', sent: { request: '1', press: '1', delivery: 'unsure' } }]);
  });

  it('has a question in full, which is answered on its panel or in the terminal', () => {
    const text = 'Ship <b>now</b>?\nOr wait?';
    const { showQuestion, showTerminal } = mount([], { questions: [question(7, { text })], questionsTotal: 1 });
    open('Ship');
    expect(heading().textContent).toBe('Question on Release notes');
    expect(popup().querySelector('.tracker-plain')!.textContent).toBe(text);
    expect(names()).toEqual(['Go to terminal', 'Answer on the panel']);
    click(button('Answer on the panel'));
    expect(closed()).toBe(true);
    expect(showQuestion.mock.calls[0]![0].question.request).toBe('7');
    open('Ship');
    click(button('Go to terminal'));
    expect(showTerminal).toHaveBeenCalledWith({ hostId: HOST_A, path: WIDGETS }, AGENT);
  });
});

describe('its actions', () => {
  it('are the row’s, and it stays open for what comes of a Start', async () => {
    const { actions, push } = mount([item(1, { status: 'todo' }), item(2)]);
    open('Item 1');
    act(() => button('Start').focus());
    click(button('Start'));
    expect(off(button('Done'))).toBe(true);
    await settle();
    expect(actions.itemCalls.map(({ action }) => action)).toEqual([{ type: 'start', terminal: AGENT, app: 'codex' }]);
    push([item(1, { status: 'todo', start: startOf({}, { hold: 'blocked' }) }), item(2)]);
    expect(popup().textContent).toContain('Waiting to send');
    // Its button went: the focus stays in the popup, on nothing that a key acts on.
    expect(document.activeElement).toBe(heading());
    act(() => button('Done').focus());
    click(button('Done'));
    await settle();
    expect(closed()).toBe(true);
  });

  it('Done closes it once it was taken, and gives the focus back to the row', async () => {
    const { actions, push } = mount([item(1), item(2)]);
    actions.defer();
    open('Item 1');
    act(() => button('Done').focus());
    click(button('Done'));
    // Not before the daemon answered: it may refuse.
    push([item(1, { status: 'done', doneBy: 'user', statusMs: NOW }), item(2)]);
    expect(closed()).toBe(false);
    expect(document.activeElement).toBe(heading());
    await act(async () => actions.resolve());
    expect(closed()).toBe(true);
    expect(document.activeElement).toBe(document.querySelector('.tracker h2 > button, .tracker-tile .tracker-body'));
  });

  it('Done closes it too when the item has left the list before the answer', async () => {
    const { actions, push } = mount([item(1), item(2)]);
    actions.defer();
    open('Item 1');
    click(button('Done'));
    push([item(2)]);
    expect(closed()).toBe(false);
    await act(async () => actions.resolve());
    expect(closed()).toBe(true);
  });

  it('a Done answered after a newer Reopen closes nothing, not even once the item has left the list', async () => {
    const { actions, push } = mount([item(1), item(2)]);
    actions.defer();
    open('Item 1');
    click(button('Done'));
    push([item(1, { status: 'done', doneBy: 'user', statusMs: NOW }), item(2)]);
    click(button('Reopen'));
    expect(actions.itemCalls.map(({ action }) => action.type)).toEqual(['done', 'reopen']);
    push([item(2)]);
    await act(async () => actions.resolve());
    expect(closed()).toBe(false);
  });

  it('a refused Done leaves it open with the reason', async () => {
    const { actions } = mount([item(1)]);
    actions.defer();
    open('Item 1');
    click(button('Done'));
    await act(async () => actions.reject('No reply'));
    expect(within(popup()).getByRole('alert').textContent).toBe('No reply');
  });

  it('a Done of the agent, or a Done answered only after another item was opened, closes nothing', async () => {
    const { actions, push } = mount([item(1), item(2)]);
    open('Item 2');
    push([item(1), item(2, { status: 'done', doneBy: 'agent', statusMs: NOW })]);
    expect(heading().textContent).toBe('Item 2');
    click(button('Close'));
    actions.defer();
    open('Item 1');
    click(button('Done'));
    click(button('Close'));
    push([item(1), item(2)]);
    open('Item 2');
    await act(async () => actions.resolve());
    expect(heading().textContent).toBe('Item 2');
  });

  it('postpone: Escape closes the times first, then the popup', async () => {
    const { actions } = mount([item(1)]);
    open('Item 1');
    act(() => button('Postpone').focus());
    click(button('Postpone'));
    expect(document.activeElement).toBe(button('1 hour'));
    fireEvent.keyDown(document.activeElement!, { key: 'Escape' });
    expect(document.activeElement).toBe(button('Postpone'));
    click(button('Postpone'));
    click(button('1 hour'));
    await settle();
    expect(actions.itemCalls.map(({ action }) => action)).toEqual([{ type: 'postpone', until_ms: NOW + HOUR }]);
    fireEvent.keyDown(document.activeElement!, { key: 'Escape' });
    expect(closed()).toBe(true);
  });

  it('say why they were refused, in the row too once it is closed', async () => {
    const { actions } = mount([item(1)]);
    actions.defer();
    open('Item 1');
    click(button('Done'));
    click(button('Close'));
    await act(async () => actions.reject('No reply'));
    expect(row('Item 1').closest('li')!.querySelector('[role="alert"]')!.textContent).toBe('No reply');
    open('Item 1');
    expect(within(popup()).getByRole('alert').textContent).toBe('No reply');
  });

  it('open a page and stay, and leave for a panel or a file, whose refusal its row says', async () => {
    const { pages, showLink } = mount([item(1, { links: [{ url: 'https://a.example/' }, { file: 'docs/plan.md' }] })]);
    open('Item 1');
    click(button('a.example'));
    await settle();
    expect([pages.urls, closed()]).toEqual([['https://a.example/'], false]);
    showLink.mockResolvedValueOnce('This layout is read-only');
    click(button('docs/plan.md'));
    expect(closed()).toBe(true);
    await settle();
    expect(showLink).toHaveBeenCalledWith({ kind: 'file', space: { hostId: HOST_A, path: WIDGETS }, path: 'docs/plan.md' });
    expect(row('Item 1').closest('li')!.querySelector('[role="alert"]')!.textContent).toBe('This layout is read-only');
  });

  it('go to the space when the agent’s terminal is gone, and nowhere without a space', () => {
    const gone = item(1, { owner: { ...OWNER, presence: 'gone' } });
    const { showSpace, push } = mount([gone], { spaces: [space(HOST_A, WIDGETS)] });
    open('Item 1');
    click(button('Go to space'));
    expect(showSpace).toHaveBeenCalledWith({ hostId: HOST_A, path: WIDGETS });
    push([gone], { spaces: [] });
    open('Item 1');
    expect(names()).toEqual(['Postpone', 'Done']);
  });
});

describe('it follows the item', () => {
  const typed = async (change: () => void) => {
    // The user reads: the focus is on the heading and stays there.
    const was = document.activeElement;
    change();
    await settle();
    expect(document.activeElement).toBe(was);
  };

  it('as its title, detail and status change', async () => {
    const { push } = mount([item(1, { detail: 'first' })]);
    open('Item 1');
    await screen.findByText('first');
    await typed(() => push([item(1, { title: 'Now this', detail: 'second', status: 'blocked' })]));
    expect(heading().textContent).toBe('Now this');
    expect(popup().querySelector('.tracker-stands')!.textContent).toBe('Blocked');
    await screen.findByText('second');
    expect(screen.queryByText('first')).toBeNull();
  });

  it.each([
    ['item', [item(1)], {}, 'Item 1', "This item isn't in the Tracker any more."],
    ['question', [], { questions: [question(7)], questionsTotal: 1 }, 'Question 7', "This question doesn't wait for an answer any more."],
  ] as const)('and says so when the %s goes, and follows it if it is listed again', async (_what, items, patch, title, text) => {
    const { push } = mount([...items], patch as Partial<HostView>);
    open(title);
    expect(says()).toBe('');
    await typed(() => push([]));
    expect(says()).toBe(text);
    expect(popup().textContent).toContain(title);
    expect(names()).toEqual([]);
    push([...items], patch as Partial<HostView>);
    expect(says()).toBe('');
    expect(names()).toContain('Go to terminal');
    fireEvent.keyDown(document.activeElement!, { key: 'Escape' });
    expect(closed()).toBe(true);
  });

  it('does not call a question gone that its host has no room to list, and lets it come back', async () => {
    const asked = question(7);
    const { push } = mount([], { questions: [asked], questionsTotal: 1 });
    open('Question 7');
    await typed(() => push([], { questions: [question(3)], questionsTotal: 2 }));
    expect(says()).toBe("mini has more questions than it can list, so this one isn't shown now. It may still wait for you.");
    expect(names()).toEqual([]);
    push([], { questions: [asked], questionsTotal: 1 });
    expect(says()).toBe('');
    expect(names()).toContain('Answer on the panel');
    push([], { questions: [question(3)], questionsTotal: 1 });
    expect(says()).toBe("This question doesn't wait for an answer any more.");
  });

  it('nor an item while its list could not be sent, nor anything while the host is away', () => {
    const { push } = mount([item(1)]);
    open('Item 1');
    push([], { trackerUnsent: true });
    expect(says()).toBe("The newest list of mini couldn't be sent, so this item isn't shown now. It may still be open.");
    push([], { connection: DROPPED });
    expect(says()).toBe('mini is offline. This is how it was.');
    push([item(1)]);
    expect(says()).toBe('');
  });

  it('keeps the focus in it when the detail with the focused link is replaced, and takes it from nowhere else', async () => {
    const { push } = mount([item(1, { detail: '[first](https://a.example/1)' })]);
    open('Item 1');
    const link = (await screen.findByText('first')).closest('a')!;
    act(() => link.focus());
    push([item(1, { detail: '[second](https://a.example/2)' })]);
    await screen.findByText('second');
    expect(document.activeElement).toBe(heading());
    act(() => button('Done').focus());
    push([item(1, { detail: '[third](https://a.example/3)' })]);
    await screen.findByText('third');
    expect(document.activeElement).toBe(button('Done'));
    fireEvent.keyDown(document.activeElement!, { key: 'Escape' });
    expect(closed()).toBe(true);
  });

  it('has the links of the detail as plain text once the item has gone, and back with it; an offline host changes none', async () => {
    const one = item(1, { detail: 'See [the page](https://a.example/1).' });
    const { push, pages } = mount([one]);
    open('Item 1');
    const link = (await screen.findByText('the page')).closest('a')!;
    act(() => link.focus());
    push([]);
    const detail = popup().querySelector('.tracker-detail')!;
    expect(detail.textContent).toContain('See the page.');
    expect(detail.querySelector('a')).toBeNull();
    expect(document.activeElement).toBe(heading());
    fireEvent.click(screen.getByText(/the page/));
    await settle();
    expect(pages.urls).toEqual([]);
    push([one], { connection: DROPPED });
    fireEvent.click(screen.getByText('the page'));
    await settle();
    expect(pages.urls).toEqual(['https://a.example/1']);
  });

  it.each([
    ['waiting', item(1), {}, 'Item 1', [/^Postpone: mini is offline/, /^Done: mini is offline/]],
    ['to-do', item(1, { status: 'todo' }), {}, 'Item 1', [/^Start: mini is offline/, /^Postpone: /, /^Done: /]],
    ['question', null, { questions: [question(7)], questionsTotal: 1 }, 'Question 7', [/^Answer on the panel: mini is offline/]],
  ] as const)('and says so while the host of a %s is away, with every action off', async (_what, one, patch, title, buttons) => {
    const items = one === null ? [] : [one];
    const { push, actions, showQuestion } = mount(items, patch as Partial<HostView>);
    open(title);
    await typed(() => push(items, { ...(patch as Partial<HostView>), connection: DROPPED }));
    expect(says()).toBe('mini is offline. This is how it was.');
    expect(names()).toHaveLength(buttons.length);
    for (const name of buttons) {
      expect(off(button(name))).toBe(true);
      click(button(name));
    }
    expect([actions.itemCalls, showQuestion.mock.calls, closed()]).toEqual([[], [], false]);
    push(items, patch as Partial<HostView>);
    expect(says()).toBe('');
    expect(names()).toContain('Go to terminal');
  });

  it('closes the times to postpone to when it is finished meanwhile', () => {
    const { push } = mount([item(1)]);
    open('Item 1');
    act(() => button('Postpone').focus());
    click(button('Postpone'));
    push([item(1, { status: 'done', doneBy: 'agent' })]);
    expect(within(popup()).queryByRole('group', { name: /^Postpone/ })).toBeNull();
    expect(document.activeElement).toBe(heading());
  });

  it('and when another of its buttons is pressed', () => {
    mount([item(1)]);
    open('Item 1');
    click(button('Postpone'));
    expect(within(popup()).queryByRole('group', { name: /^Postpone/ })).not.toBeNull();
    click(button('Done'));
    expect(within(popup()).queryByRole('group', { name: /^Postpone/ })).toBeNull();
  });

  it('is opened by nothing but a press, and what arrives does not touch it', async () => {
    const { push } = mount([]);
    push([item(1)]);
    expect(closed()).toBe(true);
    open('Item 1');
    await typed(() => push([item(1), item(2)], { questions: [question(7)], questionsTotal: 1 }));
    expect(heading().textContent).toBe('Item 1');
  });
});

describe('it closes', () => {
  it.each(['rail', 'tile'] as const)('with ×, Escape or a press beside it, and the focus goes back to the row in the %s', (where) => {
    mount([item(1), item(2)], {}, where);
    for (const close of [
      () => click(button('Close')),
      () => fireEvent.keyDown(heading(), { key: 'Escape' }),
      () => {
        const backdrop = popup().parentElement!;
        fireEvent.mouseDown(backdrop, { detail: 1 });
        fireEvent.mouseUp(backdrop, { detail: 1 });
        fireEvent.click(backdrop, { detail: 1 });
      },
    ]) {
      open('Item 1');
      close();
      expect(closed()).toBe(true);
      expect(document.activeElement).toBe(row('Item 1'));
    }
  });

  it.each(['rail', 'tile'] as const)('gives the focus to the row in the %s that moved to another group', (where) => {
    const { push } = mount([item(1), item(2)], {}, where);
    open('Item 1');
    const pressed = row('Item 1');
    push([item(1, { status: 'todo' }), item(2)]);
    expect(pressed.isConnected).toBe(false);
    click(button('Close'));
    expect(document.activeElement).toBe(row('Item 1'));
  });

  it('gives the focus to the header when the row has gone', () => {
    const { push } = mount([item(1), item(2)]);
    open('Item 1');
    push([item(2)]);
    click(button('Close'));
    expect(document.activeElement).toBe(screen.getByRole('button', { name: /^Tracker/ }));
  });

  it('not by the second half of the double click that opened it, on whatever is there', () => {
    const { actions } = mount([item(1)]);
    open('Item 1');
    const backdrop = popup().parentElement!;
    fireEvent.mouseDown(backdrop, { detail: 2 });
    fireEvent.mouseUp(backdrop, { detail: 2 });
    fireEvent.click(backdrop, { detail: 2 });
    fireEvent.click(button('Done'), { detail: 2 });
    expect([closed(), actions.itemCalls]).toEqual([false, []]);
    click(button('Done'));
    expect(actions.itemCalls).toHaveLength(1);
  });

  it('and that double click leaves the popup where the user put it', () => {
    mount([item(1)]);
    open('Item 1');
    const place = () => popup().style.cssText;
    const own = place();
    fireEvent.keyDown(button('Move or resize'), { key: 'ArrowRight' });
    const moved = place();
    expect(moved).not.toBe(own);
    click(button('Close'));
    open('Item 1');
    const title = screen.getByRole('heading', { name: 'Item 1' });
    fireEvent.click(title, { detail: 2 });
    fireEvent.doubleClick(title, { detail: 2 });
    expect(place()).toBe(moved);
    // One the user makes in the popup puts it back.
    fireEvent.click(title, { detail: 1 });
    fireEvent.click(title, { detail: 2 });
    fireEvent.doubleClick(title, { detail: 2 });
    expect(place()).toBe(own);
  });

  it('keeps Tab in it', () => {
    mount([item(1)]);
    open('Item 1');
    act(() => button('Move or resize').focus());
    fireEvent.keyDown(document.activeElement!, { key: 'Tab' });
    expect(document.activeElement).toBe(button('Close'));
    fireEvent.keyDown(document.activeElement!, { key: 'Tab', shiftKey: true });
    expect(document.activeElement).toBe(button('Move or resize'));
  });
});

it('is moved and resized as the other popups, and stays where it was left', () => {
  vi.spyOn(Element.prototype, 'getBoundingClientRect').mockReturnValue({ left: 100, top: 100, width: 600, height: 300, right: 700, bottom: 400 } as DOMRect);
  mount([item(1)]);
  open('Item 1');
  fireEvent.keyDown(button('Move or resize'), { key: 'ArrowRight', altKey: true });
  expect(popup().style.left).toBe('110px');
  click(button('Close'));
  open('Item 1');
  expect(popup().style.left).toBe('110px');
  fireEvent.keyDown(button('Move or resize'), { key: 'Home' });
  expect(popup().style.left).toBe('');
});
