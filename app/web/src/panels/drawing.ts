import { type DrawnDiagram, type DrawnNote, passageAt, placePassage, trimmed } from '../model/passage';
import type { BlockLines } from '../model/render';
import type { CommentAnchor, PassageAnchor } from '../model/panelThreads';
import { boxOf, coverOf, FIGURE_CLASS } from './figure';
import { type DrawnText, drawnText, noteOf, rangeOf } from './findInText';
import { revealRange } from './revealRange';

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
  readonly what: 'document' | 'diagram';
  /** What comments are placed in; `null` when that isn't known. */
  readonly drawn: DrawnNote | DrawnDiagram | null;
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

/** One drawn revision of a Markdown document. Its text is read when first needed: a big document's takes a moment. */
export class MarkdownDrawing implements Drawing {
  readonly what = 'document';
  private read: DrawnText | undefined;
  private asNote: DrawnNote | null | undefined;
  private readonly figures: HTMLCollectionOf<Element>;

  constructor(
    /** The drawn document. It stays the same element through its revisions. */
    readonly root: Element,
    private readonly lines: readonly BlockLines[],
    /** The project file it shows; `null` for the panel's own text. */
    readonly file: string | null,
    readonly revision: string,
  ) {
    this.figures = root.getElementsByClassName(FIGURE_CLASS);
  }

  get key(): string {
    return `${this.file ?? ''}\n${this.revision}`;
  }

  get text(): DrawnText {
    return this.read ??= drawnText(this.root);
  }

  /** The document as comments are placed in it; `null` when its source lines aren't known. */
  get drawn(): DrawnNote | null {
    return this.asNote === undefined ? (this.asNote = noteOf(this.text, this.root, this.lines, this.file)) : this.asNote;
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

  find(anchor: CommentAnchor): Spot | null {
    if (anchor.type !== 'passage' || this.drawn === null) return null;
    const place = placePassage(anchor, this.drawn);
    if (!('first' in place)) return null;
    const { start, end, first, last } = place;
    const top = () => this.boxAt(start);
    return {
      name: first === last ? `line ${first}` : `lines ${first}–${last}`,
      changed: place.at === 'changed',
      now: null,
      top,
      // The end of one kept only by its start may be pages away.
      bottom: () => (anchor.cut ? null : this.boxAt(Math.max(start, end - 1)))?.bottom ?? top()?.bottom ?? null,
      ranges: () => (start < end ? [rangeOf(this.text, start, end)] : []),
      boxes: () => this.covers().filter(({ from, to }) => start < to && end > from).map(({ pre }) => insideOf(pre)),
      reveal: (scroller) => {
        const range = this.character(start);
        if (range !== null) revealRange(range, scroller);
      },
    };
  }
}
