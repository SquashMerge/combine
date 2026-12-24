import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { useState } from 'react';
import { flushSync } from 'react-dom';
import { afterEach, expect, it, vi } from 'vitest';
import { createViewActionDispatcher } from '../../../src/panels/viewActionDispatcher';
import type { ViewActionContext } from '../../../src/panels/viewActionDispatcher';
import { loadRecordsTable, renderSource } from '../../../src/renderers/lazy';
import type { RecordsTableFactory } from '../../../src/renderers/lazy';
import type { Column, TableNode } from '../../../src/renderers/view/schema';
import { View } from '../../../src/renderers/view/View';
import { panelSites } from '../../support/siteAccess';
import { TableSession } from '../../../src/model/tableSession';
import { drawTable } from '../../../src/renderers/records/table';
import { geometry } from '../../support/viewGeometry';
import type { ViewGestureRequest, ViewInteraction } from '../../../src/renderers/view/viewInteraction';

vi.mock(import('../../../src/renderers/lazy'), { spy: true });

const UNSAFE = '<img src=x onerror=alert(1)>';
const sourceDir = resolve(import.meta.dirname, '../../../src/renderers');
const fixture = JSON.parse(readFileSync(
  resolve(import.meta.dirname, '../../fixtures/binder/table.json'), 'utf8',
)) as { view: TableNode; records: unknown[]; inputs: { now_ms: number; zone: number } };

afterEach(() => {
  vi.mocked(loadRecordsTable).mockReset();
  vi.mocked(renderSource).mockReset();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  document.head.querySelector('style[data-test-view-layout]')?.remove();
});

/** jsdom does not lay out the stylesheets; supply dimensions only for attached public hosts/scrollers. */
function viewport() {
  const size = { width: 640, height: 120, scroller: 84 };
  const observers = new Map<Element, () => void>();
  const disconnect = vi.fn();
  vi.stubGlobal('ResizeObserver', class {
    targets = new Set<Element>();
    constructor(private readonly notify: () => void) {}
    observe(target: Element) {
      this.targets.add(target);
      observers.set(target, this.notify);
    }
    unobserve(target: Element) {
      this.targets.delete(target);
      observers.delete(target);
    }
    disconnect() {
      disconnect();
      for (const target of this.targets) this.unobserve(target);
    }
  });
  vi.spyOn(HTMLElement.prototype, 'clientWidth', 'get').mockImplementation(function (this: HTMLElement) {
    return this.isConnected ? size.width : 0;
  });
  vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockImplementation(function (this: HTMLElement) {
    if (!this.isConnected) return 0;
    if (this.classList.contains('records-scroller')) return size.scroller;
    return this.classList.contains('combine-view__table') ? size.height : 0;
  });
  return {
    size, observers, disconnect,
    resize: (newSize: Partial<typeof size>) => {
      Object.assign(size, newSize);
      act(() => observers.forEach((notify) => notify()));
    },
    resizeScroller: (target: HTMLElement, height: number) => {
      size.scroller = height;
      act(() => observers.get(target)?.());
    },
  };
}

function table(columns: Column[]): TableNode {
  return { node: 'table', columns };
}

function text(label: string, value: string, settings?: Pick<Column, 'sort' | 'filter'>): Column {
  return { label, cell: { node: 'text', value }, ...settings };
}

function show(view: unknown, records: readonly unknown[], nowMs = 0, zone = 0) {
  return <View view={view} records={records} nowMs={nowMs} zone={zone} fallback={<p>Default renderer</p>} />;
}

function gestures(selection?: ViewInteraction['selection']) {
  return { enabled: () => true, send: vi.fn<(request: ViewGestureRequest) => void>(), selection };
}

function interactive(view: unknown, records: readonly unknown[], interaction: ViewInteraction) {
  return <View view={view} records={records} nowMs={0} zone={0} interaction={interaction} />;
}

const copy = (value: string) => [{ type: 'copy', value }];

const grid = () => screen.getByRole('grid');
const wrapper = () => screen.getByTestId('view-table').querySelector<HTMLElement>(':scope > .combine-records')!;
const rows = () => within(grid()).getAllByRole('row').slice(1);
const headers = () => within(grid()).getAllByRole('columnheader');
const rowLabels = () => rows().map((row) => row.querySelector('[role="gridcell"]')!.textContent);
const headerLabels = () => headers().map((header) => header.querySelector('.records-header-label')!.textContent);
const scroller = () => wrapper().querySelector<HTMLElement>('.records-scroller')!;
const search = () => screen.getByRole<HTMLInputElement>('searchbox', { name: 'Filter rows' });
const resize = (name: string) => screen.getByRole('separator', { name: `Resize ${name}` });
const columns = () => screen.getByRole('button', { name: 'Columns' });
const chooser = () => within(screen.getByRole('dialog', { name: 'Columns' }));
const press = (target: Element, key: string) => fireEvent.keyDown(target, { key });
const type = (target: HTMLElement, value: string) => fireEvent.input(target, { target: { value } });
const activeRow = () => within(grid()).getAllByTestId('view-table-row').find((row) => row.tabIndex === 0)!;
const scroll = (top: number) => {
  scroller().scrollTop = top;
  fireEvent.scroll(scroller());
};

function keyAt(target: HTMLElement, key: string, timeStamp: number, options?: KeyboardEventInit) {
  const event = new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...options });
  Object.defineProperty(event, 'timeStamp', { value: timeStamp });
  return fireEvent(target, event);
}

function showFilter(label: string) {
  const name = `Filter ${label}`;
  fireEvent.click(screen.queryByRole('button', { name }) ?? screen.getByRole('button', { name: `${name} (filtered)` }));
  return screen.getByRole('dialog', { name });
}

function rename(oldName: string, newName: string) {
  fireEvent.click(chooser().getByRole('button', { name: `Rename ${oldName}` }));
  const input = chooser().getByRole<HTMLInputElement>('textbox', { name: `Rename ${oldName}` });
  expect(input.value).toBe(oldName);
  type(input, newName);
  press(input, 'Enter');
}

function installTableStyles() {
  // Exercise the shipped rules, not an approximation of the scroll CSS in the harness.
  const styles = document.createElement('style');
  styles.dataset.testViewLayout = '';
  const styleEntries = [['view/View.tsx', 'view.css'], ['records/render.ts', 'records.css']] as const;
  styles.textContent = styleEntries.map(([entry, css]) => {
    expect(readFileSync(resolve(sourceDir, entry), 'utf8')).toContain(`import './${css}';`);
    return readFileSync(resolve(sourceDir, entry, '..', css), 'utf8');
  }).join('\n');
  document.head.append(styles);
  return styles.sheet!;
}

it('cold-loads the original records wrapper and styles and corrects the detached paint range', async () => {
  const { observers } = viewport();
  const styles = installTableStyles();
  const view = table([text('Item', '/item')]);
  const records = Array.from({ length: 120 }, (_, i) => ({ item: `item ${i}` }));
  expect(loadRecordsTable).not.toHaveBeenCalled();
  render(show(view, records));
  const host = screen.getByTestId('view-table');
  expect(within(host).getByRole('status').textContent).toBe('Loading table…');
  // A cold dynamic import of the records wrapper can take longer than the default 1 s under a
  // loaded full-suite run; the assertion is that it loads, not how fast.
  await within(host).findByRole('grid', {}, { timeout: 10_000 });
  expect(loadRecordsTable).toHaveBeenCalledTimes(1);
  expect([...observers.keys()]).toEqual([host]);
  expect(wrapper().firstElementChild?.className).toBe('records-table');
  expect(getComputedStyle(host).display).toBe('flex');
  expect(getComputedStyle(host).flexDirection).toBe('column');
  const hostRule = [...styles.cssRules].find((rule): rule is CSSStyleRule =>
    rule instanceof CSSStyleRule && rule.selectorText === '.combine-view__table',
  )!;
  expect(hostRule.style.getPropertyValue('block-size')).toBe('min(24rem, 50vh)');
  expect(hostRule.style.getPropertyValue('inline-size')).toBe('100%');
  expect(hostRule.style.getPropertyValue('min-block-size')).toBe('0px');
  expect(hostRule.style.getPropertyValue('min-inline-size')).toBe('0px');
  expect(getComputedStyle(wrapper()).height).toBe('100%');
  expect(getComputedStyle(scroller()).overflow).toBe('auto');
  expect(getComputedStyle(rows()[0]!).position).toBe('absolute');
  expect(getComputedStyle(rows()[0]!).height).toBe('28px');
  expect(rows()).toHaveLength(13);
  expect(rowLabels().at(-1)).toBe('item 12');
  expect(grid().getAttribute('aria-rowcount')).toBe('121');
  scroller().scrollTop = 45 * 28;
  fireEvent.scroll(scroller());
  expect(rowLabels()[0]).toBe('item 0'); // Active-row exception to the virtual range.
  expect(rowLabels()[1]).toBe('item 35');
  expect(rowLabels().at(-1)).toBe('item 57');
  fireEvent.click(rows()[11]!);
  press(document.activeElement!, 'ArrowDown');
  expect(document.activeElement?.textContent).toBe('item 46');
});

it('waits for positive geometry and all disclosures, then repaints without remounting or stealing focus', async () => {
  const box = viewport();
  box.size.width = 0;
  const view = { node: 'stack', children: [
    { node: 'section', title: 'Outer', children: [
      { node: 'section', title: 'Inner', children: [table([text('Item', '/item')])] },
    ] },
    table([text('Other', '/item')]),
  ] };
  const records = Array.from({ length: 60 }, (_, i) => ({ item: `item ${i}` }));
  const { container, rerender, unmount } = render(show(view, records));
  const [outer, inner] = [...container.querySelectorAll('details')] as [HTMLDetailsElement, HTMLDetailsElement];
  const toggle = (details: HTMLDetailsElement, open: boolean) => {
    details.open = open;
    fireEvent(details, new Event('toggle'));
  };
  toggle(outer, false);
  toggle(inner, false);
  await waitFor(() => expect(box.observers.size).toBe(2));
  expect(loadRecordsTable).toHaveBeenCalledTimes(1);
  expect(container.querySelector('.combine-records')).toBeNull();
  box.resize({ width: 640, height: 0 });
  expect(container.querySelector('.combine-records')).toBeNull();
  box.resize({ height: 120 });
  expect(container.querySelectorAll('.combine-records')).toHaveLength(1);
  toggle(outer, true);
  expect(inner.querySelector('.combine-records')).toBeNull();
  toggle(inner, true);
  const host = within(inner).getByTestId('view-table');
  const mounted = host.firstElementChild!;
  const localGrid = within(host).getByRole('grid');
  expect(within(localGrid).getAllByRole('row')).toHaveLength(14);
  const localScroller = mounted.querySelector<HTMLElement>('.records-scroller')!;
  localScroller.scrollTop = 32 * 28;
  fireEvent.scroll(localScroller);
  const outside = screen.getByText('Outer', { selector: 'summary' });
  outside.focus();
  toggle(outer, false);
  rerender(show(view, records.map(({ item }) => ({ item: `new ${item}` }))));
  expect(host.textContent).not.toContain('new item');
  box.resize({ scroller: 168 });
  expect(host.textContent).not.toContain('new item');
  toggle(outer, true);
  expect(host.firstElementChild).toBe(mounted);
  expect(within(localGrid).getAllByRole('row')).toHaveLength(28);
  expect(host.textContent).toContain('new item 47');
  expect(localScroller.scrollTop).toBe(32 * 28);
  expect(document.activeElement).toBe(outside);
  box.resize({ scroller: 84 });
  expect(within(localGrid).getAllByRole('row')).toHaveLength(25);
  expect(host.firstElementChild).toBe(mounted);
  expect(document.activeElement).toBe(outside);
  const retired = [...box.observers.values()];
  unmount();
  retired.forEach((notify) => notify());
  fireEvent(inner, new Event('toggle'));
  expect(box.disconnect).toHaveBeenCalledTimes(2);
  expect(box.observers.size).toBe(0);
  expect(host.childElementCount).toBe(0);
});

it('draws the rich table fixture through native controls and preserves equal rich DOM', async () => {
  viewport();
  const { rerender } = render(show(fixture.view, fixture.records, fixture.inputs.now_ms, fixture.inputs.zone));
  await screen.findByRole('grid');
  const before = rows()[0]!;
  const [ref, title, state, labels, updated] = within(before).getAllByRole('gridcell');
  expect(headerLabels()).toEqual(['Ref', 'Title', 'State', 'Labels', 'Updated']);
  expect(ref?.firstElementChild?.outerHTML).toBe('<span class="combine-view__link-label">ISS-1</span>');
  expect(title?.firstElementChild?.textContent).toBe('Fix it');
  expect(state?.firstElementChild?.className).toBe('combine-view__badge combine-view__success');
  expect(labels?.querySelector('.combine-view__chip')?.textContent).toBe('bug');
  expect(updated?.querySelector('time')?.textContent).toBe('1 h ago');
  expect(updated?.hasAttribute('title')).toBe(false);
  expect(rows()[1]?.querySelector('.combine-view__chips')?.childNodes).toHaveLength(0);
  expect(headers().map((h) => h.getAttribute('aria-sort'))).toEqual(['none', null, null, null, 'none']);
  expect(screen.getByRole('button', { name: 'Filter Ref' })).toBeTruthy();
  expect(screen.queryByRole('button', { name: 'Filter State' })).toBeNull();
  const samePieces = fixture.records.map((record) => ({ ...record as object, url: 'https://example.test/new' }));
  rerender(show(fixture.view, samePieces, fixture.inputs.now_ms, fixture.inputs.zone));
  expect(rows()[0]).toBe(before);
  expect(within(rows()[0]!).getAllByRole('gridcell')[0]).toBe(ref);
  expect(wrapper().querySelector('[href],[data-combine-open-url],[data-row-key],.records-row-link')).toBeNull();
  expect(vi.mocked(renderSource).mock.calls).toEqual([]);
});

