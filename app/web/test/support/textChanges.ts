import { act } from '@testing-library/react';
import { showFileChanges } from '../../src/panels/fileBase';
import { isBeside, REMOVED_CLASS } from '../../src/panels/figure';
import { drawnText, isBlock } from '../../src/panels/findInText';
import type { TextChanges } from '../../src/panels/textChanges';
import { MAX_FILE_BYTES } from '../../src/renderers/outcome';
import { renderMarkdown } from '../../src/renderers/markdown/render';
import type { MemoryPanelPort } from './memoryPanelPort';
import { HOST } from './viewPanel';

/** A document as the panel draws it, with the markup of its top-level blocks and their lines. */
export async function drawn(source: string) {
  const outcome = await renderMarkdown(source, MAX_FILE_BYTES);
  if (!outcome.ok) throw new Error(outcome.error.message);
  const root = outcome.fragment.firstElementChild!;
  return { root, keys: [...root.children].map((block) => block.outerHTML), lines: outcome.lines! };
}

/** Draws a document once, for as many copies of it as are needed: drawing takes far longer than comparing. */
export async function drawing(source: string): Promise<() => Awaited<ReturnType<typeof drawn>>> {
  const { root, ...rest } = await drawn(source);
  return () => ({ root: root.cloneNode(true) as Element, ...rest });
}

/**
 * The marks of a document in words, one line for each marked block: how it is marked and what it is,
 * and what it says, with `[-old-]` words and `{+new+}` ones.
 */
export function sketch(changes: TextChanges, added: readonly AbstractRange[]): string[] {
  const looks: [name: string, sign: string][] = [
    ['combine-new', '+'], ['combine-removed', '-'], ['combine-edit--format', '~'], ['combine-edit', '*'],
  ];
  const own = (block: Element, node: Node = block): string => [...node.childNodes].map((child) => {
    if (child instanceof Element) {
      if (child.nodeName === 'DEL') return `[-${child.textContent}-]`;
      if (child !== block && changes.marked.blocks.includes(child)) return '';
      const nested = block.nodeName === 'LI' && /^(UL|OL|PRE|BLOCKQUOTE)$/.test(child.nodeName) && !block.matches('.combine-new, .combine-removed');
      if (nested) return '';
      return child.classList.contains('combine-task--edit') ? `<${child.textContent![0]}>` : own(block, child);
    }
    const { data } = child as Text;
    let said = '';
    for (let i = 0; i <= data.length; i += 1) {
      if (added.some((range) => range.endContainer === child && range.endOffset === i)) said += '+}';
      if (added.some((range) => range.startContainer === child && range.startOffset === i)) said += '{+';
      said += data[i] ?? '';
    }
    return said;
  }).join('');
  return changes.marked.blocks.map((block) => {
    const look = looks.find(([name]) => block.classList.contains(name))?.[1] ?? '?';
    return `${look} ${block.nodeName.toLowerCase()} ${own(block).trim().replace(/\n+/g, '⏎')}`;
  });
}

/** Where the new words are in each of `texts`, which are in the order of the document. */
function newIn(texts: readonly Text[], added: readonly AbstractRange[]): Map<Node, [start: number, end: number][]> {
  const cuts = new Map<Node, [start: number, end: number][]>();
  for (const { startContainer, startOffset, endContainer, endOffset } of added) {
    const [first, last] = [texts.indexOf(startContainer as Text), texts.indexOf(endContainer as Text)];
    texts.slice(first, last + 1).forEach((text, i) => {
      // An old word can stand between two new ones, but for the reader it is old.
      if (text.parentElement!.closest('.combine-removed') !== null) return;
      cuts.set(text, [...cuts.get(text) ?? [], [i === 0 ? startOffset : 0, first + i === last ? endOffset : text.length]]);
    });
  }
  return cuts;
}

