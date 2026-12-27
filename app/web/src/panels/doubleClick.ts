/**
 * Makes a double click one press: its second half would undo the first, or land on what is there now,
 * select a word of it and take the focus from the box that has just opened. It lasts until the next press.
 */
export function ignoreDoubleClick(): void {
  const rest = (event: MouseEvent) => {
    if (event.detail > 1) {
      event.preventDefault();
      event.stopPropagation();
    } else if (event.type === 'mousedown') {
      window.removeEventListener('mousedown', rest, true);
      window.removeEventListener('click', rest, true);
    }
  };
  window.addEventListener('mousedown', rest, true);
  window.addEventListener('click', rest, true);
}