it('dispatches the current URL and bound actions once without replacing the focused cell', async () => {
  viewport();
  const factory = await watchTableMount();
  const openUrl = vi.fn();
  const view = {
    node: 'table',
    on: { click: copy('/action'), context_menu: copy('wrong link menu'), double_click: copy('wrong link double') },
    columns: [{ label: 'Item', cell: { node: 'link', label: '/name', url: '/url' } }],
  };
  const first = { name: 'Issue', url: 'https://example.test/old', action: 'old-id' };
  const next = { ...first, url: 'https://example.test/new', action: 'new-id' };
  const dispatcher = createViewActionDispatcher(() => ({ records: [], openUrl }));
  const interaction = gestures();
  interaction.send.mockImplementation((request) => {
    if (request.kind === 'actions') dispatcher.dispatch(request.trigger, request.actions);
  });
  const { rerender } = render(interactive(view, [first], interaction));
  const link = await screen.findByRole('link', { name: 'Issue' });
  const row = rows()[0]!;
  const cell = within(row).getByRole('gridcell');
  expect(link.outerHTML).toBe('<span class="combine-view__link-label" role="link" tabindex="0">Issue</span>');
  link.focus();
  expect(fireEvent.click(link)).toBe(false);
  expect(press(link, 'Enter')).toBe(false);
  expect(fireEvent.doubleClick(link)).toBe(true);
  expect(fireEvent.contextMenu(link)).toBe(true);
  fireEvent.click(row);
  const urlActions = (url: string) => [{ type: 'open_url', url }];
  expect(interaction.send.mock.calls.flat()).toEqual([
    { kind: 'actions', trigger: { kind: 'click' }, actions: urlActions(first.url) },
    { kind: 'actions', trigger: { kind: 'key', key: 'Enter' }, actions: urlActions(first.url) },
    { kind: 'actions', trigger: { kind: 'click' }, actions: [{ type: 'copy', value: first.action }] },
  ]);
  expect(openUrl.mock.calls).toEqual([[first.url], [first.url]]);
  interaction.send.mockClear();
  link.focus();
  rerender(interactive(view, [next], interaction));
  expect(factory.mock.results[0]!.value.live.update).not.toHaveBeenCalled();
  expect(rows()[0]).toBe(row);
  expect(within(row).getByRole('gridcell')).toBe(cell);
  expect(screen.getByRole('link', { name: 'Issue' })).toBe(link);
  expect(document.activeElement).toBe(link);
  expect(interaction.send).not.toHaveBeenCalled();
  expect(fireEvent.click(link)).toBe(false);
  expect(press(link, 'Enter')).toBe(false);
  fireEvent.click(row);
  expect(interaction.send.mock.calls.flat()).toEqual([
    { kind: 'actions', trigger: { kind: 'click' }, actions: urlActions(next.url) },
    { kind: 'actions', trigger: { kind: 'key', key: 'Enter' }, actions: urlActions(next.url) },
    { kind: 'actions', trigger: { kind: 'click' }, actions: [{ type: 'copy', value: next.action }] },
  ]);
  expect(openUrl.mock.calls).toEqual([[first.url], [first.url], [next.url], [next.url]]);
});

it('routes the live sorted and filtered row with exact pointer and key triggers', async () => {
  viewport();
  const interaction = gestures({ pointer: '/name', canClear: () => true });
  const view = {
    ...table([text('Item', '/name', { sort: '/rank', filter: true })]),
    on: {
      click: copy('/id'), double_click: copy('/double'), context_menu: copy('/menu'),
      key: { 'Ctrl+Shift+x': copy('/key'), Enter: copy('wrong Enter'), Escape: copy('wrong Escape') },
    },
  };
  const records = [
    { name: 'exclude', rank: 0, id: 'wrong 0', double: 'wrong 0', menu: 'wrong 0', key: 'wrong 0' },
    { name: 'keep second', rank: 2, id: 'wrong 1', double: 'wrong 1', menu: 'wrong 1', key: 'wrong 1' },
    { name: 'keep first', rank: 1, id: 'old', double: 'double third', menu: 'menu third', key: 'key third' },
  ];
  const { rerender } = render(interactive(view, records, interaction));
  await screen.findByRole('grid');
  rerender(interactive(view, records.map((record) => record.rank === 1 ? { ...record, id: 'third' } : record), interaction));
  fireEvent.click(headers()[0]!);
  type(search(), 'keep');
  expect(rowLabels()).toEqual(['keep first', 'keep second']);
  const [first, second] = rows();
  expect(fireEvent.doubleClick(first!)).toBe(false);
  expect(fireEvent.contextMenu(first!, { button: 2, ctrlKey: true })).toBe(false);
  expect(document.activeElement).not.toBe(first);
  fireEvent.click(first!, { button: 2 });
  fireEvent.click(first!, { shiftKey: true });
  expect(document.activeElement).toBe(first);
  expect(activeRow()).toBe(first);
  expect(fireEvent.keyDown(first!, { key: 'X', ctrlKey: true, shiftKey: true, code: 'KeyY' })).toBe(false);
  expect(press(first!, 'Enter')).toBe(false);
  expect(fireEvent.keyDown(first!, { key: 'Enter', repeat: true })).toBe(true);
  expect(fireEvent.keyDown(first!, { key: 'Escape', isComposing: true })).toBe(true);
  expect(press(first!, 'Escape')).toBe(false);
  fireEvent.contextMenu(second!);
  expect(document.activeElement).toBe(first);
  expect(interaction.send.mock.calls.flat()).toEqual([
    { kind: 'actions', trigger: { kind: 'double_click' }, actions: copy('double third') },
    { kind: 'actions', trigger: { kind: 'context_menu' }, actions: copy('menu third') },
    { kind: 'actions', trigger: { kind: 'click' }, actions: copy('third') },
    { kind: 'actions', trigger: { kind: 'key', key: 'Ctrl+Shift+x' }, actions: copy('key third') },
    { kind: 'actions', trigger: { kind: 'key', key: 'Enter' }, actions: copy('third') },
    { kind: 'clear_selection', trigger: { kind: 'key', key: 'Escape' } },
    { kind: 'actions', trigger: { kind: 'context_menu' }, actions: copy('wrong 1') },
  ]);
});

it('gives presented pieces nearest actions while both native copy chords copy displayed text first', async () => {
  viewport();
  const writeText = vi.fn().mockResolvedValue(undefined);
  vi.stubGlobal('navigator', { clipboard: { writeText } });
  const interaction = gestures({ pointer: '/secret', canClear: () => true });
  const actions = {
    click: copy('/secret'),
    key: { Enter: copy('cell Enter'), x: copy('/secret'), 'Ctrl+c': copy('wrong copy'), 'Meta+c': copy('wrong copy') },
  };
  const view = {
    node: 'table',
    on: {
      click: copy('row'), key: {
        x: copy('wrong owner'), y: copy('row fallback'), ArrowDown: copy('wrong movement'),
        Enter: copy('wrong Enter'), Escape: copy('wrong Escape'), 'Meta+c': copy('wrong copy'),
      },
    },
    columns: [
      { label: 'Title', cell: { node: 'text', value: '/title', on: actions } },
      { label: 'Badge', cell: { node: 'badge', value: '/badge', on: { click: copy('badge') } } },
      { label: 'Chips', cell: { node: 'chips', value: '/chips', on: { click: copy('chips') } } },
      { label: 'Time', cell: { node: 'time', value: '/time', on: { click: copy('time') } } },
    ],
  };
  const data = { title: UNSAFE, badge: 'good', chips: ['one', '<b>two</b>'], time: 0, secret: 'old' };
  const { rerender } = render(interactive(view, [data], interaction));
  await screen.findByRole('grid');
  const row = rows()[0]!;
  const [title, badge, chips, time] = within(row).getAllByRole('gridcell');
  const piece = title!.firstElementChild as HTMLElement;
  piece.focus();
  for (const target of [piece, badge!.firstElementChild!, within(chips!).getByText('<b>two</b>'), time!.firstElementChild!]) {
    expect(fireEvent.click(target)).toBe(false);
    expect(document.activeElement).toBe(piece);
  }
  expect(press(piece, 'Enter')).toBe(false);
  expect(press(piece, 'y')).toBe(false);
  for (const unclaimed of ['ArrowDown', 'Escape', 'b']) expect(press(piece, unclaimed)).toBe(true);
  const chord = (target: Element, modifier: 'ctrlKey' | 'metaKey') => fireEvent.keyDown(target, { key: 'c', [modifier]: true });
  expect(chord(piece, 'ctrlKey')).toBe(false);
  expect(chord(row, 'metaKey')).toBe(false);
  expect(writeText.mock.calls).toEqual(Array.from({ length: 2 }, () => [`${UNSAFE}\tgood\tone, <b>two</b>\tjust now`]));
  rerender(interactive(view, [{ ...data, secret: 'new' }], interaction));
  expect(document.activeElement).toBe(piece);
  expect(press(piece, 'x')).toBe(false);
  expect(interaction.send.mock.calls.flat()).toEqual([
    ...['old', 'badge', 'chips', 'time'].map((value) => ({ kind: 'actions', trigger: { kind: 'click' }, actions: copy(value) })),
    { kind: 'actions', trigger: { kind: 'key', key: 'Enter' }, actions: copy('cell Enter') },
    { kind: 'actions', trigger: { kind: 'key', key: 'y' }, actions: copy('row fallback') },
    { kind: 'actions', trigger: { kind: 'key', key: 'x' }, actions: copy('new') },
  ]);
  expect(wrapper().querySelector('img,b,[href],[onclick],[data-combine-open-url]')).toBeNull();
});

it('roves all six keys and searches only the first shown authored text column in current order', async () => {
  viewport();
  const interaction = gestures();
  const view = {
    ...table([
      { label: 'Link', cell: { node: 'link', label: 'x link projection', url: '/url' } },
      { label: 'Badge', cell: { node: 'badge', value: 'y badge projection' } },
      text('First', '/first', { sort: '/rank' }),
      text('Second', '/second'),
    ]),
    on: { key: { q: copy('authored'), 'Ctrl+ArrowDown': copy('modified') } },
  };
  const records = ['Alpha', 'Beta', 'Beech', 'Bravo', 'Echo', 'Zulu'].map((first, rank) => ({
    first, rank, url: 'https://example.test/link', second: ['Nothing', 'Fable keep', 'Sage', 'Fern keep', 'Other', 'Next'][rank],
  }));
  const { rerender } = render(interactive(view, records, interaction));
  await screen.findByRole('grid');
  const expectActive = (name: string) => {
    expect(document.activeElement).toBe(activeRow());
    expect(within(grid()).getAllByTestId('view-table-row').filter((row) => row.tabIndex === 0)).toHaveLength(1);
    expect(activeRow().textContent).toContain(name);
  };
  activeRow().focus();
  for (const [key, name, top] of [
    ['ArrowDown', 'Beta', 0], ['ArrowUp', 'Alpha', 0], ['PageDown', 'Beech', 28],
    ['PageUp', 'Alpha', 0], ['End', 'Zulu', 112], ['Home', 'Alpha', 0],
  ] as const) {
    expect(fireEvent.keyDown(activeRow(), { key, repeat: key === 'ArrowDown' })).toBe(false);
    expectActive(name);
    expect(scroller().scrollTop).toBe(top);
  }
  expect(fireEvent.keyDown(activeRow(), { key: 'ArrowDown', ctrlKey: true })).toBe(false);
  expectActive('Alpha');
  expect(keyAt(activeRow(), 'b', 0)).toBe(false);
  expectActive('Beta');
  expect(keyAt(activeRow(), 'E', 100, { shiftKey: true })).toBe(false);
  expectActive('Beech');
  expect(keyAt(activeRow(), 'b', 200)).toBe(false); // "beb" misses; try "b".
  expectActive('Bravo');
  press(activeRow(), 'End');
  expect(keyAt(activeRow(), 'a', 300)).toBe(false);
  expectActive('Alpha');
  expect(keyAt(activeRow(), 'e', 900)).toBe(false); // "ae" has expired.
  expectActive('Echo');
  for (const key of ['x', 'y', 'f']) expect(keyAt(activeRow(), key, 1500)).toBe(true);
  for (const options of [{ repeat: true }, { isComposing: true }, { altKey: true }]) {
    expect(keyAt(activeRow(), 'z', 1600, options)).toBe(true);
  }
  expect(keyAt(activeRow(), 'q', 1700)).toBe(false);
  expectActive('Echo');
  expect(interaction.send.mock.calls.flat()).toEqual([
    { kind: 'actions', trigger: { kind: 'key', key: 'Ctrl+ArrowDown' }, actions: copy('modified') },
    { kind: 'actions', trigger: { kind: 'key', key: 'q' }, actions: copy('authored') },
  ]);
  keyAt(activeRow(), 'b', 2300);
  expectActive('Beta');
  rerender(interactive(view, [...records], interaction));
  keyAt(activeRow(), 'e', 2350);
  expectActive('Echo'); // Data replacement reset "b".
  fireEvent.click(headers()[2]!);
  fireEvent.click(headers()[2]!);
  press(activeRow(), 'Home');
  keyAt(activeRow(), 'b', 2500);
  expectActive('Bravo');
  type(search(), 'keep');
  keyAt(activeRow(), 'b', 2600);
  expectActive('Beta');
  type(search(), '');
  fireEvent.click(columns());
  fireEvent.click(chooser().getByRole('button', { name: 'Move Second up' }));
  expect(headerLabels()).toEqual(['Link', 'Badge', 'Second', 'First']);
  fireEvent.click(columns());
  press(activeRow(), 'Home');
  expect(keyAt(activeRow(), 'b', 2700)).toBe(true);
  expect(keyAt(activeRow(), 'f', 2750)).toBe(false);
  expectActive('Fern keep');
  expect(interaction.send).toHaveBeenCalledTimes(2);
  fireEvent.click(columns());
  fireEvent.click(chooser().getByRole('checkbox', { name: 'First' }));
  fireEvent.click(columns());
  press(activeRow(), 'Home');
  expect(keyAt(activeRow(), 'f', 2800)).toBe(false);
  expectActive('Fable keep');
});

