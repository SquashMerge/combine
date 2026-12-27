/**
 * Comments on a passage of a Markdown panel, or on a part of a diagram: what a selection is on, and
 * where that is in the drawing now. Every match is exact, and what fits two places is in neither.
 */
import { startOf } from './commentPrompt';
import type { NoteBlockAnchor, PartAnchor, PassageAnchor } from './panelThreads';

/** The limits the daemon holds a passage to. */
export const TEXT_MAX_BYTES = 2_000;
const TEXT_MAX_LINES = 40;
const NEIGHBOUR_CHARACTERS = 60;

/** The shortest text that can tell a place on its own: one neighbour, or a block that was moved. */
const TELLING_CHARACTERS = 20;
/** The farthest apart the neighbours of a rewritten passage are. */
const CHANGED_MAX_CHARACTERS = 4_000;

/** A block of a note, by its offsets in the text and its source lines. Those of code are the code's. */
export interface NoteBlock {
  start: number;
  end: number;
  first: number;
  last: number;
  code: boolean;
  /** A cell of a table. */
  cell: boolean;
}

/** A Markdown document as it is drawn: a line break between two blocks, and any other run of white space one space. */
export interface DrawnNote {
  type: 'passage';
  /** The project file it shows; `null` for the panel's own text. */
  file: string | null;
  text: string;
  /** In document order, each before the blocks inside it. */
  blocks: readonly NoteBlock[];
  /** Its Mermaid blocks, in the same order. */
  diagrams: readonly NoteDiagram[];
}

