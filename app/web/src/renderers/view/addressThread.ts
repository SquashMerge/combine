/** What handing a reviewer's thread to an agent takes along: the lines it is on, and what was written in it. */
import { typedLink } from '../../model/commentPrompt';
import type { AboutThread, DiffAnchor, DiffSubject, QuotedLine, Said } from '../../model/panelThreads';
import type { BoundDiff, BoundThread } from './binder';
import { quote, QUOTE_LINES, sideLines, startOf, UNTOLD } from './diffComments';
import { parsedFile } from './diffList';

/** What the host takes of a thread: an author's name, and both texts together. */
const AUTHOR_BYTES = 100;
const TEXTS_BYTES = 2_000;

/**
 * The thread's first comment and its latest, but for what the project hid. The latest is cut first,
 * and goes when nothing of it fits. Null when every comment is hidden.
 */
export function aboutThread({ url, comments, comments_total: total }: BoundThread): AboutThread | null {
  const shown = comments.filter(({ hidden }) => !hidden);
  const said: Said[] = [];
  let room = TEXTS_BYTES;
  for (const { author, body_markdown: body, cut } of [...shown.slice(0, 1), ...shown.slice(1).slice(-1)]) {
    const text = startOf(body, room);
    if (text === '' && body !== '') break;
    room -= new TextEncoder().encode(text).length;
    said.push({ author: startOf(author, AUTHOR_BYTES) || 'unknown', text, cut: cut || text !== body });
  }
  return said.length === 0 ? null
    : { url: typedLink(url, true) === null ? null : url, said, left: Math.max(0, total - said.length) };
}

/** The last of these lines that a quote holds whole, so that the line a thread is on is always in it. */
function lastLines<T extends Omit<QuotedLine, 'cut'>>(lines: readonly T[]): T[] {
  let kept = lines.slice(-QUOTE_LINES);
  while (quote(kept).length < kept.length) kept = kept.slice(1);
  return kept;
}

/**
 * The lines a comment on the thread is for. `section` is where the thread is under its last line, and
 * null where it is listed at the top of its file: then they are the lines it was written on, of no
 * version. Null where there is nothing to hand over, as on a whole file.
 */
export function threadAnchor(
  node: BoundDiff, thread: BoundThread, section: number | null, subject: DiffSubject | null,
): DiffAnchor | null {
  const about = aboutThread(thread);
  const { side, start, end, was } = thread;
  if (!node.path || about === null) return null;
  const on = { type: 'diff', path: node.path, side, subject, lost: false, about } as const;
  if (section === null) {
    if (was === undefined) return null;
    // A quote can't have more lines than there are up to its last.
    const lines = lastLines(was.lines.slice(-was.end));
    return { ...on, section: 0, start: was.end - lines.length + 1, end: was.end, blob: null, lines: quote(lines) };
  }
  const of = parsedFile(node).sections[section];
  if (of === undefined || end === undefined) return null;
  for (const hunk of of.hunks) {
    const lines = sideLines(hunk, side);
    const last = lines.findIndex(({ line }) => line.n === end);
    if (last === -1) continue;
    // One from the other side covers as many lines as it was written on.
    const count = start === undefined ? was?.lines.length ?? 1 : end - start + 1;
    const kept = lastLines(lines.slice(Math.max(0, last + 1 - count), last + 1)
      .map(({ line, changed }) => ({ text: line.text, changed })));
    // Told from a listed thread's, also once it is stored: this one has a line.
    const blob = side === 'new' ? of.newId : of.oldId ?? (of.newId === null ? null : UNTOLD);
    return { ...on, section, start: end - kept.length + 1, end, blob, lines: quote(kept) };
  }
  return null;
}
