import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { MARK_MS } from '../../src/model/changedValues';
import { type JsonObject, parseDescriptor, tableColumns, tableRow } from '../../src/model/records';
import type { TableDraw } from '../../src/model/tableSession';
import { rowIdentities } from '../../src/model/tableView';
import { ChangedMarks } from '../../src/renderers/changedMarks';
import { drawTable, ROW_HEIGHT, type LiveTable } from '../../src/renderers/records/table';
import { rowBoxes } from '../support/rowBoxes';

const START = Date.parse('2026-12-01T12:00:00Z');
const MINUTE = 60_000;
const COLUMNS = [
  { id: 'name', label: 'Name', type: 'text' },
  { id: 'state', label: 'State', type: 'text', highlight: true },
];

function drawOf(records: JsonObject[]): TableDraw {
  const descriptor = parseDescriptor({ record_type: 'combine/row@1', columns: COLUMNS })!;
  const columns = tableColumns(descriptor, records);
  const rows = records.map((record) => tableRow(descriptor, columns, record));
  return {
    columns, rows, keys: rowIdentities(records, rows), nowMs: Date.now(),
    source: { recordType: 'combine/row@1', records },
  };
}

const rows = (n: number, state: (i: number) => string): JsonObject[] =>
  Array.from({ length: n }, (_, i) => ({ key: `k${i}`, cells: { name: `item ${i}`, state: state(i) } }));

let hidden = false;

beforeEach(() => {
  vi.useFakeTimers({ now: START });
  hidden = false;
  vi.spyOn(document, 'hidden', 'get').mockImplementation(() => hidden);
});
afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
  document.body.replaceChildren();
});

/** A table with its marks, in a scroller with room for `room` rows below the header. */
function mount(records: JsonObject[], room = 30) {
  rowBoxes((room + 1) * ROW_HEIGHT);
  const first = drawOf(records);
  const table: LiveTable = drawTable(first.columns, first.rows, {
    onOpen: () => undefined, nowMs: START, keys: first.keys, source: first.source,
  });
  document.body.append(table.root);
  const marks = new ChangedMarks(() => table.root, Date.now, () => ({ id: 'panel', result: '1' }));
  marks.table(first);
  return {
    table, marks,
    update(next: JsonObject[]) {
      const draw = drawOf(next);
      table.update(draw);
      marks.table(draw);
    },
    scroll(rowsDown: number) {
      const scroller = table.root.querySelector('.records-scroller')!;
      scroller.scrollTop = rowsDown * ROW_HEIGHT;
      scroller.dispatchEvent(new Event('scroll'));
    },
  };
}

/** What the marked cells say, as `row: cell`. */
const marked = (): string[] => [...document.querySelectorAll('[data-changed]')].map((cell) =>
  `${cell.parentElement?.firstElementChild?.textContent}: ${cell.textContent}`);

