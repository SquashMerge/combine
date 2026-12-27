import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { act, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import type { KindDraw } from '../../../src/panels/dataPanelMachine';
import { KindResultView } from '../../../src/panels/KindResultView';
import { OPEN_URL_ATTRIBUTE } from '../../../src/renderers/links';
import { View } from '../../../src/renderers/view/View';
import { KIND_HASH, pageContent } from '../../fixtures/paging';
import { geometry } from '../../support/viewGeometry';

const DIFF = { node: 'diff', patch: '/patch', truncated: '/truncated' };
const FILE = {
  ...DIFF, path: '/path', old_path: '/old_path', status: '/status', additions: '/additions',
  deletions: '/deletions', binary: '/binary',
};

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

function draw(record: Record<string, unknown>, { view = FILE as unknown, width = 640 } = {}) {
  geometry({ height: 4_000, width });
  return render(<View view={view} records={[record]} nowMs={0} zone={0} />);
}

const all = (root: ParentNode, selector: string) => [...root.querySelectorAll<HTMLElement>(selector)];
const texts = (root: ParentNode, selector: string) => all(root, selector).map((element) => element.textContent);

/** Each drawn row as what a reader sees: the CSS draws the numbers and the sign from attributes. */
function lines(root: ParentNode): string[] {
  return all(root, '.combine-view__diff-lines [class$="-row"], .combine-view__diff-lines [class$="-note"], '
    + '.combine-view__diff-lines [class$="-fold"], .combine-view__diff-lines [class$="-cut"]').map((row) => {
    if (row.className !== 'combine-view__diff-row') return `${row.className.split('__diff-')[1]}: ${row.textContent}`;
    const [old, next] = all(row, '.combine-view__diff-num').map((cell) => cell.dataset.n ?? '_');
    const sign = row.querySelector<HTMLElement>('.combine-view__diff-sign')!.dataset.s ?? ' ';
    return `${old} ${next} ${sign} ${row.querySelector('.combine-view__diff-code')!.textContent}`;
  });
}

const patch = (...body: string[]) => body.join('\n');

it('1: numbers both sides, signs each kind and keeps git order in one column, with no header line drawn', () => {
  const { container } = draw({
    path: 'src/sum.ts', status: 'Modified', additions: 2, deletions: 1,
    patch: patch('diff --git a/src/sum.ts b/src/sum.ts', 'index 1111111..2222222 100644', '--- a/src/sum.ts',
      '+++ b/src/sum.ts', '@@ -12,3 +12,4 @@ function total(items)', ' const sum = add(items);',
      '-const tax = sum * 0.2;', '+const tax = sum * rate;', '+log(tax);', ' return sum + tax;', ''),
  });
  expect(lines(container)).toEqual([
    'fold: 11 unchanged lines · function total(items)',
    '12 12   const sum = add(items);',
    '13 _ ~− const tax = sum * 0.2;',
    '_ 13 ~+ const tax = sum * rate;',
    '_ 14 + log(tax);',
    '14 15   return sum + tax;',
  ]);
  expect(container.textContent).not.toMatch(/diff --git|index |@@|--- |\+\+\+ /);
  expect(screen.getByRole('group', { name: '11 unchanged lines not shown, in function total(items)' })).toBeTruthy();
  expect(screen.getByRole('group', { name: 'Line 12: const sum = add(items);' })).toBeTruthy();
  expect(screen.getByRole('group', { name: 'Changed, old line 13: const tax = sum * 0.2;' })).toBeTruthy();
  expect(screen.getByRole('group', { name: 'Changed, new line 13: const tax = sum * rate;' })).toBeTruthy();
  expect(screen.getByRole('group', { name: 'Added, line 14: log(tax);' })).toBeTruthy();
  const root = container.querySelector<HTMLElement>('.combine-view__diff')!;
  expect(root.dataset).toMatchObject({ layout: 'one', path: 'src/sum.ts', oldId: '1111111', newId: '2222222' });
  const changed = screen.getByRole('group', { name: 'Changed, old line 13: const tax = sum * 0.2;' });
  expect([changed.dataset.oldLine, changed.dataset.newLine, changed.dataset.section]).toEqual(['13', undefined, undefined]);
  // The text of a diff is its code: nothing that copies or reads it holds a number or a sign.
  expect(changed.textContent).toBe('const tax = sum * 0.2;');
  const button = screen.getByRole('button', { name: 'src/sum.ts, modified, 2 added, 1 removed' });
  expect(button.getAttribute('aria-expanded')).toBe('true');
  expect(button.textContent).toBe('src/sum.tsModified+2−1');
});

it.each([
  ['mid-line', '@@ -1,2 +1,2 @@\n one\n+tw', ['1 1   one', '_ 2 + tw']],
  ['mid-header', 'diff --git a/x b/x\nindex 11', []],
  ['mid-@@', '@@ -1 +1 @@\n one\n@@ -9', ['1 1   one']],
  ['before any hunk', 'diff --git a/x b/x\n--- a/x\n+++ b/x\n', []],
])('15b: draws a patch cut %s with the cut row last', (_name, text, before) => {
  const { container } = draw({ path: 'x', patch: text, truncated: true });
  expect(lines(container)).toEqual([...before, "cut: Patch cut here. The rest of this file wasn't loaded."]);
  expect(screen.getByRole('button').textContent).toBe('xpartly loaded');
});

const head = (...more: string[]) => patch('diff --git a/x b/x', ...more, '');

it.each([
  ['binary', head('index 1111111..2222222 100644', 'Binary files a/x and b/x differ'), {},
    ['note: Binary file, contents not shown.']],
  ['binary by its record alone', '', { binary: true }, ['note: Binary file, contents not shown.']],
  ['binary by its record, over a header', head('index 1111111..2222222 100644'), { binary: true },
    ['note: Binary file, contents not shown.']],
  ['mode only', head('old mode 100644', 'new mode 100755'), {}, ['note: File mode changed: 100644 → 100755.']],
  ['rename only', head('similarity index 100%', 'rename from a', 'rename to x'), {},
    ['note: Renamed, contents unchanged.']],
  ['copy', head('similarity index 100%', 'copy from a', 'copy to x'), {}, ['note: Copied, contents unchanged.']],
  ['empty', head('new file mode 100644', 'index 0000000..e69de29'), {}, ['note: Empty file.']],
])('17b: draws %s as notes only', (_name, text, extra, expected) => {
  const { container } = draw({ path: 'x', patch: text, ...extra });
  const notes = all(container, '.combine-view__diff-note').map((row) => `note: ${row.textContent}`);
  expect(notes).toEqual(expected);
  expect(container.querySelector('.combine-view__diff-row')).toBeNull();
  expect(screen.queryByText('No patch text.')).toBeNull();
});

it('17b: draws a type change once, over both of its sections', () => {
  const { container } = draw({
    path: 'x', patch: patch(
      'diff --git a/x b/x', 'deleted file mode 100644', 'index 1111111..0000000', '--- a/x', '+++ /dev/null',
      '@@ -1 +0,0 @@', '-text',
      'diff --git a/x b/x', 'new file mode 120000', 'index 0000000..2222222', '--- /dev/null', '+++ b/x',
      '@@ -0,0 +1 @@', '+target', '',
    ),
  });
  expect(lines(container)).toEqual([
    'note: File type changed: 100644 → 120000.', '1 _ − text', 'note: Symbolic link.', '_ 1 + target',
  ]);
  expect(all(container, '.combine-view__diff-row').map((row) => row.dataset.section)).toEqual([undefined, '1']);
});

it('17b: keeps the words for an empty patch, with the cut row when it was cut', () => {
  const { container } = draw({ path: 'x', patch: '', truncated: true });
  expect(screen.getByText('No patch text.').localName).toBe('p');
  expect(texts(container, '.combine-view__diff-cut')).toEqual(["Patch cut here. The rest of this file wasn't loaded."]);
});

const UNSENT = { path: 'big.lock', status: 'Modified', additions: 9000, deletions: 8000, patch: '', truncated: true, url: 'https://github.com/acme/widget/pull/42/files#diff-1' };

it('says that a file’s changes weren’t sent, with the link to them', () => {
  const { container } = draw(UNSENT, { view: { ...FILE, url: '/url' } });
  expect(texts(container, 'h3 .combine-view__diff-type')).toEqual(['Modified', 'not loaded']);
  expect(screen.getByRole('button').getAttribute('aria-label')).toBe('big.lock, modified, 9000 added, 8000 removed, not loaded');
  expect(container.querySelector('.combine-view__empty')!.textContent)
    .toBe('The changes of this file weren’t sent. It may be binary or too large, or only its name or mode changed. Open in browser');
  expect(screen.getByRole('link', { name: 'Open in browser' }).getAttribute(OPEN_URL_ATTRIBUTE)).toBe(UNSENT.url);
  expect(container.querySelector('.combine-view__diff-cut')).toBeNull();
});

it('refuses a link that isn’t https', () => {
  const { container } = draw({ ...UNSENT, url: 'http://github.com/acme' }, { view: { ...FILE, url: '/url' } });
  expect(container.querySelector('.combine-view__diff')).toBeNull();
});

const RENAMED = {
  path: 'src/cart/totals/total.ts', old_path: 'src/basket/total.ts', status: 'Renamed', additions: 1, deletions: 0,
  patch: patch('rename from src/basket/total.ts', 'rename to src/cart/totals/total.ts', '@@ -0,0 +1 @@', '+x'),
};

it('18: draws the old and new path on one line when wide, and the old one under it when narrow', () => {
  const wide = draw(RENAMED, { width: 896 });
  expect(texts(wide.container, '.combine-view__diff-path')).toEqual([RENAMED.old_path, RENAMED.path]);
  expect(wide.container.querySelector('.combine-view__diff-renamed')).toBeNull();
  expect(wide.container.querySelector('h3')!.hasAttribute('data-tall')).toBe(false);
  wide.unmount();
  vi.restoreAllMocks();

  const narrow = draw(RENAMED, { width: 640 });
  expect(texts(narrow.container, '.combine-view__diff-path')).toEqual([RENAMED.path]);
  expect(screen.getByText(`from ${RENAMED.old_path}`).title).toBe(RENAMED.old_path);
  expect(narrow.container.querySelector('h3')!.dataset.tall).toBe('true');
  expect(lines(narrow.container)).toEqual(['_ 1 + x']);
});

it("18: says both paths in a renamed file's name, and one where they are the same", () => {
  const renamed = draw(RENAMED);
  expect(screen.getByRole('button', {
    name: 'src/cart/totals/total.ts, renamed from src/basket/total.ts, 1 added, 0 removed',
  })).toBeTruthy();
  renamed.unmount();
  vi.restoreAllMocks();
  draw({ ...RENAMED, old_path: RENAMED.path, status: undefined });
  expect(screen.getByRole('button', { name: 'src/cart/totals/total.ts, 1 added, 0 removed' })).toBeTruthy();
});

it('18: drops whole middle directories from a path too long for the header, never its name', () => {
  const path = `src/${'deeply-nested-directory/'.repeat(6)}total.ts`;
  const { container } = draw({ path, patch: '' }, { width: 320 });
  const shown = container.querySelector<HTMLElement>('.combine-view__diff-path')!;
  expect(shown.textContent).toMatch(/^src\/…\/(?:deeply-nested-directory\/)*total\.ts$/);
  expect(shown.textContent!.length).toBeLessThan(path.length);
  expect(shown.title).toBe(path);
  expect(shown.childNodes).toHaveLength(1);
});

it('19b: draws a malformed line with no number, sign or tint, then numbers the next hunk', () => {
  const { container } = draw({ path: 'x', patch: patch('@@ -1 +1 @@', '?what <b>', '@@ -7 +7 @@', ' seven') });
  expect(lines(container)).toEqual(['_ _   ?what <b>', 'fold: 5 unchanged lines', '7 7   seven']);
  const plain = container.querySelector<HTMLElement>('.combine-view__diff-row')!;
  expect(plain.dataset.kind).toBe('plain');
  expect([plain.getAttribute('role'), plain.dataset.oldLine, plain.dataset.newLine]).toEqual([null, undefined, undefined]);
  expect(container.querySelector('b')).toBeNull();
});

it.each([
  ['-same\r\n+same', 'line ending: CRLF → LF'],
  ['-ab\n+a\u200bb', 'invisible characters changed'],
])('20b: shows why a pair that looks equal differs, in a chip and in the label', (pair, chip) => {
  const { container } = draw({ path: 'x', patch: `@@ -1 +1 @@\n${pair}\n` });
  expect(texts(container, '.combine-view__diff-chip')).toEqual([chip]);
  const row = container.querySelectorAll<HTMLElement>('.combine-view__diff-row')[1]!;
  expect(row.getAttribute('aria-label')).toMatch(new RegExp(`^Changed, new line 1: .*, ${chip}$`, 's'));
  expect(row.querySelector('.combine-view__diff-code')!.textContent).not.toContain(chip);
});

/** Each two-column row as its sides: number, sign and code, or nothing where the side is filler. */
function sides(root: ParentNode): [string, string][] {
  return all(root, '.combine-view__diff-row').map((row) => (['old', 'new'] as const).map((side) => {
    const part = (name: string) => row.querySelector<HTMLElement>(`.combine-view__diff-${name}[data-side="${side}"]`)!;
    if (part('code').dataset.filler !== undefined) return 'filler';
    return `${part('num').dataset.n} ${part('sign').dataset.s ?? ' '} ${part('code').textContent}`;
  }) as [string, string]);
}

it('2: keeps the pairs of an uneven block level in two columns, with filler opposite the rest', () => {
  const { container } = draw({
    path: 'x', patch: patch('@@ -12,3 +12,4 @@', ' sum', '-tax 0.2', '+tax rate', '+log', ' return', ''),
  }, { width: 1_000 });
  expect(container.querySelector<HTMLElement>('.combine-view__diff')!.dataset.layout).toBe('two');
  expect(sides(container)).toEqual([
    ['12   sum', '12   sum'],
    ['13 ~ tax 0.2', '13 ~ tax rate'],
    ['filler', '14 + log'],
    ['14   return', '15   return'],
  ]);
  expect(screen.getByRole('group', { name: 'Changed, old line 13: tax 0.2, new line 13: tax rate' })).toBeTruthy();
  expect(all(container, '.combine-view__diff-row[data-first]').map((row) => row.dataset.kind))
    .toEqual(['context', 'changed', 'added', 'context']);
});

it('22b: keeps the missing final newline note on its side in two columns, with filler opposite', () => {
  const { container } = draw(
    { path: 'x', patch: patch('@@ -1 +1 @@', '-a', '\\ No newline at end of file', '+b', '') }, { width: 1_000 },
  );
  const note = container.querySelector<HTMLElement>('.combine-view__diff-note')!;
  expect(note.querySelector<HTMLElement>('span[data-side="old"]')!.textContent).toBe('No newline at end of file');
  expect(note.querySelector<HTMLElement>('.combine-view__diff-filler')!.dataset.side).toBe('new');
});

it('22a: notes a missing final newline under its line in one column', () => {
  const { container } = draw({ path: 'x', patch: patch('@@ -1 +1 @@', '-a', '\\ No newline at end of file', '+b', '') });
  expect(lines(container)).toEqual(['1 _ ~− a', 'note: No newline at end of file', '_ 1 ~+ b']);
});

it.each([
  ['a binary file', { status: 'Modified', binary: true, patch: 'Binary files a/x and b/x differ' }, 'modified'],
  ['a renamed file', { status: 'Renamed', old_path: 'y', patch: 'rename from y\nrename to x' }, 'renamed from y'],
  ['a changed mode', { status: 'Modified', patch: 'old mode 100644\nnew mode 100755' }, 'modified'],
  ['an empty file', { status: 'Added', patch: '' }, 'added'],
])('shows no counts for %s', (_name, record, said) => {
  const { container } = draw({ path: 'x', additions: 0, deletions: 0, ...record });
  expect(container.querySelector('.combine-view__diff-additions, .combine-view__diff-deletions')).toBeNull();
  expect(screen.getByRole('button', { name: `x, ${said}` })).toBeTruthy();
});

it('33: takes the first line in sight by its keys where a diff has no header', () => {
  draw({ patch: patch('@@ -0,0 +1,30 @@', ...Array.from({ length: 30 }, (_, i) => `+line ${i + 1}`)) }, { view: DIFF });
  const region = screen.getByRole('region', { name: 'Patch' });
  // The panel starts 200px down the window, and is scrolled by five lines.
  vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockImplementation(function (this: HTMLElement) {
    if (this === region) return new DOMRect(0, 200, 640, 360);
    const n = Number(this.dataset.newLine);
    return n ? new DOMRect(0, 200 + (n - 6) * 18, 640, 18) : new DOMRect();
  });
  act(() => region.focus());
  fireEvent.keyDown(region, { key: 'ArrowDown' });
  expect((document.activeElement as HTMLElement).dataset.newLine).toBe('6');
});

it('33: gives a diff outside a list without a path no header or toolbar, and a capped region of its own', () => {
  const lineCount = 3_000;
  const long = patch(`@@ -0,0 +1,${lineCount} @@`, ...Array.from({ length: lineCount }, (_, i) => `+line ${i + 1}`));
  geometry({ height: 360 });
  const { container } = render(<View view={DIFF} records={[{ patch: long }]} nowMs={0} zone={0} />);
  expect(container.querySelector('h3, .combine-view__diff-toolbar, [aria-expanded]')).toBeNull();
  const region = screen.getByRole('region', { name: 'Patch' });
  expect([region.tabIndex, region.dataset.own]).toEqual([0, 'true']);
  // A file without a header can't be folded, so a large one starts with its first step open.
  expect(screen.getByRole('button', { name: 'Show 500 more lines (2,500 left)' }).hasAttribute('tabindex')).toBe(false);
  const mounted = () => all(container, '.combine-view__diff-row').map((row) => Number(row.dataset.newLine));
  expect(mounted()[0]).toBe(1);
  expect(mounted().length).toBeLessThanOrEqual(200);
  Object.defineProperty(region, 'scrollTop', { value: 400 * 18, writable: true });
  fireEvent.scroll(region);
  expect(mounted()).toContain(401);
  expect(mounted().length).toBeLessThanOrEqual(400);
});

it.each([
  { file: true, page: false },
  { file: false, page: true },
])('15b: KindResultView draws the file\'s cut flag ($file), not the result page\'s ($page)', ({ file, page }) => {
  geometry({ height: 500 });
  const pageResult = pageContent('1', [{
    path: 'src/main.ts', status: 'Modified', binary: false,
    additions: 1, deletions: 0, patch: '@@ -0,0 +1 @@\n+added', truncated: file,
  }], null, page);
  const kind: KindDraw = {
    token: 1,
    kind: { hash: KIND_HASH, definition: { record: 'combine/diff@1', view: DIFF } },
    content: { ...pageResult, descriptor: { ...pageResult.descriptor, recordType: 'combine/diff@1' } },
  };
  render(
    <KindResultView draw={kind} preparing={false} visible greyed={false}
      openUrlPort={{ openUrl: vi.fn() }} onPrepared={vi.fn()} />,
  );
  expect(screen.getByText('added')).toBeTruthy();
  expect(screen.queryByText(/Patch cut here/) !== null).toBe(file);
});

it('1: draws file names and patch text only as text, and the empty fallback when there are no files', () => {
  const title = '<a href="https://example.test/path" id="file">file</a>';
  const code = ['<b>one</b>', 'href="two"', '<img src=x onerror=alert(1)>', '  https://example.test/new  \t'];
  const view = { node: 'list', item: FILE, empty: { node: 'empty', text: '<b title="none">No files.</b>' } };
  geometry({ height: 500 });
  const records = [{ path: title, status: '<i>odd</i>', patch: patch('@@ -0,0 +1,4 @@', ...code.map((line) => `+${line}`)) }];
  const { container, rerender } = render(<View view={view} records={records} nowMs={0} zone={0} />);
  expect(texts(container, '.combine-view__diff-code')).toEqual(code);
  expect(container.querySelector('.combine-view__diff-type')!.textContent).toBe('<i>odd</i>');
  expect(container.querySelector('a, img, input, i, b, object, [href], [id], [onclick]')).toBeNull();
  rerender(<View view={view} records={[]} nowMs={0} zone={0} />);
  expect(container.firstElementChild?.textContent).toBe('<b title="none">No files.</b>');
  expect(container.querySelector('.combine-view__diff')).toBeNull();
});

/** What `property` the stylesheet gives an element: by the selectors' weight, then their order. */
function styled(element: Element, property: string): string | undefined {
  const css = readFileSync(resolve(import.meta.dirname, '../../../src/renderers/view/diff.css'), 'utf8')
    .replace(/\/\*[\s\S]*?\*\//g, '');
  const weight = (selector: string) => (selector.replace(/:is\(([^,)]*)[^)]*\)/g, '$1')
    .match(/\.[\w-]+|\[[^\]]*\]|:[\w-]+/g) ?? []).length;
  let best = { weight: -1, value: undefined as string | undefined };
  for (const [, selectors, body] of css.matchAll(/([^{}]+)\{([^}]*)\}/g)) {
    const value = new RegExp(`(?:^|;)\\s*${property}:\\s*([^;]+)`).exec(body!)?.[1];
    if (value === undefined) continue;
    for (const selector of selectors!.split(/,(?![^(]*\))/).map((each) => each.trim())) {
      if (element.matches(selector) && weight(selector) >= best.weight) best = { weight: weight(selector), value };
    }
  }
  return best.value;
}

