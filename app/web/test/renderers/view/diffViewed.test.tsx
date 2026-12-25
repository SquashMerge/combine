import { act, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { readUnstoredMarks, writeUnstoredMarks } from '../../../src/renderers/view/diffList';
import type { ViewInteraction } from '../../../src/renderers/view/viewInteraction';
import {
  DIFF, DIFFS, file, files, foldButton, header, isOpen, type Layout, layOut, lineAt, offsetOf, placeOf, read, row, settle,
  show, toTop, viewport,
} from '../../support/diffPanel';
import { reviewed, REVIEWED, thread } from '../../support/reviewThreads';

let layout: Layout;
beforeEach(() => {
  layout = layOut();
});
afterEach(() => {
  writeUnstoredMarks(new Set());
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

const control = (index: number) => header(index).querySelector<HTMLButtonElement>('button[aria-pressed]')!;
const isViewed = (index: number) => control(index).getAttribute('aria-pressed') === 'true';

function mark(index: number) {
  fireEvent.click(control(index));
  settle(layout);
}

function toggle(index: number) {
  fireEvent.click(foldButton(index));
  settle(layout);
}

function press(name: string) {
  fireEvent.click(screen.getByRole('button', { name }));
  settle(layout);
}

function key(name: string, index: number) {
  fireEvent.keyDown(row(index), { key: name });
  settle(layout);
}

function draw(records: readonly unknown[], view?: unknown, interaction?: ViewInteraction) {
  const drawn = render(show(records, view, interaction));
  settle(layout);
  return (next: readonly unknown[]) => {
    drawn.rerender(show(next, view, interaction));
    settle(layout);
  };
}

it('5: folds an open file marked from its stuck header, which stays at the top', () => {
  draw(files(6));
  read(layout, 2, 50);
  expect(control(2).getAttribute('aria-label')).toBe('Viewed');
  mark(2);
  expect([isViewed(2), isOpen(2)]).toEqual([true, false]);
  expect(offsetOf(header(2))).toBe(0);
  expect(viewport().scrollTop).toBe(placeOf(2));
  expect(document.activeElement).toBe(row(2));
  expect(row(2).getAttribute('aria-label')).toBe('src/file-2.ts, viewed, folded');
});

it('6: moves nothing in sight as a file above the view is marked', () => {
  draw(files(6));
  const at = read(layout, 2, 50);
  mark(1);
  expect([isViewed(1), isOpen(1)]).toEqual([true, false]);
  expect(offsetOf(lineAt(2, 50))).toBe(at);
});

it('7: opens a viewed file by hand, and it is still viewed', () => {
  draw(files(3));
  mark(1);
  toggle(1);
  expect([isViewed(1), isOpen(1)]).toEqual([true, true]);
});

it('8: opens a small file as its mark goes, and leaves a large one folded', () => {
  draw([file(0), file(1, 600)]);
  mark(0);
  mark(0);
  expect([isViewed(0), isOpen(0)]).toEqual([false, true]);
  // Opened by hand before it is marked, so its own fold has to go too.
  toggle(1);
  expect(isOpen(1)).toBe(true);
  mark(1);
  mark(1);
  expect([isViewed(1), isOpen(1)]).toEqual([false, false]);
});

it('9: opens viewed files with Unfold all, and folds them with Fold all', () => {
  draw(files(3));
  mark(1);
  press('Fold all files');
  expect([0, 1, 2].map(isOpen)).toEqual([false, false, false]);
  press('Unfold all files');
  expect([0, 1, 2].map(isOpen)).toEqual([true, true, true]);
  expect([0, 1, 2].map(isViewed)).toEqual([false, true, false]);
  press('Fold all files');
  expect([0, 1, 2].map(isOpen)).toEqual([false, false, false]);
  expect(isViewed(1)).toBe(true);
});

it('10: folds a file marked after Fold all or Unfold all', () => {
  draw(files(3));
  press('Fold all files');
  mark(0);
  expect([isViewed(0), isOpen(0)]).toEqual([true, false]);
  toggle(1);
  press('Fold all files');
  press('Unfold all files');
  mark(1);
  expect([isViewed(1), isOpen(1)]).toEqual([true, false]);
});

it('11: keeps a file viewed and folded through a refresh with the same diff', () => {
  const refresh = draw(files(3));
  mark(1);
  refresh([file(9), ...files(3)]);
  expect([isViewed(2), isOpen(2)]).toEqual([true, false]);
});

it('12: opens a viewed file whose diff changed above the line being read, which stays', () => {
  const refresh = draw(files(6));
  mark(1);
  const at = read(layout, 3, 50);
  refresh([file(0), file(1, 100, 'a1a1a1a..c2c2c2c'), ...files(6).slice(2)]);
  expect(offsetOf(lineAt(3, 50))).toBe(at);
  toTop(layout, 1);
  expect([isViewed(1), isOpen(1)]).toEqual([false, true]);
});

it('18: marks a file on greyed content', () => {
  draw(files(2), DIFFS, { enabled: () => false, send: vi.fn() });
  mark(0);
  expect([isViewed(0), isOpen(0)]).toEqual([true, false]);
  act(() => row(1).focus());
  key('v', 1);
  expect(isViewed(1)).toBe(true);
});

it('19: keeps the marks of a list without stored state when it is drawn again, and 500 at most', () => {
  const first = render(show(files(2)));
  settle(layout);
  mark(0);
  first.unmount();
  draw(files(2));
  expect([0, 1].map(isViewed)).toEqual([true, false]);
  expect([0, 1].map(isOpen)).toEqual([false, true]);
  const [oldest] = readUnstoredMarks();
  act(() => writeUnstoredMarks(new Set([oldest!, ...Array.from({ length: 499 }, (_, i) => i.toString(16).padStart(8, '0'))])));
  mark(1);
  expect(readUnstoredMarks().size).toBe(500);
  expect(readUnstoredMarks().has(oldest!)).toBe(false);
  expect(isViewed(1)).toBe(true);
});

it('20: opens a viewed file folded again by hand once its diff changes', () => {
  const refresh = draw(files(3));
  mark(1);
  toggle(1);
  toggle(1);
  expect([isViewed(1), isOpen(1)]).toEqual([true, false]);
  refresh([file(0), file(1, 100, 'a1a1a1a..c2c2c2c'), file(2)]);
  expect([isViewed(1), isOpen(1)]).toEqual([false, true]);
});

it('21: has no control on a file without a path, or in a list that does not fill its panel', () => {
  writeUnstoredMarks(new Set());
  const { patch } = file(0);
  const drawn = render(show([{ patch }], { node: 'list', item: { node: 'diff', patch: '/patch' } }));
  expect(document.querySelector('.combine-view__diff')).not.toBeNull();
  expect(screen.queryByRole('button', { name: 'Viewed' })).toBeNull();
  drawn.unmount();
  draw(files(2), { node: 'stack', children: [DIFFS] });
  expect(foldButton(0)).not.toBeNull();
  expect(screen.queryByRole('button', { name: 'Viewed' })).toBeNull();
  act(() => row(0).focus());
  key('v', 0);
  expect(isOpen(0)).toBe(true);
  expect(readUnstoredMarks().size).toBe(0);
});

it('22: toggles the mark with V on the file\'s row', () => {
  draw(files(2));
  act(() => row(1).focus());
  key('v', 1);
  expect([isViewed(1), isOpen(1)]).toEqual([true, false]);
  expect(document.activeElement).toBe(row(1));
  key('V', 1);
  expect([isViewed(1), isOpen(1)]).toEqual([false, true]);
});

it('22: leaves V to an action the View gave it', () => {
  const send = vi.fn();
  draw(files(2), { node: 'list', item: DIFF, on: { key: { v: [{ type: 'copy', value: '/path' }] } } },
    { enabled: () => true, send });
  act(() => row(0).focus());
  key('v', 0);
  expect(send).toHaveBeenCalledOnce();
  expect(isViewed(0)).toBe(false);
});

it('32: a file stays viewed as its review threads change, and its count follows', () => {
  const records = (...on: Parameters<typeof reviewed>[1]) => [file(0), reviewed(file(1), on), file(2)];
  const redraw = draw(records(), REVIEWED);
  mark(1);
  const count = () => header(1).querySelector('.combine-view__diff-reviewed')?.textContent;
  expect([isViewed(1), isOpen(1), count()]).toEqual([true, false, undefined]);
  redraw(records(thread('a', 3), thread('b', 4)));
  expect([isViewed(1), isOpen(1), count()]).toEqual([true, false, '2']);
  redraw(records(thread('a', 3), thread('b', 4, { resolved: true })));
  expect([isViewed(1), isOpen(1), count()]).toEqual([true, false, '1']);
});
