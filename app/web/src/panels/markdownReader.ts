import type { HostId } from '../model/ids';
import { matchBlocks, successor } from '../model/blockDiff';
import { childrenOf, isBeside, wordsOf } from './figure';

/** How long a changed block stays marked. */
export const CHANGED_MS = 2_000;
export const CHANGED_CLASS = 'combine-changed';

/** The block at the top edge of the view, and how far below that edge its top is. */
interface Place {
  block: number;
  offset: number;
}

/** The blocks of a drawing, by their content, and where its reader was. */
interface Kept {
  /** The project file the drawing was of, or null for a panel's own content. */
  path: string | null;
  keys: readonly string[];
  place: Place;
  /** What the block at `place` says. */
  text: string;
}

/**
 * Where each Markdown panel was left, by host and space, then panel, while the app runs. A panel
 * left at its top has no entry. Like `panelViewMemory`, it outlives the mounted panel, and loses a
 * panel's entry when the panel is removed.
 */
const spaces = new Map<string, Map<string, Kept>>();

const spaceKey = (hostId: HostId, space: string): string => JSON.stringify([hostId, space]);

/** Keeps the places of the space's `keep` panels, and drops every other panel's. */
export function keepMarkdownPlaces(hostId: HostId, space: string, keep: ReadonlySet<string>): void {
  const key = spaceKey(hostId, space);
  const panels = spaces.get(key);
  if (panels === undefined) return;
  for (const panel of [...panels.keys()]) if (!keep.has(panel)) panels.delete(panel);
  if (panels.size === 0) spaces.delete(key);
}

const isList = (node: Node): boolean => node.nodeName === 'UL' || node.nodeName === 'OL';
const CONTAINERS = new Set(['UL', 'OL', 'BLOCKQUOTE', 'TABLE', 'THEAD', 'TBODY']);

/**
 * The blocks a reader can be at, in document order: paragraphs, headings, code blocks and the like,
 * and each list item, table row and quoted block on its own, so a change inside a long list is one
 * item's. An item's nested items follow it.
 */
function blocksOf(root: Element, found: Element[] = []): Element[] {
  for (const child of childrenOf(root)) {
    if (CONTAINERS.has(child.nodeName)) blocksOf(child, found);
    else {
      found.push(child);
      if (child.nodeName !== 'LI') continue;
      for (const nested of childrenOf(child)) if (isList(nested)) blocksOf(nested, found);
    }
  }
  return found;
}

const markup = (node: Node): string => (node instanceof Element ? node.outerHTML : (node.textContent ?? ''));

/** A block's own content. An item leaves out its nested items, and whether the list is spaced. */
function keyOf(block: Element): string {
  if (block.nodeName !== 'LI') return block.outerHTML;
  const own = [...block.childNodes]
    .filter((node) => !isList(node))
    .map((node) => (node.nodeName === 'P' ? (node as Element).innerHTML : markup(node)).trim())
    .filter((text) => text !== '');
  return `<li>${own.join('\n')}`;
}

/** What a block says, without its nested items, its task box and its figure: what tells an edit from another block. */
function textOf(block: Element): string {
  if (block.nodeName !== 'LI') return wordsOf(block);
  const parts = [...block.childNodes].filter((node) => !isList(node) && !isBeside(node)).flatMap((node) =>
    node.nodeName === 'P' ? [...node.childNodes] : [node]);
  return parts.filter((node) => !isBeside(node) && !(node instanceof Element && node.classList.contains('combine-task')))
    .map(wordsOf).join('').trim();
}

/** Puts `next` into `wrapper`, leaving each top-level block that is the same in place, node and all. */
function patch(wrapper: Element, before: readonly string[], next: readonly Element[], after: readonly string[]): void {
  const old = childrenOf(wrapper);
  const matches = matchBlocks(before, after);
  const kept = new Set(matches);
  old.forEach((node, i) => {
    if (!kept.has(i)) node.remove();
  });
  let last: Element | null = null;
  next.forEach((node, i) => {
    const same = old[matches[i] as number];
    if (same === undefined) {
      if (last === null) wrapper.prepend(node);
      else last.after(node);
    }
    last = same ?? node;
  });
}

