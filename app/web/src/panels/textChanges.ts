/**
 * Marks in a drawn Markdown document what changed since an older text of it (SPEC.md, Changes in a file
 * panel). What is new is marked in place, and what is gone is put back beside the text (`figure.ts`), so
 * the document stays its file's own: its text, its blocks and their lines are the same with the marks.
 */
import { type Counted, counted, EDITED, likeness, matchBlocks, sharedWords } from '../model/blockDiff';
import { digest } from '../model/passage';
import { differing } from '../model/sequences';
import { OPEN_URL_ATTRIBUTE } from '../renderers/links';
import { boxOf as pageBoxOf, CHANGE_NOTE_CLASS, childrenOf, coverOf, isBeside, isMermaid, REMOVED_CLASS, wordsOf } from './figure';
import { isBlock } from './findInText';
import { tint } from './highlights';
import { CHANGED_CLASS } from './markdownReader';
import './textChanges.css';

/** The most steps of comparing words in one block, and in one document. A block past either is shown whole, old and new. */
export const BLOCK_STEPS = 1_000_000;
export const DOCUMENT_STEPS = 5_000_000;
/** The most changed blocks that are marked. */
export const MAX_CHANGED = 1_000;
/** The most lists and quotes in each other that are looked into. One further in is shown whole, old and new. */
export const MAX_NESTED = 10;

/** What is less alike than this has one text struck out and then the other, not word by word. */
const WORD_BY_WORD = 0.4;
/** Blocks so alike are paired at the ends of a gap without a look at the others. */
const CLEARLY = 0.8;
/** How far from its place in a gap a block is looked for, in blocks. */
const REACH = 25;

/** On a block that is new, all of it. */
export const NEW_CLASS = 'combine-new';
const NEW = NEW_CLASS;
const EDIT = 'combine-edit';
const FORMAT = 'combine-edit--format';
const BOX = 'combine-task--edit';
const TASK = 'combine-task';
const TICKED = 'combine-task--done';
type Look = typeof NEW | typeof EDIT | typeof FORMAT;

/** What is marked in the document. */
export interface MarkedChanges {
  /** The blocks that are new, changed or gone, in document order. */
  blocks: readonly Element[];
  /** There are more than `MAX_CHANGED`, and none is marked. */
  tooMany: boolean;
}

/** A block's own text, without the blocks in it. */
interface Leaf {
  block: Element;
  /** By whole lines, not by words. */
  code: boolean;
  /** Only what an item says between these two blocks in it. `null` is its start, or its end. */
  between?: readonly [after: Element | null, until: Element | null];
}

/** Words of the new text from `at` for `added` characters, in place of the old ones from `start` up to `end`. */
interface Edit {
  at: number;
  added: number;
  start: number;
  end: number;
  /** The blocks that are gone from there, each with its place in the old text. */
  gone?: readonly { block: Element; start: number }[];
}

type Work =
  | { do: 'mark'; block: Element; look: Look }
  | { do: 'box'; box: Element }
  | { do: 'remove'; block: Element; from: Element; before: Element | null }
  | { do: 'words'; old: Leaf; now: Leaf; edits: readonly Edit[] }
  | { do: 'diagram'; pre: Element };

/** What was done to a top-level block, to be taken back, or left when the same is to be done again. */
interface Done {
  /** The old block it was compared with; `null` for a new one. */
  old: Element | null;
  /** The blocks marked, the ones that are gone too. */
  marked: Element[];
  boxes: Element[];
  pieces: Element[];
  /** Texts with new words in them. */
  added: { leaf: Leaf; edits: readonly Edit[] }[];
  ranges: AbstractRange[];
  steps: number;
  /** The document's steps ran out in it, so that it can come out another way. */
  cut: boolean;
}

const NOTHING: MarkedChanges = { blocks: [], tooMany: false };

const isTask = (node: Node): node is Element => node instanceof Element && node.classList.contains(TASK);

const TEXTS = new Set(['P', 'H1', 'H2', 'H3', 'H4', 'H5', 'H6']);
/** Only blocks of one family can be the same block, edited. */
const familyOf = ({ nodeName }: Element): string =>
  (TEXTS.has(nodeName) ? 'text' : nodeName === 'OL' ? 'UL' : nodeName);

/**
 * The text nodes of a leaf, in the runs that the blocks in it part them into: an item can go on after its
 * code. The line break beside a block is no run.
 */
function runsOf(leaf: Leaf): Text[][] {
  const { runs } = splitRuns(leaf);
  return runs.length === 1 && leaf.between === undefined ? runs : runs.filter(saysSomething);
}
const saysSomething = (run: readonly Text[]): boolean => run.some(({ data }) => /\S/.test(data));

/** Every run, also one of white space alone, with the block after each but the last. */
function splitRuns({ block, between }: Leaf): { runs: Text[][]; blocks: Node[] } {
  const blocks: Node[] = [];
  let run: Text[] = [];
  const runs = [run];
  const visit = (first: Node | null, until: Node | null = null): void => {
    for (let node = first; node !== until && node !== null; node = node.nextSibling) {
      if (node.nodeType === Node.TEXT_NODE) run.push(node as Text);
      else if (isBeside(node) || isTask(node)) continue;
      else if (isBlock(node)) {
        blocks.push(node);
        runs.push(run = []);
      }
      else visit(node.firstChild);
    }
  };
  visit(between?.[0]?.nextSibling ?? (between?.[0] ? null : block.firstChild), between?.[1]);
  return { runs, blocks };
}

