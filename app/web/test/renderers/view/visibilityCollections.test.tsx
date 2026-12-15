import { act, fireEvent, render, screen, within } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import { parseDecimalU64 } from '../../../src/model/ids';
import type { KindDraw } from '../../../src/panels/dataPanelMachine';
import { KindResultView } from '../../../src/panels/KindResultView';
import type { KindViewActions } from '../../../src/panels/KindResultView';
import { loadRecordsTable } from '../../../src/renderers/lazy';
import { View } from '../../../src/renderers/view/View';
import type { ViewInteraction, ViewVisibilityActions } from '../../../src/renderers/view/viewInteraction';
import { installIntersectionObserver } from '../../support/fakeIntersectionObserver';
import { FakeResizeObserver } from '../../support/terminalDom';

afterEach(() => {
  vi.restoreAllMocks();
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

const ROW = 28;
const HEIGHT = 4 * ROW;
const key = 'visible';
const state = (value: string) => ({ type: 'set_state', key, value });
const appear = { kind: 'appear' };
const on = (value: string, dwell_ms = 0, threshold = 0.5) => ({
  appear: { do: [state(value)], dwell_ms, threshold },
});

function setup() {
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout', 'performance'] });
  vi.stubGlobal('ResizeObserver', FakeResizeObserver);
  vi.spyOn(HTMLElement.prototype, 'clientWidth', 'get').mockReturnValue(640);
  vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockReturnValue(HEIGHT);
  const io = installIntersectionObserver();
  const send = vi.fn<ViewVisibilityActions['send']>();
  const gesture = vi.fn();
  const interaction = { enabled: () => true, send: gesture, visibility: { enabled: () => true, send } };
  return {
    io, interaction, send, gesture,
    async frame() { await act(async () => {}); await act(async () => io.frame()); },
    advance: (ms: number) => act(async () => vi.advanceTimersByTimeAsync(ms)),
  };
}

function show(view: unknown, records: readonly unknown[], interaction: ViewInteraction, nowMs = 0) {
  return <View view={view} records={records} nowMs={nowMs} zone={0} interaction={interaction} />;
}

it('samples nested list rows and descendants through their native clipping, not overscan or retained focus', async () => {
  const { io, interaction, send, frame, advance } = setup();
  const view = {
    node: 'list', on: on('outer {/name}'), item: {
      node: 'list', items: '/children', on: on('inner {/name}', 0, 1), item: {
        node: 'text', value: '/name', on: on('piece {/name}', 0, 1),
      },
    },
  };
  const records = Array.from({ length: 50 }, (_, i) => ({
    name: `group ${i}`, children: [{ name: `child ${i}` }],
  }));
  render(show(view, records, interaction));
  await frame();
  const outer = screen.getAllByTestId('view-list')[0]!;
  const row = (index: number) => outer.querySelector<HTMLElement>(`:scope > ul > li[data-view-index="${index}"]`)!;
  const first = row(0);
  const inner = within(first).getByTestId('view-list-row');
  const piece = within(inner).getByTestId('view-piece-text');
  const overscan = row(8);
  expect(io.isObserved(overscan)).toBe(true);
  first.focus();
  io.sample(first, 1);
  io.sample(inner, 0.8);
  io.sample(piece, 0.8);
  await frame();
  expect(send).toHaveBeenCalledExactlyOnceWith(appear, [state('outer group 0')]);

  io.sample(first, 0);
  outer.scrollTop = 30 * ROW;
  fireEvent.scroll(outer);
  await advance(100);
  await frame();
  expect(first.isConnected).toBe(true);
  expect(document.activeElement).toBe(first);
  expect(overscan.isConnected).toBe(false);
  expect(io.isObserved(overscan)).toBe(false);
  expect(send).toHaveBeenCalledTimes(1);

  const shown = row(30);
  const child = within(shown).getByTestId('view-list-row');
  io.sample(shown, 1);
  io.sample(child, 1);
  io.sample(within(child).getByTestId('view-piece-text'), 1);
  await frame();
  expect(send.mock.calls.slice(1)).toEqual(expect.arrayContaining(
    ['outer group 30', 'inner child 30', 'piece child 30'].map((value) => [appear, [state(value)]]),
  ));
  expect(send).toHaveBeenCalledTimes(4);
});

it('keeps scroll quiet when a virtual window mounts the first authored site in a nested list', async () => {
  const { io, interaction, send, frame, advance } = setup();
  const view = {
    node: 'list', item: {
      node: 'list', items: '/children', on: on('inner {/name}', 0, 0),
      item: { node: 'text', value: '/name' },
    },
  };
  const records = Array.from({ length: 60 }, (_, index) => ({
    children: index === 40 ? [{ name: 'visible child' }] : [],
  }));
  const { unmount } = render(show(view, records, interaction));
  await frame();
  expect(io.observers).toHaveLength(0);
  const outer = screen.getAllByTestId('view-list')[0]!;
  expect(within(outer).queryByText('visible child')).toBeNull();
  outer.scrollTop = 40 * ROW;
  fireEvent.scroll(outer);
  await frame();
  const outerRow = outer.querySelector('[data-view-at="/40"]')!;
  const childRow = within(outerRow as HTMLElement).getByTestId('view-list-row');
  expect(io.isObserved(childRow)).toBe(true);
  io.sample(childRow, 1);
  await frame();
  await advance(99);
  await frame();
  expect(send).not.toHaveBeenCalled();
  await advance(1);
  expect(send).not.toHaveBeenCalled();
  await frame();
  expect(send).toHaveBeenCalledExactlyOnceWith(appear, [state('inner visible child')]);
  unmount();
  expect(io.isObserved(childRow)).toBe(false);
});

it('drops old list dwell on rebind and on virtual eviction of the row and its descendant', async () => {
  const { io, interaction, send, frame, advance } = setup();
  const view = { node: 'list', on: on('row {/name}', 160), item: {
    node: 'text', value: 'same paint', on: on('piece {/name}', 160),
  } };
  const records = Array.from({ length: 70 }, (_, i) => ({ name: `${i}` }));
  const { rerender } = render(show(view, records, interaction));
  await frame();
  const list = screen.getByTestId('view-list');
  const atOne = () => list.querySelector<HTMLElement>('[data-view-at="/1"]')!;
  const oldRow = atOne();
  const oldPiece = within(oldRow).getByTestId('view-piece-text');
  io.sample(oldRow, 1);
  io.sample(oldPiece, 1);
  await frame();
  await advance(120);
  const rebound = records.map((record, i) => i === 1 ? { name: 'rebound' } : record);
  rerender(show(view, rebound, interaction));
  await frame();
  expect(atOne()).toBe(oldRow);
  expect(within(oldRow).getByTestId('view-piece-text')).toBe(oldPiece);
  await advance(40);
  await frame();
  expect(send).not.toHaveBeenCalled();
  list.scrollTop = 44 * ROW;
  fireEvent.scroll(list);
  await frame();
  expect(oldRow.isConnected).toBe(false);
  expect(io.isObserved(oldRow)).toBe(false);
  expect(io.isObserved(oldPiece)).toBe(false);
  await advance(200);
  await frame();
  expect(send).not.toHaveBeenCalled();

  list.scrollTop = 0;
  fireEvent.scroll(list);
  await frame();
  const newRow = atOne();
  expect(newRow).not.toBe(oldRow);
  io.sample(newRow, 1);
  io.sample(within(newRow).getByTestId('view-piece-text'), 1);
  await frame();
  await advance(160);
  await frame();
  expect(send.mock.calls).toEqual(expect.arrayContaining(
    ['row rebound', 'piece rebound'].map((value) => [appear, [state(value)]]),
  ));
  expect(send).toHaveBeenCalledTimes(2);
});

it('keeps table row ownership through sort and keyboard, and retires filtered rows before late samples', async () => {
  await loadRecordsTable();
  const { io, interaction, gesture, send, frame } = setup();
  const view = {
    node: 'table', on: { ...on('row {/name}'), click: [{ type: 'copy', value: '/name' }] },
    columns: [{ label: 'Name', cell: { node: 'text', value: '/name' }, sort: '/rank', filter: true }],
  };
  render(show(view, [{ name: 'drop', rank: 2 }, { name: 'keep', rank: 1 }], interaction));
  await frame();
  const rows = () => screen.getAllByTestId('view-table-row');
  const [drop, keep] = rows();
  io.sample(keep!, 1);
  await frame();
  expect(send).toHaveBeenCalledExactlyOnceWith(appear, [state('row keep')]);

  fireEvent.click(screen.getByRole('columnheader', { name: /Name/ }));
  expect(rows()).toEqual([keep, drop]);
  keep!.focus();
  fireEvent.keyDown(keep!, { key: 'ArrowDown' });
  expect(document.activeElement).toBe(drop);
  fireEvent.keyDown(drop!, { key: 'Enter' });
  expect(gesture).toHaveBeenCalledExactlyOnceWith({
    kind: 'actions', trigger: { kind: 'key', key: 'Enter' }, actions: [{ type: 'copy', value: 'drop' }],
  });
  io.sample(drop!, 1);
  const pool = io.observers[0]!;
  pool.queueFrame();
  const late = pool.takeRecords();
  fireEvent.input(screen.getByRole('searchbox', { name: 'Filter rows' }), { target: { value: 'keep' } });
  expect(rows()).toEqual([keep]);
  expect(drop!.isConnected).toBe(false);
  pool.deliver(late);
  await frame();
  expect(io.isObserved(drop!)).toBe(false);
  expect(io.isObserved(keep!)).toBe(true);
  expect(send).toHaveBeenCalledTimes(1);
});

it('keeps row and cell latches across a clock repaint but retires exact bindings on same-element reuse', async () => {
  await loadRecordsTable();
  const { io, interaction, send, frame, advance } = setup();
  const view = {
    node: 'table', on: on('row {/receipt}', 100), columns: [
      { label: 'Age', cell: { node: 'time', value: '/at', on: on('cell {/receipt}', 100) } },
    ],
  };
  const record = { at: 0, receipt: 'first' };
  const { rerender } = render(show(view, [record], interaction));
  const row = () => screen.getByTestId('view-table-row');
  const piece = () => within(row()).getByTestId('view-piece-time');
  await frame();
  const originalRow = row();
  const originalCell = piece();
  io.sample(originalRow, 1);
  io.sample(originalCell, 1);
  await frame();
  await advance(100);
  await frame();
  expect(send.mock.calls).toEqual(expect.arrayContaining(['row first', 'cell first'].map((v) => [appear, [state(v)]])));
  expect(send).toHaveBeenCalledTimes(2);

  record.receipt = 'latest';
  rerender(show(view, [record], interaction, 60_000));
  expect(row()).not.toBe(originalRow);
  expect(piece()).not.toBe(originalCell);
  expect(io.isObserved(originalCell)).toBe(false);
  io.sample(row(), 1);
  io.sample(piece(), 1);
  await frame();
  await advance(100);
  await frame();
  expect(send).toHaveBeenCalledTimes(2);

  io.sample(row(), 0);
  io.sample(piece(), 0);
  await frame();
  io.sample(row(), 1);
  io.sample(piece(), 1);
  await frame();
  await advance(50);
  const retained = piece();
  rerender(show(view, [{ ...record, receipt: 'next record' }], interaction, 60_000));
  expect(piece()).toBe(retained);
  await frame();
  await advance(50);
  await frame();
  expect(send).toHaveBeenCalledTimes(2);
  await advance(50);
  await frame();
  expect(send.mock.calls.slice(2)).toEqual(expect.arrayContaining(
    ['row next record', 'cell next record'].map((v) => [appear, [state(v)]]),
  ));
  expect(send).toHaveBeenCalledTimes(4);
});

it('rechecks row and cell eligibility on KindResultView session commits without repainting the table', async () => {
  await loadRecordsTable();
  const { io, frame } = setup();
  const view = {
    node: 'table', on: on('row {/name}'), columns: [
      { label: 'Name', cell: { node: 'text', value: '/name', on: on('cell {/name}') } },
    ],
  };
  const records = [{ name: 'stable' }];
  const zero = parseDecimalU64('0');
  const draw: KindDraw = {
    token: 1, kind: { hash: 'kind', definition: { view } },
    content: {
      space: '/work', panel: 'panel', resultId: parseDecimalU64('1'),
      descriptorHash: 'descriptor', kindHash: 'kind',
      descriptor: { recordType: 'example', columns: null, xAxis: null },
      result: { records, errors: [], asOf: null }, appended: zero, linesDropped: zero,
    },
  };
  const setState = vi.fn();
  let connected = false;
  const actions: KindViewActions = {
    isShown: () => true, readSession: () => connected ? { setState } : null,
  };
  const openUrlPort = { openUrl: vi.fn() };
  const onPrepared = vi.fn();
  function kind() {
    return <KindResultView
      draw={draw} records={records} preparing={false} visible greyed={!connected}
      actions={actions} openUrlPort={openUrlPort} onPrepared={onPrepared}
    />;
  }
  const commit = () => act(async () => {});
  const { rerender } = render(kind());
  await commit();
  const row = screen.getByTestId('view-table-row');
  const cell = within(row).getByTestId('view-piece-text');
  const expectSites = (observed: boolean) => {
    expect(screen.getByTestId('view-table-row')).toBe(row);
    expect(within(row).getByTestId('view-piece-text')).toBe(cell);
    expect(io.isObserved(row)).toBe(observed);
    expect(io.isObserved(cell)).toBe(observed);
  };
  expectSites(false);
  io.sample(row, 1);
  io.sample(cell, 1);
  await frame();
  expect(setState).not.toHaveBeenCalled();

  connected = true;
  rerender(kind());
  await commit();
  expectSites(true);
  expect(setState).not.toHaveBeenCalled();
  await frame();
  const firstAppearance = [[key, 'row stable', appear], [key, 'cell stable', appear]];
  expect(setState.mock.calls).toEqual(expect.arrayContaining(firstAppearance));
  expect(setState).toHaveBeenCalledTimes(2);

  const previous = io.observers.find(({ targets }) => targets.has(row))!;
  io.sample(row, 0);
  io.sample(cell, 0);
  previous.queueFrame();
  io.sample(row, 1);
  io.sample(cell, 1);
  previous.queueFrame();
  const late = previous.takeRecords();
  connected = false;
  rerender(kind());
  await commit();
  expectSites(false);
  previous.deliver(late);
  await frame();
  expect(setState).toHaveBeenCalledTimes(2);

  connected = true;
  rerender(kind());
  await commit();
  expectSites(true);
  previous.deliver(late);
  await commit();
  expect(setState).toHaveBeenCalledTimes(2);
  await frame();
  expect(setState.mock.calls.slice(2)).toEqual(expect.arrayContaining(firstAppearance));
  expect(setState).toHaveBeenCalledTimes(4);
});
