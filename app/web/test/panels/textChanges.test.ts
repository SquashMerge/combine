import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { CHANGE_NOTE_CLASS, REMOVED_CLASS } from '../../src/panels/figure';
import { tint } from '../../src/panels/highlights';
import { BLOCK_STEPS, DOCUMENT_STEPS, MAX_CHANGED, TextChanges } from '../../src/panels/textChanges';
import { putFigure } from '../support/figure';
import { drawn, sketch, textOf } from '../support/textChanges';

vi.mock('../../src/panels/highlights', () => ({ tint: vi.fn() }));

const tinted = () => vi.mocked(tint).mock.lastCall?.[2] ?? [];
beforeEach(() => { vi.mocked(tint).mockClear(); });
afterEach(() => document.body.replaceChildren());

const textNodes = (node: Node): string[] => (node instanceof Text ? [node.data] : [...node.childNodes].flatMap(textNodes));

/** The marks of `now` against `old`. The text, its blocks and its lines are checked on the way, and what taking them away leaves. */
async function compare(old: string, now: string) {
  const [before, after, clean] = [await drawn(old), await drawn(now), await drawn(now)];
  document.body.append(after.root);
  const changes = new TextChanges();
  changes.against(before.root);
  changes.lay(after.root, after.keys);
  expect(textOf(after.root)).toEqual(textOf(clean.root));
  return { root: after.root, changes, clean, marks: () => sketch(changes, tinted()) };
}
const marksOf = async (old: string, now: string) => {
  const { marks: read, changes, root, clean } = await compare(old, now);
  const marks = read();
  changes.against(null);
  expect(textNodes(root)).toEqual(textNodes(clean.root));
  expect(root.outerHTML.replaceAll(' class=""', '')).toBe(clean.root.outerHTML);
  expect([changes.marked.blocks, tinted()]).toEqual([[], []]);
  return marks;
};

