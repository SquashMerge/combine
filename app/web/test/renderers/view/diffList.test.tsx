import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { act, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import { View } from '../../../src/renderers/view/View';
import { COPY_CHARACTERS } from '../../../src/renderers/view/diffCopy';
import { parseDiff } from '../../../src/renderers/view/diffModel';
import type { ViewInteraction } from '../../../src/renderers/view/viewInteraction';
import { geometry } from '../../support/viewGeometry';

vi.mock('../../../src/renderers/view/diffModel', async (original) => {
  const model = await original<typeof import('../../../src/renderers/view/diffModel')>();
  return { ...model, parseDiff: vi.fn(model.parseDiff) };
});

const FILE = {
  node: 'diff', patch: '/patch', truncated: '/truncated', path: '/path', status: '/status',
  additions: '/additions', deletions: '/deletions',
};
const LIST = { node: 'list', item: FILE };
const HEIGHT = 600;

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  vi.mocked(parseDiff).mockClear();
});

/** A patch of one added file: its hunk header and `lines` lines, `lines + 1` physical lines. */
const added = (lines: number, name = 'line') =>
  [`@@ -0,0 +1,${lines} @@`, ...Array.from({ length: lines }, (_, i) => `+${name} ${i + 1}`), ''].join('\n');

const file = (index: number, lines = 10, more: Record<string, unknown> = {}) => ({
  path: `src/file-${index}.ts`, status: 'Added', additions: lines, deletions: 0, patch: added(lines), ...more,
});

/** The height the stylesheet gives what a row holds, as a browser would measure it. */
function laidOut(row: HTMLElement): number {
  const title = row.querySelector('.combine-view__title') === null ? 0 : 20;
  const header = row.querySelector('h3') === null ? 0 : 28;
  let height = 0;
  for (const part of row.querySelector<HTMLElement>('.combine-view__diff-lines')?.children ?? []) {
    const spacer = parseFloat((part as HTMLElement).style.height);
    height += Number.isFinite(spacer) ? spacer
      : [...part.children].reduce((sum, line) => sum + (line.className.endsWith('-fold') ? 24 : 18), 0);
  }
  return title + header + height + (row.querySelector('.combine-view__diff-more') === null ? 0 : 36);
}

function sizes(height = HEIGHT, clamp = false) {
  return geometry({ height, clamp, size: (_index, row) => laidOut(row) });
}

function show(records: readonly unknown[], view: unknown = LIST, interaction?: ViewInteraction) {
  return <View view={view} records={records} nowMs={0} zone={0} interaction={interaction} />;
}

const viewport = () => screen.getAllByTestId('view-list')[0] as HTMLDivElement;
const track = () => viewport().querySelector<HTMLUListElement>(':scope > ul')!;
const items = () => [...track().children] as HTMLLIElement[];
const row = (index: number) => items().find((item) => Number(item.dataset.viewIndex) === index)!;
const top = (item: HTMLElement) => parseFloat(item.style.top);
const header = (index: number) => row(index).querySelector<HTMLButtonElement>('h3 > button')!;
const lineRows = (root: ParentNode = document.body) => root.querySelectorAll<HTMLElement>('.combine-view__diff-row');
const lineAt = (index: number, line: number) =>
  row(index).querySelector<HTMLElement>(`.combine-view__diff-row[data-new-line="${line}"]`);
const more = (index: number) => row(index).querySelector<HTMLButtonElement>('.combine-view__diff-more');

function scroll(to: number) {
  viewport().scrollTop = to;
  fireEvent.scroll(viewport());
}

function key(element: HTMLElement, name: string): boolean {
  const event = new KeyboardEvent('keydown', { bubbles: true, cancelable: true, key: name });
  let kept = true;
  act(() => { kept = element.dispatchEvent(event); });
  return kept;
}

it('3: draws headers and spacers for 40 files until the list has a height, then the chunks', () => {
  const layout = sizes(0);
  const records = Array.from({ length: 40 }, (_, i) => file(i));
  render(show(records));
  expect(items()).toHaveLength(40);
  expect(screen.getAllByRole('button', { name: /^src\/file-/ })).toHaveLength(40);
  expect(lineRows()).toHaveLength(0);
  expect(document.querySelectorAll('.combine-view__diff-chunk')).toHaveLength(0);
  expect(row(0).querySelector<HTMLElement>('.combine-view__diff-lines > div')!.style.height).toBe(`${11 * 18}px`);
  expect(parseDiff).not.toHaveBeenCalled();

  layout.dimensions.height = HEIGHT;
  layout.notify();
  expect(lineRows(row(0))).toHaveLength(10);
  expect(top(row(1))).toBe(28 + 10 * 18);
  // Only files within a viewport of the screen are parsed.
  expect(vi.mocked(parseDiff).mock.calls.length).toBeGreaterThan(0);
  expect(vi.mocked(parseDiff).mock.calls.length).toBeLessThan(20);
});

it('9a: folds and unfolds a small file by its header, adopting and focusing its row', () => {
  sizes();
  render(show([file(0), file(1)]));
  const label = 'src/file-1.ts, added, 10 added, 0 removed';
  expect(row(1).getAttribute('aria-label')).toBe(label);
  expect(row(0).tabIndex).toBe(0);
  fireEvent.click(header(1));
  expect(header(1).getAttribute('aria-expanded')).toBe('false');
  expect(row(1).querySelector('.combine-view__diff-body')).toBeNull();
  expect(row(1).getAttribute('aria-label')).toBe(`${label}, folded`);
  expect(document.activeElement).toBe(row(1));
  expect([row(0).tabIndex, row(1).tabIndex]).toEqual([-1, 0]);
  fireEvent.click(header(1));
  expect(lineRows(row(1))).toHaveLength(10);
});

it('9a: folds with Left, unfolds with Right and toggles with Enter and Space', () => {
  sizes();
  render(show([file(0), file(1)]));
  const expanded = () => header(0).getAttribute('aria-expanded');
  act(() => row(0).focus());
  for (const [press, after] of [
    ['ArrowLeft', 'false'], ['ArrowLeft', 'false'], ['ArrowRight', 'true'], ['ArrowRight', 'true'],
    ['Enter', 'false'], ['Enter', 'true'], [' ', 'false'], [' ', 'true'],
  ] as const) {
    expect(key(row(0), press), press).toBe(false);
    expect(expanded(), press).toBe(after);
  }
  key(row(0), 'ArrowDown');
  expect(document.activeElement).toBe(row(1));
  // The region and the more button are tab stops for the active file only; the header never is.
  expect(header(1).tabIndex).toBe(-1);
  expect([...document.querySelectorAll('[role="region"]')].map((region) => (region as HTMLElement).tabIndex))
    .toEqual([-1, 0]);
});

