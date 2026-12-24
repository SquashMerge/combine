import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { parseRules, srcRoot } from '../support/css';
import type { LayoutTab } from '../../src/model/layout';
import { SCROLL_REPEAT_MS } from '../../src/shell/useLayoutTabDrag';
import { LayoutTabs, SHOWN_TAB_ID, TAB_PANEL_ID } from '../../src/shell/LayoutTabs';

const tab = (id: string, name: string | null = null): LayoutTab => ({
  id,
  name,
  root: { type: 'tile', id: `tile-${id}`, panels: [], active: null },
});
const THREE = [tab('main'), tab('lt-1', 'Review'), tab('lt-2')];

function draw(over: Partial<Parameters<typeof LayoutTabs>[0]> = {}) {
  const calls = {
    onChoose: vi.fn(), onAdd: vi.fn(), onRename: vi.fn(), onRenamed: vi.fn(), onClose: vi.fn(), onMove: vi.fn(),
  };
  const view = render(<LayoutTabs tabs={THREE} shown="lt-1" renaming={null} {...calls} {...over} />);
  return { ...calls, view };
}

const label = (name: string) => screen.getByRole('tab', { name });
const add = () => screen.getByRole('button', { name: 'New tab' }) as HTMLButtonElement;
const closeOf = (name: string) => screen.getByRole('button', { name: `Close tab ${name}` }) as HTMLButtonElement;
const field = () => screen.getByRole('textbox', { name: 'Tab name' }) as HTMLInputElement;

afterEach(() => cleanup());

