/**
 * The figure a Mermaid block of a Markdown document has beside its code, as the first thing in its
 * `pre`: the drawing, or why there is none. The document's text is its source alone, so nothing that
 * reads the document reads a figure (SPEC.md, Diagrams in a document).
 */
export const FIGURE_CLASS = 'combine-figure';
/** On a `pre` whose code is hidden behind its drawing. */
export const COVERED = 'data-drawn';
/** Bubbles from a `pre` when its figure comes, or covers its code or not. The page may keep its size then. */
export const FIGURE_EVENT = 'combine-figure';

/** Whether a code block's `code` is Mermaid. */
export const isMermaid = (code: Element): boolean =>
  [...code.classList].some((name) => name.toLowerCase() === 'language-mermaid');

export const isFigure = (node: Node): boolean => node instanceof Element && node.classList.contains(FIGURE_CLASS);

/** The `pre` whose drawing hides `node`. */
export const coverOf = (node: Node): Element | null =>
  (node instanceof Element ? node : node.parentElement)?.closest(`pre[${COVERED}]`) ?? null;

/** The diagram drawn for a `pre`, whether it is hidden or not; `null` when none is. */
export const diagramOf = (pre: Element): Element | null =>
  pre.querySelector(`:scope > .${FIGURE_CLASS} > .combine-mermaid`);

/** Where something of a document is on the page. Hidden source has no box, so its drawing's stands for it. */
export const boxOf = (of: Element | Range): DOMRect =>
  ((of instanceof Range ? coverOf(of.startContainer) : null) ?? of).getBoundingClientRect();

/** What a node says, without figures. */
export function wordsOf(node: Node): string {
  if (!(node instanceof Element) || node.getElementsByClassName(FIGURE_CLASS).length === 0) return node.textContent ?? '';
  return [...node.childNodes].filter((child) => !isFigure(child)).map(wordsOf).join('');
}
