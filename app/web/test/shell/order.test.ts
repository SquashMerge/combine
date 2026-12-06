import { describe, expect, it } from 'vitest';
import { moveSpace, orderToStore, sortSpaces } from '../../src/shell/order';
import { HOST_A, space } from '../support/snapshots';

const spaces = [
  space(HOST_A, '/src/zeta'),
  space(HOST_A, '/src/alpha'),
  space(HOST_A, '/src/Beta'),
  space(HOST_A, '/src/gamma'),
];
const paths = (listed: ReturnType<typeof sortSpaces>) => listed.map((listedSpace) => listedSpace.key.path);

describe('sortSpaces', () => {
  it('sorts by name without a user order, as before', () => {
    expect(paths(sortSpaces(spaces))).toEqual(['/src/alpha', '/src/Beta', '/src/gamma', '/src/zeta']);
    expect(paths(sortSpaces(spaces, []))).toEqual(['/src/alpha', '/src/Beta', '/src/gamma', '/src/zeta']);
  });

  it('puts the spaces the order names first, in its order', () => {
    const order = ['/src/zeta', '/src/gamma', '/src/alpha', '/src/Beta'];
    expect(paths(sortSpaces(spaces, order))).toEqual(order);
  });

  it('lists a space the order doesn’t name (a new one) after the ordered ones, by name', () => {
    expect(paths(sortSpaces(spaces, ['/src/zeta', '/src/gamma']))).toEqual([
      '/src/zeta',
      '/src/gamma',
      '/src/alpha',
      '/src/Beta',
    ]);
  });

  it('skips an ID that names no listed space, and counts a repeated one at its first place', () => {
    expect(paths(sortSpaces(spaces, ['/src/gone', '/src/gamma', '/src/zeta', '/src/gamma']))).toEqual([
      '/src/gamma',
      '/src/zeta',
      '/src/alpha',
      '/src/Beta',
    ]);
  });

  it('leaves its input as it was', () => {
    const before = paths(spaces);
    sortSpaces(spaces, ['/src/gamma']);
    expect(paths(spaces)).toEqual(before);
  });
});

describe('moveSpace', () => {
  const shown = ['a', 'b', 'c', 'd'];

  it('moves a space before the one at the target, or last', () => {
    expect(moveSpace(shown, 'c', 0)).toEqual(['c', 'a', 'b', 'd']);
    expect(moveSpace(shown, 'a', 2)).toEqual(['b', 'a', 'c', 'd']);
    expect(moveSpace(shown, 'a', 4)).toEqual(['b', 'c', 'd', 'a']);
    expect(moveSpace(shown, 'd', 2)).toEqual(['a', 'b', 'd', 'c']);
  });

  it('is null for a move that changes nothing, or one off the list', () => {
    expect(moveSpace(shown, 'b', 1)).toBeNull();
    expect(moveSpace(shown, 'b', 2)).toBeNull();
    expect(moveSpace(shown, 'a', -1)).toBeNull();
    expect(moveSpace(shown, 'd', 5)).toBeNull();
    expect(moveSpace(shown, 'x', 0)).toBeNull();
  });
});

describe('orderToStore', () => {
  it('against a live list stores the listed spaces only, so a gone space’s ID is pruned', () => {
    expect(orderToStore(['b', 'a'], ['a', 'gone', 'b'], true)).toEqual(['b', 'a']);
  });

  it('against a list that isn’t live keeps the stored IDs it doesn’t list, after the listed ones', () => {
    expect(orderToStore(['b', 'a'], ['a', 'gone', 'b', 'old'], false)).toEqual(['b', 'a', 'gone', 'old']);
  });

  it('stores a new space at the place it was moved to', () => {
    expect(orderToStore(['new', 'a', 'b'], ['a', 'b'], true)).toEqual(['new', 'a', 'b']);
  });
});
