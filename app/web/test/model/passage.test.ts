import { describe, expect, it } from 'vitest';
import type { PartAnchor, PassageAnchor } from '../../src/model/panelThreads';
import { type DrawnDiagram, type DrawnNote, passageAt, placePart, placePassage } from '../../src/model/passage';
import { drawnText, noteOf } from '../../src/panels/findInText';
import { renderMarkdown } from '../../src/renderers/markdown/render';

/** The Markdown as the panel draws it and its text is read. */
async function note(source: string, file: string | null = null): Promise<DrawnNote> {
  const outcome = await renderMarkdown(source);
  if (!outcome.ok) throw new Error(outcome.error.message);
  const root = outcome.fragment.firstElementChild as Element;
  const read = noteOf(drawnText(root), root, outcome.lines!, file);
  if (read === null) throw new Error('the lines are of another drawing');
  return read;
}

/** The comment on what is drawn from `first` to the end of the next `last`. The `nth` `first`, from 0. */
function on(drawn: DrawnNote, first: string, last = first, nth = 0): PassageAnchor {
  let start = -1;
  for (let i = 0; i <= nth; i += 1) start = drawn.text.indexOf(first, start + 1);
  if (start < 0) throw new Error(`no ${first}`);
  return passageAt(drawn, start, drawn.text.indexOf(last, start) + last.length)!;
}

/** Where it is there: what stands at it, with its lines. */
function where(anchor: PassageAnchor, drawn: DrawnNote): string {
  const place = placePassage(anchor, drawn);
  if (!('first' in place)) return place.at;
  return `${place.at} ${place.first}-${place.last} "${drawn.text.slice(place.start, place.end)}"`;
}

const NEAR = 'A first paragraph with enough words.';
const NEXT = 'A last paragraph with enough words.';

describe('11: the lines of a selection', () => {
  it.each<[string, string, string, string, [number, number]]>([
    ['in one block', '# T\n\none\ntwo three\n\nend', 'two', 'three', [3, 4]],
    ['over several blocks', '# T\n\none\ntwo\n\nend\nhere', 'T', 'end', [1, 7]],
    ['in a fence, by its line breaks', 'a\n\n```ts\nlet a;\n\nlet b;\nlet c;\n```', 'let b', 'let c', [6, 7]],
    ['one line of a fence', '```\nlet a;\nlet b;\n```', 'let b', 'let b', [3, 3]],
    ['from text into a fence', 'one\ntwo\n\n```\nlet a;\nlet b;\nlet c;\n```', 'two', 'let b', [1, 6]],
    ['in indented code', 'a\n\n    one\n\n    two\n\nb', 'two', 'two', [5, 5]],
    ['in a table cell', '| a | b |\n| - | - |\n| one | two |\n| three | four |', 'four', 'four', [4, 4]],
    ['over two rows', '| a | b |\n| - | - |\n| one | two |\n| three | four |', 'two', 'three', [3, 4]],
    ['in an item with nested items', '- one\n  more\n  - two\n  - three\n- four', 'one', 'more', [1, 2]],
    ['in a nested item', '- one\n  more\n  - two\n  - three\n- four', 'three', 'three', [4, 4]],
  ])('%s', async (_name, source, first, last, lines) => {
    const anchor = on(await note(source), first, last);
    expect([anchor.start, anchor.end]).toEqual(lines);
  });

  it('is kept with its words, 60 characters on both sides, and whether it is the only one', async () => {
    const drawn = await note(`${'x'.repeat(70)}\n\nWe *wait*\nlonger.\n\n${'😀'.repeat(70)}`, 'docs/plan.md');
    expect(on(drawn, 'We wait longer')).toEqual({
      type: 'passage', file: 'docs/plan.md', start: 3, end: 4, text: 'We wait longer', cut: false,
      before: `${'x'.repeat(59)}\n`, after: `.\n${'😀'.repeat(58)}`, lost: false,
      only: { text: true, before: true, after: true },
    });
    expect(on(await note('one\n\none'), 'one').only).toEqual({ text: false, before: false, after: true });
  });

  it('leaves out white space at its ends, and is none when it is nothing else', async () => {
    const drawn = await note('one\n\ntwo three');
    expect(passageAt(drawn, 3, 8)).toMatchObject({ text: 'two', before: 'one\n', after: ' three', start: 3 });
    expect(passageAt(drawn, 3, 4)).toBeNull();
    expect(passageAt(drawn, 5, 5)).toBeNull();
  });

  it('is cut to 40 lines and 2,000 bytes, after a whole character, with the lines of all of it', async () => {
    const many = await note(Array.from({ length: 50 }, (_, i) => `line ${i}`).join('\n\n'));
    const lines = on(many, 'line 0', 'line 49');
    expect([lines.text.split('\n').length, lines.text.endsWith('line 39'), lines.cut]).toEqual([40, true, true]);
    expect([lines.start, lines.end, lines.after]).toEqual([1, 99, '']);
    const long = on(await note(`a${'😀'.repeat(600)}b`), 'a', 'b');
    expect([long.text, long.cut]).toEqual([`a${'😀'.repeat(499)}`, true]);
  });

  it('are none where the drawing has other blocks than its lines', async () => {
    const outcome = await renderMarkdown('a\n\nb');
    if (!outcome.ok) throw new Error('no drawing');
    const root = outcome.fragment.firstElementChild as Element;
    expect(noteOf(drawnText(root), root, outcome.lines!.slice(1), null)).toBeNull();
  });
});