it('9a: leaves a key or a click the View gave an action to that action', () => {
  sizes();
  const send = vi.fn();
  const interaction: ViewInteraction = { enabled: () => true, send };
  const copy = [{ type: 'copy', value: '/path' }];
  render(show([file(0)], { node: 'list', item: FILE, on: { click: copy, key: { ArrowLeft: copy } } }, interaction));
  act(() => row(0).focus());
  key(row(0), 'ArrowLeft');
  key(row(0), 'Enter');
  key(row(0), ' ');
  expect(header(0).getAttribute('aria-expanded')).toBe('true');
  expect(send.mock.calls.map(([request]) => request.trigger)).toEqual([
    { kind: 'key', key: 'ArrowLeft' }, { kind: 'key', key: 'Enter' },
  ]);
});

/** A real press: the button takes the focus before its click, as WebKit and Chrome give it. */
function press(button: HTMLButtonElement) {
  act(() => button.focus());
  expect(document.activeElement).toBe(button);
  fireEvent.click(button, { detail: 1 });
}

it('9a: hands a pressed header\'s focus to its file row, whose keys then work', () => {
  sizes();
  render(show([file(0), file(1)]));
  press(header(1));
  expect(header(1).getAttribute('aria-expanded')).toBe('false');
  expect(document.activeElement).toBe(row(1));
  key(row(1), 'ArrowRight');
  expect(header(1).getAttribute('aria-expanded')).toBe('true');
  key(row(1), 'ArrowLeft');
  expect(header(1).getAttribute('aria-expanded')).toBe('false');
  key(row(1), 'ArrowUp');
  expect(document.activeElement).toBe(row(0));
});

it('9a: hands a pressed more button\'s focus to its file row, and leaves it there for its keys', () => {
  sizes();
  render(show([file(0, 1_600)]));
  press(header(0));
  press(more(0)!);
  expect(document.activeElement).toBe(row(0));
  // Pressed by Enter or Space, a click counts no presses: the button keeps the focus.
  act(() => more(0)!.focus());
  fireEvent.click(more(0)!);
  expect(document.activeElement).toBe(more(0));
  // The last step takes the button away.
  fireEvent.click(more(0)!);
  expect(more(0)).toBeNull();
  expect(document.activeElement).toBe(row(0));
});

it('9a: gives the focus back to the row from the sideways strip, and from lines pressed on greyed content', () => {
  sizes();
  render(show([file(0, 1, { patch: added(1, 'x'.repeat(300)) })], LIST, { enabled: () => false, send: vi.fn() }));
  for (const selector of ['.combine-view__diff-scroll', '.combine-view__diff-body']) {
    const target = row(0).querySelector<HTMLElement>(selector)!;
    act(() => target.focus());
    fireEvent.click(selector.endsWith('body') ? lineRows()[0]! : target, { detail: 1 });
    expect(document.activeElement, selector).toBe(row(0));
  }
});

it('9a: takes no focus on the strip, which a press on its scrollbar focuses with no click', () => {
  sizes();
  render(show([file(0, 1, { patch: added(1, 'x'.repeat(300)) })]));
  const strip = row(0).querySelector<HTMLElement>('.combine-view__diff-scroll')!;
  fireEvent.mouseDown(strip);
  act(() => strip.focus());
  fireEvent.mouseUp(strip);
  expect(document.activeElement).toBe(row(0));
  key(row(0), 'ArrowLeft');
  expect(header(0).getAttribute('aria-expanded')).toBe('false');
});

it('9a: hands the focus back to the row after a drag that leaves the lines', () => {
  sizes();
  render(show([file(0), file(1)]));
  const region = row(0).querySelector<HTMLElement>('.combine-view__diff-body')!;
  fireEvent.mouseDown(lineRows(row(0))[0]!);
  act(() => region.focus());
  fireEvent.mouseUp(document.body);
  expect(document.activeElement).toBe(row(0));
});

it('30: runs no row click for a drag from a line that ends on its own header', () => {
  sizes();
  const send = vi.fn();
  const copy = [{ type: 'copy', value: '/path' }];
  render(show([file(0)], { node: 'list', item: FILE, on: { click: copy } }, { enabled: () => true, send }));
  const text = row(0).querySelector('.combine-view__diff-text')!.firstChild!;
  const file0 = row(0).querySelector<HTMLElement>('.combine-view__diff')!;
  fireEvent.mouseDown(text.parentElement!);
  select(text, row(0).querySelector('h3')!, 0, 0);
  fireEvent.mouseUp(row(0).querySelector('h3')!);
  // The click of a press and a release apart lands on what holds both.
  fireEvent.click(file0, { detail: 1 });
  expect(send).not.toHaveBeenCalled();
});

it('31: selects and copies one side of a two-column diff, the side pressed', () => {
  geometry({ height: HEIGHT, width: 1_000, size: (_index, item) => laidOut(item) });
  render(show([file(0, 3, { patch: '@@ -1,3 +1,3 @@\n one\n-two\n+2\n three\n' })]));
  const texts = (side: string) =>
    [...row(0).querySelectorAll(`.combine-view__diff-code[data-side="${side}"] .combine-view__diff-text`)];
  for (const [side, copied] of [['old', 'one\ntwo\nthree'], ['new', 'one\n2\nthree']] as const) {
    const [first, , last] = texts(side);
    fireEvent.mouseDown(first!);
    expect(document.documentElement.dataset.diffSide).toBe(side);
    select(first!.firstChild!, last!.firstChild!, 0, last!.textContent!.length);
    let written = '';
    fireEvent.copy(first!, { clipboardData: { setData: (_type: string, data: string) => { written = data; } } });
    expect(written).toBe(copied);
  }
  fireEvent.mouseDown(header(0));
  expect(document.documentElement.dataset.diffSide).toBeUndefined();
});

