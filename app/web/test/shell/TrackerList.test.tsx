import { act, fireEvent, render, screen, within } from '@testing-library/react';
import type { ReactNode } from 'react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { HostView, TrackerItem } from '../../src/model/hosts';
import type { HoldReason } from '../../src/model/panelThreads';
import { TrackerSection } from '../../src/shell/TrackerSection';
import { reveal, scrollFor } from '../../src/shell/trackerHold';
import { MemoryOpenUrlPort } from '../support/memoryOpenUrlPort';
import { MemoryTerminalActionPort } from '../support/memoryTerminalActionPort';
import { HOST_A, HOST_B, agent, space, terminal } from '../support/snapshots';
import { AGENT, NOW, OWNER, WIDGETS, codex, item, question, startOf, trackerHost } from '../support/trackerItems';

vi.mock('../../src/shell/trackerHold', async (load) => {
  const real = await load<typeof import('../../src/shell/trackerHold')>();
  return { ...real, reveal: vi.fn(real.reveal) };
});

const DROPPED = { kind: 'dropped', reason: 'connection closed', detail: null, retryInMs: 4000 } as const;

function mount(tracker: TrackerItem[], patch: Partial<HostView> = {}) {
  const actions = new MemoryTerminalActionPort();
  const pages = new MemoryOpenUrlPort();
  const showTerminal = vi.fn();
  const showSpace = vi.fn();
  const showQuestion = vi.fn();
  const showLink = vi.fn(async (): Promise<string | null> => null);
  let idleSince: (() => number | undefined) | undefined;
  const section = (hosts: HostView[], before: ReactNode = null) => (
    <>{before}<TrackerSection
      hosts={hosts}
      port={actions}
      openUrlPort={pages}
      onShowTerminal={showTerminal}
      onShowSpace={showSpace}
      onShowQuestion={showQuestion}
      onShowLink={showLink}
      idleSince={idleSince}
      now={() => NOW}
    /></>
  );
  const view = render(section([trackerHost(tracker, patch)]));
  const hosts = (next: HostView[], before?: ReactNode) => view.rerender(section(next, before));
  return {
    actions, pages, showTerminal, showSpace, showQuestion, showLink, hosts,
    push: (next: TrackerItem[], over: Partial<HostView> = {}) => hosts([trackerHost(next, over)]),
    idle: (since: number) => { idleSince = () => since; },
  };
}

const tracker = () => screen.queryByRole('region', { name: 'Tracker' });
const header = () => within(tracker()!).getByRole('button', { name: /^Tracker/ });
const group = (name: string) => screen.getByRole('button', { name: new RegExp(`^${name} \\(`) });
const row = (title: string) => screen.getByRole('button', { name: title }).closest('li') as HTMLElement;
const button = (title: string, name: string | RegExp) => within(row(title)).getByRole('button', { name });
const titles = () => [...document.querySelectorAll('.tracker-title')].map((title) => title.textContent);
const off = (element: HTMLElement) => element.getAttribute('aria-disabled') === 'true';
/** A press by Enter or Space: the button has the focus, and the click has no count. */
const key = (element: HTMLElement) => {
  act(() => element.focus());
  fireEvent.click(element, { detail: 0 });
};
const click = (element: HTMLElement) => fireEvent.click(element, { detail: 1 });
const settle = () => act(async () => {});
const said = () => screen.getByRole('status').textContent;

describe('it shows when there is something', () => {
  it('is nothing to see with no items', () => {
    mount([]);
    expect(tracker()).toBeNull();
    expect(document.querySelectorAll('button')).toHaveLength(0);
  });

  it('says that the newest list could not be sent, with the last one and its actions off, and is never empty then', async () => {
    const { actions, push } = mount([item(1)], { trackerUnsent: true });
    expect(tracker()!.textContent).toContain("The newest list of mini couldn't be sent, so what shows may be old.");
    expect(header().textContent).toContain('1 waiting for you');
    const done = button('Item 1', /^Done: The newest list/);
    expect(off(done)).toBe(true);
    click(done);
    push([item(1)]);
    expect(off(button('Item 1', 'Done'))).toBe(false);
    expect(actions.itemCalls).toEqual([]);
    push([], { trackerUnsent: true });
    expect(tracker()!.textContent).toContain("The list of mini couldn't be sent.");
    push([]);
    expect(tracker()).toBeNull();
  });

  it('has the number of items that wait for the user, and the groups that hold any', () => {
    mount([item(1), item(2), item(3, { status: 'todo' }), item(4, { status: 'in_progress' })]);
    expect(header().textContent).toBe('▾Tracker2 waiting for you');
    const names = [...document.querySelectorAll('h3')].map((heading) => heading.textContent);
    expect(names).toEqual(['▾Waiting for you (2)', '▾To do (1)', '▸In progress (1)']);
    expect(titles()).toEqual(['Item 1', 'Item 2', 'Item 3']);
  });

  it('has no number when none waits, and a closed group of what is done', () => {
    mount([item(1, { status: 'done', doneBy: 'agent' })]);
    expect(header().textContent).toBe('▾Tracker');
    expect(titles()).toEqual([]);
    click(group('Done'));
    expect(row('Item 1').textContent).toContain('Done by an agent');
  });

  it('keeps what the user folded when the items go and others come', () => {
    const { push } = mount([item(1), item(2, { status: 'blocked' })]);
    click(group('Waiting for you'));
    click(group('Blocked'));
    push([]);
    expect(tracker()).toBeNull();
    push([item(3), item(4, { status: 'blocked' })]);
    expect(titles()).toEqual(['Item 4']);
    click(header());
    push([item(3), item(5)]);
    expect(header().getAttribute('aria-expanded')).toBe('false');
    expect(document.querySelector<HTMLElement>('.tracker-body')?.hidden).toBe(true);
  });
});

