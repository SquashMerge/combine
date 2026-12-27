/** Where a comment on lines of a diff points, and where those lines are in the diff drawn now. */
import { createContext } from 'react';
import { startOf, utf8Bytes } from '../../model/commentPrompt';
import type { CommentAnchor, CommentPlace, DiffAnchor, DiffSubject, QuotedLine, ThreadButton } from '../../model/panelThreads';
import type { DecimalU64 } from '../../model/ids';
import type { BoundDiff } from './binder';
import { parsedFile } from './diffList';
import type { DiffFile, DiffLine, Hunk, Side } from './diffModel';

export type { DiffAnchor, DiffSubject, QuotedLine };
export { startOf };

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

/** The lines as a comment keeps them, from the first. The limits may end it before the last. */
export function quote(lines: readonly (Omit<QuotedLine, 'cut'> & { cut?: boolean })[]): QuotedLine[] {
  const quoted: QuotedLine[] = [];
  let left = QUOTE_BYTES;
  for (const { text, changed, cut = false } of lines.slice(0, QUOTE_LINES)) {
    const start = startOf(text, QUOTE_LINE_BYTES);
    left -= utf8Bytes(start);
    if (left < 0) break;
    quoted.push({ text: start, changed, cut: cut || start.length < text.length });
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
    blob: side === 'old' ? oldId : newId, lines: quote(lines.map(({ line, changed }) => ({ text: line.text, changed }))), subject, lost: false,
  };
}

/** The diff that is drawn. */
export interface DrawnDiff {
  files: Iterable<BoundDiff>;
  subject: DiffSubject | null;
  /** No page of it is still to load. */
  complete: boolean;
  /** The links of the reviewers' threads there, in files that are there only for theirs too. */
  threads?: ReadonlySet<string>;
}

/** Goes to a comment's lines, or to the review thread it is about. */
export type GoTo = (anchor: DiffAnchor, to?: 'thread') => void;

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
       * lines changed, can't be told from others, or were in a diff with another base.
       */
      at: 'other' | 'unloaded' | 'gone' | 'hidden' | 'outdated';
    };

/**
 * The blob ID of a comment on a thread under its line, where the diff doesn't tell that side's version.
 * It names none, as Git's zeros do; `null` is for a thread without a line.
 */
export const UNTOLD = '0'.repeat(ID_CHARACTERS);

/** Never with an all-zero ID: the parser takes one for none, and `UNTOLD` is no start of another. */
function sameBlob(a: string | null, b: string | null): boolean {
  if (a === null || b === null || a === UNTOLD || b === UNTOLD) return false;
  const length = Math.min(a.length, b.length);
  return length >= ID_CHARACTERS && a.slice(0, length) === b.slice(0, length);
}

/** A place, and the file it is in: for lost lines the one they may have been in, if any has the path. */
export interface Located {
  place: DiffPlace;
  node?: BoundDiff;
}

/**
 * Where the anchor's lines are now. It never guesses: lines found twice are outdated. An anchor names
 * its file by the path alone, so where a custom record repeats one, all with that path are looked
 * through: the first with the same version of the file has its lines, and any others must be unique.
 */
export function locate(anchor: DiffAnchor, { files, subject, complete }: DrawnDiff): Located {
  if (anchor.subject?.id !== subject?.id) return { place: { at: 'other' } };
  const { side, start, end } = anchor;
  const nodes: BoundDiff[] = [];
  for (const file of files) if (file.path === anchor.path) nodes.push(file);
  if (nodes.length === 0) return { place: { at: complete ? 'gone' : 'unloaded' } };
  const sections = nodes.flatMap((node) => parsedFile(node).sections.map((each, section) => (
    {
      node, section, hunks: each.hunks, blob: side === 'old' ? each.oldId : each.newId,
      // GitHub's list of files doesn't tell the version before a change (`diff.js`).
      untold: side === 'old' && (each.oldId === null ? each.newId !== null : anchor.blob === null || anchor.blob === UNTOLD),
    })));
  let same: BoundDiff | undefined;
  for (const { node, section, hunks, blob } of sections) {
    if (!sameBlob(blob, anchor.blob)) continue;
    same ??= node;
    const found = new Set(hunks.flatMap((hunk) => sideLines(hunk, side)).map(({ line }) => line.n)
      .filter((n) => n !== null && n >= start && n <= end));
    if (found.size === end - start + 1) return { node, place: { at: 'here', side, section, start, end, blob } };
  }
  if (same !== undefined) return { node: same, place: { at: 'hidden' } };
  const lost: Located = { node: nodes[0]!, place: { at: 'outdated' } };
  // A review thread that was listed at the top of its file has no line, whatever is at its numbers.
  if (anchor.about != null && anchor.blob === null) return lost;
  // Compared with another base, the same text is mostly on other lines (#504).
  if (anchor.subject?.label !== subject?.label) return lost;
  const quoted = anchor.lines;
  if (quoted.length !== end - start + 1 || quoted.some(({ cut }) => cut)) return lost;
  // Where a version isn't told, only the same text at the same numbers is the same lines, never a twin's.
  const untold = sections.filter((each) => each.untold && each.hunks.some((hunk) => sideLines(hunk, side).length > 0));
  if (untold.length > 0) {
    const kept = untold.filter(({ hunks }) => {
      const at = new Map(hunks.flatMap((hunk) => sideLines(hunk, side)).map(({ line }) => [line.n, line.text]));
      return quoted.every(({ text }, i) => at.get(start + i) === text);
    });
    const [only] = kept;
    return kept.length !== 1 || only === undefined ? lost
      : { node: only.node, place: { at: 'moved', side, section: only.section, start, end, blob: only.blob ?? anchor.blob } };
  }
  if (anchor.about != null && anchor.blob === UNTOLD) return lost;
  let moved: Located | undefined;
  for (const { node, section, hunks, blob } of sections) {
    for (const hunk of hunks) {
      const lines = sideLines(hunk, side);
      for (let from = 0; from + quoted.length <= lines.length; from += 1) {
        if (!quoted.every(({ text }, at) => lines[from + at]!.line.text === text)) continue;
        if (moved !== undefined) return lost;
        const [first, last] = [lines[from]!.line.n, lines[from + quoted.length - 1]!.line.n];
        if (first !== null && last !== null) moved = { node, place: { at: 'moved', side, section, start: first, end: last, blob } };
      }
    }
  }
  return moved ?? lost;
}