describe('380, 11: what changed is marked', () => {
  it.each<[string, string, string, string[]]>([
    ['nothing', 'One two.', 'One two.', []],
    ['words in a paragraph', 'The quick brown fox jumps.', 'The slow brown fox jumps high.', ['* p The [-quick -]{+slow+} brown fox jumps {+high+}.']],
    ['words that went', 'One two three four five.', 'One two four five.', ['* p One two [-three -]four five.']],
    ['the last words', 'One two three four', 'One two three', ['* p One two three[- four-]']],
    ['words in a heading', '## The old plan for it', '## The new plan for it', ['* h2 The [-old -]{+new+} plan for it']],
    ['words in markup', 'One **two three** four five', 'One **two six** four five', ['* p One two [-three -]{+six+} four five']],
    ['a new block', 'One.\n\nTwo.', 'One.\n\nNew.\n\nTwo.', ['+ p New.']],
    ['a block that is gone', 'One.\n\nOld.\n\nTwo.', 'One.\n\nTwo.', ['- p Old.']],
    ['too different to be an edit', 'One.\n\nAlpha beta gamma.\n\nTwo.', 'One.\n\nDelta epsilon zeta eta.\n\nTwo.',
      ['- p Alpha beta gamma.', '+ p Delta epsilon zeta eta.']],
    ['only bold', 'One two three.', 'One **two** three.', ['~ p One two three.']],
    ['only a link', 'See [this](https://a.example/x).', 'See [this](https://a.example/y).', ['~ p See this.']],
    ['only a heading\'s level', '## A heading', '### A heading', ['~ h3 A heading']],
    ['a paragraph that is a heading now', 'A heading here', '# A heading here', ['~ h1 A heading here']],
    ['only the language of code', '```js\na\n```', '```ts\na\n```', ['~ pre a']],
    ['how the lines are wrapped', 'One two\nthree four.', 'One two three\nfour.', []],
    ['items', '- one apple\n- two pears\n- three plums', '- one apple\n- two green pears\n- four figs\n- three plums',
      ['* li two {+green+} pears', '+ li four figs']],
    ['an item that is gone', '1. alpha\n2. beta\n3. gamma', '1. alpha\n2. gamma', ['- li beta']],
    ['a nested item', '- outer item\n  - inner one here\n  - inner two', '- outer item\n  - inner uno here\n  - inner two', ['* li inner [-one -]{+uno+} here']],
    ['an item and one in it', '- outer item\n  - inner one here', '- outer thing item\n  - inner uno here',
      ['* li outer {+thing+} item', '* li inner [-one -]{+uno+} here']],
    ['an item whose list is new', '- outer item\n- next', '- outer item\n  - inner\n- next', ['+ ul inner']],
    ['a list that is spaced now', '- one\n- two', '- one\n\n- two', []],
    ['a new item that spaces the list', '- one\n- two', '- one\n\n- two\n\n- three', ['+ li three']],
    ['a longer list', '- one\n- two', '- one\n- two\n- a\n- b\n- c\n- d\n- e\n- f', ['a', 'b', 'c', 'd', 'e', 'f'].map((item) => `+ li ${item}`)],
    ['a list numbered now', '- one\n- two', '1. one\n2. two', ['~ ol one⏎two']],
    ['a task that is done', '- [ ] write it\n- [ ] test it', '- [x] write it\n- [ ] test it', ['* li <\u2611> write it']],
    ['a task in a spaced list', '- [ ] write it\n\n- [ ] test it', '- [x] write it\n\n- [ ] test it', ['* li <\u2611> write it']],
    ['an item that is a task now', '- write it', '- [ ] write it', ['* li <\u2610> write it']],
    ['an item with words for the first time', '-\n- b', '- hello there\n- b', ['- li', '+ li hello there']],
    ['a quoted block', '> One.\n>\n> Two is here.', '> One.\n>\n> Two was here.', ['* p Two [-is -]{+was+} here.']],
    ['rows', '| k | v |\n|---|---|\n| a | one two three |\n| b | x |', '| k | v |\n|---|---|\n| a | nothing of it |\n| c | y z |',
      ['* tr a⏎[-one two three-]{+nothing of it+}', '- tr b⏎x', '+ tr c⏎y z']],
    ['a row of which little is left', '| k | v |\n|---|---|\n| a | b c d e f g h |', '| k | v |\n|---|---|\n| a | 1 c 2 3 4 5 6 |', ['* tr a⏎[-b c d e f g h-]{+1 c 2 3 4 5 6+}']],
    ['a cell without words, and with', '| k | v | w |\n|---|---|---|\n| a | b | |', '| k | v | w |\n|---|---|---|\n| a | | c |', ['* tr a⏎[-b-]⏎{+c+}']],
    ['a row that is only bold now', '| k |\n|---|\n| a |', '| k |\n|---|\n| **a** |', ['~ tr a']],
    ['a table with another number of columns', '| k | v |\n|---|---|\n| a | b |', '| k | v | w |\n|---|---|---|\n| a | b | c |',
      ['- table k⏎v⏎a⏎b', '+ table k⏎v⏎w⏎a⏎b⏎c']],
    ['the first row', '| k |\n|---|', '| k |\n|---|\n| a |', ['+ tr a']],
    ['the last row', '| k |\n|---|\n| a |', '| k |\n|---|', ['- table k⏎a', '+ table k']],
    ['code', '```\none\ntwo\nthree\nfour\n```', '```\none\n2\nthree\nfour\nfive\n```', ['* pre one⏎[-two-]{+2+}⏎three⏎four⏎{+five+}']],
    ['a line of code that is gone', '```\none\ntwo\nthree\n```', '```\none\nthree\n```', ['* pre one⏎[-two-]three']],
    ['the last line of code', '```\none\ntwo\nthree\n```', '```\none\ntwo\n```', ['* pre one⏎two⏎[-three-]']],
    ['a block that moved', 'Alpha.\n\nBeta.\n\nGamma.', 'Beta.\n\nGamma.\n\nAlpha.', ['- p Alpha.', '+ p Alpha.']],
    ['a picture and a line', 'One.\n\n---', 'One.', ['- hr ']],
  ])('%s', async (_name, old, now, marks) => {
    expect((await marksOf(old, now)).map((mark) => mark.trim())).toEqual(marks.map((mark) => mark.trim()));
  });

  it('says how, for who sees no colour and who sees none of it', async () => {
    const { root } = await compare('Old one.\n\nSame.\n\nA plain word here.\n\nSome other words here.', 'Same.\n\nA **plain** word here.\n\nSome more words here.\n\nLast.');
    expect([...root.children].map((block) => [block.getAttribute('aria-description'), block.getAttribute('title')])).toEqual([
      ['Removed', null], [null, null], ['Formatting or a link changed', 'Formatting or a link changed'], ['Changed', null], ['New', null],
    ]);
    expect(root.querySelector('del')!.getAttribute('aria-description')).toBe('Removed');
  });

  it('keeps the links, and only text of the code, in what is gone', async () => {
    const link = (at: string) => `[data-combine-open-url="https://a.example/${at}"]`;
    const { root } = await compare('Read [the old page](https://a.example/old) now please.\n\nA [gone](https://a.example/gone) one.\n\n```js\nconst a = 1;\nlet b;\nlet c;\n```',
      'Read [the new text](https://a.example/new) now please.\n\n```js\nlet b;\nlet c;\n```');
    expect(root.querySelector(`del ${link('old')}`)!.textContent).toBe('old page');
    const { root: one } = await compare('Read [the old page here](https://a.example/one) now.', 'Read [the new page here](https://a.example/one) now.');
    expect(one.querySelector(`del > ${link('one')}`)!.textContent).toBe('old ');
    expect(root.querySelector(`p.${REMOVED_CLASS} ${link('gone')}`)!.textContent).toBe('gone');
    expect(root.querySelector('pre del')!.innerHTML).toBe('const a = 1;');
  });

  it('puts old words before the markup of the new ones', async () => {
    const { root } = await compare('Old words are in this line.', '**New** words are in this line.');
    expect(root.querySelector('p')!.firstElementChild!.nodeName).toBe('DEL');
    expect(root.querySelector('strong')!.textContent).toBe('New');
  });

  it('never cuts a character in two', async () => {
    const [woman, man] = ['\u{1f469}\u200d\u{1f4bb}', '\u{1f468}\u200d\u{1f4bb}'];
    expect(await marksOf(`Written by ${woman} and others`, `Written by ${man} and others`)).toEqual([`* p Written by [-${woman} -]{+${man}+} and others`]);
    expect(await marksOf('Flag \u{1f1f5}\u{1f1f9} is here', 'Flag \u{1f1f5}\u{1f1f1} is here')).toEqual(['* p Flag [-\u{1f1f5}\u{1f1f9} -]{+\u{1f1f5}\u{1f1f1}+} is here']);
    expect(await marksOf('So a = b is it', 'So a =\u0338 b is it')).toEqual(['* p So a [-= -]{+=\u0338+} b is it']);
  });

  it('is not misled by colours that ran out in one of the two', async () => {
    const [old, now] = [await drawn('```js\nlet a;\n```'), await drawn('```js\nlet a;\n```\n\nNew.')];
    old.root.querySelector('code')!.textContent = 'let a;\n';
    const changes = new TextChanges();
    changes.against(old.root);
    changes.lay(now.root, now.keys);
    expect(sketch(changes, tinted())).toEqual(['+ p New.']);
  });
});