it('9a: folds by its keys on greyed content, which runs no action', () => {
  sizes();
  const send = vi.fn();
  render(show([file(0)], { node: 'list', item: FILE, on: { key: { x: [{ type: 'copy', value: '/path' }] } } },
    { enabled: () => false, send }));
  act(() => row(0).focus());
  key(row(0), 'ArrowLeft');
  expect(header(0).getAttribute('aria-expanded')).toBe('false');
  key(row(0), 'Enter');
  expect(header(0).getAttribute('aria-expanded')).toBe('true');
  key(row(0), 'x');
  expect(send).not.toHaveBeenCalled();
});

it('9a: makes the header a tab stop of the active row where the row is not a lone file', () => {
  sizes();
  const view = { node: 'list', item: { node: 'stack', children: [{ node: 'text', value: '/path' }, FILE] } };
  render(show([file(0, 600), file(1, 600)], view));
  expect([header(0).tabIndex, header(1).tabIndex]).toEqual([0, -1]);
  expect(header(0).getAttribute('aria-expanded')).toBe('false');
  act(() => header(0).focus());
  // A button's Enter and Space reach it as a click, and leave the focus on it.
  fireEvent.click(header(0));
  expect(header(0).getAttribute('aria-expanded')).toBe('true');
  expect(document.activeElement).toBe(header(0));
});

it('11: measures the sideways range anew when a file\'s lines change', () => {
  sizes();
  vi.spyOn(Element.prototype, 'scrollWidth', 'get').mockImplementation(function (this: Element) {
    return this.classList.contains('combine-view__diff-text') ? this.textContent!.length * 20 : 0;
  });
  const { rerender } = render(show([file(0, 1, { patch: added(1, 'x'.repeat(150)) })]));
  const range = () => parseFloat(
    /\+ (\d+)px/.exec(row(0).querySelector<HTMLElement>('.combine-view__diff-scroll > div')?.style.width ?? '')?.[1] ?? '0',
  );
  expect(range()).toBeGreaterThan(2_000);
  rerender(show([file(0, 1, { patch: added(1, 'x'.repeat(60)) })]));
  expect(range()).toBeGreaterThan(0);
  expect(range()).toBeLessThan(1_000);
});

it('10: leaves a large file folded and never parses it', () => {
  sizes();
  render(show([file(0), file(1, 501), file(2, 499)]));
  expect(header(1).getAttribute('aria-expanded')).toBe('false');
  expect(row(1).querySelector('.combine-view__diff-body')).toBeNull();
  expect(header(2).getAttribute('aria-expanded')).toBe('true');
  expect(vi.mocked(parseDiff).mock.calls.some(([patch]) => patch.startsWith('@@ -0,0 +1,501 @@'))).toBe(false);
});

it('11: opens a large file 500 lines at a time, mounting only the lines near the viewport', () => {
  sizes();
  render(show([file(0, 1_600)]));
  fireEvent.click(header(0));
  expect(more(0)!.textContent).toBe('Show 500 more lines (1,100 left)');
  expect(lineRows().length).toBeLessThanOrEqual(200);
  fireEvent.click(more(0)!);
  expect(more(0)!.textContent).toBe('Show 500 more lines (600 left)');
  fireEvent.click(more(0)!);
  fireEvent.click(more(0)!);
  expect(more(0)).toBeNull();
  for (const at of [0, 5_000, 14_000, 27_000]) {
    scroll(at);
    // A viewport either side, in whole chunks of 100 rows.
    expect(lineRows().length, `${at}`).toBeLessThanOrEqual(400);
    expect(lineAt(0, Math.floor(at / 18) + 1), `${at}`).not.toBeNull();
    const spacers = [...row(0).querySelector('.combine-view__diff-lines')!.children] as HTMLElement[];
    const height = spacers.reduce((sum, part) => sum + (part.style.height ? parseFloat(part.style.height)
      : part.children.length * 18), 0);
    expect(height).toBe(1_600 * 18);
  }
});

/** A header and 100 lines. A file never parsed is estimated a line taller, for its hunk header. */
const fileHeight = 28 + 100 * 18;

it('12: puts the header of a file folded from under it at the top, with unmounted files', () => {
  sizes();
  const records = Array.from({ length: 30 }, (_, i) => file(i, 100));
  render(show(records));
  expect(items().length).toBeLessThan(30);
  scroll(3 * fileHeight + 900);
  const height = parseFloat(track().style.height);
  const start = top(row(3));
  expect(viewport().scrollTop).toBeGreaterThan(start);
  fireEvent.click(header(3));
  expect(viewport().scrollTop).toBe(top(row(3)));
  // The body is gone at once; a neighbour parsed by the move may also lose its estimated line.
  expect(parseFloat(track().style.height)).toBeLessThanOrEqual(height - 100 * 18);
  expect(parseFloat(track().style.height)).toBeGreaterThanOrEqual(height - 103 * 18);
});

it('12: folds and unfolds all files mid-file, with the scroll range right at once', () => {
  sizes();
  const records = Array.from({ length: 30 }, (_, i) => file(i, 100));
  render(show(records));
  scroll(3 * fileHeight + 900);
  fireEvent.click(screen.getByRole('button', { name: 'Fold all files' }));
  expect(track().style.height).toBe(`${30 * 28}px`);
  // Nothing is left to scroll to past the last header, so the file's own is the nearest the top.
  expect(viewport().scrollTop).toBe(Math.min(3 * 28, 30 * 28 - HEIGHT));
  expect(lineRows()).toHaveLength(0);
  fireEvent.click(screen.getByRole('button', { name: 'Unfold all files' }));
  expect(parseFloat(track().style.height)).toBeGreaterThanOrEqual(30 * fileHeight);
  expect(parseFloat(track().style.height)).toBeLessThanOrEqual(30 * (fileHeight + 18));
  expect(screen.getByRole('button', { name: 'Fold all files' })).toBeTruthy();
  expect(screen.getByText('30 files')).toBeTruthy();
});

it('12: has no button for all files where none can be folded', () => {
  sizes();
  const pathless = { patch: added(3) };
  const list = render(show([pathless, pathless]));
  expect(screen.queryByRole('button', { name: /fold all files/i })).toBeNull();
  expect(screen.getByRole('button', { name: 'Wrap long lines' })).toBeTruthy();
  list.rerender(show([pathless, file(1, 3)]));
  expect(screen.getByRole('button', { name: 'Fold all files' })).toBeTruthy();
});

it("names each open file's lines by the file", () => {
  sizes();
  render(show([file(0, 3), file(1, 3)]));
  expect(screen.getAllByRole('region').map((region) => region.getAttribute('aria-label')))
    .toEqual(['Patch: src/file-0.ts', 'Patch: src/file-1.ts']);
});

