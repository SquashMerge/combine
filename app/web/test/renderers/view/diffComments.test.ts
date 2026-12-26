import { describe, expect, it } from 'vitest';
import type { BoundDiff } from '../../../src/renderers/view/binder';
import { anchorOf, placeOf, QUOTE_BYTES, QUOTE_LINE_BYTES } from '../../../src/renderers/view/diffComments';
import type { DiffAnchor, DiffSubject } from '../../../src/model/panelThreads';
import { parsedFile } from '../../../src/renderers/view/diffList';
import { displayRows } from '../../../src/renderers/view/diffModel';
import type { Columns, DiffLine, Side } from '../../../src/renderers/view/diffModel';

const PATH = 'src/retry.ts';
const node = (...patch: string[]): BoundDiff => ({ node: 'diff', path: PATH, patch: patch.map((line) => `${line}\n`).join('') });
const PATCH = [
  'index 1a2b3c4..5d6e7f8 100644',
  '@@ -10,5 +10,6 @@',
  ' const wait = base;', '-const max = 1;', '+const max = 2;', '+const min = 0;', ' use(max);', ' use(wait);', '-end();', '+finish();',
  '@@ -40,2 +41,2 @@',
  ' far();', ' away();',
];
const DIFF = node(...PATCH);
const SUBJECT: DiffSubject = { id: '0123456789abcdef', label: 'acme/widgets#12' };

/** The line as a row of that layout draws it. */
function line(diff: BoundDiff, side: Side, n: number, columns: Columns = 'one', section = 0): DiffLine {
  for (const row of displayRows(parsedFile(diff), columns)) {
    if (row.type === 'line' && row.section === section && row[side]?.n === n) return row[side];
  }
  throw new Error(`no ${side} line ${n}`);
}
const anchor = (diff: BoundDiff, side: Side, from: number, to = from, subject: DiffSubject | null = SUBJECT): DiffAnchor =>
  anchorOf(parsedFile(diff), diff, side, line(diff, side, from), line(diff, side, to), subject)!;
const place = (of: DiffAnchor, files: BoundDiff[], over: { subject?: DiffSubject | null; complete?: boolean } = {}) =>
  placeOf(of, { files, subject: SUBJECT, complete: true, ...over });
/** The patch with other blob IDs, and lines replaced. */
const later = (ids: string, change: (lines: string[]) => string[] = (lines) => lines) =>
  node(`index ${ids} 100644`, ...change(PATCH.slice(1)));

