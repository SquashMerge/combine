/**
 * Comments on a passage of an issue's or a pull request's text (#515): which text a passage is in, and
 * where that is in what a panel shows now. A text is known by its source's own ID alone. One without an
 * ID, or with one that another has too, takes no comment, and no comment is ever placed in it.
 */
import { startOf, typedLink, utf8Bytes } from './commentPrompt';
import { type DiffSubject, type ItemText, type PassageAnchor, sameText, type TextName } from './panelThreads';
import { type DrawnNote, type PassageRange, placeWords } from './passage';

/** The limits the daemon holds a text's names to. */
const ID_MAX_BYTES = 512;
const AUTHOR_MAX_BYTES = 100;

/** The texts of the record a panel shows, in the order they are drawn. */
export interface DrawnTexts {
  type: 'texts';
  /** The selection the record was loaded for. */
  subject: DiffSubject;
  texts: readonly (Pick<TextName, 'part' | 'id'> & {
    /** `null` when it takes no comment: it can't be told from another, or its lines aren't known. */
    note: DrawnNote | null;
  })[];
  complete: TextCoverage;
}

/** Whether the record has all of the source's comments, and all of its reviews. */
export interface TextCoverage {
  comment: boolean;
  review: boolean;
}

export type ItemPlace =
  /** `text`: which one of the drawn texts. */
  | ({ at: 'found' | 'changed'; text: number } & PassageRange)
  | { at: 'lost'; text: number }
  /** Its text is no longer in the record, or that isn't known. */
  | { at: 'gone' | 'unloaded' }
  | { at: 'other' };

/** Whether a text can be told from every other one: by its ID, or as the only description. */
export function isKnown(text: Pick<TextName, 'part' | 'id'>, texts: readonly Pick<TextName, 'part' | 'id'>[]): boolean {
  const named = text.part === 'description' ? text.id === null
    : text.id !== null && text.id !== '' && utf8Bytes(text.id) <= ID_MAX_BYTES;
  return named && texts.filter((other) => sameText(other, text)).length === 1;
}

/** What a comment keeps of the text it is in. The daemon refuses a longer name, and another link. */
export function itemText(subject: DiffSubject, { part, id, author, url }: TextName): ItemText {
  return {
    subject, part, id, author: author === null ? null : startOf(author, AUTHOR_MAX_BYTES) || null,
    url: typedLink(url, true) === null ? null : url,
  };
}

/** Where a passage is, looked for in its own text and in no other, even one with the same words. */
export function placeInTexts(anchor: PassageAnchor, { subject, texts, complete }: DrawnTexts): ItemPlace {
  const { of } = anchor;
  if (of === undefined || of.subject.id !== subject.id) return { at: 'other' };
  const at = texts.findIndex((text) => sameText(text, of));
  if (at < 0) {
    // One without an ID may be it.
    const unnamed = of.part !== 'description' && texts.some(({ part, id }) => part === of.part && (id === null || id === ''));
    return { at: of.part === 'description' || (complete[of.part] && !unnamed) ? 'gone' : 'unloaded' };
  }
  const { note } = texts[at]!;
  if (note === null || !isKnown(of, texts)) return { at: 'unloaded' };
  return { ...placeWords(anchor, note), text: at };
}

const list = (value: unknown): readonly unknown[] | null => (Array.isArray(value) ? value : null);

/** What a detail record says of the comments and the reviews it leaves out. Nothing said is not known. */
export function coverageOf(type: string, record: unknown): TextCoverage {
  const r = (typeof record === 'object' && record !== null ? record : {}) as Record<string, unknown>;
  switch (type) {
    case 'combine/issue_detail@1':
      return { comment: r['comments_coverage'] === 'All comments shown', review: false };
    case 'combine/pull_request_detail@1':
      return {
        comment: list(r['comments']) !== null && r['comments_total'] == null,
        review: list(r['reviews']) !== null && r['reviews_total'] == null,
      };
    default:
      return { comment: false, review: false };
  }
}
