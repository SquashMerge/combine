/**
 * Compares two drawings of a document as lists of blocks, each named by its own content. Pure, so
 * what is kept, what is marked as changed and where the reader is left can be tested without a page.
 */

/** Shared start and end, over the longer length: right for a change in one place, or within a word. */
function sharedEnds(a: string, b: string): number {
  const shorter = Math.min(a.length, b.length);
  let start = 0;
  while (start < shorter && a[start] === b[start]) start += 1;
  let end = 0;
  while (end < shorter - start && a[a.length - 1 - end] === b[b.length - 1 - end]) end += 1;
  return (start + end) / Math.max(a.length, b.length, 1);
}

const wordsOf = (text: string): string[] => text.toLowerCase().match(/[\p{L}\p{N}]+/gu) ?? [];

function countWords(words: readonly string[]): Map<string, number> {
  const counts = new Map<string, number>();
  for (const word of words) counts.set(word, (counts.get(word) ?? 0) + 1);
  return counts;
}

/** A text with its words counted, once for however many others it is compared with. */
export interface Counted {
  text: string;
  words: number;
  counts: ReadonlyMap<string, number>;
}

export function counted(text: string): Counted {
  const words = wordsOf(text);
  return { text, words: words.length, counts: countWords(words) };
}

/** How many words two texts have in common. */
export function sharedWords(a: Counted, b: Counted): number {
  const [few, many] = a.counts.size <= b.counts.size ? [a, b] : [b, a];
  let shared = 0;
  for (const [word, count] of few.counts) shared += Math.min(count, many.counts.get(word) ?? 0);
  return shared;
}

/**
 * How alike two texts are: 1 for equal ones, 0 for unrelated ones. It takes the shared ends, or the
 * words in common over all the words of both, which are right for a few words changed here and there.
 */
export function likeness(a: Counted, b: Counted): number {
  return Math.max(sharedEnds(a.text, b.text), (2 * sharedWords(a, b)) / Math.max(a.words + b.words, 1));
}

/** Two texts are one edited when more than this much of them is the same. */
export const EDITED = 0.5;
/** Shorter texts can be alike by chance, so with nothing around them left only an equal one will do. */
const TELLING = 20;

/** Where each key of `keys` within `[from, to)` is, or -1 for one that is there more than once. */
function places(keys: readonly string[], from: number, to: number): Map<string, number> {
  const found = new Map<string, number>();
  for (let i = from; i < to; i += 1) {
    const key = keys[i] as string;
    found.set(key, found.has(key) ? -1 : i);
  }
  return found;
}

/** The longest run of pairs, already in order of `after`, whose `before` rises too. */
function rising(pairs: readonly [before: number, after: number][]): [before: number, after: number][] {
  const tails: number[] = [];
  const previous: number[] = [];
  pairs.forEach(([before], i) => {
    let low = 0;
    let high = tails.length;
    while (low < high) {
      const middle = (low + high) >> 1;
      if ((pairs[tails[middle] as number] as [number, number])[0] < before) low = middle + 1;
      else high = middle;
    }
    previous[i] = low === 0 ? -1 : (tails[low - 1] as number);
    tails[low] = i;
  });
  const chain: [number, number][] = [];
  for (let i = tails.at(-1) ?? -1; i >= 0; i = previous[i] as number) chain.push(pairs[i] as [number, number]);
  return chain.reverse();
}

/**
 * For each block of `after`, the block of `before` it is, or -1 for a new or changed one. The pairs
 * keep their order, so a block that moved past the others counts as new. A patience diff: blocks
 * that are there once on both sides anchor it, and repeated ones pair up next to those, so it takes
 * no more than n log n however different the two are.
 */
export function matchBlocks(before: readonly string[], after: readonly string[]): number[] {
  const matches = new Array<number>(after.length).fill(-1);

  /** Pairs equal blocks inwards from both ends of a gap, and returns what is left of it. */
  const trim = (b0: number, b1: number, a0: number, a1: number): [number, number, number, number] => {
    while (b0 < b1 && a0 < a1 && before[b0] === after[a0]) matches[a0++] = b0++;
    while (b0 < b1 && a0 < a1 && before[b1 - 1] === after[a1 - 1]) matches[--a1] = --b1;
    return [b0, b1, a0, a1];
  };

  const [b0, b1, a0, a1] = trim(0, before.length, 0, after.length);
  const old = places(before, b0, b1);
  const pairs: [number, number][] = [];
  for (const [key, at] of places(after, a0, a1)) {
    const was = old.get(key) ?? -1;
    if (at >= 0 && was >= 0) pairs.push([was, at]);
  }
  pairs.sort((a, b) => a[1] - b[1]);
  let from: [number, number] = [b0, a0];
  for (const [was, at] of rising(pairs)) {
    matches[at] = was;
    trim(from[0], was, from[1], at);
    from = [was + 1, at + 1];
  }
  trim(from[0], b1, from[1], a1);
  return matches;
}

/** The block that stands for an earlier one: itself, its edited version, or a neighbour left when it went. */
export interface Successor {
  index: number;
  kind: 'same' | 'edited' | 'next' | 'previous';
}

/**
 * Where a reader of block `at`, of `count` before, is among the blocks after, given their
 * `matches`. A block that is gone is looked for among the new ones between its nearest surviving
 * neighbours: the one whose text is most like its own `text`, else the one in its place when as many
 * came as went. Failing that, the next survivor, then the previous one. With no survivor at all only
 * the same text, or one of some length that is much the same, will do, else null: it is another document.
 */
export function successor(
  matches: readonly number[],
  count: number,
  at: number,
  text: string,
  textAfter: (index: number) => string,
): Successor | null {
  let previous = { was: -1, now: -1 };
  let next = { was: count, now: matches.length };
  for (let now = 0; now < matches.length; now += 1) {
    const was = matches[now] as number;
    if (was < 0) continue;
    if (was === at) return { index: now, kind: 'same' };
    if (was < at) previous = { was, now };
    else {
      next = { was, now };
      break;
    }
  }
  const survivors = previous.now >= 0 || next.now < matches.length;
  const inPlace = previous.now + (at - previous.was);
  const own = counted(text);
  let best = { index: -1, score: 0 };
  for (let now = previous.now + 1; now < next.now; now += 1) {
    const other = textAfter(now);
    if (!survivors && text !== other && Math.min(text.length, other.length) < TELLING) continue;
    const score = likeness(own, counted(other));
    if (score > best.score || (score === best.score && now === inPlace)) best = { index: now, score };
  }
  if (best.score > EDITED) return { index: best.index, kind: 'edited' };
  if (survivors && next.now - previous.now === next.was - previous.was) return { index: inPlace, kind: 'edited' };
  if (next.now < matches.length) return { index: next.now, kind: 'next' };
  if (previous.now >= 0) return { index: previous.now, kind: 'previous' };
  return null;
}
