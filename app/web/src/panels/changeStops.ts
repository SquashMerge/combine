/** Going from change to change in a Markdown document whose changes are marked (`textChanges.ts`). */
import { REMOVED_CLASS } from './figure';
import { isBlock } from './findInText';
import { NEW_CLASS } from './textChanges';

/** Blocks, the ones that are gone too, but no old words within a text. */
const isPiece = (node: Element): boolean =>
  isBlock(node) || (node.classList.contains(REMOVED_CLASS) && node.nodeName !== 'DEL');

function pieceBefore(node: Element): Element | null {
  let before = node.previousElementSibling;
  while (before !== null && !isPiece(before)) before = before.previousElementSibling;
  return before;
}

/** All of it came or went, however much of it there is. */
const isWhole = (block: Element): boolean => block.classList.contains(REMOVED_CLASS) || block.classList.contains(NEW_CLASS);

/** Whether nothing stands between two blocks, `next` the later one. */
function touches(last: Element, next: Element): boolean {
  let at = next;
  let before = pieceBefore(at);
  while (before === null) {
    const { parentElement } = at;
    // An item's own text stands before the blocks in it.
    if (parentElement === null || parentElement.nodeName === 'LI') return false;
    at = parentElement;
    before = pieceBefore(at);
  }
  for (let end: Element | null = before; end !== null; end = [...end.children].filter(isPiece).at(-1) ?? null) {
    if (end === last) return true;
  }
  return false;
}

/** The first block of each change. Blocks that came or went are one change up to the next that stayed, and an edited block is one. */
export const stopsOf = (blocks: readonly Element[]): Element[] =>
  blocks.filter((block, i) => i === 0 || !isWhole(block) || !isWhole(blocks[i - 1]!) || !touches(blocks[i - 1]!, block));

/** The change last gone to, and where it was in the view then. */
export interface Stop {
  block: Element;
  top: number;
}

/**
 * The change to go to: the one after or before the last, while that is still where it was, else after or
 * before the view's top edge. At an end it goes on from the other. `top` is where one is below that edge.
 */
export function stopFrom(
  stops: readonly Element[], last: Stop | null, step: 1 | -1, top: (block: Element) => number,
): number | null {
  if (stops.length === 0) return null;
  const was = last === null ? -1 : stops.indexOf(last.block);
  if (last !== null && was >= 0 && Math.abs(top(last.block) - last.top) <= 1) return (was + step + stops.length) % stops.length;
  const next = stops.findIndex((block) => top(block) >= -1);
  if (step === 1) return Math.max(next, 0);
  return ((next < 0 ? stops.length : next) - 1 + stops.length) % stops.length;
}