/** A Mermaid block of a document. */
export interface NoteDiagram extends Pick<NoteBlockAnchor, 'start' | 'end' | 'hash' | 'before' | 'after'> {
  /** What is drawn of it; `null` when it isn't. */
  parts: DrawnDiagram['parts'] | null;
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
  | { at: 'lost' }
  | { at: 'other' };

export type PartPlace =
  /** `diagram`: which one of a document. `text` is `null` for a part of a block that isn't drawn now, but is the one it was. */
  | { at: 'found'; index: number; text: string | null; diagram?: number }
  /** The block is another than it was, and isn't drawn. Without a `diagram` it isn't known which one it is. */
  | { at: 'undrawn'; diagram?: number }
  | { at: 'lost' | 'other' };

/** White space as the daemon has it, which refuses a blank passage. `trim()` differs in U+0085 and U+FEFF. */
const isSpace = (text: string, at: number): boolean => /\p{White_Space}/u.test(text.charAt(at));

/** `at`, or `by` further when that is inside a character of two units. */
const whole = (text: string, at: number, by: -1 | 1): number =>
  (/[\uD800-\uDBFF][\uDC00-\uDFFF]/.test(text.slice(Math.max(0, at - 1), at + 1)) ? at + by : at);

/** From `start` up to `end` without the white space at both ends. */
export function trimmed(text: string, start: number, end: number): [start: number, end: number] {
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

/** The text before `start` and after `end`, as much of it as a comment keeps. */
export function neighboursOf(text: string, start: number, end: number): { before: string; after: string } {
  // No character is more than two units long.
  const before = [...text.slice(Math.max(0, start - 2 * NEIGHBOUR_CHARACTERS), start)].slice(-NEIGHBOUR_CHARACTERS);
  const after = [...text.slice(end, end + 2 * NEIGHBOUR_CHARACTERS)].slice(0, NEIGHBOUR_CHARACTERS);
  return { before: before.join(''), after: after.join('') };
}

/** The anchor of the text from `from` up to `to`, in whole characters; `null` when that is only white space. */
export function passageAt(note: DrawnNote, from: number, to: number): PassageAnchor | null {
  const { text, file } = note;
  const [start, end] = trimmed(text, whole(text, Math.max(0, from), -1), whole(text, Math.min(text.length, to), 1));
  if (start === end) return null;
  const all = text.slice(start, end);
  const kept = startOf(all.split('\n', TEXT_MAX_LINES).join('\n'), TEXT_MAX_BYTES);
  const { first, last } = rangeAt(note, start, end);
  const words = { text: kept, cut: kept.length < all.length, ...neighboursOf(text, start, end) };
  return {
    type: 'passage', file, start: first, end: last, ...words, lost: false,
    only: {
      text: once(text, kept),
      before: once(text, words.before + kept),
      // What follows one kept only by its start doesn't touch it.
      after: once(text, words.cut ? kept : kept + words.after),
      both: single(between(words, text)) !== undefined,
      gap: (words.cut || neighbour(text, words.before) !== undefined) && neighbour(text, words.after) !== undefined,
    },
    ...(isWhole(note, start, end) ? { whole: true } : {}),
  };
}

const tells = (text: string): boolean => [...text].length >= TELLING_CHARACTERS;

/** The only place of a neighbour that tells one. */
const neighbour = (text: string, words: string): number | undefined => (tells(words) ? single(places(text, words)) : undefined);

/** The places where the passage has both its neighbours. An empty one is an end of the document. */
function* between(
  { text, before, after, cut }: Pick<PassageAnchor, 'text' | 'before' | 'after' | 'cut'>, all: string,
): Generator<number> {
  const whole = before + text + (cut ? '' : after);
  const [first, last] = [before === '', !cut && after === ''];
  if (first ? !all.startsWith(whole) : last && !all.endsWith(whole)) return;
  if (first && last && all !== whole) return;
  if (first) yield 0;
  else if (last) yield all.length - text.length;
  else for (const at of places(all, whole)) yield at + before.length;
}

/** Whether no word goes on over `at`. An apostrophe between letters is in one. */
const parted = (text: string, at: number): boolean =>
  !(/[\p{L}\p{M}\p{N}_]['’]?$/u.test(text.slice(Math.max(0, at - 3), at)) && /^['’]?[\p{L}\p{M}\p{N}_]/u.test(text.slice(at, at + 3)));

const startsLine = (text: string, at: number): boolean => at === 0 || text[at - 1] === '\n';
const endsLine = (text: string, at: number): boolean => at === text.length || text[at] === '\n';

/** Whether this is one or more whole blocks of prose: a cell or a line of code says too little of where it is. */
function isWhole({ text, blocks }: DrawnNote, from: number, to: number): boolean {
  // A line break inside a block is none between two.
  const breaks = (at: number): boolean => blocks.some(({ start, end }) => start === at + 1 || end === at || end === at + 1);
  return startsLine(text, from) && endsLine(text, to) && (from === 0 || breaks(from - 1)) && (to === text.length || breaks(to))
    && !blocks.some(({ start, end, code, cell }) => (code || cell) && start < to && from < end);
}

/** Where the passage's words stand as whole blocks. */
function* blocksOf({ text }: PassageAnchor, note: DrawnNote): Generator<number> {
  for (const at of places(note.text, text)) if (isWhole(note, at, at + text.length)) yield at;
}

/**
 * Where the passage is found: with both its neighbours or, if its words stood once when it was picked,
 * with one that tells or moved as whole blocks. What stood in several places is no proof where one is
 * left or was moved: that can be another one than was picked. `null` when the words stand where it may
 * be but isn't known to be, `undefined` when they don't.
 */
function wordsAt(anchor: PassageAnchor, note: DrawnNote): number | null | undefined {
  const { text: all } = note;
  const { text, before, after, cut, only, whole } = anchor;
  const both = single(between(anchor, all));
  if (both !== undefined) {
    // No neighbour is an end of the document, which no other place shares.
    return only.both && (before === '' || only.before || !once(all, before + text))
      && (cut || after === '' || only.after || !once(all, text + after)) ? both : null;
  }
  if (cut) return undefined;
  const at = only.text ? single(places(all, text)) : undefined;
  if (at !== undefined) {
    const end = at + text.length;
    // On the side that changed it still ends where a line does, if it did, and where a word does otherwise.
    const left = neighbour(all, before);
    if (left !== undefined && left + before.length === at && (endsLine(after, 0) ? endsLine : parted)(all, end)) return at;
    if (neighbour(all, after) === end && (startsLine(before, before.length) ? startsLine : parted)(all, at)) return at;
  }
  if (!whole) return undefined;
  const moved = single(blocksOf(anchor, note));
  if (moved !== undefined && only.text && tells(text)) return moved;
  return blocksOf(anchor, note).next().done ? undefined : null;
}

/** Where a passage kept only by its start ends: at the only place of what stood after it. */
function cutRange({ start, end, text, after, only }: PassageAnchor, note: DrawnNote, at: number): PassageRange | undefined {
  const from = at + text.length;
  const rest = note.text.slice(from);
  // A short one was all there was up to the document's end, and is only there.
  const to = tells(after) ? single(places(rest, after)) : rest.endsWith(after) ? rest.length - after.length : undefined;
  if (to === undefined) return undefined;
  const range = rangeAt(note, at, from + to);
  // One that stood elsewhere too can be another passage's now, and text can be new at the document's end.
  return only.gap || range.last - range.first === end - start ? range : undefined;
}

/** What stands now between the neighbours of a passage that isn't there any more. */
function rewritten({ before, after, cut, only }: PassageAnchor, note: DrawnNote): PassageRange | undefined {
  const { text } = note;
  // Rows with the same text around each look alike: with this one removed, the next would be its place.
  if (cut || !only.gap) return undefined;
  const [left, right] = [neighbour(text, before), neighbour(text, after)];
  if (left === undefined || right === undefined) return undefined;
  const from = left + before.length;
  if (right < from || right - from > CHANGED_MAX_CHARACTERS) return undefined;
  const [start, end] = trimmed(text, from, right);
  return start === end ? undefined : rangeAt(note, start, end);
}

/** Where a passage is in what the panel draws now. */
export function placePassage(anchor: PassageAnchor, drawn: DrawnNote | DrawnDiagram): PassagePlace {
  if (drawn.type !== 'passage' || drawn.file !== anchor.file || anchor.of !== undefined) return { at: 'other' };
  return placeWords(anchor, drawn);
}

/** The same in a document that is known to be the passage's own. */
export function placeWords(anchor: PassageAnchor, drawn: DrawnNote): Exclude<PassagePlace, { at: 'other' }> {
  const at = wordsAt(anchor, drawn);
  if (at === undefined) {
    const range = rewritten(anchor, drawn);
    return range === undefined ? { at: 'lost' } : { at: 'changed', ...range };
  }
  const range = at === null ? undefined
    : anchor.cut ? cutRange(anchor, drawn, at) : rangeAt(drawn, at, at + anchor.text.length);
  return range === undefined ? { at: 'lost' } : { at: 'found', ...range };
}

/** 16 hex digits that tell one source from another. Nothing depends on them being hard to forge. */
export function digest(text: string): string {
  let [a, b] = [0xdeadbeef, 0x41c6ce57];
  for (let i = 0; i < text.length; i += 1) {
    const unit = text.charCodeAt(i);
    a = Math.imul(a ^ unit, 2654435761);
    b = Math.imul(b ^ unit, 1597334677);
  }
  a = Math.imul(a ^ (a >>> 16), 2246822507) ^ Math.imul(b ^ (b >>> 13), 3266489909);
  b = Math.imul(b ^ (b >>> 16), 2246822507) ^ Math.imul(a ^ (a >>> 13), 3266489909);
  return [b, a].map((half) => (half >>> 0).toString(16).padStart(8, '0')).join('');
}

type Named = Pick<PartAnchor, 'kind' | 'id'>;

const partIn = (parts: DrawnDiagram['parts'], { kind, id }: Named): number =>
  parts.findIndex((part) => part.kind === kind && part.id === id);

const sameAround = (a: Pick<NoteDiagram, 'before' | 'after'>, b: Pick<NoteDiagram, 'before' | 'after'>): boolean =>
  a.before === b.before && a.after === b.after;

/** The block of the document's `at`th diagram, as a comment on a part of it keeps it. */
export function noteBlockAt({ file, diagrams }: DrawnNote, at: number, part: Named): NoteBlockAnchor {
  const { start, end, hash, before, after } = diagrams[at]!;
  const alone = (is: (diagram: NoteDiagram) => boolean) => diagrams.filter(is).length === 1;
  return {
    file, start, end, hash, before, after,
    once: alone((other) => other.hash === hash),
    between: alone((other) => sameAround(other, diagrams[at]!)),
    // One that isn't drawn may have it too.
    alone: alone(({ parts }) => parts === null || partIn(parts, part) >= 0),
    relabelled: false,
  };
}

/**
 * Which block a comment on a part of one is in: the one with its source, or, once that is edited, the
 * one that stands between the same two texts. As with a passage, what fits two is neither, and one of
 * several alike that is left alone may not be the one that was picked.
 */
function diagramAt(was: NoteBlockAnchor, diagrams: readonly NoteDiagram[]): number | undefined {
  const every = diagrams.map((_, at) => at);
  const same = every.filter((at) => diagrams[at]!.hash === was.hash);
  if (same.length === 1 && was.once) return same[0];
  if (!was.between) return undefined;
  return single(every.filter((at) => sameAround(diagrams[at]!, was)));
}

/**
 * Where a part is, whatever its label says now. A part drawn twice is at the first. In a document it is
 * looked for in its own block alone. Only when that isn't found is another taken for the edited one, and
 * only when no other had the ID, all are drawn, and the label is the same and says more than the ID:
 * nearly every flowchart has a node `A`.
 */
export function placePart(anchor: PartAnchor, drawn: DrawnNote | DrawnDiagram): PartPlace {
  const { note } = anchor;
  if (drawn.type === 'part') {
    const index = note === undefined ? partIn(drawn.parts, anchor) : undefined;
    if (index === undefined) return { at: 'other' };
    return index === -1 ? { at: 'lost' } : { at: 'found', index, text: drawn.parts[index]!.text };
  }
  if (note === undefined || note.file !== drawn.file) return { at: 'other' };
  const { diagrams } = drawn;
  const diagram = diagramAt(note, diagrams);
  if (diagram !== undefined) {
    const { parts, hash } = diagrams[diagram]!;
    if (parts === null) return hash === note.hash ? { at: 'found', index: 0, text: null, diagram } : { at: 'undrawn', diagram };
    const index = partIn(parts, anchor);
    return index < 0 ? { at: 'lost' } : { at: 'found', index, text: parts[index]!.text, diagram };
  }
  if (!note.alone || anchor.text === '' || anchor.text === anchor.id) return { at: 'lost' };
  // It may be in one that has an error for the moment, whatever the others have.
  if (diagrams.some(({ parts }) => parts === null)) return { at: 'undrawn' };
  const only = single(diagrams.flatMap(({ parts }, at) => {
    const index = partIn(parts!, anchor);
    return index < 0 ? [] : [{ at: 'found' as const, index, text: parts![index]!.text, diagram: at }];
  }));
  return only !== undefined && only.text === anchor.text ? only : { at: 'lost' };
}