describe('380, 12: at the ends', () => {
  it.each<[string, string, string, string[]]>([
    ['the first block', 'Old.\n\nB.\n\nC.', 'B.\n\nC.', ['- p Old.']],
    ['the last block', 'A.\n\nB.\n\nOld.', 'A.\n\nB.', ['- p Old.']],
    ['the only one', 'Only one is here.', 'Only two is here.', ['* p Only [-one -]{+two+} is here.']],
    ['everything gone', 'A.\n\n- b\n- c', '', ['- p A.', '- ul b⏎c']],
    ['no old text', '', 'A.\n\n- b\n- c', ['+ p A.', '+ ul b⏎c']],
    ['neither', '', '', []],
  ])('%s', async (_name, old, now, marks) => {
    expect(await marksOf(old, now)).toEqual(marks);
  });

  it('puts each back where it stood', async () => {
    const { root } = await compare('Old a.\n\nA.\n\nOld b.\n\nOld c.\n\nB.\n\nOld d.', 'A.\n\nB.');
    expect([...root.children].map((block) => block.textContent)).toEqual(['Old a.', 'A.', 'Old b.', 'Old c.', 'B.', 'Old d.']);
  });
});

describe('380, 13: what is there twice', () => {
  it.each<[string, string, string, string[]]>([
    ['one of two equal paragraphs', 'Same.\n\nSame.\n\nEnd.', 'Same.\n\nEnd.', ['- p Same.']],
    ['one of two far apart', 'Same.\n\nMiddle.\n\nSame.', 'Middle.\n\nSame.', ['- p Same.']],
    ['items in another order', '- alpha\n- beta\n- gamma', '- gamma\n- alpha\n- beta', ['+ li gamma', '- li gamma']],
    ['two alike', 'The first plan of two.\n\nThe second plan of two.', 'The second plan of two!', ['- p The first plan of two.', '* p The second plan of two[-.-]{+!+}']],
  ])('%s', async (_name, old, now, marks) => {
    expect(await marksOf(old, now)).toEqual(marks);
    expect(await marksOf(old, now)).toEqual(marks);
  });
});