it('never routes an unclaimed Escape or table controls through selection or ancestor actions', async () => {
  viewport();
  const interaction = gestures();
  const escape = vi.fn();
  const all = { click: copy('outer'), key: { Escape: copy('wrong Escape'), Enter: copy('outer Enter') } };
  const view = { node: 'stack', on: all, children: [{
    ...table([text('Visible', '/value', { filter: true, sort: '/value' })]),
    on: { ...all, click: copy('row') },
  }] };
  const records = [{ value: 'item' }];
  const panel = (interaction: ViewInteraction) => (
    <div onKeyDown={(event) => { if (event.key === 'Escape' && !event.defaultPrevented) escape(); }}>
      {interactive(view, records, interaction)}
    </div>
  );
  const { rerender } = render(panel(interaction));
  await screen.findByRole('grid');
  activeRow().focus();
  expect(press(activeRow(), 'Escape')).toBe(true);
  expect(escape).toHaveBeenCalledTimes(1);
  rerender(panel({ ...interaction, selection: { pointer: '/value', canClear: () => false } }));
  expect(press(activeRow(), 'Escape')).toBe(true);
  expect(escape).toHaveBeenCalledTimes(2);
  rerender(panel({ ...interaction, selection: { pointer: '/value', canClear: () => true } }));
  expect(press(activeRow(), 'Escape')).toBe(false);
  expect(interaction.send.mock.calls.flat()).toEqual([
    { kind: 'clear_selection', trigger: { kind: 'key', key: 'Escape' } },
  ]);
  interaction.send.mockClear();
  search().focus();
  press(search(), 'Escape');
  press(search(), 'Enter');
  expect(escape).toHaveBeenCalledTimes(3);
  press(resize('Visible'), 'ArrowRight');
  press(resize('Visible'), 'Enter');
  press(resize('Visible'), 'Escape');
  const popup = showFilter('Visible');
  const contains = within(popup).getByRole('searchbox');
  contains.focus();
  press(contains, 'Escape');
  expect(popup.isConnected).toBe(false);
  expect(document.activeElement).toBe(screen.getByRole('button', { name: 'Filter Visible' }));
  fireEvent.click(columns());
  fireEvent.click(chooser().getByRole('button', { name: 'Rename Visible' }));
  const draft = chooser().getByRole('textbox', { name: 'Rename Visible' });
  type(draft, 'Not committed');
  press(draft, 'Escape');
  expect(chooser().queryByRole('textbox')).toBeNull();
  press(chooser().getByRole('button', { name: 'Rename Visible' }), 'Escape');
  expect(screen.queryByRole('dialog')).toBeNull();
  expect(document.activeElement).toBe(columns());
  expect(interaction.send).not.toHaveBeenCalled();
});

it('isolates a nested table from its list item and authored ancestor, including while loading', async () => {
  viewport();
  const interaction = gestures();
  const view = { node: 'stack', on: { click: copy('outer') }, children: [{
    node: 'list',
    on: { click: copy('item'), key: { x: copy('item key') } },
    item: { node: 'stack', children: [
      { node: 'text', value: '/label' },
      { ...table([text('Nested', '/name')]), items: '/entries', on: { key: { y: copy('/name') } } },
    ] },
  }] };
  render(interactive(view, [{ label: 'List item', entries: [{ name: 'Table row' }] }], interaction));
  const loading = within(screen.getByTestId('view-table')).getByRole('status');
  fireEvent.click(loading);
  expect(press(loading, 'x')).toBe(true);
  expect(interaction.send).not.toHaveBeenCalled();
  await screen.findByRole('grid');
  const row = rows()[0]!;
  expect(fireEvent.click(row)).toBe(true);
  expect(document.activeElement).toBe(row);
  expect(press(row, 'x')).toBe(true);
  expect(press(row, 'y')).toBe(false);
  fireEvent.click(screen.getByText('List item'));
  const listItem = screen.getByRole('listitem');
  expect(document.activeElement).toBe(listItem);
  expect(press(listItem, 'x')).toBe(false);
  expect(interaction.send.mock.calls.flat()).toEqual([
    { kind: 'actions', trigger: { kind: 'key', key: 'y' }, actions: copy('Table row') },
    { kind: 'actions', trigger: { kind: 'click' }, actions: copy('item') },
    { kind: 'actions', trigger: { kind: 'key', key: 'x' }, actions: copy('item key') },
  ]);
});

it('keeps staged and retired table sites inert and commits same-label updates after reveal', async () => {
  const box = viewport();
  const interaction = gestures({ pointer: '/name', canClear: () => true });
  const view = { node: 'section', title: 'Detail', on: { click: copy('outer') }, children: [{
    ...table([
      { label: 'Link', cell: { node: 'link', label: '/name', url: '/url' } },
      text('Sortable', '/name', { sort: '/name' }),
    ]),
    on: { click: copy('/id') },
  }] };
  const before = { name: 'Stable', url: 'https://example.test/old', id: 'before' };
  const after = { name: 'Stable', url: 'https://example.test/new', id: 'after' };
  const draw = (record: typeof before, hidden = false) => <div hidden={hidden}>{interactive(view, [record], interaction)}</div>;
  const { rerender, unmount } = render(draw(before));
  const link = await screen.findByRole('link', { name: 'Stable' });
  const row = rows()[0]!;
  const header = headers()[1]!;
  const details = screen.getByText('Detail').closest('details')!;
  const toggle = (open: boolean) => {
    details.open = open;
    fireEvent(details, new Event('toggle'));
  };
  const tryActivation = () => {
    fireEvent.click(link);
    press(link, 'Enter');
    fireEvent.click(row);
    press(row, 'Escape');
  };
  toggle(false);
  tryActivation();
  fireEvent.click(header);
  expect(header.getAttribute('aria-sort')).toBe('none');
  box.resize({ width: 0 });
  rerender(draw(after));
  toggle(true);
  tryActivation(); // An open disclosure does not commit without positive geometry.
  expect(interaction.send).not.toHaveBeenCalled();
  box.resize({ width: 640 });
  expect(rows()[0]).toBe(row);
  expect(screen.getByRole('link', { name: 'Stable' })).toBe(link);
  rerender(draw(after, true));
  expect(link.isConnected).toBe(true);
  tryActivation();
  expect(interaction.send).not.toHaveBeenCalled();

  rerender(draw(after));
  fireEvent.click(link);
  fireEvent.click(row);
  expect(interaction.send.mock.calls.flat()).toEqual([
    { kind: 'actions', trigger: { kind: 'click' }, actions: [{ type: 'open_url', url: 'https://example.test/new' }] },
    { kind: 'actions', trigger: { kind: 'click' }, actions: copy('after') },
  ]);
  const notify = [...box.observers.values()];
  unmount();
  for (const callback of notify) callback();
  fireEvent.click(link);
  press(row, 'Enter');
  expect(interaction.send).toHaveBeenCalledTimes(2);
});

it.each(['inert', 'visibility:hidden'])('commits the latest staged table after a layout-preserving reveal from %s', async (blocker) => {
  viewport();
  const before = gestures();
  const staged = gestures();
  const latest = gestures();
  const view = {
    ...table([
      { label: 'Link', cell: { node: 'link', label: 'Details', url: '/url' } },
      text('Status', '/status'),
    ]),
    on: { click: copy('/id') },
  };
  const draw = (status: string, interaction: ViewInteraction) => (
    <div data-testid="visibility-gate">
      <div>{interactive(view, [{ status, id: status, url: `https://example.test/${status}` }], interaction)}</div>
    </div>
  );
  const { rerender } = render(draw('original', before));
  const link = await screen.findByRole('link', { name: 'Details' });
  const row = rows()[0]!;
  const root = grid();
  const gate = screen.getByTestId('visibility-gate');
  if (blocker === 'inert') gate.setAttribute('inert', '');
  else gate.style.visibility = 'hidden';
  rerender(draw('staged', staged));
  rerender(draw('latest', latest));
  await act(async () => {
    fireEvent.click(link);
    fireEvent.click(row);
  });
  expect(root.textContent).toContain('original');
  expect(before.send).not.toHaveBeenCalled();
  expect(staged.send).not.toHaveBeenCalled();
  expect(latest.send).not.toHaveBeenCalled();

  // Neither geometry, the React snapshot nor any disclosure changes on reveal.
  await act(async () => {
    if (blocker === 'inert') gate.removeAttribute('inert');
    else gate.style.removeProperty('visibility');
  });
  expect(grid()).toBe(root);
  expect(rows()[0]?.textContent).toBe('Detailslatest');
  fireEvent.click(screen.getByRole('link', { name: 'Details' }));
  fireEvent.click(rows()[0]!);
  expect(latest.send.mock.calls.flat()).toEqual([
    { kind: 'actions', trigger: { kind: 'click' }, actions: [{ type: 'open_url', url: 'https://example.test/latest' }] },
    { kind: 'actions', trigger: { kind: 'click' }, actions: copy('latest') },
  ]);
  expect(before.send).not.toHaveBeenCalled();
  expect(staged.send).not.toHaveBeenCalled();
});

it('reveals only the first held duplicate after sorting and filtering without moving active focus', async () => {
  viewport();
  const interaction = gestures();
  const view = table([
    { label: 'Item', cell: { node: 'link', label: '/name', url: '/url' } },
    text('Rank', '/rank', { sort: '/rank' }),
  ]);
  const records = Array.from({ length: 120 }, (_, rank) => ({
    rank, name: rank === 32 ? 'first match' : rank === 86 ? 'second match' : `item ${rank}`,
    url: 'https://example.test/link', ref: rank === 32 || rank === 86 ? { n: [0, false], k: 'held' } : { k: rank },
  }));
  const { rerender } = render(interactive(view, records, interaction));
  await screen.findByRole('grid');
  const link = screen.getByRole('link', { name: 'item 2' });
  link.focus();
  const focusedRow = link.closest('[role="row"]');
  const selection = { ...interaction, selection: {
    pointer: '/ref', held: { k: 'held', n: [0, false] }, canClear: () => true,
  } };
  const expectSelected = (label: string) => {
    const marked = within(grid()).getAllByRole('row', { selected: true });
    expect(marked).toHaveLength(1);
    expect(within(marked[0]!).getByRole('link', { name: label })).toBeTruthy();
  };
  scroll(20 * 28);
  rerender(interactive(view, records, selection));
  expectSelected('first match');
  expect(scroller().scrollTop).toBe(31 * 28);
  expect(document.activeElement).toBe(link);
  expect(activeRow()).toBe(focusedRow);
  expect(rows().length).toBeLessThanOrEqual(24);
  fireEvent.click(headers()[1]!); // Ascending, same first match and scroll.
  expectSelected('first match');
  expect(scroller().scrollTop).toBe(31 * 28);
  fireEvent.click(headers()[1]!); // Descending, rank 86 now at position 33.
  expectSelected('second match');
  expect(scroller().scrollTop).toBe(32 * 28);
  expect(document.activeElement).toBe(link);
  expect(activeRow()).toBe(focusedRow);
  type(search(), 'first match');
  expectSelected('first match');
  expect(scroller().scrollTop).toBe(0);
  expect(document.activeElement).toBe(activeRow()); // The focused row was genuinely filtered out.
  type(search(), 'no matching item');
  expect(within(grid()).queryByRole('row', { selected: true })).toBeNull();
  expect(document.activeElement).toBe(search());
  type(search(), '');
  expectSelected('second match');
  expect(document.activeElement).toBe(search());
  expect(interaction.send).not.toHaveBeenCalled();
});

