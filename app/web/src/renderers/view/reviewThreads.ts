/** Where the threads of a diff's reviewers are drawn, and what they add up to. No words of theirs are read here. */
import type { BoundDiff, BoundNode, BoundThread } from './binder';
import { parsedFile } from './diffList';
import { QUOTE_ON_CARD, sideLines } from './diffComments';
import type { PlacedCard } from './diffComments';
import type { DiffFile, Side } from './diffModel';

/** A thread under the last line it is on. */
export interface PlacedThread {
  thread: BoundThread;
  side: Side;
  section: number;
  end: number;
}

/** A thread at the top of its file. */
export interface ListedThread {
  thread: BoundThread;
  /**
   * `file`: it is on the whole file. `hidden`: its line isn't in the diff as drawn, or has another text.
   * `local`: what it was written on isn't found once in the local changes.
   */
  why: 'outdated' | 'file' | 'hidden' | 'local';
}

/** The threads of one file, both in the order they were started. */
export interface FileThreads {
  placed: readonly PlacedThread[];
  listed: readonly ListedThread[];
  /** Those not resolved, outdated or not. */
  open: number;
  /** All that are drawn. */
  total: number;
}

const NONE: FileThreads = { placed: [], listed: [], open: 0, total: 0 };

/** The file's lines on one side by number, each with its section. A repeated number has several. */
function linesOf(file: DiffFile, side: Side): Map<number, { section: number; text: string }[]> {
  const lines = new Map<number, { section: number; text: string }[]>();
  for (const [section, { hunks }] of file.sections.entries()) {
    for (const { line } of hunks.flatMap((hunk) => sideLines(hunk, side))) {
      if (line.n === null) continue;
      lines.set(line.n, [...lines.get(line.n) ?? [], { section, text: line.text }]);
    }
  }
  return lines;
}

const bare = (text: string): string => text.replace(/\r$/, '');

const placedIn = new WeakMap<BoundDiff, FileThreads>();

/**
 * Where the thread's whole quote is on its side of the local changes, if it is there exactly once.
 * The pull request's line numbers say nothing here, and in a file that is cut off the quote may be
 * again in what isn't shown.
 */
function findQuote(node: BoundDiff, { side, was }: BoundThread): { section: number; start: number; end: number } | null {
  const quoted = was?.lines ?? [];
  if (node.truncated === true || quoted.some(({ cut }) => cut) || quoted.every(({ text }) => text.trim() === '')) return null;
  let found: { section: number; start: number; end: number } | null = null;
  for (const [section, { hunks }] of parsedFile(node).sections.entries()) {
    for (const hunk of hunks) {
      const lines = sideLines(hunk, side);
      for (let from = 0; from + quoted.length <= lines.length; from += 1) {
        if (!quoted.every(({ text }, at) => bare(lines[from + at]!.line.text) === bare(text))) continue;
        const [start, end] = [lines[from]!.line.n, lines[from + quoted.length - 1]!.line.n];
        if (found !== null || start === null || end === null) return null;
        found = { section, start, end };
      }
    }
  }
  return found;
}

/**
 * Where each thread of the file goes. One is under its line only if the line drawn there still has
 * the text it was written on: the threads and the diff are asked for one after the other, and a push
 * can come between. Parses the file, unless every thread is listed whatever it says.
 */
