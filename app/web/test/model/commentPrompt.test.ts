import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { describe, expect, it } from 'vitest';
import { commentPrompt, placeText, PROMPT_MAX_BYTES, quotedLabel, quoteText, utf8Bytes } from '../../src/model/commentPrompt';
import { type DiffAnchor, type QuotedLine, quotedPath } from '../../src/model/panelThreads';

type Lines = Pick<DiffAnchor, 'side' | 'start' | 'end' | 'lines'>;
type Place = Pick<DiffAnchor, 'path' | 'side' | 'start' | 'end' | 'blob' | 'lost'>;
const shared = JSON.parse(readFileSync(resolve(import.meta.dirname, '../fixtures/diff-quotes.json'), 'utf8')) as {
  quotes: (Lines & { name: string; quote: string[] })[];
  paths: { path: string; quoted: string }[];
  labels: { label: string; quoted: string }[];
  places: (Place & { place: string })[];
  popup: { name: string; label: string; comments: (Lines & Place & { text: string })[]; message: string }[];
};
const anchor = (over: Partial<DiffAnchor> = {}): DiffAnchor => ({
  type: 'diff', path: 'a.txt', side: 'new', section: 0, start: 1, end: 1, blob: '1a2b3c4', lines: [], subject: null, lost: false, ...over,
});

describe('50a: the text agrees with the daemon’s', () => {
  it.each(shared.quotes)('quotes $name', ({ quote, ...lines }) => expect(quoteText(lines)).toEqual(quote));
  it.each(shared.paths)('writes the path $path', ({ path, quoted }) => expect(quotedPath(path)).toBe(quoted));
  it.each(shared.labels)('writes the label $label', ({ label, quoted }) => expect(quotedLabel(label)).toBe(quoted));
  it.each(shared.places)('says $place', ({ place, ...of }) => expect(placeText(of)).toBe(place));
  it.each(shared.popup)('writes $name', ({ label, comments, message }) => {
    expect(commentPrompt(label, comments.map(({ text, ...of }) => ({ text, anchor: anchor(of) })))).toBe(message);
  });
});

it('62: a long label is cut as the daemon cuts one, after a whole character or escape', () => {
  const label = (text: string) => /of "(.*)"\. Lines that/.exec(commentPrompt(text, [{ text: 'x', anchor: anchor() }]))![1]!;
  expect(label('a'.repeat(128))).toBe('a'.repeat(128));
  expect(label('a'.repeat(129))).toBe(`${'a'.repeat(125)}…`);
  expect(label(`${'a'.repeat(124)}é${'b'.repeat(9)}`)).toBe(`${'a'.repeat(124)}…`);
  expect(label('"'.repeat(64))).toBe('\\"'.repeat(64));
  expect(label('"'.repeat(65))).toBe(`${'\\"'.repeat(62)}…`);
  expect(label('\u007f'.repeat(1_024))).toBe(`${'\\u007f'.repeat(20)}…`);
});

it('62: a comment at every limit fits in one message, and its quote in 4,096 bytes', () => {
  // Each character is written as six bytes, so the quote's own limit counts the lines left out.
  const lines: QuotedLine[] = Array.from({ length: 6 }, () => ({ text: '\u200b'.repeat(133), changed: true, cut: true }));
  const quote = quoteText(anchor({ start: 999_990, end: 1_000_009, lines }));
  expect(quote.at(-1)).toBe('| … 15 more lines not shown');
  expect(utf8Bytes(quote.slice(0, -1).join('\n'))).toBeLessThanOrEqual(4_096);
  const most = commentPrompt(`${'\u200b'.repeat(341)}a`, [{
    text: 'é'.repeat(4_096), anchor: anchor({ path: '\u200b'.repeat(170), start: 999_990, end: 1_000_009, lines, lost: true }),
  }]);
  expect(utf8Bytes(most)).toBeLessThanOrEqual(PROMPT_MAX_BYTES);
  expect(utf8Bytes(most)).toBeGreaterThan(13_800);
});
