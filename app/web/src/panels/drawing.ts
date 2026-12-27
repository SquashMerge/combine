import {
  digest, type DrawnDiagram, type DrawnNote, neighboursOf, noteBlockAt, type NoteDiagram, passageAt, type PassageRange, placePart, placePassage, trimmed,
} from '../model/passage';
import type { DrawnTexts } from '../model/itemTexts';
import type { BlockLines } from '../model/render';
import { type CommentAnchor, linesLabel, lowerFirst, type PartAnchor, type PassageAnchor } from '../model/panelThreads';
import { DiagramDrawing, type Parts, type PickedPart } from './diagramParts';
import { boxOf, coverOf, diagramOf, FIGURE_CLASS, isMermaid, REMOVED_CLASS } from './figure';
import { type DrawnText, drawnText, noteOf, rangeOf } from './findInText';
import { revealBox, revealRange } from './revealRange';

/** Where a comment is in a drawing. What it reads from the page is as the page is then. */
export interface Spot {
  /** What the user knows it by: `line 5`, or `node B, "Retry?"`. */
  readonly name: string;
  /** Other words stand there now, or none. */
  readonly changed: boolean;
  /** What a part of a diagram says now, where that isn't what it said. */
  readonly now: string | null;
  /** Its first line on the page, or all of a part. */
  top(): DOMRect | null;
  /** Where the page is free under it. */
  bottom(): number | null;
  /** Its text, to be tinted. */
  ranges(): Range[];
  /** Its boxes, to be outlined: parts of a diagram, or diagrams that hide text of it. */
  boxes(): DOMRect[];
  reveal(scroller: Element): void;
}

/** What a panel draws that comments can be on. */
export interface Drawing {
  /** The drawn element. */
  readonly root: Element;
  /** What is drawn, and its revision. */
  readonly key: string;
  readonly what: 'document' | 'diagram' | 'record';
  /** What comments are placed in; `null` when that isn't known. */
  readonly drawn: DrawnNote | DrawnDiagram | DrawnTexts | null;
  /** Where the comment is, if that is in this drawing. */
  find(anchor: CommentAnchor): Spot | null;
}

/** The first character drawn at or after `at`, else the last one before it. White space has no place on the page. */
function characterAt(text: string, at: number): readonly [start: number, end: number] | null {
  // By its index: this runs for each comment at each layout, and the text can have megabytes.
  const blank = (i: number) => /\s/.test(text[i]!);
  let from = at;
  while (from < text.length && blank(from)) from += 1;
  if (from >= text.length) for (from = Math.min(at, text.length) - 1; from >= 0 && blank(from);) from -= 1;
  if (from < 0) return null;
  // `at` can be inside a character of two units.
  if (from > 0 && text.codePointAt(from - 1)! > 0xffff) from -= 1;
  return [from, from + (text.codePointAt(from)! > 0xffff ? 2 : 1)];
}

/** A line goes 4 px around its box, and the block is as wide as the document, where the line would be cut off. */
function insideOf(pre: Element): DOMRect {
  const { left, top, width, height } = pre.getBoundingClientRect();
  return new DOMRect(left + 4, top + 4, width - 8, height - 8);
}

/** A Mermaid block of the document, and what was drawn of it when the document was read. */
interface Block {
  pre: Element;
  diagram: DiagramDrawing | null;
}

/** What is in view of `box` in a wide diagram, which scrolls sideways on its own; `null` for nothing. */
function inBox(box: DOMRect, around: Element): DOMRect | null {
  const { left, right } = around.getBoundingClientRect();
  const [from, to] = [Math.max(box.left, left), Math.min(box.right, right)];
  return from < to ? new DOMRect(from, box.top, to - from, box.height) : null;
}

/** By its element, which stays through the revisions that don't change its block, and so do its parts. */
const diagrams = new WeakMap<Element, DiagramDrawing>();
function drawingOf(pre: Element): DiagramDrawing | null {
  const root = diagramOf(pre);
  if (root === null) return null;
  let drawing = diagrams.get(root);
  if (drawing === undefined) diagrams.set(root, drawing = new DiagramDrawing(root, ''));
  return drawing;
}

/** One drawn revision of a Markdown document. Its text is read when first needed: a big document's takes a moment. */
export class MarkdownDrawing implements Drawing, Parts {
  readonly what = 'document';
  private read: DrawnText | undefined;
  private asNote: DrawnNote | null | undefined;
  private readonly figures: HTMLCollectionOf<Element>;
  private readonly blocks: readonly Block[];
  /** How often its diagrams came or went. */
  private turn = 0;

