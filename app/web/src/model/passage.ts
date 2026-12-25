/**
 * Comments on a passage of a Markdown panel, or on a part of a diagram: what a selection is on, and
 * where that is in the drawing now. Every match is exact, and what fits two places is in neither.
 */
import { startOf } from './commentPrompt';
import type { PartAnchor, PassageAnchor } from './panelThreads';

/** The limits the daemon holds a passage to. */
const TEXT_MAX_BYTES = 2_000;
const TEXT_MAX_LINES = 40;
const NEIGHBOUR_CHARACTERS = 60;

/** The shortest neighbour that can tell a place without the other one. */
const TELLING_CHARACTERS = 20;
/** The farthest apart the neighbours of a rewritten passage are. */
const CHANGED_MAX_CHARACTERS = 4_000;
/** The farthest a passage kept only by its start is looked for its end. */
const CUT_MAX_CHARACTERS = 20_000;

/** A block of a note, by its offsets in the text and its source lines. Those of code are the code's. */
export interface NoteBlock {
  start: number;
  end: number;
  first: number;
  last: number;
  code: boolean;
}

/** A Markdown document as it is drawn: a line break between two blocks, and any other run of white space one space. */
export interface DrawnNote {
  type: 'passage';
  /** The project file it shows; `null` for the panel's own text. */
  file: string | null;
  text: string;
  /** In document order, each before the blocks inside it. */
  blocks: readonly NoteBlock[];
}

/** A diagram as it is drawn, with its nodes and groups. */
export interface DrawnDiagram {
  type: 'part';
  parts: readonly Pick<PartAnchor, 'kind' | 'id' | 'text'>[];
}

/** Where a passage is: its offsets in the text, and its source lines. */
export interface PassageRange {
  start: number;
  end: number;
  first: number;
  last: number;
}

export type PassagePlace =
  /** `changed`: these words stand now where it was, or none do. */
  | ({ at: 'found' | 'changed' } & PassageRange)
  | { at: 'lost' | 'other' };

export type PartPlace = { at: 'found'; index: number; text: string } | { at: 'lost' | 'other' };

const isSpace = (text: string, at: number): boolean => /\s/.test(text.charAt(at));

/** From `start` up to `end` without the white space at both ends. */
function trimmed(text: string, start: number, end: number): [start: number, end: number] {
  let [from, to] = [start, end];
  while (from < to && isSpace(text, from)) from += 1;
  while (to > from && isSpace(text, to - 1)) to -= 1;
  return [from, to];
}

/** The innermost block around the character at `at`, or the last one before it. */
function blockAt({ blocks }: DrawnNote, at: number): NoteBlock | undefined {
  let low = 0;
  let high = blocks.length;
  while (low < high) {
    const middle = (low + high) >> 1;
    if (blocks[middle]!.start <= at) low = middle + 1;
    else high = middle;
  }
  for (let i = low - 1; i >= 0; i -= 1) if (at < blocks[i]!.end) return blocks[i];
  return blocks[low - 1] ?? blocks[0];
}

/** The source lines of the character at `at`: in code its own, elsewhere its block's. */
function linesAt(note: DrawnNote, at: number): readonly [first: number, last: number] {
  const block = blockAt(note, at);
  if (block === undefined) return [1, 1];
  if (!block.code) return [block.first, block.last];
  const above = note.text.slice(block.start, at).split('\n').length - 1;
  const line = Math.min(block.first + above, block.last);
  return [line, line];
}

function rangeAt(note: DrawnNote, start: number, end: number): PassageRange {
  const [first] = linesAt(note, start);
  return { start, end, first, last: Math.max(first, linesAt(note, Math.max(start, end - 1))[1]) };
}

/** Where `needle` stands in the text, overlapping places too. */
function* places(text: string, needle: string): Generator<number> {
  for (let at = text.indexOf(needle); at >= 0; at = text.indexOf(needle, at + 1)) yield at;
}

/** The only one there is, or `undefined`. It looks no further than a second. */
function single<T>(found: Iterable<T>): T | undefined {
  let only: T | undefined;
  let any = false;
  for (const one of found) {
    if (any) return undefined;
    only = one;
    any = true;
  }
  return only;
}

const once = (text: string, needle: string): boolean => single(places(text, needle)) !== undefined;