describe('380, 16: a diagram', () => {
  const flow = (label: string) => `\`\`\`mermaid\nflowchart TD\n  A --> B\n  B --> C[${label}]\n\`\`\``;

  it.each(['code', 'drawn', 'failed', 'source'] as const)('that changed, %s', async (state) => {
    const [old, now] = [await drawn(flow('One')), await drawn(flow('Two'))];
    document.body.append(now.root);
    const pre = now.root.querySelector('pre')!;
    putFigure(pre, state);
    const text = textOf(now.root);
    const changes = new TextChanges();
    changes.lay(now.root, now.keys);
    changes.against(old.root);
    expect(pre.querySelector(`:scope > .${CHANGE_NOTE_CLASS}`)!.textContent).toBe('The diagram changed. Source shows how.');
    expect(pre.querySelector('code del')!.textContent).toBe('  B --> C[One]');
    expect(tinted()).toHaveLength(1);
    expect(textOf(now.root)).toEqual(text);
    changes.against(null);
    expect(pre.querySelector(`.${CHANGE_NOTE_CLASS}, del`)).toBeNull();
  });

  it('that is gone is code, and one whose language changed has no note', async () => {
    const { root } = await compare(`A.\n\n${flow('One')}`, 'A.');
    expect(root.querySelector(`pre.${REMOVED_CLASS} > code`)!.textContent).toContain('C[One]');
    expect((await compare(flow('One').replace('mermaid', 'text'), flow('One'))).root.querySelector(`.${CHANGE_NOTE_CLASS}`)).toBeNull();
  });
});

