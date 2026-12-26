import { describe, expect, it } from 'vitest';
import type { PartAnchor, PassageAnchor } from '../../src/model/panelThreads';
import {
  digest, type DrawnDiagram, type DrawnNote, noteBlockAt, passageAt, placePart, placePassage,
} from '../../src/model/passage';
import { drawnText, noteOf } from '../../src/panels/findInText';
import { renderMarkdown } from '../../src/renderers/markdown/render';
import { type Diagram, diagram as chart, drawnNote } from '../support/drawnNote';

/** The Markdown as the panel draws it and its text is read. */
async function note(source: string, file: string | null = null): Promise<DrawnNote> {
  const outcome = await renderMarkdown(source);
  if (!outcome.ok) throw new Error(outcome.error.message);
  const root = outcome.fragment.firstElementChild as Element;
  const read = noteOf(drawnText(root), root, outcome.lines!, file);
  if (read === null) throw new Error('the lines are of another drawing');
  return { ...read, diagrams: [] };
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
      only: { text: true, before: true, after: true, both: true, gap: true },
    });
    expect(on(await note('one\n\none'), 'one').only).toEqual({ text: false, before: false, after: true, both: true, gap: false });
  });

  it('leaves out white space at its ends, and is none when it is nothing else', async () => {
    const drawn = await note('one\n\ntwo three');
    expect(passageAt(drawn, 3, 8)).toMatchObject({ text: 'two', before: 'one\n', after: ' three', start: 3 });
    expect(passageAt(drawn, 3, 4)).toBeNull();
    expect(passageAt(drawn, 5, 5)).toBeNull();
  });

  it('has the daemon’s white space, in which U+0085 is and U+FEFF is not', () => {
    const drawn = (text: string): DrawnNote =>
      ({ type: 'passage', file: null, text, blocks: [{ start: 0, end: text.length, first: 1, last: 1, code: false }], diagrams: [] });
    expect(passageAt(drawn('a\u0085\u3000\u00a0b'), 1, 4)).toBeNull();
    expect(passageAt(drawn('a\ufeffb'), 1, 2)).toMatchObject({ text: '\ufeff' });
  });

  it('never has half a character, wherever the selection or the text around it ends', async () => {
    const drawn = await note(`${'\u{1f600}'.repeat(70)}x${'\u{1f680}'.repeat(3)}x${'\u{1f600}'.repeat(70)}`);
    // From inside the first rocket to inside the third.
    expect(passageAt(drawn, 142, 146)!.text).toBe('\u{1f680}'.repeat(3));
    for (let from = 120; from < 160; from += 1) {
      const { text, before, after } = passageAt(drawn, from, from + 5)!;
      expect([text, before, after].filter((each) => /\p{Cs}/u.test(each)), String(from)).toEqual([]);
      expect([[...before].length, [...after].length]).toEqual([60, 60]);
    }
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
    expect(anchor.only).toEqual({ text: false, before: true, after: true, both: true, gap: true });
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
    expect(where(after, await doc(NEAR, 'We stop.', 'Another.', other, 'We wait.', same))).toBe('lost');
    expect(where(after, await doc('Another.', 'We stop.', same, other, 'We wait.', same))).toBe('lost');
    const before = on(await doc(same, 'We wait.', NEXT, same, 'We wait.', other), 'We wait.');
    expect(where(before, await doc(same, 'We stop.', NEXT, same, 'We wait.', other))).toBe('changed 3-3 "We stop."');
    expect(where(before, await doc('Another.', 'We stop.', NEXT, same, 'We wait.', other))).toBe('lost');
  });
});

