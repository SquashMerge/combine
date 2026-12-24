import { type KeyboardEvent, type RefObject, useEffect, useLayoutEffect, useRef, useState } from 'react';
import type { DecimalU64 } from '../model/ids';
import {
  type DrawnText,
  type Matches,
  MATCH_LIMIT,
  NO_MATCHES,
  carryOffset,
  drawnText,
  findMatches,
  foldQuery,
  isBlock,
  matchFrom,
  rangeOf,
} from './findInText';

/**
 * Runs `run` on the platform's primary modifier and `key`, until the function it returns is called.
 * `run` returns false to leave the key alone.
 */
export type ListenForShortcut = (key: string, run: () => boolean) => () => void;

/** The names `viewPanel.css` styles. One bar is open in the window, so it owns both. */
const MATCH = 'combine-find';
const CURRENT = 'combine-find-current';

/** The window's highlights, or null in a browser without them, where nothing is marked. */
function highlights(): HighlightRegistry | null {
  const registry = typeof CSS === 'undefined' ? undefined : (CSS as { highlights?: HighlightRegistry }).highlights;
  return typeof Highlight === 'undefined' || registry === undefined ? null : registry;
}

const count = (n: number): string => n.toLocaleString('en-US');

/** Finds a text in one drawn document and marks it there, without changing the document. */
class Finder {
  /** Read when first needed: a big document's takes a moment. */
  private drawn: DrawnText | null = null;
  private query = '';
  private matches: Matches = NO_MATCHES;
  /** The current match, as an index into `matches`. */
  private at = 0;

  constructor(
    private readonly root: Element,
    private readonly scroller: Element,
    private readonly bar: Element,
  ) {}

  /** What the bar says about the matches. */
  get summary(): string {
    if (this.query === '') return '';
    if (this.matches.starts.length === 0) return 'No matches';
    if (this.matches.more) return `${count(MATCH_LIMIT)}+ matches`;
    return `${count(this.at + 1)} of ${count(this.matches.starts.length)}`;
  }

  /** Looks for another text: the current match stays when it still matches and is in view, else the search starts at the top edge of the view. */
  search(typed: string): void {
    const query = foldQuery(typed);
    if (query === this.query) return;
    const current = this.current();
    this.drawn ??= drawnText(this.root);
    const stays = current !== null && this.drawn.text.startsWith(query, current.start) && this.inView(current.range);
    this.query = query;
    this.find(query === '' ? 0 : stays ? current.start : this.topEdge());
    this.mark();
    this.reveal();
  }

  /** Goes to the next match, or with -1 to the previous one, and on past either end. */
  step(by: 1 | -1): void {
    const current = this.current();
    if (current === null || this.drawn === null) return;
    // `matches` may hold only the ones around where it was made.
    if (this.matches.more && this.matches.starts[this.at + by] === undefined) {
      this.find(current.start);
      if (this.matches.starts[this.at + by] === undefined) {
        this.matches = findMatches(this.drawn.text, this.query, by > 0 ? 0 : this.drawn.text.length);
        this.at = by > 0 ? 0 : this.matches.starts.length - 1;
      } else this.at += by;
      this.mark();
    } else {
      const { length } = this.matches.starts;
      this.at = (this.at + by + length) % length;
      this.markCurrent();
    }
    this.reveal();
  }

  /** The document was drawn again. The current match stays, or the next one is current. Nothing scrolls. */
  redrawn(): void {
    const before = this.drawn;
    this.drawn = null;
    if (before === null || this.query === '') return;
    const was = this.matches.starts[this.at];
    this.drawn = drawnText(this.root);
    const from = was === undefined ? null : carryOffset(before.text, this.drawn.text, was, this.query.length);
    this.find(from ?? this.topEdge());
    this.mark();
  }

  dispose(): void {
    highlights()?.delete(MATCH);
    highlights()?.delete(CURRENT);
  }

  private find(from: number): void {
    const { text } = this.drawn as DrawnText;
    this.matches = findMatches(text, this.query, from);
    // Past the last match it starts over, from the first of all rather than of the ones held.
    if (this.matches.more && (this.matches.starts.at(-1) as number) < from) this.matches = findMatches(text, this.query, 0);
    this.at = matchFrom(this.matches.starts, from);
  }

  private rangeAt(start: number): Range {
    return rangeOf(this.drawn as DrawnText, start, start + this.query.length);
  }

  private current(): { start: number; range: Range } | null {
    const start = this.matches.starts[this.at];
    return start === undefined ? null : { start, range: this.rangeAt(start) };
  }

  private mark(): void {
    const marks = highlights();
    if (marks === null) return;
    if (this.matches.starts.length === 0) marks.delete(MATCH);
    else marks.set(MATCH, new Highlight(...this.matches.starts.map((start) => this.rangeAt(start))));
    this.markCurrent();
  }

  private markCurrent(): void {
    const marks = highlights();
    const current = this.current();
    if (current === null) marks?.delete(CURRENT);
    else if (marks !== null) {
      const mark = new Highlight(current.range);
      mark.priority = 1;
      marks.set(CURRENT, mark);
    }
  }

