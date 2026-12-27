import { describe, expect, it } from 'vitest';
import {
  MATCH_LIMIT,
  carryOffset,
  drawnText,
  findMatches,
  fold,
  foldQuery,
  matchFrom,
  noteOf,
  rangeOf,
} from '../../src/panels/findInText';
import { renderSource } from '../../src/renderers/lazy';
import { TextChanges } from '../../src/panels/textChanges';
import { FIGURE_STATES, putFigure } from '../support/figure';
import { drawn as render, textOf } from '../support/textChanges';

async function draw(source: string): Promise<Element> {
  const outcome = await renderSource('markdown', source);
  if (!outcome.ok) throw new Error(outcome.error.message);
  return outcome.fragment.firstElementChild as Element;
}

/** What each match of `query` in the drawn `source` covers. */
async function found(source: string, query: string): Promise<string[]> {
  const drawn = drawnText(await draw(source));
  const folded = foldQuery(query);
  return findMatches(drawn.text, folded, 0).starts.map((at) => rangeOf(drawn, at, at + folded.length).toString());
}

describe('the drawn text', () => {
  it('has each block on a line of its own, and nothing of the white space between them', async () => {
    const source = '# Title\n\nOne *two*\nthree\n\n- a\n- b\n  - c\n\n| x | y |\n| - | - |\n| 1 | 2 |\n\n> quoted\n\n```\ncode\tline\nnext\n```';
    expect(drawnText(await draw(source)).text).toBe(
      'title\none two three\na\nb \nc\nx\ny\n1\n2\nquoted\ncode line\nnext\n\n',
    );
  });

  it('keeps a space between two marked words', async () => {
    expect(drawnText(await draw('*a* **b**')).text).toBe('a b\n');
  });
});

describe('501, 1: a Mermaid block', () => {
  it('is its source in the text, whatever is shown of it, with the same blocks and lines', async () => {
    const block = '```mermaid\nflowchart TD\n  A[Load] --> B\n```';
    const source = `Before.\n\n${block}\n\n- item\n\n  ${block.replaceAll('\n', '\n  ')}\n\n> ${block.replaceAll('\n', '\n> ')}\n\nAfter.`;
    const outcome = await renderSource('markdown', source);
    if (!outcome.ok) throw new Error(outcome.error.message);
    const root = outcome.fragment.firstElementChild as Element;
    const note = () => noteOf(drawnText(root), root, outcome.lines!, null);
    const plain = note();
    expect(plain!.text).toBe('Before.\nflowchart TD\n  A[Load] --> B\n\nitem\nflowchart TD\n  A[Load] --> B\n\nflowchart TD\n  A[Load] --> B\n\nAfter.');
    for (const state of FIGURE_STATES) {
      for (const pre of root.querySelectorAll('pre')) putFigure(pre, state);
      expect([state, note()]).toEqual([state, plain]);
    }
  });
});

describe('matching', () => {
  it('ignores case, and spans markup and a wrapped line but never two blocks', async () => {
    expect(await found('Some **Bold** text\nwraps here', 'some bold TEXT wraps')).toEqual(['Some Bold text\nwraps']);
    expect(await found('one\n\ntwo', 'one two')).toEqual([]);
    expect(await found('- one\n- two', 'one two')).toEqual([]);
    expect(await found('| one | two |\n| - | - |', 'one two')).toEqual([]);
    expect(await found('one  \ntwo', 'one two')).toEqual([]);
    expect(await found('```\none\ntwo\n```', 'one two')).toEqual([]);
  });

  it('finds what is drawn, not how it was written', async () => {
    expect(await found('[link](https://example.com/)', 'example')).toEqual([]);
    expect(await found('a &amp; b', 'a & b')).toEqual(['a & b']);
  });

  it('takes a run of white space as the one space it is drawn as, but in a code block as written', async () => {
    expect(await found('a  double  space. Then  more', 'double space')).toEqual(['double  space']);
    expect(await found('a  run  before `in  code` here', 'in code')).toEqual(['in  code']);
    expect(await found('a  run  before a word', 'word')).toEqual(['word']);
    expect(await found('some `code ` after', 'code after')).toEqual(['code  after']);
    expect(await found('```\nin  code\n```', 'in code')).toEqual([]);
    expect(await found('```\nin  code\n```', 'in  code')).toEqual(['in  code']);
  });

  it('finds an accented letter composed or decomposed, and keeps offsets right after it', async () => {
    const [one, two] = ['caf\u00e9', 'cafe\u0301'];
    for (const query of [one, two]) expect(await found(`${two} and ${one} x`, query)).toEqual([two, one]);
    expect(await found(`${two} and`, 'and')).toEqual(['and']);
    const hangul = '\ud55c\uae00';
    expect(await found(`${hangul.normalize('NFD')} x`, hangul)).toEqual([hangul.normalize('NFD')]);
    expect(await found(`\`\`\`\n${two} x\n\`\`\``, 'x')).toEqual(['x']);
  });

  it('keeps offsets right after a character whose lower case is longer', async () => {
    expect('İ'.toLowerCase()).toHaveLength(2);
    expect(await found('İİ x Word 😀 word', 'WORD')).toEqual(['Word', 'word']);
    expect(await found('İstanbul', 'İSTAN')).toEqual(['İstan']);
    expect(fold('AİB')).toBe('aİb');
  });

  it('finds a word by a part that ends in a sigma', async () => {
    expect(await found('ΟΔΟΣ, οδός', 'οδοσ')).toEqual(['ΟΔΟΣ']);
    expect(await found('οδοσήμανση', 'ΟΔΟΣ')).toEqual(['οδοσ']);
  });

  it('does not overlap matches', () => {
    expect(findMatches('aaaaa', 'aa', 0)).toEqual({ starts: [0, 2], more: false });
  });
});

