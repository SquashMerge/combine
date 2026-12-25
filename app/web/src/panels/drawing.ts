import type { DrawnNote } from '../model/passage';
import type { BlockLines } from '../model/render';
import { type DrawnText, drawnText, noteOf } from './findInText';

/** One drawn revision of a Markdown document. Its text is read when first needed: a big document's takes a moment. */
export class MarkdownDrawing {
  private read: DrawnText | undefined;
  private asNote: DrawnNote | null | undefined;

  constructor(
    /** The drawn document. It stays the same element through its revisions. */
    readonly root: Element,
    private readonly lines: readonly BlockLines[],
    /** The project file it shows; `null` for the panel's own text. */
    readonly file: string | null,
    readonly revision: string,
  ) {}

  get text(): DrawnText {
    return this.read ??= drawnText(this.root);
  }

  /** The document as comments are placed in it; `null` when its source lines aren't known. */
  get note(): DrawnNote | null {
    return this.asNote === undefined ? (this.asNote = noteOf(this.text, this.root, this.lines, this.file)) : this.asNote;
  }
}