export const placeOf = (anchor: DiffAnchor, drawn: DrawnDiff): DiffPlace => locate(anchor, drawn).place;

/** The same for the list of comments, which also says whether the review thread one is about is drawn. */
export function placeInList(anchor: DiffAnchor, drawn: DrawnDiff): CommentPlace {
  const place = placeOf(anchor, drawn);
  return isAbout(anchor, drawn.threads) ? { ...place, thread: true } : place;
}

/** Whether the comment is about one of the threads with these links. */
export const isAbout = ({ about }: DiffAnchor, threads: ReadonlySet<string> | undefined): boolean =>
  about?.url != null && threads?.has(about.url) === true;

/** How lines were picked, which says where the focus goes back to (`focusPicked`). */
export interface Picking {
  by: 'pointer' | 'key';
  /** A Shift-click made the picked range longer or shorter: it is still the same comment. */
  extended: boolean;
}

/** What a button of a card does. `show` opens the list at the comment. */
export type CardAction = ThreadButton['action'] | 'edit' | 'send_draft' | 'show';

export interface CardButton {
  action: CardAction;
  label: string;
  title?: string | undefined;
}

/** A comment as the panel draws it. It is another object only when something it shows has changed. */
export interface CommentCard<A extends CommentAnchor = CommentAnchor> {
  id: DecimalU64;
  anchor: A;
  /** What the user wrote. */
  text: string;
  /** Where it stands, such as "Not sent". */
  label: string;
  /** What the agent wrote last. */
  said: { by: string; text: string } | null;
  /** Combine's own words on where it stands. */
  note: string | null;
  buttons: readonly CardButton[];
  /** What else a send from the card takes along. */
  also?: string | undefined;
  finished: boolean;
  /** The agent asked something. */
  waiting: boolean;
}

/** A comment on a diff. */
export type DiffCard = CommentCard<DiffAnchor>;

/** A card and the lines it is on now, or was on where they are lost. */
export interface PlacedCard {
  card: DiffCard;
  side: Side;
  section: number;
  start: number;
  end: number;
  lost?: 'outdated' | 'hidden';
}

/** The comments on one file. */
export interface FileCards {
  /** Another one when a card's words or place change, and with them its height. */
  key: string;
  /** Those under their lines, in the order they were made. */
  placed: readonly PlacedCard[];
  /** Those under the file's header, whose lines aren't in the diff any more. */
  lost: readonly PlacedCard[];
  /** Drafts and unfinished comments, the lost ones too. */
  count: number;
  /** One of them waits for the user's answer. */
  waiting: boolean;
}

/** The quoted lines a card shows. */
export const QUOTE_ON_CARD = 8;

const versions = new WeakMap<DiffCard, number>();
let version = 0;

/** Names the card and its lines, for as long as neither changes. */
export function cardKey({ card, side, section, start, end, lost }: PlacedCard): string {
  let own = versions.get(card);
  if (own === undefined) versions.set(card, own = version += 1);
  return `${own}${side}${section}:${start}-${end}${lost ?? ''}`;
}

/** What a card takes until it is measured. */
const cardHeight = ({ card, lost }: PlacedCard): number =>
  (card.finished ? 32 : 72) + (lost === undefined ? 0 : 18 * Math.min(QUOTE_ON_CARD, card.anchor.lines.length));
