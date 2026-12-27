import { act, fireEvent, render, screen, within } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { DecimalU64 } from '../../../src/model/ids';
import { View } from '../../../src/renderers/view/View';
import { cardKey, DiffCommentsContext } from '../../../src/renderers/view/diffComments';
import type { CardAction, DiffAnchor, DiffCard, DiffComments, PlacedCard } from '../../../src/renderers/view/diffComments';
import type { ViewInteraction } from '../../../src/renderers/view/viewInteraction';
import type { ViewSites } from '../../../src/renderers/view/viewSites';
import {
  DIFF, DIFFS, file, files, foldButton, header, isOpen, layOut, lineAt, offsetOf, placeOf, read, remembered, row, scroll, settle,
  viewport,
} from '../../support/diffPanel';
import type { FileRecord, Layout } from '../../support/diffPanel';

let layout: Layout;
let acts: [string, CardAction][];
let go: ((anchor: DiffAnchor) => void) | undefined;

const text = (n: number) => (n % 10 === 5 ? `new ${n}` : `line ${n}`);
/** Lines `start` to `end` of the new side of a made-up file. */
const on = (start: number, end = start, over: Partial<DiffAnchor> = {}): DiffAnchor => ({
  type: 'diff', path: 'src/file-0.ts', side: 'new', section: 0, start, end, blob: 'b1b1b1b',
  lines: Array.from({ length: end - start + 1 }, (_, at) => ({ text: text(start + at), changed: false, cut: false })),
  subject: null, lost: false, ...over,
});
const card = (id: number, anchor: DiffAnchor, over: Partial<DiffCard> = {}): DiffCard => ({
  id: String(id) as DecimalU64, anchor, text: `comment ${id}`, label: 'Not sent', said: null, note: null,
  buttons: [{ action: 'edit', label: 'Edit' }, { action: 'remove', label: 'Delete' }],
  finished: false, waiting: false, ...over,
});

function mount(records: readonly FileRecord[], cards: readonly DiffCard[], options: {
  width?: number; view?: unknown; interaction?: ViewInteraction; sites?: ViewSites; subject?: DiffComments['subject'];
} = {}) {
  layout = layOut({ width: options.width ?? 640 });
  const reach: NonNullable<DiffComments['reach']> = (to) => {
    go = to;
    return () => { go = undefined; };
  };
  const pick = () => {};
  const doIt = (id: DecimalU64, action: CardAction) => { acts.push([id, action]); };
  const tree = (drawn: readonly FileRecord[], shown: readonly DiffCard[], more: Partial<DiffComments>) => (
    <DiffCommentsContext.Provider value={{ subject: options.subject ?? null, picked: null, pick, reach, cards: shown, act: doIt, ...more }}>
      <View view={options.view ?? DIFFS} records={drawn} nowMs={0} zone={0} interaction={options.interaction} sites={options.sites} />
    </DiffCommentsContext.Provider>
  );
  const drawn = render(tree(records, cards, {}));
  settle(layout);
  return {
    unmount: drawn.unmount,
    draw(next: readonly DiffCard[], with_ = records, more: Partial<DiffComments> = {}) {
      drawn.rerender(tree(with_, next, more));
      settle(layout);
    },
  };
}

const cardOf = (id: number) => viewport().querySelector<HTMLElement>(`[data-comment="${id}"]`);
const drawnCards = (within_: ParentNode = viewport()) =>
  [...within_.querySelectorAll<HTMLElement>('[data-comment]')].map((each) => each.dataset.comment);
/** The line the card is under. */
const lineOf = (id: number) => cardOf(id)?.closest('[data-cards]')?.previousElementSibling as HTMLElement | null | undefined;
const goTo = (anchor: DiffAnchor) => {
  act(() => go!(anchor));
  settle(layout);
  settle(layout);
};
const press = (id: number, name: string, detail = 1) =>
  fireEvent.click(within(cardOf(id)!).getByRole('button', { name }), { detail });