describe('LayoutTabs: the strip', () => {
  it('one unnamed tab is only a New tab button, with no tab roles', () => {
    const { onAdd } = draw({ tabs: [tab('main')], shown: 'main' });
    expect(screen.queryByRole('tablist')).toBeNull();
    expect(screen.queryByRole('tab')).toBeNull();
    expect(add().textContent).toBe('+ New tab');
    expect(add().title).toBe('New tab');
    fireEvent.click(add());
    expect(onAdd).toHaveBeenCalledTimes(1);
  });

  it('one named tab has the full strip and no close button', () => {
    draw({ tabs: [tab('main', 'Work')], shown: 'main' });
    expect(screen.getByRole('tablist', { name: 'Tabs of this space' })).not.toBeNull();
    expect(label('Work').getAttribute('aria-selected')).toBe('true');
    expect(screen.queryByRole('button', { name: 'Close tab Work' })).toBeNull();
  });

  it('labels tabs by name or place, and only the shown one controls the tree', () => {
    draw();
    expect(screen.getAllByRole('tab').map((t) => t.textContent)).toEqual(['Tab 1', 'Review', 'Tab 3']);
    expect(label('Review').id).toBe(SHOWN_TAB_ID);
    expect(label('Review').getAttribute('aria-controls')).toBe(TAB_PANEL_ID);
    expect(label('Tab 1').hasAttribute('aria-controls')).toBe(false);
    expect(label('Tab 1').getAttribute('aria-selected')).toBe('false');
    expect(label('Review').title).toBe('Review. Double-click to rename');
    expect(closeOf('Review').title).toBe('Close tab');
    expect(closeOf('Review').closest('[role="presentation"]')).not.toBeNull();
  });

  it('has one Tab stop, on the shown tab and its close button', () => {
    draw();
    expect(screen.getAllByRole('tab').map((t) => t.tabIndex)).toEqual([-1, 0, -1]);
    expect([closeOf('Tab 1'), closeOf('Review'), closeOf('Tab 3')].map((b) => b.tabIndex)).toEqual([-1, 0, -1]);
  });

  it('Left, Right, Home and End move the focus, and the Tab stop, without switching', () => {
    const { onChoose } = draw();
    const press = (key: string) => fireEvent.keyDown(document.activeElement as Element, { key });
    act(() => label('Review').focus());
    press('ArrowRight');
    expect(document.activeElement).toBe(label('Tab 3'));
    expect(label('Tab 3').tabIndex).toBe(0);
    expect(closeOf('Tab 3').tabIndex).toBe(0);
    press('ArrowRight');
    expect(document.activeElement).toBe(label('Tab 1'));
    press('ArrowLeft');
    expect(document.activeElement).toBe(label('Tab 3'));
    press('Home');
    expect(document.activeElement).toBe(label('Tab 1'));
    press('End');
    expect(document.activeElement).toBe(label('Tab 3'));
    expect(onChoose).not.toHaveBeenCalled();
    act(() => (document.activeElement as HTMLElement).blur());
    expect(label('Review').tabIndex).toBe(0);
  });

  it('a click chooses, a double-click and F2 rename, Delete and Backspace close', () => {
    const calls = draw();
    fireEvent.click(label('Tab 3'));
    expect(calls.onChoose).toHaveBeenCalledWith('lt-2');
    fireEvent.doubleClick(label('Tab 1'));
    fireEvent.keyDown(label('Tab 3'), { key: 'F2' });
    expect(calls.onRename.mock.calls).toEqual([['main'], ['lt-2']]);
    fireEvent.keyDown(label('Review'), { key: 'Delete' });
    fireEvent.keyDown(label('Tab 3'), { key: 'Backspace' });
    fireEvent.click(closeOf('Tab 1'), { detail: 1 });
    expect(calls.onClose.mock.calls).toEqual([['lt-1', 'key'], ['lt-2', 'key'], ['main', 'pointer']]);
  });

  it('a held Delete, and Delete or Backspace with a modifier, close nothing', () => {
    const { onClose } = draw();
    for (const key of ['Delete', 'Backspace']) {
      fireEvent.keyDown(label('Review'), { key, repeat: true });
      fireEvent.keyDown(label('Review'), { key, metaKey: true });
      fireEvent.keyDown(label('Review'), { key, ctrlKey: true });
    }
    expect(onClose).not.toHaveBeenCalled();
  });

  it.each(['Host disconnected', 'This layout is read-only'])(
    'locked (%s): tabs switch, and nothing changes them', (title) => {
      const calls = draw({ lockedTitle: title });
      expect(add().disabled).toBe(true);
      expect(add().title).toBe(title);
      expect(closeOf('Review').disabled).toBe(true);
      expect(closeOf('Review').title).toBe(title);
      expect(label('Review').title).toBe('Review');
      fireEvent.doubleClick(label('Review'));
      fireEvent.keyDown(label('Review'), { key: 'F2' });
      fireEvent.keyDown(label('Review'), { key: 'Delete' });
      expect(calls.onRename).not.toHaveBeenCalled();
      expect(calls.onClose).not.toHaveBeenCalled();
      fireEvent.click(label('Tab 1'));
      expect(calls.onChoose).toHaveBeenCalledWith('main');
    });

  it('a repeated Enter on a label clicks nothing', () => {
    draw();
    expect(fireEvent.keyDown(label('Review'), { key: 'Enter', repeat: true })).toBe(false);
    expect(fireEvent.keyDown(label('Review'), { key: 'Enter' })).toBe(true);
  });

  it('a repeated Enter on a close button or New tab clicks nothing', () => {
    const repeated = (element: Element) => fireEvent.keyDown(element, { key: 'Enter', repeat: true });
    draw();
    expect(repeated(closeOf('Review'))).toBe(false);
    expect(repeated(add())).toBe(false);
    expect(fireEvent.keyDown(add(), { key: 'Enter' })).toBe(true);
    cleanup();
    draw({ tabs: [tab('main')], shown: 'main' });
    expect(repeated(add())).toBe(false);
  });

  it('at 16 tabs New tab is disabled and says why', () => {
    const tabs = Array.from({ length: 16 }, (_, i) => tab(`t${i}`));
    draw({ tabs, shown: 't0' });
    expect(add().disabled).toBe(true);
    expect(add().title).toBe('A space can have at most 16 tabs');
    cleanup();
    draw({ tabs: tabs.slice(1), shown: 't1' });
    expect(add().disabled).toBe(false);
  });
});

