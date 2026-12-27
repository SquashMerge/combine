import { matchBlocks, successor } from '../model/blockDiff';
import type { DrawnNote } from '../model/passage';
import type { BlockLines } from '../model/render';
import { isBeside } from './figure';

/** The most matches found at once. */
export const MATCH_LIMIT = 1_000;

/** A piece of one text node, and where it is in the drawn text. */
interface Segment {
  node: Text;
  from: number;
  to: number;
  /** One character of the text for each of the node's, but in a piece that was composed. */
  start: number;
  length: number;
}

/**
 * The text a Markdown drawing shows, folded for matching. A line break stands between two blocks
 * and at each break drawn inside one. Every other white space is a space, and a run of it is one
 * outside code blocks, as it is drawn, so a search text, which holds no line break, never matches
 * across blocks. A letter with its accents is one character however it was written. A Mermaid block is
 * its source, whether that is drawn or not. What the text said before is no part of it.
 */
export interface DrawnText {
  text: string;
  /** The same text, offset for offset, with its letter case. */
  plain: string;
  /** In order, and where each starts. */
  segments: readonly Segment[];
  starts: readonly number[];
  /** Where each block's text starts and ends, the blocks inside it included. In document order, and then the root. */
  blocks: ReadonlyMap<Node, readonly [start: number, end: number]>;
}

/** Everything the sanitizer lets through for Markdown that starts a line of its own. */
const BLOCKS = new Set([
  'BLOCKQUOTE', 'DIV', 'H1', 'H2', 'H3', 'H4', 'H5', 'H6', 'HR', 'LI', 'OL', 'P', 'PRE',
  'TABLE', 'TBODY', 'TD', 'TH', 'THEAD', 'TR', 'UL',
]);
export const isBlock = (node: Node | null): boolean => node !== null && BLOCKS.has(node.nodeName) && !isBeside(node);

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
export const foldQuery = (typed: string): string => fold(spaces(typed.normalize('NFC')));

/** White space the browser draws less of than was written: a run, or any after a space or a line's start. */
const COLLAPSED = /[ \t\n\r\f]{2,}/g;
const COLLAPSED_AFTER_SPACE = /^[ \t\n\r\f]+|[ \t\n\r\f]{2,}/g;

export function drawnText(root: Element): DrawnText {
  const segments: Segment[] = [];
  const starts: number[] = [];
  const blocks = new Map<Node, readonly [number, number]>();
  const parts: string[] = [];
  let length = 0;
  let broken = true;
  /** White space here isn't drawn: a line starts, or there is a space already. */
  let spaced = true;
  let pre = false;
  const breakLine = (): void => {
    spaced = true;
    if (broken) return;
    parts.push('\n');
    length += 1;
    broken = true;
  };
  const add = (node: Text, from: number, to: number, text: string): void => {
    segments.push({ node, from, to, start: length, length: text.length });
    starts.push(length);
    parts.push(pre ? text.replace(/[^\S\n]/g, ' ') : spaces(text));
    length += text.length;
    broken = false;
  };
  const addPiece = (node: Text, from: number, to: number): void => {
    if (from >= to) return;
    const raw = node.data.slice(from, to);
    if (raw.normalize('NFC') === raw) {
      add(node, from, to, raw);
      return;
    }
    let plain = from;
    for (const { segment, index } of new Intl.Segmenter().segment(raw)) {
      const composed = segment.normalize('NFC');
      if (composed === segment) continue;
      const at = from + index;
      if (plain < at) add(node, plain, at, node.data.slice(plain, at));
      plain = at + segment.length;
      add(node, at, plain, composed);
    }
    if (plain < to) add(node, plain, to, node.data.slice(plain, to));
  };
  const addText = (node: Text): void => {
    const { data } = node;
    if (data === '') return;
    let from = 0;
    if (!pre) {
      for (const run of data.matchAll(spaced ? COLLAPSED_AFTER_SPACE : COLLAPSED)) {
        // The first of a run is the one drawn.
        addPiece(node, from, run.index + (run.index === 0 && spaced ? 0 : 1));
        from = run.index + run[0].length;
      }
      spaced = /[ \t\n\r\f]$/.test(data);
    }
    addPiece(node, from, data.length);
  };
  const visit = (parent: Node): void => {
    for (let node = parent.firstChild; node !== null; node = node.nextSibling) {
      if (isBeside(node)) continue;
      if (node.nodeType === Node.TEXT_NODE) addText(node as Text);
      else if (node.nodeName === 'BR') breakLine();
      else if (isBlock(node)) {
        breakLine();
        // Markdown puts no block inside a code block.
        pre = node.nodeName === 'PRE';
        const start = length;
        // Its place in the order is before the blocks inside it.
        blocks.set(node, [start, start]);
        visit(node);
        blocks.set(node, [start, length]);
        pre = false;
        breakLine();
      } else visit(node);
    }
  };
  visit(root);
  blocks.set(root, [0, length]);
  const plain = parts.join('');
  return { text: fold(plain), plain, segments, starts, blocks };
}

