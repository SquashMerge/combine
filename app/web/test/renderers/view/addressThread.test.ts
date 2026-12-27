import { describe, expect, it } from 'vitest';
import { quoteText, utf8Bytes } from '../../../src/model/commentPrompt';
import { aboutThread, threadAnchor } from '../../../src/renderers/view/addressThread';
import type { BoundDiff, BoundThread, ThreadComment, ThreadLine } from '../../../src/renderers/view/binder';
import { placeOf } from '../../../src/renderers/view/diffComments';

const SUBJECT = { id: 'pr/12', label: 'acme/widgets#12' };
const LINK = 'https://git.example/acme/widgets/pull/12#discussion_r1';
const said = (author: string, body_markdown: string, over: Partial<ThreadComment> = {}): ThreadComment =>
  ({ author, created_at: '2026-01-01T00:00:00Z', url: LINK, body_markdown, cut: false, hidden: false, ...over });
const thread = (over: Partial<BoundThread> = {}): BoundThread => ({
  id: 't1', url: LINK, side: 'new', start: 11, end: 11, resolved: false, outdated: false,
  comments: [said('alice', 'Why two?')], comments_total: 1, ...over,
});
const lines = (from: number, to: number, text = (n: number) => `line ${n}`): ThreadLine[] =>
  Array.from({ length: to - from + 1 }, (_, at) => ({ text: text(from + at), changed: true, cut: false }));
/** A hunk of added lines from `first`, after another one. */
const added = (first: number, count: number, text = (n: number) => `line ${n}`): BoundDiff => ({
  node: 'diff', path: 'src/retry.ts',
  patch: ['index 1a2b3c4..5d6e7f8 100644', '@@ -1,2 +1,2 @@', '-one', '+two', ' three', `@@ -${first},0 +${first},${count} @@`,
    ...lines(first, first + count - 1, text).map((line) => `+${line.text}`), ''].join('\n'),
});

describe('what a thread’s comment takes along', () => {
  it('is the first comment and the latest, and how many others there are', () => {
    expect(aboutThread(thread({ comments: [said('alice', 'Why?'), said('bob', 'x'), said('carol', 'Agreed.', { cut: true })], comments_total: 7 })))
      .toEqual({ url: LINK, said: [{ author: 'alice', text: 'Why?', cut: false }, { author: 'carol', text: 'Agreed.', cut: true }], left: 5 });
    expect(aboutThread(thread())).toEqual({ url: LINK, said: [{ author: 'alice', text: 'Why two?', cut: false }], left: 0 });
  });

  it('never has a hidden one, and is nothing when all are', () => {
    const hidden = (author: string) => said(author, '', { hidden: true });
    expect(aboutThread(thread({ comments: [hidden('alice'), said('bob', 'b'), said('carol', 'c'), hidden('dave')], comments_total: 4 })))
      .toMatchObject({ said: [{ author: 'bob' }, { author: 'carol' }], left: 2 });
    expect(aboutThread(thread({ comments: [hidden('alice'), said('bob', 'b')], comments_total: 2 }))).toMatchObject({ said: [{ author: 'bob' }], left: 1 });
    expect(aboutThread(thread({ comments: [hidden('alice')] }))).toBeNull();
    expect(threadAnchor(added(11, 1), thread({ comments: [hidden('alice')] }), 0, SUBJECT)).toBeNull();
  });

  it('keeps to the limits of the host, in whole characters, and cuts the latest first', () => {
    const of = (first: string, last: string) => aboutThread(thread({ comments: [said('é'.repeat(51), first), said('b', last)], comments_total: 2 }))!;
    const some = of('x'.repeat(1_995), 'ééé');
    expect(some.said).toEqual([{ author: 'é'.repeat(50), text: 'x'.repeat(1_995), cut: false }, { author: 'b', text: 'éé', cut: true }]);
    expect(some.left).toBe(0);
    expect(of('x'.repeat(1_994), 'ééé').said[1]).toEqual({ author: 'b', text: 'ééé', cut: false });
    // Not even one character of it fits, so it is counted.
    expect(of('x'.repeat(1_999), 'é')).toMatchObject({ said: [{ cut: false }], left: 1 });
    expect(of('x'.repeat(2_001), 'y')).toMatchObject({ said: [{ text: 'x'.repeat(2_000), cut: true }], left: 1 });
    // One with no text is still somebody's.
    expect(of('x'.repeat(2_000), '')).toMatchObject({ said: [{}, { author: 'b', text: '', cut: false }], left: 0 });
    expect(aboutThread(thread({ comments: [said('', 'x')] }))!.said[0]!.author).toBe('unknown');
  });

  it('leaves out a link that can’t be typed', () => {
    for (const url of ['http://git.example/1', 'https://git.example/é', `https://git.example/${'x'.repeat(300)}`]) {
      expect(aboutThread(thread({ url }))!.url).toBeNull();
    }
  });
});