describe('LayoutTabs: rename', () => {
  it('opens with the name selected, and says what an empty one does', () => {
    draw({ renaming: 'lt-1' });
    expect(field().value).toBe('Review');
    expect(document.activeElement).toBe(field());
    expect([field().selectionStart, field().selectionEnd]).toEqual([0, 6]);
    expect(field().title).toBe('Enter keeps the name and Escape cancels. An empty name goes back to Tab 2.');
    expect(screen.queryByRole('button', { name: 'Close tab Review' })).toBeNull();
  });

  it('Enter keeps and Escape cancels, once', () => {
    const kept = draw({ renaming: 'lt-1' });
    fireEvent.change(field(), { target: { value: 'Notes' } });
    fireEvent.keyDown(field(), { key: 'Enter' });
    fireEvent.blur(field());
    expect(kept.onRenamed.mock.calls).toEqual([['lt-1', 'Notes', 'key']]);
    cleanup();
    const cancelled = draw({ renaming: 'lt-1' });
    fireEvent.change(field(), { target: { value: 'Notes' } });
    fireEvent.keyDown(field(), { key: 'Escape' });
    expect(cancelled.onRenamed.mock.calls).toEqual([['lt-1', null, 'key']]);
  });

  it('leaving the field keeps the name, a window blur goes on editing', () => {
    const { onRenamed } = draw({ renaming: 'lt-1' });
    fireEvent.change(field(), { target: { value: 'Notes' } });
    // The window loses the focus: the field stays the active element.
    fireEvent.blur(field());
    expect(onRenamed).not.toHaveBeenCalled();
    act(() => add().focus());
    expect(onRenamed.mock.calls).toEqual([['lt-1', 'Notes', 'leave']]);
  });

  it('keys used while composing belong to the input method', () => {
    const { onRenamed } = draw({ renaming: 'lt-1' });
    fireEvent.keyDown(field(), { key: 'Enter', isComposing: true });
    fireEvent.keyDown(field(), { key: 'Escape', keyCode: 229 });
    fireEvent.keyDown(field(), { key: 'Enter', repeat: true });
    expect(onRenamed).not.toHaveBeenCalled();
  });

  it('holds at most 64 bytes and never splits a character', () => {
    draw({ renaming: 'lt-1' });
    fireEvent.change(field(), { target: { value: `${'a'.repeat(62)}é` } });
    expect(field().value).toBe(`${'a'.repeat(62)}é`);
    fireEvent.change(field(), { target: { value: `${'a'.repeat(63)}é` } });
    expect(field().value).toBe('a'.repeat(63));
    fireEvent.change(field(), { target: { value: `${'a'.repeat(61)}😀` } });
    expect(field().value).toBe('a'.repeat(61));
  });
});