it.each([
  ['a short line', 'same', 'line ending: CRLF → LF', '-same\r\n+same'],
  ['a long line', 'long', 'line ending: CRLF → LF', `-${'long '.repeat(60)}\r\n+${'long '.repeat(60)}`],
  ['a marked line', 'ab', 'invisible characters changed', '-ab\n+a\u200bb'],
])('20b: keeps the new side of a chip row in its own column, with %s', (_name, _text, chip, pair) => {
  const { container } = draw({ path: 'x', patch: `@@ -1 +1 @@\n${pair}\n` }, { width: 1_000 });
  const row = container.querySelector<HTMLElement>('.combine-view__diff-row')!;
  const code = row.querySelector('.combine-view__diff-code[data-side="new"]')!;
  expect(row.querySelector('.combine-view__diff-chip')!.textContent).toBe(chip);
  // Both are in the sixth column, so nothing is left for a seventh.
  expect([styled(row.querySelector('.combine-view__diff-chip')!, 'grid-column'), styled(code, 'grid-column')])
    .toEqual(['6', '6']);
  // The code ends where the chip starts. The manual page checks this row wrapped too.
  expect(row.style.getPropertyValue('--chip')).toBe(`calc(${chip.length}ch + 16px)`);
  expect([styled(code, 'padding-inline-end'), styled(code, 'clip-path')])
    .toEqual(['var(--chip)', 'inset(0 var(--chip) 0 0)']);
  const old = row.querySelector('.combine-view__diff-code[data-side="old"]')!;
  expect(styled(old, 'padding-inline-end')).toBeUndefined();
});
