/**
 * Keeps what the user reads or points at in the Tracker where it is while its list changes. The
 * section grows upwards and its rows are pushed down, so while it is held it keeps its height and
 * the row in question its place; a new row is then found by scrolling.
 */

/** Where the parts of the list were, before an update. */
export interface Places {
  height: number;
  /** The parts to hold in place, the wanted one first and then those above it, by `data-place`. */
  tops: { place: string; top: number }[];
}

const parts = (list: HTMLElement): HTMLElement[] => [...list.querySelectorAll<HTMLElement>('[data-place]')];
const topIn = (scroller: HTMLElement, part: HTMLElement): number =>
  part.getBoundingClientRect().top - scroller.getBoundingClientRect().top;

/** `leaves` is set for a row the user has just acted on: the list closes behind it, not after it. */
export function placesOf(scroller: HTMLElement, wanted: string, leaves: boolean): Places {
  const all = parts(scroller);
  const at = all.findIndex((part) => part.dataset['place'] === wanted);
  const tops = all.slice(0, at + 1).reverse().map((part) => ({ place: part.dataset['place'] ?? '', top: topIn(scroller, part) }));
  // Of the parts above only those in sight say anything to the user.
  return { height: scroller.offsetHeight, tops: tops.filter(({ top }, index) => (index === 0 ? !leaves : top >= 0)) };
}

/** The nearest there is to a scroll position, and the room above or below that makes up the rest. */
export function scrollFor(wanted: number, furthest: number): { scrollTop: number; above: number; below: number } {
  return { scrollTop: Math.max(0, wanted), above: Math.max(0, -wanted), below: Math.max(0, wanted - furthest) };
}

function room(scroller: HTMLElement, above: number, below: number): void {
  scroller.style.paddingTop = above === 0 ? '' : `${above}px`;
  scroller.style.paddingBottom = below === 0 ? '' : `${below}px`;
}

/** Gives the section the height it had and the first part still there the place it had. */
export function hold(scroller: HTMLElement, places: Places): void {
  scroller.style.height = `${places.height}px`;
  room(scroller, 0, 0);
  const kept = parts(scroller);
  for (const { place, top } of places.tops) {
    const part = kept.find((candidate) => candidate.dataset['place'] === place);
    if (part === undefined) continue;
    const to = scrollFor(topIn(scroller, part) + scroller.scrollTop - top, scroller.scrollHeight - scroller.clientHeight);
    room(scroller, to.above, to.below);
    scroller.scrollTop = to.scrollTop;
    return;
  }
}

/** Lets the section have the height its rows need again. */
export function release(scroller: HTMLElement): void {
  scroller.style.height = '';
  room(scroller, 0, 0);
}

/** Scrolls a part into the section's sight, its top first if it is taller. */
export function reveal(scroller: HTMLElement, place: string): void {
  const part = parts(scroller).find((candidate) => candidate.dataset['place'] === place);
  if (part === undefined) return;
  const top = topIn(scroller, part);
  const over = top + part.offsetHeight - scroller.clientHeight;
  if (top < 0 || part.offsetHeight > scroller.clientHeight) scroller.scrollTop += top;
  else if (over > 0) scroller.scrollTop += over;
}