/** How long the text of a leaf is before each block in it. */
function textBefore(leaf: Leaf): Map<Node, number> {
  const { runs, blocks } = splitRuns(leaf);
  let length = 0;
  return new Map(blocks.map((block, i) => [block, length += saysSomething(runs[i]!) ? textIn(runs[i]!).length : 0]));
}
const textIn = (run: readonly Text[]): string => run.map(({ data }) => data).join('');
const plainOf = (leaf: Leaf): string => runsOf(leaf).map(textIn).join('');

/**
 * What tells a block from another: its markup, without what the panel adds to it, how its lines are
 * wrapped in the file, whether its list is spaced, and the colours of its code, which run out in a long document.
 */
function writeKey(node: Element): string {
  if (node.nodeName === 'PRE') return `\0PRE\x01${node.querySelector('code')?.className ?? ''}\x02${wordsOf(node)}\0`;
  const parts = partsOf([...node.childNodes]);
  const attributes = [...node.attributes].flatMap(({ name, value }) => {
    // The sanitizer lets no other through, so the others are the panel's.
    if (name.startsWith('data-') && name !== OPEN_URL_ATTRIBUTE) return [];
    const said = name === 'class' ? value.split(/\s+/).filter((one) => one !== CHANGED_CLASS).join(' ').trim() : value;
    return said === '' ? [] : [`${name}=${said}`];
  });
  const inside = node.nodeName === 'LI' ? parts.map((part) => part.trim()).filter((part) => part !== '').join('\n') : parts.join('');
  return `\0${[node.nodeName, ...attributes].join('\x01')}\x02${inside}\0`;
}

/**
 * The markup of what is in a block: each block in it, and each run of text between two of them. A block
 * is in it by the digest of its own markup, so that one deep in others isn't written once for each.
 */
function partsOf(nodes: readonly Node[]): string[] {
  const parts: string[] = [];
  let run = '';
  // Its texts can be cut by words that are gone, and the white space at a cut is one all the same.
  const end = (): void => {
    parts.push(run.replace(/\s+/g, ' '));
    run = '';
  };
  for (const node of nodes) {
    if (node.nodeType === Node.TEXT_NODE) run += (node as Text).data;
    else if (!(node instanceof Element) || isBeside(node)) continue;
    else if (!isBlock(node)) run += writeKey(node);
    else {
      end();
      parts.push(...(node.nodeName === 'P' && node.parentElement?.nodeName === 'LI' ? partsOf([...node.childNodes]) : [digest(keyOf(node))]));
    }
  }
  end();
  return parts;
}

/** Remembers what `read` says of a block. The document's blocks never change: a newer text has new ones. */
function once<T>(read: (block: Element) => T): (block: Element) => T {
  const known = new WeakMap<Element, { said: T }>();
  return (block) => {
    let entry = known.get(block);
    if (entry === undefined) known.set(block, entry = { said: read(block) });
    return entry.said;
  };
}

const keyOf = once((block) => writeKey(block));

/** Where an item's own text is: its first paragraph in a spaced list, else the item itself. */
function leadOf(item: Element): Element {
  const first = childrenOf(item)[0];
  return first?.nodeName === 'P' && plainOf({ block: item, code: false }).trim() === '' ? first : item;
}
/** Whether an item goes on after a block in it. */
function goesOn(item: Element): boolean {
  const first = childrenOf(item).find(isBlock);
  return first !== undefined && plainOf({ block: item, code: false, between: [first, null] }) !== '';
}
/** The markup of that text. */
const leadKeyOf = once((item) => partsOf([...leadOf(item).childNodes].filter((node) => !isBlock(node) && !isTask(node))).join('').trim());
/** The box of a task. */
const boxOf = (item: Element): Element | null => childrenOf(leadOf(item)).find(isTask) ?? null;
const isTicked = (box: Element | null): boolean => box?.classList.contains(TICKED) === true;

/** What a block is known by: an item by its own text. */
const wordsIn = once((block): Counted =>
  counted((block.nodeName === 'LI' ? plainOf({ block: leadOf(block), code: false }) : wordsOf(block)).replace(/\s+/g, ' ').trim()));
const firstCell = once((row) => wordsOf(row.firstElementChild ?? row).trim());
const headOf = once((table) => wordsOf(table.querySelector('tr') ?? table).trim());
const LISTS = new Set(['UL', 'OL', 'BLOCKQUOTE', 'TABLE']);

/** How likely one block is the other, edited: from 0 to 1, and only above `EDITED`. */
function sameness(old: Element, now: Element): number {
  if (familyOf(old) !== familyOf(now)) return 0;
  // However little else of a row is the same, or of a table.
  if (now.nodeName === 'TR' && firstCell(old) !== '' && firstCell(old) === firstCell(now)) return 1;
  if (now.nodeName === 'TABLE' && headOf(old) !== '' && headOf(old) === headOf(now)) return 1;
  const [a, b] = [wordsIn(old), wordsIn(now)];
  if (a.text === b.text) return 1;
  const [few, many] = [Math.min(a.words, b.words), Math.max(a.words, b.words)];
  // What a list held can be a small part of what it holds.
  if (LISTS.has(now.nodeName)) return few === 0 ? 0 : sharedWords(a, b) / few;
  const [short, long] = [Math.min(a.text.length, b.text.length), Math.max(a.text.length, b.text.length)];
  // No more can come of comparing them.
  if (Math.max(short / long, (2 * few) / Math.max(few + many, 1)) <= EDITED) return 0;
  return likeness(a, b);
}

