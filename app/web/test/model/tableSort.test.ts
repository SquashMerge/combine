import { describe, expect, it } from 'vitest';
import type { Cell } from '../../src/model/records';
import { compareSorted } from '../../src/model/tableView';

function time(text: string, at: number | null): Cell {
  return { text, kind: 'time', time: at, state: null, detail: '' };
}

const AT_0304 = Date.UTC(2026, 0, 2, 3, 4);
const AT_0305 = Date.UTC(2026, 0, 2, 3, 5);

/** The load-order positions of the cells after a stable sort. */
function order(cells: Cell[], descending: boolean): number[] {
  return cells
    .map((_, i) => i)
    .sort((a, b) => compareSorted(cells[a] as Cell, cells[b] as Cell, descending));
}

describe('compareSorted', () => {
  const cells = [time('03:04', AT_0304), time('', null), time('03:05', AT_0305), time('', null)];

  it('puts cells without a time after the timed ones, ascending, in load order', () => {
    expect(order(cells, false)).toEqual([0, 2, 1, 3]);
  });

  it('puts cells without a time after the timed ones, descending, in load order', () => {
    expect(order(cells, true)).toEqual([2, 0, 1, 3]);
  });

  it('compares two cells without a time as equal, whatever their text', () => {
    const later = time('later', null);
    const soon = time('soon', null);
    expect(compareSorted(later, soon, false)).toBe(0);
    expect(compareSorted(later, soon, true)).toBe(0);
    expect(order([later, soon], false)).toEqual([0, 1]);
    expect(order([later, soon], true)).toEqual([0, 1]);
  });

  it('orders other cells by their text, reversed when descending', () => {
    const a: Cell = { text: 'a', kind: 'text', time: null, state: null, detail: '' };
    const b: Cell = { ...a, text: 'b' };
    expect(compareSorted(a, b, false)).toBeLessThan(0);
    expect(compareSorted(a, b, true)).toBeGreaterThan(0);
  });
});
