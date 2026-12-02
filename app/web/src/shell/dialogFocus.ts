/** The tile's `+` button, or null when it is gone or disabled. */
export function addButtonOf(tile: string): HTMLElement | null {
  const found = document.querySelector<HTMLElement>(`[data-tile-id="${CSS.escape(tile)}"] .tile-add`);
  return found !== null && found.isConnected && !(found as HTMLButtonElement).disabled ? found : null;
}

/**
 * Moves the keyboard focus to `target` when it is still in the dialog or on the body, and
 * nowhere else: the user may have gone elsewhere since the gesture.
 */
export function giveFocusTo(dialog: Element | null, target: Element | null): void {
  const active = document.activeElement;
  const mine = active === null || active === document.body || dialog?.contains(active) === true;
  if (mine && target instanceof HTMLElement && target.isConnected) target.focus();
}