describe('marks in a records table', () => {
  it('stand on the changed cell for two seconds, and change nothing else', async () => {
    const { update } = mount(rows(3, () => 'up'));
    await vi.advanceTimersByTimeAsync(MINUTE);
    const before = [...document.querySelectorAll('[role="gridcell"]')];
    const focused = document.activeElement;
    update(rows(3, (i) => (i === 1 ? 'down' : 'up')));
    expect(marked()).toEqual(['item 1: down']);
    expect(document.querySelector('[data-changed]')!.hasAttribute('style')).toBe(false);
    expect([...document.querySelectorAll('[role="gridcell"]')]).toEqual(before);
    expect(document.activeElement).toBe(focused);
    await vi.advanceTimersByTimeAsync(MARK_MS - 1);
    expect(marked()).toEqual(['item 1: down']);
    await vi.advanceTimersByTimeAsync(1);
    expect(marked()).toEqual([]);
    expect(vi.getTimerCount()).toBe(0);
  });

  it('leave a selection and a press in their cell alone when they end', async () => {
    const { update } = mount(rows(2, () => 'up'));
    await vi.advanceTimersByTimeAsync(MINUTE);
    update(rows(2, () => 'down'));
    const cell = document.querySelector('[data-changed]')!;
    const text = cell.firstChild!;
    document.getSelection()!.setBaseAndExtent(text, 0, text, 4);
    await vi.advanceTimersByTimeAsync(MARK_MS);
    expect(cell.isConnected && !cell.hasAttribute('data-changed')).toBe(true);
    expect(cell.firstChild).toBe(text);
    expect(document.getSelection()!.toString()).toBe('down');
  });

  it('keep their end when the cell is drawn again', async () => {
    const { update } = mount(rows(1, () => 'up'));
    await vi.advanceTimersByTimeAsync(MINUTE);
    update(rows(1, () => 'down'));
    await vi.advanceTimersByTimeAsync(1_500);
    update(rows(1, () => 'up'));
    expect(marked()).toEqual(['item 0: up']);
    await vi.advanceTimersByTimeAsync(500);
    expect(marked()).toEqual([]);
  });

  it('count only the rows in sight, not those drawn ahead', async () => {
    const { update } = mount(rows(25, () => 'up'), 15);
    expect(document.querySelectorAll('[data-position]')).toHaveLength(25);
    await vi.advanceTimersByTimeAsync(MINUTE);
    update(rows(25, () => 'down'));
    expect(marked()).toEqual(Array.from({ length: 15 }, (_, i) => `item ${i}: down`));
  });

  it('are none when more than 20 in sight change at once', async () => {
    const { update } = mount(rows(25, () => 'up'));
    await vi.advanceTimersByTimeAsync(MINUTE);
    update(rows(25, (i) => (i < 21 ? 'down' : 'up')));
    expect(marked()).toEqual([]);
    await vi.advanceTimersByTimeAsync(MINUTE);
    update(rows(25, (i) => (i < 1 ? 'down' : 'up')));
    expect(marked()).toHaveLength(20);
  });

  it('stay with their row when it is sorted, moved or scrolled away and back', async () => {
    const { table, update, scroll } = mount(rows(60, () => 'up'), 10);
    await vi.advanceTimersByTimeAsync(MINUTE);
    update(rows(60, (i) => (i === 1 ? 'down' : 'up')));
    const header = table.root.querySelector<HTMLElement>('.records-header')!;
    header.click();
    header.click();
    await vi.advanceTimersByTimeAsync(0);
    expect(marked()).toEqual([]);
    header.click();
    await vi.advanceTimersByTimeAsync(0);
    expect(marked()).toEqual(['item 1: down']);
    // The active row stays drawn, so another one is scrolled out.
    scroll(40);
    await vi.advanceTimersByTimeAsync(500);
    expect(marked()).toEqual([]);
    scroll(0);
    await vi.advanceTimersByTimeAsync(0);
    expect(marked()).toEqual(['item 1: down']);
    update([{ key: 'new', cells: { name: 'new', state: 'up' } }, ...rows(60, (i) => (i === 1 ? 'down' : 'up'))]);
    expect(marked()).toEqual(['item 1: down']);
    await vi.advanceTimersByTimeAsync(1_500);
    expect(marked()).toEqual([]);
  });

  it('end while they are out of sight', async () => {
    const { update, scroll } = mount(rows(60, () => 'up'), 10);
    await vi.advanceTimersByTimeAsync(MINUTE);
    update(rows(60, (i) => (i === 1 ? 'down' : 'up')));
    scroll(40);
    await vi.advanceTimersByTimeAsync(MARK_MS);
    scroll(0);
    await vi.advanceTimersByTimeAsync(0);
    expect(marked()).toEqual([]);
  });

  it('come with a column that is shown again before they end', async () => {
    const { table, update } = mount(rows(2, () => 'up'));
    const toggle = () => {
      table.root.querySelector<HTMLElement>('.records-columns-button')!.click();
      [...document.querySelectorAll<HTMLInputElement>('input[type="checkbox"]')][1]!.click();
      table.root.querySelector<HTMLElement>('.records-columns-button')!.click();
    };
    toggle();
    await vi.advanceTimersByTimeAsync(MINUTE);
    expect(document.querySelectorAll('[data-position="0"] [role="gridcell"]')).toHaveLength(1);
    // A change in a hidden column isn't in sight, but the value's 30 seconds start again.
    update(rows(2, () => 'down'));
    toggle();
    await vi.advanceTimersByTimeAsync(0);
    expect(marked()).toEqual([]);
    await vi.advanceTimersByTimeAsync(MINUTE);
    update(rows(2, () => 'up'));
    expect(marked()).toHaveLength(2);
    toggle();
    toggle();
    await vi.advanceTimersByTimeAsync(0);
    expect(marked()).toHaveLength(2);
  });

  it('are not made in a hidden window, where a change starts the 30 seconds again', async () => {
    const { update } = mount(rows(1, () => 'up'));
    await vi.advanceTimersByTimeAsync(MINUTE);
    hidden = true;
    update(rows(1, () => 'down'));
    hidden = false;
    expect(marked()).toEqual([]);
    await vi.advanceTimersByTimeAsync(10_000);
    update(rows(1, () => 'up'));
    expect(marked()).toEqual([]);
  });

  it('are never made for a row without a key, or one that came back', async () => {
    const bare = (state: string): JsonObject[] => [{ cells: { name: 'bare', state } }];
    const { update } = mount([...rows(2, () => 'up'), ...bare('up')]);
    await vi.advanceTimersByTimeAsync(MINUTE);
    update([...rows(1, () => 'up'), ...bare('down')]);
    expect(marked()).toEqual([]);
    update([...rows(2, () => 'down'), ...bare('down')]);
    expect(marked()).toEqual(['item 0: down']);
  });

  it('end at once when the panel forgets what it saw', async () => {
    const { update, marks } = mount(rows(1, () => 'up'));
    await vi.advanceTimersByTimeAsync(MINUTE);
    update(rows(1, () => 'down'));
    marks.reset();
    expect(marked()).toEqual([]);
    expect(vi.getTimerCount()).toBe(0);
  });
});
