/** A custom record can list one path twice (#472): each of its files is a file of its own. */
import { act, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { DecimalU64, HostId } from '../../../src/model/ids';
import { parsePanelView, serializePanelView } from '../../../src/model/panelView';
import { forgetPanelView } from '../../../src/panels/panelViewMemory';
import { DiffCommentsContext } from '../../../src/renderers/view/diffComments';
import type { DiffAnchor, DiffCard, DiffComments } from '../../../src/renderers/view/diffComments';
import type { BoundDiff } from '../../../src/renderers/view/binder';
import { writeUnstoredMarks } from '../../../src/renderers/view/diffList';
import { focusPicked } from '../../../src/renderers/view/diffPick';
import {
  DIFF, file, files, foldButton, header, isOpen, layOut, lineAt, offsetOf, patch, read, remembered, row, settle, show, viewport,
} from '../../support/diffPanel';
import { ThreadStore } from '../../../src/shell/usePanelThreads';
import type { FileRecord, Layout } from '../../support/diffPanel';

let layout: Layout;
beforeEach(() => { layout = layOut(); });
afterEach(() => {
  forgetPanelView('host' as HostId, '/work', 'panel');
  writeUnstoredMarks(new Set());
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

const PATH = 'src/file-0.ts';
const SECOND = `${PATH}\u00002`;
const again = (id = 'c1c1c1c..d1d1d1d', lines = 100): FileRecord => ({ path: PATH, patch: patch(lines, id) });
/** Two files with one path and another one between them. */
const twice = () => [file(0), file(1), again()];
const opens = (count = 3) => Array.from({ length: count }, (_, index) => isOpen(index));
const click = (element: Element) => {
  fireEvent.click(element);
  settle(layout);
};
const viewed = (index: number) => header(index).querySelector<HTMLButtonElement>('button[aria-pressed]')!;

describe('folds', () => {
  it('are each file’s own, by click, key and Viewed', () => {
    render(show(twice()));
    settle(layout);
    click(foldButton(2));
    expect(opens()).toEqual([true, true, false]);
    click(foldButton(0));
    click(foldButton(2));
    expect(opens()).toEqual([false, true, true]);
    fireEvent.keyDown(row(2), { key: 'ArrowLeft' });
    settle(layout);
    fireEvent.keyDown(row(0), { key: 'ArrowRight' });
    settle(layout);
    expect(opens()).toEqual([true, true, false]);
    click(foldButton(2));
    click(viewed(2));
    expect(opens()).toEqual([true, true, false]);
    expect([0, 2].map((index) => viewed(index).getAttribute('aria-pressed'))).toEqual(['false', 'true']);
    click(foldButton(2));
    expect(opens()).toEqual([true, true, true]);
  });

  it('are stored and read back, for the first file under its path as before', () => {
    const panel = remembered(twice());
    const drawn = panel.draw();
    settle(layout);
    click(foldButton(2));
    expect(panel.site().read()!.diff).toEqual({ folds: [[SECOND, 0]] });
    // Through the store's JSON.
    const entry = JSON.parse(JSON.stringify(serializePanelView('kind', new Map([['', { site: panel.site().read()!, table: null }]]))));
    expect(parsePanelView(entry)!.sites.get('')!.site.diff).toEqual({ folds: [[SECOND, 0]] });
    drawn.unmount();
    panel.draw();
    settle(layout);
    expect(opens()).toEqual([true, true, false]);
    click(foldButton(0));
    click(foldButton(2));
    expect(panel.site().read()!.diff).toEqual({ folds: [[PATH, 0]] });
  });

  it('that an older version stored are the first file’s', () => {
    const panel = remembered(twice(), { version: 1, kind: 'kind', sites: { '': { diff: { folds: [[PATH, 0]] } } } });
    panel.draw();
    settle(layout);
    expect(opens()).toEqual([false, true, true]);
  });
});

it('changes nothing where every path is there once', () => {
  render(show(files(3)));
  settle(layout);
  expect([0, 1, 2].map((index) => row(index).querySelector<HTMLElement>('.combine-view__diff')!.dataset.key))
    .toEqual(['src/file-0.ts', 'src/file-1.ts', 'src/file-2.ts']);
});

it('tells the files of one row apart too', () => {
  const view = { node: 'list', item: { node: 'stack', children: [DIFF, { ...DIFF, patch: '/other' }] } };
  render(show([{ ...file(0, 5), other: patch(5, 'c1c1c1c..d1d1d1d') }], view));
  settle(layout);
  const buttons = () => [...row(0).querySelectorAll('button[aria-expanded]')];
  click(buttons()[1]!);
  expect(buttons().map((each) => each.getAttribute('aria-expanded'))).toEqual(['true', 'false']);
});

it('keeps each file’s sideways offset', () => {
  const offsets = new WeakMap<Element, number>();
  vi.spyOn(Element.prototype, 'scrollLeft', 'get').mockImplementation(function (this: Element) { return offsets.get(this) ?? 0; });
  vi.spyOn(Element.prototype, 'scrollLeft', 'set').mockImplementation(function (this: Element, value: number) { offsets.set(this, value); });
  const wide = (id: string) => ({ path: PATH, patch: `index ${id} 100644\n@@ -1,3 +1,3 @@\n${` ${'x'.repeat(300)}\n`.repeat(3)}` });
  render(show([wide('1111111..2222222'), wide('3333333..4444444')]));
  settle(layout);
  const strip = (index: number) => row(index).querySelector<HTMLElement>('.combine-view__diff-scroll')!;
  strip(1).scrollLeft = 80;
  fireEvent.scroll(strip(1));
  // Without strips and with them again, each takes up what was kept.
  for (let turn = 0; turn < 2; turn += 1) click(screen.getByRole('button', { name: 'Wrap long lines' }));
  expect([0, 1].map((index) => strip(index).scrollLeft)).toEqual([0, 80]);
});

it('holds the line being read in its own file as another comes before both', () => {
  const drawn = render(show(twice()));
  settle(layout);
  const at = read(layout, 2, 40);
  drawn.rerender(show([file(9), ...twice()]));
  settle(layout);
  expect(offsetOf(lineAt(3, 40))).toBe(at);
});

describe('a comment', () => {
  const on = (over: Partial<DiffAnchor>, n = 3): DiffAnchor => ({
    type: 'diff', path: PATH, side: 'new', section: 0, start: n, end: n, blob: 'd1d1d1d',
    lines: [{ text: `line ${n}`, changed: false, cut: false }], subject: null, lost: false, ...over,
  });
  const card = (anchor: DiffAnchor): DiffCard => ({
    id: '1' as DecimalU64, anchor, text: 'Mine.', label: 'Not sent', said: null, note: null, buttons: [], finished: false, waiting: false,
  });
  let go: (anchor: DiffAnchor) => void;
  const mount = (records: readonly FileRecord[], anchor: DiffAnchor, picked = false) => {
    const comments: DiffComments = {
      subject: null, picked: picked ? { anchor, fixed: false } : null, pick: () => {}, cards: [card(anchor)],
      reach: (to) => {
        go = to;
        return () => {};
      },
    };
    render(<DiffCommentsContext.Provider value={comments}>{show(records)}</DiffCommentsContext.Provider>);
    settle(layout);
  };
  const cardAt = () => {
    const drawn = document.querySelector('[data-comment]')!;
    const under = drawn.closest('[data-cards]')?.previousElementSibling as HTMLElement | null | undefined;
    return [Number(drawn.closest('li')!.dataset.viewIndex), under?.dataset.newLine ?? drawn.textContent];
  };
  const marked = () => [...viewport().querySelectorAll<HTMLElement>('[data-picked]')]
    .map((each) => Number(each.closest('li')!.dataset.viewIndex));

  it('is in the file with its version, not in the first of that path', () => {
    mount([file(0, 30), again(undefined, 30)], on({}), true);
    expect(cardAt()).toEqual([1, '3']);
    expect(new Set(marked())).toEqual(new Set([1]));
    act(() => go(on({})));
    settle(layout);
    expect(document.querySelector('[data-comment]')!.closest('li')!.dataset.viewIndex).toBe('1');
    expect(row(1).tabIndex).toBe(0);
  });

  it('of another version is under its words where only one file has them', () => {
    const other = { path: PATH, patch: patch(30, 'c1c1c1c..d1d1d1d').replace(' line 3\n', ' only here\n') };
    mount([file(0, 30), other], on({ blob: 'eeeeeee', lines: [{ text: 'only here', changed: false, cut: false }] }), true);
    expect(cardAt()).toEqual([1, '3']);
    expect(new Set(marked())).toEqual(new Set([1]));
  });

  it('is outdated, and marks no line, where both files have its words', () => {
    mount([file(0, 30), again(undefined, 30)], on({ blob: 'eeeeeee' }), true);
    expect(cardAt()).toEqual([0, expect.stringContaining('Outdated')]);
    expect(marked()).toEqual([]);
  });

  it('gives the focus back to the line it was picked on', () => {
    mount([file(0, 30), again(undefined, 30)], on({}));
    act(() => { focusPicked(document, on({}), 'key'); });
    expect(document.activeElement).toBe(lineAt(1, 3));
    // The other file's version, whatever row is active.
    act(() => row(1).focus());
    act(() => { focusPicked(document, on({ side: 'old', blob: 'a1a1a1a' }), 'pointer'); });
    expect(document.activeElement).toBe(row(0));
  });

  it('sorts where its file is in the list of the thread’s comments', () => {
    const store = new ThreadStore(undefined);
    const space = { hostId: 'host' as HostId, path: '/work' };
    const nodes = twice().map((node) => ({ ...node }) as unknown as BoundDiff);
    store.report(space, 'panel', { files: nodes, subject: null, complete: true });
    const between = on({ path: 'src/file-1.ts', blob: 'b1b1b1b' });
    expect(store.rank(space, 'panel', on({}))).toBeGreaterThan(store.rank(space, 'panel', between));
    expect(store.rank(space, 'panel', on({ blob: 'b1b1b1b' }))).toBeLessThan(store.rank(space, 'panel', between));
  });

  it('gives it back to the active row of two with the same lines', () => {
    mount([file(0, 30), file(0, 30)], on({ blob: 'b1b1b1b' }));
    act(() => row(1).focus());
    act(() => { focusPicked(document, on({ blob: 'b1b1b1b' }), 'key'); });
    expect(document.activeElement).toBe(lineAt(1, 3));
  });
});

it('shows the file chosen in the tree, and unfolds that one', () => {
  vi.restoreAllMocks();
  layout = layOut({ box: 1_200 });
  render(show([file(0, 5), file(1, 5), again(undefined, 100)]));
  settle(layout);
  click(screen.getByRole('button', { name: 'Fold all files' }));
  const nodes = screen.getAllByRole('treeitem').filter((each) => each.getAttribute('aria-label')!.startsWith('file-0.ts'));
  expect(nodes).toHaveLength(2);
  click(nodes[1]!);
  expect(opens()).toEqual([false, false, true]);
});