describe('380, 19 and A4: a newer text', () => {
  it('leaves the blocks whose marks are the same, and marks the others anew', async () => {
    const old = await drawn('Old.\n\nOne two three four.\n\n- a b c d\n- e\n\nLast of the old words here.');
    const first = await drawn('One 2 three four.\n\n- a x c d\n- e\n\nLast of the new words here.');
    const changes = new TextChanges();
    changes.against(old.root);
    changes.lay(first.root, first.keys);
    const before = [...first.root.querySelectorAll('*')];
    const texts = [...first.root.querySelectorAll('p, li')].flatMap((block) => [...block.childNodes]);
    changes.lay(first.root, first.keys);
    expect([...first.root.querySelectorAll('*')]).toEqual(before);
    expect([...first.root.querySelectorAll('p, li')].flatMap((block) => [...block.childNodes])).toEqual(texts);

    const next = await drawn('One 2 three four.\n\n- a x c d\n- e\n\nLast of the newest words here.\n\nMore.');
    // As the reader patches: the first two stay.
    const kept = [...first.root.children].filter((block) => !block.classList.contains(REMOVED_CLASS)).slice(0, 2);
    first.root.querySelectorAll(':scope > p:last-of-type').forEach((block) => block.remove());
    first.root.append(...[...next.root.children].slice(2));
    changes.lay(first.root, next.keys);
    expect(sketch(changes, tinted())).toEqual([
      '- p Old.', '* p One [-two -]{+2+} three four.', '* li a [-b -]{+x+} c d', '* p Last of the [-old -]{+newest+} words here.', '+ p More.',
    ]);
    for (const block of kept) expect(before).toContain(block);
    expect(before.every((one) => !kept.some((block) => block.contains(one)) || one.isConnected || first.root.contains(one))).toBe(true);
  });

  it('is as one that was there from the start, whatever was compared before', async () => {
    const texts = ['Alpha one two three.\n\n- a b c\n- d', 'Alpha 1 two three.\n\nBeta.\n\n- a b\n- d\n- e', 'Beta.\n\n- a b c\n- e', ''];
    const now = await drawn('Alpha one 2 three.\n\n- a b c d\n- e\n\nBeta.');
    const changes = new TextChanges();
    changes.lay(now.root, now.keys);
    for (const old of [...texts, ...texts.reverse()]) {
      changes.against((await drawn(old)).root);
      const marks = sketch(changes, tinted());
      expect(marks).toEqual((await compare(old, 'Alpha one 2 three.\n\n- a b c d\n- e\n\nBeta.')).marks());
    }
  });

  it('finds an edited last block however much came before it', async () => {
    const last = 'one two three four five six seven eight nine ten';
    const fresh = Array.from({ length: 60 }, (_, i) => `new ${i}`);
    const { root, keys } = await drawn(['a', ...fresh, last.replace('five', '5')].join('\n\n'));
    const changes = new TextChanges();
    changes.against((await drawn(`a\n\n${last}`)).root);
    changes.lay(root, keys);
    expect(sketch(changes, []).at(-1)).toBe('* p one two three four [-five -]5 six seven eight nine ten');
  });

  it('goes on marking what the document\'s steps ran out for, once an earlier block needs none', async () => {
    const half = Math.sqrt(BLOCK_STEPS);
    const words = (word: string) => Array.from({ length: half }, (_, i) => `${word}${i}`).join(' ');
    const same = Array.from({ length: half * 4 }, (_, i) => `s${i % 97}`).join(' ');
    const big = (word: string, i: number) => `${words(`${word}${i}x`)} ${same}`;
    const numbers = Array.from({ length: DOCUMENT_STEPS / BLOCK_STEPS }, (_, i) => i);
    const old = await drawn([...numbers.map((i) => big('a', i)), '- one two three four\n- x'].join('\n\n'));
    const now = await drawn([...numbers.map((i) => big('b', i)), '- one 2 three four\n- x'].join('\n\n'));
    const changes = new TextChanges();
    changes.against(old.root);
    changes.lay(now.root, now.keys);
    expect(sketch(changes, []).slice(-2)).toEqual(['- li one two three four', '+ li one 2 three four']);
    const first = (await drawn(big('a', 0))).root.firstElementChild!;
    const key = first.outerHTML;
    now.root.firstElementChild!.replaceWith(first);
    changes.lay(now.root, [key, ...now.keys.slice(1)]);
    expect(sketch(changes, []).at(-1)).toBe('* li one [-two -]2 three four');
  });

  it('forgets the document, and marks the next one', async () => {
    const { changes } = await compare('A b c d.', 'A x c d.');
    changes.forget();
    expect([changes.marked.blocks, tinted()]).toEqual([[], []]);
    const next = await drawn('A y c d.');
    changes.lay(next.root, next.keys);
    expect(sketch(changes, tinted())).toEqual(['* p A [-b -]{+y+} c d.']);
  });
});

