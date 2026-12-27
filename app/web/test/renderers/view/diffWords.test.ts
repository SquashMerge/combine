import { describe, expect, it } from 'vitest';
import { type Mark, wordMarks } from '../../../src/renderers/view/diffWords';

const marked = (text: string, marks: readonly Mark[]): string[] => marks.map((mark) => text.slice(mark.start, mark.end));

function compare(before: string, after: string): { old: string[]; new: string[] } {
  const marks = wordMarks(before, after);
  return { old: marked(before, marks.old), new: marked(after, marks.new) };
}

const NONE = { old: [], new: [] };

describe('word marks', () => {
  it('39a: marks the changed words and leaves the common ones', () => {
    expect(compare('const tax = sum * 0.2;', 'const tax = sum * rate;')).toEqual({ old: ['0.2'], new: ['rate'] });
    expect(compare('call(first, second);', 'call(second, first);')).toEqual({
      old: ['first', 'second'],
      new: ['second', 'first'],
    });
  });

  it('39a: keeps a word, its digits, underscores and combining marks in one token', () => {
    expect(compare('let item_1 = café;', 'let item_2 = café;')).toEqual({ old: ['item_1'], new: ['item_2'] });
  });

  it('39a: joins marks that only whitespace separates', () => {
    expect(compare('return alpha beta; // keep this', 'return gamma delta; // keep this')).toEqual({
      old: ['alpha beta'],
      new: ['gamma delta'],
    });
  });

  it('39a: marks only the side that has the inserted text', () => {
    expect(compare('send(body);', 'send(body, retries);')).toEqual({ old: [], new: [', retries'] });
    expect(compare('  indented', '    indented')).toEqual({ old: ['  '], new: ['    '] });
  });

  it('39a: marks a code point outside the basic plane whole', () => {
    expect(compare('icon = "😀";', 'icon = "😁";')).toEqual({ old: ['😀'], new: ['😁'] });
  });

  it('39a: marks nothing on a line over 1,000 characters', () => {
    const long = 'x'.repeat(996);
    expect(compare(`${long} = a`, `${long} = b`).new).toEqual(['b']);
    expect(compare(`${long}x = a`, `${long}x = b`)).toEqual(NONE);
    expect(compare('a', 'a'.repeat(1001))).toEqual(NONE);
  });

  it('39a: marks nothing on a side over 200 tokens', () => {
    const tokens = 'a;'.repeat(99);
    expect(compare(`${tokens}b;`, `${tokens}c;`)).toEqual({ old: ['b'], new: ['c'] });
    expect(compare(`${tokens}b; `, `${tokens}c; `)).toEqual(NONE);
  });

  it('39a: marks nothing on lines too unlike to compare', () => {
    expect(compare('import { readFile } from "fs";', 'export class Basket {}')).toEqual(NONE);
    // Similarity counts what isn't whitespace: 2 of 5 characters on each side is exactly 0.4.
    expect(compare('ab cde', 'ab fgh').new).toEqual(['fgh']);
    expect(compare('ab cdef', 'ab ghij')).toEqual(NONE);
    expect(compare('', 'added')).toEqual(NONE);
  });

  it('39a: marks nothing on equal lines', () => {
    expect(compare('same', 'same')).toEqual(NONE);
    expect(compare('', '')).toEqual(NONE);
  });
});
