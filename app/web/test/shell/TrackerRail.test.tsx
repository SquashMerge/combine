/** The Tracker in the rail (#381, #540): one line for each row, of the selected space or of all. */
import { act, fireEvent, render, screen, within } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { HostView, TrackerItem } from '../../src/model/hosts';
import type { SpaceKey } from '../../src/model/space';
import { MemoryOpenUrlPort } from '../support/memoryOpenUrlPort';
import { MemoryTerminalActionPort } from '../support/memoryTerminalActionPort';
import { HOST_A, HOST_B } from '../support/snapshots';
import { TrackerHarness } from '../support/trackerHarness';
import { NOW, WIDGETS, item, question, startOf, trackerHost } from '../support/trackerItems';

const DROPPED = { kind: 'dropped', reason: 'connection closed', detail: null, retryInMs: 4000 } as const;
const OTHER = '/src/other';
const here: SpaceKey = { hostId: HOST_A, path: WIDGETS };
const there: SpaceKey = { hostId: HOST_A, path: OTHER };

function mount(tracker: TrackerItem[], patch: Partial<HostView> = {}, space: SpaceKey | null = here) {
  const actions = new MemoryTerminalActionPort();
  const pages = new MemoryOpenUrlPort();
  const draw = (hosts: HostView[], at: SpaceKey | null) => (
    <nav>
      <button type="button">space</button>
      <TrackerHarness in="rail" hosts={hosts} port={actions} openUrlPort={pages} space={at} />
    </nav>
  );
  const view = render(draw([trackerHost(tracker, patch)], space));
  return {
    actions,
    hosts: (next: HostView[], at = space) => view.rerender(draw(next, at)),
    push: (next: TrackerItem[], over: Partial<HostView> = {}, at = space) => view.rerender(draw([trackerHost(next, over)], at)),
  };
}

const tracker = () => screen.queryByRole('region', { name: 'Tracker' });
const header = () => within(tracker()!).getByRole('button', { name: /^Tracker/ });
const group = (name: string) => screen.getByRole('button', { name: new RegExp(`^${name} \\(`) });
const titles = () => [...document.querySelectorAll('.tracker-open-title')].map((title) => title.textContent);
const row = (title: string) => screen.getByRole('button', { name: new RegExp(`^${title} `) });
const click = (element: HTMLElement) => fireEvent.click(element, { detail: 1 });
const all = () => screen.getByRole('button', { name: 'All' });
const thisSpace = () => screen.getByRole('button', { name: 'This space' });
const said = () => screen.getByRole('status').textContent;
const settle = () => act(async () => {});

afterEach(() => {
  vi.restoreAllMocks();
});

describe('it shows when there is something', () => {
  it('is nothing to see with no items', () => {
    mount([]);
    expect(tracker()).toBeNull();
  });

  it('says that the newest list could not be sent, and is never empty then', () => {
    const { push } = mount([item(1)], { trackerUnsent: true });
    expect(tracker()!.textContent).toContain("The newest list of mini couldn't be sent, so what shows may be old.");
    push([], { trackerUnsent: true }, there);
    expect(tracker()!.textContent).toContain("The list of mini couldn't be sent.");
    push([]);
    expect(tracker()).toBeNull();
  });

  it('has the number of what waits for the user, and the groups that hold any', () => {
    mount([item(1), item(2), item(3, { status: 'todo' }), item(4, { status: 'in_progress' })]);
    expect(header().textContent).toBe('▾Tracker2 waiting for you');
    expect([...document.querySelectorAll('h3')].map((heading) => heading.textContent)).toEqual(['▾Waiting for you (2)', '▾To do (1)', '▸In progress (1)']);
    expect(titles()).toEqual(['Item 1', 'Item 2', 'Item 3']);
  });

  it('keeps what the user folded and chose when the items go and others come', () => {
    const { push } = mount([item(1), item(2, { status: 'blocked' })]);
    click(all());
    click(group('Waiting for you'));
    click(group('Blocked'));
    push([]);
    expect(tracker()).toBeNull();
    push([item(3), item(4, { status: 'blocked' })]);
    expect(titles()).toEqual(['Item 4']);
    expect(all().getAttribute('aria-pressed')).toBe('true');
    click(header());
    push([item(3), item(5)]);
    expect(header().getAttribute('aria-expanded')).toBe('false');
    expect(document.querySelector<HTMLElement>('.tracker-body')?.hidden).toBe(true);
    expect(screen.queryByRole('button', { name: 'All' })).toBeNull();
  });

  it('announces the number when it changes, and only then', () => {
    const { push } = mount([item(1)]);
    const live = screen.getByRole('status');
    expect(said()).toBe('');
    push([item(1), item(2, { status: 'todo' })]);
    expect(said()).toBe('');
    push([item(1)], { questions: [question(7)], questionsTotal: 1 });
    expect(said()).toBe('Tracker: 2 waiting for you');
    push([]);
    expect(said()).toBe('Tracker: 0 waiting for you');
    // One region throughout: a new one with text in it isn't read out.
    expect(screen.getByRole('status')).toBe(live);
  });

  it('counts the items of connected hosts only, as the Dock does, and dims the others', () => {
    const { hosts } = mount([item(1)]);
    const studio = (patch: Partial<HostView>) => ({ ...trackerHost([item(1, { title: 'Elsewhere' })], patch), name: 'studio', hostId: HOST_B });
    click(all());
    hosts([trackerHost([item(1)]), studio({})]);
    expect(header().textContent).toContain('2 waiting for you');
    for (const away of [{ connection: DROPPED }, { spacesLive: false }]) {
      hosts([trackerHost([item(1)]), studio(away)]);
      expect(header().textContent).toContain('1 waiting for you');
      expect(row('Elsewhere').closest('li')!.dataset['dimmed']).toBe('true');
      expect(row('Item 1').closest('li')!.dataset['dimmed']).toBeUndefined();
    }
  });
});

