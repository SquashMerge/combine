/**
 * Where web pages are drawn (#458). A page's view belongs to the system and isn't part of this
 * document: it lies over it, or under it while something of Combine's is over its tile. So that it
 * is seen from below, one element paints the whole canvas, with a hole for each page, and nothing
 * between that element and a hole paints a background (webPage.css).
 */

/**
 * Everything of Combine's that can lie over a tile it isn't part of. A test holds this list against
 * the stylesheets, and `lyingOver` finds in a real window what it misses.
 */
export const OVERLAYS = [
  '[role="dialog"]', '[role="alertdialog"]', '[role="menu"]', '[role="listbox"]',
  '.palette-backdrop', '.confirm-backdrop', '.settings-backdrop', '.tracker-popup', '.test-window',
  '.tile-drop-shield', '.client-state-error', '.combine-view__tooltip', '.record-menu',
  // Menus and lists of selects: this is what moves, and it is there a moment before what it holds.
  '.popup-place',
] as const;
const OVER = OVERLAYS.join(',');
const DRAGS = '[data-dragging="true"]';

export interface Rect {
  left: number;
  top: number;
  right: number;
  bottom: number;
}

const meet = (a: Rect, b: Rect): boolean => a.right > b.left && a.left < b.right && a.bottom > b.top && a.top < b.bottom;

/** Whether something of Combine's lies over `hole`, or a drag is under way that could cross it. */
export function isCovered(hole: HTMLElement, rect: Rect): boolean {
  if (document.querySelector(DRAGS) !== null) return true;
  return [...document.querySelectorAll<HTMLElement>(OVER)].some((over) =>
    !hole.contains(over) && !over.contains(hole) && meet(over.getBoundingClientRect(), rect));
}

/** What a press on `hole` would meet instead of it, by the browser's own hit test. For the tests. */
export function lyingOver(hole: HTMLElement, step = 8): Element[] {
  const { left, top, right, bottom } = hole.getBoundingClientRect();
  const along = (from: number, to: number): number[] =>
    // The last step can end past the edge, where what is beside the hole would be met.
    [...Array.from({ length: Math.ceil((to - from) / step) }, (_, at) => from + at * step + 0.5).filter((at) => at < to), to - 0.5];
  const found = new Set<Element>();
  for (const x of along(left, right)) {
    for (const y of along(top, bottom)) {
      const hit = document.elementFromPoint(x, y);
      if (hit !== null && !hole.contains(hit)) found.add(hit);
    }
  }
  return [...found];
}

/** The outline of the whole canvas without `holes`. */
export function canvasClip(holes: readonly Rect[]): string {
  if (holes.length === 0) return '';
  const cut = holes.map(({ left, top, right, bottom }) =>
    `${left}px ${top}px, ${right}px ${top}px, ${right}px ${bottom}px, ${left}px ${bottom}px, ${left}px ${top}px, 0 0`);
  return `polygon(evenodd, 0 0, 100% 0, 100% 100%, 0 100%, 0 0, ${cut.join(', ')})`;
}

/** What is left of `rect` beside `hole`, in parts that don't meet. */
function beside(rect: Rect, hole: Rect): Rect[] {
  if (!meet(rect, hole)) return [rect];
  const [top, bottom] = [Math.max(rect.top, hole.top), Math.min(rect.bottom, hole.bottom)];
  const parts = [
    { ...rect, bottom: top }, { ...rect, top: bottom },
    { ...rect, top, bottom, right: hole.left }, { ...rect, top, bottom, left: hole.right },
  ];
  return parts.filter((part) => part.right > part.left && part.bottom > part.top);
}

let canvas: HTMLElement | null = null;
let ofPages: readonly Rect[] = [];
let ofTest: Rect | null = null;
let shut: readonly Rect[] = [];

/** Cuts the holes the pages shown now are seen through. */
export function cutHoles(holes: readonly Rect[]): void {
  ofPages = holes;
  cut();
}

/**
 * Cuts the one hole through which the window over the tiles shows an agent's test (#563), or closes it. It goes
 * through all that lies under that window, and through the window's own ground. No page's hole is open where the
 * test may still be, which are the places `shut`.
 */
