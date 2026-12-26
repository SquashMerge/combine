import { describe, expect, it } from 'vitest';
import { coverageOf, type DrawnTexts, isKnown, itemText, placeInTexts, type TextCoverage } from '../../src/model/itemTexts';
import type { DiffSubject, PassageAnchor, TextName } from '../../src/model/panelThreads';
import { passageAt } from '../../src/model/passage';
import { drawnNote } from '../support/drawnNote';

const SUBJECT: DiffSubject = { id: '0123456789abcdef', label: 'acme/widgets#12' };
const ALL: TextCoverage = { comment: true, review: true };
type Text = [part: TextName['part'], id: string | null, ...blocks: string[]];

const drawn = (texts: Text[], over: Partial<DrawnTexts> = {}): DrawnTexts => ({
  type: 'texts', subject: SUBJECT, complete: ALL,
  texts: texts.map(([part, id, ...blocks]) => ({ part, id, note: drawnNote(blocks) })), ...over,
});

/** The comment on `words` of one of the texts. */
function on(from: DrawnTexts, text: number, words: string): PassageAnchor {
  const { part, id, note } = from.texts[text]!;
  const start = note!.text.indexOf(words);
  return { ...passageAt(note!, start, start + words.length)!, of: itemText(SUBJECT, { part, id, author: null, url: null }) };
}

const SAME = 'We wait twice as long.';
const DESCRIPTION: Text = ['description', null, 'The queue is slow.'];
const ONE: Text = ['comment', 'c1', 'First.', SAME];
const TWO: Text = ['comment', 'c2', 'Second.', SAME];
const REVIEW: Text = ['review', 'https://tracker.test/r1', SAME];
const before = drawn([DESCRIPTION, ONE, TWO, REVIEW]);

describe('515: a passage of a record’s text', () => {
  it('is found in its own text, wherever that is now, and in no other with the same words', () => {
    for (const at of [1, 2, 3]) expect(placeInTexts(on(before, at, SAME), before)).toMatchObject({ at: 'found', text: at });
    const added = drawn([DESCRIPTION, ['comment', 'c0', SAME], TWO, ONE, REVIEW]);
    expect(placeInTexts(on(before, 1, SAME), added)).toMatchObject({ at: 'found', text: 3 });
    // A review and a comment with one ID are two texts.
    const alike = drawn([['comment', 'x', SAME], ['review', 'x', SAME]]);
    expect(placeInTexts(on(alike, 1, SAME), alike)).toMatchObject({ at: 'found', text: 1 });
  });

  it('is lost once its own text says something else, though another still says it', () => {
    const edited = drawn([DESCRIPTION, ['comment', 'c1', 'First.'], TWO, REVIEW]);
    expect(placeInTexts(on(before, 1, SAME), edited)).toEqual({ at: 'lost', text: 1 });
  });

  it('is gone with its text only when all of them are there, and otherwise not loaded', () => {
    const without = (complete: TextCoverage) => drawn([TWO], { complete });
    for (const [at, complete, place] of [
      [1, ALL, 'gone'], [1, { comment: false, review: true }, 'unloaded'],
      [3, ALL, 'gone'], [3, { comment: true, review: false }, 'unloaded'],
      [0, { comment: false, review: false }, 'gone'],
    ] as const) expect(placeInTexts(on(before, at, before.texts[at]!.note!.text), without(complete))).toEqual({ at: place });
  });

  it('is rewritten when something else stands between its neighbours, though its words are elsewhere in its text', () => {
    const [near, next] = ['The first try can fail for many reasons.', 'The queue is then read from its start.'];
    const one = (...blocks: string[]) => drawn([DESCRIPTION, ['comment', 'c1', ...blocks], TWO]);
    const anchor = on(one(near, SAME, next), 1, SAME);
    const report = `${SAME} It was also written in the last report.`;
    const edited = one(near, 'Use one attempt.', next, report);
    const place = placeInTexts(anchor, edited);
    expect(place).toMatchObject({ at: 'changed', text: 1 });
    expect('start' in place && edited.texts[1]!.note!.text.slice(place.start, place.end)).toBe('Use one attempt.');
    // Moved as a whole block it is found.
    expect(placeInTexts(anchor, one(near, 'Use one attempt.', next, SAME))).toMatchObject({ at: 'found', text: 1 });
  });

  it('isn’t gone while a text of its kind has no ID, which may be it', () => {
    const unnamed = (part: TextName['part']) => drawn([DESCRIPTION, [part, null, SAME], ['comment', 'c9', SAME]]);
    expect(placeInTexts(on(before, 1, SAME), unnamed('comment'))).toEqual({ at: 'unloaded' });
    expect(placeInTexts(on(before, 1, SAME), unnamed('review'))).toEqual({ at: 'gone' });
    expect(placeInTexts(on(before, 3, SAME), unnamed('review'))).toEqual({ at: 'unloaded' });
  });

  it('has no place in a text that can’t be told from another or whose lines aren’t known', () => {
    const anchor = on(before, 1, SAME);
    expect(placeInTexts(anchor, drawn([ONE, ['comment', 'c1', SAME]]))).toEqual({ at: 'unloaded' });
    expect(placeInTexts(anchor, { ...before, texts: before.texts.map((text) => ({ ...text, note: null })) })).toEqual({ at: 'unloaded' });
  });

  it('has none in another record, whose texts may have the same IDs, nor has a comment on a document', () => {
    const anchor = on(before, 1, SAME);
    expect(placeInTexts(anchor, { ...before, subject: { ...SUBJECT, id: 'fedcba9876543210' } })).toEqual({ at: 'other' });
    const { of: _of, ...note } = anchor;
    expect(placeInTexts(note, before)).toEqual({ at: 'other' });
    // The label is only what it is called.
    expect(placeInTexts(anchor, { ...before, subject: { ...SUBJECT, label: 'acme/widgets#13' } })).toMatchObject({ at: 'found' });
  });
});

