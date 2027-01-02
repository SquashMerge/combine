// @vitest-environment jsdom
/** #503: postponing a Tracker item. */
import { useLayoutEffect } from 'react';
import { act, cleanup, fireEvent, render, renderHook, screen, within } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { HostView, TrackerItem } from '../../src/model/hosts';
import { fieldTime } from '../../src/model/postpone';
import { DUE_LOOK_MS, useTrackerView } from '../../src/shell/useTrackerView';
import { MemoryOpenUrlPort } from '../support/memoryOpenUrlPort';
import { MemoryTerminalActionPort } from '../support/memoryTerminalActionPort';
import { TrackerHarness } from '../support/trackerHarness';
import { NOW, item, startOf, trackerHost } from '../support/trackerItems';

const HOUR = 3_600_000;
const DROPPED = { kind: 'dropped', reason: 'connection closed', detail: null, retryInMs: 4000 } as const;
let clock = NOW;
const now = () => clock;

beforeEach(() => {
  clock = NOW;
  vi.useFakeTimers();
});
afterEach(() => {
  cleanup();
  vi.useRealTimers();
});

/** The clock and the timers move on together. */
const pass = (ms: number) => act(() => {
  clock += ms;
  vi.advanceTimersByTime(ms);
});

function mount(tracker: TrackerItem[], patch: Partial<HostView> = {}) {
  const actions = new MemoryTerminalActionPort();
  const element = (next: TrackerItem[], over: Partial<HostView>) => (
    <>
      <input aria-label="elsewhere" />
      <TrackerHarness in="both" hosts={[trackerHost(next, over)]} port={actions} openUrlPort={new MemoryOpenUrlPort()} now={now} />
    </>
  );
  const view = render(element(tracker, patch));
  return { actions, push: (next: TrackerItem[], over: Partial<HostView> = {}) => view.rerender(element(next, over)) };
}

/** The tile has the rows with buttons; the rail over it only their lines and the number. */
const tile = () => within(document.querySelector<HTMLElement>('.tracker-tile')!);
const group = (name: string) => tile().getByRole('button', { name: new RegExp(`^${name} \\(`) });
const groups = () => [...document.querySelectorAll('.tracker-tile h3')].map((heading) => heading.textContent!.slice(1));
const row = (title: string) => tile().getByRole('button', { name: title }).closest('li') as HTMLElement;
const button = (title: string, name: string | RegExp) => within(row(title)).getByRole('button', { name });
const buttons = (title: string) => [...row(title).querySelectorAll('.tracker-actions button')].map((each) => each.textContent);
const press = (element: HTMLElement, detail = 1) => {
  act(() => element.focus());
  fireEvent.click(element, { detail });
};
const count = () => document.querySelector('.tracker-count')?.firstChild?.textContent ?? '0';
const said = () => screen.getByRole('status').textContent;
const later = (id: number, ms: number, patch: Partial<TrackerItem> = {}) =>
  item(id, { postponedUntilMs: NOW + ms, ...patch });