describe('detail is safe Markdown', () => {
  const TITLE = 'Review <b>this</b> & [that](https://example.com)';
  const DETAIL = 'Two **parts**.\n\n<script>alert(1)</script><img src=x onerror=alert(1)>\n\n[the page](https://example.com/plan) [other](javascript:alert(1))';

  it('shows the title as text and the detail without HTML, its links through the browser', async () => {
    const { pages } = mount([item(1, { title: TITLE, detail: DETAIL })]);
    expect(titles()).toEqual([TITLE]);
    expect(document.querySelector('.tracker-detail')).toBeNull();
    click(screen.getByRole('button', { name: TITLE }));
    expect((await screen.findByText('parts')).tagName).toBe('STRONG');
    const detail = document.querySelector('.tracker-detail')!;
    expect(detail.querySelector('script, img, b')).toBeNull();
    for (const link of detail.querySelectorAll('a')) fireEvent.click(link);
    expect(pages.urls).toEqual(['https://example.com/plan']);
  });

  it('draws a changed detail anew and stays open, with the old text until then', async () => {
    const { push } = mount([item(1, { detail: 'first' })]);
    click(screen.getByRole('button', { name: 'Item 1' }));
    await screen.findByText('first');
    push([item(1, { detail: 'second' })]);
    expect(screen.queryByText('first')).not.toBeNull();
    await screen.findByText('second');
    expect(screen.queryByText('first')).toBeNull();
    click(screen.getByRole('button', { name: 'Item 1' }));
    expect(document.querySelector('.tracker-detail')).toBeNull();
  });
});

describe('start says what happens', () => {
  const TODO = item(1, { status: 'todo' });
  const started = (patch: Parameters<typeof startOf>[0], hold: HoldReason | null = 'blocked') => item(1, { status: 'todo', start: startOf(patch, { hold }) });

  it('names the agent terminal shown, once however often it is pressed, and shows no terminal', async () => {
    const { actions, push, showTerminal, showSpace } = mount([TODO]);
    actions.defer();
    const start = button('Item 1', 'Start');
    key(start);
    key(start);
    click(button('Item 1', 'Done'));
    expect(actions.itemCalls).toEqual([{
      hostId: HOST_A, item: '1', action: { type: 'start', terminal: AGENT }, expected: { connectionNumber: '1', instance: 'core-a' },
    }]);
    expect(off(start)).toBe(true);
    expect(document.activeElement).toBe(start);
    actions.resolve();
    await settle();
    push([started({})]);
    expect(within(row('Item 1')).queryByRole('button', { name: 'Start' })).toBeNull();
    // The button went; the focus is still on the row.
    expect(document.activeElement).toBe(button('Item 1', 'Item 1'));
    expect(showTerminal).not.toHaveBeenCalled();
    expect(showSpace).not.toHaveBeenCalled();
  });

  it('can be dropped while it waits, and sent again when that is unsure', async () => {
    const { actions, push } = mount([started({})]);
    expect(row('Item 1').textContent).toContain('Waiting to send');
    click(button('Item 1', 'Drop request'));
    await settle();
    push([started({
      messages: [{ from: 'user', text: 'Start it', atMs: NOW, queuedMs: NOW, delivery: 'unsure' }],
    }, null)]);
    expect(row('Item 1').textContent).toContain('May not have arrived');
    click(button('Item 1', 'Send again'));
    await settle();
    expect(actions.itemCalls.map((call) => call.action)).toEqual([{ type: 'drop_start' }, { type: 'start', terminal: AGENT }]);
  });

  it('says why it was refused, in the row, until the next press', async () => {
    const { actions } = mount([TODO]);
    actions.fail('codex is waiting for an answer in its terminal');
    key(button('Item 1', 'Start'));
    await settle();
    expect(within(row('Item 1')).getByRole('alert').textContent).toBe('codex is waiting for an answer in its terminal');
    expect(document.activeElement).toBe(button('Item 1', 'Start'));
    expect(off(button('Item 1', 'Start'))).toBe(false);
    actions.defer();
    click(button('Item 1', 'Start'));
    expect(screen.queryByRole('alert')).toBeNull();
  });

  it('is off with the host, and keeps saying how it stood', () => {
    const { push } = mount([started({})]);
    push([started({})], { connection: DROPPED });
    expect(row('Item 1').textContent).toContain('Waiting to send');
    expect(off(button('Item 1', /^Drop request/))).toBe(true);
  });

  it('says there is no answer yet when the agent has been idle since', () => {
    const typed = started({
      reached: true, messages: [{ from: 'user', text: 'Start it', atMs: NOW, queuedMs: NOW, delivery: 'sent' }],
    }, null);
    const { push, idle } = mount([typed]);
    expect(row('Item 1').textContent).toContain('Sent to codex');
    idle(NOW - 31_000);
    push([typed]);
    expect(row('Item 1').textContent).toContain('No answer yet');
  });

  it('says so also when nothing else happens in the app', () => {
    vi.useFakeTimers({ now: NOW });
    try {
      const typed = started({
        reached: true, messages: [{ from: 'user', text: 'Start it', atMs: NOW - 10_000, queuedMs: NOW - 10_000, delivery: 'sent' }],
      }, null);
      const since = () => NOW - 10_000;
      render(
        <TrackerSection
          hosts={[trackerHost([typed])]} port={new MemoryTerminalActionPort()} openUrlPort={new MemoryOpenUrlPort()}
          onShowTerminal={vi.fn()} onShowSpace={vi.fn()} onShowQuestion={vi.fn()} onShowLink={vi.fn()} idleSince={since} now={Date.now}
        />,
      );
      expect(row('Item 1').textContent).toContain('Sent to codex');
      act(() => { vi.advanceTimersByTime(21_000); });
      expect(row('Item 1').textContent).toContain('No answer yet');
    } finally {
      vi.useRealTimers();
    }
  });
});