describe('12a: steps that end alike', () => {
  const suite = 'Run the whole suite on a clean checkout and paste its summary into the ticket.';
  const step = (n: number, ...own: string[]) => [`Step ${n}`, ...own, suite, 'Done when green.'];
  const doc = (...blocks: string[][]) => note(blocks.flat().join('\n\n'));
  /** The nth "Done when green.", from 0. */
  const done = (drawn: DrawnNote, nth: number) => on(drawn, 'Done when green.', 'Done when green.', nth);

  it('the last one rewritten or removed is not found in the one before', async () => {
    const drawn = await doc(step(1), step(2));
    const anchor = done(drawn, 1);
    expect(anchor.only).toEqual({ text: false, before: false, after: false, both: true, gap: false });
    expect(where(anchor, drawn)).toBe('found 11-11 "Done when green."');
    expect(where(anchor, await doc(step(1), ['Step 2', 'Try it by hand.']))).toBe('lost');
    expect(where(anchor, await doc(step(1)))).toBe('lost');
    // The first of the two is known by what follows it.
    expect(where(done(drawn, 0), await doc(step(1), ['Step 2', 'Try it by hand.']))).toMatch(/^(found 5-5 |lost)/);
  });

  it('one in the middle, rewritten with all that is near it, isn’t either', async () => {
    const anchor = done(await doc(step(1), step(2), step(3, 'Write the notes for the release, with a line for each change.')), 1);
    expect(where(anchor, await doc(step(1), ['Step 2', 'Try it by hand.', 'Then tell us.'], ['Step 3', 'Nothing.']))).toBe('lost');
    expect(where(anchor, await doc(step(1), ['Step 2', 'Stays.']))).toBe('lost');
  });

  it('where the old words stand between its neighbours, they are another’s', async () => {
    const drawn = await doc(step(1), step(2), ['Then we write the notes for the release.']);
    const anchor = done(drawn, 1);
    expect(where(anchor, await doc(step(1), ['Step 2', 'Stays.', 'Then we write the notes for the release.']))).toBe('lost');
  });

  it('a neighbour they shared is no proof alone, before or after them', async () => {
    const ends = ['Done when green.', 'And here.', 'Done when green.'];
    const before = done(await doc(step(1), step(2), ends), 1);
    expect(where(before, await doc(step(1), ['Step 2', 'Try it by hand.'], ends))).toBe('lost');
    const next = 'Ask the owner before anything is deleted from the shared folder.';
    const after = done(await doc(['One.', 'Done when green.', next, 'Two.', 'Done when green.', next], ends), 1);
    expect(where(after, await doc(['One.', 'Done when green.', next, 'Two.', 'Try it by hand.'], ends))).toBe('lost');
  });

  it('two alike on both sides are told apart by nothing, also once one is rewritten', async () => {
    const next = 'Ask the owner before anything is deleted from the shared folder.';
    const drawn = (second = 'Done when green.') =>
      doc([suite, 'Done when green.', 'One.'], [suite, second, next], [suite, 'Done when green.', next], ['Four.', 'Done when green.', next]);
    const anchor = done(await drawn(), 1);
    expect(anchor.only).toEqual({ text: false, before: false, after: false, both: false, gap: false });
    expect(where(anchor, await drawn())).toBe('lost');
    expect(where(anchor, await drawn('Try it by hand.'))).toBe('lost');
  });

  it('two neighbours that name different places name none', async () => {
    const next = 'Ask the owner before anything is deleted from the shared folder.';
    const anchor = done(await doc([NEAR, 'Done when green.', next], ['Other.', 'Done when green.']), 0);
    expect(anchor.only).toEqual({ text: false, before: true, after: true, both: true, gap: true });
    expect(where(anchor, await doc([NEAR, 'Done when green.', 'One.'], ['Two.', 'Done when green.', next]))).toBe('lost');
  });

  it('one that was removed leaves its neighbour to the one after it', async () => {
    const next = 'Ask the owner before anything is deleted from the shared folder.';
    const drawn = await doc([NEAR], ['Done when green.', next], ['Done when green.', next]);
    expect(where(done(drawn, 0), drawn)).toBe('found 3-3 "Done when green."');
    expect(where(done(drawn, 0), await doc([NEAR], ['Done when green.', next]))).toBe('lost');
  });

  it('one that was removed leaves its neighbour to the one before it', async () => {
    const drawn = await doc(['Top.'], step(1), step(2), ['Then we write the notes for the release, and tell the owner.']);
    const anchor = done(drawn, 1);
    expect(anchor.only).toEqual({ text: false, before: false, after: true, both: true, gap: false });
    expect(where(anchor, await doc(['Top.'], step(1), ['Then we write the notes for the release, and tell the owner.']))).toBe('lost');
    expect(where(anchor, await doc(['Top.'], ['Step 1', 'Try it by hand.', 'Done when green.'], ['Then we write the notes for the release, and tell the owner.']))).toBe('lost');
    // With another step above, nothing is lost.
    expect(where(anchor, await doc(['Top.'], step(0), step(1), step(2), ['Then we write the notes for the release, and tell the owner.']))).toBe('found 19-19 "Done when green."');
  });
});

