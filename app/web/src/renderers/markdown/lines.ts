import type { Token } from 'markdown-it';
import type { BlockLines } from '../../model/render';

/**
 * The source lines of each block element that markdown-it draws from `tokens`, in the order it draws
 * them. A code block's are those of the code itself, without its fence. A table cell has its row's.
 * An item of a tight list has those of its own text, without the blocks inside it. What only holds
 * other blocks may count the blank line after them.
 */
export function blockLines(tokens: readonly Token[]): BlockLines[] {
  const lines: BlockLines[] = [];
  /** The entries of the elements open now, and whether each has text of its own. */
  const open: { at: number; own: boolean }[] = [];
  for (const token of tokens) {
    if (token.nesting < 0) {
      if (!token.hidden) open.pop();
      continue;
    }
    if (token.type === 'inline') continue;
    const inside = open.at(-1);
    // The parser counts from 0 and names the line after the last.
    const [from, after] = token.map ?? [0, 0];
    let own: BlockLines = token.map === null && inside !== undefined ? lines[inside.at]! : [from + 1, Math.max(after, from + 1)];
    if (token.type === 'fence' || token.type === 'code_block') {
      const first = token.type === 'fence' ? from + 2 : from + 1;
      // Without a closing fence the text can end with no line break.
      own = [first, Math.max(first, first + token.content.replace(/\n$/, '').split('\n').length - 1)];
    }
    if (token.hidden) {
      // A tight list draws no paragraph: its text is the item's.
      if (token.nesting === 0 || inside === undefined) continue;
      lines[inside.at] = inside.own ? [lines[inside.at]![0], own[1]] : own;
      inside.own = true;
      continue;
    }
    lines.push(own);
    if (token.nesting > 0) open.push({ at: lines.length - 1, own: false });
  }
  return lines;
}