describe('anchorOf', () => {
  it.each(['one', 'two'] as const)('takes an unchanged, a removed, an added and a changed line, in %s column(s)', (columns) => {
    const make = (side: Side, n: number) => {
      const at = line(DIFF, side, n, columns);
      return anchorOf(parsedFile(DIFF), DIFF, side, at, at, SUBJECT);
    };
    const quoted = (text: string, changed: boolean) => [{ text, changed, cut: false }];
    expect(make('new', 10)).toEqual({
      type: 'diff', path: PATH, side: 'new', section: 0, start: 10, end: 10, blob: '5d6e7f8',
      lines: quoted('const wait = base;', false), subject: SUBJECT, lost: false,
    });
    expect(make('old', 10)).toMatchObject({ side: 'old', blob: '1a2b3c4', lines: quoted('const wait = base;', false) });
    expect(make('old', 11)).toMatchObject({ side: 'old', start: 11, blob: '1a2b3c4', lines: quoted('const max = 1;', true) });
    expect(make('new', 11)).toMatchObject({ start: 11, lines: quoted('const max = 2;', true) });
    expect(make('new', 12)).toMatchObject({ start: 12, lines: quoted('const min = 0;', true) });
  });

  it('takes a range either way round, of its own side only', () => {
    const range = anchor(DIFF, 'new', 13, 11);
    expect(range).toMatchObject({ start: 11, end: 13 });
    expect(range.lines.map(({ text }) => text)).toEqual(['const max = 2;', 'const min = 0;', 'use(max);']);
    expect(anchor(DIFF, 'old', 10, 12).lines.map(({ text }) => text)).toEqual(['const wait = base;', 'const max = 1;', 'use(max);']);
  });

  it('names the second section of a file and its blob', () => {
    const two = node('diff --git a/x b/x', 'deleted file mode 100644', 'index 1111111..0000000', '@@ -1 +0,0 @@', '-old',
      'diff --git a/x b/x', 'new file mode 120000', 'index 0000000..2222222', '@@ -0,0 +1 @@', '+target');
    const at = line(two, 'new', 1, 'one', 1);
    expect(anchorOf(parsedFile(two), two, 'new', at, at, null)).toMatchObject({ section: 1, blob: '2222222', subject: null });
  });

  it('refuses two lines of different hunks, and a file without a path', () => {
    const file = parsedFile(DIFF);
    expect(anchorOf(file, DIFF, 'new', line(DIFF, 'new', 10), line(DIFF, 'new', 41), null)).toBeNull();
    const { path: _path, ...bare } = DIFF;
    expect(anchorOf(file, bare, 'new', line(DIFF, 'new', 10), line(DIFF, 'new', 10), null)).toBeNull();
  });

  it('quotes at most 20 lines and 2,000 bytes, and 400 bytes of a line, by whole characters', () => {
    const added = (texts: string[]) => node(`@@ -0,0 +1,${texts.length} @@`, ...texts.map((text) => `+${text}`));
    const many = anchor(added(Array.from({ length: 25 }, (_, at) => `line ${at + 1}`)), 'new', 1, 25);
    expect(many).toMatchObject({ start: 1, end: 25 });
    expect(many.lines).toHaveLength(20);
    const bytes = (text: string) => new TextEncoder().encode(text).length;
    const wide = anchor(added(Array.from({ length: 6 }, () => `x${'é😀'.repeat(200)}`)), 'new', 1, 6);
    expect(wide.lines.every(({ text, cut }) => cut && bytes(text) <= QUOTE_LINE_BYTES && bytes(text) > QUOTE_LINE_BYTES - 4)).toBe(true);
    expect(wide.lines.every(({ text }) => !/\p{Surrogate}/u.test(text))).toBe(true);
    const total = wide.lines.reduce((sum, { text }) => sum + bytes(text), 0);
    expect(total).toBeLessThanOrEqual(QUOTE_BYTES);
    expect(wide.lines).toHaveLength(Math.floor(QUOTE_BYTES / bytes(wide.lines[0]!.text)));
    expect(anchor(added(['x'.repeat(400)]), 'new', 1).lines[0]).toEqual({ text: 'x'.repeat(400), changed: true, cut: false });
  });
});

