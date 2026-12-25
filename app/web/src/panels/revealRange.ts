/** Scrolls a part of a drawn document to the middle of the view, unless `inView` says it is there. */
export function revealRange(range: Range, scroller: Element, inView: () => boolean): void {
  // A long line of code or a wide table scrolls sideways on its own.
  for (let box = range.startContainer.parentElement; box !== null; box = box.parentElement) {
    if (box.scrollWidth > box.clientWidth) {
      const match = range.getBoundingClientRect();
      const { left } = box.getBoundingClientRect();
      if (match.left < left || match.right > left + box.clientWidth) {
        box.scrollLeft += match.left - left - box.clientWidth / 2;
      }
    }
    if (box === scroller) break;
  }
  if (inView()) return;
  const match = range.getBoundingClientRect();
  const { top } = scroller.getBoundingClientRect();
  scroller.scrollTop += match.top - top - (scroller.clientHeight - match.height) / 2;
}
