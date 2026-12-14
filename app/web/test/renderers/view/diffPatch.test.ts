// @vitest-environment node
import { describe, expect, it } from 'vitest';
import { projectDiffPage } from '../../../src/renderers/view/diffPatch';
import type { DiffRow } from '../../../src/renderers/view/diffPatch';

function row(kind: DiffRow['kind'], text: string, oldLine: number | null = null, newLine: number | null = null): DiffRow {
  return { kind, text, oldLine, newLine };
}

describe('projectDiffPage', () => {
  it('numbers multiple hunks while preserving prefixes, whitespace and bare CR', () => {
    const mixed = '@@ -4,2 +8,2 @@ section';
    const added = '@@ -20,0 +30 @@';
    const removed = '@@ -40 +0,0 @@';
    const empty = '@@ -0,0 +0,0 @@';
    const patch = [
      'diff --git a/demo b/demo', '--- a/demo', '+++ b/demo',
      mixed, ' before\t ', '-old\rtext', '+new\r', '',
      added, '+added', removed, '-removed', empty, 'Binary files differ\r',
    ].join('\r\n');

    expect(projectDiffPage(patch, 0)).toEqual({
      lineCount: 14,
      pageCount: 1,
      blocks: [
        row('literal', 'diff --git a/demo b/demo'),
        row('literal', '--- a/demo'),
        row('literal', '+++ b/demo'),
        row('hunk', mixed),
        row('context', ' before\t ', 4, 8),
        row('deletion', '-old\rtext', 5),
        row('addition', '+new\r', null, 9),
        row('literal', ''),
        row('hunk', added),
        row('addition', '+added', null, 30),
        row('hunk', removed),
        row('deletion', '-removed', 40),
        row('hunk', empty),
        row('literal', 'Binary files differ\r'),
      ],
    });
  });

  it('counts physical lines without inventing an empty row after a delimiter', () => {
    expect(projectDiffPage('', 0)).toEqual({ lineCount: 0, pageCount: 0, blocks: [] });
    expect(projectDiffPage('\n\r\n', 0)).toEqual({
      lineCount: 2,
      pageCount: 1,
      blocks: [row('literal', ''), row('literal', '')],
    });
    expect(projectDiffPage('@@ -1 +1 @@\r', 0).blocks).toEqual([row('literal', '@@ -1 +1 @@\r')]);
  });

  it('keeps partial hunk numbering, treats the newline marker literally, and resets on malformed body', () => {
    const partial = '@@ -10,3 +20,3 @@';
    const malformed = '@@ -1,7 +2,7 @@';
    const final = '@@ -40,2 +50,2 @@';
    const marker = '\\ No newline at end of file';
    const patch = [
      partial, ' unfinished',
      malformed, ' a', ' b', ' c', marker, ' d', ' e', '\tbad prefix', '+no gutter',
      final, ' final',
    ].join('\n');

    expect(projectDiffPage(patch, 0).blocks).toEqual([
      row('hunk', partial),
      row('context', ' unfinished', 10, 20),
      row('hunk', malformed),
      row('context', ' a', 1, 2),
      row('context', ' b', 2, 3),
      row('context', ' c', 3, 4),
      row('literal', marker),
      row('context', ' d', 4, 5),
      row('context', ' e', 5, 6),
      row('literal', '\tbad prefix'),
      row('literal', '+no gutter'),
      row('hunk', final),
      row('context', ' final', 40, 50),
    ]);
  });

  it('drops both gutters on an overrun, even when the other side still has coverage', () => {
    const first = '@@ -1 +10,2 @@';
    const second = '@@ -20,2 +30 @@';
    const patch = [
      first, ' matched', ' would overrun old', '+now literal',
      second, '+new', '+would overrun new', '-now literal',
    ].join('\n');

    expect(projectDiffPage(patch, 0).blocks).toEqual([
      row('hunk', first),
      row('context', ' matched', 1, 10),
      row('literal', ' would overrun old'),
      row('literal', '+now literal'),
      row('hunk', second),
      row('addition', '+new', null, 30),
      row('literal', '+would overrun new'),
      row('literal', '-now literal'),
    ]);
  });

  it('numbers through the largest safe inclusive line and then stops', () => {
    const max = Number.MAX_SAFE_INTEGER;
    const header = `@@ -${max - 1},2 +${max} @@`;
    const patch = [header, ' last context', '-last deletion', '-outside hunk'].join('\n');

    expect(projectDiffPage(patch, 0).blocks).toEqual([
      row('hunk', header),
      row('context', ' last context', max - 1, max),
      row('deletion', '-last deletion', max),
      row('literal', '-outside hunk'),
    ]);
  });

  it('draws malformed or unsafe headers literally and clears an active hunk', () => {
    const valid = '@@ -1,2 +1,2 @@';
    const invalid = [
      '@@@ -1 -1 +1 @@@',
      '@@ -1 +1 @@suffix',
      '@@ -1 +١ @@',
      '@@ -1 +0 @@',
      '@@ -9007199254740992,0 +1 @@',
      '@@ -1 +1,9007199254740992 @@',
      '@@ -9007199254740991,2 +1 @@',
    ];
    const patch = invalid.flatMap((header) => [valid, ' kept', header, '+no gutter']).join('\n');

    expect(projectDiffPage(patch, 0).blocks).toEqual(invalid.flatMap((header) => [
      row('hunk', valid),
      row('context', ' kept', 1, 1),
      row('literal', header),
      row('literal', '+no gutter'),
    ]));
  });

  it('uses the whole context run to decide whether to collapse each page fragment', () => {
    const metadata = Array.from({ length: 198 }, () => 'diff metadata');
    const header = '@@ -7,4 +20,5 @@';
    const patch = [...metadata, header, ' a', ' b', ' c', ' d', '+added'].join('\n');

    expect(projectDiffPage(patch, 0)).toEqual({
      lineCount: 204,
      pageCount: 2,
      blocks: [
        ...metadata.map((text) => row('literal', text)),
        row('hunk', header),
        { kind: 'unchanged', rows: [row('context', ' a', 7, 20)] },
      ],
    });
    expect(projectDiffPage(patch, 1)).toEqual({
      lineCount: 204,
      pageCount: 2,
      blocks: [
        { kind: 'unchanged', rows: [
          row('context', ' b', 8, 21),
          row('context', ' c', 9, 22),
          row('context', ' d', 10, 23),
        ] },
        row('addition', '+added', null, 24),
      ],
    });
  });

  it('returns only the exact requested page of a long run, without cutting long lines', () => {
    const header = '@@ -10,401 +20,402 @@';
    const context = Array.from({ length: 401 }, (_, index) =>
      index === 199 ? ` ${'long'.repeat(3000)}` : ` context ${index}`);
    const patch = [header, ...context, '+end', 'trailer'].join('\n');
    const rows = context.map((text, index) => row('context', text, 10 + index, 20 + index));
    const expected = [
      [row('hunk', header), { kind: 'unchanged', rows: rows.slice(0, 199) }],
      [{ kind: 'unchanged', rows: rows.slice(199, 399) }],
      [{ kind: 'unchanged', rows: rows.slice(399) }, row('addition', '+end', null, 421), row('literal', 'trailer')],
      [],
    ];

    for (const [pageIndex, blocks] of expected.entries()) {
      expect(projectDiffPage(patch, pageIndex)).toEqual({ lineCount: 404, pageCount: 3, blocks });
    }
  });
});