it.each(['active', 'inactive'] as const)('reveals the first duplicate on synchronous selection (%s row)', async (initial) => {
  viewport();
  const first = 15;
  const last = 99;
  const view = {
    ...table([text('Item', '/name')]),
    on: { click: [{ type: 'select', value: '/candidate' }] },
  };
  const records = Array.from({ length: 100 }, (_, i) => ({
    name: `item ${i}`,
    value: i === first || i === last ? 'shared' : String(i),
    candidate: i === last ? 'shared' : null,
  }));
  const send = vi.fn<(request: ViewGestureRequest) => void>();
  const intakeCalls = vi.fn<(value: unknown) => void>();
  function Owner() {
    const [held, setHeld] = useState<'shared'>();
    const intake: NonNullable<ViewActionContext['selection']>['intake'] = (candidate) => {
      intakeCalls(candidate);
      if (candidate !== 'shared') return 'refused';
      expect(document.activeElement).toBe(search());
      expect(scroller().scrollTop).toBe((last - 1) * 28);
      flushSync(() => setHeld(candidate));
      expect(scroller().scrollTop).toBe(first * 28);
      expect(document.activeElement).toBe(search());
      return 'accepted';
    };
    const dispatcher = createViewActionDispatcher(() => ({
      records, selection: { key: 'item', intake },
    }));
    const interaction: ViewInteraction = {
      enabled: () => true,
      selection: { pointer: '/value', held, canClear: () => false },
      send(request) {
        send(request);
        if (request.kind === 'actions') dispatcher.dispatch(request.trigger, request.actions);
      },
    };
    return interactive(view, records, interaction);
  }
  render(<Owner />);
  await screen.findByRole('grid');
  if (initial === 'active') {
    activeRow().focus();
    press(activeRow(), 'End');
  } else scroll((last - 1) * 28);
  const clicked = screen.getByRole('row', { name: `item ${last}` });
  if (initial === 'active') expect(activeRow()).toBe(clicked);
  else expect(activeRow()).toBe(screen.getByRole('row', { name: 'item 0' }));
  expect(clicked.tabIndex).toBe(initial === 'active' ? 0 : -1);
  expect(scroller().scrollTop).toBe((last - 1) * 28);
  expect(Number.parseFloat(clicked.style.top) - scroller().scrollTop).toBe(28);
  search().focus();
  expect(within(grid()).queryByRole('row', { selected: true })).toBeNull();
  expect(intakeCalls).not.toHaveBeenCalled();
  expect(send).not.toHaveBeenCalled();

  expect(fireEvent.click(clicked)).toBe(false);
  expect(scroller().scrollTop).toBe(first * 28);
  const firstMatch = screen.getByRole('row', { name: `item ${first}` });
  expect(Number.parseFloat(firstMatch.style.top) - scroller().scrollTop).toBe(0);
  expect(within(grid()).getAllByRole('row', { selected: true })).toEqual([firstMatch]);
  expect(rows().filter((row) => row.tabIndex === 0)).toEqual([clicked]);
  expect(document.activeElement).toBe(clicked);
  expect(intakeCalls).toHaveBeenCalledExactlyOnceWith('shared');
  expect(send).toHaveBeenCalledExactlyOnceWith({
    kind: 'actions', trigger: { kind: 'click' }, actions: [{ type: 'select', value: `/${last}/candidate` }],
  });
});

it('does not revive or focus a row filtered out during its click dispatch', async () => {
  viewport();
  const view = { ...table([text('Item', '/name')]), on: { click: copy('/name') } };
  const records = [{ name: 'keep first' }, { name: 'remove' }, { name: 'keep last' }];
  const interaction = gestures();
  render(interactive(view, records, interaction));
  await screen.findByRole('grid');
  const previous = activeRow();
  previous.focus();
  const clicked = screen.getByRole('row', { name: 'remove' });
  const focusClicked = vi.spyOn(clicked, 'focus');
  expect(clicked.tabIndex).toBe(-1);
  interaction.send.mockImplementationOnce(() => {
    type(search(), 'keep');
    expect(clicked.isConnected).toBe(false);
  });

  expect(fireEvent.click(clicked)).toBe(false);
  expect(interaction.send).toHaveBeenCalledExactlyOnceWith({
    kind: 'actions', trigger: { kind: 'click' }, actions: copy('remove'),
  });
  expect(focusClicked).not.toHaveBeenCalled();
  expect(clicked.isConnected).toBe(false);
  expect(rowLabels()).toEqual(['keep first', 'keep last']);
  expect(rows().filter((row) => row.tabIndex === 0)).toEqual([previous]);
  expect(document.activeElement).toBe(previous);
});

it.each(['disabled', 'inert'])('retires a painted click pin when dispatch leaves the table %s', async (blocker) => {
  viewport();
  const first = 15;
  const last = 99;
  const view = {
    ...table([text('Item', '/name')]),
    on: { click: [{ type: 'select', value: '/value' }] },
  };
  const records = Array.from({ length: 100 }, (_, i) => ({
    name: `item ${i}`, value: i === first || i === last ? 'shared' : String(i),
  }));
  let enabled = true;
  const send = vi.fn<(request: ViewGestureRequest) => void>();
  const draw = (held?: string) => (
    <>
      <button type="button">Outside</button>
      {interactive(view, records, {
        enabled: () => enabled, send, selection: { pointer: '/value', held, canClear: () => false },
      })}
    </>
  );
  const { rerender } = render(draw());
  const tableGrid = await screen.findByRole('grid');
  const paintedRows = () => within(tableGrid).getAllByTestId('view-table-row');
  const tableScroller = scroller();
  scroll((last - 1) * 28);
  const previous = activeRow();
  const clicked = screen.getByRole('row', { name: `item ${last}` });
  expect(Number.parseFloat(clicked.style.top) - tableScroller.scrollTop).toBe(28);
  expect(clicked.tabIndex).toBe(-1);
  const outside = screen.getByRole('button', { name: 'Outside' });
  outside.focus();
  const focus = vi.spyOn(HTMLElement.prototype, 'focus');
  let revealedRows: HTMLElement[] = [];
  send.mockImplementationOnce(() => {
    flushSync(() => rerender(draw('shared')));
    expect(tableScroller.scrollTop).toBe(first * 28);
    revealedRows = paintedRows();
    expect(revealedRows).toHaveLength(25); // Window, old active row and temporary click pin.
    expect(revealedRows).toContain(previous);
    expect(revealedRows).toContain(clicked);
    expect(clicked.tabIndex).toBe(-1);
    if (blocker === 'disabled') enabled = false;
    else screen.getByTestId('view-table').setAttribute('inert', '');
  });

  expect(fireEvent.click(clicked)).toBe(false);
  expect(send).toHaveBeenCalledExactlyOnceWith({
    kind: 'actions', trigger: { kind: 'click' }, actions: [{ type: 'select', value: `/${last}/value` }],
  });
  expect(clicked.isConnected).toBe(false);
  expect(focus).not.toHaveBeenCalled();
  expect(document.activeElement).toBe(outside);
  expect(tableGrid.isConnected).toBe(true);
  expect(tableScroller.scrollTop).toBe(first * 28);
  const settled = paintedRows();
  expect(settled).toHaveLength(24); // Window plus one active row, with no later scroll or resize.
  expect(settled).toEqual(revealedRows.filter((row) => row !== clicked));
  expect(settled.filter((row) => row.tabIndex === 0)).toEqual([previous]);
  expect(settled.filter((row) => row.getAttribute('aria-selected') === 'true').map((row) => row.textContent))
    .toEqual([`item ${first}`]);
});

it('pins the focused descendant through a reordered paint, manual scroll and resize', async () => {
  const box = viewport();
  const interaction = gestures();
  const view = table([
    text('Rank', '/rank', { sort: '/rank' }),
    { label: 'Link', cell: { node: 'link', label: '/name', url: '/url' } },
  ]);
  const records = Array.from({ length: 100 }, (_, i) => ({
    rank: i === 4 ? 1.5 : i, name: `item ${i}`, url: 'https://example.test/link',
  }));
  render(interactive(view, records, interaction));
  await screen.findByRole('grid');
  const link = screen.getByRole('link', { name: 'item 4' });
  const row = link.closest('[role="row"]');
  link.focus();
  expect(activeRow()).toBe(row);
  expect(document.activeElement).toBe(link);
  expect(scroller().scrollTop).toBe(0); // Focusin does not reveal an overscanned row.
  fireEvent.click(headers()[0]!);
  expect(rows()[2]).toBe(row);
  expect(document.activeElement).toBe(link);
  scroll(60 * 28);
  expect(rows()[0]).toBe(row); // The one active-row exception, not a second window.
  expect(rows()).toHaveLength(24);
  box.resizeScroller(scroller(), 56);
  expect(rows()).toHaveLength(23);
  expect(activeRow()).toBe(row);
  expect(document.activeElement).toBe(link);
  expect(scroller().scrollTop).toBe(60 * 28);
  expect(interaction.send).not.toHaveBeenCalled();
});

it('corrects keyboard reveal for a smaller viewport without snapping on later manual scroll', async () => {
  const box = viewport();
  const view = table([text('Name', '/name')]);
  const records = Array.from({ length: 100 }, (_, i) => ({ name: `item ${i}` }));
  render(interactive(view, records, gestures()));
  await screen.findByRole('grid');
  activeRow().focus();
  press(activeRow(), 'End');
  const tail = activeRow();
  expect(tail.textContent).toBe('item 99');
  expect(scroller().scrollTop).toBe(98 * 28);
  box.resizeScroller(scroller(), 56);
  expect(scroller().scrollTop).toBe(99 * 28);
  expect(document.activeElement).toBe(tail);
  scroll(20 * 28);
  box.resizeScroller(scroller(), 84);
  expect(scroller().scrollTop).toBe(20 * 28);
  expect(document.activeElement).toBe(tail);
});

it('reveals held selection again on equal-key data and relevant geometry, not manual scroll or clock work', async () => {
  const box = viewport();
  const factory = await watchTableMount();
  const interaction = gestures({ pointer: '/held', held: true, canClear: () => true });
  const view = table([text('Name', '/name')]);
  const records = Array.from({ length: 100 }, (_, i) => ({ name: `item ${i}`, held: i === 70, extra: 0 }));
  const draw = (records: readonly unknown[], nowMs = 0) =>
    <View view={view} records={records} nowMs={nowMs} zone={0} interaction={interaction} />;
  const { rerender } = render(draw(records));
  await screen.findByRole('grid');
  const focused = activeRow();
  focused.focus();
  const selected = () => within(grid()).queryByRole('row', { selected: true });
  expect(selected()?.textContent).toBe('item 70');
  expect(scroller().scrollTop).toBe(69 * 28);
  box.resizeScroller(scroller(), 56);
  expect(scroller().scrollTop).toBe(70 * 28);
  scroll(20 * 28);
  expect(selected()).toBeNull();
  box.resizeScroller(scroller(), 84);
  rerender(draw(records, 60_000));
  rerender(draw(records.map((record) => ({ ...record })), 60_000));
  expect(scroller().scrollTop).toBe(20 * 28);
  expect(selected()).toBeNull();
  const changed = records.map((record) => record.held ? { ...record, extra: 1 } : record);
  rerender(draw(changed));
  expect(selected()?.textContent).toBe('item 70');
  expect(scroller().scrollTop).toBe(69 * 28);
  expect(factory.mock.results[0]!.value.live.update).not.toHaveBeenCalled();
  const staged = changed.map((record, i) => ({ ...record, held: i === 90 }));
  box.resize({ width: 0 });
  rerender(draw(staged));
  expect(scroller().scrollTop).toBe(69 * 28);
  box.resize({ width: 640 });
  expect(selected()?.textContent).toBe('item 90');
  expect(scroller().scrollTop).toBe(89 * 28);
  expect(document.activeElement).toBe(focused);
  expect(activeRow()).toBe(focused);
  expect(interaction.send).not.toHaveBeenCalled();
});

it('reordered_nested_held_object_keys_do_not_reveal_a_scrolled_away_table_match', async () => {
  viewport();
  const view = table([text('Name', '/name')]);
  const records = Array.from({ length: 100 }, (_, id) => ({
    name: `item ${id}`, ref: { id, nested: { a: [false, 0], b: 'x' } },
  }));
  const interaction = gestures({
    pointer: '/ref', held: { nested: { b: 'x', a: [false, 0] }, id: 70 }, canClear: () => true,
  });
  const { rerender } = render(interactive(view, records, interaction));
  await screen.findByRole('grid');
  expect(within(grid()).getByRole('row', { selected: true }).textContent).toBe('item 70');
  scroll(0);
  rerender(interactive(view, records, {
    ...interaction, selection: {
      pointer: '/ref', held: { id: 70, nested: { a: [false, 0], b: 'x' } }, canClear: () => true,
    },
  }));
  expect(scroller().scrollTop).toBe(0);
  expect(interaction.send).not.toHaveBeenCalled();
});