describe('an error belongs to its press', () => {
  it('and goes when the Start did arrive after all', async () => {
    const { actions, push } = mount([item(1, { status: 'todo' })]);
    actions.fail('The connection was lost.');
    click(button('Item 1', 'Start'));
    await settle();
    expect(within(row('Item 1')).getByRole('alert').textContent).toBe('The connection was lost.');
    push([item(1, { status: 'todo', start: startOf({}) })]);
    expect(within(row('Item 1')).queryByRole('alert')).toBeNull();
  });

  it('and to the status the item had then', async () => {
    const { actions, push } = mount([item(1)]);
    actions.fail('no');
    click(button('Item 1', 'Done'));
    await settle();
    expect(screen.getByRole('alert')).toBeTruthy();
    push([item(1, { status: 'done', doneBy: 'agent', statusMs: NOW })]);
    push([item(1, { statusMs: NOW + 1 })]);
    expect(screen.queryByRole('alert')).toBeNull();
  });
});

describe('only the newest press of a row counts', () => {
  const page = { links: [{ url: 'https://a.example/' }] };
  const link = () => button('Item 1', 'a.example');
  function slowPages(pages: MemoryOpenUrlPort): ((done?: false) => void)[] {
    const answers: ((done?: false) => void)[] = [];
    pages.openUrl = () => new Promise((answer) => { answers.push(answer); });
    return answers;
  }
  const alert = () => within(row('Item 1')).queryByRole('alert')?.textContent;

  it.each(['refused', 'done'])('when an older Done is %s only after a newer one', async (how) => {
    const { actions, push } = mount([item(1), item(2)]);
    actions.defer();
    key(button('Item 1', 'Done'));
    push([item(1, { statusMs: NOW - 5 }), item(2)]);
    key(button('Item 1', 'Done'));
    await act(async () => (how === 'done' ? actions.resolve() : actions.reject('Old')));
    expect(alert()).toBeUndefined();
    // The newer one is still out: its buttons stay off, and the focus goes on once it is done.
    expect(off(button('Item 1', 'Done'))).toBe(true);
    await act(async () => actions.resolve());
    expect(off(button('Item 1', 'Done'))).toBe(false);
    push([item(2)]);
    expect(document.activeElement).toBe(button('Item 2', 'Done'));
  });

  it('when a page does not open only after a Done that is out, or was refused', async () => {
    const { actions, pages, push } = mount([item(1, page)]);
    const answers = slowPages(pages);
    actions.defer();
    click(link());
    push([item(1, { ...page, statusMs: NOW - 5 })]);
    click(link());
    click(button('Item 1', 'Done'));
    await act(async () => answers[0]!(false));
    await act(async () => answers[1]!(false));
    expect(off(button('Item 1', 'Done'))).toBe(true);
    expect(alert()).toBeUndefined();
    click(link());
    await act(async () => actions.reject('No reply'));
    await act(async () => answers[2]!(false));
    expect(alert()).toContain("Couldn't open");
    click(link());
    click(button('Item 1', 'Done'));
    await act(async () => actions.reject('No reply'));
    await act(async () => answers[3]!());
    expect(alert()).toBe('No reply');
  });

  it('and what a link into a space ended with shows in its row, until one works', async () => {
    const { showLink } = mount([item(1, { links: [{ file: 'docs/plan.md' }] })]);
    showLink.mockResolvedValueOnce('This layout is read-only');
    await act(async () => click(button('Item 1', 'docs/plan.md')));
    expect(showLink).toHaveBeenCalledWith({ kind: 'file', space: { hostId: HOST_A, path: WIDGETS }, path: 'docs/plan.md' });
    expect(alert()).toBe('This layout is read-only');
    await act(async () => click(button('Item 1', 'docs/plan.md')));
    expect(alert()).toBeUndefined();
  });

  it('and a link into a space that is offline is off, a web page not', async () => {
    const { showLink, pages } = mount([item(1, { links: [{ file: 'a.md' }, { url: 'https://a.example/' }] })], { connection: DROPPED, spacesLive: false });
    const link = button('Item 1', 'a.md: mini is offline');
    expect(off(link)).toBe(true);
    click(link);
    click(button('Item 1', 'a.example'));
    await settle();
    expect(showLink).not.toHaveBeenCalled();
    expect(pages.urls).toEqual(['https://a.example/']);
  });

  it('and of two pages', async () => {
    const { pages } = mount([item(1, page)]);
    const answers = slowPages(pages);
    click(link());
    click(link());
    await act(async () => answers[1]!(false));
    await act(async () => answers[0]!());
    expect(alert()).toContain("Couldn't open");
  });

  it('and goes with its item, as what was open does: another one may get its ID', async () => {
    const { actions, push } = mount([item(1, { detail: 'More' }), item(2)]);
    actions.fail('No reply');
    click(button('Item 1', 'Done'));
    await settle();
    click(screen.getByRole('button', { name: 'Item 1' }));
    expect(alert()).toBe('No reply');
    push([item(2)]);
    push([item(1, { detail: 'More' }), item(2)]);
    expect(alert()).toBeUndefined();
    expect(row('Item 1').dataset['open']).toBeUndefined();
  });
});

