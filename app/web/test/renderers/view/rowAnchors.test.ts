import { describe, expect, it } from 'vitest';
import { type RowAnchor, resolveAnchor } from '../../../src/renderers/view/rowAnchors';

const anchor: RowAnchor = { key: 'c', offset: -10, order: ['a', 'b', 'c', null, 'e'], index: 2 };

describe('resolveAnchor', () => {
  it.each([
    { name: 'the row where it was', order: ['a', 'b', 'c', 'e'], index: 2 },
    { name: 'the row where it moved', order: ['x', 'y', 'a', 'b', 'e', 'c'], index: 5 },
    { name: 'the nearest surviving row below, past one without a key', order: [null, 'a', 'b', 'e'], index: 3 },
    { name: 'the nearest surviving row above when none is below', order: ['a', 'b', 'x'], index: 1 },
    { name: 'a row farther above', order: ['x', 'a'], index: 1 },
  ])('gives $name, at the same offset', ({ order, index }) => {
    expect(resolveAnchor(anchor, order)).toEqual({ index, offset: -10 });
  });

  it.each([
    { name: 'no row survives', order: ['x', 'y'] },
    { name: 'only rows without a key are left', order: [null, null] },
    { name: 'there are no rows', order: [] },
  ])('gives nothing when $name', ({ order }) => {
    expect(resolveAnchor(anchor, order)).toBeNull();
  });
});
