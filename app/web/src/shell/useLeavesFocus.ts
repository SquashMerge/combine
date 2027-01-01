import { useLayoutEffect } from 'react';

/** Gives the keyboard to what `next` finds when `element` goes away with it, rather than to nobody. */
export function useLeavesFocus(element: { readonly current: HTMLElement | null }, next: (from: HTMLElement) => HTMLElement | null | undefined): void {
  useLayoutEffect(() => {
    const from = element.current;
    return () => { if (from !== null && document.activeElement === from) next(from)?.focus(); };
  }, []);
}