it('reads the clock only while there are items', () => {
  vi.useFakeTimers({ now: NOW });
  try {
    const { push } = mount([]);
    expect(vi.getTimerCount()).toBe(0);
    push([item(1)]);
    expect(vi.getTimerCount()).toBe(1);
    push([]);
    expect(vi.getTimerCount()).toBe(0);
  } finally {
    vi.useRealTimers();
  }
});

it('measures only what is in sight of a long list, open details or not', async () => {
  const many = (title = 'Item 1') => Array.from({ length: 300 }, (_, n) => item(n + 1, { detail: `Text ${n + 1}`, ...(n === 0 ? { title } : {}) }));
  const { push } = mount(many());
  for (const id of [291, 292, 293]) click(screen.getByText(`Item ${id}`));
  await screen.findByText('Text 293');
  fireEvent.pointerOver(screen.getByText('Item 299'));
  const all = [...document.querySelectorAll('[data-place]')];
  const measured = vi.spyOn(Element.prototype, 'getBoundingClientRect').mockImplementation(function (this: Element) {
    const top = all.includes(this) ? 20 * all.indexOf(this) - 5_700 : 0;
    return { top, bottom: top + 20, height: 20 } as DOMRect;
  });
  try {
    push(many('Changed'));
    expect(measured.mock.calls.length).toBeGreaterThan(5);
    expect(measured.mock.calls.length).toBeLessThan(40);
  } finally {
    measured.mockRestore();
  }
});

describe('the owner is as it is now', () => {
  const TODO = (presence: 'here' | 'moved' | 'other_program' | 'gone') => item(1, { status: 'todo', owner: { ...OWNER, presence } });

  it.each([
    ['moved', 'codex moved to another space'],
    ['other_program', 'codex is gone; another program runs there'],
    ['gone', 'codex is gone'],
  ] as const)('an agent that is %s can not be started, and the row says so', (presence, text) => {
    const { actions } = mount([TODO(presence)]);
    expect(row('Item 1').textContent).toContain(`widgets · ${text} · 12 min`);
    const start = button('Item 1', `Start: ${text}`);
    expect(off(start)).toBe(true);
    expect(start.title).toBe(text);
    click(start);
    expect(actions.itemCalls).toEqual([]);
    expect(off(button('Item 1', 'Done'))).toBe(false);
  });

  it('is off with the reason the agent takes no text now', () => {
    const refusing = { ...codex, promptRefusal: 'codex takes no text now' };
    const { push } = mount([TODO('here')]);
    expect(row('Item 1').textContent).toContain('codex, idle');
    push([TODO('here')], { spaces: [space(HOST_A, WIDGETS, [{ ...refusing, agent: agent('working') }])] });
    expect(row('Item 1').textContent).toContain('codex, working');
    expect(off(button('Item 1', 'Start: codex takes no text now'))).toBe(true);
  });

  it('names the host when there are more', () => {
    const { hosts } = mount([]);
    const other = { ...trackerHost([item(1, { space: '/src/gadgets', owner: null })]), name: 'studio', hostId: HOST_B, spaces: [] };
    hosts([trackerHost([]), other]);
    expect(row('Item 1').textContent).toContain('gadgets · studio · agent unknown · 12 min');
    expect(within(row('Item 1')).queryByRole('button', { name: /gadgets/ })).toBeNull();
    const line = row('Item 1').querySelector<HTMLElement>('.tracker-line')!;
    expect(line.title).toContain("This space isn't there any more");
  });
});