/** Pairs the blocks of a gap that are the same ones, edited, in order: the pairs most alike in sum. */
function pairUp(old: readonly Element[], now: readonly Element[]): [old: number, now: number][] {
  const pairs: [number, number][] = [];
  const last: [number, number][] = [];
  let [from, end, nowEnd] = [0, old.length, now.length];
  while (from < end && from < nowEnd && sameness(old[from]!, now[from]!) > CLEARLY) {
    pairs.push([from, from]);
    from += 1;
  }
  while (from < end && from < nowEnd && sameness(old[end - 1]!, now[nowEnd - 1]!) > CLEARLY) last.unshift([--end, --nowEnd]);
  const [rows, columns] = [end - from, nowEnd - from];
  if (rows > 0 && columns > 0) {
    const width = columns + 1;
    const best = new Float64Array((rows + 1) * width);
    const alike = new Float64Array(rows * columns);
    for (let i = rows - 1; i >= 0; i -= 1) {
      const place = (i * columns) / rows;
      for (let j = columns - 1; j >= 0; j -= 1) {
        const score = Math.abs(j - place) <= REACH ? sameness(old[from + i]!, now[from + j]!) : 0;
        alike[i * columns + j] = score;
        const paired = score > EDITED ? score + best[(i + 1) * width + j + 1]! : 0;
        best[i * width + j] = Math.max(paired, best[(i + 1) * width + j]!, best[i * width + j + 1]!);
      }
    }
    for (let i = 0, j = 0; i < rows && j < columns;) {
      const score = alike[i * columns + j]!;
      const here = best[i * width + j]!;
      if (score > EDITED && here === score + best[(i + 1) * width + j + 1]!) pairs.push([from + i++, from + j++]);
      else if (here === best[(i + 1) * width + j]) i += 1;
      else j += 1;
    }
  }
  return [...pairs, ...last];
}

/** A word, or another character with what belongs to it, and the white space after it. */
const TOKEN = /(?:[\p{L}\p{N}\p{M}_\u200c\u200d]+|\p{RI}\p{RI}|\S(?:\p{M}|\p{Emoji_Modifier}|\u200d\S)*)\s*|\s+/gu;
const LINE = /[^\n]*\n|[^\n]+$/g;
const inked = (parts: readonly string[]): number => parts.reduce((sum, part) => sum + part.length, 0);

/** More changed than is marked. */
class TooMany extends Error {}

/** Compares two documents, and says what is to be done to the newer one. It changes neither. */
class Comparison {
  steps = 0;
  cut = false;
  /** How many blocks are marked by now. */
  marked = 0;
  private nested = 0;
  /** The new block that each old one is, the same or edited. */
  private readonly pairs = new Map<Element, Element>();

  /** For so many steps, and so many marked blocks. */
  constructor(private left: number, private readonly room: number) {}

  private mark(block: Element, look: Look): Work {
    this.marked += 1;
    return { do: 'mark', block, look };
  }

  /** The blocks of one parent, `null` for the document's own, by their keys. */
  blocks(
    old: readonly Element[], now: readonly Element[], from: Element, matches: readonly number[],
    pair = (was: Element, is: Element): Work[] | null => this.pair(was, is),
  ): Work[] {
    const work: Work[] = [];
    let [o, n] = [0, 0];
    const upTo = (oldEnd: number, nowEnd: number): void => {
      for (; o < oldEnd; o += 1) {
        this.marked += 1;
        work.push({ do: 'remove', block: old[o]!, from, before: now[n] ?? null });
      }
      for (; n < nowEnd; n += 1) work.push(this.mark(now[n]!, NEW));
    };
    const gap = (oldEnd: number, nowEnd: number): void => {
      if (o === oldEnd && n === nowEnd) return;
      // Each of them has a mark, or something in it has.
      if (this.marked + Math.max(oldEnd - o, nowEnd - n) > this.room) throw new TooMany();
      const [firstOld, firstNow] = [o, n];
      for (const [i, j] of pairUp(old.slice(o, oldEnd), now.slice(n, nowEnd))) {
        const [was, is] = [firstOld + i, firstNow + j];
        upTo(was, is);
        const edited = pair(old[was]!, now[is]!);
        if (edited === null) upTo(was + 1, is + 1);
        else {
          work.push(...edited);
          this.pairs.set(old[was]!, now[is]!);
          [o, n] = [was + 1, is + 1];
        }
      }
      upTo(oldEnd, nowEnd);
    };
    matches.forEach((was, i) => {
      if (was < 0) return;
      gap(was, i);
      this.pairs.set(old[was]!, now[i]!);
      [o, n] = [was + 1, i + 1];
    });
    gap(old.length, now.length);
    return work;
  }

  /** One block edited into another, or `null` when it is to be shown whole, old and new. */
  pair(old: Element, now: Element): Work[] | null {
    const { marked } = this;
    const work = this.within(old, now);
    // What was marked in it isn't, now that it is shown whole.
    if (work === null) this.marked = marked;
    return work?.length === 0 ? [this.mark(now, FORMAT)] : work;
  }