describe('12: finding a passage again', () => {
  const doc = (...blocks: string[]) => note(blocks.join('\n\n'));

  it('once, whatever is around it now', async () => {
    const anchor = on(await doc(NEAR, 'We wait.', NEXT), 'We wait.');
    expect(where(anchor, await doc(NEAR, 'We wait.', NEXT))).toBe('found 3-3 "We wait."');
    expect(where(anchor, await doc('Other.', 'We wait.', 'Words.'))).toBe('found 3-3 "We wait."');
  });

  it('twice, by both neighbours, by one of them, or not at all', async () => {
    const twice = await doc(NEAR, 'We wait.', NEXT, 'Between.', 'We wait.', 'End.');
    const anchor = on(twice, 'We wait.');
    expect(anchor.only).toEqual({ text: false, before: true, after: true });
    expect(where(anchor, twice)).toBe('found 3-3 "We wait."');
    expect(where(on(twice, 'We wait.', 'We wait.', 1), twice)).toBe('found 9-9 "We wait."');
    expect(where(anchor, await doc(NEAR, 'We wait.', 'Another.', 'Between.', 'We wait.', 'End.'))).toBe('found 3-3 "We wait."');
    expect(where(anchor, await doc('Another.', 'We wait.', NEXT, 'Between.', 'We wait.', 'End.'))).toBe('found 3-3 "We wait."');
    expect(where(anchor, await doc('Another.', 'We wait.', 'Another.', 'Between.', 'We wait.', 'End.'))).toBe('lost');
    // It stood twice, so the one left may be either.
    expect(where(anchor, await doc('Another.', 'We wait.', 'Another.'))).toBe('lost');
  });

  it('twice with the same words around both is in neither', async () => {
    const group = [NEAR, NEAR, 'We wait.', NEXT, NEXT];
    const drawn = await doc(...group, ...group);
    expect(where(on(drawn, 'We wait.'), drawn)).toBe('lost');
  });

  it('a short neighbour alone tells nothing', async () => {
    const anchor = on(await doc('Hi.', 'We wait.', NEXT, 'We wait.'), 'We wait.');
    expect(where(anchor, await doc('Hi.', 'We wait.', 'Another.', 'We wait.'))).toBe('lost');
  });
});