/** 100 files, far more than fill the panel folded, with the reader taken to the 41st's header. */
function atFortieth() {
  sizes(HEIGHT, true);
  render(show(Array.from({ length: 100 }, (_, i) => file(i, 100))));
  // Twice: the first move mounts and measures the rows that place the file.
  for (let pass = 0; pass < 2; pass += 1) scroll(40 * fileHeight);
  scroll(top(row(40)));
}

const foldAll = () => fireEvent.click(screen.getByRole('button', { name: 'Fold all files' }));

it('12: folds one file from under its header, then all, and keeps that file at the top', () => {
  atFortieth();
  scroll(top(row(40)) + 900);
  fireEvent.click(header(40));
  expect(viewport().scrollTop).toBe(top(row(40)));
  foldAll();
  expect(viewport().scrollTop).toBe(40 * 28);
  expect(top(row(40))).toBe(40 * 28);
});

it('12: folds all with a file\'s header exactly at the top, and keeps that file there', () => {
  atFortieth();
  expect(viewport().scrollTop).toBe(top(row(40)));
  foldAll();
  expect(viewport().scrollTop).toBe(40 * 28);
  expect(top(row(40))).toBe(40 * 28);
});

it('16: says at once that a cut file is partly loaded, and draws the cut row after the last step', () => {
  sizes();
  render(show([file(0, 700, { truncated: true })]));
  expect(header(0).textContent).toContain('partly loaded');
  fireEvent.click(header(0));
  scroll(500 * 18);
  expect(lineAt(0, 500)).not.toBeNull();
  expect(document.querySelector('.combine-view__diff-cut')).toBeNull();
  // 700 lines and the cut row: one more step.
  expect(more(0)!.textContent).toBe('Show 201 more lines (201 left)');
  fireEvent.click(more(0)!);
  scroll(700 * 18);
  expect(document.querySelector('.combine-view__diff-cut')!.textContent)
    .toBe("Patch cut here. The rest of this file wasn't loaded.");
});

it('29: keeps the active file\'s row mounted when off screen, without its body', () => {
  sizes();
  render(show(Array.from({ length: 30 }, (_, i) => file(i, 100))));
  act(() => row(0).focus());
  expect(lineRows(row(0)).length).toBeGreaterThan(0);
  scroll(20 * fileHeight);
  expect(row(0)).toBeTruthy();
  expect(row(0).tabIndex).toBe(0);
  expect(row(0).querySelector('.combine-view__diff-chunk')).toBeNull();
  expect(lineRows(row(20)).length).toBeGreaterThan(0);
});

function select(from: Node, to: Node, start = 0, end = to.textContent!.length) {
  act(() => {
    document.getSelection()!.setBaseAndExtent(from, start, to, end);
    document.dispatchEvent(new Event('selectionchange'));
  });
}

const code = (element: HTMLElement) => element.querySelector('.combine-view__diff-text')!.firstChild!;

function copied(target: Node): string | undefined {
  let text: string | undefined;
  const event = new Event('copy', { bubbles: true, cancelable: true });
  Object.defineProperty(event, 'clipboardData', { value: { setData: (_type: string, data: string) => { text = data; } } });
  act(() => { target.dispatchEvent(event); });
  expect(event.defaultPrevented).toBe(text !== undefined);
  return text;
}

it('30: copies the code of a selection, never its numbers, signs or notes', () => {
  sizes();
  const patch = ['@@ -4,3 +4,3 @@', ' one', '-two', '+2', '\\ No newline at end of file', ' three', ''].join('\n');
  render(show([file(0, 1, { patch })]));
  const rows = lineRows();
  select(code(rows[0]!), code(rows[3]!), 1, 3);
  expect(copied(code(rows[0]!))).toBe('ne\ntwo\n2\nthr');
  act(() => document.getSelection()!.removeAllRanges());
  expect(copied(code(rows[0]!))).toBeUndefined();
});

it('30: copies as the browser does when neither end of the selection is inside a diff', () => {
  sizes();
  const outside = [document.createElement('p'), document.createElement('p')] as const;
  outside[0].textContent = 'above the panel';
  outside[1].textContent = 'below the panel';
  document.body.prepend(outside[0]);
  render(show([file(0, 2)]));
  document.body.append(outside[1]);
  select(outside[0].firstChild!, outside[1].firstChild!);
  expect(copied(outside[0])).toBeUndefined();
  act(() => document.getSelection()!.selectAllChildren(document.body));
  expect(copied(document.body)).toBeUndefined();
  // One end inside is enough.
  select(code(lineRows()[1]!), outside[1].firstChild!);
  expect(copied(code(lineRows()[1]!))).toBe('line 2');
  for (const element of outside) element.remove();
});

it('30: keeps the rows and chunks at a selection\'s ends mounted, and lets the buttons work', () => {
  sizes();
  const send = vi.fn();
  const interaction: ViewInteraction = { enabled: () => true, send };
  const copy = [{ type: 'copy', value: '/path' }];
  render(show([file(0, 1_600), ...Array.from({ length: 20 }, (_, i) => file(i + 1, 100))],
    { node: 'list', item: FILE, on: { click: copy } }, interaction));
  fireEvent.click(header(0));
  const first = lineAt(0, 1)!;
  select(code(first), code(lineAt(0, 3)!));
  // A click that ends a selection is not a click on the row.
  fireEvent.click(first);
  expect(send).not.toHaveBeenCalled();
  scroll(28 + 499 * 18);
  expect(first.isConnected).toBe(true);
  expect(lineAt(0, 101)).toBeNull();
  expect(lineAt(0, 499)).not.toBeNull();
  fireEvent.click(more(0)!);
  expect(more(0)!.textContent).toBe('Show 500 more lines (600 left)');
  fireEvent.click(header(0));
  expect(header(0).getAttribute('aria-expanded')).toBe('false');
  fireEvent.click(header(0));

  scroll(28 + 500 * 18 + 36);
  const held = lineAt(1, 1)!;
  select(code(held), code(held));
  scroll(top(row(1)) + 15 * fileHeight);
  expect(row(1)).toBeTruthy();
  expect(held.isConnected).toBe(true);
  act(() => {
    document.getSelection()!.removeAllRanges();
    document.dispatchEvent(new Event('selectionchange'));
  });
  expect(held.isConnected).toBe(false);
  send.mockClear();
  fireEvent.click(lineRows()[0]!);
  expect(send).toHaveBeenCalledTimes(1);
});