  private inside(old: readonly Element[], now: readonly Element[], from: Element): Work[] {
    return this.blocks(old, now, from, matchBlocks(old.map(keyOf), now.map(keyOf)));
  }

  private within(old: Element, now: Element): Work[] | null {
    switch (now.nodeName) {
      case 'UL':
      case 'OL':
      case 'BLOCKQUOTE': {
        if (this.nested === MAX_NESTED) return null;
        this.nested += 1;
        const work = this.inside(childrenOf(old), childrenOf(now), now);
        this.nested -= 1;
        return work;
      }
      case 'TABLE':
        return this.table(old, now);
      case 'TR':
        return this.row(old, now);
      case 'LI':
        return this.item(old, now);
      case 'PRE': {
        const words = this.words({ block: old, code: true }, { block: now, code: true });
        if (words === null || words.length === 0) return words;
        const code = now.querySelector('code');
        const drawn = code !== null && isMermaid(code);
        return [this.mark(now, EDIT), ...words, ...(drawn ? [{ do: 'diagram' as const, pre: now }] : [])];
      }
      default: {
        const words = this.words({ block: old, code: false }, { block: now, code: false });
        return words === null || words.length === 0 ? words : [this.mark(now, EDIT), ...words];
      }
    }
  }

  private table(old: Element, now: Element): Work[] | null {
    const columns = (table: Element) => table.querySelector('tr')?.children.length;
    if (columns(old) !== columns(now)) return null;
    const rows = (table: Element, name: string) => {
      const part = childrenOf(table).find((child) => child.nodeName === name);
      return { part, rows: part === undefined ? [] : childrenOf(part) };
    };
    const work: Work[] = [];
    for (const name of ['THEAD', 'TBODY']) {
      const [was, is] = [rows(old, name), rows(now, name)];
      if (is.part !== undefined) work.push(...this.inside(was.rows, is.rows, is.part));
      // It has no row left for them to stand by.
      else if (was.part !== undefined) return null;
    }
    return work;
  }

  private row(old: Element, now: Element): Work[] | null {
    const words: Work[] = [];
    const cells = childrenOf(old);
    for (const [i, cell] of childrenOf(now).entries()) {
      const found = this.words({ block: cells[i]!, code: false }, { block: cell, code: false });
      if (found === null) return null;
      words.push(...found);
    }
    return words.length === 0 ? [] : [this.mark(now, EDIT), ...words];
  }

  private item(old: Element, now: Element): Work[] | null {
    const [oldLead, lead] = [leadOf(old), leadOf(now)];
    const others = (item: Element, without: Element) => childrenOf(item).filter((child) => isBlock(child) && child !== without);
    const [oldBlocks, blocks] = [others(old, oldLead), others(now, lead)];
    // Text beside a block is compared with the text on that side of it, once it's known which block that is.
    const parted = goesOn(old) || goesOn(now);
    const inside = parted ? this.inside(oldBlocks, blocks, now) : [];
    const words = parted ? this.sides(old, now, oldBlocks) : this.words({ block: oldLead, code: false }, { block: lead, code: false });
    if (words === null) return null;
    const changed = words.some((one) => one.do === 'words' && one.edits.some(({ start, end, added }) => end > start || added > 0));
    const [oldBox, box] = [boxOf(old), boxOf(now)];
    const ticked = box !== null && (oldBox === null || isTicked(box) !== isTicked(oldBox));
    const own: Work[] = changed || ticked ? [this.mark(now, EDIT)]
      : leadKeyOf(old) !== leadKeyOf(now) || (oldBox === null) !== (box === null) ? [this.mark(now, FORMAT)] : [];
    if (ticked) own.push({ do: 'box', box });
    return [...own, ...words, ...(parted ? inside.filter((one) => one.do !== 'remove' || one.from !== now) : this.inside(oldBlocks, blocks, now))];
  }

  /** What an item says, side by side of the blocks that are still in it. The ones that are gone stand among the old words. */
  private sides(old: Element, now: Element, oldBlocks: readonly Element[]): Work[] | null {
    const work: Work[] = [];
    const kept = oldBlocks.filter((block) => this.pairs.has(block));
    for (let i = 0; i <= kept.length; i += 1) {
      const [after, until] = [kept[i - 1] ?? null, kept[i] ?? null];
      const [oldLead, lead] = i === 0 ? [leadOf(old), leadOf(now)] : [old, now];
      const was: Leaf = { block: oldLead, code: false, ...(oldLead === old && { between: [after, until] }) };
      const is: Leaf = { block: lead, code: false, ...(lead === now && { between: [after && this.pairs.get(after)!, until && this.pairs.get(until)!] }) };
      const words = this.words(was, is);
      if (words === null) return null;
      const first = words[0];
      const edits = first?.do === 'words' ? [...first.edits] : [];
      const from = after === null ? 0 : oldBlocks.indexOf(after) + 1;
      const before = oldLead === old ? textBefore(was) : null;
      const length = before === null ? plainOf(was).length : 0;
      for (const block of oldBlocks.slice(from, until === null ? undefined : oldBlocks.indexOf(until))) {
        const start = before?.get(block) ?? length;
        const next = edits.findIndex(({ end }) => start <= end);
        const edit = edits[next];
        if (edit !== undefined && start >= edit.start) edits[next] = { ...edit, gone: [...edit.gone ?? [], { block, start }] };
        else {
          const last = edits[(next < 0 ? edits.length : next) - 1];
          const at = last === undefined ? start : last.at + last.added + start - last.end;
          edits.splice(next < 0 ? edits.length : next, 0, { at, added: 0, start, end: start, gone: [{ block, start }] });
        }
      }
      if (edits.length > 0) work.push({ do: 'words', old: was, now: is, edits });
    }
    return work;
  }