  constructor(
    /** The drawn document. It stays the same element through its revisions. */
    readonly root: Element,
    private readonly lines: readonly BlockLines[],
    /** The project file it shows; `null` for the panel's own text. */
    readonly file: string | null,
    readonly revision: string,
  ) {
    this.figures = root.getElementsByClassName(FIGURE_CLASS);
    this.blocks = [...root.querySelectorAll('pre > code[class]')].filter((code) => isMermaid(code) && code.closest(`.${REMOVED_CLASS}`) === null)
      .map(({ parentElement: pre }) => ({ pre: pre!, diagram: drawingOf(pre!) }));
  }

  get key(): string {
    return `${this.file ?? ''}\n${this.revision}\n${this.turn}`;
  }

  /** The same document with the diagrams it has by now: itself, when they are the same. */
  refreshed(): MarkdownDrawing {
    if (this.blocks.every(({ pre, diagram }) => (diagram?.root ?? null) === diagramOf(pre))) return this;
    const next = new MarkdownDrawing(this.root, this.lines, this.file, this.revision);
    next.read = this.read;
    next.turn = this.turn + 1;
    return next;
  }

  /** The same one, to be read anew: marks came or went, and its texts are other nodes. */
  again(): MarkdownDrawing {
    const next = new MarkdownDrawing(this.root, this.lines, this.file, this.revision);
    // A diagram that came meanwhile is another place for comments.
    next.turn = this.refreshed().turn;
    return next;
  }

  get text(): DrawnText {
    return this.read ??= drawnText(this.root);
  }

  /** The document as comments are placed in it; `null` when its source lines aren't known. */
  get drawn(): DrawnNote | null {
    if (this.asNote !== undefined) return this.asNote;
    const note = noteOf(this.text, this.root, this.lines, this.file);
    return this.asNote = note === null ? null : { ...note, diagrams: this.blocks.map((block) => this.diagramIn(note.text, block)) };
  }

  private diagramIn(text: string, { pre, diagram }: Block): NoteDiagram {
    const [start, to] = this.text.blocks.get(pre)!;
    // The document's last block has no line break after it.
    const [, end] = trimmed(text, start, to);
    const at = [...this.text.blocks.keys()].indexOf(pre);
    const [first, last] = this.lines[at]!;
    return {
      start: first, end: last, hash: digest(text.slice(start, end)), ...neighboursOf(text, start, end),
      parts: diagram?.drawn.parts ?? null,
    };
  }

  /** The diagram the pointer is in. One that shows its source is hidden. */
  private diagramAt(target: EventTarget | null): DiagramDrawing | null {
    if (!(target instanceof Element) || this.figures.length === 0) return null;
    return this.blocks.find(({ pre, diagram }) => diagram !== null && coverOf(target) === pre && diagram.root.contains(target))?.diagram ?? null;
  }

  holds(target: EventTarget | null): boolean {
    return this.diagramAt(target) !== null;
  }

  partAt(target: EventTarget | null): PickedPart | null {
    const diagram = this.drawn === null ? null : this.diagramAt(target);
    const part = diagram?.partAt(target) ?? null;
    return part === null ? null : { ...part, of: diagram! };
  }

  boxOf(part: PickedPart): DOMRect | null {
    const block = this.blocks.find(({ diagram }) => diagram === part.of);
    if (block?.diagram == null || coverOf(block.pre) === null) return null;
    const box = block.diagram.boxOf(part);
    return box === null ? null : inBox(box, block.diagram.root);
  }

  anchorOf(part: PickedPart): PartAnchor | null {
    const at = this.blocks.findIndex(({ diagram }) => diagram === part.of);
    const anchor = at < 0 ? null : this.blocks[at]!.diagram!.anchorOf(part);
    return anchor === null || this.drawn === null ? null : { ...anchor, note: noteBlockAt(this.drawn, at, part) };
  }

  /** The anchor of a part of its text; `null` where nothing can be commented on. */
  anchor(start: number, end: number): PassageAnchor | null {
    return this.drawn === null ? null : passageAt(this.drawn, start, end);
  }

  /** The character at `at` on the page. */
  character(at: number): Range | null {
    const found = characterAt(this.text.plain, at);
    return found === null ? null : rangeOf(this.text, ...found);
  }