const numbered = (from: number, to: number, name = 'line') =>
  Array.from({ length: to - from + 1 }, (_, i) => `${name} ${from + i}`);

it('30: copies the lines between the ends that are no longer mounted, in one file', () => {
  sizes();
  render(show([file(0, 450)]));
  const first = code(lineAt(0, 1)!);
  select(first, code(lineAt(0, 3)!), 2);
  scroll(28 + 435 * 18);
  select(first, code(lineAt(0, 443)!), 2, 6);
  expect(lineAt(0, 150)).toBeNull();
  expect(copied(first)!.split('\n')).toEqual(['ne 1', ...numbered(2, 442), 'line 4']);
  // Backwards, as a drag or Shift and an arrow key up make it.
  select(code(lineAt(0, 443)!), first, 6, 2);
  expect(copied(first)!.split('\n')).toEqual(['ne 1', ...numbered(2, 442), 'line 4']);
});

/** Selects from line 1 of the first file to line 5 of the last, with none between them mounted. */
function acrossFiles(last: number) {
  const first = code(lineAt(0, 1)!);
  select(first, code(lineAt(0, 3)!));
  for (let pass = 0; pass < 3; pass += 1) scroll(row(last) === undefined ? 1e6 : top(row(last)));
  select(first, code(lineAt(last, 5)!));
  return copied(first)!.split('\n');
}

it('30: copies the files between the ends that are no longer mounted', () => {
  sizes();
  render(show(Array.from({ length: 30 }, (_, i) => file(i, 100, { patch: added(100, `file ${i} line`) }))));
  const text = acrossFiles(29);
  expect(row(12)).toBeUndefined();
  expect(text).toEqual([
    ...Array.from({ length: 29 }, (_, i) => numbered(1, 100, `file ${i} line`)).flat(), ...numbered(1, 5, 'file 29 line'),
  ]);
});

it('30: copies a folded file and steps not opened too, and marks lines the patch leaves out', () => {
  sizes();
  const hunks = ['@@ -1,2 +1,2 @@', ' a', '-b', '+c', '\\ No newline at end of file',
    '@@ -20 +20 @@ total()', ' \td', '@@ -22 +22 @@', ' e', ''].join('\n');
  render(show([
    file(0, 3), file(1, 600, { patch: added(600, 'folded') }), file(2, 1, { patch: hunks, truncated: true }), file(3, 5),
  ]));
  expect(header(1).getAttribute('aria-expanded')).toBe('false');
  const between = ['a', 'b', 'c', '⋯ 17 unchanged lines not shown', '\td', '⋯ 1 unchanged line not shown', 'e',
    "⋯ Patch cut here. The rest of this file wasn't loaded."];
  const expected = [...numbered(1, 3), ...numbered(1, 600, 'folded'), ...between, ...numbered(1, 5)];
  select(code(lineAt(0, 1)!), code(lineAt(3, 5)!));
  expect(copied(viewport())!.split('\n')).toEqual(expected);
  // One step of two open: the rest is passed over too.
  fireEvent.click(header(1));
  expect(more(1)).not.toBeNull();
  const first = code(lineAt(0, 1)!);
  select(first, first);
  scroll(top(row(3)));
  scroll(top(row(3)));
  select(first, code(lineAt(3, 5)!));
  expect(copied(viewport())!.split('\n')).toEqual(expected);
  // Nothing is missing within one line, or at either end.
  select(code(lineAt(2, 20)!), code(lineAt(2, 20)!));
  expect(copied(viewport())).toBe('\td');
});

it('30: copies the side the selection began on through files that are not mounted', () => {
  geometry({ height: HEIGHT, width: 1_000, size: (_index, element) => laidOut(element) });
  const pairs = (name: string) => ['@@ -1,40 +1,41 @@',
    ...Array.from({ length: 40 }, (_, i) => [`-${name} old ${i + 1}`]).flat(),
    ...Array.from({ length: 41 }, (_, i) => [`+${name} new ${i + 1}`]).flat(), ''].join('\n');
  render(show(Array.from({ length: 30 }, (_, i) => file(i, 81, { patch: pairs(`f${i}`) }))));
  const cell = (index: number, side: string, n: number) => row(index).querySelector(
    `[data-${side}-line="${n}"] > .combine-view__diff-code[data-side="${side}"] > .combine-view__diff-text`)!;
  for (const [side, count] of [['old', 40], ['new', 41]] as const) {
    scroll(0);
    const first = cell(0, side, 1);
    select(first, first, 0, 1);
    for (let pass = 0; pass < 3; pass += 1) scroll(row(29) === undefined ? 1e5 : top(row(29)));
    act(() => {
      document.getSelection()!.setBaseAndExtent(first, 0, cell(29, side, 2), cell(29, side, 2).childNodes.length);
    });
    expect(row(12)).toBeUndefined();
    expect(copied(first)!.split('\n')).toEqual([
      ...Array.from({ length: 29 }, (_, i) => numbered(1, count, `f${i} ${side}`)).flat(), ...numbered(1, 2, `f29 ${side}`),
    ]);
    act(() => {
      document.getSelection()!.removeAllRanges();
      document.dispatchEvent(new Event('selectionchange'));
    });
  }
});

it('30: copies two columns with no side to go by as one column does', () => {
  const patch = ['@@ -1,6 +1,6 @@', ' a', '-b', '-c', '+B', '+C', ' d', '-e', '+E', ' f', ''].join('\n');
  const each = ['a', 'b', 'c', 'B', 'C', 'd', 'e', 'E', 'f'];
  const texts = [];
  for (const width of [1_000, 600]) {
    geometry({ height: HEIGHT, width, size: (_index, element) => laidOut(element) });
    const drawn = render(show([file(0, 6, { patch }), file(1, 6, { patch }), file(2, 1)]));
    expect(row(0).querySelector('[data-layout="two"]') !== null).toBe(width === 1_000);
    const path = (index: number) => header(index).querySelector('.combine-view__diff-path')!.firstChild!;
    select(path(0), path(2), 0, 1);
    texts.push(copied(viewport()));
    // An end on a line, but in neither of its sides.
    const line = lineAt(1, 1)!;
    act(() => { document.getSelection()!.setBaseAndExtent(path(0), 0, line, line.childNodes.length); });
    expect(copied(viewport())!.split('\n')).toEqual([...each, 'a']);
    drawn.unmount();
    vi.restoreAllMocks();
  }
  expect(texts).toEqual(Array(2).fill([...each, ...each].join('\n')));
});