  /** The first match that ends below the top edge of the view, or the end of the text when none does. */
  private topEdge(): number {
    return this.belowEdge(this.root) ?? (this.drawn as DrawnText).text.length;
  }

  /**
   * The first match in `block` that ends below the top edge of the view. Only boxes that are in order
   * down the page are compared: those of the blocks in a block, and of the matches in one's own lines.
   * The cells of a table row are side by side, so each is looked in on its own and the highest match is taken.
   */
  private belowEdge(block: Element): number | null {
    const { text, blocks } = this.drawn as DrawnText;
    const [start, end] = blocks.get(block) as readonly [number, number];
    const inner = [...block.children].filter(isBlock);
    if (block.nodeName === 'TR') {
      let highest: { at: number; top: number } | null = null;
      for (const cell of inner) {
        const at = this.belowEdge(cell);
        if (at === null) continue;
        const { top } = this.rangeAt(at).getBoundingClientRect();
        if (highest === null || top < highest.top) highest = { at, top };
      }
      return highest?.at ?? null;
    }
    const i = this.firstBelow(inner);
    if (i === 0 || inner.length === 0) {
      // Its own lines come before any block in it, as in a list item with a list.
      const until = inner.length === 0 ? end : (blocks.get(inner[0] as Element) as readonly [number, number])[0];
      const own: number[] = [];
      const size = this.query.length;
      for (let at = text.indexOf(this.query, start); at >= 0 && at + size <= until; at = text.indexOf(this.query, at + size)) own.push(at);
      const first = own[this.firstBelow({ length: own.length, at: (n) => this.rangeAt(own[n] as number) })];
      if (first !== undefined) return first;
    }
    const edge = inner[i];
    if (edge === undefined) return null;
    const within = this.belowEdge(edge);
    if (within !== null) return within;
    // Everything after that block is below the edge.
    const next = text.indexOf(this.query, (blocks.get(edge) as readonly [number, number])[1]);
    return next >= 0 && next < end ? next : null;
  }

  /** The first of `boxes`, in order down the page, that ends below the top edge of the view, or how many there are. */
  private firstBelow(boxes: { length: number; at: (i: number) => Element | Range | undefined }): number {
    const edge = this.scroller.getBoundingClientRect().top;
    let low = 0;
    let high = boxes.length;
    while (low < high) {
      const middle = (low + high) >> 1;
      if ((boxes.at(middle) as Element | Range).getBoundingClientRect().bottom <= edge) low = middle + 1;
      else high = middle;
    }
    return low;
  }

  private inView(range: Range): boolean {
    const match = range.getBoundingClientRect();
    const view = this.scroller.getBoundingClientRect();
    const bar = this.bar.getBoundingClientRect();
    const covered = match.top < bar.bottom && match.bottom > bar.top && match.left < bar.right && match.right > bar.left;
    return match.top >= view.top && match.bottom <= view.top + this.scroller.clientHeight && !covered;
  }

  /** Scrolls the current match to the middle of the view when it is out of view, and only then. */
  private reveal(): void {
    const range = this.current()?.range;
    if (range === undefined) return;
    // A long line of code or a wide table scrolls sideways on its own.
    for (let box = range.startContainer.parentElement; box !== null; box = box.parentElement) {
      if (box.scrollWidth > box.clientWidth) {
        const match = range.getBoundingClientRect();
        const { left } = box.getBoundingClientRect();
        if (match.left < left || match.right > left + box.clientWidth) {
          box.scrollLeft += match.left - left - box.clientWidth / 2;
        }
      }
      if (box === this.scroller) break;
    }
    if (this.inView(range)) return;
    const match = range.getBoundingClientRect();
    const { top } = this.scroller.getBoundingClientRect();
    this.scroller.scrollTop += match.top - top - (this.scroller.clientHeight - match.height) / 2;
  }
}

interface FindBarProps {
  /** The drawn document. It stays the same element through its revisions. */
  document: Element;
  revision: DecimalU64 | null;
  scroller: RefObject<Element | null>;
  listenForShortcut: ListenForShortcut;
}

const DIALOG = '[role="dialog"], [role="alertdialog"]';
/** An Enter or Escape that ends an input method's composition is its own. */
const composing = (event: globalThis.KeyboardEvent): boolean => event.isComposing || event.keyCode === 229;

const tileOf = (node: Element | null): Element | null => node?.closest('[data-tile-id]') ?? null;

/**
 * Find in the drawn Markdown document. Mount it only in the focused tile: it answers the window's
 * find shortcut, and closes with its marks when it unmounts.
 */
