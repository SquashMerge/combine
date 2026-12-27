import { describe, expect, it } from 'vitest';
import { quoteText, utf8Bytes } from '../../../src/model/commentPrompt';
import { aboutThread, threadAnchor } from '../../../src/renderers/view/addressThread';
import type { BoundDiff, BoundThread, ThreadComment, ThreadLine } from '../../../src/renderers/view/binder';
import { parseDiff, viewedMark } from '../../../src/renderers/view/diffModel';
import { anchorOf, placeOf, sideLines } from '../../../src/renderers/view/diffComments';
import { placeThreads } from '../../../src/renderers/view/reviewThreads';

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

describe('a file as GitHub lists it, whose version before the change isn\'t known', () => {
  const none = '0'.repeat(40);
  const id = `5d6e7f8${'a'.repeat(33)}`;
  const hunk = ['@@ -1,5 +1,4 @@', '-}', ' keep', '-}', ' keep', '-}', '+new', '+}', ''];
  const of = (index: string, items: BoundThread[] = [], body = hunk): BoundDiff => ({
    node: 'diff', path: 'src/retry.ts', status: 'Modified', patch: [index, ...body].join('\n'), threads: { items, total: items.length },
  });
  const listed = `index ${none}..${id}`;
  const whole = 'index 1a2b3c4..5d6e7f8 100644';
  const place = (anchor: Parameters<typeof placeOf>[0], node: BoundDiff) => placeOf(anchor, { files: [node], subject: SUBJECT, complete: true });

  const ways = [[listed, listed], [listed, whole], [whole, listed]] as const;
  /** The user's own comment on old lines of a diff. */
  const own = (node: BoundDiff, from: number, to = from) => {
    const file = parseDiff(node.patch, false);
    const at = (n: number) => file.sections[0]!.hunks.flatMap((each) => sideLines(each, 'old')).find(({ line }) => line.n === n)!.line;
    return anchorOf(file, node, 'old', at(from), at(to), SUBJECT)!;
  };
  /** Old lines of these texts, all removed. */
  const removed = (texts: readonly string[]) => [`@@ -1,${texts.length} +0,0 @@`, ...texts.map((text) => `-${text}`), ''];

  it.each(ways)('a comment on a thread made on %s keeps its line on %s, with the reviews there or not', (made, drawn) => {
    for (const side of ['new', 'old'] as const) {
      const items = [thread({ side, start: 3, end: 3 })];
      const anchor = threadAnchor(of(made, items), items[0]!, 0, SUBJECT)!;
      const kept = { at: side === 'new' ? 'here' : 'moved', side, start: 3, end: 3 };
      for (const now of [items, [], [{ ...items[0]!, outdated: true }]]) expect(place(anchor, of(drawn, now))).toMatchObject(kept);
      // As it is stored once it was sent from there.
      const sent = { ...anchor, ...place(anchor, of(drawn, items)), type: 'diff' as const };
      for (const index of [listed, whole]) expect(place(sent, of(index))).toMatchObject({ side, start: 3, end: 3 });
    }
  });

  it.each(ways)('so does the user\'s own, on a line with twins, from %s to %s', (made, drawn) => {
    const anchor = own(of(made), 3);
    expect(place(anchor, of(drawn))).toMatchObject({ at: 'moved', side: 'old', start: 3, end: 3 });
    // Another text there now, and the line's twins say nothing.
    expect(place(anchor, of(drawn, [], ['@@ -1,5 +1,2 @@', '-}', ' keep', '-other', ' keep', '-}', '']))).toEqual({ at: 'outdated' });
  });

  it.each([[listed, whole], [whole, listed]])('one made on %s isn\'t looked for on other lines of %s', (made, drawn) => {
    const before = removed(['a', 'b', 'c']);
    const after = removed(['b', 'c', 'd']);
    const items = [thread({ side: 'old', start: 2, end: 2 })];
    expect(place(own(of(made, [], before), 2), of(drawn, [], after))).toEqual({ at: 'outdated' });
    expect(place(threadAnchor(of(made, items, before), items[0]!, 0, SUBJECT)!, of(drawn, items, after))).toEqual({ at: 'outdated' });
  });

  it.each([[listed, whole], [whole, listed]])('one made on %s whose quote isn\'t whole is outdated on %s', (made, drawn) => {
    // A line whose end changed past what is quoted, and an unquoted line in the middle of a long range.
    const long = 'x'.repeat(400);
    expect(place(own(of(made, [], removed([`${long}a`])), 1), of(drawn, [], removed([`${long}b`])))).toEqual({ at: 'outdated' });
    const many = Array.from({ length: 24 }, (_, at) => `line ${at + 1}`);
    const anchor = own(of(made, [], removed(many)), 1, 24);
    expect(place(anchor, of(drawn, [], removed(many.map((text, at) => (at === 21 ? 'other' : text)))))).toEqual({ at: 'outdated' });
    // Nothing shows that all of it is the same, so neither is it where nothing changed.
    expect(place(anchor, of(drawn, [], removed(many)))).toEqual({ at: 'outdated' });
    expect(place(own(of(made, [], removed(many)), 1, 20), of(drawn, [], removed(many)))).toMatchObject({ at: 'moved', start: 1, end: 20 });
  });

  it('a version GitHub doesn\'t tell is not the start of one whose ID starts with zeros', () => {
    const items = [thread({ side: 'old', start: 1, end: 1 })];
    const anchor = threadAnchor(of(listed, items, removed(['a'])), items[0]!, 0, SUBJECT)!;
    const zeros = 'index 0000000ab12cd34..1111111 100644';
    expect(place(anchor, of(zeros, items, removed(['a'])))).toMatchObject({ at: 'moved', start: 1, end: 1 });
    expect(place(anchor, of(zeros, items, removed(['b'])))).toEqual({ at: 'outdated' });
  });

  it.each([listed, whole])('a thread listed at the top of its file has no line on %s, with the reviews there or not', (index) => {
    const twin = { text: 'return null;', changed: true, cut: false };
    const of300 = { start: 300, end: 300, was: { start: 300, end: 300, lines: [twin] } };
    const of3 = { start: 3, end: 3, was: { start: 3, end: 3, lines: [twin] } };
    for (const side of ['new', 'old'] as const) {
      const sign = side === 'new' ? '+' : '-';
      const body = (...texts: string[]) => [side === 'new' ? `@@ -0,0 +1,${texts.length} @@` : `@@ -1,${texts.length} +0,0 @@`,
        ...texts.map((text) => sign + text), ''];
      for (const [over, patch] of [
        // Past the cut, and on a line with another text now; each with a twin.
        [of300, body('a', 'return null;', 'b')], [of3, body('return null;', 'a', 'b')],
        // Outdated for its reviewers, though the text is at its numbers.
        [{ ...of3, outdated: true }, body('a', 'b', 'return null;')],
      ] as const) {
        const on = thread({ side, ...over });
        const node = of(index, [on], patch);
        expect(placeThreads(node).listed).toHaveLength(1);
        const anchor = threadAnchor(node, on, null, SUBJECT)!;
        for (const items of [[on], [], [{ ...on, outdated: false }]]) {
          for (const drawn of [listed, whole]) expect(place(anchor, of(drawn, items, patch))).toEqual({ at: 'outdated' });
        }
      }
    }
  });

  it('counts as another diff when what it was before changed', () => {
    expect(viewedMark(of(listed))).toBe(viewedMark(of(listed)));
    expect(viewedMark(of(listed))).not.toBe(viewedMark(of(listed, [], ['@@ -1 +1 @@', '-other', '+new', ''])));
  });
});