it('30: copies a block with more lines than a call takes arguments', () => {
  geometry({ height: HEIGHT, width: 1_000, size: (_index, element) => laidOut(element) });
  const lines = 200_000;
  const patch = `@@ -1 +1,${lines + 1} @@\n${'+x\n'.repeat(lines)} end\n`;
  render(show([file(0, lines, { patch }), file(1, 1)]));
  const path = (index: number) => header(index).querySelector('.combine-view__diff-path')!.firstChild!;
  select(path(0), path(1), 0, 1);
  // Compared as one text: a list this long takes the assertion seconds.
  expect(copied(viewport()) === `${'x\n'.repeat(lines)}end`).toBe(true);
});

it('30: copies only the lines opened when the selection ends on the button for more', () => {
  sizes();
  render(show([file(0, 600), file(1, 3)]));
  fireEvent.click(header(0));
  select(code(lineAt(0, 1)!), more(0)!.firstChild!, 0, 1);
  expect(copied(viewport())!.split('\n')).toEqual(numbered(1, 500));
});

it('30: stops a very long copy at the end of a file, and says so in it', () => {
  sizes();
  const wide = 'x'.repeat(COPY_CHARACTERS / 4);
  render(show(Array.from({ length: 8 }, (_, i) => file(i, 1, { patch: `@@ -0,0 +1 @@\n+${wide}\n` }))));
  select(code(lineAt(0, 1)!), code(lineAt(7, 1)!));
  const text = copied(viewport())!.split('\n');
  expect(text.slice(0, -1)).toEqual(Array(4).fill(wide));
  expect(text.at(-1)).toBe('⋯ The selection is too long to copy whole. The rest was left out.');
});

it('30: counts what is copied against the limit, not the files it is copied from', () => {
  sizes();
  const wide = 'x'.repeat(COPY_CHARACTERS + 1);
  render(show([file(0, 2, { patch: `@@ -0,0 +1,2 @@\n+${wide}\n+last\n` }), file(1, 1), file(2, 1)]));
  select(code(lineAt(0, 2)!), code(lineAt(2, 1)!));
  expect(copied(viewport())!.split('\n')).toEqual(['last', 'line 1', 'line 1']);
});

it('30: keeps a control\'s click and keys from the row, but not Escape or a shortcut', () => {
  sizes();
  const send = vi.fn();
  const select = [{ type: 'select', value: '/path' }];
  render(show([file(0, 600)], { node: 'list', item: FILE, on: { click: select, double_click: select, context_menu: select } },
    { enabled: () => true, send }));
  const bubbled = vi.fn();
  for (const type of ['click', 'dblclick', 'contextmenu', 'keydown']) viewport().addEventListener(type, bubbled);
  fireEvent.click(header(0));
  for (const control of [header(0), more(0)!]) {
    fireEvent.doubleClick(control);
    fireEvent.contextMenu(control);
    fireEvent.keyDown(control, { key: 'Enter' });
    fireEvent.keyDown(control, { key: ' ' });
    expect(bubbled).not.toHaveBeenCalled();
    expect(fireEvent.keyDown(control, { key: 'Escape' })).toBe(true);
    fireEvent.keyDown(control, { key: 'k', metaKey: true });
    expect(bubbled).toHaveBeenCalledTimes(2);
    bubbled.mockClear();
  }
  expect(send).not.toHaveBeenCalled();
});

it('34: fills the panel under a toolbar for a root list of files in sections', () => {
  sizes();
  const view = { node: 'list', item: { node: 'section', title: '/path', collapsible: false, children: [FILE] } };
  const { container } = render(show([file(0), file(1)], view));
  expect(viewport().dataset.fill).toBe('true');
  expect(viewport().parentElement!.className).toBe('combine-view__diff-frame');
  expect(viewport().parentElement!.previousElementSibling!.className).toBe('combine-view__diff-toolbar');
  expect(viewport().firstElementChild).toBe(track());
  expect(screen.getByText('2 files')).toBeTruthy();
  expect(container.querySelectorAll('h2.combine-view__title')).toHaveLength(2);
  expect(row(0).getAttribute('aria-label')).toContain('src/file-0.ts');
  expect(container.querySelector('[data-own]')).toBeNull();
});

it('34: puts the panel\'s status on the toolbar, with words for files still to load', () => {
  sizes();
  const detach = vi.fn();
  const attach = vi.fn((_slot: HTMLElement) => detach);
  const sites = { site: () => undefined, pending: () => null, keyAt: () => null, status: { attach } };
  const { unmount } = render(<View view={LIST} records={[file(0)]} nowMs={0} zone={0} sites={sites} />);
  const slot = attach.mock.calls[0]![0];
  expect(slot.closest('.combine-view__diff-toolbar')!.textContent).toBe('1 file');
  expect(slot.dataset.loadedCopy).toBe('More files can be loaded.');
  unmount();
  expect(detach).toHaveBeenCalled();
});

it('34: gives the same list below the root its cap, no toolbar and no scroller inside a row', () => {
  sizes();
  const inner = { node: 'list', item: { node: 'section', title: '/path', collapsible: false, children: [FILE] } };
  const { container } = render(show([file(0), file(1)], { node: 'stack', children: [inner] }));
  expect(viewport().hasAttribute('data-fill')).toBe(false);
  expect(container.querySelector('.combine-view__diff-toolbar')).toBeNull();
  expect(lineRows(row(0))).toHaveLength(10);
  expect(container.querySelector('[data-own]')).toBeNull();
  fireEvent.click(header(0));
  expect(header(0).getAttribute('aria-expanded')).toBe('false');
});

const focused = () => document.activeElement as HTMLElement;
const region = (index: number) => row(index).querySelector<HTMLElement>('[role="region"]')!;
const label = () => focused().getAttribute('aria-label');
/** As `sizes`, with a box for every line too. */
const laid = () => geometry({ height: HEIGHT, line: () => 18, size: (_index, item) => laidOut(item) });

/** Down from the first file's `Patch` box. */
function enter() {
  act(() => region(0).focus());
  key(region(0), 'ArrowDown');
}

