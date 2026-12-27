import { expect, it } from 'vitest';
import { treeRows } from '../../../src/renderers/view/diffTreeRows';

const rows = (paths: string[], collapsed: string[] = []) =>
  treeRows(paths.map((path, index) => ({ index, path })), new Set(collapsed));

/** A row as its indent, name, place among its siblings and what it stands for. */
const show = (paths: string[], collapsed?: string[]) => rows(paths, collapsed).map((row) =>
  `${'  '.repeat(row.level - 1)}${row.name} ${row.position}/${row.size} ${row.type === 'file' ? row.index
    : `${row.collapsed ? '+' : '-'}${row.path} [${row.files.join()}]`}`);

it('23: nests files under their folders, joins a folder that holds only one, and keeps the list\'s order', () => {
  expect(show(['a.md', 'src/lib/deep/one.ts', 'src/lib/deep/two.ts', 'src/main.ts', 'z.md'])).toEqual([
    'a.md 1/3 0',
    'src 2/3 -src [1,2,3]',
    '  lib/deep 1/2 -src/lib/deep [1,2]',
    '    one.ts 1/2 1',
    '    two.ts 2/2 2',
    '  main.ts 2/2 3',
    'z.md 3/3 4',
  ]);
  expect(show(['src/lib/deep/one.ts'])).toEqual(['src/lib/deep 1/1 -src/lib/deep [0]', '  one.ts 1/1 0']);
});

it('23: gives a folder split across the order one row, where its first file is', () => {
  expect(show(['src/a.ts', 'docs/b.md', 'src/c.ts'])).toEqual([
    'src 1/2 -src [0,2]', '  a.ts 1/2 0', '  c.ts 2/2 2', 'docs 2/2 -docs [1]', '  b.md 1/1 1',
  ]);
});

it('23: hides what is under a collapsed folder, which still says what it holds', () => {
  const paths = ['src/lib/one.ts', 'src/lib/two.ts', 'src/main.ts', 'z.md'];
  expect(show(paths, ['src/lib'])).toEqual([
    'src 1/2 -src [0,1,2]', '  lib 1/2 +src/lib [0,1]', '  main.ts 2/2 2', 'z.md 2/2 3',
  ]);
  expect(show(paths, ['src', 'src/lib'])).toEqual(['src 1/2 +src [0,1,2]', 'z.md 2/2 3']);
  expect(rows(paths).map((row) => row.parent)).toEqual([-1, 0, 1, 1, 0, -1]);
});

it('23: names each row apart when a path is repeated or odd', () => {
  const odd = rows(['a.ts', 'a.ts', '/etc/x', 'dir/']);
  expect(new Set(odd.map((row) => row.key)).size).toBe(odd.length);
  expect(odd.every((row) => row.name !== '')).toBe(true);
});
