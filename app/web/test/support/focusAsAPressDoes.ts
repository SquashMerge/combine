import { act } from '@testing-library/react';

const FOCUSABLE = 'button, input, select, textarea, [tabindex]';

/**
 * Moves the focus as a browser does on a press: to the nearest focusable element at or above the
 * pressed one. jsdom doesn't move it, so this stands in for the press itself.
 */
export function focusAsAPressDoes(pressed: Element): void {
  act(() => pressed.closest<HTMLElement>(FOCUSABLE)?.focus());
}
