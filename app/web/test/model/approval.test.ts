import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { describe, expect, it } from 'vitest';
import { parseManifest, quoteValue, quoteWord, sheetLines } from '../../src/model/approval';
import type { ExecutionManifest } from '../../src/model/panels';

interface Case {
  name: string;
  input: ExecutionManifest;
  lines: string[] | null;
}

const cases = JSON.parse(
  readFileSync(resolve(import.meta.dirname, '..', 'fixtures', 'approval-sheet.json'), 'utf8'),
) as Case[];

describe('sheetLines', () => {
  it.each(cases)('matches_the_cli_block_for_$name', ({ input, lines }) => {
    expect(sheetLines(input)).toEqual(lines);
  });

  it('shows_the_hash_it_was_given_last_and_also_before_it', () => {
    const full = cases.find((c) => c.name === 'full');
    if (full === undefined) throw new Error('the full case');
    const lines = sheetLines(full.input) ?? [];
    expect(lines.at(-1)).toBe(`  manifest hash: ${full.input.manifestHash}`);
    expect(lines.at(-2)).toBe('  also: p2, p3');
  });
});

describe('quoteValue', () => {
  it.each([
    ['plain', '"plain"'],
    ['a"b\\c', '"a\\"b\\\\c"'],
    ['l1\nl2\r\t', '"l1\\nl2\\r\\t"'],
    ['é', '"\\u{00E9}"'],
    ['\u007f', '"\\u{007F}"'],
    ['\u{1F600}', '"\\u{1F600}"'],
    ['$`', '"$`"'],
    [100, '100'],
    [true, 'true'],
    [1.5, '1.5'],
    [null, 'null'],
    [{ b: 1, a: [1, 'x'] }, '{"a":[1,"x"],"b":1}'],
  ])('quotes_%j', (value, expected) => {
    expect(quoteValue(value)).toBe(expected);
  });
});

describe('quoteWord', () => {
  it.each([
    ['', '""'],
    ['a b', '"a b"'],
    ['x=y', '"x=y"'],
    ['$HOME', '"\\$HOME"'],
    ['é', '"\\u{00E9}"'],
    ['\u{1F600}', '"\\u{1F600}"'],
    ['a\nb', '"a\\nb"'],
    ['\u0007', '"\\u{0007}"'],
    ['\u007f', '"\\u{007F}"'],
    ["it's", '"it\'s"'],
    ['ok-word_1.2/x', 'ok-word_1.2/x'],
  ])('quotes_%j', (word, expected) => {
    expect(quoteWord(word)).toBe(expected);
  });
});

describe('parseManifest', () => {
  const ok = (extra: object = {}): string =>
    JSON.stringify({
      capabilities: { cli: [] },
      paging: null,
      panel_type: 'log',
      params: {},
      plugin: { hash: 'h', name: 'jira', release: '1.2.0', scope: 'host' },
      selection: null,
      settings: {},
      space: '/w',
      version: 1,
      ...extra,
    });

  it('reads_a_manifest_it_can_show', () => {
    expect(parseManifest(ok())).toMatchObject({ space: '/w', reference: 'jira@1/log', capabilities: [] });
  });

  it.each([
    ['not json', 'nope'],
    ['an unknown field', ok({ extra: 1 })],
    ['another version', ok({ version: 2 })],
    ['a selection', ok({ selection: {} })],
    ['an unknown scope', ok({ plugin: { hash: 'h', name: 'j', release: '1.0.0', scope: 'x' } })],
    ['a paging with a stray field', ok({ paging: { key: 'k', mode: 'm', more: 1 } })],
  ])('refuses_%s', (_name, text) => {
    expect(parseManifest(text)).toBeNull();
  });
});
