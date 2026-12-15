import { act, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { recordCollection } from '../../../src/renderers/view/LoadMore';
import type { ViewPaging } from '../../../src/renderers/view/LoadMore';
import { View } from '../../../src/renderers/view/View';
import { read, srcRoot } from '../../support/css';
import { installIntersectionObserver } from '../../support/fakeIntersectionObserver';
import { FakeResizeObserver } from '../../support/terminalDom';

const text = { node: 'text', value: '/title' };
const list = (extra: object = {}) => ({ node: 'list', item: text, ...extra });
const table = (extra: object = {}) => ({ node: 'table', columns: [{ label: 'T', cell: text }], ...extra });
const records = [{ title: 'one' }];

function draw(view: unknown, paging?: ViewPaging, rows: unknown[] = records) {
  return render(<View view={view} records={rows} nowMs={0} zone={0} paging={paging} />);
}

describe('recordCollection', () => {
  it.each([
    ['a root list', list(), { node: 'list', paging: 'button', path: '' }],
    ['a root table', table(), { node: 'table', paging: 'button', path: '' }],
    ['an infinite list', list({ paging: 'infinite' }), { node: 'list', paging: 'infinite', path: '' }],
    ['a list in a stack and a section', { node: 'stack', children: [{ node: 'section', title: 's', children: [list()] }] }, { node: 'list', paging: 'button', path: '/children/0/children/0' }],
    ['the first of two collections', { node: 'row', children: [table(), list()] }, { node: 'table', paging: 'button', path: '/children/0' }],
    ['one after a list with items', { node: 'stack', children: [list({ items: '/rows' }), table()] }, { node: 'table', paging: 'button', path: '/children/1' }],
  ])('finds %s', (_name, view, expected) => {
    expect(recordCollection(view)).toEqual(expected);
  });

  it.each([
    ['a list with items', list({ items: '/rows' })],
    ['text', text],
    ['null', null],
    ['a collection inside a list item', list({ items: '/rows', item: { node: 'stack', children: [table()] } })],
  ])('finds none in %s', (_name, view) => {
    expect(recordCollection(view)).toBeNull();
  });
});

describe('infinite page marker', () => {
  const infinite = { paging: 'infinite' } as const;
  const paging = () => ({ state: 'more', onLoadMore: vi.fn(), sentinel: { onAppear: vi.fn() } } as const);
  const marker = () => screen.queryByTestId('view-page-sentinel');

  afterEach(() => {
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  });

  it('marks only the first eligible authored root, not an earlier items list or another root', async () => {
    const io = installIntersectionObserver();
    const control = paging();
    draw({
      node: 'stack', children: [
        list({ ...infinite, items: '/rows', item: list({ ...infinite, items: '/children' }) }),
        { node: 'section', title: 'Root', children: [list(infinite), list(infinite)] },
      ],
    }, control, [{ title: 'first root row', rows: [{ children: [{ title: 'nested row' }] }] }]);
    await act(async () => {});
    const [, , firstRoot] = screen.getAllByTestId('view-list');
    const end = screen.getByTestId('view-page-sentinel');
    expect(end.parentElement).toBe(firstRoot);
    expect(end.previousElementSibling?.tagName).toBe('UL');
    expect(end.getAttribute('aria-hidden')).toBe('true');
    expect(end.hasAttribute('tabindex')).toBe(false);
    expect(end.tabIndex).toBe(-1);
    expect(io.isObserved(end)).toBe(true);
    expect(io.observers.find(({ targets }) => targets.has(end))?.root).toBeNull();
    expect(screen.getByRole('button', { name: 'Load more' })).toBeTruthy();
  });

  it.each([{ rows: [] }, { rows: records }])('keeps the marker after the grid for empty and zero-filtered tables ($rows)', async ({ rows }) => {
    const io = installIntersectionObserver();
    vi.stubGlobal('ResizeObserver', FakeResizeObserver);
    vi.spyOn(HTMLElement.prototype, 'clientWidth', 'get').mockReturnValue(640);
    vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockReturnValue(140);
    const control = paging();
    draw(table(infinite), control, rows);
    const end = await screen.findByTestId('view-page-sentinel');
    const grid = screen.getByRole('grid');
    expect(grid.parentElement?.classList.contains('records-scroller')).toBe(true);
    expect(grid.nextElementSibling).toBe(end);
    if (rows.length > 0) {
      fireEvent.input(screen.getByRole('searchbox', { name: 'Filter rows' }), { target: { value: 'no match' } });
      expect(screen.getByText('No matching rows')).toBeTruthy();
    }
    expect(grid.getAttribute('aria-rowcount')).toBe('1');
    expect(grid.nextElementSibling).toBe(end);
    io.sample(end, 1);
    await act(async () => io.frame());
    expect(control.sentinel.onAppear).toHaveBeenCalledTimes(1);
  });

  it('spans the visible slice at the bottom-right of a wide table in a narrow tile', async () => {
    installIntersectionObserver();
    vi.stubGlobal('ResizeObserver', FakeResizeObserver);
    vi.spyOn(HTMLElement.prototype, 'clientWidth', 'get').mockReturnValue(224);
    vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockReturnValue(140);
    const columns = Array.from({ length: 8 }, (_, i) => ({ label: `Column ${i}`, cell: text }));
    draw(table({ ...infinite, columns }), paging(), Array.from({ length: 60 }, (_, i) => ({ title: `Row ${i}` })));
    const end = await screen.findByTestId('view-page-sentinel');
    const grid = screen.getByRole('grid');
    const scroller = grid.parentElement!;
    expect([...scroller.children]).toEqual([grid, end]);

    const css = document.createElement('style');
    css.textContent = read(`${srcRoot}/renderers/view/view.css`) + read(`${srcRoot}/renderers/records/records.css`);
    document.head.append(css);
    try {
      const layout = getComputedStyle(scroller);
      expect(getComputedStyle(grid).minWidth).toBe('max-content');
      expect(getComputedStyle(end).blockSize).toBe('1px');
      expect(layout.overflow).toBe('auto');
      expect(layout.alignContent).toBe('start');

      // jsdom has no grid layout. Compute clipping from the rendered column minima (at 16px/rem)
      // and the marker's shared track with the grid, not from a positive fake observer sample.
      const template = grid.closest<HTMLElement>('.records-table')!.style.getPropertyValue('--records-template');
      const minima = [...template.matchAll(/minmax\((\d+)rem, 1fr\)/g)].map((match) => Number(match[1]) * 16);
      expect(minima).toHaveLength(columns.length);
      const gridWidth = Math.max(scroller.clientWidth, minima.reduce((sum, size) => sum + size, 0));
      const scrollRight = gridWidth - scroller.clientWidth;
      expect(scrollRight).toBeGreaterThan(scroller.clientWidth);
      const sharedTrack = layout.display === 'grid' && layout.gridTemplateColumns === 'minmax(max-content, 1fr)';
      const markerWidth = sharedTrack ? gridWidth : scroller.clientWidth;
      expect(Math.max(0, Math.min(markerWidth - scrollRight, scroller.clientWidth))).toBe(scroller.clientWidth);
    } finally {
      css.remove();
    }
  });

  it('keeps the button when authored empty replaces the first collection', async () => {
    const io = installIntersectionObserver();
    draw({ node: 'stack', children: [
      list({ ...infinite, empty: { node: 'empty', text: 'Nothing yet' } }), list(infinite),
    ] }, paging(), []);
    await act(async () => {});
    expect(screen.getByText('Nothing yet')).toBeTruthy();
    expect(screen.getAllByTestId('view-list')).toHaveLength(1);
    expect(screen.getByRole('button', { name: 'Load more' })).toBeTruthy();
    expect(marker()).toBeNull();
    expect(io.observers).toHaveLength(0);
  });

  it('uses only the button if the first collection is in button mode', () => {
    const io = installIntersectionObserver();
    draw({ node: 'row', children: [list(), list(infinite)] }, paging());
    expect(screen.getByRole('button', { name: 'Load more' })).toBeTruthy();
    expect(marker()).toBeNull();
    expect(io.observers).toHaveLength(0);
  });

  it('keeps Load more usable without intersection observer support', () => {
    vi.stubGlobal('IntersectionObserver', undefined);
    const control = paging();
    draw(list(infinite), control);
    expect(marker()).toBeNull();
    fireEvent.click(screen.getByRole('button', { name: 'Load more' }));
    expect(control.onLoadMore).toHaveBeenCalledTimes(1);
  });
});

describe('Load more', () => {
  it('calls onLoadMore when clicked', () => {
    const onLoadMore = vi.fn();
    draw(list(), { state: 'more', onLoadMore });
    fireEvent.click(screen.getByRole('button', { name: 'Load more' }));
    expect(onLoadMore).toHaveBeenCalledTimes(1);
  });

  it('shows for a root table and for infinite paging', () => {
    const a = draw(table(), { state: 'more', onLoadMore: vi.fn() });
    expect(screen.getByRole('button', { name: 'Load more' })).toBeTruthy();
    a.unmount();
    draw(list({ paging: 'infinite' }), { state: 'more', onLoadMore: vi.fn() });
    expect(screen.getByRole('button', { name: 'Load more' })).toBeTruthy();
  });

  it('shows even when the view binds to nothing', () => {
    draw(list(), { state: 'more', onLoadMore: vi.fn() }, []);
    expect(screen.getByRole('button', { name: 'Load more' })).toBeTruthy();
  });

  it('is absent without the paging prop and for a list with items', () => {
    const a = draw(list());
    expect(screen.queryByRole('button')).toBeNull();
    a.unmount();
    draw(list({ items: '/rows' }), { state: 'more', onLoadMore: vi.fn() }, [{ rows: [{ title: 'x' }] }]);
    expect(screen.queryByRole('button')).toBeNull();
  });

  it('says Loading while loading, keeps focus, and ignores clicks', () => {
    const onLoadMore = vi.fn();
    draw(list(), { state: 'loading', onLoadMore });
    const button = screen.getByRole('button', { name: 'Loading…' });
    expect(button.getAttribute('aria-disabled')).toBe('true');
    expect(button.getAttribute('aria-busy')).toBe('true');
    expect((button as HTMLButtonElement).disabled).toBe(false);
    button.focus();
    expect(document.activeElement).toBe(button);
    fireEvent.click(button);
    expect(onLoadMore).not.toHaveBeenCalled();
  });

  it('does not take the focus when it appears', () => {
    draw(list(), { state: 'more', onLoadMore: vi.fn() });
    expect(document.activeElement).toBe(document.body);
  });
});