/** The old text as the marks have it, without its white space: what is gone and what is neither new nor tinted, in order. */
export function oldWords(root: Element, added: readonly AbstractRange[], but: readonly Element[] = []): string {
  const texts: Text[] = [];
  const visit = (node: Node): void => {
    if (but.includes(node as Element)) return;
    if (node instanceof Text) texts.push(node);
    else if (!(node instanceof Element) || !node.matches('.combine-new, .combine-change-note, .combine-figure, .combine-task')) node.childNodes.forEach(visit);
  };
  visit(root);
  const cuts = newIn(texts, added);
  return texts.map((text) => text.data.split('').filter((_, i) => !(cuts.get(text) ?? []).some(([start, end]) => i >= start && i < end)).join(''))
    .join('').replace(/\s+/g, '');
}

/** What is of the document's own on the lines of text beside a block, before it or after it. */
function besideBlock(block: Element, side: 'previousSibling' | 'nextSibling'): boolean {
  for (let node = block[side]; node !== null && !(isBlock(node)); node = node[side]) {
    if (!isBeside(node) && (/\S/.test(node.textContent!) || (node instanceof Element && (node.matches('img, br, .combine-task') || node.querySelector('img, br') !== null)))) return true;
  }
  return false;
}
const goneBlocks = (root: Element) => [...root.querySelectorAll(`.${REMOVED_CLASS}:not(del)`)];

/** The blocks that are gone and stand in a line of text: with some of it on both sides, or in its markup, or hidden. */
export const misplaced = (root: Element): string[] => goneBlocks(root).filter((block) =>
  !(block.parentElement === root || (isBlock(block.parentElement) && block.parentElement!.nodeName !== 'P')) || block.closest('[aria-hidden]') !== null
  || (besideBlock(block, 'previousSibling') && besideBlock(block, 'nextSibling'))).map((block) => block.outerHTML);

/** The blocks that are gone and stand after a line of text, so that they can have been in it. */
export const blocksAfterText = (root: Element): Element[] => goneBlocks(root).filter((block) =>
  block.closest('li') !== null && (besideBlock(block, 'previousSibling') || lastOwn(block)?.nodeName === 'P'));
function lastOwn(block: Element): Element | null {
  let last = block.previousElementSibling;
  while (last !== null && isBeside(last)) last = last.previousElementSibling;
  return last;
}

/** Whether `text` without each of `parts`, which are in it in their order, is `rest`. */
export function hasWithout(text: string, parts: readonly string[], rest: string): boolean {
  const [part, ...others] = parts;
  if (part === undefined) return text === rest;
  for (let at = text.indexOf(part); at >= 0 && text.slice(0, at) === rest.slice(0, at); at = text.indexOf(part, at + 1)) {
    if (hasWithout(text.slice(at + part.length), others, rest.slice(at))) return true;
  }
  return false;
}

/** What a reader meets in a marked document: an old word by its number, or `null` for a new one, a sign, an image, a line break or a box. */
interface Met {
  old: number | null;
  /** Whether it is a new word. */
  isNew: boolean;
  /** What it stands in, when that is gone. */
  gone: Element | null;
  /** The text between two blocks that stay, or beside one, by number. */
  run: number;
  /** Whether it stands in the first paragraph of an item, where no block can. */
  inParagraph: boolean;
}

/**
 * What is out of its order in the marks of a document from `numberedPair`. Old words, gone or not, are in the old order, and
 * so are the blocks that are gone. Only such a block may come later than an old word that was after it: when it stood inside of a run.
 * Old words stand before the new ones for them.
 */