describe('the limit', () => {
  it('holds all of a thousand matches', () => {
    const { starts, more } = findMatches('x '.repeat(MATCH_LIMIT), 'x', 0);
    expect([starts.length, more]).toEqual([MATCH_LIMIT, false]);
  });

  it('holds a thousand around the place asked for when there are more', () => {
    const text = 'x '.repeat(5_000);
    const at = (around: number) => {
      const { starts, more } = findMatches(text, 'x', around);
      expect([starts.length, more]).toEqual([MATCH_LIMIT, true]);
      expect(starts.every((start, i) => i === 0 || start === (starts[i - 1] as number) + 2)).toBe(true);
      return [starts[0], starts.at(-1)];
    };
    expect(at(0)).toEqual([0, 1_998]);
    expect(at(5_000)).toEqual([4_000, 5_998]);
    expect(at(text.length)).toEqual([8_000, 9_998]);
  });

  it('holds the match that the place asked for is inside', () => {
    const { starts } = findMatches('word '.repeat(1_200), 'word', 102);
    expect(starts.slice(19, 23)).toEqual([95, 100, 105, 110]);
    expect(findMatches('word '.repeat(1_200), 'word', 5_997).starts.at(-1)).toBe(5_995);
  });
});

it('starts from a place, and over from the first when nothing is left', () => {
  expect([0, 4, 5, 10].map((from) => matchFrom([4, 9], from))).toEqual([0, 0, 1, 0]);
});

describe('a place carried to the next drawing', () => {
  const lines = ['alpha here', 'beta here', 'gamma here', 'delta here'];
  const text = lines.join('\n');
  const at = text.indexOf('here', text.indexOf('gamma'));
  const carried = (...after: string[]) => {
    const next = after.join('\n');
    const offset = carryOffset(text, next, at, 'here'.length);
    return offset === null ? null : next.slice(offset);
  };

  it('is the same in a line that stayed', () => {
    expect(carried('new here', ...lines)).toBe('here\ndelta here');
  });

  it('is the start of the line it was edited to', () => {
    expect(carried('alpha here', 'beta here', 'another here', 'the gamma here, edited', 'delta here'))
      .toBe('the gamma here, edited\ndelta here');
  });

  it('is the same in a line edited only after it, or only before it', () => {
    expect(carried('alpha here', 'beta here', 'gamma here and here', 'delta here')).toBe('here and here\ndelta here');
    expect(carried('alpha here', 'beta here', 'here gamma here', 'delta here')).toBe('here\ndelta here');
  });

  it('is the next line when its own went, or the end of the last one left', () => {
    expect(carried('alpha here', 'beta here', 'delta here')).toBe('delta here');
    expect(carried('alpha here', 'beta here')).toBe('');
  });

  it('is nowhere in another document', () => {
    expect(carried('unrelated')).toBeNull();
  });
});

it('380, 14: the text, its blocks and their lines are the same with the marks of what changed, against any text', async () => {
  const now = '# Plan\n\nOne *two*  three e\u0301.\n\n- a\n- [ ] b c\n\n  more\n\n| x | y |\n|---|---|\n| 1 | 2 |\n\n> quoted\nwords\n\n```js\nlet a;\nlet b;\n```\n\nEnd.';
  const olds = [
    '# The plan\n\nOne *2* three e.\n\n- [ ] b\n- z\n\n| x | y |\n|---|---|\n| 1 | 3 |\n| 4 | 5 |\n\n> quoted\n\n```js\nlet c;\nlet b;\nlet d;\n```\n\nGone.\n\nEnd!',
    'Nothing of it.', '', now.replaceAll('e', 'x'),
  ];
  const { root, keys, lines } = await render(now);
  const clean = textOf(root);
  const note = noteOf(drawnText(root), root, lines, 'a.md');
  expect(note).not.toBeNull();
  const changes = new TextChanges();
  changes.lay(root, keys);
  for (const old of olds) {
    changes.against((await render(old)).root);
    expect(changes.marked.blocks.length).toBeGreaterThan(0);
    expect(textOf(root)).toEqual(clean);
    expect(noteOf(drawnText(root), root, lines, 'a.md')).toEqual(note);
  }
  changes.against(null);
  expect(textOf(root)).toEqual(clean);
});
