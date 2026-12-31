import { describe, expect, it } from 'vitest';
import { seriesColours, unbroken } from '../../src/model/liveSeries';

const at = (...times: number[]) => times.map((t) => ({ t }));
const runs = (...times: number[]) => unbroken(at(...times)).map((run) => run.map(({ t }) => t));

describe('the colours of a chart that goes on', () => {
  it('keeps the colour of a series while others come and go, and gives a new one the first that is free', () => {
    const first = seriesColours(new Map(), ['a', 'b', 'c']);
    expect([...first]).toEqual([['a', 0], ['b', 1], ['c', 2]]);
    const without = seriesColours(first, ['c', 'b']);
    expect(without.get('b')).toBe(1);
    expect(without.get('c')).toBe(2);
    const next = seriesColours(without, ['d', 'c', 'b', 'e']);
    expect([next.get('b'), next.get('c'), next.get('d'), next.get('e')]).toEqual([1, 2, 0, 3]);
  });

  it('draws six, and one that waits takes the colour that gets free', () => {
    const names = ['a', 'b', 'c', 'd', 'e', 'f', 'g'];
    const first = seriesColours(new Map(), names);
    expect(first.size).toBe(6);
    expect(first.has('g')).toBe(false);
    const next = seriesColours(first, names.filter((name) => name !== 'c'));
    expect(next.get('g')).toBe(2);
    expect(next.get('f')).toBe(5);
  });

  it('never drops a drawn series for one that comes first in the records now', () => {
    const first = seriesColours(new Map(), ['a', 'b', 'c', 'd', 'e', 'f']);
    const next = seriesColours(first, ['z', 'a', 'b', 'c', 'd', 'e', 'f']);
    expect(next).toEqual(first);
  });
});

describe('a line with a gap', () => {
  it('breaks where two points are more than five times the usual distance apart', () => {
    expect(runs(0, 10, 20, 70, 80)).toEqual([[0, 10, 20, 70, 80]]);
    expect(runs(0, 10, 20, 71, 81)).toEqual([[0, 10, 20], [71, 81]]);
  });

  it('is whole with fewer than four points, or with all of them at one time', () => {
    expect(runs(0, 1, 1000)).toEqual([[0, 1, 1000]]);
    expect(runs(5, 5, 5, 5)).toEqual([[5, 5, 5, 5]]);
    expect(runs()).toEqual([]);
  });
});