export function outOfOrder(root: Element, added: readonly AbstractRange[]): string[] {
  const texts: Text[] = [];
  const all = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
  while (all.nextNode() !== null) texts.push(all.currentNode as Text);
  const cuts = newIn(texts, added);
  const met: Met[] = [];
  let run = 0;
  const visit = (node: Node, gone: Element | null, isNew: boolean, inParagraph: boolean): void => {
    if (node instanceof Text) {
      for (const { 0: { length }, 1: old, index } of node.data.matchAll(/[wn](\d+)e|\S/g)) {
        if (old === undefined && gone !== null) continue;
        const fresh = old === undefined || isNew || node.data[index] === 'n' || (cuts.get(node) ?? []).some(([start, end]) => index < end && index + length > start);
        met.push({ old: fresh ? null : Number(old), isNew: fresh && old !== undefined, gone, run, inParagraph });
      }
      return;
    }
    if (!(node instanceof Element) || node.matches('.combine-change-note, .combine-figure')) return;
    if (node.matches('img, br, .combine-task')) {
      if (gone === null) met.push({ old: null, isNew: false, gone, run, inParagraph });
      return;
    }
    const isGone = gone === null && node.classList.contains(REMOVED_CLASS);
    const isLead = node.nodeName === 'P' && node.parentElement!.nodeName === 'LI' && [...node.parentElement!.children].find((one) => !one.classList.contains(REMOVED_CLASS)) === node;
    const parts = gone === null && !isGone && isBlock(node) && !isLead;
    if (parts) run += 1;
    for (const child of node.childNodes) visit(child, gone ?? (isGone ? node : null), isNew || node.classList.contains('combine-new'), inParagraph || isLead);
    if (parts) run += 1;
  };
  visit(root, null, false, false);

  const faults: string[] = [];
  const inBlock = ({ gone }: Met) => gone !== null && gone.nodeName !== 'DEL';
  const old = met.flatMap((one, at) => (one.old === null ? [] : [{ ...one, old: one.old, at }]));
  const sorted = (what: string, some: readonly { old: number }[]) => some.forEach((one, i) => {
    if (i > 0 && some[i - 1]!.old >= one.old) faults.push(`${what}: ${one.old} after ${some[i - 1]!.old}`);
  });
  met.forEach((one, i) => {
    if (one.gone?.nodeName === 'DEL' && met[i - 1]?.isNew === true && met[i - 1]!.run === one.run) faults.push(`word ${one.old} after the new one for it`);
  });
  sorted('words', old.filter((one) => !inBlock(one)));
  sorted('blocks', old.filter(inBlock));
  for (const block of old.filter(inBlock)) {
    const later = old.filter((one) => !inBlock(one) && one.at < block.at && one.old > block.old);
    const sooner = old.filter((one) => !inBlock(one) && one.at > block.at && one.old < block.old);
    if (sooner.length > 0) faults.push(`block ${block.old} before ${sooner[0]!.old}`);
    if (later.length === 0) continue;
    if (later.some((one) => one.run !== block.run)) faults.push(`block ${block.old} in another run than ${later[0]!.old}`);
    // Old words count in a paragraph, which has them inside.
    const stays = met.map((one, at) => ({ ...one, at })).filter((one) => one.run === block.run && (one.gone === null || (one.inParagraph && !inBlock(one))));
    const next = later[0]!.at;
    const before = stays.some((one) => one.at < next && !one.isNew && (one.old === null || one.old < block.old));
    if (!before || !stays.some((one) => one.at >= next)) faults.push(`block ${block.old} after ${later[0]!.old}, but not from inside of a run`);
  }
  return faults;
}

/** An image, which says nothing. */
export const DOT = '![dot](data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7)';

/** What may never change with the marks: the text, the places of its blocks and their lines. */
export const textOf = (root: Element) => {
  const { plain, blocks } = drawnText(root);
  return { plain, blocks: [...blocks].map(([node, place]) => [node.nodeName, ...place]) };
};

/** Has a mounted file panel show what changed since `before`; `null` turns that off. */
export function compareWith(port: MemoryPanelPort, before: string | null): void {
  act(() => {
    if (before !== null) port.autoBase = () => ({ path: 'docs/plan.md', base: 'origin/main', commit: '9c1185a5c5e9', version: { type: 'text', blob: before, text: before } });
    showFileChanges(HOST, '/work', 'p', before !== null);
  });
}
