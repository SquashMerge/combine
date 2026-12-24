import { describe, expect, it } from 'vitest';
import {
  addressOf,
  type DiffFile,
  type DisplayRow,
  displayRows,
  isLarge,
  type LineRow,
  parseDiff,
  viewedMark,
} from '../../../src/renderers/view/diffModel';

const patchOf = (...lines: string[]): string => lines.map((line) => `${line}\n`).join('');
const parse = (...lines: string[]): DiffFile => parseDiff(patchOf(...lines), false);

/** One short word per row, so a whole file reads as a list. */
function show(row: DisplayRow): string {
  switch (row.type) {
    case 'line': {
      const sides = `${row.old ? `${row.old.n}:${row.old.text}` : '_'} | ${row.new ? `${row.new.n}:${row.new.text}` : '_'}`;
      return `${row.kind} ${sides}${row.chip ? ` [${row.chip}]` : ''}`;
    }
    case 'fold':
      return `fold ${row.skipped} ${row.heading}`;
    case 'note':
      return `note ${row.side ?? '-'} ${row.text}`;
    case 'plain':
      return `plain ${row.text}`;
    case 'cut':
      return 'cut';
  }
}
const rows = (file: DiffFile, columns: 'one' | 'two' = 'one'): string[] => displayRows(file, columns).map(show);
const lineRows = (file: DiffFile): LineRow[] => displayRows(file, 'one').filter((row) => row.type === 'line');

const HEAD = ['diff --git a/src/sum.ts b/src/sum.ts', 'index 1111111..2222222 100644', '--- a/src/sum.ts', '+++ b/src/sum.ts'];
const HUNK = ['@@ -12,3 +12,4 @@ function total(items)', ' const sum = add(items);', '-const tax = sum * 0.2;', '+const tax = sum * rate;', '+log(tax);', ' return sum + tax;'];

