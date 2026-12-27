/**
 * What an agent gets of a comment on a passage of a Markdown text, or on a part of a diagram. The
 * daemon writes it by the same rules (`core/threads.rs`); `test/fixtures/diff-quotes.json` holds both to one text.
 */
import { QUOTE_MAX_BYTES, quotedLabel, quotedLines, typedLink, utf8Bytes } from './commentPrompt';
import { type ItemText, type PartAnchor, type PassageAnchor, quotedPath } from './panelThreads';

/** The most the line with a passage's two neighbours takes. */
const NEIGHBOURS_MAX_BYTES = 512;

/** Where the comment points, for a program that does or doesn't call skills with `$`. */
export function drawnPlace(anchor: PassageAnchor | PartAnchor, skills: boolean): string {
  const lost = (what: string) =>
    (anchor.lost ? `, as it was when the user wrote this; the ${what} has changed since` : '');
  if (anchor.type === 'part') {
    const diagram = anchor.note === undefined ? 'diagram' : `Mermaid diagram in ${sourceLines(anchor.note, skills)}`;
    return `${anchor.kind} ${quotedPath(anchor.id, skills)} of the ${diagram}${lost('diagram')}`;
  }
  return `${anchor.of === undefined ? sourceLines(anchor, skills) : textPlace(anchor.of, skills)}${lost('text')}`;
}

/** Which text of a record. Its lines are of no use to an agent, which hasn't got them. */
function textPlace({ subject: { label }, part }: ItemText, skills: boolean): string {
  const [text, joint] = part === 'description' ? ['the description', 'of'] : [`a ${part}`, 'on'];
  return `a passage of ${text}${label === '' ? '' : ` ${joint} ${quotedLabel(label, skills)}`}`;
}

const sourceLines = ({ file, start, end }: Pick<PassageAnchor, 'file' | 'start' | 'end'>, skills: boolean): string =>
  `${file === null ? "the panel's Markdown source" : quotedPath(file, skills)}, ${
    start === end ? `line ${start}` : `lines ${start}-${end}`}`;

/** The lines of a comment before the user's own words: where it points, and what it quotes. */
export function drawnComment(anchor: PassageAnchor | PartAnchor, skills: boolean, on = 'A comment on'): string[] {
  const place = `${on} ${drawnPlace(anchor, skills)}`;
  const relabelled = anchor.type === 'part' && !anchor.lost && anchor.note?.relabelled === true;
  if (anchor.type === 'part' && anchor.text === '') {
    return [`${place}${relabelled ? ', which had no label when the user wrote this and has one now' : ''}:`];
  }
  const of = anchor.type === 'passage' ? anchor.of : undefined;
  const link = of === undefined ? null : typedLink(of.url, skills);
  const above = link === null ? '' : `| ${link}\n`;
  const [start, next] = of?.author == null ? ['| ', '\n| '] : [`| ${quotedLabel(of.author, skills)}: `, '\n| > '];
  const quote = above + quotedLines(start, next, anchor, QUOTE_MAX_BYTES - utf8Bytes(above), skills)!;
  if (anchor.type === 'part') return [`${place}${relabelled ? ', which had this label when the user wrote this and has another now' : ', with the label'}:`, ...quote.split('\n')];
  const around = neighbours(anchor, skills);
  // The text around it is typed only where there is room for all of it.
  const room = around !== null && utf8Bytes(around) < NEIGHBOURS_MAX_BYTES
    && utf8Bytes(quote) + utf8Bytes(around) + 2 <= QUOTE_MAX_BYTES;
  const says = of === undefined ? ':' : link === null ? '. What its author wrote:' : '. Its link, and what its author wrote:';
  return [`${place}${says}`, ...quote.split('\n'), ...(room ? [around] : [])];
}

function neighbours({ before, after }: PassageAnchor, skills: boolean): string | null {
  if (before === '' && after === '') return null;
  if (after === '') return `| (after ${quotedPath(before, skills)})`;
  if (before === '') return `| (before ${quotedPath(after, skills)})`;
  return `| (between ${quotedPath(before, skills)} and ${quotedPath(after, skills)})`;
}
