import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { CHANGE_NOTE_CLASS, REMOVED_CLASS } from '../../src/panels/figure';
import { tint } from '../../src/panels/highlights';
import { BLOCK_STEPS, DOCUMENT_STEPS, MAX_CHANGED, MAX_NESTED, TextChanges } from '../../src/panels/textChanges';
import { putFigure } from '../support/figure';
import { parseRules, read, srcRoot } from '../support/css';
import { numberedPair, randomMarkdown } from '../support/randomMarkdown';
import { blocksAfterText, DOT, drawing, drawn, hasWithout, misplaced, oldWords, outOfOrder, sketch, textOf } from '../support/textChanges';

vi.mock('../../src/panels/highlights', () => ({ tint: vi.fn() }));

const tinted = () => vi.mocked(tint).mock.lastCall?.[2] ?? [];
beforeEach(() => { vi.mocked(tint).mockClear(); });
afterEach(() => document.body.replaceChildren());

const textNodes = (node: Node): string[] => (node instanceof Text ? [node.data] : [...node.childNodes].flatMap(textNodes));

/** The marks of `now` against `old`. The text, its blocks and its lines are checked on the way, and what taking them away leaves. */
async function compare(old: string, now: string) {
  const [before, page] = [await drawn(old), await drawing(now)];
  const [after, clean] = [page(), page()];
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

/** The blocks that are gone and stand between new words that have one tint. */
const tintedBlocks = (root: Element) => [...root.querySelectorAll(`.${REMOVED_CLASS}:not(del)`)].filter((block) => tinted().some(({ startContainer, endContainer }) =>
  (block.compareDocumentPosition(startContainer) & Node.DOCUMENT_POSITION_PRECEDING) !== 0 && (block.compareDocumentPosition(endContainer) & Node.DOCUMENT_POSITION_FOLLOWING) !== 0));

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
    ['a loose item with markup, spaced now', '- one **two** three\n- b', '- one **two** three\n\n- b', []],
    // The line break before the block is the text's, but for code.
    ...([['  - Nested one', '\u23ce'], ['  > Quoted', '\u23ce'], ['  ```\n  code\n  ```', '']] as const).flatMap(([inside, end]): [string, string, string, string[]][] => [
      [`the last words of an item before ${inside.trim().slice(0, 3)}`, `- It stays here for long\n${inside}`, `- It stays here for now\n${inside}`, [`* li It stays here for [-long${end}-]{+now+}`]],
      [`the last words that went before ${inside.trim().slice(0, 3)}`, `- It stays here. No more\n${inside}`, `- It stays here.\n${inside}`, [end === '' ? '* li It stays here.[- No more-]' : `* li It stays here.${end}[-No more${end}-]`]],
    ]),
    ['words on both sides of the code in an item', '- one two three old\n  ```\n  code\n  ```\n  gone four five six', '- one two three\n  ```\n  code\n  ```\n  four five six',
      ['* li one two three[- old-]⏎[-gone -]four five six']],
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

  it('has no link, and only text of the code, in what is gone', async () => {
    const { root } = await compare('Read [the old page](https://a.example/old) now please.\n\nA [gone](https://a.example/gone) one.\n\n```js\nconst a = 1;\nlet b;\nlet c;\n```',
      'Read [the new text](https://a.example/new) now please.\n\n```js\nlet b;\nlet c;\n```');
    expect(root.querySelector('del')!.textContent!.trim()).toBe('old page');
    const { root: one } = await compare('Read [the old page here](https://a.example/one) now.', 'Read [the new page here](https://a.example/one) now.');
    expect(one.querySelector('a > del')!.textContent).toBe('old ');
    expect(root.querySelector(`p.${REMOVED_CLASS}`)!.textContent).toBe('A gone one.');
    for (const page of [root, one]) {
      expect(page.querySelectorAll('a')).toHaveLength(1);
      expect(page.querySelectorAll(`.${REMOVED_CLASS} :is(a, [role], [tabindex], [data-combine-open-url])`)).toHaveLength(0);
    }
    expect(root.querySelector('pre del')!.innerHTML).toBe('const a = 1;');
  });

  it('puts old words before the markup of the new ones', async () => {
    const { root } = await compare('Old words are in this line.', '**New** words are in this line.');
    expect(root.querySelector('p')!.firstElementChild!.nodeName).toBe('DEL');
    expect(root.querySelector('strong')!.textContent).toBe('New');
  });

  it('puts old words of an item beside its text, and never a block into them', async () => {
    const item = async (old: string, now: string) => (await compare(old, now)).root.querySelector('li')!.innerHTML.replace(/ aria-description="Removed"/g, '').replace(/\s*\n\s*/g, '');
    const del = (words: string) => `<del class="combine-removed">${words}</del>`;
    expect(await item('- It stays here. No more\n  - Nested', '- It stays here.\n  - Nested')).toBe(`It stays here.${del('No more')}<ul><li>Nested</li></ul>`);
    const code = '\n  ```\n  code\n  ```\n  ';
    expect(await item(`- one two three old${code}gone four five six`, `- one two three${code}four five six`))
      .toBe(`one two three${del(' old')}<pre><code>code</code></pre>${del('gone ')}four five six`);
    // The code is gone too. No block stands in the middle of a text, so it is after that.
    expect(await item(`- one two three old${code}gone four five six`, '- one two three four five six'))
      .toBe(`one two three ${del('old')}${del('gone ')}four five six<pre class="combine-removed"><code>code</code></pre>`);
  });

  it.each([
    ['the text after the code is gone', '- one two three\n  C\n  four', '- one two three\n  C', 'one two three<C>[four]'],
    ['the code is gone', '- one two\n  C\n  three four', '- one two\n  three four', 'one two\nthree four[C]'],
    ['the code and a text are gone', '- one two three\n  C\n  four', '- one two three', 'one two three[C][four]'],
    ['a text moved over the code', '- one two three four five\n  C', '- one two three\n  C\n  four five', 'one two three[four five]<C>four five'],
    ['two blocks with a text between, which is gone', '- one two three\n  C\n  four\n  > quote\n', '- one two three\n  C\n  > quote', 'one two three<C>[four]<quote>'],
    ['a block after one that changed', '- one two three\n  C\n  four\n  > quote', '- one two three\n  ```\n  C\n  D\n  ```\n  four', 'one two three<C\nD>four[quote]'],
  ])('keeps old words on their side of a block in an item: %s', async (_, old, now, wanted) => {
    const code = (source: string) => source.replace(/^ {2}C$/m, (line) => (source.includes('```') ? line : '  ```\n  C\n  ```'));
    const { root, changes } = await compare(code(old), code(now));
    const said = (node: Node): string => (node instanceof Element
      ? node.classList.contains(REMOVED_CLASS) ? `[${node.textContent!.trim()}]` : /^(PRE|BLOCKQUOTE)$/.test(node.nodeName) ? `<${node.textContent!.trim()}>` : [...node.childNodes].map(said).join('')
      : node.textContent!.trim());
    expect(said(root.querySelector('li')!)).toBe(wanted);
    const { blocks } = changes.marked;
    expect(blocks.every((block, i) => i === 0 || (blocks[i - 1]!.compareDocumentPosition(block) & Node.DOCUMENT_POSITION_FOLLOWING) !== 0)).toBe(true);
    changes.against(null);
    expect(root.outerHTML.replaceAll(' class=""', '')).toBe((await drawn(code(now))).root.outerHTML);
  });

  it.each([
    ['in a link', '- one [two](https://a.example/x)CODEthree four', '- one [two three four](https://a.example/x)', 'one <a>two three four</a><pre>'],
    ['in bold in a link', '- one [**two**](https://a.example/x)CODEthree four', '- one [**two three** four](https://a.example/x)', 'one <a><strong>two three</strong> four</a><pre>'],
    ['at the start of bold in a link', '- one [two](https://a.example/x)CODEthree four', '- one [two **three** four](https://a.example/x)', 'one <a>two <strong>three</strong> four</a><pre>'],
    ['at the end of bold in a link', '- one [two](https://a.example/x)CODEthree four', '- one [**two** three four](https://a.example/x)', null],
    ['in bold, with old words', '- one **two old**CODEgone three four five', '- one **two three four five**', 'one <strong>two <del><del>three four five</strong><pre>'],
    ['before a link', '- one twoCODE[three](https://a.example/x) four', '- one two [three](https://a.example/x) four', 'one two <a>three</a> four<pre>'],
    ['before more text after a link', '- one [two](https://a.example/x)CODEthree four and five', '- one [two three four](https://a.example/x) and five', 'one <a>two three four</a> and five<pre>'],
    ['before a link that starts with an image', '- CODEone two three four', `- [${DOT}one two three four](https://a.example/x)`, '<a><img></img>one two three four</a><pre>'],
    ['before bold words that start with an image', '- CODEone two three four', `- **[${DOT}one two three four](https://a.example/x)**`, '<strong><a><img></img>one two three four</a></strong><pre>'],
    ['before a line break', '- one twoCODEthree four', '- one two\\\n  three four', 'one two<br></br>\nthree four<pre>'],
    ['after the text, before an image', '- one two threeCODE', `- one two three${DOT}`, null],
    ['before the text of a task', '- CODEone two three', '- [ ] one two three', null],
    ['from an item with only an image now', '- oneCODEtwo', `- ${DOT}\n- two`, null],
    ['from an item that is empty now', '- [ ] oneCODEtwo\n- same words here', '- [ ] \n- same words here', null],
    ['with old words before an image', '- one two threeCODEgone', `- one two three${DOT}`, 'one two three<del><img></img><pre>'],
    ['before a paragraph, after old words', '- gone bitCODEsame one two three', '- same one two three\n\n  > quote', '\n<p><del>same one two three</p>\n<pre><blockquote>\n<p>quote</p>\n</blockquote>\n'],
    ['before a block that starts the item now', '- one twoCODE```\n  kept\n  ```\n  three four five six', '- ```\n  kept\n  ```\n  three four five six', '<del><pre>\n<pre><code>kept\n</code></pre>\nthree four five six'],
    ['from a task that has only an image there', '- [ ] one twoCODE```\n  kept\n  ```\n  three four five six', `- [ ] ${DOT}\n  \`\`\`\n  kept\n  \`\`\`\n  three four five six`, '<span>☐︎</span><del> <img></img><pre><pre><code>kept\n</code></pre>\nthree four five six'],
    ['from the only paragraph with text', '- one two threeCODEfour five', '- one two three four five\n\n  > quote', '\n<p>one two three four five</p>\n<pre><blockquote>\n<p>quote</p>\n</blockquote>\n'],
    ['from new words that start in a link', '- one twoCODEfour five six', '- one [two brand](https://a.example/x) new four five six', 'one <a>two brand</a> new four five six<pre>'],
  ])('puts a block that is gone beside the markup of the text, not in it: %s', async (_, old, now, wanted) => {
    const { root } = await compare(old.replace('CODE', '\n  ```\n  code\n  ```\n  '), now);
    const item = root.querySelector('li:not(.combine-removed)')!;
    expect(misplaced(root)).toEqual([]);
    expect(root.querySelector(`pre.${REMOVED_CLASS}, .${REMOVED_CLASS} pre`)).not.toBeNull();
    const said = (node: Node): string => (!(node instanceof Element) ? node.textContent!
      : node.classList.contains(REMOVED_CLASS) ? (node.textContent!.trim() === '' ? '' : `<${node.nodeName.toLowerCase()}>`)
        : `<${node.nodeName.toLowerCase()}>${[...node.childNodes].map(said).join('')}</${node.nodeName.toLowerCase()}>`);
    if (wanted !== null) expect([...item.childNodes].map(said).join('')).toBe(wanted);
    expect(tintedBlocks(root)).toEqual([]);
  });

  it('keeps old words out of the name of a link', async () => {
    const { root } = await compare('Read [the **old big** page here](https://a.example/x) and gone now.', 'Read [the **big** new page here](https://a.example/x) and now.');
    const hidden = [...root.querySelectorAll(`.${REMOVED_CLASS}`)].map((piece) => [piece.textContent!.trim(), piece.getAttribute('aria-hidden')]);
    expect(hidden).toEqual([['old', 'true'], ['gone', null]]);
  });

  it('puts old words after the link or the code before them, not in it', async () => {
    const { root } = await compare('Read [Hello](https://a.example/x), all of `this`; now', 'Read [Hello](https://a.example/x)! all of `this`. now');
    expect([...root.querySelectorAll('del')].map((piece) => [piece.textContent, piece.parentElement!.nodeName])).toEqual([[', ', 'P'], ['; ', 'P']]);
  });

  it('tints no code between two texts that are new', async () => {
    const item = (one: string, two: string) => `- a b c d e ${one.repeat(20)}\n  \`\`\`\n  code\n  \`\`\`\n  f g h i j ${two.repeat(20)}`;
    const { root } = await compare(item('x', 'y'), item('v', 'w'));
    expect(root.querySelectorAll('li > del')).toHaveLength(2);
    expect(tinted()).toHaveLength(2);
    const pre = root.querySelector('pre')!;
    const across = tinted().filter(({ startContainer, endContainer }) => (startContainer.compareDocumentPosition(pre) & 4) !== 0 && (pre.compareDocumentPosition(endContainer) & 4) !== 0);
    expect(across).toEqual([]);
  });

  it('goes to an item’s own first change, not to one in it', async () => {
    const { root, changes } = await compare('- [ ] outer\n  - inner one here', '- [x] outer\n  - inner uno here');
    const [outer, inner] = [...root.querySelectorAll('li')];
    expect(changes.placeOf(outer!)).toBe(outer);
    expect((changes.placeOf(inner!) as Element).textContent).toBe('one ');
  });

  it('is not misled by two tables with empty heads', async () => {
    const table = (cell: string) => `| | |\n|---|---|\n| ${cell} | x${cell} |`;
    expect(await marksOf(table('alpha'), table('omega'))).toEqual(['- table alpha⏎xalpha', '+ table omega⏎xomega']);
  });

  it('has no tint of new words, find or a comment on what is gone, whatever is in it', () => {
    const rules = parseRules(read(`${srcRoot}/panels/textChanges.css`)).map(({ selector }) => selector).join(',').replace(/\s+/g, ' ');
    for (const name of ['added', 'find', 'find-current', 'comment', 'comment-picked']) {
      expect(rules).toContain(`:is(.combine-removed, .combine-removed *, .combine-change-note)::highlight(combine-${name})`);
    }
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

  it.each([['code'], ['drawn'], ['failed'], ['source'], ['drawn', 'Mermaid']] as const)('that changed, %s %s', async (state, name: string = 'mermaid') => {
    const [old, now] = [await drawn(flow('One').replace('mermaid', name)), await drawn(flow('Two').replace('mermaid', name))];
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

  it('is not misled by the marks it made before: a ticked box', async () => {
    const now = await drawn('- [x] Fix the bug\n- [ ] one two');
    const changes = new TextChanges();
    changes.lay(now.root, now.keys);
    changes.against((await drawn('- [ ] Fix the bug\n- [ ] one two')).root);
    expect(sketch(changes, tinted())).toEqual(['* li <\u2611> Fix the bug']);
    changes.against((await drawn('- [x] Fix the old bug\n- [ ] one two')).root);
    expect(sketch(changes, tinted())).toEqual(['* li \u2611\ufe0e Fix the [-old -]bug']);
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

describe('380: any two texts', () => {
  // Twenty in each test, which leaves it time enough on a busy machine.
  it.each(Array.from({ length: 10 }, (_, i) => [i * 20 + 1, i * 20 + 20] as const))('have the marks of a fresh comparison whatever came before, on the file’s own text, and the old text can be read in them: seeds %i to %i', async (from, to) => {
    for (let seed = from; seed <= to; seed += 1) {
      // The calls that the mock keeps hold every page, and what is done in one task is freed after it.
      vi.mocked(tint).mockClear();
      await new Promise((done) => setTimeout(done, 0));
      const { document: first, edit, below, textOf: write } = randomMarkdown(seed);
      const now = first();
      const bases = [edit(now), edit(edit(now)), first(), edit(now)].map(write);
      const again = await drawing(write(now));
      const [page, clean] = [again(), again()];
      const said = textOf(clean.root);
      const changes = new TextChanges();
      changes.lay(page.root, page.keys);
      for (const base of [...bases, bases[below(3)]!, write(now)]) {
        const about = `seed ${seed}\n--- old\n${base}\n--- now\n${write(now)}`;
        const before = await drawing(base);
        changes.against(before().root);
        const marks = [sketch(changes, tinted()), page.root.outerHTML.replaceAll(' class=""', '')];
        const read = oldWords(page.root, tinted());
        expect(textOf(page.root), about).toEqual(said);
        expect(misplaced(page.root), about).toEqual([]);
        expect(tintedBlocks(page.root), about).toEqual([]);
        const wanted = oldWords(before().root, []);
        const moved = blocksAfterText(page.root);
        if (read !== wanted) {
          expect(moved.length, about).toBeGreaterThan(0);
          const rest = oldWords(page.root, tinted(), moved);
          expect(hasWithout(wanted, moved.map((block) => oldWords(block, [])), rest), `${about}\n${read}\n${wanted}`).toBe(true);
        }
        const [fresh, other] = [again(), new TextChanges()];
        other.lay(fresh.root, fresh.keys);
        other.against(before().root);
        expect(marks, about).toEqual([sketch(other, tinted()), fresh.root.outerHTML.replaceAll(' class=""', '')]);
      }
      changes.against(null);
      expect(page.root.outerHTML.replaceAll(' class=""', ''), `seed ${seed}`).toBe(clean.root.outerHTML);
    }
  }, 120_000);
});

describe('380: the order of what is gone', () => {
  it('is the old one after a block that stays', async () => {
    const code = (line: string) => ['  ```', `  ${line}`, '  ```'];
    const [first, last] = [['- Install the tools with', ...code('brew install hc')], ['  Then open the app and check that both hosts are there.']];
    const old = [...first, ...code('hc --version'), '  Copy the binary with', ...code('cp combined ~/bin'), ...last];
    const { root } = await compare(old.join('\n'), [...first, ...last].join('\n'));
    expect([...root.querySelectorAll('pre, del')].map((piece) => piece.textContent!.trim()).filter((words) => words !== ''))
      .toEqual(['brew install hc', 'hc --version', 'Copy the binary with', 'cp combined ~/bin']);
  });

  it.each<[string, old: string[], now: string[], wanted: string[]]>([
    ['a new word at the start of the text after it', ['  ```', '  gone', '  ```', '  the tail of it'], ['  new the tail of it'], ['PRE gone', '+new']],
    ['new words for the ones after it', ['  ```', '  gone', '  ```', '  old words and the tail of it'], ['  new text and the tail of it'], ['PRE gone', 'DEL old words', '+new text']],
    ['new words for the ones before it', ['  old words', '  ```', '  gone', '  ```', '  and the tail of it'], ['  new text', '  and the tail of it'], ['DEL old words', 'PRE gone', '+new text']],
    ['new words for the ones on both sides', ['  old', '  ```', '  gone', '  ```', '  words and the tail of it'], ['  new text and the tail of it'], ['DEL old', 'PRE gone', 'DEL words', '+new text']],
    ['new words after a word that stays', ['  the old', '  ```', '  gone', '  ```', '  words and the tail of it'], ['  the new text and the tail of it'], ['DEL old', 'DEL words', '+new text', 'PRE gone']],
  ])('puts a block that is gone before %s', async (_name, old, now, wanted) => {
    const item = (lines: string[]) => ['- first', '  ```', '  kept', '  ```', ...lines.slice(0, -1), `${lines.at(-1)!} ${'and more of the same words '.repeat(4)}`].join('\n');
    const { root } = await compare(item(old), item(now));
    const gone = [...root.querySelectorAll(`.${REMOVED_CLASS}`)].map((piece) => {
      const range = document.createRange();
      range.selectNode(piece);
      return { said: `${piece.nodeName} ${piece.textContent!.trim()}`, range };
    });
    const added = tinted().map((range) => {
      const live = document.createRange();
      live.setStart(range.startContainer, range.startOffset);
      live.setEnd(range.endContainer, range.endOffset);
      return { said: `+${live.toString().trim()}`, range: live };
    });
    const all = [...gone, ...added].sort((a, b) => a.range.compareBoundaryPoints(Range.START_TO_START, b.range));
    expect(all.map(({ said }) => said).filter((said) => !/^(DEL |\+)$/.test(said))).toEqual(wanted);
  });

  it.each(Array.from({ length: 10 }, (_, i) => [i * 100 + 1, i * 100 + 100] as const))('is the old one in an item, but for a block from inside of a run: seeds %i to %i', async (from, to) => {
    for (let seed = from; seed <= to; seed += 1) {
      vi.mocked(tint).mockClear();
      await new Promise((done) => setTimeout(done, 0));
      const [one, other] = numberedPair(seed);
      const { root, clean } = await compare(one, other);
      const about = `seed ${seed}\n--- old\n${one}\n--- now\n${other}`;
      expect(outOfOrder(root, tinted()), about).toEqual([]);
      const gone = (words: string) => words.match(/w\d+e/g)?.sort() ?? [];
      expect(gone(oldWords(root, tinted())), about).toEqual(gone(one));
      expect(misplaced(root), about).toEqual([]);
      expect(textOf(root), about).toEqual(textOf(clean.root));
      document.body.replaceChildren();
    }
  }, 120_000);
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

  it.each(['', '> '])('gives up at the first list that is too much, not after the last, in %j', async (quote) => {
    const lists = (word: string) => Array.from({ length: 8 }, (_, l) => Array.from({ length: 300 }, (_, i) => `- ${word}${l}x${i}`).join('\n')).join('\n\n---\n\n').replace(/^/gm, quote);
    const [old, now] = [await drawn(lists('a')), await drawn(lists('b'))];
    // Alike by their words in each list's first item.
    for (const { root } of [old, now]) root.querySelectorAll('ul').forEach((list, i) => { list.firstElementChild!.textContent = `${'same words '.repeat(400)}${i}`; });
    const cells = vi.spyOn(Math, 'abs');
    const changes = new TextChanges();
    changes.lay(now.root, [...now.root.children].map((block) => block.outerHTML));
    changes.against(old.root);
    const looked = cells.mock.calls.length;
    cells.mockRestore();
    expect(changes.marked.tooMany).toBe(true);
    expect(looked).toBeLessThan(40_000);
  });

  it('looks into so many quotes in each other, and reads a text no more often for them', async () => {
    const quoted = (depth: number, words: string) => `${'> '.repeat(depth)}${words}`;
    expect(await marksOf(quoted(MAX_NESTED, 'one two three four'), quoted(MAX_NESTED, 'one 2 three four'))).toEqual(['* p one [-two -]{+2+} three four']);
    expect(await marksOf(quoted(MAX_NESTED + 1, 'one two three four'), quoted(MAX_NESTED + 1, 'one 2 three four')))
      .toEqual(['- blockquote one two three four', '+ blockquote one 2 three four']);
    const reads = async (depth: number) => {
      const [old, now] = [await drawn(quoted(depth, 'one two three four')), await drawn(quoted(depth, 'one 2 three four'))];
      const changes = new TextChanges();
      changes.lay(now.root, now.keys);
      const read = vi.spyOn(CharacterData.prototype, 'data', 'get');
      changes.against(old.root);
      const { length } = read.mock.results.filter(({ value }) => String(value).includes('three'));
      read.mockRestore();
      return length;
    };
    expect(await reads(60)).toBeLessThanOrEqual(await reads(1) + 2);
  });

  it('keeps the order of a block and words that went from after the box of a task without text', async () => {
    const item = (...lines: string[]) => ['- [ ] &nbsp;', ...lines, '  ```', '  kept', '  ```', `  ${'the same words go on here '.repeat(6)}`].join('\n');
    const { root } = await compare(item('  ```', '  removed', '  ```', '  deleted words'), item());
    expect([...root.querySelector('li')!.children].map((child) => [child.nodeName, child.textContent!.trim()]).slice(1, 4))
      .toEqual([['PRE', 'removed'], ['DEL', 'deleted words'], ['PRE', 'kept']]);
  });

  it.each<[string, now: (words: string, code: string[]) => string[], marks: string]>([
    ['many blocks of it are gone', (words) => [words], `pre.${REMOVED_CLASS}`],
    ['many blocks have a new word between them', (words, code) => [words.replace('three', 'new three'), ...code], 'pre'],
  ])('reads an item once, however %s', async (_name, change, marks) => {
    const steps = async (count: number) => {
      const lines = Array.from({ length: count }, (_, i) => [`  one [two${i}](https://a.example/) three`, '  ```', `  code ${i}`, '  ```']);
      const [old, now] = [lines.flat(), lines.flatMap(([words, ...code]) => change(words!, code))].map((all) => `- first\n${all.join('\n')}\n  last`);
      const [was, is] = [await drawn(old!), await drawn(now!)];
      const changes = new TextChanges();
      changes.lay(is.root, is.keys);
      const spies = (['nextSibling', 'previousSibling', 'childNodes'] as const).map((name) => vi.spyOn(Node.prototype, name, 'get'));
      const children = vi.spyOn(Element.prototype, 'children', 'get');
      const compared = vi.spyOn(Node.prototype, 'compareDocumentPosition');
      changes.against(was.root);
      const listed = children.mock.results.reduce((sum, { value }) => sum + (value as HTMLCollection).length, 0);
      const looked = spies.reduce((sum, spy) => sum + spy.mock.calls.length, listed);
      const places = compared.mock.calls.length;
      [...spies, children, compared].forEach((spy) => spy.mockRestore());
      expect(is.root.querySelectorAll(marks)).toHaveLength(count);
      expect(changes.marked.blocks.length).toBeGreaterThan(0);
      return [looked, places] as const;
    };
    const [few, many] = [await steps(50), await steps(200)];
    // Four times the blocks: about four times the steps, not sixteen. The marks are sorted too.
    expect(many[0]).toBeLessThan(few[0] * 5);
    expect(many[1]).toBeLessThanOrEqual(few[1] * 7);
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
    // What was marked in a table that is shown whole in the end isn't counted.
    const table = (head: string, row = '') => `> | ${head} | same | too |\n> |---|---|---|${row}`;
    const last = await compare(`${table('k', '\n> | a | b | c |')}\n\n${list(MAX_CHANGED - 2, 'one')}`, `${table('v')}\n\n${list(MAX_CHANGED - 2, 'two')}`);
    expect(last.changes.marked.blocks).toHaveLength(MAX_CHANGED);
    // The marks there were go too.
    more.changes.against((await drawn(list(MAX_CHANGED, 'three'))).root);
    expect(more.changes.marked.blocks).toHaveLength(MAX_CHANGED);
    more.changes.against((await drawn(list(MAX_CHANGED + 1, 'one'))).root);
    expect([more.changes.marked.tooMany, more.root.querySelector('del')]).toEqual([true, null]);
    // Room for a busy machine.
  }, 120_000);
});
