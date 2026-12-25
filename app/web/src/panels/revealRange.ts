import { boxOf, coverOf } from './figure';

/** Scrolls a part of a drawn document to the middle of the view, unless `inView` says it is there. */
export function revealRange(range: Range, scroller: Element, inView?: () => boolean): void {
  revealBox((coverOf(range.startContainer) ?? range.startContainer).parentElement, () => boxOf(range), scroller, inView);
}

/** The same for what has its box at `box`, inside `parent`. Of one higher than the view, its top is shown. */
export function revealBox(
  parent: Element | null, box: () => DOMRect, scroller: Element,
  inView = () => {
    const [at, { top }] = [box(), scroller.getBoundingClientRect()];
    return at.top >= top && at.bottom <= top + scroller.clientHeight;
  },
): void {
  // A long line of code or a wide table scrolls sideways on its own.
  for (let around = parent; around !== null; around = around.parentElement) {
    if (around.scrollWidth > around.clientWidth) {
      const match = box();
      const { left } = around.getBoundingClientRect();
      if (match.left < left || match.right > left + around.clientWidth) {
        around.scrollLeft += match.left - left - around.clientWidth / 2;
      }
    }
    if (around === scroller) break;
  }
  if (inView()) return;
  const match = box();
  const { top } = scroller.getBoundingClientRect();
  scroller.scrollTop += match.top - top - Math.max(0, scroller.clientHeight - match.height) / 2;
}
