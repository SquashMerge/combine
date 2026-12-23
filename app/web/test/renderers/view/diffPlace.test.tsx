import { act, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import { View } from '../../../src/renderers/view/View';
import { diffBox, geometry } from '../../support/viewGeometry';

const FILE = { node: 'diff', patch: '/patch', path: '/path' };
const LIST = { node: 'list', item: FILE };
const HEIGHT = 600;
const WIDE = 1_000;
const NARROW = 640;

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

/** `lines` context lines from 1, with a changed pair at every tenth. */
function patch(lines: number, id = 'a1a1a1a..b1b1b1b') {
  const body = Array.from({ length: lines }, (_, i) => (i % 10 === 4
    ? [`-old ${i + 1}`, `+new ${i + 1}`] : [` line ${i + 1}`])).flat();
  return [`index ${id} 100644`, `@@ -1,${lines} +1,${lines} @@`, ...body, ''].join('\n');
}

const file = (index: number, lines = 100, id?: string) => ({ path: `src/file-${index}.ts`, patch: patch(lines, id) });
const files = (count: number, lines?: number) => Array.from({ length: count }, (_, i) => file(i, lines));

/** A wrapped row takes two lines. */
const lineHeight = (row: HTMLElement) => (row.closest('[data-wrap]') === null ? 18 : 36);

function laidOut(row: HTMLElement): number {
  const lines = row.querySelector<HTMLElement>('.combine-view__diff-lines');
  const last = lines?.lastElementChild as HTMLElement | null | undefined;
  const box = last == null ? null : diffBox(last, lineHeight);
  return (box === null ? (row.querySelector('h3') === null ? 0 : 28) : box.top + box.height)
    + (row.querySelector('.combine-view__diff-more') === null ? 0 : 36);
}

const sizes = (width = NARROW, height = HEIGHT) => geometry({
  width, height, clamp: true, line: lineHeight, size: (_index, row) => laidOut(row),
  chunk: (_index, element) => diffBox(element, lineHeight)?.height ?? 0,
});

const show = (records: readonly unknown[]) => <View view={LIST} records={records} nowMs={0} zone={0} />;

const viewport = () => screen.getByTestId<HTMLDivElement>('view-list');
const row = (index: number) =>
  viewport().querySelector<HTMLLIElement>(`:scope > ul > li[data-view-index="${index}"]`)!;
const header = (index: number) => row(index).querySelector<HTMLElement>('h3')!;
const layout = (index: number) => row(index).querySelector<HTMLElement>('.combine-view__diff')!.dataset.layout;
const lineAt = (index: number, n: number) =>
  row(index).querySelector<HTMLElement>(`.combine-view__diff-row[data-new-line="${n}"]`)!;
/** Where the element sits below the top of the list. */
const offsetOf = (element: Element) => element.getBoundingClientRect().top;

function scroll(to: number) {
  viewport().scrollTop = to;
  fireEvent.scroll(viewport());
}

type Geometry = ReturnType<typeof sizes>;

/** Lets measurements and the renders they cause settle. */
function settle(layoutSizes: Geometry) {
  for (let pass = 0; pass < 3; pass += 1) layoutSizes.notify();
}

function widen(layoutSizes: Geometry, width: number) {
  layoutSizes.dimensions.width = width;
  settle(layoutSizes);
}

/** Puts line `n` of file `index` just under its stuck header, and returns where it is. */
function read(layoutSizes: Geometry, index: number, n: number): number {
  for (let pass = 0; pass < 3; pass += 1) {
    const element = lineAt(index, n);
    scroll(element === null
      ? parseFloat(row(index).style.top) + n * 18
      : viewport().scrollTop + offsetOf(element) - 28);
    settle(layoutSizes);
  }
  expect(offsetOf(lineAt(index, n))).toBe(28);
  return 28;
}

const wrap = () => fireEvent.click(screen.getByRole('button', { name: 'Wrap long lines' }));

it('4: keeps the line and its offset as the width crosses 896px, both ways', () => {
  const sized = sizes(NARROW);
  render(show(files(4)));
  settle(sized);
  const at = read(sized, 1, 62);
  expect(layout(1)).toBe('one');
  widen(sized, WIDE);
  expect(layout(1)).toBe('two');
  expect(offsetOf(lineAt(1, 62))).toBe(at);
  widen(sized, NARROW);
  expect(layout(1)).toBe('one');
  expect(offsetOf(lineAt(1, 62))).toBe(at);
});

it('5: leaves a folded file\'s header where it is as the width crosses', () => {
  const sized = sizes(NARROW);
  render(show(files(40, 4)));
  settle(sized);
  for (const index of [5, 6, 7]) {
    scroll(parseFloat(row(index).style.top));
    settle(sized);
    fireEvent.click(header(index).querySelector('button')!);
    settle(sized);
  }
  scroll(parseFloat(row(6).style.top));
  settle(sized);
  widen(sized, WIDE);
  expect(offsetOf(header(6))).toBe(0);
  widen(sized, NARROW);
  expect(offsetOf(header(6))).toBe(0);
});

it('6: draws one column until there is a width, then the one the width gives', () => {
  const sized = sizes(0, 0);
  render(show(files(2)));
  expect(layout(0)).toBe('one');
  sized.dimensions.height = HEIGHT;
  sized.dimensions.width = WIDE;
  settle(sized);
  expect(layout(0)).toBe('two');
  expect(lineAt(0, 5).children).toHaveLength(6);
});

it('7: keeps the line as wrap is toggled mid-file, in one and two columns', () => {
  for (const width of [NARROW, WIDE]) {
    const sized = sizes(width);
    const drawn = render(show(files(4)));
    settle(sized);
    const at = read(sized, 1, 62);
    wrap();
    settle(sized);
    expect(row(1).querySelector('[data-wrap]')).not.toBeNull();
    expect(offsetOf(lineAt(1, 62)), `wrapped at ${width}`).toBe(at);
    // Both sides of a pair are cells of one row, so they are as tall as each other.
    if (width === WIDE) expect(lineAt(1, 65).querySelectorAll('.combine-view__diff-code')).toHaveLength(2);
    wrap();
    settle(sized);
    expect(offsetOf(lineAt(1, 62)), `unwrapped at ${width}`).toBe(at);
    drawn.unmount();
    vi.restoreAllMocks();
  }
});

it('13: raises the open steps to a line that only the other layout puts past them', () => {
  const sized = sizes(WIDE);
  // 490 lines with 49 pairs: 490 rows in two columns, 539 in one.
  render(show([file(0, 490), file(1), file(2)]));
  act(() => { header(0).querySelector('button')!.click(); });
  settle(sized);
  const at = read(sized, 0, 480);
  expect(row(0).querySelector('.combine-view__diff-more')).toBeNull();
  widen(sized, NARROW);
  expect(layout(0)).toBe('one');
  expect(offsetOf(lineAt(0, 480))).toBe(at);
});

it('23: keeps the line when a refresh brings the same diff', () => {
  const sized = sizes();
  const drawn = render(show(files(4)));
  settle(sized);
  const at = read(sized, 2, 50);
  drawn.rerender(show([file(9, 30), ...files(4)]));
  settle(sized);
  expect(offsetOf(lineAt(3, 50))).toBe(at);
});

it('24: goes to the top of the file when a refresh changes its diff', () => {
  const sized = sizes();
  const drawn = render(show(files(4)));
  settle(sized);
  read(sized, 2, 50);
  drawn.rerender(show([file(0), file(1), file(2, 100, 'a1a1a1a..c2c2c2c'), file(3)]));
  settle(sized);
  expect(offsetOf(header(2))).toBe(0);
  expect(viewport().scrollTop).toBe(parseFloat(row(2).style.top));
});

it('25: goes to the top of the nearest file when a refresh drops the one being read', () => {
  const sized = sizes();
  const drawn = render(show(files(4)));
  settle(sized);
  read(sized, 2, 50);
  drawn.rerender(show([file(0), file(1), file(3)]));
  settle(sized);
  expect(row(2).querySelector('h3')!.textContent).toContain('file-3');
  expect(offsetOf(header(2))).toBe(0);
});

it('26: moves nothing when more files or more lines are loaded', () => {
  const sized = sizes();
  const drawn = render(show([file(0), file(1, 600), file(2)]));
  settle(sized);
  act(() => { header(1).querySelector('button')!.click(); });
  settle(sized);
  const at = read(sized, 1, 40);
  const top = viewport().scrollTop;
  drawn.rerender(show([file(0), file(1, 600), file(2), file(3)]));
  settle(sized);
  expect([offsetOf(lineAt(1, 40)), viewport().scrollTop]).toEqual([at, top]);
  fireEvent.click(row(1).querySelector('.combine-view__diff-more')!);
  settle(sized);
  expect([offsetOf(lineAt(1, 40)), viewport().scrollTop]).toEqual([at, top]);
});
