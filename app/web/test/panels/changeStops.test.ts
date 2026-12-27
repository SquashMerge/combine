import { describe, expect, it } from 'vitest';
import { stopFrom, stopsOf } from '../../src/panels/changeStops';
import { MarkdownDrawing } from '../../src/panels/drawing';
import { TextChanges } from '../../src/panels/textChanges';
import { drawn } from '../support/textChanges';

/** Each change as its line and the first words of its place. */
async function stops(old: string, now: string): Promise<string[]> {
  const { root, keys, lines } = await drawn(now);
  document.body.replaceChildren(root);
  const changes = new TextChanges();
  changes.against((await drawn(old)).root);
  changes.lay(root, keys);
  const drawing = new MarkdownDrawing(root, lines, 'a.md', '1');
  return stopsOf(changes.marked.blocks).map((block) => {
    const place = changes.placeOf(block);
    const words = place instanceof Element ? place.textContent!.trim() : (place.startContainer as Text).data.slice(place.startOffset, place.endOffset);
    return `${drawing.lineOf(place)}: ${words.trim().replace(/\n+/g, ' ')}`;
  });
}

describe('380, 26: what one change is, and its line', () => {
  it.each<[string, string, string, string[]]>([
    ['blocks that came, and what went before them', 'a\n\nold one\n\nold two\n\nz', 'a\n\nfresh\n\n> quoted\n\n- item\n\nz', ['3: old one']],
    ['one on either side of a block that stayed', 'a\n\nz', 'new\n\na\n\nmore\n\nz', ['1: new', '5: more']],
    ['each edited block', 'one two three four\n\nfive six seven eight', 'one 2 three four\n\nfive six 7 eight', ['1: two', '3: seven']],
    ['the first words in a block, new or old', 'one two three four five', 'one more two three five', ['1: more']],
    ['the line inside code', '```\na\nb\nc\nd\n```', '```\na\nb\nc\nC\nd\n```', ['5: C']],
    ['a line of code that is gone', '```\na\nb\ngone\nc\n```\n\nz', '```\na\nb\nc\n```\n\nz', ['4: gone']],
    ['the end of the file', 'a\n\nb\n\nlast', 'a\n\nb', ['3: last']],
    ['items, an item in one that stayed, and rows', '- a\n- b\n\n| k | v |\n|---|---|\n| a | b |',
      '- new\n- a\n  - in a\n- b\n\n| k | v |\n|---|---|\n| n | m |\n| o | p |\n| a | b |', ['1: new', '3: in a', '8: n m']],
    ['an item that went before one with a new item in it', '- a\n- gone\n- b', '- a\n- b\n  - in b', ['2: gone', '3: in b']],
    ['formatting', 'a\n\nsome *words* here', 'a\n\nsome **words** here', ['3: some words here']],
  ])('%s', async (_, old, now, expected) => {
    expect(await stops(old, now)).toEqual(expected);
  });

  it('goes on from the last one while that is where it was, though the view can go no further', () => {
    const blocks = [0, 1, 2].map(() => document.createElement('p'));
    const tops = new Map(blocks.map((block, i) => [block as Element, 10 + i * 10]));
    const top = (block: Element) => tops.get(block)!;
    expect(stopFrom(blocks, null, 1, top)).toBe(0);
    expect(stopFrom(blocks, null, -1, top)).toBe(2);
    expect(stopFrom(blocks, { block: blocks[1]!, top: 20 }, 1, top)).toBe(2);
    expect(stopFrom(blocks, { block: blocks[2]!, top: 30 }, 1, top)).toBe(0);
    expect(stopFrom(blocks, { block: blocks[0]!, top: 10 }, -1, top)).toBe(2);
    // The reader scrolled.
    expect(stopFrom(blocks, { block: blocks[1]!, top: 50 }, 1, top)).toBe(0);
    for (const block of blocks) tops.set(block, top(block) - 100);
    expect([stopFrom(blocks, null, 1, top), stopFrom(blocks, null, -1, top)]).toEqual([0, 2]);
    expect(stopFrom([], null, 1, top)).toBeNull();
  });
});