it('38: moves over the lines with the arrows, Home and End, which are no tab stops', () => {
  laid();
  const patch = '@@ -1 +1 @@\n-one\n+two\n@@ -9 +9 @@\n-three\n+four\n';
  render(show([file(0, 1, { patch }), file(1)]));
  expect([...lineRows(row(0))].filter((each) => each.tabIndex === -1)).toHaveLength(4);
  expect([...lineRows()].some((each) => each.getAttribute('tabindex') === '0')).toBe(false);
  enter();
  expect(label()).toBe('Changed, old line 1: one');
  expect(key(focused(), 'ArrowUp')).toBe(false);
  expect(label()).toBe('Changed, old line 1: one');
  key(focused(), 'ArrowDown');
  key(focused(), 'ArrowDown');
  // Past the fold line, which is no line.
  expect(label()).toBe('Changed, old line 9: three');
  key(focused(), 'End');
  expect(label()).toBe('Changed, new line 9: four');
  key(focused(), 'ArrowDown');
  expect(label()).toBe('Changed, new line 9: four');
  key(focused(), 'Home');
  expect(label()).toBe('Changed, old line 1: one');
});

it('38: mounts the chunk of a line far from the focused one, and keeps it mounted', () => {
  laid();
  render(show([file(0, 400)]));
  enter();
  key(focused(), 'End');
  expect(label()).toBe('Added, line 400: line 400');
  const last = focused();
  scroll(1);
  expect(last.isConnected).toBe(true);
  key(last, 'Home');
  expect(label()).toBe('Added, line 1: line 1');
});

it('38: scrolls sideways from the box and from a line, eight characters at a time', () => {
  laid();
  const moved: number[] = [];
  render(show([file(0, 3, { patch: added(3, 'long'.repeat(200)) })]));
  const strip = row(0).querySelector<HTMLElement>('.combine-view__diff-scroll')!;
  let left = 0;
  Object.defineProperty(strip, 'scrollLeft', { get: () => left, set: (to: number) => { left = to; moved.push(to); } });
  act(() => region(0).focus());
  expect(key(region(0), 'ArrowRight')).toBe(false);
  enter();
  key(focused(), 'ArrowRight');
  key(focused(), 'ArrowLeft');
  expect(moved).toEqual([58, 116, 58]);
  expect(row(0).querySelector('h3 > button')!.getAttribute('aria-expanded')).toBe('true');
});

it('38: returns from a line to its file with Escape, and claims it', () => {
  laid();
  render(show([file(0)]));
  const bubbled = vi.fn();
  viewport().parentElement!.addEventListener('keydown', bubbled);
  enter();
  expect(key(focused(), 'Escape')).toBe(false);
  expect(focused()).toBe(row(0));
  act(() => region(0).focus());
  expect(key(region(0), 'Escape')).toBe(true);
});

it('38: puts focus on the file when a refresh removes the focused line', () => {
  laid();
  const { rerender } = render(show([file(0, 5)]));
  enter();
  key(focused(), 'End');
  const line = focused();
  rerender(show([file(0, 2)]));
  expect(line.isConnected).toBe(false);
  expect(focused()).toBe(row(0));
});

it('38: outside a list, puts focus on the diff box when a refresh removes the focused line', () => {
  laid();
  const { rerender } = render(show([file(0, 5)], FILE));
  const box = () => document.querySelector<HTMLElement>('[role="region"]')!;
  act(() => box().focus());
  key(box(), 'ArrowDown');
  key(focused(), 'End');
  rerender(show([file(0, 2)], FILE));
  expect(focused()).toBe(box());
});

it('38: takes no focus when a refresh changes a diff nothing is focused in', () => {
  laid();
  const { rerender } = render(show([file(0, 5)]));
  rerender(show([file(0, 2)]));
  expect(focused()).toBe(document.body);
});

it('38: extends a selection with Shift-click by hand, within a file and into another, both ways', () => {
  laid();
  render(show([file(0, 4, { patch: added(4, 'first') }), file(1, 3, { patch: added(3, 'second') })]));
  const text = (index: number, line = 0) => row(index).querySelectorAll('.combine-view__diff-text')[line]!.firstChild!;
  const selection = document.getSelection()!;
  const shift = (to: Node, offset: number) => {
    document.caretPositionFromPoint = () => ({ offsetNode: to, offset }) as unknown as CaretPosition;
    return fireEvent.mouseDown(to.parentElement!, { shiftKey: true, button: 0 });
  };
  const ends = () => [selection.anchorNode, selection.anchorOffset, selection.focusNode, selection.focusOffset];
  for (const [from, to] of [[[0, 0], [0, 3]], [[0, 3], [0, 0]], [[0, 0], [1, 2]], [[1, 2], [0, 0]]] as const) {
    selection.collapse(text(from[0], from[1]), 2);
    // Stopped, so the press focuses nothing.
    expect(shift(text(to[0], to[1]), 4)).toBe(false);
    expect(ends()).toEqual([text(from[0], from[1]), 2, text(to[0], to[1]), 4]);
  }
  // With nothing selected there is nothing to extend, and a plain press is the browser's.
  selection.removeAllRanges();
  expect(shift(text(0), 1)).toBe(true);
  selection.collapse(text(0), 0);
  expect(fireEvent.mouseDown(text(0, 1).parentElement!, { button: 0 })).toBe(true);
  delete (document as { caretPositionFromPoint?: unknown }).caretPositionFromPoint;
  selection.removeAllRanges();
});

it('38: goes on extending as a Shift-press is dragged, until the button is let go', () => {
  laid();
  render(show([file(0, 4, { patch: added(4, 'first') }), file(1, 3, { patch: added(3, 'second') })]));
  const text = (index: number, line = 0) => row(index).querySelectorAll('.combine-view__diff-text')[line]!.firstChild!;
  const selection = document.getSelection()!;
  const at = (type: 'mouseDown' | 'mouseMove' | 'mouseUp', to: Node, buttons = 1) => {
    document.caretPositionFromPoint = () => ({ offsetNode: to, offset: 3 }) as unknown as CaretPosition;
    return fireEvent[type](to.parentElement!, { shiftKey: true, button: 0, buttons });
  };
  selection.collapse(text(0), 2);
  at('mouseDown', text(0, 1));
  for (const to of [text(0, 3), text(1, 2), text(0, 2)]) {
    at('mouseMove', to);
    expect([selection.anchorNode, selection.focusNode, selection.focusOffset]).toEqual([text(0), to, 3]);
  }
  // Out of the lines there is nothing to extend to.
  at('mouseMove', header(0).querySelector('.combine-view__diff-path')!.firstChild!);
  expect(selection.focusNode).toBe(text(0, 2));
  at('mouseUp', text(0, 2), 0);
  at('mouseMove', text(1));
  expect(selection.focusNode).toBe(text(0, 2));
  // A button let go outside the window sends nothing.
  at('mouseDown', text(0, 1));
  at('mouseMove', text(1), 0);
  at('mouseMove', text(1));
  expect(selection.focusNode).toBe(text(0, 1));
  delete (document as { caretPositionFromPoint?: unknown }).caretPositionFromPoint;
  selection.removeAllRanges();
});