describe('the second half of a double click', () => {
  const second = (element: Element) => fireEvent.click(element, { detail: 2 });

  it('does nothing in the list, whatever is under it by then', async () => {
    const { actions, pages, push, showTerminal } = mount([
      item(1, { detail: '[a](https://a.example/)', links: [{ url: 'https://b.example/' }] }), item(2, { status: 'todo' }), item(3, { status: 'todo', start: startOf({}) }),
    ]);
    click(screen.getByRole('button', { name: 'Item 1' }));
    const link = await screen.findByRole('link', { name: 'a' });
    second(link);
    for (const one of [...row('Item 1').querySelectorAll('button'), ...row('Item 2').querySelectorAll('button'), ...row('Item 3').querySelectorAll('button'), group('To do')]) second(one);
    await settle();
    expect([actions.itemCalls, pages.urls, showTerminal.mock.calls]).toEqual([[], [], []]);
    expect(row('Item 1').hasAttribute('data-open')).toBe(true);
    expect(titles()).toHaveLength(3);
    click(link);
    click(button('Item 2', 'Start'));
    await settle();
    expect(pages.urls).toEqual(['https://a.example/']);
    push([item(1)]);
    // By key every press counts, however soon.
    key(button('Item 1', 'Done'));
    await settle();
    expect(actions.itemCalls.map(({ item: id, action }) => [id, action.type])).toEqual([['2', 'start'], ['1', 'done']]);
  });

  it('nor on a space the list has made room for', () => {
    const chosen = vi.fn();
    render(
      <nav>
        <button type="button" onClick={chosen}>space</button>
        <TrackerSection
          hosts={[trackerHost([item(1)])]} port={new MemoryTerminalActionPort()} openUrlPort={new MemoryOpenUrlPort()}
          onShowTerminal={vi.fn()} onShowSpace={vi.fn()} onShowQuestion={vi.fn()} onShowLink={vi.fn()} now={() => NOW}
        />
      </nav>,
    );
    const space = screen.getByRole('button', { name: 'space' });
    click(header());
    second(space);
    expect(chosen).not.toHaveBeenCalled();
    click(space);
    second(space);
    expect(chosen).toHaveBeenCalledTimes(2);
  });
});

describe('done moves on', () => {
  const three = () => [item(1), item(2), item(3)];
  const done = (id: number) => item(id, { status: 'done', doneBy: 'user', statusMs: NOW });

  it.each([
    ['first', 1, 'Item 2'],
    ['middle', 2, 'Item 3'],
    ['last', 3, 'Item 2'],
  ])('by key in the %s row it goes to the next one, else the one before', async (_, id, next) => {
    const { actions, push } = mount(three());
    key(button(`Item ${id}`, 'Done'));
    await settle();
    expect(actions.itemCalls[0]?.action).toEqual({ type: 'done' });
    push(three().map((each) => (each.id === String(id) ? done(id) : each)));
    expect(document.activeElement).toBe(button(next, 'Done'));
    // The key is still down: that is no press of the next row's button.
    const down = new KeyboardEvent('keydown', { key: 'Enter', repeat: true, bubbles: true, cancelable: true });
    document.activeElement!.dispatchEvent(down);
    expect(down.defaultPrevented).toBe(true);
  });

  it('goes to the header from the only row', async () => {
    const { push } = mount([item(1)]);
    key(button('Item 1', 'Done'));
    await settle();
    push([done(1)]);
    expect(document.activeElement).toBe(header());
  });

  it('takes no focus after a press with the pointer', async () => {
    const { push } = mount(three());
    click(button('Item 1', 'Done'));
    await settle();
    push([done(1), item(2), item(3)]);
    expect(document.activeElement).toBe(document.body);
  });

  it('leaves the focus where the user has put it since', async () => {
    const { push } = mount(three());
    render(<input aria-label="elsewhere" />);
    key(button('Item 1', 'Done'));
    await settle();
    act(() => screen.getByLabelText('elsewhere').focus());
    push([done(1), item(2), item(3)]);
    expect(document.activeElement).toBe(screen.getByLabelText('elsewhere'));
  });

  it('leaves the focus with a box that opens in the same moment', async () => {
    const { hosts } = mount(three());
    key(button('Item 1', 'Done'));
    await settle();
    hosts([trackerHost([done(1), item(2), item(3)])], <input aria-label="box" autoFocus />);
    expect(document.activeElement).toBe(screen.getByLabelText('box'));
  });

  it('never puts the focus on another item\'s button when an agent closed this one', () => {
    const { push } = mount(three());
    act(() => button('Item 1', 'Done').focus());
    push([item(2), item(3)]);
    expect(document.activeElement).toBe(header());
  });

  it('nor once the user\'s own Done is over', async () => {
    const { push } = mount(three());
    key(button('Item 1', 'Done'));
    await settle();
    push([done(1), item(2), item(3)]);
    const again = item(1, { statusMs: NOW + 1 });
    push([item(2), item(3), again]);
    act(() => button('Item 1', 'Done').focus());
    push([item(2), item(3), done(1)]);
    expect(document.activeElement).toBe(header());
  });

  it('goes to the header after a press with the pointer on the button that has the focus', async () => {
    const { push } = mount(three());
    act(() => button('Item 1', 'Done').focus());
    click(button('Item 1', 'Done'));
    await settle();
    push([done(1), item(2), item(3)]);
    expect(document.activeElement).toBe(header());
  });

  it('keeps the row and says why when it is refused', async () => {
    const { actions, push } = mount(three());
    actions.fail('the item is gone');
    key(button('Item 2', 'Done'));
    await settle();
    expect(within(row('Item 2')).getByRole('alert').textContent).toBe('the item is gone');
    expect(document.activeElement).toBe(button('Item 2', 'Done'));
    // It is no longer on its way out, so what an agent does later moves the focus to no other Done.
    push([item(1), item(3)]);
    expect(document.activeElement).toBe(header());
  });
});