describe('LayoutTabs: reordering', () => {
  const press = (name: string, key: string, init: object = {}) =>
    fireEvent.keyDown(label(name), { key, altKey: true, ...init });

  it('Alt and an arrow move the focused tab one place, once per press, and stop at the ends', () => {
    const { onMove } = draw();
    expect(label('Review').getAttribute('aria-keyshortcuts')).toBe('Alt+ArrowLeft Alt+ArrowRight');
    act(() => label('Review').focus());
    expect(press('Review', 'ArrowRight')).toBe(false);
    expect(onMove.mock.calls).toEqual([['lt-1', 2, ['main', 'lt-1', 'lt-2']]]);
    press('Review', 'ArrowRight', { repeat: true });
    press('Tab 1', 'ArrowLeft');
    press('Tab 3', 'ArrowRight');
    expect(onMove).toHaveBeenCalledTimes(1);
  });

  it('moves nothing while the tabs are locked', () => {
    const { onMove } = draw({ lockedTitle: 'This layout is read-only' });
    expect(press('Review', 'ArrowRight')).toBe(false);
    expect(onMove).not.toHaveBeenCalled();
    expect(label('Review').hasAttribute('aria-keyshortcuts')).toBe(false);
  });

  it('keeps the focus on a tab that another order moves', () => {
    const { view, onChoose, onAdd, onRename, onRenamed, onClose, onMove } = draw();
    const calls = { onChoose, onAdd, onRename, onRenamed, onClose, onMove };
    act(() => label('Review').focus());
    view.rerender(
      <LayoutTabs tabs={[THREE[0]!, THREE[2]!, THREE[1]!]} shown="lt-1" renaming={null} {...calls} />,
    );
    expect(document.activeElement).toBe(label('Review'));
  });

  const rect = (left: number, width: number): DOMRect =>
    ({ left, top: 0, width, height: 32, right: left + width, bottom: 32, x: left, y: 0, toJSON: () => ({}) });

  /** Tabs 100 px wide from x = 0, in a strip 400 px wide. */
  function layOut(): void {
    const list = screen.getByRole('tablist');
    list.getBoundingClientRect = () => rect(0, 300);
    list.parentElement!.getBoundingClientRect = () => rect(0, 400);
    [...list.children].forEach((wrap, index) => {
      (wrap as HTMLElement).getBoundingClientRect = () => rect(index * 100, 100);
    });
  }

  const at = (x: number, buttons = 1, pointerId = 1) => ({ pointerId, button: 0, buttons, clientX: x, clientY: 16 });
  const line = () => document.querySelector<HTMLElement>('.tile-drop-preview');

  it('a drag shows where the tab would land, drops it there and chooses nothing', () => {
    const { onMove, onChoose } = draw();
    layOut();
    fireEvent.pointerDown(label('Tab 1'), at(50));
    fireEvent.pointerMove(label('Tab 1'), at(53));
    expect(label('Tab 1').hasAttribute('data-dragging')).toBe(false);
    fireEvent.pointerMove(label('Tab 1'), at(280));
    expect(label('Tab 1').getAttribute('data-dragging')).toBe('true');
    expect(line()?.style.width).toBe('2px');
    fireEvent.pointerUp(label('Tab 1'), at(280, 0));
    fireEvent.click(label('Tab 1'), { detail: 1 });
    expect(onMove.mock.calls).toEqual([['main', 2, ['main', 'lt-1', 'lt-2']]]);
    expect(onChoose).not.toHaveBeenCalled();
    expect(line()).toBeNull();
  });

  it('a drag held over an arrow scrolls the strip and takes no drop there', () => {
    const { onMove } = draw();
    layOut();
    const list = screen.getByRole('tablist');
    Object.defineProperties(list, {
      clientWidth: { configurable: true, value: 300 },
      scrollWidth: { configurable: true, value: 600 },
      // jsdom has no scrolling.
      scrollLeft: { configurable: true, writable: true, value: 0 },
    });
    fireEvent.scroll(list);
    const arrow = screen.getByRole('button', { name: 'Show later tabs' });
    arrow.getBoundingClientRect = () => rect(300, 40);
    vi.useFakeTimers();
    fireEvent.pointerDown(label('Tab 1'), at(50));
    fireEvent.pointerMove(label('Tab 1'), at(320));
    expect(line()).toBeNull();
    act(() => void vi.advanceTimersByTime(SCROLL_REPEAT_MS));
    expect(list.scrollLeft).toBe(150);
    fireEvent.pointerUp(label('Tab 1'), at(320, 0));
    act(() => void vi.advanceTimersByTime(SCROLL_REPEAT_MS * 3));
    expect(list.scrollLeft).toBe(150);
    expect(onMove).not.toHaveBeenCalled();
    vi.useRealTimers();
  });

  it.each([
    ['later', 300, 'Tab 1', 50, 320, ['main', 2]],
    ['earlier', 0, 'Tab 3', 250, 20, ['lt-2', 0]],
  ] as const)(
    'a drag held on the %s arrow until the strip\'s end drops there, the arrow being idle',
    (side, end, name, press, point, moved) => {
      const { onMove } = draw();
      layOut();
      const list = screen.getByRole('tablist');
      Object.defineProperties(list, {
        clientWidth: { configurable: true, value: 300 },
        scrollWidth: { configurable: true, value: 600 },
        // jsdom has no scrolling.
        scrollLeft: { configurable: true, writable: true, value: 150 },
      });
      fireEvent.scroll(list);
      const arrow = screen.getByRole('button', { name: `Show ${side} tabs` });
      // Before the first tab's middle, or past the last one's.
      arrow.getBoundingClientRect = () => rect(side === 'earlier' ? 0 : 300, 40);
      vi.useFakeTimers();
      fireEvent.pointerDown(label(name), at(press));
      fireEvent.pointerMove(label(name), at(point));
      expect(line()).toBeNull();
      act(() => void vi.advanceTimersByTime(SCROLL_REPEAT_MS));
      expect(list.scrollLeft).toBe(end);
      fireEvent.scroll(list);
      expect(arrow.style.visibility).toBe('hidden');
      act(() => void vi.advanceTimersByTime(SCROLL_REPEAT_MS));
      expect(line()).not.toBeNull();
      fireEvent.pointerUp(label(name), at(point, 0));
      expect(onMove.mock.calls).toEqual([[...moved, ['main', 'lt-1', 'lt-2']]]);
      vi.useRealTimers();
    },
  );

  it('Escape, a drop outside the strip and a drop in place move nothing', () => {
    const { onMove } = draw();
    layOut();
    fireEvent.pointerDown(label('Tab 1'), at(50));
    fireEvent.pointerMove(label('Tab 1'), at(280));
    fireEvent.keyDown(window, { key: 'Escape' });
    expect(label('Tab 1').hasAttribute('data-dragging')).toBe(false);
    fireEvent.pointerUp(label('Tab 1'), at(280, 0));
    fireEvent.pointerDown(label('Tab 1'), at(50));
    fireEvent.pointerMove(label('Tab 1'), at(280));
    fireEvent.pointerUp(label('Tab 1'), { ...at(280, 0), clientY: 200 });
    fireEvent.pointerDown(label('Tab 1'), at(50));
    fireEvent.pointerMove(label('Tab 1'), at(90));
    fireEvent.pointerUp(label('Tab 1'), at(90, 0));
    expect(onMove).not.toHaveBeenCalled();
  });

  it('ends the drag once the dragged tab is gone', () => {
    const { view, onChoose, onAdd, onRename, onRenamed, onClose, onMove } = draw();
    const calls = { onChoose, onAdd, onRename, onRenamed, onClose, onMove };
    layOut();
    fireEvent.pointerDown(label('Tab 1'), at(50));
    fireEvent.pointerMove(label('Tab 1'), at(280));
    view.rerender(<LayoutTabs tabs={[THREE[1]!, THREE[2]!]} shown="lt-1" renaming={null} {...calls} />);
    expect(document.querySelector('.tile-drop-layer')).toBeNull();
    fireEvent.pointerUp(window, at(280, 0));
    expect(onMove).not.toHaveBeenCalled();
  });

  /** Tab 1 pressed at its middle and dragged past the last tab. */
  const lift = () => {
    fireEvent.pointerDown(label('Tab 1'), at(50));
    fireEvent.pointerMove(label('Tab 1'), at(280));
  };
  const dragging = () => document.querySelector('[data-dragging]') !== null;

  it('a press that moves under the threshold is a click', () => {
    const { onMove, onChoose } = draw();
    layOut();
    fireEvent.pointerDown(label('Tab 1'), at(50));
    fireEvent.pointerMove(label('Tab 1'), at(53));
    expect(dragging()).toBe(false);
    fireEvent.pointerUp(label('Tab 1'), at(53, 0));
    fireEvent.click(label('Tab 1'), { detail: 1 });
    expect(onChoose).toHaveBeenCalledWith('main');
    expect(onMove).not.toHaveBeenCalled();
  });

  it('a click after a drag that ended elsewhere chooses again', async () => {
    const { onChoose } = draw();
    layOut();
    lift();
    fireEvent.pointerUp(window, { ...at(280, 0), clientY: 200 });
    await new Promise((done) => setTimeout(done, 5));
    fireEvent.click(label('Tab 1'), { detail: 1 });
    expect(onChoose).toHaveBeenCalledWith('main');
  });

  it('the Escape that cancels a drag is heard by nothing else, and the drag stays ended', () => {
    const { onMove } = draw();
    layOut();
    lift();
    const heard = vi.fn();
    document.addEventListener('keydown', heard);
    fireEvent.keyDown(label('Tab 1'), { key: 'Escape' });
    document.removeEventListener('keydown', heard);
    expect(heard).not.toHaveBeenCalled();
    fireEvent.pointerMove(window, at(290));
    expect(dragging()).toBe(false);
    fireEvent.pointerUp(window, at(290, 0));
    expect(onMove).not.toHaveBeenCalled();
  });

  it.each([
    ['the window losing focus', () => fireEvent.blur(window)],
    ['a cancelled pointer', () => fireEvent.pointerCancel(window, at(280, 0))],
    ['a move with no button held', () => fireEvent.pointerMove(window, at(200, 0))],
  ])('%s ends the drag, and a later release moves nothing', (_what, end) => {
    const { onMove } = draw();
    layOut();
    lift();
    end();
    expect(dragging()).toBe(false);
    fireEvent.pointerUp(window, at(280, 0));
    expect(onMove).not.toHaveBeenCalled();
  });

  it("another pointer's release is not the drop", () => {
    const { onMove } = draw();
    layOut();
    lift();
    fireEvent.pointerUp(window, at(280, 0, 2));
    expect(onMove).not.toHaveBeenCalled();
    fireEvent.pointerUp(window, at(280, 0));
    expect(onMove).toHaveBeenCalledTimes(1);
  });

  it('the right button starts no drag', () => {
    draw();
    layOut();
    fireEvent.pointerDown(label('Tab 1'), { ...at(50, 2), button: 2 });
    fireEvent.pointerMove(label('Tab 1'), at(280, 2));
    expect(dragging()).toBe(false);
  });

  it('ends the drag, moving nothing, once the tabs are locked', () => {
    const { view, onChoose, onAdd, onRename, onRenamed, onClose, onMove } = draw();
    const calls = { onChoose, onAdd, onRename, onRenamed, onClose, onMove };
    layOut();
    lift();
    view.rerender(<LayoutTabs tabs={THREE} shown="lt-1" renaming={null} lockedTitle="off" {...calls} />);
    expect(dragging()).toBe(false);
    fireEvent.pointerUp(window, at(280, 0));
    expect(onMove).not.toHaveBeenCalled();
  });

  it('a drop names the order drawn at the release', () => {
    const { view, onChoose, onAdd, onRename, onRenamed, onClose, onMove } = draw();
    const calls = { onChoose, onAdd, onRename, onRenamed, onClose, onMove };
    layOut();
    lift();
    view.rerender(<LayoutTabs tabs={[THREE[1]!, THREE[0]!, THREE[2]!]} shown="lt-1" renaming={null} {...calls} />);
    layOut();
    fireEvent.pointerUp(window, at(280, 0));
    expect(onMove.mock.calls).toEqual([['main', 2, ['lt-1', 'main', 'lt-2']]]);
  });

  it('starts no drag while the tabs are locked', () => {
    const { onMove } = draw({ lockedTitle: 'This layout is read-only' });
    layOut();
    fireEvent.pointerDown(label('Tab 1'), at(50));
    fireEvent.pointerMove(label('Tab 1'), at(280));
    fireEvent.pointerUp(label('Tab 1'), at(280, 0));
    expect(onMove).not.toHaveBeenCalled();
  });

  it('Escape over an arrow stops the scroll of a reorder drag', () => {
    draw();
    const list = screen.getByRole('tablist');
    list.parentElement!.getBoundingClientRect = () => rect(0, 400);
    Object.defineProperties(list, {
      clientWidth: { configurable: true, value: 300 }, scrollWidth: { configurable: true, value: 1200 },
      scrollLeft: { configurable: true, writable: true, value: 0 },
    });
    fireEvent.scroll(list);
    screen.getByRole('button', { name: 'Show later tabs' }).getBoundingClientRect = () => rect(300, 40);
    vi.useFakeTimers();
    const at = (x: number) => ({ pointerId: 1, button: 0, buttons: 1, clientX: x, clientY: 16 });
    fireEvent.pointerDown(label('Tab 1'), at(50));
    fireEvent.pointerMove(label('Tab 1'), at(320));
    act(() => void vi.advanceTimersByTime(SCROLL_REPEAT_MS));
    expect(list.scrollLeft).toBe(150);
    fireEvent.keyDown(window, { key: 'Escape' });
    act(() => void vi.advanceTimersByTime(SCROLL_REPEAT_MS * 3));
    expect(list.scrollLeft).toBe(150);
    vi.useRealTimers();
  });
});