describe('the parser model', () => {
  it('1: numbers both sides, pairs a block by position and keeps git order in one column', () => {
    const file = parse(...HEAD, ...HUNK);
    expect(rows(file)).toEqual([
      'fold 11 function total(items)',
      'context 12:const sum = add(items); | 12:const sum = add(items);',
      'changed 13:const tax = sum * 0.2; | _',
      'changed _ | 13:const tax = sum * rate;',
      'added _ | 14:log(tax);',
      'context 14:return sum + tax; | 15:return sum + tax;',
    ]);
    expect(file).toMatchObject({ id: '1111111..2222222', lines: 10, digits: 2, cut: false });
    expect(file.sections[0]?.hunks[0]).toMatchObject({ oldStart: 12, oldCount: 3, newStart: 12, newCount: 4, skipped: 11 });
    const changed = lineRows(file)[2];
    expect(changed?.pair?.old.text).toBe('const tax = sum * 0.2;');
  });

  it('2: levels pairs in two columns, with a filler side for the rest', () => {
    expect(rows(parse('@@ -1,1 +1,3 @@', '-a', '+b', '+c', '+d'), 'two')).toEqual([
      'changed 1:a | 1:b',
      'added _ | 2:c',
      'added _ | 3:d',
    ]);
    expect(rows(parse('@@ -1,2 +1,1 @@', '-a', '-b', '+c'), 'two')).toEqual(['changed 1:a | 1:c', 'removed 2:b | _']);
  });

  it('2: starts another block at a removal after an addition', () => {
    const file = parse('@@ -1,2 +1,2 @@', '-a', '+b', '-c', '+d');
    expect(file.sections[0]?.hunks[0]?.entries).toMatchObject([
      { kind: 'block', pairs: 1 },
      { kind: 'block', pairs: 1 },
    ]);
  });

  it('1: gives each side of a row its address', () => {
    const file = parse(...HEAD, ...HUNK);
    const [context, removed, added] = lineRows(file);
    const ids = { section: 0, oldId: '1111111', newId: '2222222' };
    expect(addressOf(file, 'src/sum.ts', context!, 'new')).toEqual({ path: 'src/sum.ts', side: 'new', line: 12, ...ids });
    expect(addressOf(file, 'src/sum.ts', removed!, 'old')).toEqual({ path: 'src/sum.ts', side: 'old', line: 13, ...ids });
    expect(addressOf(file, null, added!, 'old')).toBeNull();
    expect(addressOf(file, null, added!, 'new')).toMatchObject({ path: null, line: 13 });
  });

  it('15a: shows and numbers a line the loader cut inside a hunk', () => {
    const file = parseDiff('@@ -1,2 +1,2 @@\n same\n+half a li', true);
    expect(rows(file)).toEqual(['context 1:same | 1:same', 'added _ | 2:half a li', 'cut']);
    expect(lineRows(file)[1]?.new).toMatchObject({ eol: 'none', noNewline: false });
    expect(displayRows(file, 'two').at(-1)).toEqual({ type: 'cut', text: "Patch cut here. The rest of this file wasn't loaded." });
  });

  it.each([
    ['mid-header', 'diff --git a/x b/x\nindex 11'],
    ['a header prefix', 'diff --git a/x b/x\nren'],
    ['the section line', 'diff --git a/x b/x\nold mode 100644\ndiff --gi'],
    ['before any hunk', 'diff --git a/x b/x\nindex 1111111..2222222 100644\n--- a/x\n+++ b/'],
    ['mid-@@', 'diff --git a/x b/x\n--- a/x\n+++ b/x\n@@ -1,4 +1'],
    ['a complete-looking @@', '@@ -1 +1 @@\n-a\n+b\n@@ -9 +9 @@ tail'],
    ['the marker after a hunk', '@@ -1 +1 @@\n-a\n+b\n\\ No newl'],
    ['the marker inside a hunk', '@@ -1,2 +1,2 @@\n-a\n\\ No newl'],
  ])('15a: drops a partial line cut %s', (_name, patch) => {
    const shown = rows(parseDiff(patch, true));
    expect(shown.filter((row) => row.startsWith('plain') || row.startsWith('note'))).toEqual([]);
    expect(shown.at(-1)).toBe('cut');
  });

  it('15a: claims nothing about contents the cut took, and keeps the same lines when not cut', () => {
    expect(rows(parseDiff('diff --git a/x b/x\nnew file mode 100644\n', true))).toEqual(['cut']);
    expect(rows(parseDiff('diff --git a/x b/y\nrename from x\nrename to y\n', true))).toEqual(['cut']);
    expect(rows(parseDiff('@@ -1,4 +1', false))).toEqual(['plain @@ -1,4 +1']);
    expect(rows(parseDiff('', true))).toEqual(['cut']);
  });

  it.each([
    [['diff --git a/x b/x', 'index 1111111..2222222 100644', 'Binary files a/x and b/x differ'], ['note - Binary file, contents not shown.']],
    [
      ['diff --git a/x b/x', 'index 1111111..2222222', 'GIT binary patch', 'literal 1', 'Dabc12', '', 'literal 0', 'HcmV?d00001', ''],
      ['note - Binary file, contents not shown.'],
    ],
    [['diff --git a/x b/x', 'old mode 100644', 'new mode 100755'], ['note - File mode changed: 100644 → 100755.']],
    [['diff --git a/x b/y', 'similarity index 100%', 'rename from x', 'rename to y'], ['note - Renamed, contents unchanged.']],
    [['diff --git a/x b/y', 'similarity index 100%', 'copy from x', 'copy to y'], ['note - Copied, contents unchanged.']],
    [['diff --git a/x b/x', 'new file mode 100644', 'index 0000000..e69de29'], ['note - Empty file.']],
    [['diff --git a/x b/x', 'deleted file mode 100644', 'index e69de29..0000000'], ['note - Empty file.']],
    [
      ['diff --git a/x b/x', 'new file mode 120000', 'index 0000000..1111111', '--- /dev/null', '+++ b/x', '@@ -0,0 +1 @@', '+target', '\\ No newline at end of file'],
      ['note - Symbolic link.', 'added _ | 1:target', 'note new No newline at end of file'],
    ],
    [['diff --git a/x b/x', 'deleted file mode 160000'], ['note - Submodule.']],
  ])('17a: %j', (lines, expected) => {
    expect(rows(parse(...lines))).toEqual(expected);
  });

  it('17a: notes a type change once, over two sections with their own addresses', () => {
    const file = parse(
      'diff --git a/x b/x', 'deleted file mode 100644', 'index 1111111..0000000', '--- a/x', '+++ /dev/null',
      '@@ -1 +0,0 @@', '-text',
      'diff --git a/x b/x', 'new file mode 120000', 'index 0000000..2222222', '--- /dev/null', '+++ b/x',
      '@@ -0,0 +1 @@', '+target',
    );
    expect(rows(file)).toEqual([
      'note - File type changed: 100644 → 120000.',
      'removed 1:text | _',
      'note - Symbolic link.',
      'added _ | 1:target',
    ]);
    expect(file.id).toBe('1111111..0000000+0000000..2222222');
    expect(file.sections).toHaveLength(2);
    const [removed, added] = lineRows(file);
    expect(addressOf(file, 'x', removed!, 'old')).toEqual({ path: 'x', section: 0, side: 'old', line: 1, oldId: '1111111', newId: null });
    expect(addressOf(file, 'x', added!, 'new')).toEqual({ path: 'x', section: 1, side: 'new', line: 1, oldId: null, newId: '2222222' });
  });

  it('17a: reads an all-zero blob ID of any length as null', () => {
    const file = parse(`diff --git a/x b/x`, `index ${'0'.repeat(40)}..abcd`);
    expect(file.sections[0]).toMatchObject({ oldId: null, newId: 'abcd' });
  });

  it('19a: keeps a malformed line as plain text, then numbers the next hunk', () => {
    const file = parse(...HEAD, '@@ -1,2 +1,2 @@', ' a', '?what', '+not placed', 'index 1111111..2222222', '@@ -9 +9 @@', '-b', '+c');
    expect(rows(file)).toEqual([
      'context 1:a | 1:a',
      'plain ?what',
      'plain +not placed',
      'plain index 1111111..2222222',
      'fold 6 ',
      'changed 9:b | _',
      'changed _ | 9:c',
    ]);
  });

  it.each([
    ['an empty line that is no context line', ['@@ -1,2 +1 @@', '-a', '+b', '', '-c'],
      ['changed 1:a | _', 'changed _ | 1:b', 'plain ', 'plain -c']],
    ['an overrun on one side', ['@@ -1,1 +1,2 @@', '-a', '-b'], ['removed 1:a | _', 'plain -b']],
    ['a line after the counts', ['@@ -1 +1 @@', ' a', ' b', '--- c'], ['context 1:a | 1:a', 'plain  b', 'plain --- c']],
    ['a marker with no line', ['@@ -1 +1 @@', '\\ No newline at end of file'], ['plain \\ No newline at end of file']],
    ['a bad range', ['@@ -0,2 +1 @@', '+a'], ['plain @@ -0,2 +1 @@', 'plain +a']],
    ['an unsafe number', ['@@ -9007199254740993 +1 @@'], ['plain @@ -9007199254740993 +1 @@']],
    ['unknown text before any hunk', ['diff --git a/x b/x', 'what', 'index 1111111..2222222'], ['plain what', 'plain index 1111111..2222222']],
    ['a repeated header', ['diff --git a/x b/x', '--- a/x', '+++ b/x', '--- a/y'], ['plain --- a/y']],
  ])('19a: never drops %s', (_name, lines, expected) => {
    expect(rows(parse(...lines))).toEqual(expected);
  });

  it('19a: reads an empty line in a hunk as a blank context line, as diff.suppressBlankEmpty writes it', () => {
    expect(rows(parse('@@ -1,5 +1,5 @@', ' a', '', '-b', '+c', ' d', '', '', 'index 1'))).toEqual([
      'context 1:a | 1:a', 'context 2: | 2:', 'changed 3:b | _', 'changed _ | 3:c', 'context 4:d | 4:d', 'context 5: | 5:',
      'plain ', 'plain index 1',
    ]);
  });

  it('19a: starts the next section inside an unfinished hunk', () => {
    const file = parse('@@ -1,5 +1,5 @@', ' a', ...HEAD, ...HUNK);
    expect(file.sections).toHaveLength(2);
    expect(rows(file).filter((row) => row.startsWith('plain'))).toEqual([]);
  });

  it('20a: chips a pair that differs only in its line ending', () => {
    const file = parseDiff('@@ -1 +1 @@\n-same\r\n+same\n', false);
    expect(rows(file)).toEqual(['changed 1:same | _', 'changed _ | 1:same [line ending: CRLF → LF]']);
    expect(rows(parseDiff('@@ -1 +1 @@\n-same\n+same\r\n', false), 'two')).toEqual(['changed 1:same | 1:same [line ending: LF → CRLF]']);
  });

  it('20a: reads a CR with no LF after it as a line ending, not an invisible character', () => {
    const file = parseDiff('@@ -1 +1 @@\n-foo\r\n+foo\r', false);
    expect(rows(file)).toEqual(['changed 1:foo | _', 'changed _ | 1:foo']);
    expect(lineRows(file)[1]?.new?.eol).toBe('crlf');
  });

  it('20a: chips a pair that differs only in invisible characters, not one that differs in a tab', () => {
    expect(rows(parse('@@ -1 +1 @@', '-ab', '+a\u200bb'), 'two')[0]).toContain('[invisible characters changed]');
    expect(rows(parse('@@ -1 +1 @@', '-ab', '+a\rb'), 'two')[0]).toContain('[invisible characters changed]');
    expect(rows(parse('@@ -1 +1 @@', '-ab', '+a\tb'), 'two')).toEqual(['changed 1:ab | 1:a\tb']);
  });

  it('21: draws no fold line for an added or deleted file, or a gap without a heading', () => {
    const added = parse('@@ -0,0 +1,2 @@', '+a', '+b');
    const deleted = parse('@@ -1,2 +0,0 @@', '-a', '-b');
    expect(added.sections[0]?.hunks[0]?.skipped).toBe(0);
    expect(deleted.sections[0]?.hunks[0]?.skipped).toBe(0);
    expect([...rows(added), ...rows(deleted)].filter((row) => row.startsWith('fold'))).toEqual([]);
    // The sides disagree, so the gap is unknown.
    const uneven = parse('@@ -5 +7 @@', ' a');
    expect(uneven.sections[0]?.hunks[0]?.skipped).toBeNull();
    expect(rows(uneven)).toEqual(['context 5:a | 7:a']);
    expect(rows(parse('@@ -5 +7 @@ fn main()', ' a'))[0]).toBe('fold null fn main()');
  });

  it('21: counts an empty range as anchored after its start line', () => {
    const file = parse('@@ -3,0 +4 @@', '+a', '@@ -10 +10,0 @@', '-b');
    expect(file.sections[0]?.hunks.map((hunk) => hunk.skipped)).toEqual([3, 6]);
  });

  it('1: notes a missing final newline under its line, on its side or across both', () => {
    const both = parse('@@ -1 +1 @@', '-a', '\\ No newline at end of file', '+b', '\\ No newline at end of file');
    expect(rows(both)).toEqual([
      'changed 1:a | _',
      'note old No newline at end of file',
      'changed _ | 1:b',
      'note new No newline at end of file',
    ]);
    expect(rows(both, 'two')).toEqual(['changed 1:a | 1:b', 'note - No newline at end of file']);
    const one = parse('@@ -1 +1 @@', '-a', '+a', '\\ No newline at end of file');
    expect(rows(one, 'two')).toEqual(['changed 1:a | 1:a', 'note new No newline at end of file']);
    const context = parse('@@ -1 +1 @@', ' a', '\\ No newline at end of file');
    expect(rows(context)).toEqual(['context 1:a | 1:a', 'note - No newline at end of file']);
  });

  it('1: fingerprints a patch whose sections lack blob IDs', () => {
    const id = parse('@@ -1 +1 @@', ' a').id;
    expect(id).toMatch(/^f:\d+:[0-9a-f]{16}$/);
    expect(parse('@@ -1 +1 @@', ' a').id).toBe(id);
    expect(parse('@@ -1 +1 @@', ' b').id).not.toBe(id);
    expect(parse(...HEAD, 'diff --git a/y b/y').id).toMatch(/^f:/);
  });

  it('1: calls a file large past 500 physical lines, by newline count', () => {
    expect(isLarge('x\n'.repeat(500))).toBe(false);
    expect(isLarge('x\n'.repeat(501))).toBe(true);
    expect(isLarge(`${'x\n'.repeat(500)}x`)).toBe(true);
    expect(parse(...HEAD).lines).toBe(4);
  });

  it('1: parses a patch of 28,000 lines', () => {
    const body = Array.from({ length: 28_000 }, (_, index) => (index % 2 === 0 ? '-a' : '+b'));
    const patch = patchOf(...HEAD, '@@ -1,14000 +1,14000 @@', ...body);
    const file = parseDiff(patch, false);
    expect(file.lines).toBe(28_005);
    expect(file.digits).toBe(5);
    expect(displayRows(file, 'one')).toHaveLength(28_000);
    expect(displayRows(file, 'two')).toHaveLength(14_000);
  });
});