describe('14a: rows and sections with the same text around each', () => {
  const doc = (...blocks: string[]) => note(blocks.join('\n\n'));
  const [top, bottom] = ['The owner checks each of these before the release goes out to all.', 'Tell the team in the channel once it is done and nothing is open.'];
  const section = (words: string) => [top, words, bottom];

  it('one that was removed is not the next one, rewritten', async () => {
    const drawn = await doc('Top.', ...section('Alpha runs.'), ...section('Beta runs.'));
    const anchor = on(drawn, 'Alpha runs.');
    expect(anchor.only).toEqual({ text: true, before: true, after: true, both: true, gap: false });
    expect(where(anchor, drawn)).toBe('found 5-5 "Alpha runs."');
    expect(where(anchor, await doc('Top.', ...section('Beta runs.')))).toBe('lost');
    expect(where(anchor, await doc('Top.', ...section('Alpha stops.'), ...section('Beta runs.')))).toBe('lost');
    // The words themselves are still proof.
    expect(where(anchor, await doc('Top.', ...section('Beta runs.'), ...section('Alpha runs.')))).toBe('found 11-11 "Alpha runs."');
  });

  it('nor one with the same words', async () => {
    const anchor = on(await doc(...section('It runs.'), ...section('It runs.')), 'It runs.', 'It runs.', 0);
    expect(where(anchor, await doc(...section('It stops.')))).toBe('lost');
  });

  it('a row of a table, whose other cells every row has', async () => {
    const same = 'checked by the owner in the week before the release goes out';
    const table = (...names: string[]) => note(`| Who | What | When |\n| - | - | - |\n${names.map((name) => `| ${same} | ${name} | ${same} |`).join('\n')}`);
    const anchor = on(await table('alpha', 'beta', 'gamma'), 'beta');
    expect(where(anchor, await table('alpha', 'beta'))).toBe('found 4-4 "beta"');
    expect(where(anchor, await table('gamma'))).toBe('lost');
    expect(where(anchor, await table('alpha', 'gamma'))).toBe('lost');
  });
});

describe('12b: at the start or the end of the document', () => {
  const doc = (...blocks: string[]) => note(blocks.join('\n\n'));

  it('one there stays when the same words elsewhere are removed', async () => {
    const LONG = 'The very same words stand between the two of them, and they are more than sixty characters.';
    const twice = await doc('Retry', LONG, 'Retry');
    const [first, last] = [on(twice, 'Retry'), on(twice, 'Retry', 'Retry', 1)];
    expect(where(first, await doc('Retry', LONG))).toBe('found 1-1 "Retry"');
    expect(where(last, await doc(LONG, 'Retry'))).toBe('found 3-3 "Retry"');
    // It is the one that was removed.
    expect(where(first, await doc(LONG, 'Retry'))).toBe('lost');
    expect(where(last, await doc('Retry', LONG))).toBe('lost');
    // A neighbour they share is still no proof.
    const alike = await doc('Retry', LONG, 'Retry', LONG);
    expect(where(on(alike, 'Retry'), await doc('Retry', LONG))).toBe('lost');
  });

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
    expect([last.after, lines(placePassage(last, await doc(items())))]).toEqual(['', ['found', 3, 121]]);
    // At the document's end it isn't known whether the new lines are inside it.
    expect(lines(placePassage(last, await doc(inside)))).toEqual(['found', 3, 121]);
    expect(lines(placePassage(last, await doc(items(), NEXT, 'More.')))).toEqual(['found', 3, 121]);
  });

  it('nor does one kept only by its start end at a text that stood elsewhere too', async () => {
    const LONG = 'The very same words follow the list and stand further down, more than sixty characters.';
    const items = Array.from({ length: 60 }, (_, i) => `item ${i}`);
    const doc = (...after: string[]) => note([NEAR, ...items, ...after].join('\n\n'));
    const lines = (place: ReturnType<typeof placePassage>) => ('first' in place ? [place.at, place.first, place.last] : place.at);
    const drawn = await doc(LONG, 'Between.', 'More.', LONG);
    const anchor = on(drawn, 'item 0', 'item 59');
    expect([anchor.only.gap, lines(placePassage(anchor, drawn))]).toEqual([false, ['found', 3, 121]]);
    // Untouched, it is known up to its end.
    expect(placePassage(anchor, drawn)).toMatchObject({ end: drawn.text.indexOf('item 59') + 7 });
    expect(lines(placePassage(anchor, await doc('Another.', 'Between.', 'More.', LONG)))).toEqual(['found', 3, 121]);
  });

  it('nor at a text that stands inside it now and after it', async () => {
    const items = Array.from({ length: 60 }, (_, i) => `item ${i}`);
    const anchor = on(await note([NEAR, ...items, NEXT].join('\n\n')), 'item 0', 'item 59');
    expect([anchor.only.gap, anchor.after]).toEqual([true, `\n${NEXT}`]);
    const copied = await note([NEAR, ...items.slice(0, 50), NEXT, ...items.slice(50), NEXT].join('\n\n'));
    expect(placePassage(anchor, copied)).toMatchObject({ at: 'found', first: 3, last: 121 });
  });

  it('one kept only by its start is found by what is before it when its double is removed', async () => {
    const items = Array.from({ length: 60 }, (_, i) => `item ${i}`);
    const anchor = on(await note([NEAR, ...items, NEXT, 'Again.', ...items, 'End.'].join('\n\n')), 'item 0', 'item 59');
    expect([anchor.cut, anchor.only]).toEqual([true, { text: false, before: true, after: false, both: true, gap: true }]);
    expect(placePassage(anchor, await note([NEAR, ...items, NEXT, 'Again.', 'End.'].join('\n\n')))).toMatchObject({ at: 'found', first: 3, last: 121 });
  });
});

