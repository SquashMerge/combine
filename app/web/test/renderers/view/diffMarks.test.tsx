import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { act, fireEvent, render } from '@testing-library/react';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { View } from '../../../src/renderers/view/View';
import { wordMarks } from '../../../src/renderers/view/diffWords';
import { geometry } from '../../support/viewGeometry';

beforeEach(() => {
  vi.useFakeTimers();
  geometry({ width: 700 });
});

afterEach(() => {
  document.getSelection()!.removeAllRanges();
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

const NODE = { node: 'diff', patch: '/patch', path: '/path' };
const changed = (old: string, next: string) => `@@ -1 +1 @@\n-${old}\n+${next}\n`;

function show(patch: string, path = 'src/a.ts') {
  return render(<View view={NODE} records={[{ patch, path }]} nowMs={0} zone={0} />);
}

/** The module arrives and every side is coloured. */
async function colour() {
  await act(() => vi.dynamicImportSettled());
  act(() => { vi.runAllTimers(); });
}

const rows = () => [...document.querySelectorAll<HTMLElement>('.combine-view__diff-row')];
const texts = () => [...document.querySelectorAll('.combine-view__diff-text')].map((cell) => cell.textContent);
const marked = (root: ParentNode) => [...root.querySelectorAll('.combine-view__diff-mark')].map((span) => span.textContent);
const coloured = () => document.querySelectorAll('[class*="hljs-"]').length;
const side = (name: 'old' | 'new') => document.querySelector(`.combine-view__diff-code[data-side="${name}"]`)!;

it('35b: puts colour into the same rows, changing nothing that sizes them', async () => {
  const patch = `@@ -1,2 +1,2 @@\n // note\n-const rowOne = 1;\n+const rowTwo = 2;\n`;
  show(patch);
  const before = rows();
  const outline = () => rows().map((row) => [row.getAttributeNames().map((name) => `${name}=${row.getAttribute(name)}`),
    row.childElementCount, [...row.children].map((child) => child.className)]);
  const shape = outline();
  const words = texts();
  expect(coloured()).toBe(0);
  await colour();
  expect(coloured()).toBeGreaterThan(0);
  expect(rows()).toEqual(before);
  rows().forEach((row, at) => expect(row).toBe(before[at]));
  expect(outline()).toEqual(shape);
  expect(texts()).toEqual(words);
  // Only spans inside a line's text are new, and no rule for one sizes anything.
  for (const element of document.querySelectorAll('.combine-view__diff-text *')) expect(element.tagName).toBe('SPAN');
  const css = readFileSync(resolve(import.meta.dirname, '../../../src/renderers/view/diff.css'), 'utf8');
  const rules = [...css.matchAll(/([^{}]*(?:\.hljs-|diff-mark)[^{}]*)\{([^}]*)\}/g)];
  expect(rules.length).toBeGreaterThan(3);
  for (const [, , body] of rules) {
    for (const declaration of body!.split(';').map((part) => part.split(':')[0]!.trim()).filter(Boolean)) {
      expect(['color', 'font-style', 'font-weight', 'background', 'box-shadow']).toContain(declaration);
    }
  }
});

it('35b: holds colour back while the lines hold a selection, which it would drop', async () => {
  show(changed('const held = 1;', 'const held = 2;'));
  const text = document.querySelector('[data-old-line] .combine-view__diff-text')!;
  const range = document.createRange();
  range.selectNodeContents(text);
  document.getSelection()!.addRange(range);
  await colour();
  expect(coloured()).toBe(0);
  act(() => {
    document.getSelection()!.removeAllRanges();
    document.dispatchEvent(new Event('selectionchange'));
  });
  expect(coloured()).toBeGreaterThan(0);
});

it('35b: holds colour back while a line is pressed, until the pointer is let go', async () => {
  show(changed('const pressed = 1;', 'const pressed = 2;'));
  const text = document.querySelector('[data-old-line] .combine-view__diff-text')!;
  fireEvent.mouseDown(text);
  await colour();
  expect(coloured()).toBe(0);
  fireEvent.mouseUp(text);
  expect(coloured()).toBeGreaterThan(0);
});

it('36: keeps the text and puts marks over colour, with wrap and two columns', async () => {
  geometry({ width: 1000 });
  const old = 'const total = "first words"; // the sum';
  const next = 'const total = "other words"; // the sum';
  show(changed(old, next));
  await act(async () => {});
  expect(document.querySelector('.combine-view__diff')!.getAttribute('data-layout')).toBe('two');
  const plain = { old: marked(side('old')), new: marked(side('new')) };
  expect(plain).toEqual({ old: ['first'], new: ['other'] });
  await colour();
  expect(side('old').textContent).toBe(old);
  expect(side('new').textContent).toBe(next);
  expect({ old: marked(side('old')), new: marked(side('new')) }).toEqual(plain);
  const mark = side('new').querySelector('.combine-view__diff-mark')!;
  // Inside a string: the mark keeps the string's class, and its own rule gives the colour.
  expect([...mark.classList]).toEqual(['combine-view__diff-mark', 'hljs-string']);
  expect(side('new').querySelector('.hljs-comment')!.textContent).toBe('// the sum');
});

it('36: keeps the same spans in one column', async () => {
  show(changed('let alpha = one;', 'let alpha = two;'));
  await colour();
  expect(texts()).toEqual(['let alpha = one;', 'let alpha = two;']);
  expect(marked(document.body)).toEqual(['one', 'two']);
});

/** What `wordMarks` says of the pair, as the text of each mark. */
function expected(old: string, next: string) {
  const marks = wordMarks(old, next);
  return { old: marks.old.map((m) => old.slice(m.start, m.end)), new: marks.new.map((m) => next.slice(m.start, m.end)) };
}

it.each([
  ['a pair too long', `const a = "${'x'.repeat(1000)}";`, `const a = "${'y'.repeat(1000)}";`, [], []],
  ['a pair too unlike', 'alpha beta gamma delta', 'one two three four five', [], []],
  ['a one-sided insertion', 'call(first, second);', 'call(first, added, second);', [], ['added, ']],
  ['two runs', 'const sum = price + tax;', 'const net = price - tax;', ['sum', '+'], ['net', '-']],
])('39b: draws the marks of %s as computed', (_name, old, next, oldMarks, newMarks) => {
  expect(expected(old, next)).toEqual({ old: oldMarks, new: newMarks });
  show(changed(old, next), 'notes.txt');
  expect(marked(document.querySelector('[data-old-line]')!)).toEqual(oldMarks);
  expect(marked(document.querySelector('[data-new-line]')!)).toEqual(newMarks);
  expect(texts()).toEqual([old, next]);
});

it('39b: marks nothing on lines that are only added or only removed', () => {
  show('@@ -1,1 +1,2 @@\n-gone entirely\n+one new line\n+another new line\n@@ -9,0 +10 @@\n+alone\n', 'notes.txt');
  expect(marked(document.body)).toEqual([]);
});

/** The classes, attributes and pseudo-classes of a selector, `:is()` counting as one of its list. */
const weight = (selector: string) => (selector.replace(/:is\(([^,)]*)[^)]*\)/g, '$1').match(/\.[\w-]+|\[[^\]]*\]|:[\w-]+/g) ?? []).length;

