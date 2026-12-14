import { fireEvent, render, screen } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';
import { recordCollection } from '../../../src/renderers/view/LoadMore';
import { View } from '../../../src/renderers/view/View';

const text = { node: 'text', value: '/title' };
const list = (extra: object = {}) => ({ node: 'list', item: text, ...extra });
const table = (extra: object = {}) => ({ node: 'table', columns: [{ label: 'T', cell: text }], ...extra });
const records = [{ title: 'one' }];

function draw(view: unknown, paging?: { state: 'more' | 'loading'; onLoadMore(): void }, rows: unknown[] = records) {
  return render(<View view={view} records={rows} nowMs={0} zone={0} paging={paging} />);
}

describe('recordCollection', () => {
  it.each([
    ['a root list', list(), { node: 'list', paging: 'button' }],
    ['a root table', table(), { node: 'table', paging: 'button' }],
    ['an infinite list', list({ paging: 'infinite' }), { node: 'list', paging: 'infinite' }],
    ['a list in a stack and a section', { node: 'stack', children: [{ node: 'section', title: 's', children: [list()] }] }, { node: 'list', paging: 'button' }],
    ['the first of two collections', { node: 'row', children: [table(), list()] }, { node: 'table', paging: 'button' }],
    ['one after a list with items', { node: 'stack', children: [list({ items: '/rows' }), table()] }, { node: 'table', paging: 'button' }],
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
