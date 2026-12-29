import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { fireEvent, render, screen, within } from '@testing-library/react';
import { describe, expect, it } from 'vitest';
import { recordName } from '../../src/model/recordFields';
import type { JsonObject } from '../../src/model/records';
import { RecordFields } from '../../src/renderers/RecordFields';

const NOW = Date.parse('2026-12-16T12:00:00Z');
const draw = (record: JsonObject, recordType = 'acme/thing@1') =>
  render(<RecordFields record={record} recordType={recordType} nowMs={NOW} />).container;
/** The top fields' names, or those of `at`. */
const names = (at: Element) => [...at.querySelector('dl')!.children].map((row) => row.querySelector('dt')!.textContent);
const field = (at: Element, name: string): HTMLElement =>
  [...at.querySelector('dl')!.children].find((row) => row.querySelector('dt')!.textContent === name)!.querySelector('dd')!;
const button = (name: string | RegExp) => screen.getByRole('button', { name });

const REF = { backend: 'github', site: 'github.com', scope: 'acme/widgets', id: '7' };
const ISSUE = { ref: REF, title: 'A leak', state: 'Open', native_state: 'open', url: 'https://github.com/acme/widgets/issues/7', assignees: ['ada'], labels: [], ext: { jira: { issue_type: 'Bug' } } };
const RECORDS: Record<string, JsonObject> = {
  row: { key: 'a', url: 'https://example.com/a', cells: { size: 3 } },
  issue: ISSUE,
  pull_request: { ...ISSUE, author: 'ada', head: 'fix', base: 'main', updated_at: '2026-12-16T11:00:00Z', additions: 3, checks: { state: 'Passing', total: 2 } },
  check: { ref: REF, name: 'build', state: 'Passed', native_state: 'success', url: 'https://example.com/b', started_at: '2026-12-16T10:00:00Z' },
  log: { at: '2026-12-16T11:59:00Z', text: 'started', level: 'info', source: 'web', ext: { acme: { pid: 4 } } },
  series: { series: 'cpu', x: 'a', y: 1.5, unit: '%' },
  issue_detail: { issue: ISSUE, body_markdown: '# Hello', comments: [{ author: 'bob', created_at: '2026-12-16T11:00:00Z', body_markdown: 'Yes' }] },
  pull_request_detail: { pull_request: ISSUE, body_markdown: '', comments: [] },
  object: { title: 'Release', fields: [{ label: 'State', value: 'Out' }] },
  diff: { path: 'src/a.ts', status: 'Modified', binary: false, additions: 1, deletions: 0, patch: '@@ -1 +1,2 @@\n a\n+b', truncated: false },
  own: { zebra: 1, apple: { b: 2, a: 1 } },
};

describe('1: a record of any type', () => {
  it('has the types the daemon ships', () => {
    // The envelope and a page's result aren't records.
    const shipped = readFileSync(resolve(import.meta.dirname, '../../../../crates/combined/src/core/records/registry.rs'), 'utf8')
      .match(/schemas\/(\w+)\.json/g)!.map((file) => file.slice(8, -5)).filter((name) => name !== 'envelope' && name !== 'page');
    expect(new Set(shipped)).toEqual(new Set(Object.keys(RECORDS).filter((name) => name !== 'own')));
  });

  it.each(Object.entries(RECORDS))('%s: every field has a row, in the order it was sent', (_type, record) => {
    expect(names(draw(record))).toEqual(Object.keys(record));
  });

  it('is called by its title, name, path, text or key, else by its place', () => {
    expect(Object.fromEntries(Object.entries(RECORDS).map(([type, record]) => [type, recordName(record, 4)]))).toEqual({
      row: 'a', issue: 'A leak', pull_request: 'A leak', check: 'build', log: 'started', series: 'Record 5',
      issue_detail: 'A leak', pull_request_detail: 'A leak', object: 'Release', diff: 'src/a.ts', own: 'Record 5',
    });
    expect(recordName({ title: ' \u202e ', name: 'a\nb' }, 0)).toBe('a b');
  });
});

it('2: what is empty is told apart, and what is absent has no row', () => {
  const drawn = draw({ a: null, b: '', c: [], d: {}, e: false, f: 0 });
  expect(names(drawn).map((name) => field(drawn, name!).textContent)).toEqual(['null', 'empty text', 'empty list', 'empty object', 'false', '0']);
  expect(draw({}).textContent).toBe('This record has no fields.');
});

