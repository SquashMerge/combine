/** Ctrl and a click is a right-click on a Mac, and the click still comes after it: it isn't one on what lies there. */
export function dropClick(): void {
  const drop = (event: MouseEvent) => {
    window.removeEventListener('click', drop, true);
    window.removeEventListener('mousedown', drop, true);
    if (event.type === 'mousedown' || !event.ctrlKey) return;
    event.preventDefault();
    event.stopPropagation();
  };
  window.addEventListener('click', drop, true);
  window.addEventListener('mousedown', drop, true);
}
