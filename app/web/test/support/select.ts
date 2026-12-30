import { fireEvent, within } from '@testing-library/react';

/** The open list of `field`, opened with a key if it isn't open. */
export function openList(field: HTMLElement): HTMLElement {
  if (field.getAttribute('aria-expanded') !== 'true') fireEvent.keyDown(field, { key: 'ArrowDown' });
  return document.getElementById(field.getAttribute('aria-controls')!)!;
}

/** What `field` can be. The list is closed again. */
export function choicesOf(field: HTMLElement) {
  const choices = within(openList(field)).getAllByRole('option').map((option) => ({
    value: option.dataset['value']!, textContent: option.textContent, disabled: option.getAttribute('aria-disabled') === 'true', title: option.title,
  }));
  fireEvent.keyDown(document.activeElement!, { key: 'Escape' });
  return choices;
}

/** Opens `field` and presses the choice with `value`. */
export function chooseIn(field: HTMLElement, value: string): void {
  const option = openList(field).querySelector<HTMLElement>(`[data-value="${CSS.escape(value)}"]`);
  if (option === null) throw new Error(`no choice ${value}`);
  fireEvent.pointerDown(option);
  fireEvent.mouseDown(option);
  fireEvent.mouseUp(option);
  fireEvent.click(option);
}