it('uses all six piece tones in cells, and a tone or kind change invalidates only the affected row', async () => {
  viewport();
  const stylesheet = installTableStyles();
  const tones = [
    ['neutral', '--text'], ['info', '--lavender'], ['success', '--success'],
    ['warning', '--amber'], ['danger', '--danger'], ['muted', '--text-muted'],
  ] as const;
  // A distinct value for each token proves the mapping without pinning the default palette.
  const color = (index: number) => `rgb(${index + 1}, 2, 3)`;
  stylesheet.insertRule(
    `:root { ${tones.map(([, token], index) => `${token}: ${color(index)};`).join(' ')} }`,
    stylesheet.cssRules.length,
  );
  const records = tones.map(([tone]) => ({ id: tone, value: UNSAFE }));
  const original = table([
    text('ID', '/id'),
    ...tones.map(([tone]): Column => ({ label: tone, cell: { node: 'badge', value: '/value', tone } })),
  ]);
  const { rerender } = render(show(original, records));
  await screen.findByRole('grid');
  const row = rows()[0]!;
  const badges = [...row.querySelectorAll('.combine-view__badge')];
  expect(badges.map((badge) => badge.classList.item(1)))
    .toEqual(tones.map(([tone]) => `combine-view__${tone}`));
  expect(badges.map((badge) => getComputedStyle(badge).color))
    .toEqual(tones.map((_, index) => color(index)));
  expect(row.querySelector('img')).toBeNull();
  expect(row.querySelector('.combine-view__badge')?.textContent).toBe(UNSAFE);
  const badgeView = table([text('ID', '/id'), {
    label: 'Value',
    cell: { node: 'badge', value: '/value', tones: { [UNSAFE]: 'info' } },
  }]);
  const values = [{ id: 'a', value: 'stable' }, { id: 'b', value: UNSAFE }];
  rerender(show(badgeView, values));
  const [stable, changed] = rows();
  rerender(show(table([text('ID', '/id'), {
    label: 'Value',
    cell: { node: 'badge', value: '/value', tones: { [UNSAFE]: 'danger' } },
  }]), values));
  expect(rows()[0]).toBe(stable);
  expect(rows()[1]).not.toBe(changed);
  expect(rows()[1]?.querySelector('.combine-view__danger')?.textContent).toBe(UNSAFE);
  rerender(show(table([text('ID', '/id'), text('Value', '/value')]), values));
  expect(rows()[0]).not.toBe(stable);
  expect(within(rows()[1]!).getAllByRole('gridcell')[1]?.firstElementChild?.className)
    .toBe('combine-view__text combine-view__neutral');
});

function expectSort(ascending: string[], descending: string[], original: string[]) {
  const sorted = headers().at(-1)!;
  for (const [direction, expected] of [
    ['ascending', ascending], ['descending', descending], ['none', original],
  ] as const) {
    fireEvent.click(sorted);
    expect(sorted.getAttribute('aria-sort')).toBe(direction);
    expect(rowLabels()).toEqual(expected);
  }
}

it('sorts by raw values, not display text, across JSON kinds; unavailable values remain last', async () => {
  viewport().size.scroller = 196;
  const view = table([text('ID', '/id'), text('Display', '/shown', { sort: '/key' })]);
  const keys: [id: string, key?: unknown][] = [
    ['absent'], ['object z', { z: 0 }], ['number ten', 10], ['tie first', 2],
    ['array z', [8]], ['true', true], ['null', null], ['string a', 'a'],
    ['infinity', Infinity], ['false', false], ['object a', { a: 0 }], ['neg infinity', -Infinity],
    ['string Z', 'Z'], ['array a', [10]], ['nan', NaN], ['tie second', 2],
  ];
  const records = keys.map(([id, key], i) => i === 0 ? { id, shown: '00' } : {
    id, key, shown: String(100 - i),
  });
  render(show(view, records));
  await screen.findByRole('grid');
  const missing = ['absent', 'null', 'infinity', 'neg infinity', 'nan'];
  expectSort(
    ['false', 'true', 'tie first', 'tie second', 'number ten', 'string Z', 'string a',
      'array a', 'array z', 'object a', 'object z', ...missing],
    ['object z', 'object a', 'array z', 'array a', 'string a', 'string Z', 'number ten',
      'tie first', 'tie second', 'true', 'false', ...missing],
    keys.map(([id]) => id),
  );
});

it('uses the row value for an empty sort pointer', async () => {
  viewport();
  render(show(table([text('Record', '{}', { sort: '' })]), [10, 2, -1, false, 'A']));
  await screen.findByRole('grid');
  expectSort(['no', '-1', '2', '10', 'A'], ['A', '10', '2', '-1', 'no'], ['10', '2', '-1', 'no', 'A']);
});

it('updates an active sort on raw data and pointer changes even with unchanged display text', async () => {
  viewport();
  const makeView = (sort: string) => table([text('ID', '/id'), text('Display', 'same', { sort })]);
  const records = [{ id: 'a', x: 1, y: 5 }, { id: 'b', x: 2, y: 3 }];
  const { rerender } = render(show(makeView('/x'), records));
  await screen.findByRole('grid');
  fireEvent.click(headers()[1]!);
  expect(rowLabels()).toEqual(['a', 'b']);
  rerender(show(makeView('/y'), records));
  expect(rowLabels()).toEqual(['b', 'a']);
  rerender(show(makeView('/y'), [{ ...records[0], y: 0 }, records[1]]));
  expect(rowLabels()).toEqual(['a', 'b']);
  expect(headers()[1]?.getAttribute('aria-sort')).toBe('ascending');
});

it.each([
  ['/inner/a~1b~0', ['second', 'first', 'inherited'], ['first', 'second', 'inherited']],
  ['/inner/__proto__', ['first', 'second', 'inherited'], ['second', 'first', 'inherited']],
  ['/inner/constructor', ['second', 'inherited', 'first'], ['inherited', 'second', 'first']],
  ['/items/1', ['second', 'first', 'inherited'], ['first', 'second', 'inherited']],
  ['/items/01', ['first', 'inherited', 'second'], ['first', 'inherited', 'second']],
  ['/items/length', ['first', 'inherited', 'second'], ['first', 'inherited', 'second']],
  ['/items/-', ['first', 'inherited', 'second'], ['first', 'inherited', 'second']],
] as const)('applies V1 pointer semantics to both sort directions for %s', async (sort, ascending, descending) => {
  viewport();
  const records = [
    { id: 'first', items: [1, 9], inner: JSON.parse('{"a/b~":3,"__proto__":1}') },
    { id: 'inherited', items: [4], inner: Object.assign(Object.create({ 'a/b~': 0 }), { constructor: 3 }) },
    { id: 'second', items: [8, 2], inner: JSON.parse('{"a/b~":1,"__proto__":9,"constructor":1}') },
  ];
  render(show(table([text('ID', '/id'), text('Display', 'same', { sort })]), records));
  await screen.findByRole('grid');
  expectSort([...ascending], [...descending], ['first', 'inherited', 'second']);
});

it('keeps literal, empty and duplicate labels in controls, and resets a cleaned rename to the latest label', async () => {
  viewport();
  const makeView = (first: string) => table([
    text(first, '/value', { sort: '/value', filter: true }),
    text('', 'empty'),
    text('Duplicate', 'a'),
    text('Duplicate', 'b'),
  ]);
  const records = [{ value: 'a value long enough to be fitted from the projected cell' }];
  const { rerender } = render(show(makeView(UNSAFE), records));
  await screen.findByRole('grid');
  expect(headerLabels()).toEqual([UNSAFE, '', 'Duplicate', 'Duplicate']);
  const funnel = screen.getByRole('button', { name: `Filter ${UNSAFE}` });
  expect(funnel.title).toBe(`Filter ${UNSAFE}`);
  expect(resize(UNSAFE).getAttribute('aria-label')).toBe(`Resize ${UNSAFE}`);
  expect(headers()[1]?.querySelector('[role="separator"]')?.getAttribute('aria-label')).toBe('Resize ');
  expect(headers()[0]?.querySelector('img')).toBeNull();
  fireEvent.click(columns());
  expect(chooser().getAllByRole('checkbox').map((box) => box.getAttribute('aria-label')))
    .toEqual([UNSAFE, '', 'Duplicate', 'Duplicate']);
  rename(UNSAFE, '  Stage\u202e <svg>  ');
  const clean = 'Stage  <svg>';
  expect(headerLabels()[0]).toBe(clean);
  expect(chooser().getByRole('checkbox', { name: 'Stage <svg>' }).getAttribute('aria-label')).toBe(clean);
  expect(chooser().getByRole('button', { name: `Reset Stage <svg> to ${UNSAFE}` }).title)
    .toBe(`Reset ${clean} to ${UNSAFE}`);
  expect(screen.getByRole('button', { name: 'Filter Stage <svg>' }).title).toBe(`Filter ${clean}`);
  press(resize('Stage <svg>'), 'Enter');
  const fitted = String(records[0]!.value.length * 8 + 16);
  expect(resize('Stage <svg>').getAttribute('aria-valuenow')).toBe(fitted);
  const updatedLabel = '<b>New original</b>';
  rerender(show(makeView(updatedLabel), records));
  expect(headerLabels()[0]).toBe(clean);
  expect(resize('Stage <svg>').getAttribute('aria-valuenow')).toBe(fitted);
  fireEvent.click(chooser().getByRole('button', { name: `Reset Stage <svg> to ${updatedLabel}` }));
  expect(headerLabels()[0]).toBe(updatedLabel);
  const filter = showFilter(updatedLabel);
  expect(within(filter).getByRole('listbox', { name: `${updatedLabel} values` })).toBeTruthy();
  expect(within(filter).getByRole('searchbox', { name: `${updatedLabel} contains` })).toBeTruthy();
  expect(within(filter).getByRole('button', { name: `Clear the ${updatedLabel} filter` })).toBeTruthy();
  expect(wrapper().querySelector('img,b,.records-header-label svg')).toBeNull();
});

it('filters projected piece text with value counts, empty, Contains, global search and clear', async () => {
  viewport();
  const view = table([text('ID', '/id'), {
    label: 'Chips', cell: { node: 'chips', value: '/chips' }, filter: true,
  }, { label: 'Link', cell: { node: 'link', label: '/label', url: '/url' } }]);
  const records = [
    { id: 'one', chips: [UNSAFE, 'Tail'], label: 'Guide', url: 'https://example.test/secret1' },
    { id: 'two', chips: [UNSAFE, 'Tail'], label: 'Other', url: 'https://example.test/secret2' },
    { id: 'three', chips: ['Different'], label: 'Guide' },
    { id: 'four', chips: [], label: 'Blank' },
  ];
  render(show(view, records));
  await screen.findByRole('grid');
  const filter = showFilter('Chips');
  const options = () => within(filter).getAllByRole('option');
  expect(options().map((option) => option.textContent)).toEqual(['(empty)1', `${UNSAFE}, Tail2`, 'Different1']);
  expect(filter.querySelector('img')).toBeNull();
  const contains = within(filter).getByRole('searchbox', { name: 'Chips contains' });
  type(contains, '  IMG SRC=X ONERROR=ALERT(1)>, tail ');
  expect((contains as HTMLInputElement).value).toBe('  IMG SRC=X ONERROR=ALERT(1)>, tail ');
  expect(rowLabels()).toEqual(['one', 'two']);
  type(contains, '');
  fireEvent.click(options()[0]!);
  expect(options()[0]?.getAttribute('aria-selected')).toBe('true');
  expect(rowLabels()).toEqual(['four']);
  fireEvent.click(options()[1]!);
  expect(rowLabels()).toEqual(['one', 'two', 'four']);
  type(search(), 'guide');
  expect(rowLabels()).toEqual(['one']);
  expect(options().map((option) => option.querySelector('.records-value-count')!.textContent)).toEqual(['1', '1', '0']);
  type(search(), 'secret');
  expect(rowLabels()).toEqual([]);
  expect(screen.getByText('No matching rows')).toBeTruthy();
  fireEvent.click(screen.getByRole('button', { name: 'Clear filters' }));
  expect(search().value).toBe('');
  expect(rowLabels()).toEqual(['one', 'two', 'three', 'four']);
  expect(screen.getByRole('button', { name: 'Filter Chips' })).toBeTruthy();
  expect(screen.queryByRole('button', { name: 'Filter Link' })).toBeNull();
});

it('retains column state by ordinal but drops it when that ordinal is removed or the site remounts', async () => {
  viewport();
  const first = text('ID', '/id');
  const second = text('Source', '/source');
  const third = text('Kind', '/kind', { filter: true, sort: '/order' });
  const records = [
    { id: 'a', source: 'A', kind: 'yes', order: 2 },
    { id: 'b', source: 'B', kind: 'no', order: 3 },
    { id: 'c', source: 'C', kind: 'yes', order: 1 },
  ];
  const original = table([first, second, third]);
  const { rerender } = render(show(original, records));
  await screen.findByRole('grid');
  const root = wrapper();
  fireEvent.click(headers()[2]!);
  const filter = showFilter('Kind');
  fireEvent.click(within(filter).getByText('yes', { selector: '.records-value-text' }));
  expect(rowLabels()).toEqual(['c', 'a']);
  fireEvent.click(columns());
  rename('Kind', 'Custom');
  fireEvent.click(chooser().getByRole('button', { name: 'Move Custom up' }));
  fireEvent.click(chooser().getByRole('checkbox', { name: 'Source' }));
  expect(headerLabels()).toEqual(['ID', 'Custom']);
  press(resize('Custom'), 'ArrowRight');
  const width = resize('Custom').getAttribute('aria-valuenow');
  rerender(show(table([first, { ...second, label: 'Hidden latest' }, { ...third, label: 'Published' }]), [...records]));
  expect(wrapper()).toBe(root);
  expect(headerLabels()).toEqual(['ID', 'Custom']);
  expect(headers()[1]?.getAttribute('aria-sort')).toBe('ascending');
  expect(resize('Custom').getAttribute('aria-valuenow')).toBe(width);
  expect(chooser().getByRole<HTMLInputElement>('checkbox', { name: 'Hidden latest' }).checked).toBe(false);
  expect(chooser().getAllByRole('checkbox').map((box) => box.getAttribute('aria-label')))
    .toEqual(['ID', 'Custom · filtered', 'Hidden latest']);
  expect(rowLabels()).toEqual(['c', 'a']);
  rerender(show(table([first, second]), records));
  expect(rowLabels()).toEqual(['a', 'b', 'c']);
  rerender(show(original, records));
  expect(headerLabels()).toEqual(['ID', 'Kind']);
  expect(headers()[1]?.getAttribute('aria-sort')).toBe('none');
  expect(resize('Kind').getAttribute('aria-valuenow')).not.toBe(width);
  expect(screen.getByRole('button', { name: 'Filter Kind' })).toBeTruthy();
  expect(wrapper()).toBe(root);
  rerender(show({ node: 'text', value: 'Between sites' }, records));
  expect(root.isConnected).toBe(false);
  rerender(show(original, records));
  await screen.findByRole('grid');
  expect(wrapper()).not.toBe(root);
  expect(headerLabels()).toEqual(['ID', 'Source', 'Kind']);
});