  /** The words two texts differ in, none for the same words; `null` past the limit. */
  private words(old: Leaf, now: Leaf): Work[] | null {
    const [was, is] = [plainOf(old), plainOf(now)];
    if (was === is) return [];
    const split = now.code ? LINE : TOKEN;
    // Each run on its own: the line break after a block goes with no word before it.
    const [a, b] = [old, now].map((leaf) => runsOf(leaf).flatMap((run) => textIn(run).match(split) ?? [])) as [string[], string[]];
    const [oldKeys, keys] = now.code ? [a, b] : [a, b].map((parts) => parts.map((part) => part.trimEnd())) as [string[], string[]];
    const differs = differing(oldKeys, keys, Math.min(BLOCK_STEPS, this.left));
    if (differs === null) {
      if (this.left < BLOCK_STEPS) this.cut = true;
      return null;
    }
    this.left -= differs.steps;
    this.steps += differs.steps;
    const total = inked(oldKeys) + inked(keys);
    const common = inked(keys.filter((_, i) => !differs.new[i]));
    if (common === 0 && total === 0) return [];
    if (!now.code && (2 * common) / total < WORD_BY_WORD) {
      return [{ do: 'words', old, now, edits: [{ at: 0, added: is.length, start: 0, end: was.length }] }];
    }
    const edits: Edit[] = [];
    let [i, j, start, at] = [0, 0, 0, 0];
    while (i < a.length || j < b.length) {
      if (i < a.length && j < b.length && !differs.old[i] && !differs.new[j]) {
        start += a[i++]!.length;
        at += b[j++]!.length;
        continue;
      }
      const edit = { at, added: 0, start, end: start };
      while (i < a.length && differs.old[i]) edit.end += a[i++]!.length;
      while (j < b.length && differs.new[j]) edit.added += b[j++]!.length;
      [start, at] = [edit.end, at + edit.added];
      // The space before the last words went with them.
      if (!now.code && edit.end > edit.start && edit.at > 0 && !/\s/.test(is[edit.at - 1]!)) {
        while (edit.start > 0 && /\s/.test(was[edit.start - 1]!)) edit.start -= 1;
      }
      edits.push(edit);
    }
    return edits.length === 0 ? [] : [{ do: 'words', old, now, edits }];
  }
}

/** Where each of some texts starts when they are one. */
function startsOf(texts: readonly { length: number }[]): number[] {
  let length = 0;
  return texts.map((text) => (length += text.length) - text.length);
}

/** Finds places in a leaf's text among its text nodes. */
class Places {
  readonly texts: readonly Text[];
  private readonly starts: readonly number[];
  /** Where each run of it starts. */
  private readonly runs: readonly number[];

  constructor(leaf: Leaf) {
    const runs = runsOf(leaf);
    this.texts = runs.flat();
    this.starts = startsOf(this.texts);
    this.runs = startsOf(runs.map(textIn));
  }

  /** What is from `start` up to `end`, cut where a block is in between. */
  within(start: number, end: number): (readonly [start: number, end: number])[] {
    const cuts = [start, ...this.runs.filter((at) => at > start && at < end), end];
    return cuts.slice(1).map((to, i) => [cuts[i]!, to]);
  }

  /** The node with the character before `at`, or with `after` the one with the character at it, and where in it. */
  at(at: number, after = false): readonly [node: Text, offset: number] | null {
    let [low, high] = [0, this.texts.length];
    while (low < high) {
      const middle = (low + high) >> 1;
      if (after ? this.starts[middle]! <= at : this.starts[middle]! < at) low = middle + 1;
      else high = middle;
    }
    const i = Math.max(low - 1, 0);
    const text = this.texts[i];
    return text === undefined ? null : [text, Math.min(at - this.starts[i]!, text.length)];
  }
}

/** Old words as they were drawn: with their links and their code. */
function copyWords(places: Places, block: Element, start: number, end: number): Node {
  const [from, to] = [places.at(start, true)!, places.at(end)!];
  const range = document.createRange();
  range.setStart(...from);
  range.setEnd(...to);
  let copy: Node = range.cloneContents();
  const { commonAncestorContainer: common } = range;
  for (let around = common instanceof Element ? common : common.parentElement; around !== null && around !== block; around = around.parentElement) {
    const shell = around.cloneNode(false);
    shell.appendChild(copy);
    copy = shell;
  }
  return copy;
}

/** Its links are only text: they can't be pressed, and old words can stand in the middle of a link. */
function asRemoved(piece: Element): Element {
  for (const link of piece.querySelectorAll('a')) {
    const text = document.createElement('span');
    text.append(...link.childNodes);
    link.replaceWith(text);
  }
  piece.classList.add(REMOVED_CLASS);
  piece.setAttribute('aria-description', 'Removed');
  return piece;
}

/** Not old words, which are a `del`. */
const isGoneBlock = (piece: Element): boolean => piece.nodeName !== 'DEL';

