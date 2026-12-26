import { act } from '@testing-library/react';
import { showFileChanges } from '../../src/panels/fileBase';
import { drawnText } from '../../src/panels/findInText';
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

/** The old text as the marks have it, without its white space: what is gone and what is neither new nor tinted, in order. */
export function oldWords(root: Element, added: readonly AbstractRange[]): string {
  const cuts = new Map<Node, [start: number, end: number][]>();
  const texts: Text[] = [];
  const visit = (node: Node): void => {
    if (node instanceof Text) texts.push(node);
    else if (!(node instanceof Element) || !node.matches('.combine-new, .combine-change-note, .combine-figure, .combine-task')) node.childNodes.forEach(visit);
  };
  visit(root);
  for (const { startContainer, startOffset, endContainer, endOffset } of added) {
    const [first, last] = [texts.indexOf(startContainer as Text), texts.indexOf(endContainer as Text)];
    texts.slice(first, last + 1).forEach((text, i) => {
      // An old word can stand between two new ones, but for the reader it is old.
      if (text.parentElement!.closest('.combine-removed') !== null) return;
      cuts.set(text, [...cuts.get(text) ?? [], [i === 0 ? startOffset : 0, first + i === last ? endOffset : text.length]]);
    });
  }
  return texts.map((text) => text.data.split('').filter((_, i) => !(cuts.get(text) ?? []).some(([start, end]) => i >= start && i < end)).join(''))
    .join('').replace(/\s+/g, '');
}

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