describe('380, 20: limits', () => {
  /** Two texts of `size` words, the first half of each unlike the other's, so that they take that half times itself. */
  const pair = (half: number, name = '') => {
    const words = (word: string) => Array.from({ length: half }, (_, i) => `${word}${name}${i}`).join(' ');
    const same = Array.from({ length: half * 4 }, (_, i) => `s${i % 97}`).join(' ');
    return [`${words('a')} ${same}`, `${words('b')} ${same}`] as const;
  };

  it('marks a block of so many steps, and shows one of more whole', async () => {
    const root = Math.sqrt(BLOCK_STEPS);
    expect(await marksOf(...pair(root))).toHaveLength(1);
    expect((await marksOf(...pair(root + 1))).map((mark) => mark.slice(0, 3))).toEqual(['- p', '+ p']);
  });

  it('shows the blocks whole once the document\'s steps are spent, whatever was marked before', async () => {
    const root = Math.sqrt(BLOCK_STEPS);
    const count = DOCUMENT_STEPS / BLOCK_STEPS;
    const pairs = Array.from({ length: count }, (_, i) => pair(root, `x${i}x`));
    const small = ['One two three four.', 'One 2 three four.'] as const;
    const text = (side: 0 | 1, ...more: (readonly [string, string])[]) => [...pairs, ...more].map((texts) => texts[side]).join('\n\n');
    expect(await marksOf(text(0), text(1))).toHaveLength(count);
    const over = await compare(text(0, small), text(1, small));
    expect(over.marks().slice(count)).toEqual(['- p One two three four.', '+ p One 2 three four.']);
    // The first block is as it was now, so there are steps for the last.
    const old = await drawn([pairs[0]![1], ...pairs.slice(1).map((texts) => texts[0]), small[0]].join('\n\n'));
    over.changes.against(old.root);
    expect(over.marks().at(-1)).toBe('* p One [-two -]{+2+} three four.');
  });

  it('marks so many blocks, and none of more', async () => {
    const list = (count: number, word: string) => Array.from({ length: count }, (_, i) => `- item ${i} of the list ${word}`).join('\n');
    const most = await compare(list(MAX_CHANGED, 'one'), list(MAX_CHANGED, 'two'));
    expect([most.changes.marked.blocks.length, most.changes.marked.tooMany]).toEqual([MAX_CHANGED, false]);
    const more = await compare(`${list(MAX_CHANGED, 'one')}\n\nOld.`, list(MAX_CHANGED, 'two'));
    expect([more.changes.marked, tinted()]).toEqual([{ blocks: [], tooMany: true }, []]);
    expect(more.root.outerHTML).toBe(more.clean.root.outerHTML);
    // An item isn't changed by one in it.
    const nested = (word: string) => Array.from({ length: MAX_CHANGED * 0.6 }, (_, i) => `- outer ${i}\n  - inner ${i} of it ${word}`).join('\n');
    expect((await compare(nested('one'), nested('two'))).changes.marked.blocks).toHaveLength(MAX_CHANGED * 0.6);
    // The marks there were go too.
    more.changes.against((await drawn(list(MAX_CHANGED, 'three'))).root);
    expect(more.changes.marked.blocks).toHaveLength(MAX_CHANGED);
    more.changes.against((await drawn(list(MAX_CHANGED + 1, 'one'))).root);
    expect([more.changes.marked.tooMany, more.root.querySelector('del')]).toEqual([true, null]);
  });
});
