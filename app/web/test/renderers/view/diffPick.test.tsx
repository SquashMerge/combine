import { act, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { View } from '../../../src/renderers/view/View';
import { DiffCommentsContext } from '../../../src/renderers/view/diffComments';
import type { DiffAnchor, DiffComments, Picking } from '../../../src/renderers/view/diffComments';
import { focusPicked } from '../../../src/renderers/view/diffPick';
import type { ViewInteraction } from '../../../src/renderers/view/viewInteraction';
import { DIFF, DIFFS, file, layOut, row, scroll, settle, viewport } from '../../support/diffPanel';
import type { Layout } from '../../support/diffPanel';

/** Two hunks, with lines of each kind. Rows start at 28px under the header, and each is 18px. */
const PATCH = [
  'index 1a2b3c4..5d6e7f8 100644', '@@ -1,6 +1,6 @@',
  ' one', ' two', '-three', '-four', '+drei', '+vier', '+extra', ' five', '-six',
  '@@ -7,2 +7,2 @@', ' seven', ' eight', '',
].join('\n');
const RECORD = { path: 'src/a.ts', patch: PATCH };

let picks: [DiffAnchor, Picking][];
let layout: Layout;

function Panel({ records, view = DIFFS, comments, interaction }: {
  records: readonly unknown[]; view?: unknown; comments: DiffComments | undefined; interaction?: ViewInteraction | undefined;
}) {
  return (
    <DiffCommentsContext.Provider value={comments}>
      <View view={view} records={records} nowMs={0} zone={0} interaction={interaction} />
    </DiffCommentsContext.Provider>
  );
}

const offer = (over: Partial<DiffComments> = {}): DiffComments =>
  ({ subject: null, picked: null, pick: (anchor, how) => { picks.push([anchor, how]); }, ...over });

function show(records: readonly unknown[] = [RECORD], over: Partial<DiffComments> | null = {}, options: {
  width?: number; view?: unknown; interaction?: ViewInteraction;
} = {}) {
  layout = layOut({ width: options.width ?? 640 });
  const comments = over === null ? undefined : offer(over);
  const drawn = render(<Panel records={records} view={options.view} comments={comments} interaction={options.interaction} />);
  settle(layout);
  return {
    ...drawn,
    again(next: Partial<DiffComments>, with_ = records) {
      drawn.rerender(<Panel records={with_} view={options.view} comments={offer(next)} interaction={options.interaction} />);
      settle(layout);
    },
  };
}

const lineRow = (side: 'old' | 'new', n: number, at = 0) =>
  row(at).querySelector<HTMLElement>(`.combine-view__diff-row[data-${side}-line="${n}"]`)!;
/** The number of that line; `side` is the gutter's own in two columns. */
const number = (side: 'old' | 'new', n: number, at = 0) => [...lineRow(side, n, at).querySelectorAll<HTMLElement>('.combine-view__diff-num')]
  .find((cell, index) => cell.dataset.n === String(n) && (cell.dataset.side ?? (index === 0 ? 'old' : 'new')) === side)!;
const middle = (element: HTMLElement) => element.closest<HTMLElement>('.combine-view__diff-row')!.getBoundingClientRect().top + 9;
const press = (cell: HTMLElement, init: MouseEventInit = {}) => fireEvent.mouseDown(cell, { button: 0, buttons: 1, clientY: middle(cell), ...init });
const move = (clientY: number, buttons = 1) => fireEvent.mouseMove(document, { clientY, buttons });
const release = (target: Element | Document = document) => fireEvent.mouseUp(target, { button: 0 });
function click(cell: HTMLElement, init: MouseEventInit = {}) {
  press(cell, init);
  release(cell);
  fireEvent.click(cell, { detail: 1, ...init });
}
const ranges = () => picks.map(([{ side, start, end }, { by, extended }]) => `${side} ${start}-${end} ${by}${extended ? ' extended' : ''}`);
const marked = () => [...viewport().querySelectorAll<HTMLElement>('.combine-view__diff-num[data-picked]')].map((cell) => cell.dataset.n);

beforeEach(() => { picks = []; });
afterEach(async () => {
  vi.useRealTimers();
  // The click a press may still take.
  await new Promise((done) => { setTimeout(done); });
  document.getSelection()?.removeAllRanges();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

describe('31: the pointer', () => {
  it('picks the line whose number is clicked: the new side in one column, the old of a removed line', () => {
    show();
    click(number('new', 1));
    click(number('old', 2));
    click(number('old', 3));
    click(number('new', 4));
    expect(ranges()).toEqual(['new 1-1 pointer', 'new 2-2 pointer', 'old 3-3 pointer', 'new 4-4 pointer']);
    expect(picks[2]![0].lines).toEqual([{ text: 'three', changed: true, cut: false }]);
  });

  it('picks the side that is pressed in two columns', () => {
    show([RECORD], {}, { width: 1_000 });
    click(number('old', 1));
    click(number('new', 1));
    expect(ranges()).toEqual(['old 1-1 pointer', 'new 1-1 pointer']);
  });

  it('picks a range by a drag down and up, on the side it began, once the button is let go', () => {
    show();
    press(number('new', 2));
    move(middle(lineRow('new', 4)));
    expect(marked()).toEqual(['2', '3', '4']);
    expect(picks).toEqual([]);
    release();
    press(number('new', 4));
    // Over a line of the other side it reaches the last one of its own.
    move(middle(lineRow('old', 3)));
    release();
    expect(ranges()).toEqual(['new 2-4 pointer', 'new 3-4 pointer']);
    expect(marked()).toEqual([]);
  });

  it('stops at the edge of the hunk, below the lines and under the header', () => {
    show();
    press(number('new', 5));
    move(middle(lineRow('new', 8)));
    release();
    press(number('new', 5));
    move(5_000);
    release();
    press(number('new', 2));
    move(-300);
    release();
    press(number('new', 8));
    move(middle(lineRow('new', 1)));
    release();
    expect(ranges()).toEqual(['new 5-6 pointer', 'new 5-6 pointer', 'new 1-2 pointer', 'new 7-8 pointer']);
  });

  it('reaches no line scrolled out of sight', () => {
    show([file(0, 100)]);
    scroll(181);
    settle(layout);
    press(number('new', 20));
    move(-300);
    release();
    // Here a header doesn't stick, so the list's top is the edge.
    expect(lineRow('new', 8).getBoundingClientRect().bottom).toBeGreaterThan(0);
    expect(lineRow('new', 7).getBoundingClientRect().bottom).toBeLessThanOrEqual(0);
    expect(ranges()).toEqual(['new 8-20 pointer']);
  });

  it('ends when the button turns out to have been let go outside, and is dropped when the window loses the focus', () => {
    show();
    press(number('new', 1));
    move(middle(lineRow('new', 3)));
    move(400, 0);
    move(middle(lineRow('new', 5)));
    expect(ranges()).toEqual(['new 1-3 pointer']);
    press(number('new', 1));
    act(() => { window.dispatchEvent(new Event('blur')); });
    release();
    fireEvent.click(number('new', 1), { detail: 1 });
    expect(picks).toHaveLength(1);
    expect(marked()).toEqual([]);
  });

  it('drops a drag when a newer diff takes the lines away', () => {
    const drawn = show();
    press(number('new', 1));
    drawn.again({}, [{ ...RECORD, patch: PATCH.replace('5d6e7f8', '9999999').replace(' one', ' uno') }]);
    move(middle(lineRow('new', 3)));
    release();
    expect(picks).toEqual([]);
  });

  it('drops a drag when the layout changes under it', () => {
    show();
    press(number('new', 5));
    layout.dimensions.width = 1_000;
    settle(layout);
    move(middle(lineRow('new', 6)));
    expect(marked()).toEqual([]);
    release();
    press(number('new', 5));
    layout.dimensions.width = 640;
    settle(layout);
    release();
    expect(picks).toEqual([]);
  });

  it('takes no later click for that of a press let go outside', () => {
    show();
    press(number('new', 1));
    move(400, 0);
    const heard = vi.fn();
    document.addEventListener('click', heard);
    fireEvent.mouseDown(document.body, { button: 0 });
    fireEvent.mouseUp(document.body, { button: 0 });
    fireEvent.click(document.body);
    document.removeEventListener('click', heard);
    expect(heard).toHaveBeenCalledTimes(1);
  });

  it('leaves other buttons, and Ctrl-click, alone', () => {
    show();
    expect(press(number('new', 1), { button: 2 })).toBe(true);
    expect(press(number('new', 1), { ctrlKey: true })).toBe(true);
    release();
    expect(picks).toEqual([]);
  });

  it('extends the pick with Shift: down, up, shorter, past the hunk and over the other side', () => {
    const drawn = show();
    click(number('new', 3));
    const picked = { anchor: picks[0]![0], fixed: false };
    drawn.again({ picked });
    for (const cell of [number('new', 5), number('new', 1), number('new', 8), number('old', 6)]) click(cell, { shiftKey: true });
    expect(ranges().slice(1)).toEqual([
      'new 3-5 pointer extended', 'new 1-3 pointer extended', 'new 3-6 pointer extended', 'new 3-6 pointer extended',
    ]);
    drawn.again({ picked: { anchor: picks[1]![0], fixed: false } });
    click(number('new', 4), { shiftKey: true });
    click(number('new', 1), { shiftKey: true });
    expect(ranges().slice(-2)).toEqual(['new 3-4 pointer extended', 'new 1-5 pointer extended']);
  });

  it('moves the nearer end for a Shift-click inside the range', () => {
    const drawn = show();
    const from = (cell: HTMLElement, to: HTMLElement) => { press(cell); move(middle(to)); release(); };
    from(number('new', 1), lineRow('new', 6));
    expect(ranges()).toEqual(['new 1-6 pointer']);
    drawn.again({ picked: { anchor: picks[0]![0], fixed: false } });
    for (const n of [2, 5, 1, 6]) click(number('new', n), { shiftKey: true });
    expect(ranges().slice(1)).toEqual([
      'new 2-6 pointer extended', 'new 1-5 pointer extended', 'new 1-6 pointer extended', 'new 1-6 pointer extended',
    ]);
  });

  it('takes a Shift-click for a click with nothing picked, on a saved draft and with the pick in another file', () => {
    const drawn = show([RECORD, { ...RECORD, path: 'src/b.ts' }]);
    click(number('new', 3), { shiftKey: true });
    const { 0: anchor } = picks[0]!;
    drawn.again({ picked: { anchor, fixed: true } });
    click(number('new', 5), { shiftKey: true });
    drawn.again({ picked: { anchor, fixed: false } });
    click(number('new', 5, 1), { shiftKey: true });
    expect(ranges()).toEqual(['new 3-3 pointer', 'new 5-5 pointer', 'new 5-5 pointer']);
    expect(picks[2]![0].path).toBe('src/b.ts');
  });
});

describe('32: a press on a number', () => {
  const acting = { node: 'list', item: { ...DIFF, on: { click: [{ type: 'copy', value: '/path' }], double_click: [{ type: 'copy', value: '/path' }] } } };
  const listening = () => {
    const send = vi.fn();
    return { send, interaction: { enabled: () => true, send } as unknown as ViewInteraction };
  };

  it('runs no row action, starts no selection and leaves the focus', () => {
    vi.useFakeTimers();
    const { send, interaction } = listening();
    show([RECORD], {}, { view: acting, interaction });
    const outside = document.body.appendChild(document.createElement('input'));
    outside.focus();
    const cell = number('new', 2);
    expect(press(cell)).toBe(false);
    release(cell);
    fireEvent.click(cell, { detail: 1 });
    fireEvent.doubleClick(cell);
    expect(send).not.toHaveBeenCalled();
    expect(document.activeElement).toBe(outside);
    outside.remove();
    // The code is still the row's to act on.
    vi.runAllTimers();
    fireEvent.click(lineRow('new', 2).querySelector('.combine-view__diff-text')!);
    expect(send).toHaveBeenCalledTimes(1);
  });

  it('leaves the focus on a line, and opens no context menu of the row', () => {
    const { send, interaction } = listening();
    show([RECORD], {}, {
      view: { node: 'list', item: { ...DIFF, on: { context_menu: [{ type: 'copy', value: '/path' }] } } }, interaction,
    });
    act(() => lineRow('new', 1).focus());
    click(number('new', 2));
    expect(document.activeElement).toBe(lineRow('new', 1));
    fireEvent.contextMenu(number('new', 2));
    expect(send).not.toHaveBeenCalled();
    fireEvent.contextMenu(lineRow('new', 2));
    expect(send).toHaveBeenCalledTimes(1);
  });

  it('runs none after a drag either, whose click goes to what holds both ends, and lets later ones by', () => {
    vi.useFakeTimers();
    const { send, interaction } = listening();
    show([RECORD], {}, { view: acting, interaction });
    press(number('new', 2));
    move(middle(lineRow('new', 4)));
    release();
    fireEvent.click(screen.getByRole('region'));
    expect(send).not.toHaveBeenCalled();
    vi.runAllTimers();
    fireEvent.click(screen.getByRole('region'));
    expect(send).toHaveBeenCalledTimes(1);
  });

  it('keeps a text selection, which Shift would otherwise extend there', () => {
    show();
    const text = lineRow('new', 1).querySelector('.combine-view__diff-text')!;
    const selection = document.getSelection()!;
    selection.setBaseAndExtent(text.firstChild!, 0, text.firstChild!, 2);
    const extend = vi.spyOn(selection, 'extend');
    Object.defineProperty(document, 'caretRangeFromPoint', { configurable: true, value: () => {
      const range = document.createRange();
      range.setStart(lineRow('new', 5).querySelector('.combine-view__diff-text')!.firstChild!, 1);
      return range;
    } });
    click(number('new', 5), { shiftKey: true });
    expect(extend).not.toHaveBeenCalled();
    expect(selection.toString()).toBe('on');
    Reflect.deleteProperty(document, 'caretRangeFromPoint');
  });
});

describe('33: the keyboard', () => {
  const key = (line: HTMLElement, init: KeyboardEventInit = {}) => {
    act(() => line.focus());
    return fireEvent.keyDown(line, { key: init.shiftKey ? 'C' : 'c', ...init });
  };

  it.each([[640, 'one'], [1_000, 'two']])('C takes the new side or the only one, Shift+C the old, at %ipx', (width, columns) => {
    show([RECORD], {}, { width });
    key(lineRow('new', 1));
    key(lineRow('new', 1), { shiftKey: true });
    key(lineRow('new', 5));
    expect(key(lineRow('new', 5), { shiftKey: true })).toBe(true);
    key(lineRow('old', 6));
    key(lineRow('old', 3));
    key(lineRow('new', 3), { shiftKey: true });
    key(lineRow('old', 6), { shiftKey: true });
    expect(ranges()).toEqual([
      'new 1-1 key', 'old 1-1 key', 'new 5-5 key', 'old 6-6 key',
      ...(columns === 'one' ? ['old 3-3 key'] : ['new 3-3 key', 'old 3-3 key']), 'old 6-6 key',
    ]);
  });

  it('does nothing for a shortcut, a repeat, an input method, or off a line', () => {
    show();
    const line = lineRow('new', 1);
    for (const init of [{ metaKey: true }, { ctrlKey: true }, { altKey: true }, { repeat: true }, { isComposing: true }]) {
      expect(key(line, init)).toBe(true);
    }
    fireEvent.keyDown(screen.getByRole('region'), { key: 'c' });
    expect(picks).toEqual([]);
  });

  it("runs the View's own action for the key instead", () => {
    const send = vi.fn();
    show([RECORD], {}, {
      view: { node: 'list', item: { ...DIFF, on: { key: { c: [{ type: 'copy', value: '/path' }] } } } },
      interaction: { enabled: () => true, send } as unknown as ViewInteraction,
    });
    key(lineRow('new', 1));
    expect(send).toHaveBeenCalledTimes(1);
    expect(picks).toEqual([]);
  });
});

it('34: extends from a line that is no longer mounted', () => {
  const drawn = show([file(0, 450)]);
  click(number('new', 2));
  drawn.again({ picked: { anchor: picks[0]![0], fixed: false } });
  for (let pass = 0; pass < 3; pass += 1) {
    scroll(7_600);
    settle(layout);
  }
  expect(lineRow('new', 2)).toBeNull();
  click(number('new', 400), { shiftKey: true });
  expect(ranges().at(-1)).toBe('new 2-400 pointer extended');
});

describe('35: the focus goes back', () => {
  const given = (by: 'pointer' | 'key', anchor = picks[0]![0]) => {
    let back = false;
    act(() => { back = focusPicked(document, anchor, by); });
    return back;
  };

  it('to the line after a key, where it is now, and to the file after the pointer', () => {
    const drawn = show();
    click(number('new', 5));
    expect(given('key')).toBe(true);
    expect(document.activeElement).toBe(lineRow('new', 5));
    given('pointer');
    expect(document.activeElement).toBe(row(0));
    drawn.again({}, [{ ...RECORD, patch: PATCH.replace('5d6e7f8', '9999999').replace('+1,6', '+2,6').replace('+7,2', '+8,2') }]);
    given('key');
    expect(document.activeElement).toBe(lineRow('new', 6));
  });

  it('to the file where the line is gone, and nowhere where the file is', () => {
    const drawn = show();
    click(number('new', 5));
    drawn.again({}, [{ ...RECORD, patch: PATCH.replace('5d6e7f8', '9999999').replace('+extra', '+other') }]);
    expect(given('key')).toBe(true);
    expect(document.activeElement).toBe(row(0));
    drawn.again({}, [{ ...RECORD, path: 'src/b.ts' }]);
    expect(given('key')).toBe(false);
  });
});

describe('36: where lines are not offered', () => {
  const nothing = () => {
    const root = document.querySelector('.combine-view__diff')!;
    expect(root.querySelector('[data-pickable], [role="button"], [aria-description]')).toBeNull();
    const line = root.querySelector<HTMLElement>('.combine-view__diff-row[data-new-line="1"]')!;
    const cell = line.querySelector<HTMLElement>('.combine-view__diff-num[data-n]')!;
    expect(fireEvent.mouseDown(cell, { button: 0 })).toBe(true);
    fireEvent.mouseUp(cell, { button: 0 });
    fireEvent.click(cell);
    act(() => line.focus());
    fireEvent.keyDown(line, { key: 'c' });
    expect(picks).toEqual([]);
  };

  it('offers none without comments', () => {
    show([RECORD], null);
    nothing();
  });
  it('offers none offline, and still marks the lines the box is on', () => {
    const drawn = show();
    click(number('new', 2));
    const { 0: anchor } = picks.pop()!;
    drawn.again({ pick: undefined, picked: { anchor, fixed: false } });
    nothing();
    expect(marked()).toEqual(['2']);
  });
  it('offers none for a file without a path', () => {
    show([{ patch: PATCH }]);
    nothing();
  });
  it('offers none in a list that does not fill its panel', () => {
    show([RECORD], {}, { view: { node: 'stack', children: [DIFFS] } });
    nothing();
  });
});

describe('the controls and the marks', () => {
  it('names one number of each line, on the side it takes, and adds no tab stop', () => {
    const drawn = show();
    const names = () => [...row(0).querySelectorAll('.combine-view__diff-num[role="button"]')].map((cell) => cell.getAttribute('aria-label'));
    expect(names().slice(0, 4)).toEqual(['Comment on new line 1', 'Comment on new line 2', 'Comment on old line 3', 'Comment on old line 4']);
    expect(names()).toHaveLength(row(0).querySelectorAll('.combine-view__diff-row').length);
    expect(row(0).querySelectorAll('.combine-view__diff-lines [tabindex]:not([tabindex="-1"])')).toHaveLength(0);
    expect(row(0).querySelector('.combine-view__diff-num')!.textContent).toBe('');
    drawn.unmount();
    vi.restoreAllMocks();
    show([RECORD], {}, { width: 1_000 });
    expect(names().slice(0, 2)).toEqual(['Comment on old line 1', 'Comment on new line 1']);
  });

  it("takes a screen reader's click, which has no press before it", () => {
    show();
    fireEvent.click(screen.getByRole('button', { name: 'Comment on new line 2' }));
    expect(ranges()).toEqual(['new 2-2 pointer']);
  });

  it('marks the lines the box is on, and says so, at their place in a newer diff', () => {
    const drawn = show();
    press(number('new', 3));
    move(middle(lineRow('new', 5)));
    release();
    const picked = { anchor: picks[0]![0], fixed: false };
    drawn.again({ picked });
    expect(marked()).toEqual(['3', '4', '5']);
    expect(lineRow('new', 4).getAttribute('aria-label')).toMatch(/, selected$/);
    expect(lineRow('old', 3).getAttribute('aria-label')).not.toContain('selected');
    drawn.again({ picked }, [{ ...RECORD, patch: PATCH.replace('5d6e7f8', '9999999').replace('+1,6', '+2,6').replace('+7,2', '+8,2') }]);
    expect(marked()).toEqual(['4', '5', '6']);
    drawn.again({ picked: { ...picked, anchor: { ...picked.anchor, subject: { id: 'a'.repeat(16), label: '' } } } });
    expect(marked()).toEqual([]);
  });

  it('says which side of a line with both is picked', () => {
    const drawn = show([RECORD], {}, { width: 1_000 });
    click(number('old', 1));
    drawn.again({ picked: { anchor: picks[0]![0], fixed: false } });
    expect(lineRow('new', 1).getAttribute('aria-label')).toMatch(/, old line selected$/);
    expect(viewport().querySelectorAll('[data-picked]')).toHaveLength(2);
  });
});