const LOOKS: Record<Look, readonly [says: string, tooltip?: string]> = {
  [NEW]: ['New'],
  [EDIT]: ['Changed'],
  [FORMAT]: ['Formatting or a link changed', 'Formatting or a link changed'],
};

/** The marks of one panel. It has no old text at first, and marks nothing then. */
export class TextChanges {
  /** The old text, drawn by the same renderer. It is never on the page. */
  private old: { blocks: readonly Element[]; keys: readonly string[] } | null = null;
  private root: Element | null = null;
  private keys: readonly string[] = [];
  /** By top-level block. */
  private done = new Map<Element, Done>();
  /** The top-level blocks that are gone, by the old one. */
  private removed = new Map<Element, Element>();
  private found: MarkedChanges = NOTHING;

  get marked(): MarkedChanges {
    return this.found;
  }

  /** Where the first change in a marked block is: its first new or old words, else all of it. */
  placeOf(block: Element): Element | AbstractRange {
    if (!block.classList.contains(EDIT)) return block;
    // Not those of an item in it, which has a mark of its own.
    const own = (node: Node) => (node instanceof Element ? node : node.parentElement)!.closest(`.${EDIT}`) === block;
    const piece = [...block.querySelectorAll(`del.${REMOVED_CLASS}`)].find(own) ?? null;
    for (const { ranges } of this.done.values()) {
      const range = ranges.find((one) => own(one.startContainer));
      if (range === undefined) continue;
      const first = piece === null || (piece.compareDocumentPosition(range.startContainer) & Node.DOCUMENT_POSITION_PRECEDING) !== 0;
      return first ? range : piece;
    }
    return piece ?? block;
  }

  /** That place on the page. Behind a drawing it is the drawing's. */
  boxOf(block: Element): DOMRect {
    const place = this.placeOf(block);
    if (place instanceof Element) return pageBoxOf(coverOf(place) ?? place);
    const range = document.createRange();
    range.setStart(place.startContainer, place.startOffset);
    range.setEnd(place.endContainer, place.endOffset);
    return pageBoxOf(range);
  }

  /**
   * Compares with another old text from now on, or with `null` with none. Run it with the reader's place
   * kept (`MarkdownReader.change`). `old` is a drawn document's root, and is this class's own from here.
   */
  against(old: Element | null): void {
    const blocks = old === null ? null : [...old.children];
    this.old = blocks && { blocks, keys: blocks.map((block) => block.outerHTML) };
    if (this.root !== null) this.compare(this.root);
  }

  /** The document on screen was drawn, or patched. `keys` has the markup of each top-level block as it was rendered. */
  lay(root: Element, keys: readonly string[]): void {
    this.root = root;
    this.keys = keys;
    this.compare(root);
  }

  /** The document is gone from the page, or the panel. The old text is kept. */
  forget(): void {
    this.root = null;
    this.done.clear();
    this.removed.clear();
    this.found = NOTHING;
    tint('added', this, []);
  }

  private compare(root: Element): void {
    const blocks = childrenOf(root);
    let planned: ReturnType<TextChanges['plan']> | null = null;
    let tooMany = false;
    if (this.old !== null) {
      try {
        planned = this.plan(root, blocks, this.old);
      } catch (cause) {
        if (!(cause instanceof TooMany)) throw cause;
        tooMany = true;
      }
    }
    const { kept, fresh, removed } = planned ?? { kept: new Set<Element>(), fresh: new Map<Element, Done & { work: Work[] }>(), removed: [] };
    for (const [block, done] of this.done) {
      if (kept.has(block)) continue;
      if (block.parentNode === root) takeBack(done);
      this.done.delete(block);
    }
    for (const [block, { work, ...done }] of fresh) {
      carryOut(work, done);
      this.done.set(block, done);
    }
    this.putRemoved(root, removed);
    this.found = { tooMany, blocks: this.old === null || tooMany ? [] : inOrder(root, this.done, this.removed) };
    tint('added', this, [...this.done.values()].flatMap(({ ranges }) => ranges));
  }

  /** What is to be done to each top-level block. An edited one to which the same would be done again is `kept`. */
  private plan(root: Element, blocks: readonly Element[], old: NonNullable<TextChanges['old']>) {
    // Most blocks are the same to the letter. Only the others are looked at for what the reader can't see.
    const same = matchBlocks(old.keys, this.keys);
    const kept = new Set<Element>();
    const matched = new Set(same);
    const matches = matchBlocks(
      old.blocks.map((block, i) => (matched.has(i) ? old.keys[i]! : keyOf(block))),
      blocks.map((block, i) => (same[i]! >= 0 ? this.keys[i]! : keyOf(block))),
    );
    const fresh = new Map<Element, Done & { work: Work[] }>();
    let left = DOCUMENT_STEPS;
    const all = new Comparison(DOCUMENT_STEPS, MAX_CHANGED);
    const add = (block: Element, was: Element | null, work: Work[], steps: number, cut: boolean): void => {
      fresh.set(block, { old: was, work, steps, cut, marked: [], boxes: [], pieces: [], added: [], ranges: [] });
    };
    const top = all.blocks(old.blocks, blocks, root, matches, (was, is) => {
      const before = this.done.get(is);
      if (before?.old === was && !before.cut && before.steps <= left) {
        kept.add(is);
        all.marked += before.marked.length;
        left -= before.steps;
        return [];
      }
      const comparison = new Comparison(left, MAX_CHANGED - all.marked);
      const work = comparison.pair(was, is);
      left -= comparison.steps;
      if (work === null) return null;
      all.marked += comparison.marked;
      add(is, was, work, comparison.steps, comparison.cut);
      return [];
    });
    const removed: { block: Element; before: Element | null }[] = [];
    for (const one of top) {
      if (one.do === 'remove') removed.push(one);
      else if (one.do === 'mark') add(one.block, null, [one], 0, false);
    }
    if (all.marked > MAX_CHANGED) throw new TooMany();
    return { kept, fresh, removed };
  }

