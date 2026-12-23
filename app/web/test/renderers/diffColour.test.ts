import { act, fireEvent, render } from '@testing-library/react';
import { createElement } from 'react';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { colourFile, colourLines, languageOf } from '../../src/renderers/markdown/diffColour';
import type { Colours } from '../../src/renderers/markdown/diffColour';
import { parseDiff } from '../../src/renderers/view/diffModel';
import { View } from '../../src/renderers/view/View';
import * as highlight from '../../src/renderers/markdown/highlight';
import { geometry } from '../support/viewGeometry';

beforeEach(() => {
  vi.useFakeTimers();
  geometry({ width: 700 });
});

afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

const added = (lines: readonly string[]) => [`@@ -0,0 +1,${lines.length} @@`, ...lines.map((line) => `+${line}`), ''].join('\n');
const diff = (patch: string) => parseDiff(patch, false);
const PATHS = { old: 'a.ts', new: 'a.ts' };

/** Each publish, as the text of its coloured runs. */
function watch(patch: string, paths = PATHS) {
  const published: string[][] = [];
  const file = diff(patch);
  const stop = colourFile(file, paths, (colours: Colours) => {
    published.push([...colours.values()].flat().filter((run) => run.classes !== '').map((run) => run.text));
  });
  return { published, stop };
}

it('37: names the language of a path, and none for one it does not know', () => {
  expect(['x.sh', 'x.zsh', 'x.json', 'x.rs', 'x.tsx', 'x.cjs', 'x.pyi', 'x.yml', 'x.patch', 'x.toml', 'a/Cargo.lock', 'x.TS']
    .map(languageOf)).toEqual(['bash', 'bash', 'json', 'rust', 'typescript', 'javascript', 'python', 'yaml', 'diff',
    'toml', 'toml', 'typescript']);
  expect(['x.txt', 'Makefile', 'x.lock', 'x.constructor', 'ts', ''].map(languageOf)).toEqual(['', '', '', '', '', '']);
});

it('37: gives the runs of each line, a construct over two lines on both', () => {
  expect(colourLines('const a = 1; /* one\ntwo */\n\nlet b;', 'typescript')).toEqual([
    [
      { text: 'const', classes: 'hljs-keyword' }, { text: ' a = ', classes: '' }, { text: '1', classes: 'hljs-number' },
      { text: '; ', classes: '' }, { text: '/* one', classes: 'hljs-comment' },
    ],
    [{ text: 'two */', classes: 'hljs-comment' }],
    [],
    [{ text: 'let', classes: 'hljs-keyword' }, { text: ' b;', classes: '' }],
  ]);
});

it('37: leaves a side plain when the sanitized text differs from its own', () => {
  // A parser reads a carriage return as a line feed, and drops a NUL.
  expect(colourLines('const a = 1;\rconst b = 2;', 'typescript')).toBeNull();
  expect(colourLines('const a = "\u0000";', 'typescript')).toBeNull();
  vi.spyOn(highlight, 'highlightCode').mockReturnValue('<span class="hljs-keyword">const</span> other');
  expect(colourLines('const a', 'typescript')).toBeNull();
});

it('37: draws markup in a line as its own text', () => {
  const source = 'const a = "<img src=x onerror=alert(1)>&amp;";';
  const lines = colourLines(source, 'typescript')!;
  expect(lines[0]!.map((run) => run.text).join('')).toBe(source);
});

it('37: colours one side of one hunk in each task', () => {
  const patch = '@@ -1 +1 @@\n-const one = 1;\n+const two = 2;\n@@ -9 +9 @@\n-let three;\n+let four;\n';
  const { published } = watch(patch);
  expect(published).toEqual([]);
  expect(vi.getTimerCount()).toBe(1);
  vi.advanceTimersToNextTimer();
  expect(published).toEqual([['const', '1']]);
  vi.advanceTimersToNextTimer();
  vi.advanceTimersToNextTimer();
  vi.advanceTimersToNextTimer();
  expect(published).toHaveLength(4);
  expect(published[3]).toEqual(['const', '1', 'const', '2', 'let', 'let']);
  expect(vi.getTimerCount()).toBe(0);
});

it('37: publishes what it remembers at once, without highlighting again', () => {
  const patch = added(['const remembered = 1;']);
  watch(patch);
  vi.runAllTimers();
  const called = vi.spyOn(highlight, 'highlightCode');
  expect(watch(patch).published).toEqual([['const', '1']]);
  expect(called).not.toHaveBeenCalled();
  expect(vi.getTimerCount()).toBe(0);
});

it('37: colours nothing of an unknown language, or of a side over its limit', () => {
  expect(watch(added(['const a = 1;']), { old: 'a.txt', new: 'a.txt' }).published).toEqual([]);
  const long = `const long = "${'x'.repeat(16_400)}";`;
  expect(watch(added([long])).published).toEqual([]);
  expect(vi.getTimerCount()).toBe(0);
});

it('37: colours the sides of a file only up to its limit, in order', () => {
  const hunks = Array.from({ length: 6 }, (_, at) => (
    `@@ -0,0 +${at * 10 + 1} @@\n+const h${at} = "${'x'.repeat(15_000)}";\n`)).join('');
  const { published } = watch(hunks);
  vi.runAllTimers();
  expect(published).toHaveLength(4);
});

const NODE = { node: 'diff', patch: '/patch', path: '/path' };
const record = (patch: string, path = 'src/a.ts') => ({ patch, path });
const view = (value: unknown) => createElement(View, { view: NODE, records: [value], nowMs: 0, zone: 0 });
const coloured = () => [...document.querySelectorAll('[class*="hljs-"]')].map((span) => span.textContent);
/** The module arrives, and then its tasks can be run one at a time. */
const loaded = () => act(() => vi.dynamicImportSettled());
const run = () => act(() => { vi.runAllTimers(); });

it('35a: drops the work of a file unmounted before its colour came', async () => {
  const called = vi.spyOn(highlight, 'highlightCode');
  const { unmount } = render(view(record(added(['const unmounted = 1;']))));
  await loaded();
  unmount();
  run();
  expect(called).not.toHaveBeenCalled();
});

it('35a: drops the work of a file folded before its colour came, and does it when opened', async () => {
  const called = vi.spyOn(highlight, 'highlightCode');
  render(view(record(added(['const folded = 1;']))));
  await loaded();
  const header = document.querySelector<HTMLButtonElement>('h3 > button')!;
  fireEvent.click(header);
  run();
  expect(called).not.toHaveBeenCalled();
  fireEvent.click(header);
  await loaded();
  run();
  expect(coloured()).toEqual(['const', '1']);
});

it('35a: drops the work of a file replaced before its colour came', async () => {
  const called = vi.spyOn(highlight, 'highlightCode');
  const { rerender } = render(view(record(added(['const before = 1;']))));
  await loaded();
  rerender(view(record(added(['let after;']))));
  run();
  expect(called.mock.calls.map(([code]) => code)).toEqual(['let after;']);
  expect(coloured()).toEqual(['let']);
  expect(document.querySelector('[data-new-line="1"]')!.textContent).toBe('let after;');
});

it('35a: never shows the colours of the lines a refresh replaced', async () => {
  const { rerender } = render(view(record(added(['const shown = 1;']))));
  await loaded();
  run();
  expect(coloured()).toEqual(['const', '1']);
  rerender(view(record(added(['other words']))));
  expect(coloured()).toEqual([]);
  expect(document.querySelector('[data-new-line="1"]')!.textContent).toBe('other words');
});