  /** The file's line where a piece of the page starts, or, for one that is gone from the text, the line there now. */
  lineOf(place: Element | AbstractRange): number | null {
    const { segments, starts, plain } = this.text;
    const isAfter = ({ node, to }: (typeof segments)[number]): boolean => {
      if (!(place instanceof Element) && place.startContainer === node) return to > place.startOffset;
      const from = place instanceof Element ? place : place.startContainer;
      return (from.compareDocumentPosition(node) & Node.DOCUMENT_POSITION_FOLLOWING) !== 0;
    };
    let [low, high] = [0, segments.length];
    while (low < high) {
      const middle = (low + high) >> 1;
      if (isAfter(segments[middle]!)) high = middle;
      else low = middle + 1;
    }
    const segment = segments[low];
    const into = segment !== undefined && !(place instanceof Element) && place.startContainer === segment.node
      ? Math.max(0, place.startOffset - segment.from) : 0;
    const found = characterAt(plain, segment === undefined ? plain.length : starts[low]! + into);
    return found === null ? null : this.anchor(...found)?.start ?? null;
  }

  /** Where the character at `at` is on the page, or the drawing that hides it. */
  boxAt(at: number): DOMRect | null {
    const found = this.character(at);
    return found === null ? null : boxOf(found);
  }

  /** The drawings that hide source now, and where that is in the text. */
  private covers(): { pre: Element; from: number; to: number }[] {
    return [...this.figures].flatMap((figure) => {
      const pre = coverOf(figure);
      const place = pre === null ? undefined : this.text.blocks.get(pre);
      return pre === null || place === undefined ? [] : [{ pre, from: place[0], to: place[1] }];
    });
  }

  /**
   * What is selected of the text from `start` up to `end`, without the white space and the hidden source
   * at both ends. A triple click above a diagram ends the selection below it.
   */
  selected(start: number, end: number): [start: number, end: number] {
    const covers = this.covers();
    let [from, to] = trimmed(this.text.plain, start, end);
    for (;;) {
      const last = covers.find((cover) => to > cover.from && to <= cover.to);
      const first = covers.find((cover) => from >= cover.from && from < cover.to);
      if (from >= to || (last === undefined && first === undefined)) return [from, Math.max(from, to)];
      [from, to] = trimmed(this.text.plain, first?.to ?? from, Math.max(first?.to ?? from, last?.from ?? to));
    }
  }

  /** A part of one of its diagrams: on the block while that shows its source or isn't drawn. */
  private spotOf(anchor: PartAnchor, note: DrawnNote): Spot | null {
    const place = placePart(anchor, note);
    if (!('diagram' in place) || place.diagram === undefined) return null;
    const { pre, diagram } = this.blocks[place.diagram]!;
    const part = diagram?.spotOf(anchor) ?? null;
    const drawn = () => (part !== null && coverOf(pre) !== null ? part : null);
    const top = () => drawn()?.top() ?? pre.getBoundingClientRect();
    return {
      name: lowerFirst(linesLabel(anchor)),
      changed: false,
      now: part?.now ?? null,
      top,
      bottom: () => drawn()?.bottom() ?? pre.getBoundingClientRect().bottom,
      ranges: () => [],
      boxes: () => drawn()?.boxes().flatMap((box) => inBox(box, diagram!.root) ?? []) ?? [insideOf(pre)],
      reveal: (scroller) => (drawn() === null ? revealBox(pre, top, scroller) : part!.reveal(scroller)),
    };
  }

  find(anchor: CommentAnchor): Spot | null {
    if (this.drawn === null || anchor.type === 'diff') return null;
    if (anchor.type === 'part') return this.spotOf(anchor, this.drawn);
    const place = placePassage(anchor, this.drawn);
    return 'first' in place ? this.spotAt(anchor, place, place.at === 'changed') : null;
  }

  /** A passage that is at `place`. */
  spotAt({ cut }: Pick<PassageAnchor, 'cut'>, { start, end, first, last }: PassageRange, changed: boolean): Spot {
    const top = () => this.boxAt(start);
    return {
      name: first === last ? `line ${first}` : `lines ${first}–${last}`,
      changed,
      now: null,
      top,
      // The end of one kept only by its start may be pages away.
      bottom: () => (cut ? null : this.boxAt(Math.max(start, end - 1)))?.bottom ?? top()?.bottom ?? null,
      ranges: () => (start < end ? [rangeOf(this.text, start, end)] : []),
      boxes: () => this.covers().filter(({ from, to }) => start < to && end > from).map(({ pre }) => insideOf(pre)),
      reveal: (scroller) => {
        const range = this.character(start);
        if (range !== null) revealRange(range, scroller);
      },
    };
  }
}
