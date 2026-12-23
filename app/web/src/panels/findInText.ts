import { matchBlocks, successor } from '../model/blockDiff';

/** The most matches found at once. */
export const MATCH_LIMIT = 1_000;

/**
 * The text a Markdown drawing shows, folded for matching. A line break stands between two blocks
 * and at each break drawn inside one. Every other white space is a space, as it is drawn, so a
 * search text, which holds no line break, never matches across blocks.
 */
export interface DrawnText {
  text: string;
  /** The text nodes in it, in order, and where each starts. */
  nodes: readonly Text[];
  starts: readonly number[];
}

/** Everything the sanitizer lets through for Markdown that starts a line of its own. */
const BLOCKS = new Set([
  'BLOCKQUOTE', 'DIV', 'H1', 'H2', 'H3', 'H4', 'H5', 'H6', 'HR', 'LI', 'OL', 'P', 'PRE',
  'TABLE', 'TBODY', 'TD', 'TH', 'THEAD', 'TR', 'UL',
]);
const isBlock = (node: Node | null): boolean => node !== null && BLOCKS.has(node.nodeName);

/** Lower case with every offset kept: a character whose lower case has another length stays as it is. */
export function fold(text: string): string {
  let lower = text.toLowerCase();
  if (lower.length !== text.length) {
    lower = '';
    for (const char of text) {
      const one = char.toLowerCase();
      lower += one.length === char.length ? one : char;
    }
  }
  // A sigma that ends a word has a form of its own, and a search text may stop at any letter.
  return lower.replaceAll('ς', 'σ');
}

const spaces = (text: string): string => text.replace(/\s/g, ' ');

/** A typed search text, as it is looked for. */
export const foldQuery = (typed: string): string => fold(spaces(typed));

export function drawnText(root: Element): DrawnText {
  const nodes: Text[] = [];
  const starts: number[] = [];
  const parts: string[] = [];
  let length = 0;
  let broken = true;
  const breakLine = (): void => {
    if (broken) return;
    parts.push('\n');
    length += 1;
    broken = true;
  };
  const visit = (parent: Node, pre: boolean): void => {
    for (let node = parent.firstChild; node !== null; node = node.nextSibling) {
      if (node.nodeType === Node.TEXT_NODE) {
        const { data } = node as Text;
        if (data === '') continue;
        // White space between blocks, or at the edge of one, isn't drawn.
        if (!pre && isBlock(parent) && data.trim() === ''
          && (node.previousSibling === null || node.nextSibling === null
            || isBlock(node.previousSibling) || isBlock(node.nextSibling))) continue;
        nodes.push(node as Text);
        starts.push(length);
        parts.push(pre ? data.replace(/[^\S\n]/g, ' ') : spaces(data));
        length += data.length;
        broken = false;
      } else if (node.nodeName === 'BR') breakLine();
      else if (isBlock(node)) {
        breakLine();
        visit(node, pre || node.nodeName === 'PRE');
        breakLine();
      } else visit(node, pre);
    }
  };
  visit(root, false);
  return { text: fold(parts.join('')), nodes, starts };
}

/** How many of `sorted` are at or below `value`. */
function countUpTo(sorted: readonly number[], value: number): number {
  let low = 0;
  let high = sorted.length;
  while (low < high) {
    const middle = (low + high) >> 1;
    if ((sorted[middle] as number) <= value) low = middle + 1;
    else high = middle;
  }
  return low;
}

/** The part of the drawing from `start` up to `end`, which must hold text. */
export function rangeOf(drawn: DrawnText, start: number, end: number): Range {
  const first = countUpTo(drawn.starts, start) - 1;
  const last = countUpTo(drawn.starts, end - 1) - 1;
  const range = document.createRange();
  range.setStart(drawn.nodes[first] as Text, start - (drawn.starts[first] as number));
  range.setEnd(drawn.nodes[last] as Text, end - (drawn.starts[last] as number));
  return range;
}

export interface Matches {
  /** Where each match starts, in order. */
  starts: readonly number[];
  /** There are more than `MATCH_LIMIT`, and `starts` holds the ones around the place asked for. */
  more: boolean;
}

export const NO_MATCHES: Matches = { starts: [], more: false };

/** The matches of a folded search text. Of more than `MATCH_LIMIT`, half are from `around` on where it can be. */
export function findMatches(text: string, query: string, around: number): Matches {
  if (query === '') return NO_MATCHES;
  const size = query.length;
  const starts: number[] = [];
  for (let at = text.indexOf(query); at >= 0; at = text.indexOf(query, at + size)) {
    if (starts.length === MATCH_LIMIT) return { starts: window(text, query, around), more: true };
    starts.push(at);
  }
  return { starts, more: false };
}

function window(text: string, query: string, around: number): number[] {
  const size = query.length;
  const before: number[] = [];
  const after: number[] = [];
  let next = text.indexOf(query, around);
  // A negative position would be read as 0, and find the match there again.
  const back = (from: number): number => (from < 0 ? -1 : text.lastIndexOf(query, from));
  let previous = back(around - size);
  while (before.length + after.length < MATCH_LIMIT && (next >= 0 || previous >= 0)) {
    if (next >= 0 && (after.length <= before.length || previous < 0)) {
      after.push(next);
      next = text.indexOf(query, next + size);
    } else {
      before.push(previous);
      previous = back(previous - size);
    }
  }
  return [...before.reverse(), ...after];
}

/** The first match at or after `from`, or the first of all when none is left. */
export function matchFrom(starts: readonly number[], from: number): number {
  const at = countUpTo(starts, from - 1);
  return at < starts.length ? at : 0;
}

/**
 * Where offset `at` of one drawing's text is in the next one's: the same place in a line that is
 * still there, the start of the line that now stands for one that went, or null in another document.
 */
export function carryOffset(before: string, after: string, at: number): number | null {
  if (before === after) return at;
  const old = before.split('\n');
  const lines = after.split('\n');
  let line = 0;
  let column = at;
  while (column > (old[line] as string).length) {
    column -= (old[line] as string).length + 1;
    line += 1;
  }
  const found = successor(matchBlocks(old, lines), old.length, line, old[line] as string, (i) => lines[i] as string);
  if (found === null) return null;
  let start = 0;
  for (let i = 0; i < found.index; i += 1) start += (lines[i] as string).length + 1;
  if (found.kind === 'same') return start + column;
  return found.kind === 'previous' ? start + (lines[found.index] as string).length : start;
}
