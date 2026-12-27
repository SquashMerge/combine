import { useCallback, useLayoutEffect, useRef } from 'react';
import { truncateText } from './binder';
import { focusGivenBack, viewElementIsLive } from './viewEvents';
import type { FocusTooltip } from './viewEvents';

export const VIEW_TOOLTIP_DELAY_MS = 500;
export const VIEW_TOOLTIP_MAX_LENGTH = 1000;
export const VIEW_TOOLTIP_ID = 'combine-view-tooltip';

const GAP = 4;
const MARGIN = 4;

/**
 * A site's text is read whenever it is needed, so a provider reads the latest drawing. A `cell`
 * site stands for its parent's box (a table cell, padding included), and its text is decided only
 * when a tooltip would show: hovering starts the delay for it even while its text is empty.
 */
interface Entry {
  text: () => string;
  cell: boolean;
  node?: (() => Element) | undefined;
}

export interface ViewTooltipOptions {
  cell?: boolean;
  /** The element a hover tooltip describes, its node, when that isn't the site: a cell's default names the cell. */
  node?: () => Element;
}

const sites = new WeakMap<Element, Entry>();

interface Active {
  /** What the pointer is over (hover) or the focused site: what a delay's check starts from. */
  key: Element;
  /** The site whose text shows, once it shows: continuity and dismissal follow it. */
  site: Element;
  trigger: 'hover' | 'focus';
  timer?: ReturnType<typeof setTimeout>;
  element?: HTMLElement;
  described?: { element: Element; previous: string | null };
}

interface Box { left: number; top: number; bottom: number }
interface Size { width: number; height: number }

let active: Active | null = null;
let suppressed: Element | null = null;
/** Where the pointer was last seen. */
let pointer = { x: 0, y: 0 };
/** The node of a dismissed tooltip was drawn anew under a pointer that rests: it is on no new node. */
let resting = false;
let keyboard = true;
let holders = 0;
let release: (() => void) | null = null;

export function placeViewTooltip(site: Box, size: Size, view: Size): { left: number; top: number } {
  const left = Math.max(MARGIN, Math.min(site.left, view.width - MARGIN - size.width));
  let top = site.bottom + GAP;
  if (top + size.height > view.height - MARGIN) top = site.top - GAP - size.height;
  return { left, top: Math.max(MARGIN, top) };
}

function textOf(site: Element): string {
  return sites.get(site)?.text() ?? '';
}

/** The site `element` hits: itself, or the cell site it is the box of. */
function siteAt(element: Element): Element | undefined {
  if (sites.has(element)) return element;
  const child = element.firstElementChild;
  return child !== null && sites.get(child)?.cell === true ? child : undefined;
}

function elementOf(target: EventTarget | null): Element | null {
  return target instanceof Element ? target : target instanceof Node ? target.parentElement : null;
}

/** The innermost site at or above `target` whose text, read now, isn't empty. */
function resolve(target: EventTarget | null): Element | null {
  for (let element = elementOf(target); element !== null; element = element.parentElement) {
    const site = siteAt(element);
    if (site !== undefined && textOf(site) !== '') return site;
  }
  return null;
}

/** What the pointer is over: the innermost site with text now, or a cell site, whose text waits. */
function hovered(target: EventTarget | null): Element | null {
  for (let element = elementOf(target); element !== null; element = element.parentElement) {
    const site = siteAt(element);
    if (site !== undefined && (sites.get(site)!.cell || textOf(site) !== '')) return site;
  }
  return null;
}

/** Whether the pointer over `key` may still be on `node`'s node: it is that site, or a cell inside it. */
function within(node: Element, key: Element): boolean {
  return key === node || (sites.get(key)?.cell === true && node.contains(key));
}

function hoverNode(site: Element): Element {
  return sites.get(site)?.node?.() ?? site;
}

function boxOf(site: Element): Element {
  return sites.get(site)?.cell === true ? site.parentElement ?? site : site;
}

function restore(): void {
  const described = active?.described;
  if (described === undefined) return;
  if (described.previous === null) described.element.removeAttribute('aria-describedby');
  else described.element.setAttribute('aria-describedby', described.previous);
  delete active!.described;
}

function describe(element: Element): void {
  if (active === null) return;
  restore();
  const previous = element.getAttribute('aria-describedby');
  active.described = { element, previous };
  element.setAttribute('aria-describedby', previous === null ? VIEW_TOOLTIP_ID : `${previous} ${VIEW_TOOLTIP_ID}`);
}

/** The one way a pending hover check stops: every transition that keeps or replaces `active` goes through it. */
function cancelPending(): void {
  if (active?.timer === undefined) return;
  clearTimeout(active.timer);
  delete active.timer;
}

