import { act, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { View } from '../../../src/renderers/view/View';
import type { FocusPlace, ViewSites } from '../../../src/renderers/view/viewSites';
import { forgetPanelView, PanelSites } from '../../../src/panels/panelViewMemory';
import type { HostId } from '../../../src/model/ids';
import { focusGivenBack } from '../../../src/renderers/view/viewEvents';
import { emptySite } from '../../../src/model/panelView';
import { reviewed, REVIEWED, said, thread, unplaced } from '../../support/reviewThreads';
import { diffBox, geometry } from '../../support/viewGeometry';

const FILE = { node: 'diff', patch: '/patch', path: '/path' };
const LIST = { node: 'list', item: FILE };
const HEIGHT = 600;
const WIDE = 1_000;
const NARROW = 640;

afterEach(() => {
  forgetPanelView('host' as HostId, '/work', 'panel');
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

/** A wrapped row takes two lines; in the uneven shape a short one takes one, a long one five. */
const lineHeight = (row: HTMLElement) => {
  if (row.closest('[data-wrap]') === null) return 18;
  const text = row.textContent ?? '';
  if (text.includes('short')) return 18;
  return text.includes('long') ? 90 : 36;
};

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
      // In one column a changed pair every tenth line adds a row in ten.
      ? parseFloat(row(index).style.top) + n * (layout(index) === 'two' ? 18 : 19.8)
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

it('4: stays in the second of two files with one path as the width changes', () => {
  const sized = sizes(NARROW);
  render(show([file(1), file(1), file(2)]));
  settle(sized);
  const at = read(sized, 1, 50);
  for (const width of [NARROW + 60, WIDE]) {
    widen(sized, width);
    expect(offsetOf(lineAt(1, 50))).toBe(at);
  }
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

/** Sixty files of sixty lines, all folded, then those named opened. */
function folded(count: number, open: number[]) {
  const sized = sizes();
  render(show(files(count, 60)));
  settle(sized);
  fireEvent.click(screen.getByRole('button', { name: 'Fold all files' }));
  settle(sized);
  for (const index of open) {
    scroll(parseFloat(row(index).style.top));
    settle(sized);
    fireEvent.click(header(index).querySelector('button')!);
    settle(sized);
  }
  return sized;
}

it.each([
  { file: 4, at: 0, by: 'press' }, { file: 2, at: 36, by: 'press' },
  { file: 4, at: 0, by: 'Right' }, { file: 2, at: 36, by: 'Right' },
])('12: leaves file $file\'s header $at px down as it is opened by $by above the line read', ({ file: index, at, by }) => {
  const sized = folded(20, [5]);
  scroll(parseFloat(row(index).style.top) - at);
  settle(sized);
  expect(offsetOf(header(index))).toBe(at);
  if (by === 'press') fireEvent.click(header(index).querySelector('button')!);
  else fireEvent.keyDown(row(index), { key: 'ArrowRight' });
  settle(sized);
  expect(header(index).querySelector('button')!.getAttribute('aria-expanded')).toBe('true');
  expect(offsetOf(header(index))).toBe(at);
});

it('26: shows the new lines where the button was, when only it is in sight above the next file', () => {
  const sized = sizes();
  render(show([file(0, 600), file(1), file(2)]));
  act(() => { header(0).querySelector('button')!.click(); });
  settle(sized);
  const more = () => row(0).querySelector<HTMLElement>('.combine-view__diff-more')!;
  // The button's 36px at the top edge, and the next file under it.
  scroll(parseFloat(row(1).style.top) - 36);
  settle(sized);
  const count = () => row(0).querySelectorAll('.combine-view__diff-row').length;
  const last = () => [...row(0).querySelectorAll<HTMLElement>('.combine-view__diff-row[data-new-line]')];
  expect(more()).not.toBeNull();
  const before = last().at(-1)!;
  const [line, at] = [Number(before.dataset.newLine), offsetOf(before)];
  expect(count()).toBeGreaterThan(0);
  fireEvent.click(more());
  settle(sized);
  expect(offsetOf(lineAt(0, line))).toBe(at);
  expect(offsetOf(lineAt(0, line + 1))).toBeLessThan(HEIGHT);
});

it('4: undoes no scroll of a pixel, down or back', () => {
  const sized = sizes();
  render(show(files(4)));
  settle(sized);
  scroll(300);
  settle(sized);
  for (let step = 1; step <= 30; step += 1) scroll(viewport().scrollTop + 1);
  expect(viewport().scrollTop).toBe(330);
  for (let step = 1; step <= 30; step += 1) scroll(viewport().scrollTop - 1);
  expect(viewport().scrollTop).toBe(300);
});

it('4: keeps a scroll that arrives with a new measurement', () => {
  const sized = sizes();
  const drawn = render(show(files(4)));
  settle(sized);
  const at = read(sized, 2, 50);
  // Scrolled, with its event not yet delivered, as a file arrives above.
  viewport().scrollTop += 1;
  drawn.rerender(show([file(9, 30), ...files(4)]));
  settle(sized);
  expect(offsetOf(lineAt(3, 50))).toBe(at - 1);
});

/** A list with a panel's memory, as a panel draws it. */
function remembered(records: readonly { path: string }[], saved?: unknown) {
  const sites = new PanelSites('host' as HostId, '/work', 'panel', () => undefined, saved);
  const site = () => sites.site('kind', '');
  const kept: ViewSites = { site, pending: () => sites.pending, keyAt: (at) => records[Number(at.slice(1))]!.path };
  const view = <View view={LIST} records={records} nowMs={0} zone={0} sites={kept} />;
  return { site, view, draw: () => render(view) };
}

/** jsdom keeps no sideways scroll. */
function sidewaysScroll() {
  const offsets = new WeakMap<Element, number>();
  vi.spyOn(Element.prototype, 'scrollLeft', 'get').mockImplementation(function (this: Element) {
    return offsets.get(this) ?? 0;
  });
  vi.spyOn(Element.prototype, 'scrollLeft', 'set').mockImplementation(function (this: Element, value: number) {
    offsets.set(this, value);
  });
}

it('23: records a sideways scroll on its own, so it is still there when the list is drawn again', () => {
  sidewaysScroll();
  const sized = sizes();
  const long = { path: 'src/long.ts', patch: `index 1111111..2222222 100644\n@@ -1,60 +1,60 @@\n${` ${'x'.repeat(300)}\n`.repeat(60)}` };
  const { site, draw } = remembered([long, file(1)]);
  const drawn = draw();
  settle(sized);
  const at = read(sized, 0, 20);
  const strip = () => row(0).querySelector<HTMLElement>('.combine-view__diff-scroll')!;
  strip().scrollLeft = 80;
  fireEvent.scroll(strip());
  expect(site().read()!.place!.left).toBe(80);
  drawn.unmount();
  draw();
  settle(sized);
  expect(strip().scrollLeft).toBe(80);
  expect(offsetOf(lineAt(0, 20))).toBe(at);
});

it('13: raises the steps to a stored line in step 3, and shows it', () => {
  const sized = sizes();
  const records = [file(0, 1_200), file(1), file(2)];
  const { site, draw } = remembered(records);
  const drawn = draw();
  settle(sized);
  act(() => { header(0).querySelector('button')!.click(); });
  settle(sized);
  for (let step = 0; step < 2; step += 1) {
    fireEvent.click(row(0).querySelector('.combine-view__diff-more')!);
    settle(sized);
  }
  const at = read(sized, 0, 1_100);
  const stored = site().read()!;
  drawn.unmount();
  // Kept with fewer steps open than the line needs.
  site().write({ ...stored, diff: { folds: [['src/file-0.ts', 1]] } }, null);
  draw();
  settle(sized);
  expect(offsetOf(lineAt(0, 1_100))).toBe(at);
});

it.each([
  // The first file, so no height above it settles and has the place stored again. The files share one
  // diff ID, so a line kept from the dropped one would be looked for in the next.
  ['dropped', files(5).slice(1), undefined, 'src/file-1.ts'],
  ['changed', [file(0, 100, 'a1a1a1a..c2c2c2c'), ...files(5).slice(1)], undefined, 'src/file-0.ts'],
  ['folded', files(5), { folds: [['src/file-0.ts', 0]] as const }, 'src/file-0.ts'],
])('13: stores the top of the file shown when the one read was %s, and comes back to it', (_name, after, diff, key) => {
  const sized = sizes();
  const first = remembered(files(5));
  const drawn = first.draw();
  settle(sized);
  read(sized, 0, 62);
  const left = first.site().read()!;
  expect(left.place).toMatchObject({ key: 'src/file-0.ts', line: { n: 62 } });
  drawn.unmount();
  if (diff !== undefined) first.site().write({ ...left, diff }, null);
  for (let visit = 0; visit < 2; visit += 1) {
    const again = remembered(after);
    const shown = again.draw();
    // The place is stored at once: nothing has to settle or be scrolled for it to be right.
    const { place } = again.site().read()!;
    expect(place).toMatchObject({ key, index: 0, offset: 0, left: 0 });
    expect(place!.line).toBeUndefined();
    settle(sized);
    expect(offsetOf(header(0))).toBe(0);
    shown.unmount();
  }
});

it.each([
  ['a file scrolled into', -500, 0, {}],
  ['a folded file', -20, -20, { folds: [['src/file-0.ts', 0]] as const }],
])('13: comes back to %s, stored at %i px with no line, at %i px', (_name, offset, expected, diff) => {
  const sized = sizes();
  const first = remembered(files(20));
  const drawn = first.draw();
  settle(sized);
  read(sized, 0, 62);
  const left = first.site().read()!;
  const { line: _line, ...place } = left.place!;
  drawn.unmount();
  first.site().write({ ...left, diff, place: { ...place, offset } }, null);
  remembered([file(0, 100, 'a1a1a1a..c2c2c2c'), ...files(20).slice(1)]).draw();
  settle(sized);
  expect(parseFloat(row(0).style.top) - viewport().scrollTop).toBe(expected);
});

it('13: never pulls back a scroll of one pixel after a stored place with no line', () => {
  const sized = sizes();
  const first = remembered(files(40, 4));
  const drawn = first.draw();
  settle(sized);
  const folds = Array.from({ length: 40 }, (_, index) => [`src/file-${index}.ts`, 0] as const);
  scroll(parseFloat(row(3).style.top) + 10);
  const left = first.site().read()!;
  const { line: _line, ...place } = left.place!;
  drawn.unmount();
  first.site().write({ ...left, diff: { folds }, place: { ...place, key: 'src/file-3.ts', index: 3, offset: -10 } }, null);
  first.draw();
  settle(sized);
  scroll(viewport().scrollTop);
  let at = viewport().scrollTop;
  expect(at).toBe(3 * 28 + 10);
  for (const by of [1, 1, 1, -1, -1]) {
    at += by;
    scroll(viewport().scrollTop + by);
    settle(sized);
    expect(viewport().scrollTop).toBe(at);
  }
});

it('4: keeps the line when its rows move further than what is mounted near the screen', () => {
  const sized = sizes(NARROW);
  // One block of 400 changed pairs: 800 rows in one column, 400 in two.
  const numbered = (sign: string) => Array.from({ length: 400 }, (_, i) => `${sign}text ${i + 1}`);
  const block = { path: 'src/block.ts', patch: ['index 1111111..2222222 100644', '@@ -1,400 +1,400 @@',
    ...numbered('-'), ...numbered('+'), ''].join('\n') };
  render(show([block, file(1)]));
  settle(sized);
  fireEvent.click(header(0).querySelector('button')!);
  settle(sized);
  fireEvent.click(row(0).querySelector('.combine-view__diff-more')!);
  settle(sized);
  for (let pass = 0; pass < 3; pass += 1) {
    scroll(28 + 500 * 18 - 28);
    settle(sized);
  }
  const at = offsetOf(lineAt(0, 101));
  expect(at).toBe(28);
  // Line 101 goes from row 500 to row 100, five screens up, whose block isn't near the old place.
  widen(sized, WIDE);
  expect(offsetOf(lineAt(0, 101))).toBe(at);
  widen(sized, NARROW);
  expect(offsetOf(lineAt(0, 101))).toBe(at);
});

it('13: opens a large file at its line when the stored state arrives with new records', () => {
  const sized = sizes();
  const large = () => [file(0, 1_200), ...files(4).slice(1)];
  const before = remembered(large());
  const drawn = before.draw();
  settle(sized);
  act(() => { header(0).querySelector('button')!.click(); });
  settle(sized);
  const at = read(sized, 0, 300);
  const stored = before.site().read()!;
  drawn.unmount();
  forgetPanelView('host' as HostId, '/work', 'panel');

  const unknown = remembered(large());
  const list = unknown.draw();
  settle(sized);
  expect(header(0).querySelector('button')!.getAttribute('aria-expanded')).toBe('false');
  // The client state and a refresh come in one draw.
  const known = remembered(large(), { version: 1, kind: 'kind', sites: { '': stored } });
  list.rerender(known.view);
  settle(sized);
  expect(header(0).querySelector('button')!.getAttribute('aria-expanded')).toBe('true');
  expect(offsetOf(lineAt(0, 300))).toBe(at);
});

it('13: comes back to a wrapped line deep in a large file after a restart', () => {
  const sized = sizes();
  // Files enough below that the list goes to the stored offset, past where the unmeasured lines end.
  const records = [file(0, 400), ...files(8).slice(1)];
  const { site, draw } = remembered(records);
  const drawn = draw();
  settle(sized);
  wrap();
  settle(sized);
  // Down through the lines, which are measured as they come.
  for (let step = 0; step < 60 && lineAt(0, 350) === null; step += 1) {
    scroll(viewport().scrollTop + HEIGHT);
    settle(sized);
  }
  const at = read(sized, 0, 350);
  const stored = site().read()!;
  expect(stored.diff).toEqual({ wrap: true });
  drawn.unmount();
  forgetPanelView('host' as HostId, '/work', 'panel');
  const again = remembered(records, { version: 1, kind: 'kind', sites: { '': stored } });
  again.draw();
  settle(sized);
  expect(offsetOf(lineAt(0, 350))).toBe(at);
});

/** One long line in three, so a file's height unwrapped says little of it wrapped. */
const uneven = (index: number) => ({
  path: `src/file-${index}.ts`,
  patch: [`index a1a1a1a..b1b1b1b 100644`, '@@ -1,18 +1,18 @@',
    ...Array.from({ length: 18 }, (_, i) => (i % 3 === 0 ? ` long ${i + 1} ${'x'.repeat(120)}` : ` short ${i + 1}`)),
    ''].join('\n'),
});

it('7: moves what is in sight by exactly each step up through files not yet measured, wrapped', () => {
  // Short files in a short list: jsdom's boxes take time by the square of the rows mounted.
  const height = 300;
  const sized = sizes(NARROW, height);
  render(show(Array.from({ length: 14 }, (_, i) => uneven(i))));
  settle(sized);
  wrap();
  settle(sized);
  // Unwrapped a file is 352px and wrapped 784px: ten files down, none of those above measured wrapped.
  scroll(10 * 352);
  settle(sized);
  /** The highest line wholly in sight under a header: rows are in order, so it is searched for. */
  const firstInSight = () => {
    for (const item of viewport().querySelectorAll<HTMLElement>(':scope > ul > li')) {
      const box = item.getBoundingClientRect();
      if (box.bottom <= 28 || box.top >= height) continue;
      const lines = item.querySelectorAll<HTMLElement>('.combine-view__diff-row');
      let low = 0;
      let high = lines.length;
      while (low < high) {
        const middle = Math.floor((low + high) / 2);
        if (offsetOf(lines[middle]!) >= 28) high = middle;
        else low = middle + 1;
      }
      const line = lines[low];
      const top = line === undefined ? height : offsetOf(line);
      if (top < height - 80) return { file: Number(item.dataset.viewIndex), n: Number(line!.dataset.newLine), top };
    }
    throw new Error('No line in sight.');
  };
  const files = new Set<number>();
  for (let step = 0; step < 32; step += 1) {
    const seen = firstInSight();
    files.add(seen.file);
    scroll(viewport().scrollTop - 80);
    settle(sized);
    expect(offsetOf(lineAt(seen.file, seen.n)) - seen.top, `step ${step}, ${seen.file}:${seen.n}`).toBe(80);
  }
  expect(files.size).toBeGreaterThan(3);
});

it('42: keeps the focus on the row of a plain list, by its key, when a panel draws a newer one', async () => {
  const sized = sizes();
  const focused = new Map<string, FocusPlace>();
  const draw = (result: number, paths: readonly string[]) => (
    <View key={result} view={{ node: 'list', item: { node: 'text', value: '/path' } }} nowMs={0} zone={0}
      records={paths.map((path) => ({ path }))}
      sites={{ site: () => undefined, pending: () => null, keyAt: (at) => paths[Number(at.slice(1))]!, focused }} />
  );
  const drawn = render(draw(1, ['a', 'b', 'c']));
  settle(sized);
  act(() => row(1).focus());
  drawn.rerender(draw(2, ['new', 'a', 'b', 'c']));
  expect([document.activeElement, row(2).tabIndex]).toEqual([row(2), 0]);
  drawn.rerender(draw(3, ['new', 'a', 'c']));
  expect(document.activeElement).toBe(row(0));
  await act(async () => row(0).blur());
  drawn.rerender(draw(4, ['a', 'c']));
  expect(document.activeElement).toBe(document.body);
  // Away and back isn't a newer draw: nothing takes the focus then.
  act(() => row(0).focus());
  drawn.rerender(<div />);
  await act(async () => undefined);
  drawn.rerender(draw(5, ['a', 'c']));
  expect(document.activeElement).toBe(document.body);
});

it('13: holds a stored place through one pixel that shorter content takes', () => {
  let last = 29;
  const sized = geometry({ width: NARROW, height: HEIGHT, clamp: true, line: lineHeight,
    size: (index) => index === 39 ? last : 28 });
  const saved = remembered(files(40, 4));
  const folds = Array.from({ length: 40 }, (_, index) => [`src/file-${index}.ts`, 0] as const);
  saved.site().write({ ...emptySite(), moved: true, diff: { folds },
    place: { key: 'src/file-30.ts', index: 30, offset: -10, left: 0 } }, null);
  saved.draw();
  settle(sized);
  expect(viewport().scrollTop).toBe(40 * 28 + 1 - HEIGHT);
  last = 28;
  settle(sized);
  scroll(viewport().scrollTop);
  settle(sized);
  expect(viewport().scrollTop).toBe(40 * 28 - HEIGHT);
  // Room for it now.
  last = 900;
  settle(sized);
  expect(viewport().scrollTop).toBe(30 * 28 + 10);
});

/** Draws of one list, a new one for each `result`, as a panel makes them. */
function newer(item: unknown) {
  const focused = new Map<string, FocusPlace>();
  return (result: number, records: readonly { id: string }[]) => (
    <View key={result} view={{ node: 'list', item }} records={records} nowMs={0} zone={0}
      sites={{ site: () => undefined, pending: () => null, keyAt: (at) => records[Number(at.slice(1))]!.id, focused }} />
  );
}

it('42: takes no focus from an input opened in the same commit', () => {
  const sized = sizes();
  const draw = newer({ node: 'text', value: '/id' });
  const drawn = render(<>{draw(1, [{ id: 'a' }, { id: 'b' }])}</>);
  settle(sized);
  act(() => row(1).focus());
  drawn.rerender(<>{draw(2, [{ id: 'a' }, { id: 'b' }])}<input autoFocus /></>);
  settle(sized);
  expect(document.activeElement).toBe(document.querySelector('input'));
});

it('42: focuses the row that stands in for one that is gone, not the lines in it', () => {
  const sized = sizes();
  const draw = newer({ node: 'diff', patch: '/patch' });
  const { patch } = file(0, 5);
  const [a, b] = [{ id: 'a', patch }, { id: 'b', patch }];
  const drawn = render(draw(1, [a, b]));
  settle(sized);
  for (const selector of ['[role="region"]', '.combine-view__diff-row[data-new-line]']) {
    act(() => row(0).querySelector<HTMLElement>(selector)!.focus());
    expect(document.activeElement).not.toBe(row(0));
    drawn.rerender(draw(selector.length, [b]));
    expect(document.activeElement).toBe(row(0));
    drawn.rerender(draw(0, [a, b]));
    settle(sized);
  }
});

it('42: gives a tree row\'s focus to nothing once the list is drawn empty', () => {
  const sized = geometry({ height: HEIGHT, box: 1_200, line: lineHeight, size: (_index, item) => laidOut(item) });
  const draw = newer(FILE);
  const records = files(4, 5).map((each) => ({ ...each, id: each.path }));
  const drawn = render(draw(1, records));
  settle(sized);
  act(() => screen.getAllByRole('treeitem').at(-1)!.focus());
  expect(document.activeElement!.getAttribute('role')).toBe('treeitem');
  drawn.rerender(draw(2, []));
  settle(sized);
  drawn.rerender(draw(2, records));
  settle(sized);
  expect(document.activeElement).toBe(document.body);
});

/** Hands the tree's focus to a newer draw, which has no width at first when it is drawn hidden. */
function treeRefresh(hidden: boolean) {
  const sized = geometry({
    height: HEIGHT, clamp: true, line: lineHeight, size: (_index, each) => laidOut(each), box: 1_200,
  });
  const records = files(6, 5).map((each) => ({ ...each, id: each.path }));
  const draw = newer(FILE);
  const drawn = render(draw(1, records));
  settle(sized);
  act(() => screen.getAllByRole('treeitem').at(-1)!.focus());
  const label = document.activeElement!.getAttribute('aria-label');
  const back: boolean[] = [];
  const heard = () => { back.push(focusGivenBack() !== null); };
  document.addEventListener('focusin', heard);
  if (hidden) sized.dimensions.box = 0;
  drawn.rerender(draw(2, records));
  settle(sized);
  const meanwhile = document.activeElement;
  sized.dimensions.box = 1_200;
  settle(sized);
  document.removeEventListener('focusin', heard);
  return { label, back, meanwhile };
}

it('42: gives the focus back to the tree as no act of the user', () => {
  const { label, back } = treeRefresh(false);
  expect(document.activeElement!.getAttribute('role')).toBe('treeitem');
  expect(document.activeElement!.getAttribute('aria-label')).toBe(label);
  expect(back).toEqual([true]);
});

it('42: waits for the width before it gives the focus back to the tree', () => {
  const { label, back, meanwhile } = treeRefresh(true);
  expect(meanwhile).toBe(document.body);
  expect(document.activeElement!.getAttribute('aria-label')).toBe(label);
  expect(back).toEqual([true]);
});

it('comes back to a file chosen in the tree and then folded, as the one the tree marks', () => {
  const sized = geometry({
    height: HEIGHT, clamp: true, line: lineHeight, size: (_index, each) => laidOut(each), box: 1_200,
  });
  const marked = () => screen.getAllByRole('treeitem').filter((each) => each.getAttribute('aria-current') === 'true')
    .map((each) => each.getAttribute('aria-label')!.split(',')[0]);
  const { site, draw } = remembered(files(12, 40));
  const drawn = draw();
  settle(sized);
  fireEvent.click(screen.getAllByRole('treeitem').find((each) => each.getAttribute('aria-label')!.startsWith('file-5.ts'))!);
  settle(sized);
  act(() => { header(5).querySelector('button')!.click(); });
  settle(sized);
  expect(marked()).toEqual(['file-5.ts']);
  expect(site().read()!.place).toMatchObject({ key: 'src/file-5.ts', index: 5, offset: 0 });
  expect(site().read()!.place!.line).toBeUndefined();
  drawn.unmount();
  draw();
  settle(sized);
  expect(offsetOf(header(5))).toBe(0);
  expect(marked()).toEqual(['file-5.ts']);
});

it('keeps the line of a diff without a row key through a newer draw, and starts another diff there at its top', () => {
  const sized = sizes();
  const sites = new PanelSites('host' as HostId, '/work', 'panel', () => undefined);
  const draw = (result: number, records: readonly unknown[]) => (
    <View key={result} view={LIST} records={records} nowMs={0} zone={0}
      sites={{ site: () => sites.site('kind', ''), pending: () => sites.pending, keyAt: () => null }} />
  );
  const drawn = render(draw(1, files(4)));
  settle(sized);
  const at = read(sized, 1, 62);
  drawn.rerender(draw(2, files(4)));
  settle(sized);
  expect(offsetOf(lineAt(1, 62))).toBe(at);
  drawn.rerender(draw(3, [file(0), file(1, 100, 'a1a1a1a..c2c2c2c'), file(2)]));
  settle(sized);
  expect(offsetOf(header(1))).toBe(0);
});

describe('the reviewers’ threads', () => {
  const list = (records: readonly unknown[]) => <View view={REVIEWED} records={records} nowMs={0} zone={0} />;
  const start = (...first: Parameters<typeof reviewed>[1]) => {
    const sized = sizes();
    const records = (on: Parameters<typeof reviewed>[1]) => [reviewed(file(0), []), reviewed(file(1), on), file(2), file(3)];
    const drawn = render(list(records(first)));
    settle(sized);
    return { sized, draw: (...on: Parameters<typeof reviewed>[1]) => {
      drawn.rerender(list(records(on)));
      settle(sized);
    } };
  };
  const replies = [said('a', 'One.'), said('b', 'Two.')];

  it('31: move no line that is read as they come, get a reply, are resolved and go', () => {
    const { sized, draw } = start();
    const at = read(sized, 1, 62);
    for (const on of [
      [thread('t', 30)], [thread('t', 30, { comments: replies })], [thread('t', 30, { comments: replies, comments_total: 9 }), unplaced('u', { outdated: true })],
      [thread('t', 30, { resolved: true }), unplaced('u')], [thread('t', 62), thread('v', 61)], [],
    ]) {
      draw(...on);
      expect(document.querySelectorAll('[data-thread]')).toHaveLength(on.length);
      expect(offsetOf(lineAt(1, 62))).toBe(at);
    }
  });

  it('31: give a file that was measured and is out of sight another height, and move nothing', () => {
    const sized = sizes();
    const records = (on: Parameters<typeof reviewed>[1]) => [file(0), reviewed(file(1), on), ...files(16).slice(2)];
    const drawn = render(list(records([])));
    settle(sized);
    read(sized, 1, 50);
    for (let pass = 0; pass < 3; pass += 1) {
      scroll(1e6);
      settle(sized);
    }
    const at = read(sized, 14, 40);
    const top = () => parseFloat(header(14).closest('li')!.style.top);
    const before = top();
    expect(document.querySelector('[data-view-index="1"]')).toBeNull();
    drawn.rerender(list(records([thread('t', 30, { comments: replies }), unplaced('u')])));
    settle(sized);
    expect(top()).toBeGreaterThan(before + 100);
    expect(offsetOf(lineAt(14, 40))).toBe(at);
  });

  it('31: hold the line through the button that hides them', () => {
    const { sized } = start(thread('t', 58, { comments: replies }), unplaced('u'));
    const at = read(sized, 1, 62);
    for (const count of [0, 2]) {
      act(() => { screen.getByRole('button', { name: /^Reviews/ }).click(); });
      settle(sized);
      expect(document.querySelectorAll('[data-thread]')).toHaveLength(count);
      expect(offsetOf(lineAt(1, 62))).toBe(at);
    }
  });

  it('keep their top as one is opened and closed, and come under the header from out of sight', async () => {
    const { sized } = start(thread('t', 58, { comments: [...replies, said('c', 'Three.'), said('d', 'Four.')] }), unplaced('u', { comments: [...replies, said('c', 'Three.')] }));
    const card = (id: string) => document.querySelector<HTMLElement>(`[data-thread="${id}"]`)!;
    const press = async (id: string) => {
      await act(async () => {
        card(id).querySelector('button')!.click();
        await vi.dynamicImportSettled();
      });
      settle(sized);
    };
    read(sized, 1, 59);
    // The card is the first thing under the header: the line above it is out of sight.
    scroll(viewport().scrollTop - 135);
    settle(sized);
    const at = offsetOf(card('t'));
    expect(at).toBe(33);
    await press('t');
    expect(card('t').textContent).toContain('Three.');
    expect(offsetOf(card('t'))).toBe(at);
    await press('t');
    expect(offsetOf(card('t'))).toBe(at);
    await press('t');
    scroll(viewport().scrollTop + 150);
    settle(sized);
    expect(offsetOf(card('t'))).toBeLessThan(28);
    await press('t');
    expect(offsetOf(card('t'))).toBe(28);
  });
});
