import { createContext, useCallback, useLayoutEffect, useRef } from 'react';
import type { BoundOn } from './binder';
import { normalizeViewKey } from './viewInteraction';
import type { ViewGesture, ViewInteraction } from './viewInteraction';

export const ViewInteractionContext = createContext<ViewInteraction | undefined>(undefined);

export type ViewEvent = MouseEvent | KeyboardEvent;
export type ViewKeyIntent = 'activate' | 'clear' | 'authored';

const boundaries = new WeakSet<Element>();
const links = new WeakSet<Element>();
const events = ['click', 'dblclick', 'contextmenu', 'keydown'] as const;

export function registerViewBoundary(element: Element): () => void {
  boundaries.add(element);
  return () => { boundaries.delete(element); };
}

export function registerViewLink(element: Element): void {
  links.add(element);
}

export function useViewBoundary<T extends HTMLElement>() {
  const ref = useRef<T>(null);
  useLayoutEffect(() => {
    if (ref.current !== null) return registerViewBoundary(ref.current);
  }, []);
  return ref;
}

function firstSummary(details: Element): Element | undefined {
  return [...details.children].find((element) => element.localName === 'summary');
}

export function viewElementIsLive(element: Element): boolean {
  if (!element.isConnected) return false;
  for (let child: Element | null = element; child !== null; child = child.parentElement) {
    if (child.hasAttribute('hidden') || child.hasAttribute('inert')) return false;
    const parent: Element | null = child.parentElement;
    if (parent?.localName === 'details' && !parent.hasAttribute('open') && child !== firstSummary(parent)) {
      return false;
    }
    if (getComputedStyle(child).display === 'none') return false;
  }
  const visibility = getComputedStyle(element).visibility;
  return visibility !== 'hidden' && visibility !== 'collapse';
}

/** Check the path up to this site, without consuming events that belong to native UI or K3. */
export function ownsViewEvent(site: HTMLElement, event: ViewEvent): boolean {
  const target = event.target;
  if (event.defaultPrevented || !(target instanceof Node) || !site.contains(target)) return false;
  const element = target instanceof Element ? target : target.parentElement;
  if (element === null) return false;
  for (let child: Element | null = element; child !== null; child = child.parentElement) {
    if (boundaries.has(child) || child.matches('a, button, input, textarea, select, [contenteditable="true"]')) {
      return false;
    }
    if (child === site) return viewElementIsLive(element);
    if (links.has(child)) return false;
    if (child.localName === 'summary') {
      return event.type !== 'keydown' && child.parentElement === site && firstSummary(site) === child
        && viewElementIsLive(element);
    }
  }
  return false;
}

export function listenToViewEvents(site: HTMLElement, receive: (event: ViewEvent) => void): () => void {
  const listener = (event: ViewEvent) => { if (ownsViewEvent(site, event)) receive(event); };
  for (const type of events) site.addEventListener(type, listener);
  return () => { for (const type of events) site.removeEventListener(type, listener); };
}

export function useViewEvents<T extends HTMLElement>(
  receive: (event: ViewEvent) => void, mode: 'listen' | 'block' | 'none' = 'listen',
) {
  const latest = useRef(receive);
  useLayoutEffect(() => { latest.current = receive; }, [receive]);
  return useCallback((site: T | null) => {
    if (site === null) return;
    if (mode === 'block') return registerViewBoundary(site);
    if (mode === 'listen') return listenToViewEvents(site, (event) => latest.current(event));
  }, [mode]);
}

export function plainViewKey(event: KeyboardEvent): boolean {
  return !event.ctrlKey && !event.altKey && !event.shiftKey && !event.metaKey && !event.isComposing;
}

export function viewPointerTrigger(event: MouseEvent): ViewGesture | null {
  if (event.type === 'contextmenu') return { kind: 'context_menu' };
  if (event.button !== 0) return null;
  if (event.type === 'click') return { kind: 'click' };
  if (event.type === 'dblclick') return { kind: 'double_click' };
  return null;
}

export function claimViewEvent(event: ViewEvent, preserveDefault = false): void {
  if (!preserveDefault) event.preventDefault();
  event.stopPropagation();
}

/** Resolve actions from the current bound site, after native event ownership has been checked. */
export function dispatchViewEvent(
  interaction: ViewInteraction | undefined, on: BoundOn | undefined, event: ViewEvent,
  intent: ViewKeyIntent = 'authored',
): boolean {
  if (interaction?.enabled() !== true) return false;
  let trigger: ViewGesture | null;
  if (event instanceof KeyboardEvent) {
    const key = normalizeViewKey(event);
    if (key === null) return false;
    if (intent === 'clear') {
      if (key !== 'Escape' || interaction.selection?.canClear() !== true) return false;
      claimViewEvent(event);
      interaction.send({ kind: 'clear_selection', trigger: { kind: 'key', key } });
      return true;
    }
    if (intent === 'activate' && key !== 'Enter') return false;
    trigger = { kind: 'key', key };
  } else {
    trigger = viewPointerTrigger(event);
    if (trigger === null) return false;
  }
  const actions = trigger.kind !== 'key' ? on?.[trigger.kind]
    : intent === 'activate' ? on?.click
    : on?.key !== undefined && Object.hasOwn(on.key, trigger.key) ? on.key[trigger.key] : undefined;
  if (actions === undefined && intent !== 'activate') return false;
  const summaryClick = event.type === 'click' && event.target instanceof Element
    && event.target.closest('summary') !== null;
  claimViewEvent(event, summaryClick);
  if (actions !== undefined) interaction.send({ kind: 'actions', trigger, actions });
  return true;
}

export function viewKeyTabIndex(on: BoundOn | undefined, interaction: ViewInteraction | undefined) {
  return interaction !== undefined && on?.key !== undefined && Object.keys(on.key).length > 0 ? 0 : undefined;
}

export function useViewActions<T extends HTMLElement>(
  on: BoundOn | undefined, interaction: ViewInteraction | undefined, blocked = false,
) {
  const mode = blocked ? 'block' : on === undefined || interaction === undefined ? 'none' : 'listen';
  return {
    ref: useViewEvents<T>((event) => { dispatchViewEvent(interaction, on, event); }, mode),
    tabIndex: blocked ? undefined : viewKeyTabIndex(on, interaction),
  };
}