function clear(): void {
  if (active === null) return;
  cancelPending();
  restore();
  active.element?.remove();
  active = null;
}

function place(site: Element, element: HTMLElement): void {
  const root = site.ownerDocument.documentElement;
  const box = boxOf(site).getBoundingClientRect();
  const size = element.getBoundingClientRect();
  const { left, top } = placeViewTooltip(
    box, { width: size.width, height: size.height }, { width: root.clientWidth, height: root.clientHeight },
  );
  element.style.left = `${left}px`;
  element.style.top = `${top}px`;
}

function show(site: Element, trigger: 'hover' | 'focus', described: Element, key = site): void {
  const text = textOf(site);
  clear();
  if (text === '' || !viewElementIsLive(site)) return;
  const owner = site.ownerDocument;
  const element = owner.createElement('div');
  element.className = 'combine-view__tooltip';
  element.setAttribute('role', 'tooltip');
  element.id = VIEW_TOOLTIP_ID;
  element.textContent = truncateText(text, VIEW_TOOLTIP_MAX_LENGTH);
  owner.body.append(element);
  active = { key, site, trigger, element };
  place(site, element);
  describe(described);
}

/**
 * Texts are read, and cells measured, when the delay from `key` ends: the innermost site from `key`
 * outward with text then shows, unless it is the one already showing or the one dismissed.
 */
function schedule(key: Element): void {
  cancelPending();
  const pending = active!;
  pending.timer = setTimeout(() => {
    delete pending.timer;
    if (active !== pending) return;
    const site = resolve(key);
    if (pending.element !== undefined && site === pending.site) return;
    if (site === null || site === suppressed) {
      if (pending.element !== undefined) clear();
      return;
    }
    show(site, 'hover', hoverNode(site), key);
  }, VIEW_TOOLTIP_DELAY_MS);
}

function onMouseMove(event: Event): void {
  const { clientX: x, clientY: y } = event as MouseEvent;
  if (x !== pointer.x || y !== pointer.y) resting = false;
  pointer = { x, y };
}

function onMouseOver(event: Event): void {
  // A browser also says so when a new element comes under a pointer that didn't move.
  onMouseMove(event);
  if (resting) {
    // The dismissal is the new node's now.
    suppressed = hovered(event.target) ?? suppressed;
    return;
  }
  if (active?.trigger === 'focus' && active.element !== undefined) return;
  const next = hovered(event.target);
  if (suppressed !== null && (next === null || !within(suppressed, next))) suppressed = null;
  if (next === null) {
    if (active?.trigger === 'hover') clear();
    return;
  }
  if (next === active?.key || next === suppressed) return;
  if (active?.element !== undefined && within(active.site, next)) {
    // Still on the shown tooltip's node: it stays, and a cell's own text is checked when the delay ends.
    active.key = next;
    if (next !== active.site) schedule(next);
    else cancelPending();
    return;
  }
  clear();
  active = { key: next, site: next, trigger: 'hover' };
  schedule(next);
}

function onMouseOut(event: Event): void {
  if ((event as MouseEvent).relatedTarget !== null) return;
  // The pointer left the window: it is on no node now, so a dismissal ends too.
  suppressed = null;
  resting = false;
  if (active?.trigger === 'hover') clear();
}

function onMouseDown(): void {
  keyboard = false;
  if (active === null) return;
  suppressed = active.element !== undefined ? active.site : active.key;
  clear();
}

function onKeyDown(event: Event): void {
  const key = event as KeyboardEvent;
  keyboard = true;
  if (key.key !== 'Escape' || key.isComposing || active === null) return;
  suppressed = active.element !== undefined ? active.site : active.key;
  clear();
}

/** What to keep of the focused element's tooltip when a newer draw gives the focus back. */
export function focusTooltip(element: Element): FocusTooltip {
  if (active?.trigger === 'focus' && active.element !== undefined) return 'shown';
  return suppressed !== null && suppressed === resolve(element) ? 'dismissed' : undefined;
}

function onFocusIn(event: Event): void {
  const back = focusGivenBack();
  if (back !== null && back.tooltip !== 'shown') {
    if (back.tooltip === 'dismissed') {
      suppressed = resolve(event.target);
      resting = true;
    }
    return;
  }
  if (!keyboard) return;
  suppressed = null;
  resting = false;
  const target = event.target;
  const next = resolve(target);
  if (next === null || !(target instanceof Element)) {
    if (active?.trigger === 'focus') clear();
    return;
  }
  if (next === active?.site && active.element !== undefined) {
    // Keyboard focus takes the open tooltip over: a hover check still pending must not replace it.
    cancelPending();
    active.trigger = 'focus';
    active.key = next;
    describe(target);
  } else {
    show(next, 'focus', target);
  }
}