describe('a postponed item', () => {
  it('is in a closed group before Done, out of every count, with no Start', () => {
    mount([item(1), later(2, HOUR), later(3, HOUR, { status: 'todo' }), item(4, { status: 'done', doneBy: 'user' })]);
    expect(groups()).toEqual(['Waiting for you (1)', 'Postponed (2)', 'Done (1)']);
    expect(count()).toBe('1');
    expect(group('Postponed').getAttribute('aria-expanded')).toBe('false');
    press(group('Postponed'));
    expect(row('Item 2').textContent).toMatch(/until /);
    expect(buttons('Item 3')).toEqual(['Bring back', 'Done']);
  });

  it('comes back when its time does, and says the number, without taking the focus', () => {
    mount([item(1), later(2, 25_000)]);
    const elsewhere = screen.getByRole<HTMLInputElement>('textbox', { name: 'elsewhere' });
    act(() => elsewhere.focus());
    fireEvent.change(elsewhere, { target: { value: 'half a sentence' } });
    pass(24_999);
    expect(count()).toBe('1');
    pass(1);
    expect(count()).toBe('2');
    expect(groups()).toEqual(['Waiting for you (2)']);
    expect(said()).toBe('Tracker: 2 waiting for you');
    expect(document.activeElement).toBe(elsewhere);
    expect(elsewhere.value).toBe('half a sentence');
  });

  it('is found due soon after the Mac has slept, and put off again when the clock goes back', () => {
    mount([later(1, 30 * 24 * HOUR)]);
    expect(count()).toBe('0');
    // Asleep: the wall clock moves and the timers don't.
    clock += 31 * 24 * HOUR;
    expect(count()).toBe('0');
    act(() => vi.advanceTimersByTime(DUE_LOOK_MS));
    expect(count()).toBe('1');
    clock = NOW;
    act(() => vi.advanceTimersByTime(DUE_LOOK_MS));
    expect(count()).toBe('0');
    expect(groups()).toEqual(['Postponed (1)']);
  });

  it.each([
    ['1 hour', HOUR],
    ['Tomorrow 9:00', null],
  ])('is put off by %s, counted from the press', async (label, ms) => {
    const { actions, push } = mount([item(1), item(2)]);
    press(button('Item 1', 'Postpone'));
    const times = screen.getByRole('group', { name: 'Postpone Item 1' });
    expect(document.activeElement).toBe(within(times).getByRole('button', { name: '1 hour' }));
    pass(5 * 60_000);
    press(within(times).getByRole('button', { name: label }), 0);
    const tomorrow = new Date(clock);
    tomorrow.setDate(tomorrow.getDate() + 1);
    tomorrow.setHours(9, 0, 0, 0);
    const until = ms === null ? tomorrow.getTime() : clock + ms;
    expect(actions.itemCalls.map((call) => call.action)).toEqual([{ type: 'postpone', until_ms: until }]);
    expect(screen.queryByRole('group', { name: 'Postpone Item 1' })).toBeNull();
    await act(async () => {});
    push([item(1, { postponedUntilMs: until }), item(2)]);
    // By key, the focus goes to the same button of the next row.
    expect(document.activeElement).toBe(button('Item 2', 'Postpone'));
    expect(count()).toBe('1');
  });

  it('takes a typed time, and says why it can\'t', () => {
    const { actions } = mount([item(1)]);
    press(button('Item 1', 'Postpone'));
    const field = screen.getByLabelText<HTMLInputElement>('Date and time');
    const set = () => press(screen.getByRole('button', { name: 'Set' }));
    set();
    expect(screen.getByRole('alert').textContent).toBe('Enter a date and a time.');
    fireEvent.change(field, { target: { value: fieldTime(clock - HOUR) } });
    expect(screen.queryByRole('alert')).toBeNull();
    set();
    expect(screen.getByRole('alert').textContent).toBe('That time has passed.');
    fireEvent.change(field, { target: { value: fieldTime(clock + 400 * 24 * HOUR) } });
    set();
    expect(screen.getByRole('alert').textContent).toBe('Choose a time within a year.');
    expect(actions.itemCalls).toEqual([]);
    const soon = fieldTime(clock + 2 * HOUR);
    fireEvent.change(field, { target: { value: soon } });
    fireEvent.submit(field.closest('form')!);
    expect(actions.itemCalls.map((call) => call.action)).toEqual([{ type: 'postpone', until_ms: new Date(soon).getTime() }]);
  });

  it('takes Enter in any part of the field itself, once', () => {
    const { actions } = mount([item(1)]);
    press(button('Item 1', 'Postpone'));
    const field = screen.getByLabelText<HTMLInputElement>('Date and time');
    const soon = fieldTime(clock + 2 * HOUR);
    fireEvent.change(field, { target: { value: soon } });
    // `false`: the default is prevented, so no part submits the form a second time.
    expect(fireEvent.keyDown(field, { key: 'Enter' })).toBe(false);
    expect(actions.itemCalls.map((call) => call.action)).toEqual([{ type: 'postpone', until_ms: new Date(soon).getTime() }]);
  });

  it('forgets a press whose time was up before the list came', async () => {
    const { push } = mount([item(1), item(2)]);
    press(button('Item 1', 'Postpone'));
    press(screen.getByRole('button', { name: '1 hour' }), 0);
    await act(async () => {});
    pass(2 * HOUR);
    push([later(1, HOUR), item(2)]);
    act(() => button('Item 1', 'Postpone').focus());
    // An agent takes the row away: the focus goes to the list, not on to another item.
    push([item(2)]);
    expect(document.activeElement).toBe(screen.getByRole('group', { name: 'Tracker' }));
  });

  it('closes its times with Escape or a second press, the focus back on Postpone', () => {
    const { actions } = mount([item(1)]);
    press(button('Item 1', 'Postpone'));
    expect(button('Item 1', 'Postpone').getAttribute('aria-expanded')).toBe('true');
    fireEvent.keyDown(document.activeElement!, { key: 'Escape' });
    expect(document.activeElement).toBe(button('Item 1', 'Postpone'));
    expect(screen.queryByRole('group', { name: 'Postpone Item 1' })).toBeNull();
    press(button('Item 1', 'Postpone'));
    press(button('Item 1', 'Postpone'));
    expect(screen.queryByRole('group', { name: 'Postpone Item 1' })).toBeNull();
    expect(actions.itemCalls).toEqual([]);
  });

  it('is found due when its time passes between the drawing and the timer', () => {
    let slow = false;
    const { result, rerender } = renderHook((hosts: HostView[]) => {
      // Runs after the drawing and before the hook's own effect.
      useLayoutEffect(() => {
        if (slow) clock += 2_000;
        slow = false;
      });
      return useTrackerView(hosts, now);
    }, { initialProps: [trackerHost([later(1, 1_000)])] });
    const waiting = () => result.current.groups.find(({ status }) => status === 'waiting_on_operator')?.rows ?? [];
    expect(waiting()).toHaveLength(0);
    slow = true;
    rerender([trackerHost([later(1, 1_000)])]);
    expect(waiting()).toHaveLength(1);
  });

  it('is found due when its time passes between two readings of the clock', () => {
    const hosts = () => [trackerHost([later(1, 1_000)])];
    let slow = false;
    let readings: number | null = null;
    // Once drawn again: a millisecond short at the next reading, and due at every one after.
    const passing = () => {
      if (readings === null) return clock;
      readings += 1;
      return readings === 1 ? NOW + 999 : NOW + 1_000;
    };
    const { result, rerender } = renderHook((drawn: HostView[]) => {
      useLayoutEffect(() => {
        if (slow) readings = 0;
        slow = false;
      });
      return useTrackerView(drawn, passing);
    }, { initialProps: hosts() });
    clock = NOW + 999;
    slow = true;
    rerender(hosts());
    act(() => vi.advanceTimersByTime(1));
    expect(result.current.groups.find(({ status }) => status === 'waiting_on_operator')?.rows).toHaveLength(1);
  });

  it('offers only Drop request on a postponed item whose Start can be sent again', () => {
    const unsure = startOf({ reached: true, messages: [{ from: 'user', text: 'Start it', atMs: NOW, queuedMs: NOW, delivery: 'unsure' }] });
    mount([later(1, HOUR, { status: 'todo', start: unsure }), item(2, { status: 'todo', start: unsure })]);
    press(group('Postponed'));
    // The same Start on an item that isn't postponed does offer it.
    expect(buttons('Item 2')).toContain('Send again');
    expect(buttons('Item 1')).toEqual(['Drop request', 'Bring back', 'Done']);
  });

  it('sends the time a due item was seen with when it is started', () => {
    const { actions } = mount([later(1, -1, { status: 'todo' }), item(2, { status: 'todo' })]);
    for (const title of ['Item 1', 'Item 2']) press(button(title, /^Start/));
    expect(actions.itemCalls.map((call) => call.action)).toEqual([
      { type: 'start', terminal: 'term-8', app: 'codex', postponed_until_ms: NOW - 1 },
      { type: 'start', terminal: 'term-8', app: 'codex' },
    ]);
  });

  it('says a Start was typed, and offers none again', () => {
    const typed = startOf({ reached: true, messages: [{ from: 'user', text: 'Start it', atMs: NOW, queuedMs: NOW, delivery: 'sending' }] });
    mount([later(1, HOUR, { status: 'todo', start: typed })]);
    press(group('Postponed'));
    expect(row('Item 1').textContent).toContain('Sending');
    expect(buttons('Item 1')).toEqual(['Bring back', 'Done']);
  });

  it('is brought back, and a refusal shows until the postponement changes', async () => {
    const { actions, push } = mount([later(1, HOUR)]);
    press(group('Postponed'));
    actions.fail('That item is done already');
    press(button('Item 1', 'Bring back'));
    expect(actions.itemCalls.map((call) => call.action)).toEqual([{ type: 'bring_back' }]);
    await act(async () => {});
    expect(screen.getByRole('alert').textContent).toBe('That item is done already');
    push([later(1, 2 * HOUR)]);
    expect(screen.queryByRole('alert')).toBeNull();
  });

  it('never takes the focus for choices left open, whatever becomes of the row', () => {
    const { push } = mount([item(1), item(2, { status: 'todo' })]);
    const elsewhere = screen.getByRole('textbox', { name: 'elsewhere' });
    press(button('Item 1', 'Postpone'));
    act(() => elsewhere.focus());
    // Its agent moves it to another group.
    push([item(1, { status: 'todo' }), item(2, { status: 'todo' })]);
    expect(screen.getByRole('group', { name: 'Postpone Item 1' })).toBeTruthy();
    expect(document.activeElement).toBe(elsewhere);
    // Put off elsewhere, then due again, and a host that drops and is back: they are gone for good.
    push([later(1, 1_000, { status: 'todo' }), item(2, { status: 'todo' })]);
    pass(1_000);
    expect(screen.queryByRole('group', { name: 'Postpone Item 1' })).toBeNull();
    press(button('Item 2', 'Postpone'));
    act(() => elsewhere.focus());
    push([item(2, { status: 'todo' })], { connection: DROPPED });
    push([item(2, { status: 'todo' })]);
    expect(screen.queryByRole('group', { name: /^Postpone/ })).toBeNull();
    expect(document.activeElement).toBe(elsewhere);
  });

  it('can\'t be brought back or postponed while its host is away', () => {
    const { actions, push } = mount([item(1), later(2, HOUR)]);
    press(button('Item 1', 'Postpone'));
    press(group('Postponed'));
    push([item(1), later(2, HOUR)], { connection: DROPPED });
    expect(screen.queryByRole('group', { name: 'Postpone Item 1' })).toBeNull();
    for (const [title, name] of [['Item 1', /^Postpone: mini is offline/], ['Item 2', /^Bring back: mini is offline/]] as const) {
      expect(button(title, name).getAttribute('aria-disabled')).toBe('true');
      press(button(title, name));
    }
    expect(screen.queryByRole('group', { name: /^Postpone/ })).toBeNull();
    expect(actions.itemCalls).toEqual([]);
    expect(count()).toBe('0');
  });
});
