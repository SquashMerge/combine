/**
 * Copying from diffs. Only the lines near the screen and at a selection's ends are mounted, so the
 * page says where a selection begins and ends, and the text comes from the parsed files.
 */
import { useEffect, useLayoutEffect } from 'react';
import type { RefObject } from 'react';
import type { BoundDiff, BoundItem, BoundNode } from './binder';
import { parsedFile, rowsIn, rowsOf } from './diffList';
import { CHUNK_ROWS } from './diffModel';
import type { Columns, DisplayRow } from './diffModel';

/** A copy stops at the end of the file that takes it past this many characters copied. */
export const COPY_CHARACTERS = 4 * 1_048_576;

/** What each diff on the page draws: its file, and how many of its rows its open steps have. */
const drawnFiles = new WeakMap<Element, { node: BoundDiff; open: number }>();
/** The diff an element on the page draws. */
export const drawnNode = (root: Element): BoundDiff | undefined => drawnFiles.get(root)?.node;
/** The items of each list on the page that draws diffs, by its scroller. */
const drawnLists = new WeakMap<Element, readonly BoundItem[]>();

/** Lets a copy take a list's files that aren't mounted. */
export function useCopiedList(host: RefObject<Element | null>, items: readonly BoundItem[]): void {
  useLayoutEffect(() => {
    if (host.current !== null) drawnLists.set(host.current, items);
  }, [host, items]);
}

const sideOf = (node: Node | null): string | undefined =>
  (node instanceof Element ? node : node?.parentElement)?.closest<HTMLElement>('[data-side]')?.dataset.side;

/** Ends the drag a Shift-press began. */
let stopDrag = () => {};

/** Extends the selection to where the mouse is on a diff's line. False where it is on none. */
function extendTo(event: MouseEvent): boolean {
  const selection = document.getSelection();
  const diffOf = (node: Node | null) => (node instanceof Element ? node : node?.parentElement)
    ?.closest('.combine-view__diff-lines');
  const to = diffOf(event.target as Node | null);
  // A comment's card has no code: a drag over it goes on at the next line.
  if (!selection?.anchorNode || !to || (event.target as Element).closest?.('[data-cards]')) return false;
  // WebKit's only has the older call.
  const caret = document.caretPositionFromPoint?.(event.clientX, event.clientY);
  const range = caret ? null : document.caretRangeFromPoint?.(event.clientX, event.clientY);
  const node = caret?.offsetNode ?? range?.startContainer;
  if (!node || diffOf(node) !== to) return false;
  selection.extend(node, caret?.offset ?? range!.startOffset);
  return true;
}

/**
 * Shift-click on a diff's line. A press there focuses what has a tabindex, which drops the
 * selection, so the press is stopped and the selection extended to where it landed. That stops the
 * browser's own drag too, so a drag from there is followed until the button is let go.
 */
function extendByHand(event: MouseEvent): void {
  if (event.button !== 0 || !extendTo(event)) return;
  event.preventDefault();
  const events = new AbortController();
  stopDrag = () => events.abort();
  const options = { capture: true, signal: events.signal };
  document.addEventListener('mousemove', (move) => {
    // The button may be let go outside the window.
    if ((move.buttons & 1) === 0) stopDrag();
    else extendTo(move);
  }, options);
  document.addEventListener('mouseup', stopDrag, options);
  window.addEventListener('blur', stopDrag, options);
}

/** A press on one side of a two-column diff makes the other unselectable until the next press. */
function pressSide(event: Event): void {
  stopDrag();
  // A number there picks its line, and a card is no part of the code: both leave the selection alone.
  if (event.target instanceof Element
    && event.target.closest('[data-pickable] .combine-view__diff-num[data-n], .combine-view__diff-comment, .combine-view__diff-thread') !== null) return;
  if (event instanceof MouseEvent && event.shiftKey) extendByHand(event);
  const side = sideOf(event.target instanceof Node ? event.target : null);
  const root = document.documentElement;
  if (side === undefined) delete root.dataset.diffSide;
  // Shift extends the selection there is.
  else if (!(event instanceof MouseEvent && event.shiftKey)) root.dataset.diffSide = side;
}

/** A line of the copy, or a mark for lines that are missing there. */
interface Copied {
  text: string;
  missing: boolean;
}

interface Part {
  node: BoundDiff;
  /** Null for a file that isn't mounted. */
  root: HTMLElement | null;
}

const LIST = '.combine-view__list-scroll';

function diffsOf(node: BoundNode): BoundDiff[] {
  switch (node.node) {
    case 'diff': return [node];
    case 'stack':
    case 'row':
    case 'section': return node.children.flatMap(diffsOf);
    case 'list': return node.items.flatMap(({ item }) => diffsOf(item));
    default: return [];
  }
}

/** Whether the selection holds the point before the child `at` of `parent`. */
const holds = (selected: Range, parent: Node, at: number) => selected.comparePoint(parent, at) === 0;