export const cardsHeight = (cards: readonly PlacedCard[]): number => cards.reduce((sum, card) => sum + cardHeight(card), 0);

/**
 * The cards of each file that has some. A finished comment whose lines are lost, and one whose file
 * isn't there, is only in the list. `places` keeps what was found for these files and this subject.
 */
export function placeCards(
  cards: readonly DiffCard[], drawn: DrawnDiff, places: WeakMap<DiffAnchor, Located>, before: ReadonlyMap<BoundDiff, FileCards>,
): ReadonlyMap<BoundDiff, FileCards> {
  if (cards.length === 0) return before.size === 0 ? before : new Map();
  const nodes = new Map<string, BoundDiff[]>();
  for (const file of drawn.files) {
    const equal = file.path ? nodes.get(file.path) : undefined;
    if (equal !== undefined) equal.push(file);
    else if (file.path) nodes.set(file.path, [file]);
  }
  const files = new Map<BoundDiff, { placed: PlacedCard[]; lost: PlacedCard[] }>();
  for (const card of cards) {
    const { anchor } = card;
    const equal = nodes.get(anchor.path);
    if (equal === undefined) continue;
    let located = places.get(anchor);
    if (located === undefined) places.set(anchor, located = locate(anchor, { ...drawn, files: equal }));
    const { place, node } = located;
    if (node === undefined) continue;
    const { side, section } = anchor;
    const here = place.at === 'here' || place.at === 'moved';
    if (!here && (card.finished || (place.at !== 'outdated' && place.at !== 'hidden'))) continue;
    let on = files.get(node);
    if (on === undefined) files.set(node, on = { placed: [], lost: [] });
    if (place.at === 'here' || place.at === 'moved') {
      on.placed.push({ card, side, section: place.section, start: place.start, end: place.end });
    } else on.lost.push({ card, side, section, start: anchor.start, end: anchor.end, lost: place.at as 'outdated' | 'hidden' });
  }
  const next = new Map<BoundDiff, FileCards>();
  for (const [node, { placed, lost }] of files) {
    const key = [...lost, ...placed].map(cardKey).join();
    const old = before.get(node);
    const open = [...lost, ...placed].filter(({ card }) => !card.finished);
    next.set(node, old?.key === key ? old
      : { key, placed, lost, count: open.length, waiting: open.some(({ card }) => card.waiting) });
  }
  return next.size === before.size && [...next].every(([node, file]) => before.get(node) === file) ? before : next;
}

const keysOf = (files: ReadonlyMap<BoundDiff, FileCards>): Map<DecimalU64, string> => new Map(
  [...files.values()].flatMap(({ lost, placed }) => [...lost, ...placed]).map((placed) => [placed.card.id, cardKey(placed)]),
);

/** The comments whose card came, went or is another now. */
export function changedCards(before: ReadonlyMap<BoundDiff, FileCards>, now: ReadonlyMap<BoundDiff, FileCards>): DecimalU64[] {
  const [was, is] = [keysOf(before), keysOf(now)];
  return [...new Set([...was.keys(), ...is.keys()])].filter((id) => was.get(id) !== is.get(id));
}

/** A line, or what a file says of its comments. */
export function commentsLabel(count: number, waiting = false): string | undefined {
  return count === 0 ? undefined
    : `${count} ${count === 1 ? 'comment' : 'comments'}${waiting ? ', waiting for your answer' : ''}`;
}

/** What the panel gives the diffs it draws, so that their lines can be commented on. */
export interface DiffComments {
  /** What the diff drawn now is of. */
  subject: DiffSubject | null;
  /**
   * The lines the box is on, which are marked. `fixed` for a saved draft's and for a review thread's,
   * which Shift-click doesn't change.
   */
  picked: { anchor: DiffAnchor; fixed: boolean } | null;
  /** Takes the lines picked. Undefined while there is no commenting, as offline. */
  pick: ((anchor: DiffAnchor, how: Picking) => void) | undefined;
  /** Opens the box for a review thread, from its `threadAnchor`. Undefined while there is no commenting. */
  address?: ((anchor: DiffAnchor, by: Picking['by']) => void) | undefined;
  /** A list of diffs says what it draws, and `null` once it draws it no more. */
  report?: (drawn: DrawnDiff | null) => void;
  /** The comments to draw, in the order they were made: none that is closed. */
  cards?: readonly DiffCard[];
  /** The cards' buttons are off, but for those that only show something. */
  cardsOff?: boolean;
  /** A button of a card was pressed. */
  act?: (id: DecimalU64, action: CardAction) => void;
  /** A list that fills its panel hands over how to go to a comment, until the returned call. */
  reach?: (go: GoTo) => () => void;
}

export const DiffCommentsContext = createContext<DiffComments | undefined>(undefined);