it.each(['sort', 'filter', 'popover', 'outside'] as const)(
  'drops retired policies, preserving scroll and moving only disabled-control focus (%s)',
  async (focused) => {
    viewport();
    const records = [{ id: 'b' }, { id: 'a' }];
    const makeView = (enabled: boolean) => table([
      text('ID', '/id', enabled ? { sort: '/id', filter: true } : undefined),
    ]);
    const outside = document.body.appendChild(document.createElement('button'));
    try {
      const { rerender } = render(show(makeView(true), records));
      await screen.findByRole('grid');
      const header = headers()[0]!;
      fireEvent.click(header);
      const dialog = showFilter('ID');
      const contains = within(dialog).getByRole('searchbox');
      type(contains, 'a');
      const funnel = screen.getByRole('button', { name: 'Filter ID (filtered)' });
      expect(rowLabels()).toEqual(['a']);
      scroller().scrollTop = 7;
      ({ sort: header, filter: funnel, popover: contains, outside }[focused]).focus();
      rerender(show(makeView(false), records));
      expect(header.hasAttribute('aria-sort')).toBe(false);
      expect(header.tabIndex).toBe(-1);
      expect(dialog.isConnected).toBe(false);
      expect(funnel.isConnected).toBe(false);
      expect(rowLabels()).toEqual(['b', 'a']);
      expect(document.activeElement).toBe(focused === 'outside' ? outside : search());
      expect(scroller().scrollTop).toBe(7);
      fireEvent.click(header);
      fireEvent.click(funnel);
      expect(screen.queryByRole('dialog')).toBeNull();
      rerender(show(makeView(true), records));
      expect(header.getAttribute('aria-sort')).toBe('none');
      expect(screen.getByRole('button', { name: 'Filter ID' })).toBeTruthy();
      expect(rowLabels()).toEqual(['b', 'a']);
    } finally {
      outside.remove();
    }
  },
);

async function watchTableMount() {
  const actual = await vi.importActual<typeof import('../../../src/renderers/lazy')>('../../../src/renderers/lazy');
  const nativeFactory = await actual.loadRecordsTable();
  const handle = vi.fn((...args: Parameters<RecordsTableFactory>) => {
    const result = nativeFactory(...args);
    vi.spyOn(result.live, 'update');
    vi.spyOn(result.live, 'setView');
    return result;
  });
  vi.mocked(loadRecordsTable).mockResolvedValue(handle);
  return handle;
}

const hiddenModes = ['closed disclosure', 'nonpositive geometry'] as const;

function hideableTable(mode: typeof hiddenModes[number]) {
  const box = viewport();
  return {
    view: (node: TableNode) => mode === 'closed disclosure'
      ? { node: 'section', title: 'Results', children: [node] }
      : node,
    hide(hidden: boolean) {
      if (mode === 'closed disclosure') {
        const details = screen.getByTestId('view-table').closest('details')!;
        details.open = !hidden;
        fireEvent(details, new Event('toggle'));
      } else {
        box.resize({ height: hidden ? 0 : 120 });
      }
    },
  };
}

it.each(hiddenModes)('forgets retired table ordinals even when the final projection is unchanged (%s)', async (mode) => {
  const site = hideableTable(mode);
  const mount = await watchTableMount();
  const id = text('ID', '/id', { filter: true });
  const source = text('Source', '/id');
  const kind = text('Kind', '/kind', { filter: true, sort: '/order' });
  const extra = text('Extra', 'extra');
  const records = [
    { id: 'row a', kind: 'kept', order: 2 },
    { id: 'row b', kind: 'kept', order: 1 },
    { id: 'row c', kind: 'other', order: 0 },
    { id: 'excluded', kind: 'kept', order: 3 },
  ];
  const original = site.view(table([id, source, kind, extra]));
  const { rerender } = render(show(original, records));
  const gridRoot = await screen.findByRole('grid');
  const live = mount.mock.results[0]!.value.live;
  const initialKindWidth = resize('Kind').getAttribute('aria-valuenow');
  fireEvent.click(columns());
  rename('Source', 'Saved');
  rename('Kind', 'Temporary');
  fireEvent.click(chooser().getByRole('button', { name: 'Move Temporary up' }));
  fireEvent.click(chooser().getByRole('checkbox', { name: 'Extra' }));
  fireEvent.click(columns());
  press(resize('Saved'), 'ArrowRight');
  press(resize('Temporary'), 'ArrowRight');
  const savedWidth = resize('Saved').getAttribute('aria-valuenow');
  expect(resize('Temporary').getAttribute('aria-valuenow')).not.toBe(initialKindWidth);
  expect(headerLabels()).toEqual(['ID', 'Temporary', 'Saved']);
  fireEvent.click(headers()[1]!);
  type(within(showFilter('Temporary')).getByRole('searchbox'), 'kept');
  const dialog = showFilter('ID');
  const contains = within(dialog).getByRole('searchbox');
  type(contains, 'row');
  contains.focus();
  expect(rowLabels()).toEqual(['row b', 'row a']);

  vi.mocked(live.setView).mockClear();
  site.hide(true);
  rerender(show(site.view(table([id, source])), records));
  rerender(show(original, records));
  expect(live.update).not.toHaveBeenCalled();
  expect(live.setView).not.toHaveBeenCalled();
  expect(gridRoot.isConnected).toBe(true);
  expect([...gridRoot.querySelectorAll('.records-header-label')].map((label) => label.textContent))
    .toEqual(['ID', 'Temporary', 'Saved']);
  site.hide(false);

  expect(headerLabels()).toEqual(['ID', 'Saved', 'Kind', 'Extra']);
  expect(resize('Kind').getAttribute('aria-valuenow')).toBe(initialKindWidth);
  expect(resize('Saved').getAttribute('aria-valuenow')).toBe(savedWidth);
  expect(headers()[2]?.getAttribute('aria-sort')).toBe('none');
  expect(screen.getByRole('button', { name: 'Filter Kind' })).toBeTruthy();
  expect(rowLabels()).toEqual(['row a', 'row b', 'row c']);
  expect(grid()).toBe(gridRoot);
  expect(mount).toHaveBeenCalledTimes(1);
  expect(live.update).toHaveBeenCalledTimes(1);
  expect(screen.getByRole('dialog', { name: 'Filter ID' })).toBe(dialog);
  expect(document.activeElement).toBe(contains);
});

it.each(hiddenModes)('retires each re-enabled policy before drawing an identical final projection (%s)', async (mode) => {
  const site = hideableTable(mode);
  const mount = await watchTableMount();
  const id = text('ID', '/id');
  const makeView = (sort: boolean, filter: boolean) => site.view(table([
    id, text('Kind', '/kind', sort ? { sort: '/order', filter } : { filter }),
  ]));
  const records = [
    { id: 'row a', kind: 'yes', order: 2 },
    { id: 'row b', kind: 'yes', order: 1 },
    { id: 'row c', kind: 'no', order: 0 },
  ];
  const original = makeView(true, true);
  const { rerender } = render(show(original, records));
  const gridRoot = await screen.findByRole('grid');
  const live = mount.mock.results[0]!.value.live;
  fireEvent.click(columns());
  rename('Kind', 'Saved');
  fireEvent.click(columns());
  press(resize('Saved'), 'ArrowRight');
  const savedWidth = resize('Saved').getAttribute('aria-valuenow');
  fireEvent.click(headers()[1]!);
  const dialog = showFilter('Saved');
  const contains = within(dialog).getByRole('searchbox');
  type(contains, 'yes');
  contains.focus();
  scroller().scrollTop = 7;
  expect(rowLabels()).toEqual(['row b', 'row a']);
  expect(document.activeElement).toBe(contains);

  vi.mocked(live.setView).mockClear();
  site.hide(true);
  rerender(show(makeView(false, true), records));
  rerender(show(makeView(true, false), records));
  for (let tick = 1; tick <= 8; tick += 1) {
    rerender(show(original, [{ ...records[0], kind: `tick ${tick}` }, ...records.slice(1)], tick));
  }
  rerender(show(original, records));
  expect(live.update).not.toHaveBeenCalled();
  expect(live.setView).not.toHaveBeenCalled();
  expect(dialog.isConnected).toBe(true);
  site.hide(false);

  expect(dialog.isConnected).toBe(false);
  expect(headers()[1]?.getAttribute('aria-sort')).toBe('none');
  expect(screen.getByRole('button', { name: 'Filter Saved' })).toBeTruthy();
  expect(rowLabels()).toEqual(['row a', 'row b', 'row c']);
  expect(resize('Saved').getAttribute('aria-valuenow')).toBe(savedWidth);
  expect(document.activeElement).toBe(search());
  expect(scroller().scrollTop).toBe(7);
  expect(grid()).toBe(gridRoot);
  expect(mount).toHaveBeenCalledTimes(1);
  expect(live.update).toHaveBeenCalledTimes(1);
});

async function tableWithTemporarilyRemovedNotes(
  mode: typeof hiddenModes[number] = 'closed disclosure',
  notes = text('Notes', '/notes'),
) {
  const site = hideableTable(mode);
  const mount = await watchTableMount();
  const name = text('Name', '/name', { filter: true });
  const records = [
    { name: 'Alpha', notes: 'match first' },
    { name: 'Beta', notes: 'match second' },
    { name: 'Other', notes: 'unrelated' },
  ];
  const original = site.view(table([name, notes]));
  const { rerender } = render(show(original, records));
  const originalGrid = await screen.findByRole('grid');
  const live: ReturnType<RecordsTableFactory>['live'] = mount.mock.results[0]!.value.live;
  return {
    reveal() {
      vi.mocked(live.setView).mockClear();
      site.hide(true);
      rerender(show(site.view(table([name])), records));
      rerender(show(original, records));
      expect(live.update).not.toHaveBeenCalled();
      expect(live.setView).not.toHaveBeenCalled();
      site.hide(false);
    },
    expectOneUpdate() {
      expect(grid()).toBe(originalGrid);
      expect(mount).toHaveBeenCalledTimes(1);
      expect(live.update).toHaveBeenCalledTimes(1);
      expect(vi.mocked(live.update).mock.calls[0]?.[0].columns.map(({ label }) => label))
        .toEqual(['Name', 'Notes']);
    },
  };
}

it.each(['sort heading', 'filter button'] as const)(
  'moves reveal focus from a retired %s to global search even when the ordinal returns',
  async (kind) => {
    const site = await tableWithTemporarilyRemovedNotes(
      'nonpositive geometry', text('Notes', '/notes', { sort: '/notes', filter: true }),
    );
    const control = () => kind === 'sort heading'
      ? screen.getByRole('columnheader', { name: /^Notes\b/ })
      : screen.getByRole('button', { name: 'Filter Notes' });
    const retired = control();
    retired.focus();
    expect(document.activeElement).toBe(retired);
    const globalSearch = search();
    const focusSearch = vi.spyOn(globalSearch, 'focus');
    scroller().scrollTop = 7;

    site.reveal();

    expect(retired.isConnected).toBe(false);
    expect(control()).not.toBe(retired);
    expect(control().tabIndex).toBe(0);
    expect(document.activeElement).toBe(globalSearch);
    expect(focusSearch).toHaveBeenCalledExactlyOnceWith({ preventScroll: true });
    expect(scroller().scrollTop).toBe(7);
    site.expectOneUpdate();
  },
);

it('preserves reveal focus on the active row when only a restored column matches search', async () => {
  const site = await tableWithTemporarilyRemovedNotes();
  type(search(), 'match');
  expect(rowLabels()).toEqual(['Alpha', 'Beta']);
  const active = rows()[1]!;
  fireEvent.click(active);
  expect(document.activeElement).toBe(active);

  site.reveal();

  expect(rowLabels()).toEqual(['Alpha', 'Beta']);
  expect(document.activeElement).toBe(rows()[1]);
  expect(rows()[1]!.tabIndex).toBe(0);
  site.expectOneUpdate();
});

it('preserves reveal focus on an unselected option in a surviving column filter', async () => {
  const site = await tableWithTemporarilyRemovedNotes();
  type(search(), 'match');
  const dialog = showFilter('Name');
  const option = () => within(dialog).getByRole('option', { name: /^Beta\s*1$/ });
  option().focus();
  expect(option().getAttribute('aria-selected')).toBe('false');
  expect(document.activeElement).toBe(option());

  site.reveal();

  expect(screen.getByRole('dialog', { name: 'Filter Name' })).toBe(dialog);
  expect(option().getAttribute('aria-selected')).toBe('false');
  expect(document.activeElement).toBe(option());
  site.expectOneUpdate();
});