describe('515: a text', () => {
  it('is known by an ID that no other has, a description by being the only one', () => {
    const known = (...texts: Pick<TextName, 'part' | 'id'>[]) => texts.map((text) => isKnown(text, texts));
    expect(known({ part: 'description', id: null }, { part: 'comment', id: 'a' }, { part: 'review', id: 'a' })).toEqual([true, true, true]);
    expect(known({ part: 'comment', id: 'a' }, { part: 'comment', id: 'a' }, { part: 'comment', id: 'b' })).toEqual([false, false, true]);
    expect(known({ part: 'description', id: null }, { part: 'description', id: null })).toEqual([false, false]);
    expect(known({ part: 'comment', id: null }, { part: 'review', id: '' }, { part: 'description', id: 'a' })).toEqual([false, false, false]);
    expect(known({ part: 'comment', id: 'é'.repeat(256) }, { part: 'review', id: `${'é'.repeat(256)}a` })).toEqual([true, false]);
  });

  it('is kept with a name and a link the daemon takes', () => {
    const name: TextName = { part: 'comment', id: 'c1', author: 'ann', url: 'https://tracker.test/12#c1' };
    expect(itemText(SUBJECT, name)).toEqual({ ...name, subject: SUBJECT });
    const long = itemText(SUBJECT, { ...name, author: 'é'.repeat(60), url: 'http://tracker.test/12' });
    expect([long.author, long.url]).toEqual(['é'.repeat(50), null]);
    expect(itemText(SUBJECT, { ...name, author: '', url: null })).toMatchObject({ author: null, url: null });
  });

  it('is one of all there are only where the record says so', () => {
    const issue = (record: unknown) => coverageOf('combine/issue_detail@1', record);
    expect(issue({ comments_coverage: 'All comments shown', comments: [] })).toEqual({ comment: true, review: false });
    for (const record of [{ comments: [] }, { comments_coverage: 'Showing 30 of 40 comments', comments: [] }, null]) {
      expect(issue(record)).toEqual({ comment: false, review: false });
    }
    const pull = (record: unknown) => coverageOf('combine/pull_request_detail@1', record);
    expect(pull({ comments: [], reviews: [] })).toEqual(ALL);
    expect(pull({ comments: [], comments_total: 40, reviews: [], reviews_total: 2 })).toEqual({ comment: false, review: false });
    expect(pull({})).toEqual({ comment: false, review: false });
    expect(coverageOf('user/other@1', { comments: [], reviews: [], comments_coverage: 'All comments shown' })).toEqual({ comment: false, review: false });
  });
});