/** The files the selection touches, in order, with those between two mounted rows of a list. */
function partsIn(selected: Range): Part[] {
  const parts: Part[] = [];
  const visit = (within: ParentNode, list: Element | null) => {
    for (const element of within.querySelectorAll<HTMLElement>(`${LIST}, .combine-view__diff`)) {
      // One in a list further in is that list's to visit.
      if ((element.parentElement?.closest(LIST) ?? null) !== list || !selected.intersectsNode(element)) continue;
      if (!element.matches(LIST)) {
        const drawn = drawnFiles.get(element);
        if (drawn !== undefined) parts.push({ node: drawn.node, root: element });
        continue;
      }
      const items = drawnLists.get(element);
      const rows = element.querySelector(':scope > ul');
      if (items === undefined || rows === null) {
        visit(element, element);
        continue;
      }
      let next = 0;
      const unmounted = (to: number, at: number) => {
        if (to > next && holds(selected, rows, at)) {
          for (const { item } of items.slice(next, to)) parts.push(...diffsOf(item).map((node) => ({ node, root: null })));
        }
      };
      [...rows.children].forEach((row, at) => {
        const index = Number((row as HTMLElement).dataset.viewIndex);
        unmounted(index, at);
        next = index + 1;
        if (selected.intersectsNode(row)) visit(row, element);
      });
      unmounted(items.length, rows.children.length);
    }
  };
  visit(document, null);
  return parts;
}

/** The selected part of each code cell of a row that holds an end of the selection. */
function clipped(row: HTMLElement, selected: Range, side: string | undefined): string[] {
  const texts: string[] = [];
  // Both sides of an unchanged line are the same: with no side to go by, one of them is taken.
  const same = side === undefined && row.dataset.kind === 'context'
    ? row.querySelector<HTMLElement>('.combine-view__diff-code[data-side="new"]') : null;
  if (same !== null && selected.intersectsNode(same)) side = 'new';
  for (const cell of row.querySelectorAll<HTMLElement>('.combine-view__diff-code')) {
    if (!selected.intersectsNode(cell) || cell.dataset.filler !== undefined
      || (side !== undefined && cell.dataset.side !== undefined && cell.dataset.side !== side)) continue;
    const part = document.createRange();
    part.selectNodeContents(cell);
    if (part.compareBoundaryPoints(Range.START_TO_START, selected) < 0) {
      part.setStart(selected.startContainer, selected.startOffset);
    }
    if (part.compareBoundaryPoints(Range.END_TO_END, selected) > 0) {
      part.setEnd(selected.endContainer, selected.endOffset);
    }
    const text = part.toString();
    // A selection that only touches the end of a line selects nothing of it.
    if (text !== '' || cell.textContent === '') texts.push(text);
  }
  return texts;
}

const code = (text: string): Copied => ({ text, missing: false });
const missing = (text: string): Copied => ({ text: `⋯ ${text}`, missing: true });

/** What a whole row gives: its code, and a mark where lines aren't in the patch. Never a note. */
function whole(row: DisplayRow, columns: Columns, side: string | undefined): Copied[] {
  switch (row.type) {
    case 'line':
      if (columns === 'one') return [code((row.new ?? row.old)!.text)];
      return (['old', 'new'] as const).flatMap((each) => {
        const line = row[each];
        return line === null || (side !== undefined && side !== each) ? [] : [code(line.text)];
      });
    case 'plain': return [code(row.text)];
    case 'fold': return [missing(row.skipped === null ? 'Unchanged lines not shown'
      : `${row.skipped.toLocaleString('en-US')} unchanged ${row.skipped === 1 ? 'line' : 'lines'} not shown`)];
    case 'cut': return [missing(row.text)];
    case 'note': return [];
  }
}

/**
 * What whole rows give. Two columns with no side to go by are read as one: an unchanged line once,
 * the old lines of a change before the new.
 */
function wholeRows(rows: readonly DisplayRow[], columns: Columns, side: string | undefined): Copied[] {
  if (columns === 'one' || side !== undefined) return rows.flatMap((row) => whole(row, columns, side));
  const copied: Copied[] = [];
  let added: Copied[] = [];
  for (const row of rows) {
    if (row.type === 'line' && row.kind !== 'context') {
      copied.push(...whole(row, columns, 'old'));
      added.push(...whole(row, columns, 'new'));
    } else if (row.type !== 'note') {
      // One at a time: a block can have more lines than a call takes arguments.
      for (const line of added) copied.push(line);
      copied.push(...whole(row, 'one', side));
      added = [];
    }
  }
  return [...copied, ...added];
}

