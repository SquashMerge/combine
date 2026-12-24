import { createContext, useCallback, useContext, useLayoutEffect, useMemo, useRef } from 'react';
import type { BoundOn } from './binder';
import { normalizeViewKey } from './viewInteraction';
import type { SelectionValue, ViewGesture, ViewInteraction, ViewRowGesture } from './viewInteraction';
import type { ViewVisibility, VisibilitySite } from './viewVisibility';

export const ViewInteractionContext = createContext<ViewInteraction | undefined>(undefined);
export const ViewVisibilityContext = createContext<ViewVisibility | undefined>(undefined);
export const ViewBindingContext = createContext<unknown>(undefined);

export type ViewEvent = MouseEvent | KeyboardEvent;
export type ViewKeyIntent = 'activate' | 'clear' | 'authored';

const boundaries = new WeakSet<Element>();
const links = new WeakSet<Element>();
const events = ['click', 'dblclick', 'contextmenu', 'keydown'] as const;
type RestoreRow = (value: SelectionValue, current: () => boolean, fallback: () => void) => boolean;
interface CollectionSite {
  key: string;
  restore: RestoreRow;
  focusControl?(): boolean;
}
const collections = new WeakMap<HTMLElement, CollectionSite>();

export function registerViewRows(element: HTMLElement, site: CollectionSite): () => void {
  collections.set(element, site);
  return () => { collections.delete(element); };
}

export function viewRowSite(row: HTMLElement): string | undefined {
  const collection = row.closest<HTMLElement>('[data-view-rows]');
  return collection === null ? undefined : collections.get(collection)?.key;
}

export function findViewRows(draw: HTMLElement, key: string): HTMLElement | null {
  for (const element of draw.querySelectorAll<HTMLElement>('[data-view-rows]')) {
    if (collections.get(element)?.key === key && viewElementIsLive(element)) return element;
  }
  return null;
}

export function restoreViewRow(collection: HTMLElement, value: SelectionValue, current: () => boolean, fallback: () => void): boolean {
  return viewElementIsLive(collection) && collections.get(collection)?.restore(value, current, fallback) === true;
}

export function focusViewRowsControl(collection: HTMLElement): boolean {
  return viewElementIsLive(collection) && collections.get(collection)?.focusControl?.() === true;
}

/** What the tooltip of the focused element was doing: shown for the focus, or dismissed. */
export type FocusTooltip = 'shown' | 'dismissed' | undefined;

let givenBack: { tooltip: FocusTooltip } | null = null;

/** Focuses, without scrolling, what had the focus before a newer draw: no act of the user's. */
export function giveBackFocus(element: HTMLElement, tooltip?: FocusTooltip): void {
  givenBack = { tooltip };
  try {
    element.focus({ preventScroll: true });
  } finally {
    givenBack = null;
  }
}

/** Set while a `focusin` is one of `giveBackFocus`, which a listener must not take for the user's. */
export const focusGivenBack = (): { tooltip: FocusTooltip } | null => givenBack;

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

export function isTrustedViewInput(event: ViewEvent): boolean {
  return event.isTrusted;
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

/** Only a top-level row's own, unambiguous setter can describe the row for detail admission. */
export function offersRowDetail(interaction: ViewInteraction | undefined, on: BoundOn | undefined, at: string): boolean {
  if (interaction?.detailRows !== true || interaction.selection === undefined || !/^\/(?:0|[1-9]\d*)$/.test(at)) return false;
  const setters = on?.click?.filter((action) => action.type === 'select') ?? [];
  return setters.length === 1 && setters[0]!.value === `${at}${interaction.selection.pointer}`;
}

/** Resolve actions from the current bound site, after native event ownership has been checked. */
export function dispatchViewEvent(
  interaction: ViewInteraction | undefined, on: BoundOn | undefined, event: ViewEvent,
  intent: ViewKeyIntent = 'authored', row?: Omit<ViewRowGesture, 'via'>,
): boolean {
  if (interaction?.enabled() !== true) return false;
  // Collection Enter uses the original keydown even when it runs the item's click actions.
  const trustedInput = isTrustedViewInput(event);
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
  if (actions !== undefined) {
    const via = row !== undefined && offersRowDetail(interaction, on, row.at) && document.activeElement === row.element
      ? (trigger.kind === 'click' ? 'click' : intent === 'activate' ? 'enter' : undefined) : undefined;
    interaction.send({ kind: 'actions', trigger, actions,
      ...(trustedInput ? { trustedInput: true } : {}),
      ...(row !== undefined && via !== undefined ? { row: { ...row, via } } : {}) });
  }
  return true;
}

export function viewKeyTabIndex(on: BoundOn | undefined, interaction: ViewInteraction | undefined) {
  return interaction !== undefined && on?.key !== undefined && Object.keys(on.key).length > 0 ? 0 : undefined;
}

/** Renderer-only seam: a committed target can use the same sampling rules without authored actions. */
export function useVisibilitySite() {
  const visibility = useContext(ViewVisibilityContext);
  const site = useMemo(() => visibility?.site(), [visibility]);
  useLayoutEffect(() => () => site?.dispose(), [site]);
  return site;
}

export function updateViewVisibility(
  site: VisibilitySite | undefined, target: Element | null, on: BoundOn | undefined,
  interaction: ViewInteraction | undefined, binding: unknown,
) {
  const visibility = interaction?.visibility;
  site?.update(target, visibility === undefined ? undefined : on, (kind) => {
    const actions = on?.[kind]?.do;
    if (actions !== undefined && visibility?.enabled() === true) visibility.send({ kind }, actions);
  }, binding);
}

export function useViewVisibility(
  target: () => Element | null, on: BoundOn | undefined, interaction: ViewInteraction | undefined,
) {
  const site = useVisibilitySite();
  const binding = useContext(ViewBindingContext);
  useLayoutEffect(() => { updateViewVisibility(site, target(), on, interaction, binding); });
}

export function useViewActions<T extends HTMLElement>(
  on: BoundOn | undefined, interaction: ViewInteraction | undefined, blocked = false,
) {
  const mode = blocked ? 'block' : on === undefined || interaction === undefined ? 'none' : 'listen';
  const events = useViewEvents<T>((event) => { dispatchViewEvent(interaction, on, event); }, mode);
  const target = useRef<T | null>(null);
  useViewVisibility(() => blocked ? null : target.current, on, interaction);
  return {
    ref: useCallback((element: T | null) => {
      target.current = element;
      const retire = events(element);
      return () => {
        target.current = null;
        retire?.();
      };
    }, [events]),
    tabIndex: blocked ? undefined : viewKeyTabIndex(on, interaction),
  };
}
