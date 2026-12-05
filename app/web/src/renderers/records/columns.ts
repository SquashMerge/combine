import { displayCell } from '../../model/records';
import type { Column } from '../../model/records';
import { el, svgEl } from './dom';

/** The class of the filter button; a click inside it never sorts the header. */
export const FILTER_BUTTON_CLASS = 'records-header-filter';

/** The funnel's outline, in a 12 by 12 box. */
const FUNNEL = 'M1.5 2h9L7 6.25V10l-2 1V6.25Z';

/** The accessible name of a column's filter button. */
export function filterName(column: Column, filtered: boolean): string {
  const label = displayCell(column.label);
  return filtered ? `Filter ${label} (filtered)` : `Filter ${label}`;
}

/** A column's filter button: a funnel, filled while the column is filtered. Its own events stay off the header. */
export function filterButton(column: Column, filtered: boolean): HTMLButtonElement {
  const button = el('button', FILTER_BUTTON_CLASS);
  button.type = 'button';
  button.dataset.focusId = `filter:${column.id}`;
  button.setAttribute('aria-haspopup', 'dialog');
  button.setAttribute('aria-expanded', 'false');
  const funnel = svgEl('svg', {
    width: 12,
    height: 12,
    viewBox: '0 0 12 12',
    stroke: 'currentColor',
    'aria-hidden': 'true',
    focusable: 'false',
  });
  funnel.append(svgEl('path', { d: FUNNEL }));
  button.append(funnel);
  for (const type of ['click', 'dblclick', 'pointerdown']) {
    button.addEventListener(type, (event) => event.stopPropagation());
  }
  markFiltered(button, column, filtered);
  return button;
}

/** Sets the button's name and funnel, and the header's class, to say whether the column is filtered. */
export function markFiltered(button: HTMLButtonElement, column: Column, filtered: boolean): void {
  const name = filterName(column, filtered);
  button.setAttribute('aria-label', name);
  button.title = name;
  button.firstElementChild?.setAttribute('fill', filtered ? 'currentColor' : 'none');
  button.parentElement?.classList.toggle('records-header-filtered', filtered);
}
