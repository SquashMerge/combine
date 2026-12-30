import { useLayoutEffect } from 'react';
import type { RefObject } from 'react';

/** How many open questions hide an element, so that the last one to close shows it again. */
const hidden = new WeakMap<Element, number>();

/**
 * While `ref`'s element is shown, everything else in the page is hidden from assistive technology.
 * `aria-modal` says the same, but not every screen reader goes by it. Only what is there as it opens is
 * hidden, so an alert that comes later is still heard. Focus, keys and the pointer aren't touched.
 */
export function useHideRest(ref: RefObject<HTMLElement | null>): void {
  useLayoutEffect(() => {
    const own: Element[] = [];
    for (let at: HTMLElement | null = ref.current; at !== null && at !== document.body; at = at.parentElement) {
      for (const beside of at.parentElement?.children ?? []) {
        if (beside === at || beside.matches('script, style, link')) continue;
        const holds = hidden.get(beside) ?? 0;
        if (holds === 0 && beside.hasAttribute('aria-hidden')) continue;
        beside.setAttribute('aria-hidden', 'true');
        hidden.set(beside, holds + 1);
        own.push(beside);
      }
    }
    return () => {
      for (const beside of own) {
        const holds = (hidden.get(beside) ?? 1) - 1;
        hidden.set(beside, holds);
        if (holds === 0) beside.removeAttribute('aria-hidden');
      }
    };
  }, [ref]);
}
