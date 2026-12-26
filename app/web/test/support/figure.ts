import { COVERED, FIGURE_CLASS, FIGURE_EVENT } from '../../src/panels/figure';

/** What a Mermaid block of a document can show. `code` is before anything came. */
export const FIGURE_STATES = ['code', 'drawn', 'failed', 'source'] as const;

/** Gives a code block a figure by hand, with words of its own in it. */
export function putFigure(pre: Element, state: (typeof FIGURE_STATES)[number] = 'drawn'): void {
  pre.querySelector(`.${FIGURE_CLASS}`)?.remove();
  pre.toggleAttribute(COVERED, state === 'drawn');
  if (state !== 'code') {
    const figure = document.createElement('div');
    figure.className = FIGURE_CLASS;
    figure.innerHTML = state === 'failed' ? '<div>Not drawn, line 3: One two</div>'
      : '<button type="button">Source</button><div class="combine-mermaid"><svg><title>One two</title><text>One two</text><a><text>Load</text></a></svg></div>';
    pre.prepend(figure);
  }
  pre.dispatchEvent(new CustomEvent(FIGURE_EVENT, { bubbles: true }));
}