it('preserves reveal focus on a chooser control enabled in both visible projections', async () => {
  const site = await tableWithTemporarilyRemovedNotes();
  fireEvent.click(columns());
  const moveDown = chooser().getByRole<HTMLButtonElement>('button', { name: 'Move Name down' });
  expect(moveDown.disabled).toBe(false);
  moveDown.focus();
  expect(document.activeElement).toBe(moveDown);

  site.reveal();

  expect(chooser().getByRole('button', { name: 'Move Name down' })).toBe(moveDown);
  expect(moveDown.disabled).toBe(false);
  expect(document.activeElement).toBe(moveDown);
  site.expectOneUpdate();
});

it.each(['Enter', 'closing the chooser'] as const)(
  'discards a draft on a restored column rather than keeping it with %s',
  async (gesture) => {
    const site = await tableWithTemporarilyRemovedNotes('nonpositive geometry');
    fireEvent.click(columns());
    const dialog = screen.getByRole('dialog', { name: 'Columns' });
    const editNotes = (name: string) => {
      fireEvent.click(chooser().getByRole('button', { name: 'Rename Notes' }));
      const field = chooser().getByRole('textbox', { name: 'Rename Notes' });
      type(field, name);
      return field;
    };
    const draft = editNotes('Draft from the removed column');
    expect(document.activeElement).toBe(draft);
    const finish = (field: HTMLElement) => {
      if (gesture === 'Enter') press(field, 'Enter');
      else fireEvent.click(columns());
    };

    site.reveal();
    site.expectOneUpdate();
    finish(draft);

    expect(headerLabels()).toEqual(['Name', 'Notes']);
    expect(draft.isConnected).toBe(false);
    if (gesture !== 'Enter') fireEvent.click(columns());
    else expect(screen.getByRole('dialog', { name: 'Columns' })).toBe(dialog);
    finish(editNotes('New name'));
    expect(headerLabels()).toEqual(['Name', 'New name']);
  },
);

it.each(['rename', 'reset', 'move', 'show'] as const)(
  'retires the old chooser %s control when its column returns before reveal',
  async (action) => {
    const site = await tableWithTemporarilyRemovedNotes('nonpositive geometry');
    fireEvent.click(columns());
    const dialog = screen.getByRole('dialog', { name: 'Columns' });
    const controls = (label: string) => ({
      rename: within(dialog).getByRole('button', { name: `Rename ${label}` }),
      reset: within(dialog).getByRole('button', { name: `Reset ${label} to Notes` }),
      move: within(dialog).getByRole('button', { name: `Move ${label} up` }),
      show: within(dialog).getByRole('checkbox', { name: label }),
    });
    const activate = (control: HTMLElement) => {
      if (control instanceof HTMLInputElement) {
        control.checked = false;
        fireEvent.change(control);
      } else fireEvent.click(control);
    };
    const read = () => ({
      labels: headerLabels(),
      editing: within(dialog).queryByRole('textbox') !== null,
    });
    rename('Notes', 'Old name');
    const retired = controls('Old name')[action];
    const survivor = within(dialog).getByRole('button', { name: 'Move Name down' });
    survivor.focus();

    site.reveal();
    site.expectOneUpdate();

    expect(screen.getByRole('dialog', { name: 'Columns' })).toBe(dialog);
    expect(document.activeElement).toBe(survivor);
    expect(within(dialog).getByRole('button', { name: 'Move Name down' })).toBe(survivor);
    rename('Notes', 'Current name');
    const current = controls('Current name')[action];
    activate(retired);
    expect(read()).toEqual({ labels: ['Name', 'Current name'], editing: false });
    expect(retired.isConnected).toBe(false);
    expect(current).not.toBe(retired);

    activate(current);
    expect(read()).toEqual({
      rename: { labels: ['Name', 'Current name'], editing: true },
      reset: { labels: ['Name', 'Notes'], editing: false },
      move: { labels: ['Current name', 'Name'], editing: false },
      show: { labels: ['Name'], editing: false },
    }[action]);
  },
);

it.each(['same order', 'order reset'] as const)(
  'discards a resize spanning a hidden column retirement and keeps its neighbor working (%s)',
  async (order) => {
    const site = await tableWithTemporarilyRemovedNotes('nonpositive geometry');
    if (order === 'order reset') {
      fireEvent.click(columns());
      fireEvent.click(chooser().getByRole('button', { name: 'Move Notes up' }));
      fireEvent.click(columns());
      expect(headerLabels()).toEqual(['Notes', 'Name']);
    }
    const retired = resize('Notes');
    const survivor = resize('Name');
    const width = (handle: HTMLElement) => Number(handle.getAttribute('aria-valuenow'));
    const initialWidth = width(retired);
    const survivorWidth = width(survivor);
    const template = () => wrapper().querySelector<HTMLElement>('.records-table')!.style
      .getPropertyValue('--records-template');
    fireEvent.pointerDown(retired, { clientX: 100, pointerId: 1 });
    fireEvent.pointerMove(retired, { clientX: 140, pointerId: 1 });
    expect(template()).toContain(`${initialWidth + 40}px`);
    fireEvent.pointerDown(survivor, { clientX: 50, pointerId: 2 });
    fireEvent.pointerMove(survivor, { clientX: 70, pointerId: 2 });
    survivor.focus();

    site.reveal();
    site.expectOneUpdate();

    const current = resize('Notes');
    fireEvent.pointerMove(retired, { clientX: 180, pointerId: 1 });
    expect(template()).not.toContain(`${initialWidth + 80}px`);
    fireEvent.pointerUp(retired, { clientX: 180, pointerId: 1 });
    press(retired, 'ArrowRight');
    expect(width(current)).toBe(initialWidth);
    expect(retired.isConnected).toBe(false);
    expect(resize('Name')).toBe(survivor);
    expect(document.activeElement).toBe(survivor);
    fireEvent.pointerUp(survivor, { clientX: 70, pointerId: 2 });
    expect(width(survivor)).toBe(survivorWidth + 20);

    fireEvent.pointerDown(current, { clientX: 100, pointerId: 3 });
    fireEvent.pointerMove(current, { clientX: 125, pointerId: 3 });
    fireEvent.pointerUp(current, { clientX: 125, pointerId: 3 });
    expect(width(current)).toBe(initialWidth + 25);
  },
);

it('keeps the live table, controls, scroll and focus across unchanged records, clock and zone updates', async () => {
  viewport();
  const handle = await watchTableMount();
  const view = table([
    text('ID', '/id', { filter: true, sort: '/id' }),
    { label: 'Age', cell: { node: 'time', value: '/epoch' } },
    { label: 'When', cell: { node: 'time', value: '/epoch', format: 'datetime' } },
  ]);
  const records = [{ id: 'row', epoch: 0, unused: 1 }, { id: 'skip', epoch: 0, unused: 2 }];
  const { rerender } = render(show(view, records, 59_999));
  const gridRoot = await screen.findByRole('grid');
  const live = handle.mock.results[0]!.value.live;
  const dialog = showFilter('ID');
  const contains = within(dialog).getByRole('searchbox');
  contains.focus();
  type(contains, 'row');
  scroller().scrollTop = 7;
  const times = () => [...gridRoot.querySelectorAll('time')].map((time) => time.textContent);
  expect(times()).toEqual(['just now', '1970-01-01 00:00']);
  const original = rows()[0];
  rerender(show(view, records.map((record) => ({ ...record, unused: 3 })), 59_999));
  expect(live.update).not.toHaveBeenCalled();
  expect(rows()[0]).toBe(original);
  rerender(show(view, records, 60_000));
  expect(times()).toEqual(['1 min ago', '1970-01-01 00:00']);
  rerender(show(view, records, 60_000, -60));
  expect(times()).toEqual(['1 min ago', '1969-12-31 23:00']);
  expect(live.update).toHaveBeenCalledTimes(2);
  expect(handle).toHaveBeenCalledTimes(1);
  expect(grid()).toBe(gridRoot);
  expect(document.activeElement).toBe(contains);
  expect(within(dialog).getByRole<HTMLInputElement>('searchbox').value).toBe('row');
  expect(scroller().scrollTop).toBe(7);
  expect(rowLabels()).toEqual(['row']);
});

it('does not dispatch authored visibility actions on mount, relative-time repaint or retirement', async () => {
  viewport();
  const interaction = gestures();
  const visibility = {
    appear: { do: [{ type: 'set_state', key: 'seen', value: 'yes' }] },
    disappear: { do: [{ type: 'refresh' }] },
  } satisfies NonNullable<TableNode['on']>;
  const view: TableNode = {
    node: 'table',
    on: { ...visibility, click: [{ type: 'copy', value: 'row' }] },
    columns: [{ label: 'Age', cell: { node: 'time', value: '/epoch', on: visibility } }],
  };
  const records = [{ epoch: 0 }];
  const draw = (nowMs: number) =>
    <View view={view} records={records} nowMs={nowMs} zone={0} interaction={interaction} />;
  const { rerender, unmount } = render(draw(59_999));
  const root = await screen.findByRole('grid');
  expect(root.querySelector('time')?.textContent).toBe('just now');
  expect(interaction.send).not.toHaveBeenCalled();

  rerender(draw(60_000));
  expect(grid()).toBe(root);
  expect(root.querySelector('time')?.textContent).toBe('1 min ago');
  expect(interaction.send).not.toHaveBeenCalled();

  fireEvent.click(activeRow());
  const request = { kind: 'actions', trigger: { kind: 'click' }, actions: copy('row') };
  expect(interaction.send).toHaveBeenCalledExactlyOnceWith(request);
  unmount();
  expect(root.isConnected).toBe(false);
  expect(interaction.send).toHaveBeenCalledExactlyOnceWith(request);
});

it('ignores all authored row and cell gestures while allowing native direct-gesture copy of shown text', async () => {
  viewport();
  const writeText = vi.fn().mockResolvedValue(undefined);
  vi.stubGlobal('navigator', { clipboard: { writeText } });
  vi.stubGlobal('IntersectionObserver', vi.fn());
  const open = vi.spyOn(window, 'open').mockReturnValue(null);
  const dispatch = vi.spyOn(window, 'dispatchEvent');
  const actions = [
    { type: 'select', value: '/private' },
    { type: 'open_url', url: '/url' },
    { type: 'copy', value: '/private' },
    { type: 'set_state', key: 'clicked', value: '/private' },
    { type: 'refresh' },
  ];
  const on = {
    click: actions, double_click: actions, context_menu: actions, key: { Enter: actions, 'Ctrl+c': actions },
    appear: { do: actions.slice(3) }, disappear: { do: actions.slice(3) },
  };
  const tableNode = { node: 'table', paging: 'infinite', on, columns: [
    { label: 'Link', cell: { node: 'link', label: '/value', url: '/url' } },
    { label: UNSAFE, filter: true, sort: '/value', cell: { node: 'text', value: '/value', on } },
    { label: 'Badge', cell: { node: 'badge', value: '/value', on } },
    { label: 'Chips', cell: { node: 'chips', value: '/chips', on } },
    { label: 'Time', cell: { node: 'time', value: '/epoch', on } },
  ] };
  const view = { node: 'stack', children: [tableNode, { node: 'markdown', value: '/body' }] };
  const source = 'A [reference](https://example.test/docs)';
  const records = [{
    value: UNSAFE, chips: ['one', '<b>two</b>'], epoch: 0,
    url: 'https://example.test/private', private: 'not clipboard text', body: source,
  }];
  const { unmount } = render(show(view, records));
  await screen.findByRole('grid');
  const marker = await screen.findByRole('link', { name: 'reference' });
  expect(marker.getAttribute('data-combine-open-url')).toBe('https://example.test/docs');
  const row = rows()[0]!;
  const gestures = (element: Element) => {
    fireEvent.click(element);
    fireEvent.doubleClick(element);
    fireEvent.contextMenu(element);
    press(element, 'Enter');
  };
  gestures(row);
  for (const cell of within(row).getAllByRole('gridcell')) gestures(cell.firstElementChild!);
  gestures(marker);
  expect(writeText).not.toHaveBeenCalled();
  press(resize(UNSAFE), 'Enter');
  fireEvent.click(headers()[1]!);
  const dialog = showFilter(UNSAFE);
  type(within(dialog).getByRole('searchbox'), UNSAFE);
  type(search(), UNSAFE);
  fireEvent.click(columns());
  fireEvent.click(chooser().getByRole('checkbox', { name: `${UNSAFE} · filtered` }));
  fireEvent.click(columns());
  expect(rows()[0]).not.toBe(row);
  gestures(rows()[0]!);
  expect(document.activeElement).toBe(rows()[0]);
  expect(fireEvent.keyDown(rows()[0]!, { key: 'c', ctrlKey: true })).toBe(false);
  expect(writeText).toHaveBeenCalledExactlyOnceWith(`${UNSAFE}\t${UNSAFE}\tone, <b>two</b>\tjust now`);
  expect(wrapper().querySelector('img,b,[href],[onclick],[data-combine-open-url],.records-row-link')).toBeNull();
  expect(wrapper().innerHTML).not.toContain('private');
  unmount();
  expect(open).not.toHaveBeenCalled();
  expect(dispatch).not.toHaveBeenCalled();
  expect(IntersectionObserver).not.toHaveBeenCalled();
  expect(vi.mocked(renderSource).mock.calls).toEqual([['markdown', source]]);
});