/**
 * A Markdown drawing as passages are looked for in it. `root` is the element `drawn` was read of, and
 * `lines` are its renderer's. `null` where the two don't fit, so that no wrong line is ever named.
 */
export function noteOf(
  drawn: DrawnText, root: Element, lines: readonly BlockLines[], file: string | null,
): Omit<DrawnNote, 'diagrams'> | null {
  const blocks = [...drawn.blocks].filter(([node]) => node !== root);
  if (blocks.length !== lines.length) return null;
  return {
    type: 'passage',
    file,
    // The breaks after the last block aren't drawn.
    text: drawn.plain.replace(/\n+$/, ''),
    blocks: blocks.map(([node, [start, end]], at) => {
      const [first, last] = lines[at]!;
      return { start, end, first, last, code: node.nodeName === 'PRE', cell: /^T[DH]$/.test(node.nodeName) };
    }),
  };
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
  const first = drawn.segments[countUpTo(drawn.starts, start) - 1] as Segment;
  const last = drawn.segments[countUpTo(drawn.starts, end - 1) - 1] as Segment;
  const range = document.createRange();
  range.setStart(first.node, Math.min(first.from + start - first.start, first.to));
  const into = end - last.start;
  range.setEnd(last.node, into >= last.length ? last.to : Math.min(last.from + into, last.to));
  return range;
}

/** Where a point of the document is in the drawing's text: between two pieces of it, at the next one. */
export function offsetOf(drawn: DrawnText, node: Node, offset: number): number {
  const point = document.createRange();
  point.setStart(node, offset);
  let low = 0;
  let high = drawn.segments.length;
  while (low < high) {
    const middle = (low + high) >> 1;
    const { node: text, to } = drawn.segments[middle] as Segment;
    // Whether the piece ends at or before the point.
    if (point.comparePoint(text, to) <= 0) low = middle + 1;
    else high = middle;
  }
  const segment = drawn.segments[low];
  if (segment === undefined) return drawn.plain.length;
  if (segment.node !== node || offset <= segment.from) return segment.start;
  return Math.min(segment.start + offset - segment.from, segment.start + segment.length);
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
  // One that starts before `around` and runs past it is the last before it.
  let previous = back(next >= 0 ? Math.min(around - 1, next - size) : around - 1);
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
 * Where a match at `at`, `size` long, of one drawing's text is in the next one's: the same place in a
 * line that is still there, or was edited only after the match or before it; else the start of the line
 * that now stands for its own; or null in another document.
 */
export function carryOffset(before: string, after: string, at: number, size: number): number | null {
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
  if (found.kind === 'edited') {
    const was = old[line] as string;
    const now = lines[found.index] as string;
    if (now.startsWith(was.slice(0, column + size))) return start + column;
    if (now.endsWith(was.slice(column))) return start + now.length - (was.length - column);
  }
  return found.kind === 'previous' ? start + (lines[found.index] as string).length : start;
}
