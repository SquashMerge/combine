import { DOT } from './textChanges';

/** Markdown documents and edits of them, by chance but the same ones for the same seed. */
const WORDS = 'the cap wait first try sent again page server line answer long short each after before minute request van loaf shelf order asks sends takes keeps'.split(' ');

function chance(seed: number) {
  let state = seed;
  const next = () => {
    state = (state + 0x6d2b79f5) | 0;
    let t = Math.imul(state ^ (state >>> 15), 1 | state);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 2 ** 32;
  };
  const below = (n: number) => Math.floor(next() * n);
  const one = <T,>(of: readonly T[]): T => of[below(of.length)]!;
  const some = <T,>(count: number, make: (i: number) => T): T[] => Array.from({ length: count }, (_, i) => make(i));
  return { below, one, some };
}

/**
 * An old and a new text of one list item, with blocks in a row, words between them and often a box. Each old word
 * is `w<number>e`, numbered in their order, and each new one is `n<number>e`, so that every word can be told from the others.
 */
export function numberedPair(seed: number): [old: string, now: string] {
  const { below, one, some } = chance(seed);
  let count = 0;
  type Word = readonly [before: string, word: string, after: string];
  const word = (sign = 'w'): Word => {
    count += 1;
    const [before, after] = one([['', ''], ['', ''], ['', ''], ['**', '**'], ['[', '](https://a.example/)'], ['`', '`']]);
    return [before!, `${sign}${count}e`, after!];
  };
  const words = (most: number) => some(1 + below(most), () => word());
  const [box, loose] = [one(['', '[ ] ', '[x] ']), below(4) === 0];
  // The ones that need an empty line around them would make the item loose.
  const kinds = loose ? ['```', '> ', '- ', '- [ ] '] : ['```', '```', '### '];
  type Part = { block: string | null; words: readonly Word[]; end: string };
  const part = (): Part => ({ block: below(3) === 0 ? null : one(kinds), words: words(2), end: one(['', '', '', '\\', ` ${DOT}`]) });
  const head = one<Word[]>([words(4), words(4), [['', '&nbsp;', '']], [['', DOT, '']]]);
  const parts = some(3 + below(7), part);
  const last = some(10, () => word());

  /** The words with some of them gone, and new ones. */
  const edit = (all: readonly Word[]): Word[] => all.flatMap((said) => {
    const what = below(8);
    return what === 0 ? [] : what === 1 ? [word('n')] : what === 2 ? [said, word('n')] : [said];
  });
  const write = (first: readonly Word[], some: readonly Part[]) => {
    const say = (all: readonly Word[]) => all.map((said) => said.join('')).join(' ');
    const lines = some.flatMap(({ block, words: all, end }) => {
      if (all.length === 0) return [];
      const plain = all.map(([, said]) => said).join(' ');
      return [...(loose ? [''] : []), ...(block === '```' ? [block, plain, block] : [`${block ?? ''}${say(all)}${block === null ? end : ''}`])];
    });
    return [`- ${box}${say(first) || '&nbsp;'}`, ...[...lines, ...(loose ? [''] : []), say(last)].map((line) => (line === '' ? '' : `  ${line}`))].join('\n');
  };
  // What goes, goes with what is beside it more often than not.
  let goes = false;
  const left = parts.flatMap((all): Part[] => {
    if (below(3) === 0) goes = !goes;
    const what = below(12);
    return goes ? [] : what === 0 ? [{ ...all, words: edit(all.words) }] : what === 1 ? [all, { ...part(), words: [word('n')] }] : [all];
  });
  return [write(head, parts), write(below(3) === 0 ? edit(head) : head, left)];
}

export function randomMarkdown(seed: number) {
  const { below, one, some } = chance(seed);

  const word = (): string => {
    const [said, look] = [one(WORDS), below(24)];
    return look === 0 ? `**${said} ${one(WORDS)}**` : look === 1 ? `*${said}*` : look === 2 ? `\`${said}\``
      : look === 3 ? `[${said} ${one(WORDS)}](https://a.example/${below(3)})`
      : look === 4 ? DOT : look === 5 ? `**[${DOT}${said}](https://a.example/${below(3)}) ${one(WORDS)}**` : said;
  };
  const words = (count = 2 + below(9)) => `${some(count, word).join(' ')}${one(['', '.', '.', '!'])}`;
  const code = () => ['```' + one(['', 'ts', 'mermaid']), ...some(1 + below(4), () => some(1 + below(3), () => one(WORDS)).join(' ')), '```'];
  const table = (columns = 1 + below(3)) => {
    const row = () => `| ${some(columns, () => (below(6) === 0 ? '' : words(1 + below(3)))).join(' | ')} |`;
    return [row(), `|${' - |'.repeat(columns)}`, ...some(below(4), row)];
  };
  const indented = (lines: readonly string[]) => lines.map((line) => (line === '' ? '' : `  ${line}`));
  const list = (depth: number): string[] => {
    const [tasks, loose] = [below(4) === 0, below(4) === 0];
    return some(1 + below(4), () => {
      const inside = depth > 2 ? [] : one<() => string[]>([
        () => [], () => [], () => [], () => list(depth + 1), () => code(), () => [...code(), words()], () => ['> ' + words()], () => ['', words()],
        () => [words(), ...code(), words(), ...code(), words()],
      ])();
      // A line that ends with it is broken there when there is text below.
      return [`- ${tasks ? one(['[ ] ', '[x] ']) : ''}${words()}${below(4) === 0 ? '\\' : ''}`, ...indented(inside), ...(loose ? [''] : [])];
    }).flat();
  };
  const block = (depth = 0): string[] => one<() => string[]>([
    () => [words()], () => [words(12 + below(20))], () => [words(), words()], () => [`${'#'.repeat(1 + below(3))} ${words(3)}`],
    () => list(depth), () => list(depth), () => list(depth), () => code(), () => table(),
    () => (depth > 1 ? [words()] : block(depth + 1).map((line) => `> ${line}`)), () => ['---'],
  ])();

  type Document = readonly (readonly string[])[];
  /** The document with some of its words, lines and blocks changed. */
  const edit = (document: Document): Document => {
    const now = document.map((lines) => [...lines]);
    for (let left = 1 + below(5); left > 0; left -= 1) {
      const [at, what] = [below(now.length + 1), below(10)];
      const lines = now[at];
      if (what === 0 || lines === undefined || lines.length === 0) now.splice(at, 0, block());
      else if (what === 1) now.splice(at, 1);
      else if (what === 2) now.splice(below(now.length), 0, ...now.splice(at, 1));
      else if (what === 3) now.splice(at, 0, [...lines]);
      else {
        const nth = below(lines.length);
        const line = lines[nth]!;
        const list = /^[\s>]*- /.test(line);
        if (what === 4 && list) lines.splice(nth, 1);
        else if (what === 5 && list) lines.splice(nth, 0, line.replace(/(- (?:\[.\] )?).*$/, `$1${words()}`));
        else if (what === 6) lines[nth] = line.replace(/\[([ x])\]/, (_, tick: string) => (tick === 'x' ? '[ ]' : '[x]'));
        else {
          // One of its last words more often than the others.
          const said = line.split(' ');
          const from = below(3) === 0 ? said.length - 1 : below(said.length);
          if (/^[a-z]+[.!]?$/.test(said[from]!)) said.splice(from, 1, ...some(below(3), () => one(WORDS)));
          lines[nth] = said.join(' ');
        }
      }
    }
    return now;
  };
  return { below, document: (): Document => some(2 + below(6), () => block()), edit, textOf: (document: Document) => document.map((lines) => lines.join('\n')).join('\n\n') };
}