it('uses the first bound table pointer at step 3, ahead of a known Markdown error', async () => {
  viewport();
  let rejectLoad!: (reason: Error) => void;
  vi.mocked(loadRecordsTable).mockImplementation(
    () => new Promise((_resolve, reject) => { rejectLoad = reject; }),
  );
  vi.mocked(renderSource).mockResolvedValue({ ok: false, error: { message: UNSAFE } });
  const nested = table([text('Value', '/value')]);
  const view = { node: 'stack', children: [
    { node: 'markdown', value: 'failed' },
    { node: 'list', item: { ...nested, items: '/items' } },
    nested,
  ] };
  const { rerender } = render(show(view, [{ items: [{ value: 'inside' }], value: 'outside' }]));
  const alert = await screen.findByRole('alert');
  expect(alert.textContent).toBe(`Step 3/children/0/text: Markdown: ${UNSAFE}`);
  await act(() => rejectLoad(new Error('implementation error must stay private')));
  expect(screen.getByRole('alert').textContent)
    .toBe('Step 3/children/1/items/0/item: The records table renderer is not available.');
  expect(screen.queryByTestId('view-table')).toBeNull();
  expect(screen.queryByText('Default renderer')).toBeNull();
  rerender(show(nested, []));
  const rootAlert = screen.getByRole('alert');
  expect(rootAlert.querySelector('code')?.textContent).toBe('"" (root)');
});

it('ignores a retired table-load rejection, including while a new table load is pending', async () => {
  viewport();
  const actual = await vi.importActual<typeof import('../../../src/renderers/lazy')>('../../../src/renderers/lazy');
  const factory = await actual.loadRecordsTable();
  let rejectFirst!: (error: Error) => void;
  let finishSecond!: (next: RecordsTableFactory) => void;
  vi.mocked(loadRecordsTable)
    .mockImplementationOnce(() => new Promise((_resolve, reject) => { rejectFirst = reject; }))
    .mockImplementationOnce(() => new Promise((resolve) => { finishSecond = resolve; }));
  const view = table([text('Value', '/value')]);
  const { rerender } = render(show(view, [{ value: 'Before' }]));
  rerender(show({}, []));
  expect(screen.getByText('Default renderer')).toBeTruthy();
  rerender(show(view, [{ value: 'Current' }]));
  await act(() => rejectFirst(new Error('late failure')));
  expect(screen.queryByRole('alert')).toBeNull();
  expect(screen.getByRole('status').textContent).toBe('Loading table…');
  await act(() => finishSecond(factory));
  expect(rowLabels()).toEqual(['Current']);
});

/** A table that each new draw replaces, keeping what a panel keeps: its layout and position. */
function replaceable(first: readonly number[], held: number) {
  geometry({ height: 112 });
  const kept = panelSites();
  const interaction = gestures({ pointer: '/n', held, canClear: () => true });
  let draws = 0;
  const drawn = (numbers: readonly number[]) => {
    const records = numbers.map((n) => ({ n, name: `Item ${n}` }));
    return (
      <>
        <button type="button">Elsewhere</button>
        <View key={draws} view={table([text('Name', '/name', { sort: '/n' })])} records={records} nowMs={0} zone={0}
          interaction={interaction} sites={kept.view((at) => records[Number(at.slice(1))]?.name ?? null)} />
      </>
    );
  };
  const view = render(drawn(first));
  return {
    async replace(numbers: readonly number[]) {
      draws += 1;
      view.rerender(drawn(numbers));
      await screen.findByRole('grid');
    },
  };
}

const range = (from: number, to: number) => Array.from({ length: to - from }, (_, i) => from + i);
/** How far below the header the named row starts. */
const offsetOf = (name: string) => {
  const row = rows().find((candidate) => candidate.textContent === name);
  return row === undefined ? undefined : parseFloat(row.style.top) - scroller().scrollTop;
};
/** Scrolls so that the named row starts 10 px above the header's lower edge. */
function readFrom(position: number, name: string) {
  scroll(position * 28 + 10);
  expect(offsetOf(name)).toBe(-10);
}

it.each([
  { order: 'unsorted', clicks: 0, position: 40 },
  { order: 'sorted', clicks: 2, position: 59 },
])('keeps the reading position across a replacement ($order)', async ({ clicks, position }) => {
  const site = replaceable(range(0, 100), 2);
  await screen.findByRole('grid');
  for (let i = 0; i < clicks; i += 1) fireEvent.click(headers()[0]!);
  readFrom(position, 'Item 40');
  const elsewhere = screen.getByRole('button', { name: 'Elsewhere' });
  elsewhere.focus();

  await site.replace([...range(0, 100), ...range(200, 230)].reverse());

  expect(offsetOf('Item 40')).toBe(-10);
  expect(offsetOf('Item 2')).toBeUndefined();
  expect(document.activeElement).toBe(elsewhere);
});

it.each([
  { order: 'unsorted', clicks: 0, position: 40, below: 'Item 41' },
  { order: 'sorted', clicks: 2, position: 59, below: 'Item 39' },
])('keeps the reading position across two replacements with no user action ($order)', async (
  { clicks, position, below },
) => {
  const site = replaceable(range(0, 100), 2);
  await screen.findByRole('grid');
  for (let i = 0; i < clicks; i += 1) fireEvent.click(headers()[0]!);
  readFrom(position, 'Item 40');

  await site.replace(range(0, 100).filter((n) => n !== 40));
  expect(offsetOf(below)).toBe(-10);

  // The row that left comes back far from where it was.
  await site.replace([...range(200, 210), ...range(0, 100).filter((n) => n !== 40), 40]);
  expect(offsetOf(below)).toBe(-10);
});

it('keeps a selected row that was in view at its offset', async () => {
  const site = replaceable(range(0, 100), 41);
  await screen.findByRole('grid');
  scroll(40 * 28);
  expect(offsetOf('Item 41')).toBe(28);

  await site.replace([...range(0, 41), ...range(200, 205), ...range(41, 100)]);

  expect(offsetOf('Item 41')).toBe(28);
});

/** A stored entry as it arrives from the client state, after the table it is for was drawn. */
const lateState = (path: string, table?: object) => ({
  version: 1,
  kind: null,
  sites: {
    [path]: {
      ...(table === undefined ? {} : { table }),
      sort: { id: path === '' ? 'view-column-0' : 'name', descending: true },
      query: 'Item 0',
      place: { key: 'Item 020', index: 0, offset: -10, left: 0 },
    },
  },
});

const numbered = range(1, 41).map((n) => ({ name: `Item ${String(n).padStart(3, '0')}` }));

/** A drawn table of 40 rows over an empty memory, and how late state reaches it. */
async function drawnBeforeState(kind: 'View' | 'native') {
  geometry({ height: 112 });
  const kept = panelSites();
  if (kind === 'View') {
    const keys = (at: string) => numbered[Number(at.slice(1))]?.name ?? null;
    // With an interaction, as the app's tables have, a commit also syncs the selection.
    const interaction = gestures({ pointer: '/name', canClear: () => true });
    const drawn = (sites: ReturnType<typeof kept.view>) => (
      <View view={table([text('Name', '/name', { sort: '/name' }), text('Other', '/name')])} records={numbered}
        nowMs={0} zone={0} interaction={interaction} sites={sites} />
    );
    const view = render(drawn(kept.view(keys)));
    await screen.findByRole('grid');
    return (stored: unknown) => {
      kept.panel.seed(stored);
      view.rerender(drawn(kept.view(keys)));
    };
  }
  const session = new TableSession<DocumentFragment>(() => undefined);
  const live = drawTable(
    [{ id: 'name', label: 'Name', kind: 'text' }],
    numbered.map(({ name }) => ({ url: null, cells: [{ kind: 'text', text: name, time: null, state: null, detail: '' }] })),
    {
      keys: numbered.map(({ name }) => name), nowMs: 0, onOpen: () => undefined, session,
      memory: kept.panel.site(null, 'records'),
    },
  );
  const fragment = document.createDocumentFragment();
  session.bind(fragment);
  // The wrapper a View table has, for the helpers that find the scroller.
  const host = document.body.appendChild(document.createElement('div'));
  host.dataset.testid = 'view-table';
  const wrapped = host.appendChild(document.createElement('div'));
  wrapped.className = 'combine-records';
  wrapped.append(live.root);
  session.present(fragment);
  session.settle();
  return (stored: unknown) => {
    kept.panel.seed(stored);
    session.reseed();
  };
}

it.each(['View', 'native'] as const)('a_drawn_table_takes_late_state_unless_changed (%s table)', async (kind) => {
  const path = kind === 'View' ? '' : 'records';
  const hidden = kind === 'View' ? { version: 1, hidden: ['view-column-1'] } : undefined;
  const sorted = () => headers()[0]!.getAttribute('aria-sort');

  const arrive = await drawnBeforeState(kind);
  act(() => arrive(lateState(path, hidden)));
  expect(sorted()).toBe('descending');
  expect(search().value).toBe('Item 0');
  expect(offsetOf('Item 020')).toBe(-10);
  if (kind === 'View') expect(headerLabels()).toEqual(['Name']);
  document.body.replaceChildren();
});

it.each(['View', 'native'] as const)('a_drawn_table_keeps_what_the_user_changed_under_late_state (%s table)', async (kind) => {
  const path = kind === 'View' ? '' : 'records';
  const arrive = await drawnBeforeState(kind);
  type(search(), 'Item');
  scroll(5 * 28);
  act(() => arrive(lateState(path)));
  expect(search().value).toBe('Item');
  expect(headers()[0]!.getAttribute('aria-sort')).toBe('none');
  expect(scroller().scrollTop).toBe(5 * 28);
  document.body.replaceChildren();
});

it('a_native_table_taking_another_kinds_site_is_not_returning_to_its_place', () => {
  geometry({ height: 112 });
  const late = lateState('records');
  const kept = panelSites({ ...late, kind: 'other' });
  // While rows arrive, finding a row doesn't end a return: only the adoption does here.
  kept.panel.pending = 'arriving';
  const columns = [{ id: 'name', label: 'Name', kind: 'text' as const }];
  const data = numbered.map(({ name }) => (
    { url: null, cells: [{ kind: 'text' as const, text: name, time: null, state: null, detail: '' }] }
  ));
  const keys = numbered.map(({ name }) => name);
  const live = drawTable(columns, data, { keys, nowMs: 0, onOpen: () => undefined, memory: kept.panel.site(null, 'records') });
  document.body.append(live.root);
  live.settle();
  const other = kept.panel.site('other', 'records');
  expect(other.returning()).toBe(true);

  live.update({ columns, rows: data, keys, nowMs: 0, memory: other });

  expect(other.returning()).toBe(false);
  expect(live.scroller.scrollTop).toBe(0);
  live.dispose();
  live.root.remove();
});

it('late_state_that_resorts_a_waiting_table_does_not_scroll_to_the_held_row', async () => {
  geometry({ height: 112 });
  const kept = panelSites();
  kept.panel.pending = 'arriving';
  const interaction = gestures({ pointer: '/name', held: 'Item 015', canClear: () => true });
  const drawn = () => (
    <View view={table([text('Name', '/name', { sort: '/name' })])} records={numbered} nowMs={0} zone={0}
      interaction={interaction} sites={kept.view((at) => numbered[Number(at.slice(1))]?.name ?? null)} />
  );
  const view = render(drawn());
  await screen.findByRole('grid');
  // The untouched table shows the held row, unsorted.
  const revealed = scroller().scrollTop;
  expect(revealed).toBeGreaterThan(0);
  const late = lateState('');
  late.sites['']!.place.key = 'Item 999';
  late.sites['']!.query = '';
  act(() => {
    kept.panel.seed(late);
    view.rerender(drawn());
  });
  expect(headers()[0]!.getAttribute('aria-sort')).toBe('descending');
  expect(scroller().scrollTop).toBe(revealed);
});

it('keeps how a table in a list row was left by the key of the row, or its place without one', async () => {
  viewport();
  const view = { node: 'list', item: { ...table([text('Name', '/name', { sort: '/name' })]), items: '/entries' } };
  const kept = panelSites();
  const shownAs = (draw: number, ids: readonly string[], keyed: boolean) => (
    <View key={draw} view={view} nowMs={0} zone={0}
      records={ids.map((id) => ({ id, entries: [{ name: `${id} one` }, { name: `${id} two` }] }))}
      sites={kept.view((at) => (keyed ? ids[Number(at.slice(1))]! : null))} />
  );
  const queries = () => screen.getAllByRole<HTMLInputElement>('searchbox', { name: 'Filter rows' }).map((box) => box.value);
  const { rerender } = render(shownAs(1, ['a', 'b'], true));
  await waitFor(() => expect(queries()).toEqual(['', '']));
  fireEvent.input(screen.getAllByRole('searchbox', { name: 'Filter rows' })[0]!, { target: { value: 'one' } });
  rerender(shownAs(2, ['new', 'a', 'b'], true));
  await waitFor(() => expect(queries()).toEqual(['', 'one', '']));
  // Rows without a key can only be told by their place.
  rerender(shownAs(3, ['a', 'b'], false));
  await waitFor(() => expect(queries()).toEqual(['', '']));
  fireEvent.input(screen.getAllByRole('searchbox', { name: 'Filter rows' })[1]!, { target: { value: 'two' } });
  rerender(shownAs(4, ['new', 'a', 'b'], false));
  await waitFor(() => expect(queries()).toEqual(['', 'two', '']));
});