/** The `color` the stylesheet gives an element, by weight and then order. */
function colourOf(element: Element): string {
  const css = readFileSync(resolve(import.meta.dirname, '../../../src/renderers/view/diff.css'), 'utf8')
    .replace(/\/\*[\s\S]*?\*\//g, '');
  let best = { weight: -1, colour: '' };
  for (const [, selectors, body] of css.matchAll(/([^{}]+)\{([^}]*)\}/g)) {
    const colour = /(?:^|;)\s*color:\s*([^;]+)/.exec(body!)?.[1];
    if (colour === undefined) continue;
    for (const selector of selectors!.split(/,(?![^(]*\))/).map((each) => each.trim())) {
      if (element.matches(selector) && weight(selector) >= best.weight) best = { weight: weight(selector), colour };
    }
  }
  return best.colour;
}

it('36: draws a changed word of a comment in the text colour, on a tinted row', async () => {
  show(changed('total(); // the old sum', 'total(); // the new sum'));
  await colour();
  const marks = [...document.querySelectorAll('.combine-view__diff-mark')];
  expect(marks.map((mark) => [mark.textContent, mark.classList.contains('hljs-comment')]))
    .toEqual([['old', true], ['new', true]]);
  for (const mark of marks) expect(colourOf(mark)).toBe('var(--text)');
  // The rest of the comment keeps the quiet colour of a tinted row.
  expect(colourOf(document.querySelector('.hljs-comment:not(.combine-view__diff-mark)')!)).toBe('var(--diff-muted)');
});