export function FindBar({ document: root, revision, scroller, listenForShortcut }: FindBarProps) {
  const [open, setOpen] = useState(false);
  const bar = useRef<HTMLDivElement>(null);
  const input = useRef<HTMLInputElement>(null);
  const cameFrom = useRef<Element | null>(null);

  useLayoutEffect(
    () =>
      listenForShortcut('f', () => {
        if (document.querySelector(DIALOG) !== null) return false;
        const active = document.activeElement;
        // The keyboard can be in another tile, as after Tab, before that tile is the focused one.
        const tile = tileOf(active);
        if (tile !== null && tile !== tileOf(scroller.current)) return false;
        if (bar.current?.contains(active) !== true) cameFrom.current = active;
        input.current?.focus({ preventScroll: true });
        input.current?.select();
        setOpen(true);
        return true;
      }),
    [listenForShortcut, scroller],
  );

  function close(): void {
    const active = document.activeElement;
    const target = cameFrom.current;
    // The user may have gone elsewhere since. The page must not scroll back to where they came from.
    const mine = active === null || active === document.body || bar.current?.contains(active) === true;
    if (mine && target instanceof HTMLElement && target.isConnected) target.focus({ preventScroll: true });
    setOpen(false);
  }

  if (!open) return null;
  return <Bar bar={bar} input={input} root={root} revision={revision} scroller={scroller} onClose={close} onLeave={() => setOpen(false)} />;
}

interface BarProps {
  bar: RefObject<HTMLDivElement | null>;
  input: RefObject<HTMLInputElement | null>;
  root: Element;
  revision: DecimalU64 | null;
  scroller: RefObject<Element | null>;
  onClose: () => void;
  /** Another tile took the keyboard focus. */
  onLeave: () => void;
}

function Bar({ bar, input, root, revision, scroller, onClose, onLeave }: BarProps) {
  const finder = useRef<Finder | null>(null);
  const [summary, setSummary] = useState('');

  useLayoutEffect(() => {
    if (scroller.current === null || bar.current === null) return undefined;
    const made = new Finder(root, scroller.current, bar.current);
    finder.current = made;
    made.search(input.current?.value ?? '');
    setSummary(made.summary);
    return () => made.dispose();
  }, [bar, input, root, scroller]);

  useLayoutEffect(() => {
    finder.current?.redrawn();
    setSummary(finder.current?.summary ?? '');
  }, [revision]);

  useLayoutEffect(() => input.current?.focus({ preventScroll: true }), [input]);

  const leave = useRef(onLeave);
  leave.current = onLeave;
  useEffect(() => {
    const own = tileOf(scroller.current);
    const onFocusIn = (event: FocusEvent): void => {
      const tile = event.target instanceof Element ? tileOf(event.target) : null;
      if (tile !== null && tile !== own) leave.current();
    };
    document.addEventListener('focusin', onFocusIn);
    return () => document.removeEventListener('focusin', onFocusIn);
  }, [scroller]);

  const close = useRef(onClose);
  close.current = onClose;
  useEffect(() => {
    // Escape in the bar is handled there. This is for one in the document, or with the focus nowhere,
    // as after a click in the document. On the window, so that an open menu or dialog comes first.
    const onEscape = (event: globalThis.KeyboardEvent): void => {
      if (event.key !== 'Escape' || event.defaultPrevented || composing(event)) return;
      const { target } = event;
      const here = target === document.body || (target instanceof Node && scroller.current?.contains(target) === true);
      if (!here || document.querySelector(DIALOG) !== null) return;
      event.preventDefault();
      close.current();
    };
    window.addEventListener('keydown', onEscape);
    return () => window.removeEventListener('keydown', onEscape);
  }, [scroller]);

  const step = (by: 1 | -1): void => {
    finder.current?.step(by);
    setSummary(finder.current?.summary ?? '');
  };

  function onKeyDown(event: KeyboardEvent): void {
    if (composing(event.nativeEvent)) return;
    if (event.key === 'Escape') onClose();
    else if (event.key === 'Enter' && event.target === input.current) step(event.shiftKey ? -1 : 1);
    else return;
    event.preventDefault();
    event.stopPropagation();
  }

  const none = summary === '' || summary === 'No matches';
  // The step buttons are aria-disabled, not disabled, which would drop the focus from the one just pressed.
  return (
    <div className="view-panel-find">
      {/* A press on a button leaves the focus, and so the next Enter, in the input. */}
      <div
        ref={bar}
        className="view-panel-find-bar"
        role="search"
        aria-label="Find in this panel"
        onKeyDown={onKeyDown}
        onMouseDown={(event) => {
          if (event.target !== input.current) event.preventDefault();
        }}
      >
        <input
          ref={input}
          type="text"
          aria-label="Find"
          placeholder="Find"
          autoCapitalize="off"
          autoComplete="off"
          autoCorrect="off"
          spellCheck={false}
          onChange={(event) => {
            finder.current?.search(event.target.value);
            setSummary(finder.current?.summary ?? '');
          }}
        />
        <span className="view-panel-find-count" role="status">{summary}</span>
        <button type="button" aria-label="Previous match" title="Previous match" aria-disabled={none} onClick={() => step(-1)}>
          ↑
        </button>
        <button type="button" aria-label="Next match" title="Next match" aria-disabled={none} onClick={() => step(1)}>
          ↓
        </button>
        <button type="button" aria-label="Close find" title="Close" onClick={onClose}>
          ×
        </button>
      </div>
    </div>
  );
}