describe('the viewed mark', () => {
  const node = (patch: string, more: object = {}) => ({ path: 'src/sum.ts', patch, ...more });
  const mark = (...lines: string[]) => viewedMark(node(patchOf(...lines)));
  const same = mark(...HEAD, ...HUNK);

  it('1: is the same for other hunk text and for longer IDs of the same blobs', () => {
    expect(same).toMatch(/^[0-9a-f]{8}$/);
    expect(mark(...HEAD, '@@ -1,1 +1,1 @@', '-a', '+index 3333333..4444444')).toBe(same);
    expect(mark('index 11111119abc..22222229abc 100644', ...HUNK)).toBe(same);
    expect(viewedMark(node(patchOf(...HEAD, ...HUNK).replaceAll('\n', '\r\n')))).toBe(same);
  });

  it('2: is another for another ID, mode or path', () => {
    const others = [
      mark('index 1111112..2222222 100644', ...HUNK),
      mark('index 1111111..2222223 100644', ...HUNK),
      mark('index 1111111..2222222 100755', ...HUNK),
      mark('old mode 100644', 'new mode 100755', 'index 1111111..2222222', ...HUNK),
      viewedMark(node(patchOf(...HEAD, ...HUNK), { path: 'src/other.ts' })),
    ];
    expect(new Set([same, ...others]).size).toBe(6);
  });

  it('3: is another for a cut patch or a binary file with a new ID', () => {
    const cut = (id: string) => viewedMark(node(`index 1111111..${id} 100644\n@@ -1,9 +1,9 @@\n a`, { truncated: true }));
    expect(cut('2222222')).not.toBe(cut('3333333'));
    const binary = (id: string) => mark(`index 1111111..${id} 100644`, 'Binary files a/x and b/x differ');
    expect(binary('2222222')).not.toBe(binary('3333333'));
  });

  it('4: counts the whole patch, the status and the counts without an index line', () => {
    const bare = (patch: string, more: object = {}) => viewedMark(node(patch, { status: 'Modified', additions: 1, ...more }));
    const patch = patchOf('old mode 100644', 'new mode 100755', '@@ -1,1 +1,1 @@', '-a', '+b');
    expect(bare(patch)).toBe(bare(patch));
    const all = [bare(patch), bare(patch.replace('+b', '+c')), bare(patch, { additions: 2 }), bare(patch, { deletions: 1 }),
      bare(patch, { status: 'Renamed' })];
    expect(new Set(all).size).toBe(5);
  });
});