describe('placeOf, by the first rule that holds', () => {
  const lines = anchor(DIFF, 'new', 12, 13);

  it('1: a diff of something else is other, before anything is looked for', () => {
    expect(place(lines, [DIFF], { subject: { id: 'f'.repeat(16), label: '' } })).toEqual({ at: 'other' });
    expect(place(lines, [DIFF], { subject: null })).toEqual({ at: 'other' });
    expect(place(anchor(DIFF, 'new', 12, 13, null), [DIFF], { subject: null })).toMatchObject({ at: 'here' });
  });

  it('2, 3: a file that is missing is unloaded while pages are to load, else gone, renamed too', () => {
    const renamed: BoundDiff = { ...DIFF, path: 'src/other.ts', old_path: PATH };
    expect(place(lines, [renamed], { complete: false })).toEqual({ at: 'unloaded' });
    expect(place(lines, [renamed])).toEqual({ at: 'gone' });
  });

  it('4: the same blob keeps the numbers, whatever happened to the other side and to the hunks', () => {
    const wider = node('index 9999999..5d6e7f8 100644', '@@ -8,3 +8,6 @@', ' a();', ' b();', ' const wait = base;',
      '+const max = 2;', '+const min = 0;', '+use(max);');
    expect(place(lines, [wider])).toEqual({ at: 'here', side: 'new', section: 0, start: 12, end: 13, blob: '5d6e7f8' });
  });

  it('4: compares IDs over the shorter, of seven characters or more, and an all-zero one with nothing', () => {
    const elsewhere = (lines_: string[]) => ['@@ -10,2 +10,4 @@', ' new();', '+lines();', '+here();', ' now();', ...lines_.slice(-3)];
    expect(place(lines, [later('1a2b3c4d5e..5d6e7f8a9b', elsewhere)])).toMatchObject({ at: 'here', start: 12, blob: '5d6e7f8a9b' });
    expect(place(lines, [later('1a2b3c4..5d6e7f9', elsewhere)])).toEqual({ at: 'outdated' });
    const short = anchor(later('1a2b..5d6e'), 'new', 12);
    expect(place(short, [later('1a2b..5d6e', elsewhere)])).toEqual({ at: 'outdated' });
    const zero: DiffAnchor = { ...lines, blob: '0000000' };
    expect(place(zero, [later('1a2b3c4..0000000')])).toMatchObject({ at: 'moved', start: 12, blob: null });
  });

  it('5: the same blob with one of the lines out of the diff is hidden, though its text is elsewhere', () => {
    const less = node('index 1a2b3c4..5d6e7f8 100644', '@@ -10,2 +10,3 @@', ' const wait = base;', '-const max = 1;', '+const max = 2;', '+const min = 0;');
    expect(place(lines, [less])).toEqual({ at: 'hidden' });
  });

  it('6: another blob is searched for the lines, in a row on that side', () => {
    const moved = later('1a2b3c4..7777777', (each) => ['@@ -5,2 +5,3 @@', ' top();', '+added();', ' next();',
      each[0]!.replace('+10', '+11'), ...each.slice(1)]);
    expect(place(lines, [moved])).toEqual({ at: 'moved', side: 'new', section: 0, start: 13, end: 14, blob: '7777777' });
    // Between the two lines there is another now.
    expect(place(lines, [later('1a2b3c4..7777777', (each) => ['@@ -10,5 +10,7 @@', ...each.slice(1, 5), '+log();', ...each.slice(5)])]))
      .toEqual({ at: 'outdated' });
    // The text is there, on the other side.
    const removed = node('index 7777777..8888888 100644', '@@ -1,2 +0,0 @@', '-const min = 0;', '-use(max);');
    expect(place(lines, [removed])).toEqual({ at: 'outdated' });
  });

  it('a draft about a thread that was found nowhere isn\'t searched for by its quote alone', () => {
    const again = later('1a2b3c4..7777777');
    const about = { url: 'https://example.com/pull/12#a', author: 'alice' } as unknown as NonNullable<DiffAnchor['about']>;
    expect(place({ ...lines, about, blob: null }, [again])).toEqual({ at: 'outdated' });
    expect(place({ ...lines, blob: null }, [again])).toMatchObject({ at: 'moved' });
    expect(place({ ...lines, about }, [again])).toMatchObject({ at: 'moved' });
  });

  it('6a: compared with another base, only the same blob keeps its lines, until the base is back', () => {
    const base = (label: string) => ({ subject: { id: SUBJECT.id, label } });
    const moved = later('1a2b3c4..7777777');
    expect(place(lines, [moved], base(SUBJECT.label))).toMatchObject({ at: 'moved' });
    expect(place(lines, [moved], base('acme/widgets#12 (7e7e7e7)'))).toEqual({ at: 'outdated' });
    expect(place(lines, [DIFF], base('acme/widgets#12 (7e7e7e7)'))).toMatchObject({ at: 'here', start: 12 });
    expect(place(lines, [], base('acme/widgets#12 (7e7e7e7)'))).toEqual({ at: 'gone' });
  });

  it('7: lines found twice, a cut quote, and a range past the quote are outdated', () => {
    const twice = later('1a2b3c4..7777777', (each) => [...each, '@@ -60,0 +61,2 @@', '+const min = 0;', '+use(max);']);
    expect(place(lines, [twice])).toEqual({ at: 'outdated' });
    const again = later('1a2b3c4..7777777');
    expect(place(lines, [again])).toMatchObject({ at: 'moved' });
    expect(place({ ...lines, lines: lines.lines.map((each) => ({ ...each, cut: true })) }, [again])).toEqual({ at: 'outdated' });
    const long = Array.from({ length: 21 }, (_, at) => `+line ${at + 1}`);
    const before = node('index 1a2b3c4..5d6e7f8 100644', '@@ -0,0 +1,21 @@', ...long);
    const after = node('index 1a2b3c4..7777777 100644', '@@ -0,0 +1,21 @@', ...long);
    expect(place(anchor(before, 'new', 1, 20), [after])).toMatchObject({ at: 'moved' });
    expect(place(anchor(before, 'new', 1, 21), [after])).toEqual({ at: 'outdated' });
  });
});
