import { act, fireEvent, render } from '@testing-library/react';
import { createElement } from 'react';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import hljs from 'highlight.js/lib/core';
import { colourFile, colourLines, LANGUAGES, languageOf } from '../../src/renderers/markdown/diffColour';
import type { Colours } from '../../src/renderers/markdown/diffColour';
import { COLOUR_LINE_CHARACTERS, COLOUR_PIECE_CHARACTERS, parseDiff } from '../../src/renderers/view/diffModel';
import type { DiffFile } from '../../src/renderers/view/diffModel';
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

/** The lines of a file as they are drawn: each hunk's old side and new, in order. */
const linesOf = (file: DiffFile) => file.sections.flatMap((section) => section.hunks).flatMap((hunk) => (
  hunk.entries.flatMap((entry) => (entry.kind === 'context' ? [entry.old, entry.new]
    : entry.kind === 'block' ? [...entry.old, ...entry.new] : []))));

/** Each publish, as the text of its coloured runs, once every line has been asked for. */
function watch(patch: string, paths = PATHS) {
  const published: string[][] = [];
  const file = diff(patch);
  const colourer = colourFile(file, paths, (colours: Colours) => {
    published.push([...colours.values()].flat().filter((run) => run.classes !== '').map((run) => run.text));
  });
  colourer.near(linesOf(file));
  return { published, colourer };
}

/** A new file whose lines each start with a keyword, and the coloured line numbers so far. */
function grown(count: number, line: (at: number) => string = (at) => `const value${at} = "${'x'.repeat(20)}";`) {
  const file = diff(added(Array.from({ length: count }, (_, at) => line(at))));
  const lines = linesOf(file);
  let colours: Colours = new Map();
  const colourer = colourFile(file, PATHS, (next) => { colours = next; });
  return { lines, colourer, coloured: () => lines.flatMap((each, at) => (colours.has(each) ? [at] : [])), colours: () => colours };
}

it('37: names the language of a path, and none for one it does not know', () => {
  expect(['x.sh', 'x.zsh', 'x.json', 'x.rs', 'x.tsx', 'x.cjs', 'x.pyi', 'x.yml', 'x.patch', 'x.toml', 'a/Cargo.lock', 'x.TS']
    .map(languageOf)).toEqual(['bash', 'bash', 'json', 'rust', 'typescript', 'javascript', 'python', 'yaml', 'diff',
    'toml', 'toml', 'typescript']);
  expect(['x.c', 'x.h', 'x.css', 'Dockerfile', 'a/Dockerfile.dev', 'x.dockerfile', 'x.go', 'README.md', 'x.sql', 'x.swift']
    .map(languageOf)).toEqual(['c', 'c', 'css', 'dockerfile', 'dockerfile', 'dockerfile', 'go', 'markdown', 'sql', 'swift']);
  expect(['x.cpp', 'x.java', 'x.html', 'x.xml', 'x.txt', 'Makefile', 'x.lock', 'x.constructor', 'ts', ''].map(languageOf)).toEqual(Array(10).fill(''));
});