it('reopen puts it back, or says why not', async () => {
  const { actions, push } = mount([item(1, { status: 'done', doneBy: 'user' })]);
  click(group('Done'));
  expect(row('Item 1').textContent).toContain('Done by you');
  actions.fail('the item is gone');
  key(button('Item 1', 'Reopen'));
  await settle();
  expect(screen.getByRole('alert').textContent).toBe('the item is gone');
  actions.defer();
  key(button('Item 1', 'Reopen'));
  actions.resolve();
  await settle();
  expect(actions.itemCalls.map((call) => call.action)).toEqual([{ type: 'reopen' }, { type: 'reopen' }]);
  push([item(1, { statusMs: NOW })]);
  expect(titles()).toEqual(['Item 1']);
  expect(screen.queryByRole('alert')).toBeNull();
  expect(document.activeElement).toBe(header());
});

it('an offline host has its rows dimmed and their buttons off', () => {
  const { actions, pages } = mount(
    [item(1, { status: 'todo', links: [{ url: 'https://example.com/a' }] }), item(2, { status: 'done', doneBy: 'agent' })],
    { connection: DROPPED },
  );
  click(group('Done'));
  expect(row('Item 1').dataset['dimmed']).toBe('true');
  for (const [title, name] of [['Item 1', 'Start'], ['Item 1', 'Done'], ['Item 2', 'Reopen']] as const) {
    const action = button(title, `${name}: mini is offline`);
    expect(off(action)).toBe(true);
    click(action);
  }
  expect(actions.itemCalls).toEqual([]);
  click(button('Item 1', 'example.com'));
  expect(pages.urls).toEqual(['https://example.com/a']);
});

it('shows the items of an offline host and counts only the others, as the Dock does', () => {
  const { hosts } = mount([item(1)]);
  const studio = (patch: Partial<HostView>) => ({ ...trackerHost([item(1, { title: 'Elsewhere' })], patch), name: 'studio', hostId: HOST_B });
  hosts([trackerHost([item(1)]), studio({})]);
  expect(header().textContent).toContain('2 waiting for you');
  for (const away of [{ connection: DROPPED }, { spacesLive: false }]) {
    hosts([trackerHost([item(1)]), studio(away)]);
    expect(header().textContent).toContain('1 waiting for you');
    expect(row('Elsewhere').dataset['dimmed']).toBe('true');
    expect(row('Item 1').dataset['dimmed']).toBeUndefined();
  }
});

it('the number is announced when it changes, and only then', () => {
  const { push } = mount([item(1)]);
  const live = screen.getByRole('status');
  expect(said()).toBe('');
  push([item(1), item(2, { status: 'todo' })]);
  expect(said()).toBe('');
  push([item(1), item(2)]);
  expect(said()).toBe('Tracker: 2 waiting for you');
  push([]);
  expect(said()).toBe('Tracker: 0 waiting for you');
  push([item(3)]);
  expect(said()).toBe('Tracker: 1 waiting for you');
  // One region throughout: a new one with text in it isn't read out.
  expect(screen.getByRole('status')).toBe(live);
});

it('a place that can not be scrolled to is made up for with room', () => {
  expect(scrollFor(40, 100)).toEqual({ scrollTop: 40, above: 0, below: 0 });
  expect(scrollFor(-30, 100)).toEqual({ scrollTop: 0, above: 30, below: 0 });
  expect(scrollFor(130, 100)).toEqual({ scrollTop: 130, above: 0, below: 30 });
});

it('shows no terminal ID', () => {
  mount([item(1, { status: 'todo' })], { spaces: [space(HOST_A, WIDGETS, [terminal(AGENT, 'agent')])] });
  expect(tracker()!.outerHTML).not.toContain(AGENT);
});