describe('a row is one line', () => {
  it.each([
    ['waiting_on_operator', 'Waiting for you', 'flag'],
    ['todo', 'To do', 'ring'],
    ['in_progress', 'In progress', 'half-ring'],
    ['blocked', 'Blocked', 'bang'],
    ['done', 'Done', 'check'],
  ] as const)('with the glyph of %s, the title and the age', (status, label, glyph) => {
    mount([item(1, { status, title: 'Say <b>yes</b>', doneBy: status === 'done' ? 'user' : null })]);
    if (group(label).getAttribute('aria-expanded') === 'false') click(group(label));
    const line = screen.getByRole('button', { name: /^Say/ });
    expect(line.textContent).toBe('Say <b>yes</b> 12 min');
    expect(line.querySelector('svg')!.dataset['glyph']).toBe(glyph);
    expect(line.title).toContain('widgets · codex, idle');
    expect(line.getAttribute('aria-haspopup')).toBe('dialog');
    expect(within(line.closest('li')!).getAllByRole('button')).toEqual([line]);
  });

  it('with the glyph of a postponed one, and until when in its tooltip', () => {
    mount([item(1, { postponedUntilMs: NOW + 3_600_000 })]);
    click(group('Postponed'));
    expect(row('Item 1').querySelector('svg')!.dataset['glyph']).toBe('dashed-ring');
    expect(row('Item 1').title).toMatch(/until /);
  });

  it('of a question too, whose text is no markup', () => {
    mount([], { questions: [question(7, { text: 'Ship <b>now</b>?' })], questionsTotal: 1 });
    const line = screen.getByRole('button', { name: /^Question: Ship <b>now<\/b>\? 1 h/ });
    expect(line.querySelector('svg')!.dataset['glyph']).toBe('flag');
    expect(line.title).toContain('Question on Release notes');
  });

  it('that names the space only in All, and never a terminal', () => {
    mount([item(1), item(2, { space: OTHER })]);
    expect(row('Item 1').textContent).toBe('Item 1 12 min');
    click(all());
    expect([row('Item 1').textContent, row('Item 2').textContent]).toEqual(['Item 1 widgets 12 min', 'Item 2 other 12 min']);
    expect(tracker()!.outerHTML).not.toContain('term-8');
  });

  it('that says how a Start stands in its tooltip', () => {
    mount([item(1, { status: 'todo', start: startOf({}, { hold: 'blocked' }) })]);
    expect(row('Item 1').title).toContain('Waiting to send');
  });
});

describe('this space or all', () => {
  const both = [item(1), item(2, { space: OTHER }), item(3, { space: OTHER, status: 'todo' })];

  it('starts with the selected space, and the number is of all', () => {
    mount(both);
    expect(thisSpace().getAttribute('aria-pressed')).toBe('true');
    expect(titles()).toEqual(['Item 1']);
    expect(header().textContent).toContain('2 waiting for you');
    click(all());
    expect(titles()).toEqual(['Item 1', 'Item 2', 'Item 3']);
    click(thisSpace());
    expect(titles()).toEqual(['Item 1']);
  });

  it('follows the space the user selects, from the top', () => {
    const { push } = mount(both);
    const body = document.querySelector('.tracker-body')!;
    body.scrollTop = 40;
    push(both, {}, there);
    expect(titles()).toEqual(['Item 2', 'Item 3']);
    expect(body.scrollTop).toBe(0);
    body.scrollTop = 40;
    click(all());
    expect(body.scrollTop).toBe(0);
    // In All another space is no other list.
    body.scrollTop = 40;
    push(both, {}, here);
    expect(body.scrollTop).toBe(40);
  });

  it.each([['another space', there], ['no space', null]])('says that others wait with %s selected, and leads to them', (_name, space) => {
    const { push } = mount([item(1), item(2)], {}, space);
    const line = screen.getByRole('button', { name: 'Nothing here. 2 waiting in others' });
    act(() => line.focus());
    fireEvent.click(line, { detail: 0 });
    expect(titles()).toEqual(['Item 1', 'Item 2']);
    expect(document.activeElement).toBe(all());
    // With none that waits elsewhere there is nothing to lead to.
    click(thisSpace());
    push([item(1, { status: 'todo' })]);
    expect(screen.queryByRole('button', { name: /^Nothing/ })).toBeNull();
    expect(tracker()!.textContent).toContain('Nothing from the agents of this space.');
  });

  it('leaves out questions its host had no room to list, whose space is not known', () => {
    mount([item(1)], { questions: [], questionsTotal: 3 }, there);
    expect(header().textContent).toContain('4 waiting for you');
    expect(screen.getByRole('button', { name: 'Nothing here. 1 waiting in others' })).toBeTruthy();
  });

  it('says nothing of others that are away, whose items do not count', () => {
    mount([item(1)], { connection: DROPPED }, there);
    expect(tracker()!.textContent).toContain('Nothing from the agents of this space.');
  });
});

