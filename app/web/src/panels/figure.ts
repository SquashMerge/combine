/**
 * What stands in a drawn Markdown document beside its text: the figures of its diagrams, the lines its
 * permalinks name, and the pieces of an older text (`textChanges.ts`). The document's text is that of
 * its file alone, so whatever reads the document passes over them all.
 *
 * The figure a Mermaid block of a Markdown document has beside its code, as the first thing in its
 * `pre`: the drawing, or why there is none (SPEC.md, Diagrams in a document).
 */
export const FIGURE_CLASS = 'combine-figure';
/** On a `pre` whose code is hidden behind its drawing. */
export const COVERED = 'data-drawn';
/** Bubbles from a `pre` when its figure comes, or covers its code or not. The page may keep its size then. */
export const FIGURE_EVENT = 'combine-figure';

/** Whether a code block's `code` is Mermaid. */
export const isMermaid = (code: Element): boolean =>
  [...code.classList].some((name) => name.toLowerCase() === 'language-mermaid');

/** On each piece that is no longer in the document. */
export const REMOVED_CLASS = 'combine-removed';
/** On the box of lines below a permalink (`noteSnippets.ts`). */
export const SNIPPET_CLASS = 'combine-snippet';
/** On what is said of a block's changes. */
export const CHANGE_NOTE_CLASS = 'combine-change-note';
const BESIDE = [FIGURE_CLASS, REMOVED_CLASS, CHANGE_NOTE_CLASS, SNIPPET_CLASS].map((name) => `.${name}`).join(', ');

/** Whether a node is beside the document's text, and no part of it. */
export const isBeside = (node: Node): boolean => node instanceof Element && node.matches(BESIDE);

/** The elements in one that are part of the document. */
export const childrenOf = (parent: Element): Element[] => [...parent.children].filter((child) => !isBeside(child));

/** The `pre` whose drawing hides `node`. */
export const coverOf = (node: Node): Element | null =>
  (node instanceof Element ? node : node.parentElement)?.closest(`pre[${COVERED}]`) ?? null;

/** The diagram drawn for a `pre`, whether it is hidden or not; `null` when none is. */
export const diagramOf = (pre: Element): Element | null =>
  pre.querySelector(`:scope > .${FIGURE_CLASS} > .combine-mermaid`);

/** Where something of a document is on the page. Hidden source has no box, so its drawing's stands for it. */
export const boxOf = (of: Element | Range): DOMRect =>
  ((of instanceof Range ? coverOf(of.startContainer) : null) ?? of).getBoundingClientRect();

/** What a node says, without what is beside its text. */
export function wordsOf(node: Node): string {
  if (!(node instanceof Element) || node.querySelector(BESIDE) === null) return node.textContent ?? '';
  return [...node.childNodes].filter((child) => !isBeside(child)).map(wordsOf).join('');
}
