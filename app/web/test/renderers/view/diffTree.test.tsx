import type { DecimalU64 } from '../../../src/model/ids';
import { DiffCommentsContext } from '../../../src/renderers/view/diffComments';
import type { DiffAnchor, DiffCard } from '../../../src/renderers/view/diffComments';
import { act, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import type { DiffView } from '../../../src/model/panelView';
import { forgetPanelView } from '../../../src/panels/panelViewMemory';
import { DiffTree } from '../../../src/renderers/view/DiffTree';
import type { HostId } from '../../../src/model/ids';
import { absent, reviewed, REVIEWED, thread, unplaced } from '../../support/reviewThreads';
import {
  DIFF, file, type FileRecord, files, foldButton, header, HEIGHT, isOpen, type Layout, layOut, lineAt, offsetOf, patch, placeOf,
  read, remembered, row, scroll, settle, show, toTop, viewport,
} from '../../support/diffPanel';

let layout: Layout;
afterEach(() => {
  forgetPanelView('host' as HostId, '/work', 'panel');
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

const tree = () => screen.queryByRole('tree', { name: 'Changed files' });
const button = () => screen.queryByRole('button', { name: 'Changed files' });
const nodes = () => screen.getAllByRole('treeitem');
const names = () => nodes().map((node) => node.querySelector('.combine-view__diff-tree-name')!.textContent);
/** The row, scrolled to where it is drawn: a long tree draws only what is near its view. */
function node(name: string): HTMLElement {
  for (let top = 0; !names().includes(name) && top <= 4_000; top += HEIGHT) scrollTree(top);
  return nodes()[names().indexOf(name)]!;
}
function scrollTree(top: number) {
  tree()!.scrollTop = top;
  fireEvent.scroll(tree()!);
}
const current = () => nodes().filter((each) => each.getAttribute('aria-current') === 'true')
  .map((each) => each.querySelector('.combine-view__diff-tree-name')!.textContent);
const control = (name: string) => node(name).querySelector<HTMLButtonElement>('button')!;
const viewed = (name: string) => control(name).getAttribute('aria-pressed') === 'true';
const width = () => layout.dimensions.width;

/** A list in a panel `box` wide. */
function draw(records: readonly unknown[], box = 1_200, view?: unknown) {
  vi.restoreAllMocks();
  layout = layOut({ box });
  const drawn = render(show(records, view));
  settle(layout);
  return (next: readonly unknown[]) => {
    drawn.rerender(show(next, view));
    settle(layout);
  };
}

/** The same with a panel's memory, that already holds `diff`. */
function drawKept(records: readonly FileRecord[], box: number, diff?: DiffView) {
  vi.restoreAllMocks();
  layout = layOut({ box });
  const stored = diff === undefined ? null : { version: 1, kind: 'kind', sites: { '': { diff } } };
  const panel = remembered(records, stored);
  const drawn = panel.draw();
  settle(layout);
  return { ...panel, ...drawn };
}

function resize(box: number) {
  layout.dimensions.box = box;
  settle(layout);
}

function click(element: Element) {
  fireEvent.click(element);
  settle(layout);
}

function key(name: string) {
  fireEvent.keyDown(document.activeElement!, { key: name });
  settle(layout);
}

it('24: draws the diff and no tree until the panel has a width', () => {
  draw(files(3), 0);
  expect([tree(), button()]).toEqual([null, null]);
  expect(header(0)).not.toBeNull();
  const scroller = viewport();
  resize(1_200);
  expect(names()).toEqual(['src', 'file-0.ts', 'file-1.ts', 'file-2.ts']);
  // The list is the same element, or it would lose its measurements.
  expect(viewport()).toBe(scroller);
});

it('24: keeps the same scroller when a list with no rows gets its files', () => {
  const fill = draw([]);
  const scroller = viewport();
  fill(files(2));
  expect(tree()).not.toBeNull();
  expect(viewport()).toBe(scroller);
});

it('25: opens by itself only where two columns still fit beside it', () => {
  draw(files(3), 1_149);
  expect(tree()).not.toBeNull();
  expect(button()!.getAttribute('aria-pressed')).toBe('true');
  expect(width()).toBeGreaterThanOrEqual(896);
  expect(row(0).querySelector<HTMLElement>('.combine-view__diff')!.dataset.layout).toBe('two');
  resize(1_148);
  expect(tree()).toBeNull();
  expect(button()!.getAttribute('aria-pressed')).toBe('false');
});

it('26: shows or hides it as last chosen, whatever the width has by default', () => {
  const narrow = drawKept(files(3), 720, { tree: 'shown' });
  expect(tree()).not.toBeNull();
  narrow.unmount();
  forgetPanelView('host' as HostId, '/work', 'panel');
  drawKept(files(3), 1_149, { tree: 'hidden' });
  expect(tree()).toBeNull();
  click(button()!);
  expect(tree()).not.toBeNull();
  expect(document.activeElement).toBe(button());
});

it('27: has neither the tree nor its button under 720px', () => {
  for (const choice of ['shown', 'hidden'] as const) {
    const drawn = drawKept(files(3), 719, { tree: choice });
    expect([tree(), button()]).toEqual([null, null]);
    drawn.unmount();
    forgetPanelView('host' as HostId, '/work', 'panel');
  }
});

it('28: goes under 720px, handing its focus to the file\'s row, and comes back without taking it', () => {
  const panel = drawKept(files(4), 900);
  click(button()!);
  click(node('file-2.ts'));
  expect(document.activeElement).toBe(node('file-2.ts'));
  resize(700);
  expect([tree(), button()]).toEqual([null, null]);
  expect(document.activeElement).toBe(row(2));
  expect(panel.site().read()!.diff).toEqual({ tree: 'shown' });
  resize(900);
  expect(tree()).not.toBeNull();
  expect(document.activeElement).toBe(row(2));
});

it('28: takes no focus when files come back to a list that emptied while the tree had it', () => {
  const next = draw(files(4));
  act(() => node('file-2.ts').focus());
  next([]);
  expect(tree()).toBeNull();
  const field = document.body.appendChild(document.createElement('input'));
  act(() => field.focus());
  next(files(4));
  expect(tree()).not.toBeNull();
  expect(document.activeElement).toBe(field);
  field.remove();
});

it('30: shows the file chosen with its header at the top, opened if it was folded, and still viewed', () => {
  draw(files(8));
  for (const index of [2, 3]) click(control(`file-${index}.ts`));
  click(foldButton(1));
  expect([1, 2, 3].map(isOpen)).toEqual([false, false, false]);
  for (const index of [5, 1, 3]) {
    click(node(`file-${index}.ts`));
    expect(offsetOf(header(index)), `file ${index}`).toBe(0);
    expect(isOpen(index)).toBe(true);
    expect(current()).toEqual([`file-${index}.ts`]);
    expect(row(index).tabIndex).toBe(0);
  }
  expect([2, 3].map((index) => viewed(`file-${index}.ts`))).toEqual([true, true]);
});

it('31: holds a file far off at the top while the heights around it are measured', () => {
  // Wrapped, every file is taller than its estimate. The estimates of the last two don't fill the
  // panel, so file 38 can't reach the top until they are measured.
  draw(files(40, 8));
  click(screen.getByRole('button', { name: 'Wrap long lines' }));
  for (const index of [30, 5, 38]) {
    click(node(`file-${index}.ts`));
    expect(offsetOf(header(index))).toBe(0);
    expect(viewport().scrollTop).toBe(placeOf(index));
    expect(current()).toEqual([`file-${index}.ts`]);
  }
});

it('34: marks a short last file while it is held, then the one at the top once the user scrolls', () => {
  const panel = drawKept([...files(4), file(4, 5)], 1_200);
  click(node('file-4.ts'));
  expect(offsetOf(header(4))).toBeGreaterThan(0);
  expect(current()).toEqual(['file-4.ts']);
  expect(panel.site().read()!.place).toMatchObject({ key: 'src/file-4.ts', offset: 0 });
  scroll(viewport().scrollTop - 20);
  settle(layout);
  expect(current()).toEqual(['file-3.ts']);
});

it('34: marks and stores a short last file chosen again after wrap ended its hold', () => {
  const panel = drawKept([...files(4), file(4, 5)], 1_200);
  click(node('file-4.ts'));
  for (let toggle = 0; toggle < 2; toggle += 1) click(screen.getByRole('button', { name: 'Wrap long lines' }));
  expect(viewport().scrollTop).toBe(placeOf(4) + 28 + 5 * 18 - HEIGHT);
  expect(row(4).tabIndex).toBe(0);
  expect(current()).toEqual(['file-3.ts']);
  click(node('file-4.ts'));
  expect(current()).toEqual(['file-4.ts']);
  expect(panel.site().read()!.place).toMatchObject({ key: 'src/file-4.ts', offset: 0 });
});

it('34: ends the hold with a click on the file\'s own row, which draws nothing else', () => {
  draw([...files(4), file(4, 5)]);
  click(node('file-4.ts'));
  click(row(4));
  expect(current()).toEqual(['file-3.ts']);
});

it('35: changes no row while one file is scrolled, and follows into the next, in view', async () => {
  draw(files(80, 60));
  click(node('file-29.ts'));
  const changes: MutationRecord[] = [];
  const watch = new MutationObserver((records) => changes.push(...records));
  watch.observe(tree()!, { attributes: true, childList: true, subtree: true, characterData: true });
  for (let step = 0; step < 5; step += 1) scroll(viewport().scrollTop + 100);
  settle(layout);
  await act(async () => { await Promise.resolve(); });
  expect(changes).toEqual([]);
  const before = tree()!.scrollTop;
  scroll(placeOf(30));
  settle(layout);
  expect(current()).toEqual(['file-30.ts']);
  // The folder's row and thirty files come before it: it is the last row in view.
  expect(tree()!.scrollTop).toBe(32 * 24 - HEIGHT);
  expect(tree()!.scrollTop).toBe(before + 24);
  watch.disconnect();
});

it('36: leaves the diff alone as the tree is scrolled, and the focus as the diff is', () => {
  draw(files(80, 60));
  const at = read(layout, 2, 30);
  const top = viewport().scrollTop;
  tree()!.scrollTop = 300;
  fireEvent.scroll(tree()!);
  settle(layout);
  expect([viewport().scrollTop, offsetOf(lineAt(2, 30))]).toEqual([top, at]);
  expect(tree()!.scrollTop).toBe(300);
  act(() => node('file-2.ts').focus());
  scroll(placeOf(4));
  settle(layout);
  expect(current()).toEqual(['file-4.ts']);
  expect(document.activeElement).toBe(node('file-2.ts'));
});

const NESTED = ['a.md', 'src/lib/one.ts', 'src/lib/two.ts', 'src/main.ts']
  .map((path, i) => ({ path, status: 'Modified', additions: i + 10, deletions: 3, patch: patch(100, `a1a1a1${i}..b1b1b1b`) }));

it('36: shows the file being read once a hidden tree is seen again', () => {
  layout = layOut();
  const list = files(100, 4);
  const props = {
    files: list.map((each) => ({ node: 'diff' as const, ...each })), viewed: new Set<string>(), collapsed: new Set<string>(),
    held: { current: false }, onCollapse: vi.fn(), onShow: vi.fn(), onView: vi.fn(),
  };
  const drawn = render(<DiffTree {...props} cards={new Map()} current={0} />);
  settle(layout);
  layout.dimensions.height = 0;
  settle(layout);
  drawn.rerender(<DiffTree {...props} cards={new Map()} current={80} />);
  expect(tree()!.scrollTop).toBe(0);
  layout.dimensions.height = HEIGHT;
  settle(layout);
  // Its folder is the first row.
  expect(tree()!.scrollTop).toBe(82 * 24 - HEIGHT);
  expect(current()).toEqual(['file-80.ts']);
  // Once: it doesn't pull the tree back later.
  scrollTree(0);
  settle(layout);
  expect(tree()!.scrollTop).toBe(0);
});

it('37: marks a collapsed folder that holds the file being read, and leaves it collapsed', () => {
  draw(NESTED);
  click(node('lib'));
  expect(names()).toEqual(['a.md', 'src', 'lib', 'main.ts']);
  scroll(placeOf(1));
  settle(layout);
  expect(current()).toEqual(['lib']);
  scroll(placeOf(2));
  settle(layout);
  expect(current()).toEqual(['lib']);
  expect(node('lib').getAttribute('aria-expanded')).toBe('false');
  // Hidden and shown again, it is still collapsed.
  click(button()!);
  click(button()!);
  expect(names()).toEqual(['a.md', 'src', 'lib', 'main.ts']);
  // A dot while it hides a file not viewed.
  const dot = () => node('lib').querySelector('[data-unviewed]');
  expect(dot()).not.toBeNull();
  for (const index of [1, 2]) {
    toTop(layout, index);
    click(header(index).querySelector('button[aria-pressed]')!);
  }
  expect(dot()).toBeNull();
});

it('38: keeps the line being read as the tree opens and closes, across the change of columns', () => {
  draw(files(6), 1_000);
  const layoutOf = () => row(1).querySelector<HTMLElement>('.combine-view__diff')!.dataset.layout;
  const at = read(layout, 1, 62);
  expect(layoutOf()).toBe('two');
  for (const columns of ['one', 'two']) {
    click(button()!);
    expect(layoutOf()).toBe(columns);
    expect(offsetOf(lineAt(1, 62))).toBe(at);
  }
});

it('39: folds a file marked in the tree, mounted or not, and the line being read stays', () => {
  draw(files(60));
  const at = read(layout, 4, 50);
  for (const index of [3, 5, 40]) {
    expect(row(index) === null).toBe(index === 40);
    expect(viewed(`file-${index}.ts`)).toBe(false);
    click(control(`file-${index}.ts`));
    expect(viewed(`file-${index}.ts`)).toBe(true);
    expect(offsetOf(lineAt(4, 50)), `file ${index}`).toBe(at);
  }
  expect(current()).toEqual(['file-4.ts']);
  expect([3, 5].map(isOpen)).toEqual([false, false]);
  for (let pass = 0; pass < 6 && row(40) === null; pass += 1) {
    scroll(viewport().scrollTop + 34 * 2_000);
    settle(layout);
  }
  expect(isOpen(40)).toBe(false);
});

it('40: folds the file being read, marked in the tree, with its header at the top', () => {
  draw(files(6));
  read(layout, 2, 50);
  click(control('file-2.ts'));
  expect(isOpen(2)).toBe(false);
  expect(offsetOf(header(2))).toBe(0);
  expect(current()).toEqual(['file-2.ts']);
  expect(document.activeElement).toBe(node('file-2.ts'));
});

it('41: moves, opens, closes, shows and marks by its keys, with one tab stop', () => {
  draw(NESTED);
  const stop = () => nodes().filter((each) => each.tabIndex === 0);
  const at = () => document.activeElement!.querySelector('.combine-view__diff-tree-name')?.textContent;
  expect(stop()).toEqual([node('a.md')]);
  expect(node('one.ts').getAttribute('aria-label')).toBe('one.ts, modified, 11 added, 3 removed');
  expect(node('one.ts').title).toBe('src/lib/one.ts\nModified');
  expect(['aria-level', 'aria-posinset', 'aria-setsize'].map((name) => node('one.ts').getAttribute(name))).toEqual(['3', '1', '2']);
  act(() => node('a.md').focus());
  const steps: [string, string][] = [
    ['ArrowUp', 'a.md'], ['ArrowDown', 'src'], ['ArrowRight', 'lib'], ['ArrowRight', 'one.ts'], ['ArrowRight', 'one.ts'],
    ['End', 'main.ts'], ['ArrowDown', 'main.ts'], ['Home', 'a.md'], ['ArrowLeft', 'a.md'], ['End', 'main.ts'], ['ArrowUp', 'two.ts'],
    ['ArrowLeft', 'lib'],
  ];
  for (const [name, then] of steps) {
    key(name);
    expect(at(), name).toBe(then);
    expect(stop()).toEqual([document.activeElement]);
  }
  const open = () => node('lib').getAttribute('aria-expanded');
  for (const [name, then] of [
    ['ArrowLeft', 'false'], ['ArrowRight', 'true'], ['Enter', 'false'], [' ', 'true'], ['v', 'true'],
  ] as const) {
    key(name);
    expect([at(), open()], name).toEqual(['lib', then]);
  }
  for (const [name, index, file] of [['Enter', 2, 'two.ts'], [' ', 1, 'one.ts']] as const) {
    act(() => node(file).focus());
    key(name);
    expect(offsetOf(header(index)), file).toBe(0);
    expect(at()).toBe(file);
  }
  key('v');
  expect(viewed('one.ts')).toBe(true);
  expect(node('one.ts').getAttribute('aria-label')).toBe('one.ts, modified, 11 added, 3 removed, viewed');
  key('v');
  expect(viewed('one.ts')).toBe(false);
  // Left again, Tab comes back to the file being read.
  act(() => node('a.md').focus());
  act(() => node('a.md').blur());
  expect(stop()).toEqual([node('one.ts')]);
  expect(current()).toEqual(['one.ts']);
});

it('41: keeps the keys it uses to itself, and leaves the rest', () => {
  draw(NESTED);
  const outside = vi.fn();
  const { body } = document;
  body.addEventListener('keydown', outside);
  act(() => node('a.md').focus());
  for (const name of ['ArrowDown', 'v', 'Enter', 'ArrowRight']) key(name);
  expect(outside).not.toHaveBeenCalled();
  key('Escape');
  fireEvent.keyDown(document.activeElement!, { key: 'v', metaKey: true });
  expect(outside).toHaveBeenCalledTimes(2);
  body.removeEventListener('keydown', outside);
});

it('41: draws the rows near the view, and moves by key to one far off', () => {
  draw(files(1_000, 4));
  expect(nodes().length).toBeLessThan(80);
  act(() => node('src').focus());
  key('End');
  expect(document.activeElement!.getAttribute('aria-label')).toBe('file-999.ts');
  expect(tree()!.scrollTop).toBe(1_001 * 24 - HEIGHT);
  // Still focused, and still drawn, once it is scrolled out of view.
  scrollTree(0);
  settle(layout);
  expect(document.activeElement!.getAttribute('aria-label')).toBe('file-999.ts');
  key('Home');
  expect(document.activeElement).toBe(node('src'));
  expect(tree()!.scrollTop).toBe(0);
});

it('41: keeps a focused row drawn while another window is in front', () => {
  draw(files(1_000, 4));
  act(() => node('src').focus());
  // The window loses the focus: the row gets a blur and is still the document's active element.
  fireEvent.blur(node('src'));
  for (const top of [6_000, 12_000]) {
    scrollTree(top);
    settle(layout);
  }
  expect(document.activeElement!.getAttribute('aria-label')).toBe('src');
});

it('42: shows no counts for a file with no changed line', () => {
  draw([{ ...file(0), additions: 0, deletions: 0 }, { ...file(1), additions: 2, deletions: 0 }]);
  const counts = (name: string) => node(name).querySelector('.combine-view__diff-tree-counts')?.textContent;
  expect([counts('file-0.ts'), counts('file-1.ts')]).toEqual([undefined, '+2−0']);
  expect(node('file-0.ts').getAttribute('aria-label')).toBe('file-0.ts');
});

it("42: says where a renamed file came from, and nothing for a file that didn't move", () => {
  layout = layOut({ box: 1_200 });
  render(show([{ ...file(0), old_path: 'lib/old.ts' }, { ...file(1), old_path: 'src/file-1.ts' }],
    { node: 'list', item: { ...DIFF, old_path: '/old_path' } }));
  settle(layout);
  const label = (name: string) => node(name).getAttribute('aria-label');
  expect([label('file-0.ts'), label('file-1.ts')]).toEqual(['file-0.ts, from lib/old.ts', 'file-1.ts']);
});

it('42: has no button for one file, and adds the files of later pages', () => {
  const refresh = draw(files(1));
  expect([tree(), button()]).toEqual([null, null]);
  refresh(files(2));
  expect(names()).toEqual(['src', 'file-0.ts', 'file-1.ts']);
  refresh([...files(2), { path: 'z.md', patch: patch(4) }]);
  expect(names()).toEqual(['src', 'file-0.ts', 'file-1.ts', 'z.md']);
});

it('45 and 46: counts a file’s comments of this diff that aren’t finished, and marks a wait for an answer', () => {
  layout = layOut({ box: 1_200 });
  const on = (path: string, subject: DiffAnchor['subject'] = null): DiffAnchor => ({
    type: 'diff', path, side: 'new', section: 0, start: 2, end: 2, blob: 'b1b1b1b', lines: [], subject, lost: false,
  });
  const card = (id: number, anchor: DiffAnchor, over: Partial<DiffCard> = {}): DiffCard => ({
    id: String(id) as DecimalU64, anchor, text: '', label: '', said: null, note: null, buttons: [], finished: false, waiting: false, ...over,
  });
  const cards = [
    card(1, on('src/file-0.ts')), card(2, on('src/file-0.ts')), card(3, on('src/file-0.ts'), { finished: true }),
    card(4, on('src/file-0.ts', { id: 'other', label: 'other' })), card(5, on('src/file-2.ts')),
  ];
  const tree = (shown: readonly DiffCard[]) => (
    <DiffCommentsContext.Provider value={{ subject: null, picked: null, pick: undefined, cards: shown }}>{show(files(3))}</DiffCommentsContext.Provider>
  );
  const drawn = render(tree(cards));
  settle(layout);
  const counts = () => ['file-0.ts', 'file-1.ts', 'file-2.ts'].map((name) =>
    node(name).querySelector('.combine-view__diff-commented')?.textContent);
  expect(counts()).toEqual(['2', undefined, '1']);
  expect(node('file-0.ts').getAttribute('aria-label')).toBe('file-0.ts, 2 comments');
  drawn.rerender(tree(cards.map((each) => (each.id === '5' ? { ...each, waiting: true } : each))));
  settle(layout);
  expect(counts()).toEqual(['2', undefined, '1?']);
  expect(node('file-2.ts').querySelector<HTMLElement>('.combine-view__diff-commented')!.dataset.waiting).toBe('true');
  expect(node('file-2.ts').getAttribute('aria-label')).toBe('file-2.ts, 1 comment, waiting for your answer');
});

it('33 and 34: counts a file’s open review threads and the user’s comments apart, folded and hidden too', () => {
  layout = layOut({ box: 1_200 });
  const records = [
    reviewed(file(0, 30), [thread('a', 3), thread('b', 4), unplaced('c', { outdated: true }), thread('d', 5, { resolved: true })]),
    file(1), reviewed(file(2, 30), [thread('e', 3, { resolved: true })]),
  ];
  const card: DiffCard = {
    id: '1' as DecimalU64, text: '', label: '', said: null, note: null, buttons: [], finished: false, waiting: false,
    anchor: { type: 'diff', path: 'src/file-0.ts', side: 'new', section: 0, start: 2, end: 2, blob: 'b1b1b1b', lines: [], subject: null, lost: false },
  };
  render(<DiffCommentsContext.Provider value={{ subject: null, picked: null, pick: undefined, cards: [card] }}>{show(records, REVIEWED)}</DiffCommentsContext.Provider>);
  settle(layout);
  const says = () => ['file-0.ts', 'file-1.ts', 'file-2.ts'].map((name) => [
    node(name).querySelector('.combine-view__diff-reviewed')?.textContent, node(name).querySelector('.combine-view__diff-commented')?.textContent]);
  const counted = [['3', '1'], [undefined, undefined], [undefined, undefined]];
  expect(says()).toEqual(counted);
  expect(node('file-0.ts').getAttribute('aria-label')).toBe('file-0.ts, 3 open review threads, 1 comment');
  click(foldButton(0));
  expect(says()).toEqual(counted);
  click(screen.getByRole('button', { name: /^Reviews/ }));
  expect(says()).toEqual(counted);
  click(foldButton(0));
  expect(says()).toEqual(counted);
  expect(document.querySelectorAll('[data-thread]')).toHaveLength(0);
});

it('an empty file that was added is in the diff, though a thread is on it', () => {
  draw([file(0, 5), { ...absent('src/empty.ts', [thread('a', 3)]), status: 'Added' }, file(1, 5)], 1_200, REVIEWED);
  expect(node('empty.ts').querySelector('button')).not.toBeNull();
  expect(node('empty.ts').title).not.toContain('Not in the diff any more');
});

it('35: a file that is there only for its threads isn’t viewed, and its folder is without it', () => {
  draw([file(0, 5), absent('src/gone.ts', [thread('a', 3)]), absent('lost/b.ts', [thread('b', 3, { resolved: true })]),
    absent('lost/c.ts', [thread('c', 3)]), file(1, 5)], 1_200, REVIEWED);
  const gone = node('gone.ts');
  expect(gone.querySelector('button')).toBeNull();
  expect(gone.querySelector('.combine-view__diff-type, .combine-view__diff-tree-counts')).toBeNull();
  expect(gone.getAttribute('aria-label')).toBe('gone.ts, not in the diff any more, 1 open review thread');
  expect(gone.title).toBe('src/gone.ts\nNot in the diff any more');
  gone.focus();
  key('v');
  expect(node('gone.ts').getAttribute('aria-label')).not.toContain('viewed');
  click(control('file-0.ts'));
  click(control('file-1.ts'));
  // Collapsed, a folder shows a dot while a file in it isn't viewed.
  for (const name of ['src', 'lost']) {
    click(node(name));
    expect(node(name).querySelector('[data-unviewed]')).toBeNull();
  }
});