export function cutThrough(hole: Rect | null, places: readonly Rect[]): void {
  ofTest = hole;
  shut = places;
  cut();
}

/** What lies under that window and paints. */
export const UNDER_TEST = '.shell > nav, .shell > .layout, .shell > .layout-error, .client-state-error, .test-ground';
/** But for what is under that window in any case. */
const IN_TILES = OVERLAYS.filter((over) => over !== '.combine-view__tooltip').flatMap((over) => [`.layout ${over}`, `.shell > nav ${over}`]).join(',');

/**
 * Whether something within the tiles or the rail lies over the window that shows a test: a menu or a dialog of a
 * panel, or a tile that is dragged. What has a hole keeps all of its own under that window, so there is to be
 * none then.
 */
export function isCrossed(of: Rect): boolean {
  return [...document.querySelectorAll(IN_TILES)].some((over) => meet(over.getBoundingClientRect(), of));
}

/** What has a hole for the test, and its outline. */
let outlined = new Map<HTMLElement, string>();

function cut(): void {
  const hole = ofTest;
  // Two holes that meet would close each other where they do.
  const taken = hole === null ? shut : [...shut, hole];
  const free = taken.reduce((left, one) => left.flatMap((page) => beside(page, one)), ofPages);
  const holes = hole === null ? free : [hole, ...free];
  if (canvas === null || !canvas.isConnected) {
    if (holes.length === 0) return;
    canvas = document.createElement('div');
    canvas.className = 'web-canvas';
    canvas.setAttribute('aria-hidden', 'true');
    document.body.prepend(canvas);
  }
  canvas.style.clipPath = canvasClip(holes);
  document.documentElement.toggleAttribute('data-web-hole', holes.length > 0);

  const now = new Map<HTMLElement, string>();
  if (hole !== null) {
    for (const element of document.querySelectorAll<HTMLElement>(UNDER_TEST)) {
      const box = element.getBoundingClientRect();
      if (!meet(box, hole)) continue;
      const within = { left: hole.left - box.left, top: hole.top - box.top, right: hole.right - box.left, bottom: hole.bottom - box.top };
      now.set(element, canvasClip([within]));
    }
  }
  for (const element of outlined.keys()) if (!now.has(element)) element.style.clipPath = '';
  // Only what changes, since `watchCover` hears of each one.
  for (const [element, outline] of now) if (outlined.get(element) !== outline) element.style.clipPath = outline;
  outlined = now;
}

/**
 * Calls `changed` when a tile may have moved or something may have come over it, before the change is
 * drawn. Returns what stops it.
 */
export function watchCover(changed: () => void): { watch(element: Element): void; unwatch(element: Element): void; stop(): void } {
  let queued = false;
  let stopped = false;
  const soon = (): void => {
    if (queued) return;
    queued = true;
    queueMicrotask(() => {
      queued = false;
      if (!stopped) changed();
    });
  };
  // A terminal draws all the time and never over another tile, and of all the elements that change
  // their style or class only an overlay says something here. One that moves does so by its own.
  const matters = ({ target, attributeName }: MutationRecord): boolean =>
    target instanceof Element && (attributeName === 'style' || attributeName === 'class' ? target.matches(OVER) : target.closest('.terminal-view') === null);
  const nodes = new MutationObserver((records) => {
    if (records.some(matters)) soon();
  });
  nodes.observe(document.body, {
    childList: true, subtree: true, attributes: true, attributeFilter: ['data-dragging', 'hidden', 'role', 'open', 'style', 'class'],
  });
  const sizes = typeof ResizeObserver === 'function' ? new ResizeObserver(soon) : null;
  window.addEventListener('resize', soon);
  document.addEventListener('scroll', soon, true);
  return {
    watch: (element) => sizes?.observe(element),
    unwatch: (element) => sizes?.unobserve(element),
    stop: () => {
      stopped = true;
      nodes.disconnect();
      sizes?.disconnect();
      window.removeEventListener('resize', soon);
      document.removeEventListener('scroll', soon, true);
    },
  };
}