describe('3: values are another program’s words', () => {
  it('markup is text', () => {
    const drawn = draw({ '<img src=x onerror=alert(1)>': '<b>no</b> **no** [no](https://example.com)' });
    expect(names(drawn)).toEqual(['<img src=x onerror=alert(1)>']);
    expect(drawn.querySelector('img, b, strong, a')).toBeNull();
    expect(drawn.querySelector('dd')!.textContent).toBe('<b>no</b> **no** [no](https://example.com)');
  });

  it('only a whole web address is a link, and no name is one', () => {
    const drawn = draw({
      'https://example.com/name': 1, web: 'https://example.com/a?b=c', plain: 'http://example.com/',
      script: 'javascript:alert(1)', file: 'file:///etc/passwd', data: 'data:text/html,x', mail: 'mailto:a@example.com',
      inside: 'see https://example.com/a', before: 'https://example.com/ and more', space: ' https://example.com/', lines: 'https://example.com/\nmore',
    });
    expect([...drawn.querySelectorAll('a')].map((link) => [link.textContent, link.getAttribute('data-combine-open-url'), link.hasAttribute('href')])).toEqual([
      ['https://example.com/a?b=c', 'https://example.com/a?b=c', false], ['http://example.com/', 'http://example.com/', false],
    ]);
  });

  it('characters that hide or turn text are spaces, and lines stay lines', () => {
    const drawn = draw({ 'a\u202eb': 'one\u202etwo\u0007\r\nthree\tfour' });
    expect([names(drawn), field(drawn, 'a b').textContent]).toEqual([['a b'], 'one two \nthree four']);
  });

  it('a time says how long ago it was, and what only looks like one does not', () => {
    const drawn = draw({ at: '2026-12-16T11:55:00Z', day: '2026-12-16', bad: '2026-13-16T11:55:00Z' });
    expect(names(drawn).map((name) => field(drawn, name!).textContent)).toEqual(['2026-12-16T11:55:00Z 5 min ago', '2026-12-16', '2026-13-16T11:55:00Z']);
  });
});

describe('4: what is long says so, and all of it can be reached', () => {
  it('a text over 2,000 characters', () => {
    const drawn = draw({ fits: 'a'.repeat(2_000), long: `${'b'.repeat(1_999)}😀end` });
    expect([field(drawn, 'fits').textContent!.length, field(drawn, 'fits').querySelector('button')]).toEqual([2_000, null]);
    // A character of two units isn't cut in half.
    expect(field(drawn, 'long').querySelector('.record-text')!.textContent).toBe('b'.repeat(1_999));
    fireEvent.click(button('Show all (2 KB)'));
    expect(field(drawn, 'long').textContent).toBe(`${'b'.repeat(1_999)}😀endShow less`);
    fireEvent.click(button('Show less'));
    expect(field(drawn, 'long').textContent).not.toContain('end');
  });

  it('a list and an object over 100 entries', () => {
    const drawn = draw({
      fits: Array.from({ length: 100 }, (_, i) => i), list: Array.from({ length: 1_250 }, (_, i) => i),
      object: Object.fromEntries(Array.from({ length: 101 }, (_, i) => [`k${i}`, i])),
    });
    const lines = (name: string) => field(drawn, name).querySelectorAll('li').length;
    expect([lines('fits'), field(drawn, 'fits').querySelector('button'), lines('list')]).toEqual([100, null, 100]);
    fireEvent.click(button('Show 1,000 more of 1,150'));
    fireEvent.click(button('Show 150 more'));
    expect([lines('list'), field(drawn, 'list').querySelector('button')]).toEqual([1_250, null]);
    expect(field(drawn, 'object').querySelectorAll('dt')).toHaveLength(100);
    fireEvent.click(button('Show 1 more'));
    expect(field(drawn, 'object').querySelectorAll('dt')).toHaveLength(101);
  });

  it('a record of more than 100 fields', () => {
    const drawn = draw(Object.fromEntries(Array.from({ length: 101 }, (_, i) => [`k${i}`, i])));
    fireEvent.click(button('Show 1 more'));
    expect(names(drawn)).toHaveLength(101);
  });

  it('what lies deep is closed, and deeper still is its JSON', () => {
    const drawn = draw({ a: { b: { c: { d: { e: { f: { g: { h: 1 } } } } } } } });
    expect(drawn.querySelectorAll('dl')).toHaveLength(3);
    const closed = button('1 field');
    expect(closed.getAttribute('aria-expanded')).toBe('false');
    fireEvent.click(closed);
    for (const more of [4, 5, 6]) fireEvent.click(screen.getAllByRole('button', { name: '1 field' })[more - 3]!);
    expect(drawn.querySelectorAll('dl')).toHaveLength(7);
    expect(drawn.querySelector('dl dl dl dl dl dl dl')!.textContent).toBe('g{"h":1}');
  });

  it('short texts are a line each, and a list of anything else is numbered from 1', () => {
    const drawn = draw({ labels: ['bug', 'https://example.com/'], mixed: ['a', null, { b: 1 }] });
    expect([...field(drawn, 'labels').querySelectorAll('li')].map((line) => line.textContent)).toEqual(['bug', 'https://example.com/']);
    expect(field(drawn, 'labels').querySelectorAll('a')).toHaveLength(1);
    expect(names(field(drawn, 'mixed'))).toEqual(['1', '2', '3']);
  });
});