beforeEach(() => {
  acts = [];
  go = undefined;
});
afterEach(() => {
  vi.useRealTimers();
  document.getSelection()?.removeAllRanges();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

describe('37: where a card is', () => {
  it('says what else a send takes along, on the card and on the button that sends', () => {
    const buttons = [{ action: 'remove' as const, label: 'Delete' }, { action: 'send_draft' as const, label: 'Send to codex' }];
    mount(files(1), [card(1, on(3), { buttons, also: 'Also sends 1 waiting request' })]);
    const within_ = within(cardOf(1)!);
    const describedBy = (name: string) => within_.getByRole('button', { name }).getAttribute('aria-describedby');
    expect(describedBy('Delete')).toBeNull();
    expect(document.getElementById(describedBy('Send to codex')!)!.textContent).toBe('Also sends 1 waiting request');
  });

  it('is under the last line of its range, in the order made, on its own side of two columns', () => {
    const cards = [card(1, on(3, 7)), card(2, on(7)), card(3, on(8, 8, { side: 'old', blob: 'a1a1a1a' }))];
    mount(files(1), cards);
    expect(lineOf(1)).toBe(lineAt(0, 7));
    expect(drawnCards(lineOf(1)!.nextElementSibling!)).toEqual(['1', '2']);
    expect(lineOf(3)).toBe(lineAt(0, 8));
    layout.dimensions.width = 1_000;
    settle(layout);
    expect(lineOf(1)!.dataset.newLine).toBe('7');
    expect([1, 2, 3].map((id) => cardOf(id)!.dataset.on)).toEqual(['new', 'new', 'old']);
  });

  it('is named by its lines and state, and its line by the number of them', () => {
    mount(files(1), [card(1, on(12, 14)), card(2, on(14), { label: 'Sent to Claude' }), card(3, on(20))]);
    expect(screen.getAllByRole('group', { name: /^Comment/ }).map((each) => each.getAttribute('aria-label'))).toEqual([
      'Comment on new lines 12 to 14, Not sent', 'Comment on new line 14, Sent to Claude', 'Comment on new line 20, Not sent',
    ]);
    expect(lineAt(0, 14)!.getAttribute('aria-label')).toMatch(/, 2 comments$/);
    expect(lineAt(0, 20)!.getAttribute('aria-label')).toMatch(/, 1 comment$/);
    expect(lineAt(0, 13)!.getAttribute('aria-label')).not.toMatch(/comment/);
  });

  it('has its buttons among the tab stops of the active file only', () => {
    mount(files(2, 5), [card(1, on(3)), card(2, on(3, 3, { path: 'src/file-1.ts' }))]);
    const stops = (id: number) => within(cardOf(id)!).getAllByRole('button', { hidden: true }).map((each) => each.tabIndex);
    expect(stops(1)).toEqual([0, 0]);
    expect(stops(2)).toEqual([-1, -1]);
  });

  it('counts its measured height for what is below, wrapped or not', () => {
    const shown = mount(files(2, 30), []);
    const before = offsetOf(header(1));
    shown.draw([card(1, on(3)), card(2, on(3)), card(3, on(9), { finished: true })]);
    expect(offsetOf(header(1))).toBe(before + 90 + 90 + 30);
    fireEvent.click(screen.getByRole('button', { name: 'Wrap long lines' }));
    settle(layout);
    const wrapped = offsetOf(header(1));
    shown.draw([]);
    expect(offsetOf(header(1))).toBe(wrapped - 210);
  });
});

describe('38: the line being read stays', () => {
  const others = [card(8, on(60))];
  it.each([['above', 30], ['at', 60], ['below', 65]])('as a card comes, is answered, finishes and goes %s it', (_where, n) => {
    const shown = mount(files(3, 200), others);
    read(layout, 0, 60);
    const steps = [
      [...others, card(9, on(n))],
      [...others, card(9, on(n), { said: { by: 'Claude', text: 'Done.' } })],
      [...others, card(9, on(n), { finished: true })],
      others,
    ];
    for (const step of steps) {
      shown.draw(step);
      expect(offsetOf(lineAt(0, 60))).toBe(28);
    }
  });

  it('as a card comes in a file above that isn’t mounted, and in the header of its own', () => {
    const shown = mount(files(40, 100), []);
    read(layout, 30, 60);
    expect(row(1)).toBeNull();
    shown.draw([card(1, on(3, 3, { path: 'src/file-1.ts' }))]);
    expect(offsetOf(lineAt(30, 60))).toBe(28);
    shown.draw([card(2, on(3, 3, { path: 'src/file-30.ts', blob: 'c1c1c1c', lines: [{ text: 'gone', changed: false, cut: false }] }))]);
    expect(offsetOf(lineAt(30, 60))).toBe(28);
  });
});

describe('39: only what is near is mounted', () => {
  it('mounts no card of a far chunk or file, and settles the heights on arrival', () => {
    mount(files(6, 400), [card(1, on(390)), card(2, on(20, 20, { path: 'src/file-5.ts' }))]);
    expect(drawnCards()).toEqual([]);
    read(layout, 0, 385);
    expect(lineOf(1)).toBe(lineAt(0, 390));
    expect(offsetOf(cardOf(1)!.parentElement)).toBe(offsetOf(lineAt(0, 390)) + 18);
    // The estimate of the card was 72px and it is 90: the lines after it follow it.
    expect(offsetOf(lineAt(0, 391))).toBe(offsetOf(lineAt(0, 390)) + 18 + 90);
    read(layout, 5, 18);
    expect(drawnCards()).toEqual(['2']);
  });

  it('keeps what a chunk measured once it is left, and counts a usual card for what changed since', () => {
    const cards = [card(1, on(3))];
    const shown = mount(files(1, 400), cards);
    /** What is above the file's line 300, which is in its fourth chunk. */
    const above = () => offsetOf(lineAt(0, 300)) - offsetOf(row(0));
    read(layout, 0, 300);
    expect(drawnCards()).toEqual([]);
    const lines = 28 + (299 + 30) * 18;
    expect(above()).toBe(lines + 90);
    shown.draw([...cards, card(2, on(4))]);
    expect(above()).toBe(lines + 72 + 72);
    expect(offsetOf(lineAt(0, 300))).toBe(28);
  });

  it('counts a usual card in files that aren’t mounted, measured before or not', () => {
    const shown = mount(files(40, 100), []);
    read(layout, 30, 60);
    expect([row(1), row(12)]).toEqual([null, null]);
    const top = placeOf(30);
    shown.draw([card(1, on(3, 3, { path: 'src/file-1.ts' }))]);
    expect(placeOf(30)).toBe(top + 72);
    shown.draw([card(1, on(3, 3, { path: 'src/file-1.ts' })), card(2, on(3, 3, { path: 'src/file-12.ts' }), { finished: true })]);
    expect(placeOf(30)).toBe(top + 72 + 32);
  });

  it('mounts few of fifty drafts over a file of 5,000 lines', () => {
    mount([file(0, 5_000)], Array.from({ length: 50 }, (_, at) => card(at + 1, on(at * 100 + 1))));
    fireEvent.click(foldButton(0));
    settle(layout);
    expect(isOpen(0)).toBe(true);
    expect(drawnCards().length).toBeLessThan(4);
  });
});

describe('40: copying and moving across a card', () => {
  const copied = (from: HTMLElement, to: HTMLElement): string[] => {
    const code = (line: HTMLElement) => line.querySelector('.combine-view__diff-text')!.firstChild!;
    act(() => {
      document.getSelection()!.setBaseAndExtent(code(from), 0, code(to), code(to).textContent!.length);
      document.dispatchEvent(new Event('selectionchange'));
    });
    let written = '';
    const event = new Event('copy', { bubbles: true, cancelable: true });
    Object.defineProperty(event, 'clipboardData', { value: { setData: (_type: string, data: string) => { written = data; } } });
    act(() => { code(from).dispatchEvent(event); });
    return written.split('\n');
  };

  it('copies the code alone, across cards and after them, in their chunk and the next', () => {
    mount(files(1, 200), [card(1, on(2)), card(2, on(2)), card(3, on(6))]);
    expect(copied(lineAt(0, 1)!, lineAt(0, 4)!)).toEqual(['line 1', 'line 2', 'line 3', 'line 4']);
    expect(copied(lineAt(0, 7)!, lineAt(0, 9)!)).toEqual(['line 7', 'line 8', 'line 9']);
    // Its second chunk starts at the 101st row, line 92.
    read(layout, 0, 85);
    const long = copied(lineAt(0, 3)!, lineAt(0, 101)!);
    expect([long[0], long.at(-1), long.length]).toEqual(['line 3', 'line 101', 99 + 10]);
  });

  it('moves from line to line by the arrows, past the cards', () => {
    mount(files(1), [card(1, on(2)), card(2, on(3))]);
    act(() => lineAt(0, 2)!.focus());
    for (const n of [3, 4]) {
      fireEvent.keyDown(document.activeElement!, { key: 'ArrowDown' });
      expect(document.activeElement).toBe(lineAt(0, n));
    }
    fireEvent.keyDown(document.activeElement!, { key: 'ArrowUp' });
    expect(document.activeElement).toBe(lineAt(0, 3));
  });

  it('takes no selection from a press on a card, nor extends one to it', () => {
    mount(files(1), [card(1, on(2))]);
    expect(fireEvent.mouseDown(cardOf(1)!, { button: 0 })).toBe(false);
    const range = copied(lineAt(0, 1)!, lineAt(0, 1)!);
    fireEvent.mouseDown(cardOf(1)!, { button: 0, shiftKey: true });
    expect(range).toEqual(['line 1']);
    expect(document.getSelection()!.toString()).toBe('line 1');
  });
});

it('40: a Shift-drag stops at the line above a card, and goes on after it', () => {
  mount(files(1), [card(1, on(2))]);
  const node = (element: Element) => document.createTreeWalker(element, NodeFilter.SHOW_TEXT).nextNode()!;
  let under: Node = node(lineAt(0, 2)!.querySelector('.combine-view__diff-text')!);
  Object.defineProperty(document, 'caretRangeFromPoint', { configurable: true, value: () => {
    const range = document.createRange();
    range.setStart(under, under.textContent!.length);
    return range;
  } });
  document.getSelection()!.setBaseAndExtent(node(lineAt(0, 1)!.querySelector('.combine-view__diff-text')!), 0, node(lineAt(0, 1)!.querySelector('.combine-view__diff-text')!), 1);
  fireEvent.mouseDown(lineAt(0, 2)!, { button: 0, shiftKey: true });
  const end = under;
  expect(document.getSelection()!.focusNode).toBe(end);
  under = node(cardOf(1)!);
  fireEvent.mouseMove(cardOf(1)!, { buttons: 1 });
  expect(document.getSelection()!.focusNode).toBe(end);
  under = node(lineAt(0, 3)!.querySelector('.combine-view__diff-text')!);
  fireEvent.mouseMove(lineAt(0, 3)!, { buttons: 1 });
  expect(document.getSelection()!.focusNode).toBe(under);
  fireEvent.mouseUp(document);
  Reflect.deleteProperty(document, 'caretRangeFromPoint');
});

it('40: leaves a selection on its side of two columns as a card is pressed', () => {
  mount(files(1), [card(1, on(2))], { width: 1_000 });
  fireEvent.mouseDown(lineAt(0, 1)!.querySelector('.combine-view__diff-code[data-side="old"] .combine-view__diff-text')!, { button: 0 });
  expect(document.documentElement.dataset.diffSide).toBe('old');
  fireEvent.mouseDown(cardOf(1)!, { button: 0 });
  expect(document.documentElement.dataset.diffSide).toBe('old');
  fireEvent.mouseDown(header(0), { button: 0 });
});

describe('40a: what a card keeps to itself', () => {
  const copy = [{ type: 'copy', value: '/path' }];
  it('runs no action of the row or the View by click, double click, menu or key', () => {
    const send = vi.fn();
    const interaction = { enabled: () => true, send } as unknown as ViewInteraction;
    mount(files(1), [card(1, on(2))], {
      view: { node: 'list', item: { ...DIFF, on: { click: copy, double_click: copy, context_menu: copy, key: { x: copy, Enter: copy } } } },
      interaction,
    });
    const button = within(cardOf(1)!).getByRole('button', { name: 'Edit' });
    vi.useFakeTimers();
    for (const target of [cardOf(1)!, button]) {
      fireEvent.click(target, { detail: 1 });
      fireEvent.doubleClick(target);
      fireEvent.contextMenu(target);
      for (const key of ['x', 'Enter', ' ', 'ArrowDown', 'v']) fireEvent.keyDown(target, { key });
    }
    vi.advanceTimersByTime(1_000);
    expect(send).not.toHaveBeenCalled();
    expect(isOpen(0)).toBe(true);
    // The same on a line does run it.
    fireEvent.doubleClick(lineAt(0, 3)!);
    vi.advanceTimersByTime(1_000);
    expect(send).toHaveBeenCalled();
  });

  it('presses no button again for a held key', () => {
    mount(files(1), [card(1, on(2))]);
    const button = within(cardOf(1)!).getByRole('button', { name: 'Delete' });
    for (const key of ['Enter', ' ']) {
      expect([fireEvent.keyDown(button, { key }), fireEvent.keyDown(button, { key, repeat: true })]).toEqual([true, false]);
    }
    expect(fireEvent.keyDown(button, { key: 'Tab', repeat: true })).toBe(true);
  });

  it('lets Escape through', () => {
    mount(files(1), [card(1, on(2))]);
    const heard = vi.fn();
    document.addEventListener('keydown', heard);
    fireEvent.keyDown(cardOf(1)!, { key: 'Escape' });
    fireEvent.keyDown(cardOf(1)!, { key: 'a' });
    document.removeEventListener('keydown', heard);
    expect(heard).toHaveBeenCalledTimes(1);
  });

  it('presses once for a double click, never just after cards changed, and not while off', () => {
    vi.useFakeTimers({ now: 1_000_000 });
    const cards = [card(1, on(2), { buttons: [
      { action: 'edit', label: 'Edit' }, { action: 'remove', label: 'Delete' }, { action: 'show', label: 'Choose an agent' },
    ] })];
    const shown = mount(files(1), cards);
    press(1, 'Delete');
    expect(acts).toEqual([]);
    act(() => vi.advanceTimersByTime(500));
    press(1, 'Delete');
    press(1, 'Delete', 2);
    expect(acts).toEqual([['1', 'remove']]);
    // Another card pushes this one down, under a click on its way to something else.
    shown.draw([card(3, on(1)), ...cards]);
    press(1, 'Delete');
    expect(acts).toHaveLength(1);
    // By a key it is certain which one is meant.
    press(1, 'Edit', 0);
    expect(acts.at(-1)).toEqual(['1', 'edit']);
    act(() => vi.advanceTimersByTime(500));
    shown.draw(cards, undefined, { cardsOff: true });
    act(() => vi.advanceTimersByTime(500));
    press(1, 'Delete');
    expect(acts).toHaveLength(2);
    press(1, 'Choose an agent');
    expect(acts.at(-1)).toEqual(['1', 'show']);
  });
});

describe('40a: a click just after cards changed', () => {
  const cards = [2, 4, 6, 8].map((n) => card(n, on(n)));
  const [one, two, three, four] = cards as [DiffCard, DiffCard, DiffCard, DiffCard];
  const picked = { anchor: on(12), fixed: false };
  const start = () => {
    vi.useFakeTimers({ now: 1_000_000 });
    const shown = mount(files(1), cards);
    act(() => vi.advanceTimersByTime(500));
    return shown;
  };

  it('counts where the user’s own delete is what changed them, several in a row', () => {
    const shown = start();
    press(2, 'Delete');
    shown.draw([two, three, four]);
    press(4, 'Delete');
    shown.draw([three, four]);
    press(6, 'Delete');
    expect(acts).toEqual([['2', 'remove'], ['4', 'remove'], ['6', 'remove']]);
  });

  it('is dropped where another card changed as well, or by itself after that', () => {
    const shown = start();
    press(2, 'Delete');
    shown.draw([two, three, { ...four, label: 'Sent to Claude' }]);
    press(4, 'Delete');
    act(() => vi.advanceTimersByTime(500));
    press(4, 'Delete');
    shown.draw([three, four]);
    act(() => vi.advanceTimersByTime(500));
    // The press on 4 was answered, so what happens to it now is news.
    shown.draw([two, three, four]);
    press(6, 'Delete');
    expect(acts).toEqual([['2', 'remove'], ['4', 'remove']]);
  });

  it('is dropped where the change comes long after the press', () => {
    const shown = start();
    press(2, 'Delete');
    act(() => vi.advanceTimersByTime(5_000));
    shown.draw([two, three, four]);
    press(4, 'Delete');
    expect(acts).toHaveLength(1);
  });

  it('counts where the box made the card, or changed the one it was opened on', () => {
    const shown = start();
    press(2, 'Edit');
    shown.draw(cards, undefined, { picked: { anchor: one.anchor, fixed: true } });
    act(() => vi.advanceTimersByTime(60_000));
    shown.draw([{ ...one, text: 'better' }, two, three, four]);
    press(4, 'Edit');
    shown.draw(cards, undefined, { picked });
    act(() => vi.advanceTimersByTime(60_000));
    shown.draw([...cards, card(12, on(12))]);
    press(6, 'Delete');
    expect(acts).toEqual([['2', 'edit'], ['4', 'edit'], ['6', 'remove']]);
  });

  it('is dropped where an answer comes to another card while the box is open', () => {
    const shown = start();
    shown.draw(cards, undefined, { picked });
    shown.draw([{ ...one, said: { by: 'Claude', text: 'Done.' } }, two, three, four], undefined, { picked });
    press(4, 'Delete');
    expect(acts).toEqual([]);
  });
});

it('44: going to a comment counts as moving the list, so a list handed newer state stays there', () => {
  const records = files(4, 100);
  const { kept, site } = remembered(records);
  mount(records, [], { sites: kept });
  expect(site().read()?.moved ?? false).toBe(false);
  act(() => go!(on(50, 50, { path: 'src/file-2.ts' })));
  expect(site().read()).toMatchObject({ moved: true, place: { key: 'src/file-2.ts', line: { side: 'new', n: 50 } } });
});

describe('41 and 49: what a card says', () => {
  it('shows the comment, the answer and the note, each as plain text', () => {
    const typed = '<b>bold</b> **stars** [a](https://example.com)\nnext';
    mount(files(1), [card(1, on(2), { text: typed, label: 'Working', said: { by: 'Claude', text: typed }, note: '`note`' })]);
    expect(cardOf(1)!.querySelectorAll('b, a, code, em')).toHaveLength(0);
    expect([...cardOf(1)!.querySelectorAll('p')].map((each) => each.textContent)).toEqual([
      'You · new line 2Working', typed, `Claude: ${typed}`, '`note`',
    ]);
  });

  it('shows a finished one as a line with the answer alone', () => {
    mount(files(1), [card(1, on(2), { finished: true, label: 'Done', said: { by: 'Claude', text: 'Reran.' }, note: 'x',
      buttons: [{ action: 'remove', label: 'Remove' }] })]);
    expect(cardOf(1)!.dataset.finished).toBe('true');
    expect(cardOf(1)!.querySelector('.combine-view__diff-comment-text')!.textContent).toBe('Claude: Reran.');
    // Nor is it counted.
    expect(header(0).querySelector('.combine-view__diff-commented')).toBeNull();
  });

  it('is offered whole only where some of it is cut', () => {
    mount(files(1), [card(1, on(2))]);
    const more = () => within(cardOf(1)!).queryByRole('button', { name: 'Show all' });
    expect(more()).toBeNull();
    Object.defineProperty(cardOf(1)!.querySelector('.combine-view__diff-comment-text > p')!, 'scrollHeight', { value: 200 });
    settle(layout);
    fireEvent.click(more()!, { detail: 0 });
    expect(acts).toEqual([['1', 'show']]);
  });
});

describe('42: lines that are lost', () => {
  const gone = (over: Partial<DiffAnchor> = {}) => on(3, 4, { blob: 'c1c1c1c',
    lines: [{ text: 'was here', changed: false, cut: false }, { text: 'and here', changed: false, cut: true }], ...over });

  it('puts the card under the header with its code, and the lines after it', () => {
    const shown = mount(files(1), []);
    const first = offsetOf(lineAt(0, 1));
    shown.draw([card(1, gone()), card(2, on(900)), card(3, on(5))]);
    expect(cardOf(1)!.closest('[data-cards]')).toBeNull();
    expect(cardOf(1)!.textContent).toContain('Outdated');
    expect([...cardOf(1)!.querySelectorAll('.combine-view__diff-quote > span')].map((each) => each.textContent))
      .toEqual(['was here', 'and here…']);
    expect(cardOf(2)!.textContent).toContain('These lines are no longer part of the diff');
    expect(offsetOf(lineAt(0, 1))).toBe(first + 180);
    expect(lineOf(3)).toBe(lineAt(0, 5));
    expect(header(0).querySelector('.combine-view__diff-commented')!.textContent).toBe('3');
  });

  it('leaves a finished one to the list', () => {
    mount(files(1), [card(1, gone(), { finished: true }), card(2, on(900), { finished: true }), card(3, on(5), { finished: true })]);
    expect(drawnCards()).toEqual(['3']);
  });

  it('says how many quoted lines it leaves out', () => {
    mount(files(1), [card(1, on(1, 30, { blob: 'c1c1c1c', lines: on(1, 20).lines.map((line) => ({ ...line, text: `x${line.text}` })) }))]);
    const lines = [...cardOf(1)!.querySelectorAll('.combine-view__diff-quote > span')].map((each) => each.textContent);
    expect(lines).toHaveLength(9);
    expect(lines.at(-1)).toBe('… 22 more lines');
  });

  it('shows one of a file that is now binary', () => {
    const view = { node: 'list', item: { ...DIFF, binary: '/binary' } };
    mount([{ ...file(0), patch: '', binary: true }], [card(1, gone())], { view });
    expect(drawnCards(row(0))).toEqual(['1']);
  });
});

describe('43: going to a comment', () => {
  const at = (n: number, index: number) => offsetOf(lineAt(index, n));
  /** Under the header, below two more lines. */
  const PLACE = 28 + 36;

  it('puts the line in view in an open file far off, and keeps the focus', () => {
    mount(files(6, 300), [card(1, on(250, 255, { path: 'src/file-4.ts' }))]);
    const outside = document.body.appendChild(document.createElement('button'));
    outside.focus();
    goTo(on(250, 255, { path: 'src/file-4.ts' }));
    expect(at(250, 4)).toBe(PLACE);
    expect(document.activeElement).toBe(outside);
    outside.remove();
    // And back, up through files whose heights are only estimated.
    goTo(on(1));
    expect(at(1, 0)).toBe(28);
  });

  it('opens a folded file, and a viewed one that stays viewed', () => {
    mount(files(3, 100), []);
    fireEvent.click(foldButton(1));
    fireEvent.click(within(header(2)).getByRole('button', { name: 'Viewed' }));
    settle(layout);
    expect([isOpen(1), isOpen(2)]).toEqual([false, false]);
    goTo(on(50, 50, { path: 'src/file-1.ts' }));
    expect(isOpen(1)).toBe(true);
    expect(at(50, 1)).toBe(PLACE);
    goTo(on(30, 30, { path: 'src/file-2.ts' }));
    expect(isOpen(2)).toBe(true);
    expect(at(30, 2)).toBe(PLACE);
    expect(within(header(2)).getByRole('button', { name: 'Viewed' }).getAttribute('aria-pressed')).toBe('true');
  });

  it('opens as many steps as the line needs', () => {
    mount([file(0, 3_000), file(1, 10)], [card(1, on(1_702))]);
    expect(isOpen(0)).toBe(false);
    goTo(on(1_702));
    expect(at(1_702, 0)).toBe(PLACE);
    expect(lineOf(1)).toBe(lineAt(0, 1_702));
  });

  it('goes to the file’s top for lines that are lost, and nowhere for a file that isn’t there', () => {
    mount(files(6, 100), []);
    goTo(on(2, 2, { path: 'src/file-4.ts', blob: 'c1c1c1c', lines: [{ text: 'gone', changed: false, cut: false }] }));
    expect(offsetOf(header(4))).toBe(0);
    const before = viewport().scrollTop;
    goTo(on(2, 2, { path: 'src/nowhere.ts' }));
    expect(viewport().scrollTop).toBe(before);
  });

  it('is left as the user scrolls', () => {
    const shown = mount(files(3, 300), []);
    goTo(on(200, 200, { path: 'src/file-1.ts' }));
    scroll(viewport().scrollTop + 100);
    settle(layout);
    const line = at(200, 1);
    expect(line).toBe(PLACE - 100);
    shown.draw([card(1, on(3))]);
    expect(at(200, 1)).toBe(line);
  });

  it('offers no way there once the list is gone', () => {
    const { unmount } = mount(files(1), []);
    expect(go).toBeDefined();
    unmount();
    expect(go).toBeUndefined();
  });
});

it.each(['more', 'arriving'] as const)('44: going to a comment wins over a stored place while pages are %s, and becomes the place', (pending) => {
  const records = files(8, 100);
  const stored = { version: 1, kind: 'kind', sites: { '': { place: {
    key: 'src/file-7.ts', index: 7, offset: 0, left: 0, order: records.map(({ path }) => path),
  } } } };
  const { kept, site, sites } = remembered(records, stored);
  sites.pending = pending;
  const shown = mount(records.slice(0, 4), [], { sites: kept });
  act(() => go!(on(50, 50, { path: 'src/file-2.ts' })));
  expect(site().read()).toMatchObject({ moved: true, place: { key: 'src/file-2.ts', line: { side: 'new', n: 50 } } });
  settle(layout);
  const line = offsetOf(lineAt(2, 50));
  expect(line).toBe(28 + 36);
  sites.pending = null;
  shown.draw([], records);
  expect(offsetOf(lineAt(2, 50))).toBe(line);
  expect(site().read()!.place!.key).toBe('src/file-2.ts');
});

it('47: a card goes with its lines into a newer diff, and is lost there without them', () => {
  const cards = [card(1, on(3, 4))];
  const shown = mount(files(1), cards);
  const lines = file(0).patch.split('\n');
  const newer = (body: string[]) => [{ ...file(0), patch: ['index a1a1a1a..c2c2c2c 100644', '@@ -1,100 +1,102 @@', ...body].join('\n') }];
  shown.draw(cards, newer(['+top', '+top too', ...lines.slice(2)]));
  expect(lineOf(1)).toBe(lineAt(0, 6));
  expect(cardOf(1)!.textContent).toContain('new lines 5–6');
  shown.draw(cards, newer(lines.slice(6)));
  expect(cardOf(1)!.textContent).toContain('Outdated');
});

it('45: an answer leaves a viewed and folded file folded, and marks its count', () => {
  // A mark outlives the list, so no other test draws this diff.
  const shown = mount([file(0, 100, 'd1d1d1d..b1b1b1b'), file(1)], [card(1, on(3))]);
  fireEvent.click(within(header(0)).getByRole('button', { name: 'Viewed' }));
  settle(layout);
  const count = () => header(0).querySelector<HTMLElement>('.combine-view__diff-commented')!;
  expect([count().textContent, count().dataset.waiting]).toEqual(['1', undefined]);
  shown.draw([card(1, on(3), { label: 'Claude asks', waiting: true, said: { by: 'Claude', text: 'Which?' } })]);
  expect(isOpen(0)).toBe(false);
  expect(drawnCards()).toEqual([]);
  expect([count().textContent, count().dataset.waiting]).toEqual(['1?', 'true']);
  expect(row(0).getAttribute('aria-label')).toContain('1 comment, waiting for your answer');
});

it('48: draws no card of a comment on another diff', () => {
  const subject = { id: 'pr/1', label: 'one' };
  mount(files(1), [card(1, on(3, 3, { subject })), card(2, on(3))], { subject });
  expect(drawnCards()).toEqual(['1']);
});

it('47: a newer draw takes the place of the last report, and only the end of the list takes it back', () => {
  const report = vi.fn();
  const cards: DiffCard[] = [];
  const drawn = mount(files(2), cards);
  drawn.draw(cards, files(2), { report });
  drawn.draw(cards, files(2), { report });
  drawn.draw(cards, files(1), { report });
  expect(report.mock.calls.map(([diff]) => (diff as { files: unknown[] } | null)?.files.length)).toEqual([2, 2, 1]);
  drawn.unmount();
  expect(report).toHaveBeenLastCalledWith(null);
  expect(report).toHaveBeenCalledTimes(4);
});

it('38: draws again only the cards that changed', () => {
  const place = (each: DiffCard): PlacedCard => ({ card: each, side: 'new', section: 0, start: 3, end: 3 });
  const one = card(1, on(3));
  expect(cardKey(place(one))).toBe(cardKey(place(one)));
  expect(cardKey(place({ ...one }))).not.toBe(cardKey(place(one)));
  expect(cardKey({ ...place(one), end: 4 })).not.toBe(cardKey(place(one)));
});

it('gives the focus of a card that goes to its file’s row, and only that', () => {
  const shown = mount(files(1), [card(1, on(2)), card(2, on(3))]);
  act(() => within(cardOf(1)!).getByRole('button', { name: 'Delete' }).focus());
  shown.draw([card(2, on(3))]);
  expect(document.activeElement).toBe(row(0));
  const outside = document.body.appendChild(document.createElement('input'));
  outside.focus();
  shown.draw([]);
  expect(document.activeElement).toBe(outside);
  outside.remove();
});
