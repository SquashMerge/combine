import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { describe, expect, it } from 'vitest';
import {
  ExactNumber,
  parseExact,
  parseManifest,
  quoteValue,
  quoteWord,
  sheetLines,
} from '../../src/model/approval';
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
    const reviewed = sheetLines({ ...full.input, also: ['p2', '@reviews/branch'] });
    expect(reviewed?.at(-2)).toBe('  also: p2, Reviews in Local changes');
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
      capabilities: { cli: [], mcp: [] },
      kind: null,
      paging: null,
      panel_type: 'log',
      params: {},
      plugin: { hash: 'h', name: 'jira', release: '1.2.0', scope: 'host' },
      reads: [],
      settings: {},
      space: '/w',
      version: 2,
      ...extra,
    });

  it('reads_a_manifest_it_can_show', () => {
    expect(parseManifest(ok())).toMatchObject({ space: '/w', reference: 'jira@1/log', capabilities: [] });
  });

  it.each([
    ['not json', 'nope'],
    ['an unknown field', ok({ extra: 1 })],
    ['a page that is not true', ok({ page: false })],
    ['version 1', ok({ version: 1 })],
    ['a version 1 selection', ok({ selection: null })],
    ['a kind that is not whole', ok({ kind: { id: 'a/b' } })],
    ['a read with a half-null triple', ok({ reads: [{ key: 'k', kind: 'a@1/b', schema: null, value: null }] })],
    ['an unknown scope', ok({ plugin: { hash: 'h', name: 'j', release: '1.0.0', scope: 'x' } })],
    ['a paging with a stray field', ok({ paging: { key: 'k', mode: 'm', more: 1 } })],
  ])('refuses_%s', (_name, text) => {
    expect(parseManifest(text)).toBeNull();
  });
});

describe('parseExact', () => {
  it('keeps_every_number_as_its_token', () => {
    const value = parseExact('{"a":[9007199254740993,1.0,-0.5e-7],"b":{"c":18446744073709551615}}');
    expect(value).toEqual(
      new Map<string, unknown>([
        ['a', [new ExactNumber('9007199254740993'), new ExactNumber('1.0'), new ExactNumber('-0.5e-7')]],
        ['b', new Map([['c', new ExactNumber('18446744073709551615')]])],
      ]),
    );
  });

  it('reads_escapes_and_keeps_the_last_of_a_repeated_key', () => {
    expect(parseExact(' {"k":1,"k":"\\u00e9\\ud83d\\ude00\\n\\/"} ')).toEqual(
      new Map([['k', 'é\u{1F600}\n/']]),
    );
  });

  it.each([
    ['a leading zero', '01'],
    ['a bare fraction', '.5'],
    ['a trailing comma', '[1,]'],
    ['a raw control character', '"a\u0001"'],
    ['a lone leading surrogate', '"\\ud83d"'],
    ['a lone trailing surrogate', '"\\ude00"'],
    ['an unknown escape', '"\\x"'],
    ['trailing text', '1 2'],
    ['nesting serde_json refuses', `${'['.repeat(128)}${']'.repeat(128)}`],
    ['nothing', ''],
    ['a number too large for a double', '1e999'],
    ['a negative number too large for a double', '[-1e999]'],
    ['an integer too large for a double', `1${'0'.repeat(400)}`],
    ['a decimal past the largest double', '1.797693134862315808e308'],
  ])('refuses_%s', (_name, text) => {
    expect(parseExact(text)).toBeUndefined();
  });

  it('keeps_the_numbers_serde_json_reads_at_the_ends_of_a_double', () => {
    for (const token of ['1.7976931348623158e308', '1e-999', '-5e-324']) {
      expect(parseExact(token)).toEqual(new ExactNumber(token));
    }
  });

  it('reads_the_deepest_nesting_serde_json_reads', () => {
    expect(parseExact(`${'['.repeat(127)}${']'.repeat(127)}`)).toBeDefined();
  });
});