/** The anchor of the text from `from` up to `to`; `null` when that is only white space. */
export function passageAt(note: DrawnNote, from: number, to: number): PassageAnchor | null {
  const { text, file } = note;
  const [start, end] = trimmed(text, Math.max(0, from), Math.min(text.length, to));
  if (start === end) return null;
  const all = text.slice(start, end);
  const kept = startOf(all.split('\n', TEXT_MAX_LINES).join('\n'), TEXT_MAX_BYTES);
  const { first, last } = rangeAt(note, start, end);
  // No character is more than two units long.
  const before = [...text.slice(Math.max(0, start - 2 * NEIGHBOUR_CHARACTERS), start)].slice(-NEIGHBOUR_CHARACTERS);
  const after = [...text.slice(end, end + 2 * NEIGHBOUR_CHARACTERS)].slice(0, NEIGHBOUR_CHARACTERS);
  return {
    type: 'passage', file, start: first, end: last, text: kept, cut: kept.length < all.length,
    before: before.join(''), after: after.join(''), lost: false,
    only: {
      text: once(text, kept),
      before: once(text, before.join('') + kept),
      // What follows one kept only by its start doesn't touch it.
      after: once(text, kept.length < all.length ? kept : kept + after.join('')),
    },
  };
}

const tells = (neighbour: string): boolean => [...neighbour].length >= TELLING_CHARACTERS;

/** Where the passage's words stand, by what is around them. */
function wordsAt({ text, before, after, cut, only }: PassageAnchor, note: DrawnNote): number | undefined {
  const all = note.text;
  // An empty neighbour is an end of the document. A passage kept only by its start has its end elsewhere.
  const follows = (at: number) => (before === '' ? at === 0 : at >= before.length && all.startsWith(before, at - before.length));
  const precedes = (at: number) => (after === '' ? at + text.length === all.length : all.startsWith(after, at + text.length));
  const both: number[] = [];
  const one: number[] = [];
  // Where the same words stood twice and one was rewritten, a neighbour the two share, or the other
  // neighbour left without them, says that these are the other's.
  const by = (neighbour: string, other: string) => tells(neighbour)
    && single(places(all, neighbour)) !== undefined && !(tells(other) && all.includes(other));
  const [byBefore, byAfter] = [by(before, after), !cut && by(after, before)];
  for (const at of places(all, text)) {
    const [left, right] = [follows(at), !cut && precedes(at)];
    if (left && (cut || right)) both.push(at);
    if ((left && byBefore) || (right && byAfter)) one.push(at);
  }
  return single(both) ?? single(one) ?? (only.text ? single(places(all, text)) : undefined);
}

/** Where a passage kept only by its start ends: at what stood after it, else as many lines on as it had. */
function cutRange({ start, end, text, after }: PassageAnchor, note: DrawnNote, at: number): PassageRange {
  const from = at + text.length;
  // A short one was all there was up to the document's end.
  const next = tells(after) ? note.text.indexOf(after, from)
    : note.text.endsWith(after) ? note.text.length - after.length : -1;
  if (next >= from && next - from <= CUT_MAX_CHARACTERS) return rangeAt(note, at, next);
  const range = rangeAt(note, at, from);
  const bottom = note.blocks.at(-1)?.last ?? range.last;
  return { ...range, last: Math.max(range.last, Math.min(range.first + end - start, bottom)) };
}

/** What stands between the neighbours of a passage that isn't there any more. */
function between({ before, after }: PassageAnchor, note: DrawnNote): PassageRange | undefined {
  if (!tells(before) || !tells(after)) return undefined;
  const { text } = note;
  // With the passage gone, one break or space is left of the two that were around it.
  const joined = before.at(-1) === after[0] && isSpace(after, 0) ? 1 : 0;
  function* gaps(): Generator<[start: number, end: number]> {
    for (const at of places(text, before)) {
      const start = at + before.length;
      for (let end = text.indexOf(after, start - joined); end >= 0 && end - start <= CHANGED_MAX_CHARACTERS;
        end = text.indexOf(after, end + 1)) yield [start, Math.max(start, end)];
    }
  }
  const gap = single(gaps());
  if (gap === undefined) return undefined;
  const [start, end] = trimmed(text, ...gap);
  return start === end ? rangeAt(note, gap[0], gap[0]) : rangeAt(note, start, end);
}

/** Where a passage is in what the panel draws now. */
export function placePassage(anchor: PassageAnchor, drawn: DrawnNote | DrawnDiagram): PassagePlace {
  if (drawn.type !== 'passage' || drawn.file !== anchor.file) return { at: 'other' };
  const at = wordsAt(anchor, drawn);
  if (at !== undefined) {
    return { at: 'found', ...(anchor.cut ? cutRange(anchor, drawn, at) : rangeAt(drawn, at, at + anchor.text.length)) };
  }
  const gap = anchor.cut ? undefined : between(anchor, drawn);
  return gap === undefined ? { at: 'lost' } : { at: 'changed', ...gap };
}

/** Where a part is, whatever its label says now. A part drawn twice is at the first. */
export function placePart(anchor: PartAnchor, drawn: DrawnNote | DrawnDiagram): PartPlace {
  if (drawn.type !== 'part') return { at: 'other' };
  const index = drawn.parts.findIndex(({ kind, id }) => kind === anchor.kind && id === anchor.id);
  return index === -1 ? { at: 'lost' } : { at: 'found', index, text: drawn.parts[index]!.text };
}