describe('41a: the lines it is for', () => {
  const start = (node: BoundDiff, over: Partial<BoundThread>, section: number | null = 0) => {
    const made = threadAnchor(node, thread(over), section, SUBJECT)!;
    // The host takes it, and what is typed ends with the line the thread is on.
    expect(made.lines).toHaveLength(made.end - made.start + 1);
    expect(made.lines.length).toBeLessThanOrEqual(20);
    expect(made.lines.reduce((sum, { text }) => sum + utf8Bytes(text), 0)).toBeLessThanOrEqual(2_000);
    expect(quoteText(made, true).at(-1)).toContain(`${made.end} + `);
    return [made.start, made.end];
  };

  it('is its own range where that is in the hunk', () => {
    const node = added(11, 60);
    expect(threadAnchor(node, thread({ start: 12, end: 13 }), 0, SUBJECT)).toEqual({
      type: 'diff', path: 'src/retry.ts', side: 'new', section: 0, start: 12, end: 13, blob: '5d6e7f8', lines: lines(12, 13),
      subject: SUBJECT, lost: false, about: { url: LINK, said: [{ author: 'alice', text: 'Why two?', cut: false }], left: 0 },
    });
    expect(threadAnchor(node, thread({ side: 'old', start: 1, end: 1 }), 0, SUBJECT))
      .toMatchObject({ side: 'old', blob: '1a2b3c4', lines: [{ text: 'one', changed: true, cut: false }] });
  });

  it('starts at the hunk’s first line for a range from above it', () => expect(start(added(11, 5), { start: 2, end: 13 })).toEqual([11, 13]));

  it('covers as many lines as it was written on for a range from the other side', () => {
    const was = { start: 68, end: 70, lines: lines(68, 70) };
    expect(start(added(11, 80), { start: undefined, end: 70, was } as Partial<BoundThread>)).toEqual([68, 70]);
    expect(start(added(69, 5), { start: undefined, end: 70, was } as Partial<BoundThread>)).toEqual([69, 70]);
    expect(start(added(11, 80), { start: undefined, end: 70 } as Partial<BoundThread>)).toEqual([70, 70]);
  });

  it('starts later when the quote would stop before its last line', () => {
    expect(start(added(11, 60), { start: 21, end: 50 })).toEqual([31, 50]);
    // 400 bytes a line, so five of them.
    expect(start(added(11, 60, (n) => `${n}${'é'.repeat(300)}`), { start: 21, end: 30 })).toEqual([26, 30]);
  });

  it('is nothing for a line that isn’t there, and for a file without a path', () => {
    expect(threadAnchor(added(11, 5), thread({ end: 99 }), 0, SUBJECT)).toBeNull();
    expect(threadAnchor(added(11, 5), thread(), 1, SUBJECT)).toBeNull();
    expect(threadAnchor({ ...added(11, 5), path: '' }, thread(), 0, SUBJECT)).toBeNull();
  });

  it('41: is the lines a listed one was written on, of no version, which the diff has no more', () => {
    const node = added(11, 5);
    const { start: _start, end: _end, ...listed } = thread({ outdated: true, was: { start: 30, end: 32, lines: lines(30, 32, (n) => `gone ${n}`) } });
    const made = threadAnchor(node, listed, null, SUBJECT)!;
    expect(made).toMatchObject({ section: 0, start: 30, end: 32, blob: null, lost: false, about: { url: LINK } });
    expect(placeOf(made, { files: [node], subject: SUBJECT, complete: true })).toEqual({ at: 'outdated' });
    // Only the last lines are known.
    expect(start(node, { ...listed, was: { start: 2, end: 32, lines: lines(13, 32) } }, null)).toEqual([13, 32]);
    // A plugin may send more lines than there can be up to the last one.
    expect(start(node, { ...listed, was: { start: 1, end: 2, lines: lines(1, 5) } }, null)).toEqual([1, 2]);
    expect(threadAnchor(node, thread({ was: { start: 5, end: 5, lines: [{ text: 'x', changed: false, cut: true }] } }), null, SUBJECT)!.lines)
      .toEqual([{ text: 'x', changed: false, cut: true }]);
    // On the whole file.
    expect(threadAnchor(node, thread(), null, SUBJECT)).toBeNull();
  });
});