describe('LayoutTabs: tabs out of view and marks', () => {
  const arrow = (side: 'earlier' | 'later') =>
    screen.queryByRole('button', { name: `Show ${side} tabs` });

  /** A list 100 px wide over 300 px of tabs. */
  function overflow(): HTMLElement {
    const list = screen.getByRole('tablist');
    Object.defineProperty(list, 'clientWidth', { configurable: true, value: 100 });
    Object.defineProperty(list, 'scrollWidth', { configurable: true, value: 300 });
    fireEvent.scroll(list);
    return list;
  }

  it('an arrow shows only for the side with tabs out of view, scrolls there and switches nothing', () => {
    const { onChoose } = draw();
    expect(arrow('later')).toBeNull();
    const list = overflow();
    expect(arrow('earlier')).toBeNull();
    expect(arrow('later')!.tabIndex).toBe(-1);
    expect(fireEvent.mouseDown(arrow('later')!)).toBe(false);
    fireEvent.click(arrow('later')!);
    expect(list.scrollLeft).toBe(80);
    fireEvent.scroll(list);
    expect(arrow('earlier')).not.toBeNull();
    fireEvent.click(arrow('earlier')!);
    expect(list.scrollLeft).toBe(0);
    expect(onChoose).not.toHaveBeenCalled();
  });

  it('keeps both arrows\' room, and scrolls to the tab again for that room and a reorder, not for a scroll', () => {
    const scrolled = vi.fn();
    Element.prototype.scrollIntoView = function () {
      scrolled(this.textContent);
    };
    try {
      const { view, onChoose, onAdd, onRename, onRenamed, onClose, onMove } = draw();
      const calls = { onChoose, onAdd, onRename, onRenamed, onClose, onMove };
      scrolled.mockClear();
      const list = overflow();
      expect(scrolled.mock.calls).toEqual([['Review×']]);
      const arrows = () => [...view.container.querySelectorAll<HTMLElement>('.layout-tab-arrow')];
      expect(arrows().map((each) => each.style.visibility)).toEqual(['hidden', '']);
      list.scrollLeft = 200;
      fireEvent.scroll(list);
      expect(arrows().map((each) => each.style.visibility)).toEqual(['', 'hidden']);
      expect(scrolled).toHaveBeenCalledTimes(1);
      view.rerender(<LayoutTabs tabs={[THREE[1]!, THREE[0]!, THREE[2]!]} shown="lt-1" renaming={null} {...calls} />);
      expect(scrolled).toHaveBeenCalledTimes(2);
    } finally {
      delete (Element.prototype as Partial<Element>).scrollIntoView;
    }
  });

  it('a marked tab says new, and so does the arrow that leads to it', () => {
    const { view } = draw({ marked: new Set(['lt-2']) });
    const marked = screen.getByRole('tab', { name: /Tab 3/ });
    expect(marked.textContent).toBe('Tab 3 new');
    expect(marked.title).toBe('Tab 3. An agent added a panel here');
    const list = screen.getByRole('tablist');
    list.getBoundingClientRect = () => ({ left: 0, right: 100 }) as DOMRect;
    marked.parentElement!.getBoundingClientRect = () => ({ left: 200, right: 300 }) as DOMRect;
    overflow();
    const arrows = [...view.container.querySelectorAll('.layout-tab-arrow')];
    expect(arrows.map((arrow) => arrow.textContent)).toEqual(['‹', 'new›']);
  });

  it('the earlier arrow says new for a marked tab out of view before the others', () => {
    const { view } = draw({ marked: new Set(['main']) });
    const list = screen.getByRole('tablist');
    list.getBoundingClientRect = () => ({ left: 0, right: 100 }) as DOMRect;
    screen.getByRole('tab', { name: /Tab 1/ }).parentElement!.getBoundingClientRect = () =>
      ({ left: -200, right: -100 }) as DOMRect;
    Object.defineProperty(list, 'clientWidth', { configurable: true, value: 100 });
    Object.defineProperty(list, 'scrollWidth', { configurable: true, value: 300 });
    list.scrollLeft = 200;
    fireEvent.scroll(list);
    const arrows = [...view.container.querySelectorAll('.layout-tab-arrow')];
    expect(arrows.map((arrow) => arrow.textContent)).toEqual(['‹new', '›']);
  });

  it('keeps the arrows one width and a tab wide enough for its number', () => {
    const rules = parseRules(readFileSync(resolve(srcRoot, 'shell/shell.css'), 'utf8'));
    const declared = (selector: string) => rules.find((rule) => rule.selector === selector)?.declarations;
    expect(declared('.layout-tab-arrow')).toMatchObject({ flex: 'none', width: '44px' });
    expect(declared('.layout-tab-wrap')).toMatchObject({ 'min-width': '80px' });
  });

  it('says what it is given in a polite live region', () => {
    const { view } = draw({ announcement: 'Review moved to place 2 of 3' });
    expect(view.container.querySelector('[aria-live="polite"]')?.textContent).toBe('Review moved to place 2 of 3');
  });
});
