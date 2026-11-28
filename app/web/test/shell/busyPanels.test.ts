import { describe, expect, it } from 'vitest';
import { busyKey, busyPanelsOf } from '../../src/shell/busyPanels';

describe('busyPanels', () => {
  it('matches a space exactly, even when a space ID and a panel ID could join either way', () => {
    // `host:/a` with panel `b:c` and `host:/a:b` with panel `c` both join to `host:/a:b:c`.
    const keys = [busyKey('host:/a', 'b:c'), busyKey('host:/a:b', 'd')];
    expect([...busyPanelsOf(keys, 'host:/a')]).toEqual(['b:c']);
    expect([...busyPanelsOf(keys, 'host:/a:b')]).toEqual(['d']);
    expect([...busyPanelsOf(keys, 'host:/')]).toEqual([]);
    expect([...busyPanelsOf(keys, null)]).toEqual([]);
  });

  it('gives one key per space and panel', () => {
    expect(busyKey('host:/a', 'b:c')).not.toBe(busyKey('host:/a:b', 'c'));
  });
});