/**
 * Draws the revisions of one mounted Markdown panel over each other, and keeps its reader's place:
 * the block at the top edge of the view stays where it is through a newer revision, a line that
 * comes or goes above the document, and a change of size. At the very top the view stays there.
 */
export class MarkdownReader {
  private wrapper: Element | null = null;
  /** The project file last drawn, or null for the panel's own content. */
  private path: string | null = null;
  private topKeys: readonly string[] = [];
  private blocks: readonly Element[] = [];
  private keys: readonly string[] = [];
  /** Null at the top. */
  private place: Place | null = null;
  /** The scroll position `place` was read at, or that was set from it. */
  private top = 0;
  /** Where the document starts in the scrolled area, below any line above it. */
  private start = 0;
  /** Each marked block, and when its mark goes. */
  private marks = new Map<Element, number>();
  private timer: ReturnType<typeof setTimeout> | undefined;
  private readonly resized: ResizeObserver | null;

  constructor(
    private readonly scroller: Element,
    private readonly host: Element,
    private readonly hostId: HostId,
    private readonly space: string,
    private readonly panelId: string,
  ) {
    scroller.addEventListener('scroll', this.follow, { passive: true });
    this.resized = typeof ResizeObserver === 'function' ? new ResizeObserver(() => this.settle()) : null;
    this.resized?.observe(scroller);
  }

  /**
   * Draws a rendered revision of the project file `path`, or of the panel's own content. One that
   * isn't Markdown is only put in the page. Another file than the last one starts at its top. `lay` adds
   * to the document on screen what its blocks aren't told apart by, before the reader's place is found.
   * It gets the markup of each top-level block as it was rendered.
   */
  draw(fragment: DocumentFragment, path: string | null = null, lay: (root: Element, keys: readonly string[]) => void = () => {}): void {
    if (path !== this.path) {
      this.clear();
      this.path = path;
      this.scroller.scrollTop = 0;
    }
    const next = fragment.firstElementChild;
    if (next === null || !next.classList.contains('combine-markdown')) {
      this.clear();
      this.save();
      this.host.replaceChildren(fragment);
      return;
    }
    const topKeys = [...next.children].map((block) => block.outerHTML);
    const nextBlocks = blocksOf(next);
    const keys = nextBlocks.map(keyOf);
    if (this.wrapper === null) {
      const left = spaces.get(spaceKey(this.hostId, this.space))?.get(this.panelId);
      const kept = left?.path === path ? left : undefined;
      this.host.replaceChildren(fragment);
      this.wrapper = next;
      this.blocks = nextBlocks;
      lay(next, topKeys);
      this.resized?.observe(next);
      this.start = this.startOf(next);
      this.place = null;
      const matches = matchBlocks(kept?.keys ?? [], keys);
      if (kept !== undefined) this.carry(kept, matches);
      // The same document may only be waiting for its images; a shorter one is as below.
      const same = matches.length === kept?.keys.length && matches.every((was, i) => was === i);
      if (!this.settle() && !same) this.read();
    } else {
      this.follow();
      const from = this.kept();
      const matches = matchBlocks(this.keys, keys);
      const old = this.blocks;
      patch(this.wrapper, this.topKeys, [...next.children], topKeys);
      this.blocks = blocksOf(this.wrapper);
      lay(this.wrapper, topKeys);
      if (from !== null) this.carry(from, matches);
      this.mark(old, matches);
      // Where the document no longer reaches, the view is where the browser left it.
      if (!this.settle()) this.read();
    }
    this.topKeys = topKeys;
    this.keys = keys;
    this.save();
  }