describe('the work a large document takes', () => {
  /** A text of equal lines, which is read without drawing it. */
  const plain = (text: string): DrawnNote =>
    ({ type: 'passage', file: null, text, blocks: [{ start: 0, end: text.length, first: 1, last: 1, code: false }], diagrams: [] });
  const took = (run: () => void) => { const from = performance.now(); run(); return performance.now() - from; };
  const line = 'The same line of a list, which stands here again and again.\n';

  it('is bounded where a neighbour stands in many places, and past the bound a passage is lost', () => {
    const anchor = on(plain(`${line}We wait.\n${NEXT}\n`), 'We wait.');
    // The words and one neighbour are gone, and the other is everywhere.
    const large = plain(line.repeat(28_000));
    let place: ReturnType<typeof placePassage> | undefined;
    expect(took(() => { place = placePassage(anchor, large); })).toBeLessThan(1_000);
    expect(place).toEqual({ at: 'lost' });
    const after = (lines: number) =>
      placePassage(anchor, plain(`${line.repeat(lines)}${'x'.repeat(5_000)}\n${line}We stop.\n${NEXT}\n`)).at;
    expect([after(900), after(1_200)]).toEqual(['changed', 'lost']);
  });

  it('is small for many comments on a word that stands everywhere', () => {
    const drawn = plain('the plan and the wait '.repeat(80_000));
    const anchors = Array.from({ length: 50 }, (_, i) => on(drawn, 'the', 'the', i));
    expect(took(() => { for (const anchor of anchors) placePassage(anchor, drawn); })).toBeLessThan(2_000);
  });
});