/** The rows of a file the selection holds, those not mounted, folded or not opened yet too. */
function copyPart({ node, root }: Part, selected: Range, columns: Columns, side: string | undefined): Copied[] {
  const rows = rowsOf(parsedFile(node), node.binary === true, columns);
  const take = (from: number, to: number) => wholeRows(rows.slice(from, to), columns, side);
  if (root === null) return take(0, rows.length);
  const past = holds(selected, root.parentNode!, [...root.parentNode!.childNodes].indexOf(root) + 1);
  const lines = root.querySelector('.combine-view__diff-lines');
  const chunks = lines === null ? [] : [...lines.querySelectorAll<HTMLElement>(':scope > .combine-view__diff-chunk')];
  // Folded, or not drawn yet: it is taken when the selection goes on past it.
  if (lines === null || chunks.length === 0) return past ? take(0, rows.length) : [];
  const { open } = drawnFiles.get(root)!;
  const top = selected.comparePoint(lines, 0);
  const bottom = selected.comparePoint(lines, lines.childNodes.length);
  if (top > 0) return [];
  /** The mounted rows the selection touches, which hold its ends if they are in this file. */
  let first = -1;
  let last = -1;
  const ends = new Map<number, HTMLElement>();
  for (const chunk of chunks) {
    if (!selected.intersectsNode(chunk)) continue;
    rowsIn(chunk).forEach((row, at) => {
      if (!selected.intersectsNode(row)) return;
      const index = Number(chunk.dataset.chunk) * CHUNK_ROWS + at;
      if (first < 0) first = index;
      last = index;
      if (row.contains(selected.startContainer) || row.contains(selected.endContainer)) ends.set(index, row);
    });
  }
  const from = top === 0 ? 0 : bottom < 0 ? open : first;
  // Rows not opened are after the button for more: a selection that ends there hasn't passed them.
  const to = bottom > 0 ? last + 1 : past ? rows.length : open;
  if (from < 0) return [];
  let copied: Copied[] = [];
  let next = from;
  for (const [index, row] of ends) {
    copied = [...copied, ...take(next, index), ...clipped(row, selected, side).map(code)];
    next = index + 1;
  }
  return [...copied, ...take(next, to)];
}

/** The code a selection holds, one line each: never a number, a sign or a note. */
function selectedCode(selection: Selection): string | null {
  // A selection that only passes over a diff, from outside it to outside it, is the browser's to copy.
  const inDiff = (node: Node | null) => (node instanceof Element ? node : node?.parentElement)
    ?.closest('.combine-view__diff') != null;
  if (selection.isCollapsed || selection.rangeCount === 0
    || !(inDiff(selection.anchorNode) || inDiff(selection.focusNode))) return null;
  const selected = selection.getRangeAt(0);
  // In two columns, the side the selection began on.
  const side = sideOf(selection.anchorNode) ?? sideOf(selection.focusNode);
  const parts = partsIn(selected);
  // A file that isn't mounted is laid out as those of its list that are.
  let columns: Columns = parts.find(({ root }) => root !== null)?.root!.dataset.layout === 'two' ? 'two' : 'one';
  const copied: Copied[] = [];
  let characters = 0;
  let stopped = false;
  for (const part of parts) {
    if (characters > COPY_CHARACTERS) {
      stopped = true;
      break;
    }
    if (part.root !== null) columns = part.root.dataset.layout === 'two' ? 'two' : 'one';
    // One at a time: a file can have more lines than a call takes arguments.
    for (const line of copyPart(part, selected, columns, side)) {
      copied.push(line);
      characters += line.text.length + 1;
    }
  }
  // Lines missing before the first line copied, or after the last, aren't a hole in it.
  const start = copied.findIndex((line) => !line.missing);
  if (start < 0) return null;
  let end = copied.length;
  while (copied[end - 1]!.missing) end -= 1;
  const texts = copied.slice(start, end).map((line) => line.text);
  if (stopped) texts.push(missing('The selection is too long to copy whole. The rest was left out.').text);
  return texts.join('\n');
}

function copyCode(event: ClipboardEvent): void {
  if (event.defaultPrevented || event.clipboardData === null) return;
  if (event.target instanceof Element && event.target.closest('input, textarea, [contenteditable="true"]')) return;
  const selection = document.getSelection();
  const text = selection === null ? null : selectedCode(selection);
  if (text === null) return;
  event.clipboardData.setData('text/plain', text);
  event.preventDefault();
}

let diffs = 0;

/** Copies from this diff, of which `open` rows are opened. The listeners are every diff's: a selection can span several. */
export function useDiffCopy(root: RefObject<Element | null>, node: BoundDiff, open: number): void {
  useLayoutEffect(() => {
    if (root.current !== null) drawnFiles.set(root.current, { node, open });
  }, [root, node, open]);
  useEffect(() => {
    if (diffs === 0) {
      document.addEventListener('copy', copyCode);
      document.addEventListener('mousedown', pressSide, true);
    }
    diffs += 1;
    return () => {
      diffs -= 1;
      if (diffs > 0) return;
      document.removeEventListener('copy', copyCode);
      document.removeEventListener('mousedown', pressSide, true);
      stopDrag();
      delete document.documentElement.dataset.diffSide;
    };
  }, []);
}
