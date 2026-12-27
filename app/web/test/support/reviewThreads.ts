import type { BoundThread } from '../../src/renderers/view/binder';
import { DIFF } from './diffPanel';

/** A list of diffs whose files can carry review threads. */
export const REVIEWED = { node: 'list', item: { ...DIFF, threads: '/threads' } };

export type Comment = BoundThread['comments'][number];

export const said = (author: string, body_markdown: string, over: Partial<Comment> = {}): Comment => ({
  author, created_at: '2026-01-02T03:04:05Z', url: `https://example.com/pull/12#${author}`, body_markdown,
  cut: false, hidden: false, ...over,
});

/** The text of a made-up file's line (`diffPanel.patch`) on a side. */
const lineText = (n: number, side: 'old' | 'new') => (n % 10 === 5 ? `${side} ${n}` : `line ${n}`);

/** A thread on lines of a made-up file, by its ID. */
export function thread(id: string, end: number, over: Partial<BoundThread> = {}): BoundThread {
  const { start = end, side = 'new' } = over;
  const comments = over.comments ?? [said('alice', `Words of ${id}.`)];
  return {
    id, url: `https://example.com/pull/12#${id}`, side, start, end, resolved: false, outdated: false, comments,
    was: { start, end, lines: Array.from({ length: end - start + 1 }, (_, at) => ({ text: lineText(start + at, side), changed: false, cut: false })) },
    comments_total: comments.length, ...over,
  };
}

/** The same thread with no line now: outdated, or on the whole file. */
export function unplaced(id: string, over: Partial<BoundThread> = {}): BoundThread {
  const { start: _start, end: _end, ...rest } = thread(id, 7, over);
  return rest;
}

export const reviewed = <T extends object>(file: T, items: readonly BoundThread[], all?: { total: number; loaded: number }, total = items.length) =>
  ({ ...file, threads: { items, total, ...(all === undefined ? {} : { all }) } });

/** A record that is there only for its threads, as the loader writes one. */
export const absent = (path: string, items: readonly BoundThread[]) =>
  reviewed({ path, status: 'Modified', additions: 0, deletions: 0, patch: '' }, items);
