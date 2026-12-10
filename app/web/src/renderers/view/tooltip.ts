import { useCallback, useLayoutEffect, useRef } from 'react';
import { truncateText } from './binder';
import { viewElementIsLive } from './viewEvents';

export const VIEW_TOOLTIP_DELAY_MS = 500;
export const VIEW_TOOLTIP_MAX_LENGTH = 1000;
export const VIEW_TOOLTIP_ID = 'combine-view-tooltip';

const GAP = 4;
const MARGIN = 4;

const sites = new WeakMap<Element, () => string>();

interface Active {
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
  return sites.get(site)?.() ?? '';
}

function resolve(target: EventTarget | null): Element | null {
  let element: Element | null = target instanceof Element ? target
    : target instanceof Node ? target.parentElement : null;
  for (; element !== null; element = element.parentElement) {
    if (sites.has(element) && textOf(element) !== '') return element;
  }
  return null;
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

function clear(): void {
  if (active === null) return;
  if (active.timer !== undefined) clearTimeout(active.timer);
  restore();
  active.element?.remove();
  active = null;
}

function place(site: Element, element: HTMLElement): void {
  const root = site.ownerDocument.documentElement;
  const box = site.getBoundingClientRect();
  const size = element.getBoundingClientRect();
  const { left, top } = placeViewTooltip(
    box, { width: size.width, height: size.height }, { width: root.clientWidth, height: root.clientHeight },
  );
  element.style.left = `${left}px`;
  element.style.top = `${top}px`;
}

function show(site: Element, trigger: 'hover' | 'focus', described: Element): void {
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
  active = { site, trigger, element };
  place(site, element);
  describe(described);
}

function onMouseOver(event: Event): void {
  if (active?.trigger === 'focus' && active.element !== undefined) return;
  const next = resolve(event.target);
  if (next !== suppressed) suppressed = null;
  if (next === null) {
    if (active?.trigger === 'hover') clear();
    return;
  }
  if (next === suppressed || next === active?.site) return;
  clear();
  active = { site: next, trigger: 'hover' };
  active.timer = setTimeout(() => { show(next, 'hover', next); }, VIEW_TOOLTIP_DELAY_MS);
}

function onMouseOut(event: Event): void {
  if ((event as MouseEvent).relatedTarget === null && active?.trigger === 'hover') {
    clear();
    suppressed = null;
  }
}

function onMouseDown(): void {
  keyboard = false;
  if (active === null) return;
  suppressed = active.site;
  clear();
}

function onKeyDown(event: Event): void {
  const key = event as KeyboardEvent;
  keyboard = true;
  if (key.key !== 'Escape' || key.isComposing || active === null) return;
  suppressed = active.site;
  clear();
}

function onFocusIn(event: Event): void {
  if (!keyboard) return;
  suppressed = null;
  const target = event.target;
  const next = resolve(target);
  if (next === null || !(target instanceof Element)) {
    if (active?.trigger === 'focus') clear();
    return;
  }
  if (next === active?.site && active.element !== undefined) {
    active.trigger = 'focus';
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
  ['mouseover', onMouseOver], ['mouseout', onMouseOut], ['mousedown', onMouseDown],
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

export function registerViewTooltip(site: Element, text: () => string): () => void {
  sites.set(site, text);
  return () => {
    if (sites.get(site) === text) sites.delete(site);
    if (active?.site === site) clear();
  };
}

export function useViewTooltip<T extends Element>(
  text: (site: T) => string,
  ref?: (site: T | null) => (() => void) | undefined,
): (site: T | null) => (() => void) | undefined {
  const latest = useRef(text);
  useLayoutEffect(() => { latest.current = text; });
  return useCallback((site: T | null) => {
    if (site === null) return;
    const inner = ref?.(site);
    const unregister = registerViewTooltip(site, () => latest.current(site));
    return () => {
      unregister();
      inner?.();
    };
  }, [ref]);
}

export function useViewTooltipOn(ref: { readonly current: Element | null }, text: () => string): void {
  const latest = useRef(text);
  useLayoutEffect(() => { latest.current = text; });
  useLayoutEffect(() => {
    const site = ref.current;
    if (site === null) return;
    return registerViewTooltip(site, () => latest.current());
  }, [ref]);
}

export function useViewTooltipLayer(): void {
  useLayoutEffect(() => acquire(), []);
}
