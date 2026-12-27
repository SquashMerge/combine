import { describe, expect, it, vi } from 'vitest';
import { matchBlocks, successor } from '../../src/model/blockDiff';

const letters = (text: string) => [...text];
/** For each block after, the one before it is; `-` for a new one. */
const matched = (before: string, after: string) => matchBlocks(letters(before), letters(after));

describe('matchBlocks', () => {
  it.each<[string, string, string, number[]]>([
    ['nothing changed', 'abc', 'abc', [0, 1, 2]],
    ['one added at the top', 'abc', 'xabc', [-1, 0, 1, 2]],
    ['one added at the end', 'abc', 'abcx', [0, 1, 2, -1]],
    ['one changed', 'abc', 'axc', [0, -1, 2]],
    ['one removed', 'abc', 'ac', [0, 2]],
    ['changes on both sides of a kept one', 'abcde', 'xbcyez', [-1, 1, 2, -1, 4, -1]],
    ['one moved past the others', 'abcd', 'bcda', [1, 2, 3, -1]],
    ['a repeated one beside a kept one', 'a-b-c', 'x-b-y', [-1, 1, 2, 3, -1]],
    ['one more of a repeated one', '---', '----', [0, 1, 2, -1]],
    ['the first drawing', '', 'ab', [-1, -1]],
    ['everything gone', 'ab', '', []],
  ])('%s', (_name, before, after, expected) => {
    expect(matched(before, after)).toEqual(expected);
  });

  it('pairs only equal blocks, each once and in order, whatever the two are', () => {
    let seed = 1;
    const random = (below: number) => (seed = (seed * 48_271) % 2_147_483_647) % below;
    for (let round = 0; round < 500; round += 1) {
      const text = () => Array.from({ length: random(14) }, () => 'abcdef'[random(6)] as string);
      const [before, after] = [text(), text()];
      const pairs = matchBlocks(before, after);
      expect(pairs).toHaveLength(after.length);
      let last = -1;
      pairs.forEach((was, now) => {
        if (was < 0) return;
        expect(before[was]).toBe(after[now]);
        expect(was).toBeGreaterThan(last);
        last = was;
      });
    }
  });

  it('takes two long unlike documents in one go', () => {
    const before = Array.from({ length: 50_000 }, (_, i) => `a${i}`);
    const after = Array.from({ length: 50_000 }, (_, i) => (i % 2 === 0 ? `a${i}` : `b${i}`));
    expect(matchBlocks(before, after).filter((was) => was >= 0)).toHaveLength(25_000);
  });
});

describe('successor', () => {
  const find = (before: string[], after: string[], at: number) =>
    successor(matchBlocks(before, after), before.length, at, before[at] as string, (i) => after[i] as string);

  it.each<[string, string[], string[], number, ReturnType<typeof successor>]>([
    ['the block itself', ['a', 'b', 'c'], ['x', 'y', 'a', 'b', 'c'], 1, { index: 3, kind: 'same' }],
    ['its edited version, past one added before it', ['a', 'a long line', 'c'], ['a', 'new', 'a long line, longer', 'c'], 1, { index: 2, kind: 'edited' }],
    ['the one in its place, when it was rewritten', ['a', 'b', 'c'], ['a', 'x', 'c'], 1, { index: 1, kind: 'edited' }],
    ['the next one, when it was removed', ['a', 'b', 'c'], ['a', 'c'], 1, { index: 1, kind: 'next' }],
    ['the previous one, when the end was removed', ['a', 'b', 'c'], ['a'], 2, { index: 0, kind: 'previous' }],
    ['a short one with a few words changed, among others new', ['a', 'fix the red bug now', 'c'], ['a', 'buy milk', 'fix a red bug today', 'c'], 1, { index: 2, kind: 'edited' }],
    ['a short one added to', ['a', 'Ship it', 'c'], ['a', 'buy milk', 'Ship it on Monday', 'c'], 1, { index: 2, kind: 'edited' }],
    ['a short one with a number changed', ['a', 'Status: 3/5', 'c'], ['a', 'buy milk', 'Status: 4/5', 'c'], 1, { index: 2, kind: 'edited' }],
    ['the next one, when what came is unlike it', ['a', 'buy apples', 'c'], ['a', 'buy milk', 'call home', 'c'], 1, { index: 3, kind: 'next' }],
    ['a whole document of one block, edited', ['The build passes on both hosts.'], ['The build passes on both hosts now.'], 0, { index: 0, kind: 'edited' }],
    ['nothing, when as many other short ones came', ['alpha', 'beta', 'gamma'], ['11111', '22222', '33333'], 1, null],
    ['nothing, when a short one is alike by chance', ['alpha', 'fix it', 'gamma'], ['fix it now', 'delta'], 1, null],
    ['nothing, when all of it is new', ['a', 'b', 'c'], ['x', 'y'], 1, null],
    ['nothing, when all of it is gone', ['a'], [], 0, null],
  ])('is %s', (_name, before, after, at, expected) => {
    expect(find(before, after, at)).toEqual(expected);
  });

  it('is the same text, however short, when only the markup of every block changed', () => {
    const texts = ['one', 'two', 'two', 'six'];
    const none = [-1, -1, -1, -1];
    expect(successor(none, 4, 2, 'two', (i) => texts[i] as string)).toEqual({ index: 2, kind: 'edited' });
    expect(successor(none, 4, 2, '', () => '')).toBeNull();
  });

  it('reads a long block once, not once for each new one', () => {
    const split = vi.spyOn(String.prototype, 'match');
    const long = 'word '.repeat(1_000);
    successor([-1, -1, -1, 1], 2, 0, long, (i) => `new ${i}`);
    expect(split.mock.contexts.filter((text) => String(text).length === long.length)).toHaveLength(1);
    split.mockRestore();
  });
});