  /** Puts the top-level blocks that are gone where they stood. One that is there already isn't touched. */
  private putRemoved(root: Element, removed: readonly { block: Element; before: Element | null }[]): void {
    const wanted = new Set(removed.map(({ block }) => block));
    for (const [old, piece] of this.removed) {
      if (wanted.has(old)) continue;
      piece.remove();
      this.removed.delete(old);
    }
    let next: { before: Element | null; piece: Element } | null = null;
    for (const { block, before } of [...removed].reverse()) {
      const piece = this.removed.get(block) ?? asRemoved(block.cloneNode(true) as Element);
      const after: Element | null = next !== null && next.before === before ? next.piece : before;
      if (piece.parentElement !== root || piece.nextElementSibling !== after) root.insertBefore(piece, after);
      this.removed.set(block, piece);
      next = { before, piece };
    }
  }
}

function inOrder(root: Element, done: ReadonlyMap<Element, Done>, removed: ReadonlyMap<Element, Element>): Element[] {
  const gone = new Set(removed.values());
  return [...root.children].flatMap((block) => (gone.has(block) ? [block] : done.get(block)?.marked ?? []));
}

function carryOut(work: readonly Work[], done: Done): void {
  for (const one of work) {
    switch (one.do) {
      case 'mark': {
        const [says, tooltip] = LOOKS[one.look];
        one.block.classList.add(one.look);
        one.block.setAttribute('aria-description', says);
        if (tooltip !== undefined) one.block.setAttribute('title', tooltip);
        done.marked.push(one.block);
        break;
      }
      case 'box':
        one.box.classList.add(BOX);
        done.boxes.push(one.box);
        break;
      case 'remove': {
        const piece = asRemoved(one.block.cloneNode(true) as Element);
        one.from.insertBefore(piece, one.before);
        done.pieces.push(piece);
        done.marked.push(piece);
        break;
      }
      case 'words':
        for (const piece of putWords(one.old, one.now, one.edits)) {
          done.pieces.push(piece);
          if (isGoneBlock(piece)) done.marked.push(piece);
        }
        done.added.push({ leaf: one.now, edits: one.edits });
        break;
      case 'diagram': {
        const note = document.createElement('div');
        note.className = CHANGE_NOTE_CLASS;
        note.textContent = 'The diagram changed. Source shows how.';
        one.pre.insertBefore(note, one.pre.querySelector(':scope > code'));
        done.pieces.push(note);
      }
    }
  }
  // The arrows go down the page.
  done.marked.sort((a, b) => (a.compareDocumentPosition(b) & Node.DOCUMENT_POSITION_FOLLOWING ? -1 : 1));
  // Once all old words are in, which would push the ends of a range apart.
  for (const { leaf, edits } of done.added) done.ranges.push(...rangesOf(leaf, edits));
}

/** A run of text in an item: what stands between two of its blocks, or between one and an end. */
interface Run {
  first: ChildNode;
  last: ChildNode;
  /** How many words' texts, images, line breaks and task boxes it has. */
  size: number;
  /** Of each text and box, how many of those stand before it, whether it is one, and where its words start and end. */
  places: Map<Node, { before: number; counts: boolean; from: number; to: number }>;
}

/** The runs of an item. Each is read once, before old words are put in it. */
class Runs {
  private readonly read = new Map<Node, Run>();
  constructor(private readonly item: Element) {}

  /**
   * The run that a place is in, and whether that is at its start, at its end or inside. A block stands only before or after a whole run,
   * with its links and images, never in it: one from a place inside goes to its end.
   */
  around(at: Node, offset: number): { side: 'start' | 'end' | 'inside'; run: Run } {
    let top = at;
    while (top.parentNode !== this.item) top = top.parentNode!;
    const run = this.read.get(top) ?? this.readRun(top as ChildNode);
    const { before, counts, from, to } = run.places.get(at)!;
    if (before === 0 && !isTask(at) && offset <= from) return { side: 'start', run };
    const isLast = before + (counts ? 1 : 0) === run.size;
    return { side: isLast && offset >= to ? 'end' : 'inside', run };
  }

  /** The text at the place was cut, and the rest of it is a node of its own. */
  cut(at: Node, rest: Text): void {
    const run = this.read.get(at);
    if (run?.last === at) run.last = rest;
  }