describe('what arrives, changes or goes', () => {
  it('takes no focus, opens no group and changes no choice', () => {
    const { push } = mount([item(1)]);
    click(group('Waiting for you'));
    const elsewhere = screen.getByRole('button', { name: 'space' });
    act(() => elsewhere.focus());
    push([item(1), item(2), item(3, { space: OTHER })]);
    push([item(3, { space: OTHER, title: 'Changed' })]);
    push([item(1)]);
    expect(document.activeElement).toBe(elsewhere);
    expect(group('Waiting for you').getAttribute('aria-expanded')).toBe('false');
    expect(thisSpace().getAttribute('aria-pressed')).toBe('true');
    expect(screen.queryByRole('dialog')).toBeNull();
  });

  it('gives the focus of a row that goes to the header', () => {
    const { push } = mount([item(1), item(2)]);
    act(() => row('Item 1').focus());
    push([item(2)]);
    expect(document.activeElement).toBe(header());
  });

  it('and one that moves to another group keeps it in its row or gives it to the header', () => {
    const { push } = mount([item(1), item(2)]);
    act(() => row('Item 1').focus());
    push([item(1, { title: 'Item 1 now' }), item(2)]);
    expect(document.activeElement).toBe(row('Item 1 now'));
    push([item(1, { status: 'done', doneBy: 'agent' }), item(2)]);
    expect(document.activeElement).toBe(header());
  });
});

describe('the section keeps its height while the user is in the rail', () => {
  /** Every row makes the section 50 px taller; jsdom has no layout of its own. */
  const inRail = (tracker: TrackerItem[]) => {
    vi.spyOn(HTMLElement.prototype, 'offsetHeight', 'get').mockImplementation(function (this: HTMLElement) {
      return this.style.height === '' ? this.querySelectorAll('li').length * 50 : Number.parseInt(this.style.height, 10);
    });
    return mount(tracker).push;
  };
  const height = () => document.querySelector<HTMLElement>('.tracker-place')!.style.height;
  const aSpace = () => screen.getByRole('button', { name: 'space' });
  const rail = () => screen.getByRole('navigation');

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

  it('also as another space is selected there, with a longer list', () => {
    const items = [item(1), item(2, { space: OTHER }), item(3, { space: OTHER })];
    const push = inRail(items);
    fireEvent.pointerOver(aSpace());
    push(items, {}, there);
    expect(height()).toBe('50px');
  });

  it('also once it is empty, and when an item comes to it then', () => {
    const push = inRail([item(1), item(2)]);
    fireEvent.pointerOver(aSpace());
    push([]);
    push([item(3)]);
    expect(height()).toBe('100px');
  });

  it('knows the pointer again after the list was empty', async () => {
    const push = inRail([item(1), item(2)]);
    const rest = new MouseEvent('pointermove', { bubbles: true, clientX: 5, clientY: 9 });
    fireEvent.pointerOver(row('Item 2'));
    fireEvent(row('Item 2'), rest);
    push([]);
    const under = vi.fn(() => document.querySelector('.tracker-open'));
    document.elementFromPoint = under;
    push([item(1), item(2)]);
    await settle();
    expect(under).toHaveBeenCalledWith(5, 9);
    Reflect.deleteProperty(document, 'elementFromPoint');
  });

  it('but grows at once for what the user opens or chooses in it', () => {
    const items = [item(1), item(2, { status: 'blocked' })];
    const push = inRail(items);
    fireEvent.pointerOver(aSpace());
    push([...items, item(3)]);
    expect(height()).toBe('50px');
    click(group('Blocked'));
    expect(height()).toBe('');
    push([...items, item(3), item(4, { space: OTHER })]);
    push(items);
    expect(height()).toBe('150px');
    click(all());
    expect(height()).toBe('');
    push([item(1)]);
    expect(height()).toBe('100px');
    click(header());
    expect(height()).toBe('');
  });
});

describe('the second half of a double click', () => {
  it('does nothing on a space the list has made room for, nor on a row under the pointer by then', () => {
    mount([item(1)]);
    const space = screen.getByRole('button', { name: 'space' });
    const chosen = vi.fn();
    space.addEventListener('click', chosen);
    click(header());
    fireEvent.click(space, { detail: 2 });
    expect(chosen).not.toHaveBeenCalled();
    click(space);
    fireEvent.click(space, { detail: 2 });
    expect(chosen).toHaveBeenCalledTimes(2);
    click(header());
    fireEvent.click(row('Item 1'), { detail: 2 });
    expect(screen.queryByRole('dialog')).toBeNull();
  });
});