describe('what the user points at stays', () => {
  const done = (title: string) => button(title, 'Done');
  const shown = vi.mocked(reveal);

  beforeEach(() => {
    // jsdom has no layout: a part is as high as its text is long.
    vi.spyOn(HTMLElement.prototype, 'offsetHeight', 'get').mockImplementation(function (this: HTMLElement) {
      return this.textContent!.length;
    });
    shown.mockClear();
  });
  afterEach(() => {
    vi.restoreAllMocks();
  });

  it('when a detail comes to an item opened long before', async () => {
    const { push } = mount([item(1), item(2)]);
    click(screen.getByRole('button', { name: 'Item 1' }));
    fireEvent.pointerOver(done('Item 2'));
    push([item(1, { detail: 'More' }), item(2)]);
    await screen.findByText('More');
    expect(shown).not.toHaveBeenCalled();
    // What the user opens now is shown.
    push([item(1), item(2, { detail: 'Much' })]);
    click(screen.getByRole('button', { name: 'Item 2' }));
    await screen.findByText('Much');
    expect(shown.mock.calls.map(([, place]) => place)).toContain(`${HOST_A}:2`);
  });

  it('when a refusal or a failed link comes late, but shows it to who is still there', async () => {
    const { actions, pages } = mount([item(1, { links: [{ url: 'https://a.example/' }] }), item(2)]);
    actions.defer();
    click(done('Item 1'));
    fireEvent.pointerOver(done('Item 2'));
    await act(async () => actions.reject('No reply'));
    expect(within(row('Item 1')).getByRole('alert').textContent).toBe('No reply');
    let opened: (done: false) => void = () => {};
    pages.openUrl = () => new Promise((answer) => { opened = answer; });
    fireEvent.pointerOver(button('Item 1', 'a.example'));
    click(button('Item 1', 'a.example'));
    act(() => done('Item 2').focus());
    await act(async () => opened(false));
    expect(within(row('Item 1')).getByRole('alert').textContent).toContain("Couldn't open");
    expect(shown).not.toHaveBeenCalled();
    act(() => done('Item 2').blur());
    click(done('Item 1'));
    shown.mockClear();
    await act(async () => actions.reject('No'));
    expect(shown.mock.calls.map(([, place]) => place)).toEqual([`${HOST_A}:1`]);
  });

  it('or a press on what an agent put there in its place does nothing for a moment', async () => {
    let at = 5_000;
    vi.spyOn(performance, 'now').mockImplementation(() => at);
    const { actions, push } = mount([item(1), item(2), item(3), item(4)]);
    fireEvent.pointerOver(done('Item 2'));
    fireEvent.pointerMove(done('Item 2'), { clientX: 40, clientY: 100 });
    push([item(1), item(3), item(4)]);
    at += 100;
    fireEvent.click(done('Item 3'), { detail: 1, clientX: 45, clientY: 106 });
    expect(actions.itemCalls).toEqual([]);
    // One a row further on was meant for that one.
    const folded = () => group('Waiting for you').getAttribute('aria-expanded');
    fireEvent.click(group('Waiting for you'), { detail: 1, clientX: 40, clientY: 60 });
    expect(folded()).toBe('false');
    fireEvent.click(group('Waiting for you'), { detail: 1, clientX: 40, clientY: 60 });
    expect(folded()).toBe('true');
    key(done('Item 4'));
    fireEvent.pointerOver(done('Item 3'));
    at += 301;
    click(done('Item 3'));
    await settle();
    expect(actions.itemCalls.map(({ item: id }) => id)).toEqual(['4', '3']);
    // The user's own Done is no such thing: closing several in a row works.
    push([item(1)]);
    push([item(1), item(5)]);
    fireEvent.pointerOver(done('Item 1'));
    at += 1_000;
    click(done('Item 1'));
    await settle();
    push([item(5)]);
    click(done('Item 5'));
    expect(actions.itemCalls.at(-1)?.item).toBe('5');
  });
});

describe('the section keeps its height while the user is in the rail', () => {
  /** Every row makes the section 50 px taller; jsdom has no layout of its own. */
  function inRail(tracker: TrackerItem[], port = new MemoryTerminalActionPort()) {
    vi.spyOn(HTMLElement.prototype, 'offsetHeight', 'get').mockImplementation(function (this: HTMLElement) {
      return this.style.height === '' ? this.querySelectorAll('li').length * 50 : Number.parseInt(this.style.height, 10);
    });
    const draw = (items: TrackerItem[]) => (
      <nav>
        <button type="button">space</button>
        <TrackerSection
          hosts={[trackerHost(items)]} port={port} openUrlPort={new MemoryOpenUrlPort()}
          onShowTerminal={vi.fn()} onShowSpace={vi.fn()} onShowQuestion={vi.fn()} onShowLink={vi.fn()} now={() => NOW}
        />
      </nav>
    );
    const view = render(draw(tracker));
    return (items: TrackerItem[]) => view.rerender(draw(items));
  }
  const height = () => document.querySelector<HTMLElement>('.tracker-place')!.style.height;
  const aSpace = () => screen.getByRole('button', { name: 'space' });
  const rail = () => screen.getByRole('navigation');

  afterEach(() => {
    vi.restoreAllMocks();
  });

  it('with the pointer on a space, until it leaves the rail', async () => {
    const push = inRail([item(1)]);
    push([item(1), item(2)]);
    expect(height()).toBe('');
    fireEvent.pointerOver(aSpace());
    push([item(1), item(2), item(3)]);
    expect(height()).toBe('100px');
    expect(header().textContent).toContain('3 waiting for you');
    push([]);
    expect(height()).toBe('100px');
    act(() => { rail().dispatchEvent(new PointerEvent('pointerleave')); });
    await settle();
    expect(height()).toBe('');
  });

  it('with the focus on a space, until that leaves the rail', async () => {
    const push = inRail([item(1)]);
    act(() => aSpace().focus());
    push([item(1), item(2)]);
    expect(height()).toBe('50px');
    act(() => header().focus());
    await settle();
    expect(height()).toBe('50px');
    act(() => header().blur());
    await settle();
    expect(height()).toBe('');
  });

  it('also when a refusal makes a row of the list longer', async () => {
    const port = new MemoryTerminalActionPort();
    inRail([item(1), item(2)], port);
    port.defer();
    click(button('Item 1', 'Done'));
    expect(height()).toBe('');
    fireEvent.pointerOver(button('Item 2', 'Done'));
    await act(async () => port.reject('No reply'));
    expect(within(row('Item 1')).getByRole('alert')).toBeTruthy();
    expect(height()).toBe('100px');
  });

  it.each(['pointer', 'focus'])('and when the refusal comes while the %s is on a space', async (what) => {
    const port = new MemoryTerminalActionPort();
    inRail([item(1)], port);
    vi.spyOn(HTMLElement.prototype, 'offsetHeight', 'get').mockImplementation(function (this: HTMLElement) {
      return this.style.height === '' ? this.textContent!.length : Number.parseInt(this.style.height, 10);
    });
    port.defer();
    click(button('Item 1', 'Done'));
    if (what === 'focus') act(() => aSpace().focus());
    else fireEvent.pointerOver(aSpace());
    const was = document.querySelector<HTMLElement>('.tracker-place')!.offsetHeight;
    vi.mocked(reveal).mockClear();
    await act(async () => port.reject('No reply'));
    expect(height()).toBe(`${was}px`);
    // The reason is scrolled into sight all the same.
    expect(vi.mocked(reveal)).toHaveBeenCalledTimes(1);
  });

  it('also once it is empty, and when an item comes to it then', () => {
    const push = inRail([item(1), item(2)]);
    fireEvent.pointerOver(aSpace());
    push([]);
    push([item(3)]);
    expect(height()).toBe('100px');
  });

  it('not for an open item in a folded tracker', () => {
    const push = inRail([item(1), item(2), item(3)]);
    click(screen.getByRole('button', { name: 'Item 1' }));
    click(header());
    push([item(1), item(2)]);
    expect(height()).toBe('');
  });

  it('nor once the open item in sight has gone and the user is elsewhere', () => {
    vi.spyOn(Element.prototype, 'getBoundingClientRect').mockReturnValue({ top: 0, bottom: 20, height: 20 } as DOMRect);
    const push = inRail([item(1), item(2), item(3)]);
    click(screen.getByRole('button', { name: 'Item 1' }));
    push([item(1), item(2)]);
    expect(height()).toBe('150px');
    push([]);
    expect(height()).toBe('');
  });

  it('knows the pointer again after the list was empty', async () => {
    const push = inRail([item(1), item(2)]);
    const rest = new MouseEvent('pointermove', { bubbles: true, clientX: 5, clientY: 9 });
    fireEvent.pointerOver(button('Item 2', 'Done'));
    fireEvent(button('Item 2', 'Done'), rest);
    push([]);
    const under = vi.fn(() => document.querySelector('.tracker-title'));
    document.elementFromPoint = under;
    push([item(1), item(2)]);
    await settle();
    expect(under).toHaveBeenCalledWith(5, 9);
    Reflect.deleteProperty(document, 'elementFromPoint');
  });

  it('but grows at once for what the user opens in it', () => {
    const push = inRail([item(1), item(2, { status: 'blocked' })]);
    fireEvent.pointerOver(aSpace());
    push([item(1), item(2, { status: 'blocked' }), item(3)]);
    expect(height()).toBe('50px');
    click(group('Blocked'));
    expect(height()).toBe('');
    push([item(1), item(2, { status: 'blocked' })]);
    expect(height()).toBe('150px');
    click(header());
    expect(height()).toBe('');
  });
});

