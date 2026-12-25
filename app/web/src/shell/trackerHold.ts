/**
 * Keeps what the user reads or points at where it is while the Tracker's list changes. In the rail
 * the section grows upwards, over the spaces, and its rows are pushed down. So while the user is in
 * the rail the section keeps its height, and while they are in the list its row keeps its place; a
 * new row is then found by scrolling.
 */

/** Where the parts of the list were, before an update: those to hold in place, the wanted one first and then those above it. */
export type Places = { place: string; top: number }[];

const parts = (list: HTMLElement): HTMLElement[] => [...list.querySelectorAll<HTMLElement>('[data-place]')];
const topIn = (scroller: HTMLElement, part: HTMLElement): number =>
  part.getBoundingClientRect().top - scroller.getBoundingClientRect().top;

/** `leaves` is set for a row the user has just acted on: the list closes behind it, not after it. */
export function placesOf(scroller: HTMLElement, wanted: string, leaves: boolean): Places {
  const all = parts(scroller);
  const at = all.findIndex((part) => part.dataset['place'] === wanted);
  const tops = all.slice(0, at + 1).reverse().map((part) => ({ place: part.dataset['place'] ?? '', top: topIn(scroller, part) }));
  // Of the parts above only those in sight say anything to the user.
  return tops.filter(({ top }, index) => (index === 0 ? !leaves : top >= 0));
}

/** The nearest there is to a scroll position, and the room above or below that makes up the rest. */
export function scrollFor(wanted: number, furthest: number): { scrollTop: number; above: number; below: number } {
  return { scrollTop: Math.max(0, wanted), above: Math.max(0, -wanted), below: Math.max(0, wanted - furthest) };
}

function room(scroller: HTMLElement, above: number, below: number): void {
  scroller.style.paddingTop = above === 0 ? '' : `${above}px`;
  scroller.style.paddingBottom = below === 0 ? '' : `${below}px`;
}

/** Gives the first part still there the place it had. */
export function hold(scroller: HTMLElement, places: Places): void {
  room(scroller, 0, 0);
  const kept = parts(scroller);
  for (const { place, top } of places) {
    const part = kept.find((candidate) => candidate.dataset['place'] === place);
    if (part === undefined) continue;
    const to = scrollFor(topIn(scroller, part) + scroller.scrollTop - top, scroller.scrollHeight - scroller.clientHeight);
    room(scroller, to.above, to.below);
    // The browser cuts it to a whole pixel, which would add up over many updates.
    scroller.scrollTop = Math.round(to.scrollTop);
    return;
  }
}

/** Takes away the room `hold` made. */
export function release(scroller: HTMLElement): void {
  room(scroller, 0, 0);
}

/** The open row the user may be reading: the first one in sight. */
export function rowRead(scroller: HTMLElement): string | null {
  const limits = scroller.getBoundingClientRect();
  const row = [...scroller.querySelectorAll<HTMLElement>('li[data-open]')].find((open) => {
    const { top, bottom } = open.getBoundingClientRect();
    return bottom >= limits.top && top <= limits.bottom;
  });
  return row?.dataset['place'] ?? null;
}

/** The part of this name, or with none there the last one in sight: the pointer is then in the room under it. */
export function placeIn(scroller: HTMLElement, place: string | null): string | null {
  const all = parts(scroller);
  if (place !== null && all.some((part) => part.dataset['place'] === place)) return place;
  const { bottom } = scroller.getBoundingClientRect();
  return all.filter((part) => part.getBoundingClientRect().top < bottom).at(-1)?.dataset['place'] ?? null;
}

/** What `keepHeight` needs to know from before an update. */
export interface SectionBefore {
  height: number;
  empty: boolean;
}

export const sectionBefore = (section: HTMLElement): SectionBefore =>
  ({ height: section.offsetHeight, empty: section.childElementCount === 0 || section.hidden === true });

/** Keeps the section's height. One that was empty may take room that is free, and else shows later. */
export function keepHeight(section: HTMLElement, before: SectionBefore): void {
  if (!before.empty) {
    section.style.height = `${before.height}px`;
    return;
  }
  freeHeight(section);
  const spaces = section.previousElementSibling;
  section.hidden = spaces !== null && spaces.scrollHeight > spaces.clientHeight;
}

/** Lets the section have the height its rows need again. */
export function freeHeight(section: HTMLElement): void {
  section.style.height = '';
  section.hidden = false;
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
