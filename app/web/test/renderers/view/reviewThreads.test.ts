import { describe, expect, it } from 'vitest';
import type { BoundDiff, BoundThread } from '../../../src/renderers/view/binder';
import { isAbsent } from '../../../src/renderers/view/diffList';
import { leftOut, openThreads, placeThreads, reviewsOf, threadKey } from '../../../src/renderers/view/reviewThreads';
import { patch } from '../../support/diffPanel';
import { reviewed, thread, unplaced } from '../../support/reviewThreads';

const diff = (threads: readonly BoundThread[], text = patch(20)): BoundDiff =>
  reviewed({ node: 'diff' as const, path: 'src/a.ts', patch: text }, threads) as BoundDiff;
const quote = (text: string, cut = false) => ({ start: 3, end: 3, lines: [{ text, changed: true, cut }] });

describe('26: a current thread', () => {
  it('is under the last line of its range, on its side, in the order given', () => {
    const { placed, listed } = placeThreads(diff([thread('b', 9, { start: 7 }), thread('a', 5, { side: 'old' }), thread('c', 9)]));
    expect(listed).toEqual([]);
    expect(placed.map(({ thread: { id }, side, section, end }) => [id, side, section, end])).toEqual([
      ['b', 'new', 0, 9], ['a', 'old', 0, 5], ['c', 'new', 0, 9],
    ]);
  });

  it('is placed by its end alone where the range starts on the other side', () => {
    const { start: _start, ...crossed } = thread('a', 5);
    expect(placeThreads(diff([crossed])).placed).toHaveLength(1);
  });

  it('passes over line endings and compares the start of a cut quote', () => {
    const text = ['@@ -1,3 +1,3 @@', ' one', ' two', ` ${'long '.repeat(9)}\r`, ''].join('\n');
    expect(placeThreads(diff([thread('a', 3, { was: quote('long '.repeat(9)) })], text)).placed).toHaveLength(1);
    expect(placeThreads(diff([thread('a', 3, { was: quote('long lo', true) })], text)).placed).toHaveLength(1);
    expect(placeThreads(diff([thread('a', 3, { was: quote('long lo') })], text)).placed).toHaveLength(0);
    expect(placeThreads(diff([thread('a', 3, { was: quote('other', true) })], text)).placed).toHaveLength(0);
  });

  it('is found in the section that has its text, where a patch repeats the number', () => {
    const text = ['diff --git a/x b/x', '--- a/x', '+++ b/x', '@@ -1 +1 @@', '-one', '+two',
      'diff --git a/x b/x', '--- a/x', '+++ b/x', '@@ -1 +1 @@', '-three', '+four', ''].join('\n');
    const on = thread('a', 1, { was: quote('four') });
    expect(placeThreads(diff([on], text)).placed[0]?.section).toBe(1);
  });
});

describe('27 and 28: a thread with no line is listed', () => {
  const why = (each: BoundThread, text?: string) => placeThreads(diff([each], text)).listed[0]?.why;
  it('as not in the diff shown when the text differs, the line is past the patch or nothing says what it was', () => {
    expect(why(thread('a', 3, { was: quote('something else') }))).toBe('hidden');
    expect(why(thread('a', 21))).toBe('hidden');
    const { was: _was, ...bare } = thread('a', 3);
    expect(why(bare)).toBe('hidden');
    expect(why(thread('a', 3), '')).toBe('hidden');
  });

  it('as outdated or on the file, without parsing', () => {
    expect(why(unplaced('a', { outdated: true }))).toBe('outdated');
    expect(why(thread('a', 3, { outdated: true }))).toBe('outdated');
    expect(why(unplaced('a'))).toBe('file');
  });
});

describe('the counts', () => {
  it('are of the open ones, wherever they are', () => {
    const node = diff([thread('a', 3), thread('b', 4, { resolved: true }), unplaced('c', { outdated: true }), unplaced('d', { outdated: true, resolved: true })]);
    expect(openThreads(node)).toBe(2);
    expect(placeThreads(node)).toMatchObject({ open: 2, total: 4 });
    expect(openThreads({ node: 'diff', patch: '' })).toBe(0);
  });

  it('say how many a record left out', () => {
    expect(leftOut(reviewed({ node: 'diff' as const, patch: 'x' }, [thread('a', 3)], undefined, 4) as BoundDiff)).toBe(3);
  });

  it('36: add up over the files, and say when pages or threads are missing', () => {
    const files = (all: { total: number; loaded: number }) => [
      reviewed({ node: 'diff' as const, patch: 'x' }, [thread('a', 3), thread('b', 4, { resolved: true })], all) as BoundDiff, null,
      reviewed({ node: 'diff' as const, patch: 'x' }, [thread('c', 3)]) as BoundDiff,
    ];
    expect(reviewsOf(files({ total: 3, loaded: 3 }), true)).toEqual({ open: 2, loaded: 3, total: 3, partial: false, url: 'https://example.com/pull/12' });
    expect(reviewsOf(files({ total: 9, loaded: 9 }), false)).toMatchObject({ open: 2, loaded: 9, total: 9, partial: true });
    expect(reviewsOf(files({ total: 214, loaded: 100 }), false)).toMatchObject({ loaded: 100, total: 214 });
    // Two of the threads fetched found no room in the records.
    expect(reviewsOf(files({ total: 5, loaded: 5 }), true)).toMatchObject({ loaded: 3, total: 5 });
    expect(reviewsOf([diff([])], true)).toBeUndefined();
    expect(reviewsOf([null], true)).toBeUndefined();
  });
});

it('35: a record is a file that is not in the diff only when it has threads and nothing else', () => {
  const bare: BoundDiff = { node: 'diff', path: 'a', patch: '' };
  const with_ = (over: Partial<BoundDiff>) => isAbsent({ ...reviewed(bare, [thread('a', 3)]) as BoundDiff, ...over });
  expect(with_({})).toBe(true);
  expect([isAbsent(bare), with_({ patch: patch(2) }), with_({ binary: true }), with_({ truncated: true })]).toEqual([false, false, false, false]);
  expect(isAbsent(reviewed(bare, [], { total: 3, loaded: 3 }) as BoundDiff)).toBe(false);
});

it('names a placed thread for as long as it is the same one in the same place', () => {
  const [on] = placeThreads(diff([thread('a', 3)])).placed;
  expect(threadKey(on!)).toBe(threadKey({ ...on! }));
  expect(threadKey(on!)).not.toBe(threadKey({ ...on!, end: 4 }));
  expect(threadKey(on!)).not.toBe(threadKey({ ...on!, thread: { ...on!.thread } }));
});