describe('a question an agent waits with (#503)', () => {
  const asked = (patch: Partial<HostView> = {}) => ({ questions: [question(7)], questionsTotal: 1, ...patch });
  const rowButton = () => screen.getByRole('button', { name: /^Question 7/ });

  it('is a row among what waits, with its text plain and no button but itself', () => {
    const { showQuestion } = mount([item(1)], asked({
      questions: [question(7, { text: 'Ship <b>now</b>, or [wait](https://example.com)?' })],
    }));
    const found = screen.getByRole('button', { name: /^Ship <b>now<\/b>/ });
    expect(found.textContent).toBe('Ship <b>now</b>, or [wait](https://example.com)?Question on Release notes · widgets · codex, idle · 1 h');
    expect(within(found.closest('li')!).getAllByRole('button')).toEqual([found]);
    expect(document.querySelector('.tracker-row b, .tracker-row a')).toBeNull();
    expect(header().textContent).toContain('2 waiting for you');
    expect(group('Waiting for you').textContent).toContain('(2)');
    click(found);
    expect(showQuestion).toHaveBeenCalledTimes(1);
    expect(showQuestion.mock.calls[0]?.[0].question.request).toBe('7');
  });

  it('is dimmed with its reason while its host is away, cannot be pressed and does not count', () => {
    const { showQuestion } = mount([], asked({ connection: DROPPED }));
    expect(off(rowButton())).toBe(true);
    expect(rowButton().title).toBe('mini is offline');
    expect(rowButton().textContent).toContain('mini is offline');
    expect(rowButton().closest('li')!.dataset['dimmed']).toBe('true');
    click(rowButton());
    expect(showQuestion).not.toHaveBeenCalled();
    expect(header().textContent).not.toContain('waiting for you');
    expect(group('Waiting for you').textContent).toContain('(0)');
  });

  it('is said as the number changes, and takes no focus as it arrives or goes', () => {
    const { push } = mount([item(1)]);
    push([item(1)], asked());
    expect(said()).toBe('Tracker: 2 waiting for you');
    expect(document.activeElement).toBe(document.body);
    push([item(1)]);
    expect(said()).toBe('Tracker: 1 waiting for you');
    expect(screen.queryByRole('button', { name: /^Question 7/ })).toBeNull();
  });

  it('gives the focus to the header when it was there and is answered', () => {
    const { push } = mount([item(1)], asked());
    act(() => rowButton().focus());
    push([item(1)]);
    expect(document.activeElement).toBe(header());
  });
});
