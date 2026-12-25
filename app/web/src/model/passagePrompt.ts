/**
 * What an agent gets of a comment on a passage of a panel's Markdown, or on a part of a diagram. The
 * daemon writes it by the same rules (`core/threads.rs`); `test/fixtures/diff-quotes.json` holds both to one text.
 */
import { QUOTE_MAX_BYTES, quotedLines, utf8Bytes } from './commentPrompt';
import { type PartAnchor, type PassageAnchor, quotedPath } from './panelThreads';

/** The most the line with a passage's two neighbours takes. */
const NEIGHBOURS_MAX_BYTES = 512;

/** Where the comment points, for a program that does or doesn't call skills with `$`. */
export function drawnPlace(anchor: PassageAnchor | PartAnchor, skills: boolean): string {
  const lost = (what: string) =>
    (anchor.lost ? `, as it was when the user wrote this; the ${what} has changed since` : '');
  if (anchor.type === 'part') {
    return `${anchor.kind} ${quotedPath(anchor.id, skills)} of the diagram${lost('diagram')}`;
  }
  const { file, start, end } = anchor;
  return `${file === null ? "the panel's Markdown source" : quotedPath(file, skills)}, ${
    start === end ? `line ${start}` : `lines ${start}-${end}`}${lost('text')}`;
}

/** The lines of a comment before the user's own words: where it points, and what it quotes. */
export function drawnComment(anchor: PassageAnchor | PartAnchor, skills: boolean): string[] {
  const place = `A comment on ${drawnPlace(anchor, skills)}`;
  if (anchor.type === 'part' && anchor.text === '') return [`${place}:`];
  const quote = quotedLines('| ', '\n| ', anchor, QUOTE_MAX_BYTES, skills)!;
  if (anchor.type === 'part') return [`${place}, with the label:`, ...quote.split('\n')];
  const around = neighbours(anchor, skills);
  // The text around it is typed only where there is room for all of it.
  const room = around !== null && utf8Bytes(around) < NEIGHBOURS_MAX_BYTES
    && utf8Bytes(quote) + utf8Bytes(around) + 2 <= QUOTE_MAX_BYTES;
  return [`${place}:`, ...quote.split('\n'), ...(room ? [around] : [])];
}

function neighbours({ before, after }: PassageAnchor, skills: boolean): string | null {
  if (before === '' && after === '') return null;
  if (after === '') return `| (after ${quotedPath(before, skills)})`;
  if (before === '') return `| (before ${quotedPath(after, skills)})`;
  return `| (between ${quotedPath(before, skills)} and ${quotedPath(after, skills)})`;
}