it('37: colours every language the highlighter has, but those too slow for a diff', () => {
  // A language added to the highlighter goes in LANGUAGES once the manual page has timed it, or here.
  const plain = ['cpp', 'java', 'xml'];
  expect([...new Set(Object.values(LANGUAGES)), ...plain].sort()).toEqual(hljs.listLanguages().sort());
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

it('37: colours one piece in each task, in the order its lines were asked for', () => {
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

it('37: colours nothing of an unknown language, and leaves a line over the line limit plain', () => {
  expect(watch(added(['const a = 1;']), { old: 'a.txt', new: 'a.txt' }).published).toEqual([]);
  expect(vi.getTimerCount()).toBe(0);
  // One unbroken run, which some grammars take seconds over, one character past the limit.
  const long = `let ${'x'.repeat(COLOUR_LINE_CHARACTERS - 3)}`;
  const { coloured, colourer, lines } = grown(3, (at) => (at === 1 ? long : `let around${at};`));
  const called = vi.spyOn(highlight, 'highlightCode');
  colourer.near(lines);
  vi.runAllTimers();
  expect(coloured()).toEqual([0, 2]);
  expect(called.mock.calls.some(([code]) => code.includes('xxx'))).toBe(false);
});

it('37: cuts a long side into pieces under the limit, and highlights only those asked for', () => {
  const called = vi.spyOn(highlight, 'highlightCode');
  const { lines, colourer, coloured } = grown(1_500);
  colourer.near(lines.slice(-100));
  vi.runAllTimers();
  expect(coloured().at(-1)).toBe(1_499);
  expect(coloured()[0]).toBeGreaterThan(1_100);
  const end = coloured().length;
  colourer.near(lines.slice(0, 100));
  vi.runAllTimers();
  expect(coloured()[0]).toBe(0);
  expect(coloured()).toContain(99);
  expect(coloured()).not.toContain(750);
  expect(coloured().length).toBeGreaterThan(end);
  for (const [code] of called.mock.calls) expect(code.length).toBeLessThanOrEqual(COLOUR_PIECE_CHARACTERS);
});

it('37: takes the pieces nearest the view first, and a later ask replaces what waits', () => {
  const called = vi.spyOn(highlight, 'highlightCode');
  const { lines, colourer } = grown(1_500, (at) => `const nearest${at} = ${at};`);
  colourer.near([lines[1_499]!, lines[0]!]);
  vi.advanceTimersToNextTimer();
  expect(called.mock.calls[0]![0]).toContain('nearest1499 ');
  colourer.near([lines[700]!]);
  vi.runAllTimers();
  expect(called).toHaveBeenCalledTimes(2);
  expect(called.mock.calls[1]![0]).toContain('nearest700 ');
  // A piece already done is not highlighted again, and one asked for late still is.
  colourer.near([lines[1_499]!, lines[0]!]);
  vi.runAllTimers();
  expect(called).toHaveBeenCalledTimes(3);
});

it('37: cuts at a blank line near the end of a piece, and changes no text at a cut', () => {
  const called = vi.spyOn(highlight, 'highlightCode');
  // A comment opens before the cut and closes after it.
  const text = (at: number) => (at === 95 ? '' : at === 100 ? `/* ${'o'.repeat(30)}` : at === 165 ? '*/ let after;'
    : `const cut${at} = "${'y'.repeat(20)}";`);
  const { lines, colourer, colours } = grown(400, text);
  colourer.near(lines);
  vi.runAllTimers();
  const [first, second] = called.mock.calls.map(([code]) => code);
  expect(first!.endsWith('\n')).toBe(true);
  expect(second!.startsWith('const cut96 ')).toBe(true);
  lines.forEach((line, at) => {
    const runs = colours().get(line);
    expect(runs?.map((run) => run.text).join('') ?? line.text).toBe(text(at));
  });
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

it('35a: highlights nothing more of a side replaced while pieces were waiting', async () => {
  const called = vi.spyOn(highlight, 'highlightCode');
  const side = (name: string) => added(Array.from({ length: 450 }, (_, at) => `const ${name}${at} = "${'z'.repeat(150)}";`));
  const { rerender } = render(view(record(side('earlier'))));
  await loaded();
  act(() => { vi.advanceTimersToNextTimer(); });
  expect(called).toHaveBeenCalledTimes(1);
  expect(vi.getTimerCount()).toBeGreaterThan(0);
  rerender(view(record(side('later'))));
  run();
  expect(called.mock.calls.slice(1).every(([code]) => code.includes('later') && !code.includes('earlier'))).toBe(true);
  expect(called.mock.calls.length).toBeGreaterThan(1);
});

it('35a: colours both ends of a 1,500-line new file as each is scrolled to', async () => {
  render(view(record(added(Array.from({ length: 1_500 }, (_, at) => `const whole${at} = "${'w'.repeat(20)}";`)))));
  await loaded();
  const click = async (selector: string) => {
    fireEvent.click(document.querySelector<HTMLButtonElement>(selector)!);
    await loaded();
    run();
  };
  await click('h3 > button');
  const keyword = (line: number) => document.querySelector(`[data-new-line="${line}"] .hljs-keyword`)?.textContent;
  expect(keyword(1)).toBe('const');
  await click('.combine-view__diff-more');
  await click('.combine-view__diff-more');
  const body = document.querySelector<HTMLElement>('.combine-view__diff-body')!;
  body.scrollTop = 1_500 * 18;
  fireEvent.scroll(body);
  await loaded();
  run();
  expect(keyword(1_500)).toBe('const');
});
