import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { describe, expect, it } from 'vitest';
import type { PartAnchor, PassageAnchor } from '../../src/model/panelThreads';
import { drawnComment, drawnPlace } from '../../src/model/passagePrompt';

const shared = JSON.parse(readFileSync(resolve(import.meta.dirname, '../fixtures/diff-quotes.json'), 'utf8')) as {
  drawn: { name: string; anchor: PassageAnchor | PartAnchor; place: string; comment: string[] }[];
  texts: { name: string; anchor: PassageAnchor; place: string; comment: string[] }[];
  dollars: { programs: { app: string | null; escaped: boolean }[]; cases: { text: string; escaped: string }[] };
};

describe('1, 2: a comment on a passage or a part is written as the daemon writes it', () => {
  it.each(shared.drawn)('$name', ({ anchor, place, comment }) => {
    expect(drawnPlace(anchor, true)).toBe(place);
    expect(drawnComment(anchor, true)).toEqual(comment);
    for (const line of comment.slice(1)) expect(line.startsWith('| ')).toBe(true);
  });

  it.each(shared.texts)('515: $name', ({ anchor, place, comment }) => {
    expect(drawnPlace(anchor, true)).toBe(place);
    expect(drawnComment(anchor, true)).toEqual(comment);
    for (const line of comment.slice(1)) expect(line.startsWith('| ')).toBe(true);
  });

  it('515: a link takes its bytes from the quote, and is typed whole', () => {
    const { anchor } = shared.texts[0]!;
    const quote = drawnComment({ ...anchor, text: '@ '.repeat(1000) }, true).slice(1);
    expect(quote[0]).toBe(`| ${anchor.of!.url}`);
    expect(quote).toHaveLength(2);
    expect(quote[1]!.endsWith('…')).toBe(true);
    const bytes = new TextEncoder().encode(quote.join('\n')).length;
    expect(bytes).toBeGreaterThan(4_050);
    expect(bytes).toBeLessThanOrEqual(4_096);
  });

  it.each(shared.dollars.cases)('writes `$` in $text for the program that reads it', ({ text, escaped }) => {
    const passage: PassageAnchor = {
      type: 'passage', file: `${text}.md`, start: 1, end: 1, text, cut: false, before: text, after: text, only: { text: true, before: true, after: true, both: true, gap: true }, lost: false,
    };
    const part: PartAnchor = { type: 'part', kind: 'node', id: text, text, cut: false, lost: false };
    for (const [skills, typed] of [[true, escaped], [false, text]] as const) {
      expect(drawnComment(passage, skills).slice(1)).toEqual([`| ${typed}`, `| (between "${typed}" and "${typed}")`]);
      expect(drawnComment(part, skills)).toEqual([`A comment on node "${typed}" of the diagram, with the label:`, `| ${typed}`]);
    }
  });
});