export function placeThreads(node: BoundDiff): FileThreads {
  const items = node.threads?.items ?? [];
  if (items.length === 0) return NONE;
  let found = placedIn.get(node);
  if (found !== undefined) return found;
  const placed: PlacedThread[] = [];
  const listed: ListedThread[] = [];
  const sides = new Map<Side, ReturnType<typeof linesOf>>();
  for (const thread of items) {
    const { side, end, was, outdated } = thread;
    if (node.threads?.local !== undefined) {
      const at = was === undefined ? null : findQuote(node, thread);
      if (at === null) listed.push({ thread, why: was === undefined ? 'file' : 'local' });
      else {
        // Numbered as the lines it was found on, which is what a comment on it is for.
        const here = { ...thread, start: at.start, end: at.end, was: { ...was!, start: at.start, end: at.end } };
        placed.push({ thread: here, side, section: at.section, end: at.end });
      }
      continue;
    }
    if (outdated || end === undefined) {
      listed.push({ thread, why: outdated ? 'outdated' : 'file' });
      continue;
    }
    let lines = sides.get(side);
    if (lines === undefined) sides.set(side, lines = linesOf(parsedFile(node), side));
    const last = was?.lines.at(-1);
    const at = last === undefined ? undefined : lines.get(end)?.find(({ text }) => (
      last.cut ? text.startsWith(bare(last.text)) : bare(text) === bare(last.text)));
    if (at === undefined) listed.push({ thread, why: 'hidden' });
    else placed.push({ thread, side, section: at.section, end });
  }
  found = { placed, listed, open: openThreads(node), total: items.length };
  placedIn.set(node, found);
  return found;
}

/** How many of the file's threads aren't resolved. Nothing is parsed. */
export const openThreads = (node: BoundDiff): number =>
  node.threads?.items.reduce((count, { resolved }) => count + (resolved ? 0 : 1), 0) ?? 0;

/** The file's threads that its record had no room for. */
export const leftOut = (node: BoundDiff): number => Math.max(0, (node.threads?.total ?? 0) - (node.threads?.items.length ?? 0));

/** What a file says of its open threads. */
export const reviewsLabel = (open: number): string | undefined =>
  (open === 0 ? undefined : `${open} open review ${open === 1 ? 'thread' : 'threads'}`);

/** A line, or a file that isn't folded, says how many threads it has. */
export const threadsLabel = (count: number): string | undefined =>
  (count === 0 ? undefined : `${count} review ${count === 1 ? 'thread' : 'threads'}`);

/** The links of the threads of these files: the same set for as long as they are the same. */
export function threadLinks(files: readonly (BoundDiff | null)[], before: ReadonlySet<string>): ReadonlySet<string> {
  const links = new Set(files.flatMap((file) => file?.threads?.items.map(({ url }) => url) ?? []));
  return links.size === before.size && [...links].every((link) => before.has(link)) ? before : links;
}

/** What is under one line, or at the top of a file: each thread with the user's comments made from it, then the others. */
export function inOrder<T extends { thread: BoundThread }>(
  threads: readonly T[], cards: readonly PlacedCard[],
): [ofThreads: (T | PlacedCard)[], others: PlacedCard[]] {
  const from = (link: string) => cards.filter(({ card }) => card.anchor.about?.url === link);
  const links = new Set(threads.map(({ thread }) => thread.url));
  return [threads.flatMap((each) => [each, ...from(each.thread.url)]),
    cards.filter(({ card }) => !links.has(card.anchor.about?.url ?? ''))];
}

const versions = new WeakMap<BoundThread, number>();
let version = 0;

/** Names a placed thread, for as long as neither it nor its place changes. */
export function threadKey({ thread, side, section, end }: PlacedThread): string {
  let own = versions.get(thread);
  if (own === undefined) versions.set(thread, own = version += 1);
  return `r${own}${side}${section}:${end}`;
}

/** The lines a text takes in a card, at most the eight it shows. */
function linesTaken(text: string): number {
  let lines = 0;
  for (const line of text.split('\n', 9)) lines += Math.max(1, Math.ceil(line.length / 80));
  return Math.min(8, lines);
}

/** What a thread takes until it is measured: a line when resolved, else about what it has to say. */
function threadHeight(thread: BoundThread, quoted: boolean): number {
  if (thread.resolved) return 34;
  const [first] = thread.comments;
  const reply = thread.comments.length > 1 ? thread.comments.at(-1) : undefined;
  return 60 + 20 * linesTaken(first?.body_markdown ?? '')
    + (reply === undefined ? 0 : 24 + 20 * linesTaken(reply.body_markdown))
    + (quoted ? 18 * Math.min(QUOTE_ON_CARD, thread.was?.lines.length ?? 0) : 0);
}
export const placedHeight = (threads: readonly PlacedThread[]): number =>
  threads.reduce((sum, { thread }) => sum + threadHeight(thread, false), 0);