  private readRun(top: ChildNode): Run {
    let start = top;
    while (start.previousSibling !== null && !isBlock(start.previousSibling)) start = start.previousSibling;
    const run: Run = { first: top, last: top, size: 0, places: new Map() };
    const visit = (node: Node): void => {
      if (isBeside(node)) return;
      if (node instanceof Text) {
        const from = node.data.search(/\S/);
        run.places.set(node, {
          before: run.size, counts: from >= 0, from: from < 0 ? node.length : from, to: node.data.trimEnd().length,
        });
        if (from >= 0) run.size += 1;
      } else if (isTask(node) || node.firstChild === null) {
        // It has no words: the place in it is after it.
        run.places.set(node, { before: run.size, counts: true, from: 0, to: 0 });
        run.size += 1;
      } else node.childNodes.forEach(visit);
    };
    let own = false;
    // A paragraph is a run by itself.
    for (let node: ChildNode | null = start; node !== null && (node === top || !isBlock(node)); node = node.nextSibling) {
      if (isBeside(node)) continue;
      if (!own) run.first = node;
      own = true;
      run.last = node;
      this.read.set(node, run);
      visit(node);
    }
    return run;
  }
}

/** Puts the old words before the new ones. From the last to the first, so that each place is still where it was. */
function putWords(old: Leaf, now: Leaf, edits: readonly Edit[]): Element[] {
  const [oldPlaces, places] = [new Places(old), new Places(now)];
  const paragraph = now.between === undefined;
  const runs = new Runs(paragraph ? now.block.parentElement! : now.block);
  const pieces: Element[] = [];
  for (const { at, start, end, gone: blocks = [] } of [...edits].reverse()) {
    /** What is gone, in its order. */
    const all: Element[] = [];
    const put = (from: number, to: number): void => {
      for (const { block, start: place } of blocks) if (place >= from && place < to) all.push(asRemoved(block.cloneNode(true) as Element));
    };
    // Never the block that parts two texts, which is compared on its own.
    for (const part of start === end ? [] : oldPlaces.within(start, end)) {
      put(...part);
      const gone = document.createElement('del');
      const words = copyWords(oldPlaces, old.block, ...part);
      if (now.code) gone.textContent = (words.textContent ?? '').replace(/\n$/, '');
      else gone.append(words);
      all.push(asRemoved(gone));
    }
    put(end, Infinity);
    if (all.length === 0) continue;
    pieces.push(...all);
    const place = places.at(at);
    const after = now.between?.[0];
    if (place === null && after) {
      // That side of the block had words and has none now.
      after.after(...all);
      continue;
    }
    // Only a text without words needs it.
    const box = place !== null || now.code ? undefined : childrenOf(now.block).find(isTask);
    let words = all;
    if (blocks.length > 0) {
      const [node, offset] = place ?? [box, 0];
      if (node === undefined) {
        if (paragraph) now.block.before(...all.filter(isGoneBlock));
        now.block.prepend(...(paragraph ? all.filter((piece) => !isGoneBlock(piece)) : all));
        continue;
      }
      const { side, run } = runs.around(node, offset);
      const { first, last } = run;
      if (!paragraph && side !== 'inside') {
        if (side === 'start') {
          first.before(...all);
          run.first = all[0]!;
        }
        else last.after(...all);
        continue;
      }
      // An item's paragraph is a block of its own, and its old words stay in it.
      const word = side === 'start' ? all.findIndex((piece) => !isGoneBlock(piece)) : 0;
      const ahead = word < 0 ? all.length : word;
      first.before(...all.slice(0, ahead));
      last.after(...all.slice(ahead).filter(isGoneBlock));
      words = all.filter((piece) => !isGoneBlock(piece));
      if (words.length === 0) continue;
    }
    if (place === null) {
      if (box === undefined) (now.code ? now.block.querySelector('code') ?? now.block : now.block).prepend(...words);
      else box.after(...words);
      continue;
    }
    const [node, offset] = place;
    if (offset === 0) {
      // Before the markup of the new words, not in it.
      let first: ChildNode = node;
      while (!now.code && first.parentElement !== now.block && first.previousSibling === null) first = first.parentElement!;
      first.before(...words);
    } else if (offset === node.length) {
      // After the markup of the words before, not in it.
      let last: ChildNode = node;
      while (!now.code && last.parentElement !== now.block && last.nextSibling === null) last = last.parentElement!;
      last.after(...words);
    } else {
      const rest = node.splitText(offset);
      rest.before(...words);
      runs.cut(node, rest);
    }
  }
  // A link's name is what it says now. The block's own description says that it changed.
  for (const piece of pieces) if (piece.closest('a') !== null) piece.setAttribute('aria-hidden', 'true');
  return pieces;
}

/** The new words, without the white space after them. */
function rangesOf(leaf: Leaf, edits: readonly Edit[]): AbstractRange[] {
  const places = new Places(leaf);
  const text = places.texts.map((node) => node.data).join('');
  return edits.flatMap(({ at, added }) => places.within(at, at + added)).flatMap(([at, end]) => {
    const size = text.slice(at, end).trimEnd().length;
    if (size === 0) return [];
    const [[startContainer, startOffset], [endContainer, endOffset]] = [places.at(at, true)!, places.at(at + size)!];
    // A range that follows the document's changes would make each of them slower.
    return [new StaticRange({ startContainer, startOffset, endContainer, endOffset })];
  });
}

function takeBack({ marked, boxes, pieces }: Done): void {
  const parents = new Set(pieces.map((piece) => piece.parentElement));
  for (const piece of pieces) piece.remove();
  // The texts they stood between are one again.
  for (const parent of parents) parent?.normalize();
  for (const block of marked) {
    block.classList.remove(NEW, EDIT, FORMAT);
    block.removeAttribute('aria-description');
    block.removeAttribute('title');
  }
  for (const box of boxes) box.classList.remove(BOX);
}