function onFocusOut(event: Event): void {
  if (active?.trigger !== 'focus') return;
  if (resolve((event as FocusEvent).relatedTarget) !== active.site) clear();
}

function onScroll(): void {
  if (active === null) return;
  if (active.trigger === 'hover') clear();
  else if (active.element !== undefined) {
    if (viewElementIsLive(active.site)) place(active.site, active.element);
    else clear();
  }
}

const listeners: readonly (readonly [string, (event: Event) => void])[] = [
  ['mousemove', onMouseMove], ['mouseover', onMouseOver], ['mouseout', onMouseOut], ['mousedown', onMouseDown],
  ['keydown', onKeyDown], ['focusin', onFocusIn], ['focusout', onFocusOut], ['scroll', onScroll],
];

function guarded(handler: (event: Event) => void): (event: Event) => void {
  return (event) => {
    if (active !== null && !active.site.isConnected) clear();
    handler(event);
  };
}

function acquire(): () => void {
  if (holders === 0) {
    const wrapped = listeners.map(([type, handler]) => [type, guarded(handler)] as const);
    for (const [type, handler] of wrapped) document.addEventListener(type, handler, true);
    release = () => {
      clear();
      for (const [type, handler] of wrapped) document.removeEventListener(type, handler, true);
      suppressed = null;
      resting = false;
      keyboard = true;
    };
  }
  holders += 1;
  return () => {
    holders -= 1;
    if (holders === 0) {
      release?.();
      release = null;
    }
  };
}

/**
 * Make `site` a tooltip site. Register once per element: `text` reads the latest drawing, and
 * `refreshViewTooltip` brings an open tooltip up to date after a draw. The returned disposer retires
 * the site and clears its tooltip at once, shown or pending.
 */
export function registerViewTooltip(
  site: Element, text: () => string, options: ViewTooltipOptions = {},
): () => void {
  const entry: Entry = { text, cell: options.cell === true, node: options.node };
  sites.set(site, entry);
  return () => {
    if (sites.get(site) === entry) sites.delete(site);
    if (active?.site === site || active?.key === site) clear();
    if (suppressed === site) {
      suppressed = null;
      resting = true;
    }
  };
}

/**
 * After a draw at or around `scope`: an open tooltip clears if its site is gone, and one whose site
 * is `scope` or inside it takes the site's current text and description target in place, clearing
 * if that text is now empty.
 */
export function refreshViewTooltip(scope: Element | null): void {
  const shown = active?.element;
  if (active === null || scope === null || shown === undefined) return;
  // A site the draw dropped retires wherever it was.
  if (!active.site.isConnected) {
    clear();
    return;
  }
  if (active.site !== scope && !scope.contains(active.site)) return;
  const text = textOf(active.site);
  if (text === '') {
    clear();
    return;
  }
  // A hover tooltip describes its node, which can change with the text (a cell's authored text or its
  // default); a keyboard one keeps describing the focused element.
  if (active.trigger === 'hover') {
    const node = hoverNode(active.site);
    if (active.described?.element !== node) describe(node);
  }
  const next = truncateText(text, VIEW_TOOLTIP_MAX_LENGTH);
  if (shown.textContent === next) return;
  shown.textContent = next;
  place(active.site, shown);
}

export function useViewTooltip<T extends Element>(
  text: (site: T) => string,
  ref?: (site: T | null) => (() => void) | undefined,
): (site: T | null) => (() => void) | undefined {
  const latest = useRef(text);
  // One callback ref can serve several elements, such as a list's rows.
  const attached = useRef(new Set<T>());
  useLayoutEffect(() => {
    latest.current = text;
    for (const site of attached.current) refreshViewTooltip(site);
  });
  return useCallback((site: T | null) => {
    if (site === null) return;
    const inner = ref?.(site);
    attached.current.add(site);
    const unregister = registerViewTooltip(site, () => latest.current(site));
    return () => {
      attached.current.delete(site);
      unregister();
      inner?.();
    };
  }, [ref]);
}

export function useViewTooltipOn(ref: { readonly current: Element | null }, text: () => string): void {
  const latest = useRef(text);
  useLayoutEffect(() => {
    latest.current = text;
    refreshViewTooltip(ref.current);
  });
  useLayoutEffect(() => {
    const site = ref.current;
    if (site === null) return;
    return registerViewTooltip(site, () => latest.current());
  }, [ref]);
}

export function useViewTooltipLayer(): void {
  useLayoutEffect(() => acquire(), []);
}