/** The same for a file that hasn't been parsed, so what isn't known yet is where each goes. */
export const threadsHeight = (node: BoundDiff): number =>
  (node.threads?.items ?? []).reduce((sum, thread) => sum + threadHeight(thread, thread.outdated), 0)
    + (leftOut(node) > 0 ? 26 : 0);

/** What a file's height is kept by, of its threads. Their words are measured. */
export const threadStates = (node: BoundDiff): unknown => node.threads === undefined ? null : [leftOut(node), node.threads.local,
  node.threads.items.map(({ id, resolved, outdated, comments_total }) => [id, resolved, outdated, comments_total])];

/** What the toolbar says of a diff's threads. */
export interface Reviews {
  open: number;
  loaded: number;
  /** Of everything the diff is of, as far as the loader says. */
  total: number;
  /** A page that is still to load may have more. */
  partial: boolean;
  /** The page the threads are on. */
  url: string | undefined;
}

/** Undefined where there are none. */
export function reviewsOf(files: readonly (BoundDiff | null)[], complete: boolean): Reviews | undefined {
  let open = 0;
  let loaded = 0;
  let here = 0;
  let all: { total: number; loaded: number } | undefined;
  let url: string | undefined;
  for (const file of files) {
    if (file?.threads === undefined) continue;
    open += openThreads(file);
    loaded += file.threads.items.length;
    here += file.threads.total;
    // Each page asks again, and the last answer is the newest.
    all = file.threads.all ?? all;
    url ??= file.threads.items[0]?.url;
  }
  const total = Math.max(all?.total ?? 0, here);
  if (total === 0) return undefined;
  return {
    open, total, partial: !complete, url: url?.replace(/#.*$/s, ''),
    loaded: complete ? loaded : Math.max(loaded, all?.loaded ?? 0),
  };
}

/** The threads of another diff of these files, by path. */
function threadsByPath(tree: BoundNode | null): Map<string, BoundDiff> {
  const files = new Map<string, BoundDiff>();
  if (tree?.node !== 'list') return files;
  for (const { item } of tree.items) {
    if (item.node === 'diff' && item.path && item.threads !== undefined && item.threads.items.length > 0
      && !files.has(item.path)) files.set(item.path, item);
  }
  return files;
}

/**
 * The local changes with the reviewers' threads of the branch's pull request on their files. A file
 * with threads and no local change gets an entry of its own after them. `complete`: every file that
 * changed is in `tree`, so one that isn't there didn't change. A View that draws anything but a list
 * of diffs is left as it is.
 */
export function joinReviews(tree: BoundNode | null, reviews: BoundNode | null, complete: boolean): BoundNode | null {
  const left = threadsByPath(reviews);
  if (left.size === 0 || (tree !== null && tree.node !== 'list' && tree.node !== 'empty')) return tree;
  const own = tree?.node === 'list' ? tree.items : [];
  if (!own.every(({ item }) => item.node === 'diff')) return tree;
  const items = own.map((entry) => {
    const item = entry.item as BoundDiff;
    const found = item.path ? left.get(item.path) : undefined;
    if (found === undefined) return entry;
    left.delete(item.path!);
    return { ...entry, item: { ...item, threads: { ...found.threads!, local: {} } } };
  });
  for (const [path, { threads }] of left) {
    items.push({
      at: `/reviews${items.length}`,
      item: { node: 'diff', patch: '', path, threads: { ...threads!, local: { absent: complete ? 'unchanged' : 'unseen' } } },
    });
  }
  return { node: 'list', paging: tree?.node === 'list' ? tree.paging : 'button', items };
}