describe('12a: words that stood twice, with the picked ones rewritten, are never the other ones', () => {
  const [other, same] = ['Some other words stand here.', 'The very same words follow both of them, for sixty characters.'];
  const doc = (...blocks: string[]) => note(blocks.join('\n\n'));

  it('where all around them differs', async () => {
    const anchor = on(await doc(NEAR, 'We wait.', NEXT, other, 'We wait.', 'End.'), 'We wait.');
    expect(where(anchor, await doc(NEAR, 'We stop.', NEXT, other, 'We wait.', 'End.'))).toBe('changed 3-3 "We stop."');
    expect(where(anchor, await doc('Another.', 'We stop.', NEXT, other, 'We wait.', 'End.'))).toBe('lost');
  });

  it('where both have the same words after them, or before them', async () => {
    const after = on(await doc(NEAR, 'We wait.', same, other, 'We wait.', same), 'We wait.');
    expect(where(after, await doc(NEAR, 'We stop.', same, other, 'We wait.', same))).toBe('lost');
    expect(where(after, await doc(NEAR, 'We stop.', 'Another.', other, 'We wait.', same))).toMatch(/^changed 3-9 "We stop\./);
    expect(where(after, await doc('Another.', 'We stop.', same, other, 'We wait.', same))).toBe('lost');
    const before = on(await doc(same, 'We wait.', NEXT, same, 'We wait.', other), 'We wait.');
    expect(where(before, await doc(same, 'We stop.', NEXT, same, 'We wait.', other))).toBe('changed 3-3 "We stop."');
    expect(where(before, await doc('Another.', 'We stop.', NEXT, same, 'We wait.', other))).toBe('lost');
  });
});

describe('12b: at the start or the end of the document', () => {
  const doc = (...blocks: string[]) => note(blocks.join('\n\n'));

  it('the end counts as a neighbour only where the document ends', async () => {
    const drawn = await doc('We wait.', 'Hm.', 'We wait.');
    const [first, last] = [on(drawn, 'We wait.'), on(drawn, 'We wait.', 'We wait.', 1)];
    expect([first.before, last.after]).toEqual(['', '']);
    expect([where(first, drawn), where(last, drawn)]).toEqual(['found 1-1 "We wait."', 'found 5-5 "We wait."']);
    const longer = await doc('Top.', 'We wait.', 'Hm.', 'We wait.', 'Added.');
    expect([where(first, longer), where(last, longer)]).toEqual(['lost', 'lost']);
  });

  it('text added there leaves it found by the other neighbour, or as the only one', async () => {
    const twice = await doc('We wait.', NEXT, 'We wait.');
    expect(where(on(twice, 'We wait.'), await doc('Top.', 'We wait.', NEXT, 'We wait.'))).toBe('found 3-3 "We wait."');
    const last = on(twice, 'We wait.', 'We wait.', 1);
    expect(where(last, await doc('We wait.', NEXT, 'We wait.', 'Added.'))).toBe('found 5-5 "We wait."');
    const once = on(await doc('We wait.', 'Hm.'), 'We wait.');
    expect(where(once, await doc('Top.', 'We wait.', 'Else.'))).toBe('found 3-3 "We wait."');
  });

  it('a document that ends in code has nothing after its last word', async () => {
    const drawn = await note('We wait.\n\n```\nWe wait.\n```');
    const last = on(drawn, 'We wait.', 'We wait.', 1);
    expect([last.after, where(last, drawn)]).toEqual(['', 'found 4-4 "We wait."']);
  });
});

describe('13, 14: a passage that moved, was rewritten or is gone', () => {
  const doc = (...blocks: string[]) => note(blocks.join('\n\n'));
  const before = () => doc(NEAR, 'We wait\nlonger.', NEXT, 'End.');

  it('13: has new lines after lines were added above it, and where it was moved to', async () => {
    const anchor = on(await before(), 'We wait longer.');
    expect([anchor.start, anchor.end]).toEqual([3, 4]);
    expect(where(anchor, await doc('Top.', 'More.', NEAR, 'We wait\nlonger.', NEXT, 'End.'))).toBe('found 7-8 "We wait longer."');
    expect(where(anchor, await doc(NEAR, NEXT, 'End.', 'We wait\nlonger.'))).toBe('found 7-8 "We wait longer."');
  });

  it('14: is what stands between its neighbours, and nothing where it was removed', async () => {
    const anchor = on(await before(), 'We wait longer.');
    expect(where(anchor, await doc(NEAR, 'We stop.', 'At once.', NEXT, 'End.'))).toBe('changed 3-5 "We stop.\nAt once."');
    expect(where(anchor, await doc(NEAR, NEXT, 'End.'))).toBe('changed 3-3 ""');
    const word = on(await note(`${NEAR} We wait. ${NEXT}`), 'We wait.');
    expect(where(word, await note(`${NEAR} ${NEXT}`))).toBe('changed 1-1 ""');
  });

  it('14: is lost once a neighbour is rewritten too, stands twice, or is too far away', async () => {
    const anchor = on(await before(), 'We wait longer.');
    expect(where(anchor, await doc('Another.', 'We stop.', NEXT, 'End.'))).toBe('lost');
    expect(where(anchor, await doc(NEAR, 'We stop.', NEXT, 'End.', NEAR, 'We go.', NEXT, 'End.'))).toBe('lost');
    expect(where(anchor, await doc(NEAR, 'a'.repeat(3_998), NEXT, 'End.'))).toMatch(/^changed 3-3/);
    expect(where(anchor, await doc(NEAR, 'a'.repeat(4_001), NEXT, 'End.'))).toBe('lost');
    const short = on(await doc('Hi.', 'We wait.', NEXT), 'We wait.');
    expect(where(short, await doc('Hi.', 'We stop.', NEXT))).toBe('lost');
  });
});

describe('15: every match is exact', () => {
  it('letter case and spaces in code count, and a line wrapped elsewhere does not', async () => {
    const anchor = on(await note('Retry now\nplease'), 'Retry now');
    expect(where(anchor, await note('retry now please'))).toBe('lost');
    expect(where(anchor, await note('Retry\nnow please'))).toBe('found 1-2 "Retry now"');
    const code = on(await note('```\nlet a = 1;\n```'), 'let a = 1');
    expect(where(code, await note('```\nleta = 1;\n```'))).toBe('lost');
  });

  it('one kept only by its start has the lines of all of it, with lines added above and inside', async () => {
    const items = (extra: string[] = []) =>
      [...Array.from({ length: 30 }, (_, i) => `item ${i}`), ...extra, ...Array.from({ length: 30 }, (_, i) => `item ${i + 30}`)];
    const doc = (list: string[], ...after: string[]) => note([NEAR, ...list, ...after].join('\n\n'));
    const anchor = on(await doc(items(), NEXT), 'item 0', 'item 59');
    expect([anchor.cut, anchor.start, anchor.end]).toEqual([true, 3, 121]);
    const lines = (place: ReturnType<typeof placePassage>) => ('first' in place ? [place.at, place.first, place.last] : place.at);
    expect(lines(placePassage(anchor, await note(['Top.', NEAR, ...items(), NEXT].join('\n\n'))))).toEqual(['found', 5, 123]);
    // Past the text that was kept.
    const inside = items();
    inside.splice(50, 0, 'new', 'more');
    expect(lines(placePassage(anchor, await doc(inside, NEXT)))).toEqual(['found', 3, 125]);
    // Without its end, as many lines on as it had, and no line the document doesn't have.
    expect(lines(placePassage(anchor, await doc(items(), 'Another.', 'End.')))).toEqual(['found', 3, 121]);
    expect(lines(placePassage(anchor, await doc(items().slice(0, 45))))).toEqual(['found', 3, 91]);
    // It is never looked for between its neighbours.
    expect(lines(placePassage(anchor, await doc(['rewritten'], NEXT)))).toBe('lost');
    const last = on(await doc(items()), 'item 0', 'item 59');
    expect([last.after, lines(placePassage(last, await doc(inside)))]).toEqual(['', ['found', 3, 125]]);
  });
});

describe('16: what a panel shows now', () => {
  const diagram: DrawnDiagram = { type: 'part', parts: [
    { kind: 'group', id: 'B', text: 'Store' }, { kind: 'node', id: 'B', text: 'Try again?' },
  ] };
  const part: PartAnchor = { type: 'part', kind: 'node', id: 'B', text: 'Retry?', cut: false, lost: false };

  it('a passage of another file, of the panel’s own text or in a diagram is elsewhere, and is found again', async () => {
    const anchor = on(await note('We wait.', 'docs/plan.md'), 'We wait.');
    expect(where(anchor, await note('We wait.', 'docs/old.md'))).toBe('other');
    expect(where(anchor, await note('We wait.'))).toBe('other');
    expect(placePassage(anchor, diagram)).toEqual({ at: 'other' });
    expect(where(anchor, await note('Top.\n\nWe wait.', 'docs/plan.md'))).toBe('found 3-3 "We wait."');
    const own = on(await note('We wait.'), 'We wait.');
    expect(where(own, await note('We wait.', 'docs/plan.md'))).toBe('other');
  });

  it('a part is found by its kind and ID, whatever its label is', async () => {
    expect(placePart(part, diagram)).toEqual({ at: 'found', index: 1, text: 'Try again?' });
    expect(placePart({ ...part, id: 'C' }, diagram)).toEqual({ at: 'lost' });
    expect(placePart({ ...part, kind: 'group', id: 'A' }, diagram)).toEqual({ at: 'lost' });
    expect(placePart(part, await note('B'))).toEqual({ at: 'other' });
  });
});
