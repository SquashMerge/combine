/** Where a comment on lines of a diff points, and where those lines are in the diff drawn now. */
import { createContext } from 'react';
import type { BoundDiff } from './binder';
import { parsedFile } from './diffList';
import type { DiffFile, DiffLine, Hunk, Side } from './diffModel';

/** A line of the code a comment is about, as it was when the comment was made. */
export interface QuotedLine {
  text: string;
  changed: boolean;
  /** The text is only the line's start. */
  cut: boolean;
}

/** What a diff is of, such as a pull request. */
export interface DiffSubject {
  id: string;
  label: string;
}

export interface DiffAnchor {
  type: 'diff';
  path: string;
  side: Side;
  section: number;
  /** Line numbers on that side, both included. */
  start: number;
  end: number;
  /** That side's blob ID. Line numbers belong to it. */
  blob: string | null;
  /** From `start`; the limits may end it before `end`. */
  lines: QuotedLine[];
  subject: DiffSubject | null;
  /** Set at the send: the lines were looked for and not found. */
  lost: boolean;
}

export const QUOTE_LINES = 20;
export const QUOTE_BYTES = 2_000;
export const QUOTE_LINE_BYTES = 400;
/** Git shortens IDs, and by less as a repository grows. */
const ID_CHARACTERS = 7;

interface SideLine {
  line: DiffLine;
  changed: boolean;
}

/** The hunk's lines on one side, whose numbers have no gaps. */
export function sideLines(hunk: Hunk, side: Side): SideLine[] {
  return hunk.entries.flatMap((entry): SideLine[] => (entry.kind === 'plain' ? []
    : entry.kind === 'context' ? [{ line: entry[side], changed: false }]
    : entry[side].map((line) => ({ line, changed: true }))));
}

/** The side's lines in the hunk that holds this one. */
export function linesAround(file: DiffFile, side: Side, line: DiffLine): { section: number; lines: SideLine[] } | null {
  for (const [section, { hunks }] of file.sections.entries()) {
    for (const hunk of hunks) {
      const lines = sideLines(hunk, side);
      if (lines.some((each) => each.line === line)) return { section, lines };
    }
  }
  return null;
}

const bytesOf = (character: string): number => {
  const point = character.codePointAt(0)!;
  return point < 0x80 ? 1 : point < 0x800 ? 2 : point < 0x10000 ? 3 : 4;
};

function quote(lines: readonly SideLine[]): QuotedLine[] {
  const quoted: QuotedLine[] = [];
  let left = QUOTE_BYTES;
  for (const { line: { text }, changed } of lines.slice(0, QUOTE_LINES)) {
    let bytes = 0;
    let end = 0;
    for (const character of text) {
      const more = bytesOf(character);
      if (bytes + more > QUOTE_LINE_BYTES) break;
      bytes += more;
      end += character.length;
    }
    if (bytes > left) break;
    left -= bytes;
    quoted.push({ text: text.slice(0, end), changed, cut: end < text.length });
  }
  return quoted;
}

/** The anchor of the lines between two of one hunk's, in either order. Null where they can't be commented on. */
export function anchorOf(
  file: DiffFile, node: BoundDiff, side: Side, from: DiffLine, to: DiffLine, subject: DiffSubject | null,
): DiffAnchor | null {
  const around = linesAround(file, side, from);
  if (!node.path || around === null) return null;
  const ends = [from, to].map((end) => around.lines.findIndex(({ line }) => line === end)).sort((a, b) => a - b);
  const lines = around.lines.slice(ends[0], ends[1]! + 1);
  const start = lines[0]?.line.n;
  const end = lines.at(-1)?.line.n;
  if (ends[0]! < 0 || start == null || end == null) return null;
  const { oldId, newId } = file.sections[around.section]!;
  return {
    type: 'diff', path: node.path, side, section: around.section, start, end,
    blob: side === 'old' ? oldId : newId, lines: quote(lines), subject, lost: false,
  };
}