it.each(['another press', 'the last diff going', 'the window losing the focus'])('38: ends a Shift-drag at %s', (ending) => {
  laid();
  const drawn = render(show([file(0, 4, { patch: added(4, 'first') })]));
  const text = (line: number) => row(0).querySelectorAll('.combine-view__diff-text')[line]!.firstChild!;
  // Lines that are there whatever is drawn.
  const other = document.body.appendChild(document.createElement('div'));
  other.className = 'combine-view__diff-lines';
  other.innerHTML = '<p>from</p><p>second</p>';
  const [from, second] = [...other.children].map((each) => each.firstChild!);
  const selection = document.getSelection()!;
  const at = (type: 'mouseDown' | 'mouseMove', to: Node) => {
    document.caretPositionFromPoint = () => ({ offsetNode: to, offset: 2 }) as unknown as CaretPosition;
    fireEvent[type](to.parentElement!, { shiftKey: type === 'mouseDown', button: 0, buttons: 1 });
  };
  selection.collapse(from!, 0);
  at('mouseDown', text(1));
  at('mouseMove', second!);
  expect(selection.focusNode).toBe(second);
  if (ending === 'another press') fireEvent.mouseDown(header(0), { button: 0, buttons: 1 });
  else if (ending === 'the last diff going') drawn.unmount();
  else fireEvent.blur(window);
  at('mouseMove', from!);
  expect(selection.focusNode).toBe(second);
  delete (document as { caretPositionFromPoint?: unknown }).caretPositionFromPoint;
  selection.removeAllRanges();
  other.remove();
});

it('38: goes between a file and its lines by Tab without scrolling, and leaves the other stops to the browser', () => {
  laid();
  const section = { node: 'list', item: { node: 'section', title: '/path', collapsible: true, children: [FILE] } };
  const drawn = render(show([file(0), file(1)]));
  const focus = vi.spyOn(HTMLElement.prototype, 'focus');
  const tab = (from: HTMLElement, shiftKey = false) => fireEvent.keyDown(from, { key: 'Tab', shiftKey });
  act(() => row(0).focus());
  expect(tab(row(0))).toBe(false);
  expect(focused()).toBe(region(0));
  key(region(0), 'ArrowDown');
  expect(tab(focused(), true)).toBe(false);
  expect(focused()).toBe(region(0));
  expect(tab(region(0), true)).toBe(false);
  expect(focused()).toBe(row(0));
  expect(focus.mock.calls.slice(1).every(([options]) => options?.preventScroll)).toBe(true);
  // Out of the list, and from a folded file, it is the browser's.
  expect(tab(row(0), true)).toBe(true);
  expect(tab(region(0))).toBe(true);
  key(row(0), 'ArrowLeft');
  expect(tab(row(0))).toBe(true);
  // Nor is what is out of sight reached without the browser scrolling to it.
  key(row(0), 'ArrowRight');
  drawn.rerender(show([file(0), ...Array.from({ length: 5 }, (_, index) => file(index + 1, 100))]));
  viewport().scrollTop = 5_000;
  fireEvent.scroll(viewport());
  expect(tab(row(0))).toBe(true);
  expect(focused()).toBe(row(0));
  viewport().scrollTop = 0;
  fireEvent.scroll(viewport());
  key(row(0), 'ArrowLeft');
  // A title that folds is a stop of its own, between the row and the lines.
  drawn.rerender(show([file(0), file(1)], section));
  key(row(0), 'ArrowRight');
  expect(tab(row(0))).toBe(true);
  expect(tab(region(0), true)).toBe(true);
});

it('38: keeps the focus on its line, not its row number, across the change of columns', () => {
  const layout = geometry({ height: HEIGHT, width: 700, line: () => 18, size: (_index, item) => laidOut(item) });
  const patch = `@@ -1,6 +1,6 @@\n${'-old\n'.repeat(3)}${'+new\n'.repeat(3)} a\n b\n c\n`;
  render(show([file(0, 6, { patch })]));
  const wide = (width: number) => {
    layout.dimensions.width = width;
    layout.notify();
    layout.notify();
  };
  enter();
  for (let step = 0; step < 7; step += 1) key(focused(), 'ArrowDown');
  expect(label()).toBe('Line 5: b');
  wide(1000);
  expect(label()).toBe('Line 5: b');
  wide(700);
  expect(label()).toBe('Line 5: b');
  // A removed line shares its row with an added one in two columns, and is still the one kept.
  key(focused(), 'Home');
  key(focused(), 'ArrowDown');
  const removed = label();
  wide(1000);
  expect(label()).toContain('old line 2: old');
  wide(700);
  expect(label()).toBe(removed);
});

it('34: shows a file row\'s focus on its header, which covers the row', () => {
  laid();
  const css = readFileSync(resolve(import.meta.dirname, '../../../src/renderers/view/diff.css'), 'utf8')
    .replace(/\/\*[\s\S]*?\*\//g, '');
  // jsdom has no :focus-visible of its own, so an attribute stands for it.
  const outlined = (element: Element) => [...css.matchAll(/([^{}]+)\{([^}]*)\}/g)]
    .filter(([, , body]) => /outline:\s*2px solid var\(--lavender\)/.test(body!))
    .some(([, selectors]) => selectors!.split(',').some((selector) => (
      element.matches(selector.trim().replace(':focus-visible', '[data-focused]')))));
  render(show([file(0), file(1)]));
  row(0).dataset.focused = '';
  const head = (index: number) => row(index).querySelector('h3')!;
  expect([outlined(head(0)), outlined(head(1))]).toEqual([true, false]);
  fireEvent.click(header(0));
  expect(header(0).getAttribute('aria-expanded')).toBe('false');
  expect(outlined(head(0))).toBe(true);
  // One outline, not two: the row's own is taken off.
  expect(css).toMatch(/\.combine-view__list-item\[data-file\]:focus-visible \{\s*outline-color: transparent;/);
});