it('5: a large diff opens without its patch, and a large body without its rest', () => {
  const patch = '+line\n'.repeat(30_000);
  const drawn = draw({ path: 'a.ts', patch }, 'combine/diff@1');
  expect(field(drawn, 'patch').textContent).toBe('176 KB of text');
  const own = draw({ patch, body_markdown: patch });
  expect(own.textContent!.length).toBeLessThan(4_200);
  const opener = button('176 KB of text');
  opener.focus();
  fireEvent.click(opener);
  expect(field(drawn, 'patch').textContent).toContain('+line\n+line');
  // It starts as any long text does, and the focus stays on what opened it.
  expect([field(drawn, 'patch').textContent!.length < 2_100, document.activeElement, opener.getAttribute('aria-expanded')])
    .toEqual([true, opener, 'true']);
  fireEvent.click(within(field(drawn, 'patch')).getByRole('button', { name: /^Show all/ }));
  expect(field(drawn, 'patch').textContent!.length).toBeGreaterThan(170_000);
  fireEvent.click(opener);
  expect(field(drawn, 'patch').textContent).toBe('176 KB of text');
});

it('the last entries by key take the focus that their button had', () => {
  const drawn = draw({ list: Array.from({ length: 1_150 }, (_, at) => at) });
  const more = button('Show 1,000 more of 1,050');
  more.focus();
  fireEvent.click(more);
  expect(document.activeElement).toBe(button('Show 50 more'));
  fireEvent.click(document.activeElement!);
  expect(document.activeElement).toBe(field(drawn, 'list').querySelectorAll('li')[1_100]);
  const mouse = draw({ list: Array.from({ length: 101 }, (_, at) => at) });
  (document.activeElement as HTMLElement).blur();
  fireEvent.click(within(mouse).getByRole('button', { name: 'Show 1 more' }));
  expect(document.activeElement).toBe(document.body);
});

it('names of every kind are kept apart, and what is open stays open while values change', () => {
  const record = JSON.parse('{"":1,"__proto__":{"x":1},"a/b":{"c":{"d":{"e":1}}},"a":{"b":{"c":{"d":{"e":2}}}}}') as JsonObject;
  const { container, rerender } = render(<RecordFields record={record} recordType="" nowMs={NOW} />);
  expect(names(container)).toEqual(['""', '__proto__', 'a/b', 'a']);
  fireEvent.click(field(container, 'a/b').querySelector('button')!);
  const open = () => [...container.querySelectorAll('button')].map((each) => each.getAttribute('aria-expanded'));
  expect(open()).toEqual(['true', 'false']);
  rerender(<RecordFields record={{ ...record, 'a/b': { c: { d: { e: 9 } } } }} recordType="" nowMs={NOW} />);
  expect(open()).toEqual(['true', 'false']);
  expect(field(container, 'a/b').textContent).toContain('9');
  // `a/b` › `c` › `d` is open, and `a` › `b` › `c` › `d` is another value.
  fireEvent.click(field(container, 'a').querySelector('button')!);
  expect(open()).toEqual(['true', 'true', 'false']);
});