/** The diff that is drawn. */
export interface DrawnDiff {
  files: Iterable<BoundDiff>;
  subject: DiffSubject | null;
  /** No page of it is still to load. */
  complete: boolean;
}

/** Lines of one side of a section. */
export interface DiffRange {
  side: Side;
  section: number;
  start: number;
  end: number;
}

export type DiffPlace =
  | (DiffRange & { at: 'here' | 'moved'; blob: string | null })
  | {
      /**
       * `other`: a diff of something else. `unloaded` and `gone`: no such file, yet or any more.
       * `hidden`: the same file version, but the diff has no longer all the lines. `outdated`: the
       * lines changed, or can't be told from others.
       */
      at: 'other' | 'unloaded' | 'gone' | 'hidden' | 'outdated';
    };

/** Never with an all-zero ID: the parser takes one for none. */
function sameBlob(a: string | null, b: string | null): boolean {
  if (a === null || b === null) return false;
  const length = Math.min(a.length, b.length);
  return length >= ID_CHARACTERS && a.slice(0, length) === b.slice(0, length);
}

/** Where the anchor's lines are now. It never guesses: lines found twice are outdated. */
export function placeOf(anchor: DiffAnchor, { files, subject, complete }: DrawnDiff): DiffPlace {
  if (anchor.subject?.id !== subject?.id) return { at: 'other' };
  const { side, start, end } = anchor;
  let node: BoundDiff | undefined;
  for (const file of files) {
    if (file.path !== anchor.path) continue;
    node = file;
    break;
  }
  if (node === undefined) return { at: complete ? 'gone' : 'unloaded' };
  const { sections } = parsedFile(node);
  const blobOf = (section: number) => sections[section]![side === 'old' ? 'oldId' : 'newId'];
  let same = false;
  for (const [section, { hunks }] of sections.entries()) {
    if (!sameBlob(blobOf(section), anchor.blob)) continue;
    same = true;
    const found = new Set(hunks.flatMap((hunk) => sideLines(hunk, side)).map(({ line }) => line.n)
      .filter((n) => n !== null && n >= start && n <= end));
    if (found.size === end - start + 1) return { at: 'here', side, section, start, end, blob: blobOf(section) };
  }
  if (same) return { at: 'hidden' };
  const quoted = anchor.lines;
  if (quoted.length !== end - start + 1 || quoted.some(({ cut }) => cut)) return { at: 'outdated' };
  let place: DiffPlace = { at: 'outdated' };
  for (const [section, { hunks }] of sections.entries()) {
    for (const hunk of hunks) {
      const lines = sideLines(hunk, side);
      for (let from = 0; from + quoted.length <= lines.length; from += 1) {
        if (!quoted.every(({ text }, at) => lines[from + at]!.line.text === text)) continue;
        if (place.at === 'moved') return { at: 'outdated' };
        const [first, last] = [lines[from]!.line.n, lines[from + quoted.length - 1]!.line.n];
        if (first !== null && last !== null) place = { at: 'moved', side, section, start: first, end: last, blob: blobOf(section) };
      }
    }
  }
  return place;
}

/** How lines were picked, which says where the focus goes back to (`focusPicked`). */
export interface Picking {
  by: 'pointer' | 'key';
  /** A Shift-click made the picked range longer or shorter: it is still the same comment. */
  extended: boolean;
}

/** What the panel gives the diffs it draws, so that their lines can be commented on. */
export interface DiffComments {
  /** What the diff drawn now is of. */
  subject: DiffSubject | null;
  /** The lines the box is on, which are marked. `fixed` for a saved draft's, which Shift-click doesn't change. */
  picked: { anchor: DiffAnchor; fixed: boolean } | null;
  /** Takes the lines picked. Undefined while there is no commenting, as offline. */
  pick: ((anchor: DiffAnchor, how: Picking) => void) | undefined;
}

export const DiffCommentsContext = createContext<DiffComments | undefined>(undefined);