describe('rules of single cases', () => {
  it('places that overlap are two', async () => {
    const drawn = await note(`${NEAR}\n\nha ha ha`);
    expect(on(drawn, 'ha ha').only.text).toBe(false);
    expect(placePassage({ ...on(drawn, 'ha ha'), before: '', after: 'x', only: { text: true, before: true, after: true, both: true, gap: true } }, drawn)).toEqual({ at: 'lost' });
  });

  it('the end of one kept by its start is looked for up to 20,000 characters on', async () => {
    const items = (n: number) => Array.from({ length: 50 }, (_, i) => `item ${i}${'x'.repeat(n)}`);
    const doc = (n: number, more: string[] = []) => note([NEAR, ...items(n), ...more, NEXT].join('\n\n'));
    const anchor = on(await doc(1), 'item 0x', 'item 49x');
    expect([anchor.cut, anchor.start, anchor.end]).toEqual([true, 3, 101]);
    const last = async (more: string[]) => {
      const place = placePassage(anchor, await doc(1, more));
      return 'first' in place ? place.last : place.at;
    };
    expect(await last(['y'.repeat(19_000)])).toBe(103);
    // Too far: as many lines as it had.
    expect(await last(['y'.repeat(21_000), 'more'])).toBe(101);
  });

  it('a line past a code block’s last is its last', () => {
    const text = 'a\nb\nc';
    const drawn: DrawnNote = { type: 'passage', file: null, text, blocks: [{ start: 0, end: 5, first: 4, last: 5, code: true }], diagrams: [] };
    expect(on(drawn, 'c')).toMatchObject({ start: 5, end: 5 });
  });

  it('text after the code or the list in a tight item has the item’s lines', async () => {
    expect(on(await note('- one\n  ```\n  let a;\n  ```\n  after\n- two'), 'after')).toMatchObject({ start: 1, end: 5 });
    expect(on(await note('- one\n  - inner\n\n  after\n- two'), 'after').end).toBeGreaterThanOrEqual(4);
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

describe('501: a part of a diagram in a document', () => {
  const LOAD = chart({ A: 'Load', B: 'Retry?' });
  const STORE = chart({ A: 'Open', B: 'Store', C: 'Close' });
  /** A paragraph longer than what is kept of a block's surroundings. */
  const p = (words: string) => `${words} ${'and so on '.repeat(7)}`.trim();
  const PLAN = [p('Plan.'), p('How it loads.'), LOAD, p('How it is kept.'), STORE, p('The end.')];
  const put = (at: number, ...blocks: (string | Diagram)[]) => [...PLAN.slice(0, at), ...blocks, ...PLAN.slice(at + 1)];
  const picked = (blocks: (string | Diagram)[], nth: number, id: string, file: string | null = null): PartAnchor => {
    const note = drawnNote(blocks, file);
    const { text } = note.diagrams[nth]!.parts!.find((part) => part.id === id)!;
    return { type: 'part', kind: 'node', id, text, cut: false, lost: false, note: noteBlockAt(note, nth, { kind: 'node', id }) };
  };
  /** On `B` of the first diagram of the plan, looked for in `blocks`: which diagram, and the label now. */
  const now = (blocks: (string | Diagram)[], anchor = picked(PLAN, 0, 'B')): string => {
    const place = placePart(anchor, drawnNote(blocks));
    return `${place.at}${'diagram' in place && place.diagram !== undefined ? ` ${place.diagram}` : ''}${place.at === 'found' ? ` ${place.text}` : ''}`;
  };
  const EDITED = chart({ A: 'Load', B: 'Retry?', X: 'New' });

  it('keeps its block’s lines, source and surroundings, and what of it was the only one', () => {
    expect(picked(PLAN, 0, 'B', 'docs/plan.md').note).toEqual({
      file: 'docs/plan.md', start: 6, end: 8, hash: digest(LOAD.source), before: `${p('How it loads.')}\n`.slice(-60),
      after: `\n${p('How it is kept.')}`.slice(0, 60), once: true, between: true, alone: false, relabelled: false,
    });
    expect(picked(PLAN, 1, 'C').note).toMatchObject({ start: 14, end: 17, alone: true });
    // One that isn't drawn may have the ID too.
    expect(picked([...PLAN, chart({ Z: 'z' }, false)], 1, 'C').note).toMatchObject({ alone: false });
    expect(picked([LOAD, 'x', LOAD, 'y'], 0, 'B').note).toMatchObject({ once: false, between: true });
    expect(digest('a')).toMatch(/^[0-9a-f]{16}$/);
    expect(new Set(['', 'a', 'b', 'ab', 'ba', LOAD.source, STORE.source].map(digest)).size).toBe(7);
  });

  it.each<[string, (string | Diagram)[], string]>([
    ['unchanged', PLAN, 'found 0 Retry?'],
    ['moved below the other one, its surroundings new', ['Plan.', STORE, 'Then.', LOAD], 'found 1 Retry?'],
    ['a copy of it above, with other text around it', ['Copy.', LOAD, 'Of it.', ...PLAN], 'found 1 Retry?'],
    ['edited where it stood', put(2, EDITED), 'found 0 Retry?'],
    ['its label edited', put(2, chart({ A: 'Load', B: 'Again?' })), 'found 0 Again?'],
    ['the part taken out', put(2, chart({ A: 'Load' })), 'lost'],
    ['its diagram deleted, where another has the ID', put(2), 'lost'],
    ['edited, and the text beside it too', [PLAN[0]!, p('How it loads now.').replace(/on$/, 'on.'), EDITED, ...PLAN.slice(3)], 'lost'],
    ['the same source, not drawn', put(2, { ...LOAD, parts: null }), 'found 0 null'],
    ['edited, and not drawn', put(2, { ...EDITED, parts: null }), 'undrawn 0'],
    ['its section deleted', [PLAN[0]!, ...PLAN.slice(3)], 'lost'],
  ])('%s', (_name, blocks, place) => {
    expect(now(blocks)).toBe(place);
  });

  it('of two blocks alike it is in the one with its surroundings, and in neither once that is gone', () => {
    const twice = [p('First.'), LOAD, p('Second.'), LOAD, p('Third.')];
    const [first, second] = [picked(twice, 0, 'B'), picked(twice, 1, 'B')];
    expect([now(twice, first), now(twice, second)]).toEqual(['found 0 Retry?', 'found 1 Retry?']);
    expect(now([p('Top.'), ...twice], second)).toBe('found 1 Retry?');
    // The other one is left alone: it isn't the one that was picked.
    expect(now([twice[0]!, ...twice.slice(2)], first)).toBe('lost');
    // Edited where it stood, with the other one still there.
    expect(now([twice[0]!, chart({ A: 'Load', B: 'Try again' }), ...twice.slice(2)], first)).toBe('found 0 Try again');
    // With the same text around both, nothing tells which.
    const same = ['x'.repeat(70), LOAD, 'y'.repeat(70)];
    expect(now([...same, ...same], picked([...same, ...same], 0, 'B'))).toBe('lost');
    expect(now(same, picked([...same, ...same], 0, 'B'))).toBe('lost');
  });

  describe('in another block than those', () => {
    const REST = ['New text.', chart({ A: 'Open', B: 'Store', C: 'Close', D: 'Sync' }), 'More.'];
    const C = picked(PLAN, 1, 'C');

    it('it is found by an ID that one diagram had, with its label', () => {
      expect(now(REST, C)).toBe('found 0 Close');
      expect(now([...REST, LOAD], C)).toBe('found 0 Close');
    });

    it.each<[string, (string | Diagram)[], PartAnchor, string]>([
      ['with another label', ['x', chart({ C: 'Clear' })], C, 'lost'],
      ['with an ID that was in two diagrams', REST, picked(PLAN, 1, 'B'), 'lost'],
      ['in two diagrams now', [...REST, chart({ C: 'Close' })], C, 'lost'],
      ['with no label', ['x', chart({ C: '', D: 'd' })], picked(['y', chart({ C: '' })], 0, 'C'), 'lost'],
      ['with its ID for a label', ['x', chart({ C: 'C', D: 'd' })], picked(['y', chart({ C: 'C' })], 0, 'C'), 'lost'],
      ['while one that isn’t drawn may have it', ['x', chart({ C: 'Close' }, false)], C, 'undrawn'],
      ['while one that isn’t drawn may have it, though another has it', ['x', chart({ Z: 'z' }, false), 'y', chart({ C: 'Close' })], C, 'undrawn'],
      ['while one that isn’t drawn may have it, though another has it with another label', ['x', chart({ Z: 'z' }, false), 'y', chart({ C: 'Clear' })], C, 'undrawn'],
      ['once it is taken out of its own, edited where it stood', [...put(4, chart({ A: 'Open', B: 'Store' })), chart({ C: 'Close' })], C, 'lost'],
      ['while its own is drawn without it, and another isn’t drawn', [...put(4, chart({ A: 'Open' })), chart({ Q: 'q' }, false)], C, 'lost'],
    ])('%s it isn’t', (_name, blocks, anchor, place) => {
      expect(now(blocks, anchor)).toBe(place);
    });
  });

  it('is elsewhere in a Mermaid panel or another file, and a part of a Mermaid panel in a document', () => {
    const anchor = picked(PLAN, 0, 'B', 'docs/plan.md');
    const { note: _none, ...own } = anchor;
    expect(placePart(anchor, { type: 'part', parts: [{ kind: 'node', id: 'B', text: 'Retry?' }] })).toEqual({ at: 'other' });
    expect(placePart(anchor, drawnNote(PLAN))).toEqual({ at: 'other' });
    expect(placePart(anchor, drawnNote(PLAN, 'docs/plan.md'))).toMatchObject({ at: 'found', diagram: 0 });
    expect(placePart(own, drawnNote(PLAN, 'docs/plan.md'))).toEqual({ at: 'other' });
  });
});