  /** The block on screen that is the same as this top-level one of the next drawing of `path`, and so will stay. */
  same(block: Element, path: string | null): Element | null {
    if (this.wrapper === null || path !== this.path) return null;
    return childrenOf(this.wrapper)[this.topKeys.indexOf(block.outerHTML)] ?? null;
  }

  /** Makes a change of the document's height, and keeps the reader's place through it. */
  change(make: () => void): void {
    // With no document there is no place, and the one kept for the next is left alone.
    if (this.wrapper === null) return make();
    this.follow();
    const block = this.place === null ? undefined : this.blocks[this.place.block];
    const before = block?.getBoundingClientRect().height ?? 0;
    const whole = this.wrapper?.getBoundingClientRect().height ?? 0;
    make();
    const after = block?.getBoundingClientRect().height ?? 0;
    // As for an edited block: one that got shorter than what is scrolled past ends at the edge.
    if (this.place !== null && after < before) this.place = { ...this.place, offset: Math.max(this.place.offset, -after) };
    // A place out of reach for another reason is kept, as `draw` does: when the document comes back, the
    // margin below it for the comments' marks comes only with the next commit.
    if (!this.settle() && (this.wrapper?.getBoundingClientRect().height ?? 0) < whole) this.read();
    this.save();
  }

  /** Takes the document away. Its reader's place is kept for when it is drawn again. */
  clear(): void {
    if (this.wrapper !== null) this.resized?.unobserve(this.wrapper);
    this.wrapper = null;
    this.blocks = [];
    this.keys = [];
    this.place = null;
    this.top = 0;
    this.marks.clear();
    clearTimeout(this.timer);
    this.host.replaceChildren();
  }

  /**
   * Call after each commit, which may have put a line above the document or taken one away. A scroll
   * whose event hasn't come yet is the user's, so it is taken before the block is put back.
   */
  commit(): void {
    if (this.wrapper === null || this.scroller.clientHeight === 0) return;
    const scrolled = this.scrolled();
    const start = this.startOf(this.wrapper);
    if (scrolled) {
      // It was made over the document as it was before this commit moved it.
      if (this.scroller.scrollTop > 0) this.scroller.scrollTop += start - this.start;
      this.read();
      this.save();
    }
    this.start = start;
    this.settle();
  }

  /** Puts the reader's block back where it was. False when the document is too short for it. */
  settle(): boolean {
    // A line above the document may have wrapped with the tile.
    if (this.wrapper !== null && this.scroller.clientHeight > 0) this.start = this.startOf(this.wrapper);
    const block = this.place === null ? undefined : this.blocks[this.place.block];
    if (this.place === null || block === undefined || this.scroller.clientHeight === 0) return true;
    const gap = this.offsetOf(block) - this.place.offset;
    if (Math.abs(gap) >= 1) this.scroller.scrollTop += gap;
    this.top = this.scroller.scrollTop;
    return Math.abs(this.offsetOf(block) - this.place.offset) <= 1;
  }

  /** Call while the panel is still in the page: a scroll whose event hasn't come yet is taken too. */
  dispose(): void {
    this.follow();
    this.scroller.removeEventListener('scroll', this.follow);
    this.resized?.disconnect();
    clearTimeout(this.timer);
  }

  /** Takes a scroll of the user's. */
  private readonly follow = (): void => {
    if (!this.scrolled()) return;
    this.read();
    this.save();
  };

  /**
   * Whether the user scrolled since `top`. A scroll this class made, one of a panel with no height,
   * and the browser's own when `top` went out of reach, as when the tile grew, are not the user's.
   */
  private scrolled(): boolean {
    const { clientHeight, scrollHeight, scrollTop } = this.scroller;
    if (this.wrapper === null || clientHeight === 0 || scrollTop === this.top) return false;
    const end = scrollHeight - clientHeight;
    return this.top <= end || scrollTop < end - 1;
  }

