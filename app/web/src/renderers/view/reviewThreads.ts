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

/** How far from the pull request's line a quote may be found. */
const NEAR = 20;

interface SideText {
  hunks: { section: number; lines: { n: number | null; text: string; changed: boolean }[] }[];
  /** Where each text stands, as hunk and line. */
  at: Map<string, [number, number][]>;
}

/** The lines of one side of the file, indexed by their text once for all its threads. */
function sideText(node: BoundDiff, side: Side): SideText {
  const text: SideText = { hunks: [], at: new Map() };
  for (const [section, { hunks }] of parsedFile(node).sections.entries()) {
    for (const hunk of hunks) {
      const lines = sideLines(hunk, side).map(({ line, changed }) => ({ n: line.n, text: bare(line.text), changed }));
      const index = text.hunks.push({ section, lines }) - 1;
      lines.forEach((line, offset) => {
        const found = text.at.get(line.text);
        if (found === undefined) text.at.set(line.text, [[index, offset]]);
        else found.push([index, offset]);
      });
    }
  }
  return text;
}

/**
 * Where the thread's quote is on its side of the local changes. A line alone is often another
 * line's twin, above all once it has been fixed, so the lines before it in the reviewer's hunk must
 * stand with it, exactly once and near the pull request's line. Blank and bracket-only lines prove
 * nothing, and in a file that is cut off the same may stand again in what isn't shown.
 *
 * Since the last commit, what the reviewers saw added is committed: a line shown as added is another.
 */
function findQuote(
  node: BoundDiff, { side, end: now, was }: BoundThread, text: () => SideText,
): { section: number; start: number; end: number } | null {
  const quoted = was?.lines ?? [];
  const before = was?.before ?? [];
  const committed = node.threads?.local?.committed === true;
  // A line the pull request removed is gone from the last commit too.
  if (committed && side === 'old' && quoted.some(({ changed }) => changed)) return null;
  if (node.truncated === true || quoted.length === 0 || quoted.some(({ cut }) => cut)
    || quoted.every((line) => line.text.trim() === '') || !before.some((line) => /[\p{L}\p{N}]/u.test(line.text))) return null;
  const block = [...before, ...quoted].map((line) => ({ text: bare(line.text), cut: line.cut }));
  const { hunks, at } = text();
  // A quoted line is whole, so the index has it.
  const anchor = before.length;
  let found: { section: number; start: number; end: number } | null = null;
  for (const [index, offset] of at.get(block[anchor]!.text) ?? []) {
    const { section, lines } = hunks[index]!;
    const from = offset - anchor;
    if (from < 0 || from + block.length > lines.length || !block.every((line, i) => (
      line.cut ? lines[from + i]!.text.startsWith(line.text) : lines[from + i]!.text === line.text))) continue;
    const [start, end] = [lines[offset]!.n, lines[from + block.length - 1]!.n];
    if (found !== null || start === null || end === null) return null;
    if (committed && lines.slice(from, from + block.length).some((line) => line.changed)) return null;
    found = { section, start, end };
  }
  return found !== null && Math.abs(found.end - (now ?? was!.end)) <= NEAR ? found : null;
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
  const texts = new Map<Side, SideText>();
  for (const thread of items) {
    const { side, end, was, outdated } = thread;
    if (node.threads?.local !== undefined) {
      const at = was === undefined ? null : findQuote(node, thread, () => {
        let text = texts.get(side);
        if (text === undefined) texts.set(side, text = sideText(node, side));
        return text;
      });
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
 * The reviewers' threads of the files in `prefix`, their paths relative to it as the local changes'
 * are, and how many open ones are on files outside it.
 */
export function inFolder(reviews: BoundNode | null, prefix: string): { tree: BoundNode | null; outside: number } {
  if (prefix === '' || reviews?.node !== 'list') return { tree: reviews, outside: 0 };
  const inside: (typeof reviews.items)[number][] = [];
  let outside = 0;
  let gone = 0;
  let all: { total: number; loaded: number } | undefined;
  for (const entry of reviews.items) {
    const { item } = entry;
    if (item.node !== 'diff') continue;
    all = item.threads?.all ?? all;
    if (item.path?.startsWith(prefix)) inside.push({ ...entry, item: { ...item, path: item.path.slice(prefix.length) } });
    else {
      outside += openThreads(item);
      gone += item.threads?.total ?? 0;
    }
  }
  // The count of the whole pull request is on one record, which may be one of those outside.
  const first = inside[0];
  if (all !== undefined && first?.item.node === 'diff' && first.item.threads !== undefined) {
    const counted = { total: Math.max(0, all.total - gone), loaded: Math.max(0, all.loaded - gone) };
    inside[0] = { ...first, item: { ...first.item, threads: { ...first.item.threads, all: counted } } };
  }
  return { tree: { ...reviews, items: inside }, outside };
}

/**
 * The local changes with the reviewers' threads of the branch's pull request on their files. A file
 * with threads and no local change gets an entry of its own after them. `complete`: every file that
 * changed is in `tree`, so one that isn't there didn't change. A View that draws anything but a list
 * of diffs is left as it is.
 */
export function joinReviews(
  tree: BoundNode | null, reviews: BoundNode | null, complete: boolean, committed = false,
): BoundNode | null {
  const left = threadsByPath(reviews);
  if (left.size === 0 || (tree !== null && tree.node !== 'list' && tree.node !== 'empty')) return tree;
  const own = tree?.node === 'list' ? tree.items : [];
  if (!own.every(({ item }) => item.node === 'diff')) return tree;
  const taken = own.map((entry) => {
    const { path } = entry.item as BoundDiff;
    const found = path ? left.get(path) : undefined;
    if (found !== undefined) left.delete(path!);
    return found?.threads;
  });
  const items = own.map((entry, index) => {
    const item = entry.item as BoundDiff;
    let threads = taken[index];
    // The reviewers know a file renamed here by its old path.
    const before = item.status === 'Renamed' && item.old_path ? left.get(item.old_path)?.threads : undefined;
    if (before !== undefined) {
      left.delete(item.old_path!);
      threads = threads === undefined ? before : {
        ...threads, items: [...threads.items, ...before.items], total: threads.total + before.total,
        ...(before.all === undefined ? {} : { all: before.all }),
      };
    }
    return threads === undefined ? entry : { ...entry, item: { ...item, threads: { ...threads, local: committed ? { committed } : {} } } };
  });
  for (const [path, { threads }] of left) {
    items.push({
      at: `/reviews${items.length}`,
      item: { node: 'diff', patch: '', path, threads: { ...threads!, local: { absent: complete ? 'unchanged' : 'unseen' } } },
    });
  }
  return { node: 'list', paging: tree?.node === 'list' ? tree.paging : 'button', items };
}