  private startOf(wrapper: Element): number {
    return this.offsetOf(wrapper) + this.scroller.scrollTop;
  }

  private offsetOf(block: Element): number {
    return block.getBoundingClientRect().top - this.scroller.getBoundingClientRect().top;
  }

  /** The last block that starts at or above the view's top edge, or the next if that one has ended. */
  private read(): void {
    const { clientHeight, scrollHeight, scrollTop } = this.scroller;
    // A trackpad's bounce goes past the ends and comes back, so past an end is read as at it:
    // both the block looked for at the edge and its offset are the ones it will have at rest.
    this.top = Math.max(0, Math.min(scrollTop, scrollHeight - clientHeight));
    const past = scrollTop - this.top;
    this.place = null;
    if (this.top <= 0 || this.blocks.length === 0) return;
    const edge = this.scroller.getBoundingClientRect().top - past;
    let low = 0;
    let high = this.blocks.length;
    while (low < high) {
      const middle = (low + high) >> 1;
      if ((this.blocks[middle] as Element).getBoundingClientRect().top <= edge) low = middle + 1;
      else high = middle;
    }
    let block = Math.max(low - 1, 0);
    const ended = (this.blocks[block] as Element).getBoundingClientRect().bottom <= edge;
    if (ended && block + 1 < this.blocks.length) block += 1;
    this.place = { block, offset: this.offsetOf(this.blocks[block] as Element) + past };
  }

  /** Moves a place in one drawing to the one on screen. Nothing left of the old one is the top. */
  private carry(from: Kept, matches: readonly number[]): void {
    const found = successor(matches, from.keys.length, from.place.block, from.text, (i) => textOf(this.blocks[i] as Element));
    this.place = null;
    if (found === null) {
      this.scroller.scrollTop = 0;
      this.top = 0;
      return;
    }
    let { offset } = from.place;
    if (found.kind === 'edited') {
      // A block cut short above the edge doesn't push the ones after it past the edge too.
      offset = Math.max(offset, -(this.blocks[found.index] as Element).getBoundingClientRect().height);
    } else if (found.kind !== 'same') offset = Math.max(offset, 0);
    this.place = { block: found.index, offset };
  }

  private kept(): Kept | null {
    const { path, keys, place } = this;
    return place === null ? null : { path, keys, place, text: textOf(this.blocks[place.block] as Element) };
  }

  private save(): void {
    const key = spaceKey(this.hostId, this.space);
    const panels = spaces.get(key);
    const kept = this.kept();
    if (kept !== null) {
      if (panels === undefined) spaces.set(key, new Map([[this.panelId, kept]]));
      else panels.set(this.panelId, kept);
    } else if (panels?.delete(this.panelId) && panels.size === 0) spaces.delete(key);
  }

  /** Marks the blocks that are new or changed. An unchanged one keeps the time its mark has left. */
  private mark(old: readonly Element[], matches: readonly number[]): void {
    const until = Date.now() + CHANGED_MS;
    const marks = new Map<Element, number>();
    this.blocks.forEach((block, i) => {
      const was = old[matches[i] as number];
      const end = was === undefined ? until : this.marks.get(was);
      if (end !== undefined) marks.set(block, end);
    });
    for (const block of this.marks.keys()) if (!marks.has(block)) block.classList.remove(CHANGED_CLASS);
    for (const block of marks.keys()) block.classList.add(CHANGED_CLASS);
    this.marks = marks;
    this.unmark();
  }

  /** Clears the marks whose time is up, and comes back for the next. */
  private readonly unmark = (): void => {
    clearTimeout(this.timer);
    const now = Date.now();
    let next = Infinity;
    for (const [block, end] of this.marks) {
      if (end > now) next = Math.min(next, end);
      else {
        block.classList.remove(CHANGED_CLASS);
        this.marks.delete(block);
      }
    }
    if (next !== Infinity) this.timer = setTimeout(this.unmark, next - now);
  };
}
