import { type KeyboardEvent, type RefObject, type SyntheticEvent, createContext, useEffect, useLayoutEffect, useRef } from 'react';

/** What a popup needs of the one who shows it. */
export interface PopupOwner {
  open: boolean;
  /** Asks to close. The owner may leave it open, as while a pick is under way. */
  close: () => void;
  /** What opened the popup, and where the focus goes when nothing better had it. */
  button: RefObject<HTMLElement | null>;
  /** `item`: the focus starts on the choice that holds, or the first. `list`: on the popup, with none chosen. */
  start: 'item' | 'list';
}

export const LeaveContext = createContext<() => void>(() => {});

const stop = (event: SyntheticEvent): void => event.stopPropagation();
/**
 * For the positioner. React hands on what happens in a popup to where its button is, though it isn't
 * in there on screen: a press on a choice would start the drag of a tile's bar, or open a row.
 */
export const OWN_PRESSES = { onPointerDown: stop, onMouseDown: stop, onClick: stop, onDoubleClick: stop, onContextMenu: stop };

const isElement = (at: Element | null): at is HTMLElement => at instanceof HTMLElement && at !== document.body;

/**
 * Where the focus is while a popup is open. The library takes it a frame late and gives it back later
 * still, and a key pressed meanwhile would reach the terminal behind. So the popup takes it here, in
 * the very commit that shows it, and gives it back in the one that closes it, unless it has gone
 * elsewhere by then. `leave` gives it back at once, for what must find it there.
 */
export function usePopupFocus(popup: RefObject<HTMLElement | null>, { open, close, button, start }: PopupOwner) {
  const before = useRef<HTMLElement | null>(null);
  const closing = useRef(close);
  closing.current = close;
  const first = useRef(start);
  first.current = start;

  function leave(to: HTMLElement | null = before.current, from: HTMLElement | null = popup.current): void {
    if (from?.contains(document.activeElement) !== true) return;
    const back = to?.isConnected === true ? to : button.current;
    back?.focus({ preventScroll: true });
    // One that takes no focus now, as a disabled button, must not leave it in what goes away.
    if (from.contains(document.activeElement)) (document.activeElement as HTMLElement).blur();
  }
  const leaving = useRef(leave);
  leaving.current = leave;

  const from = useRef<HTMLElement | null>(null);
  useLayoutEffect(() => {
    if (open) {
      const active = document.activeElement;
      before.current = isElement(active) ? active : button.current;
      from.current = popup.current;
      popup.current?.focus({ preventScroll: true });
    } else if (from.current !== null) {
      // Not in this effect's cleanup: React puts the focus back to where it was after those.
      leaving.current(undefined, from.current);
      from.current = null;
    }
  }, [open]);
  // Gone while it was open.
  useLayoutEffect(() => () => {
    if (from.current !== null) leaving.current(undefined, from.current);
  }, []);
  // The library notes which choice has the focus only once its own effects have run. Until then the
  // popup has it, and knows the keys as well.
  useEffect(() => {
    const element = popup.current;
    if (!open || element === null || document.activeElement !== element) return;
    const item = element.querySelector<HTMLElement>(
      ':is([aria-checked="true"], [aria-selected="true"]):not([aria-disabled="true"])')
      ?? element.querySelector<HTMLElement>(':is([role^="menuitem"], [role="option"]):not([aria-disabled="true"])');
    if (first.current === 'item') item?.focus({ preventScroll: true });
    item?.scrollIntoView?.({ block: 'nearest' });
  }, [open]);

  // A press on a web page of its own view reaches no element here: the window only loses the focus.
  useEffect(() => {
    if (!open) return;
    const blurred = () => closing.current();
    window.addEventListener('blur', blurred);
    return () => window.removeEventListener('blur', blurred);
  }, [open]);

  /** The popup's own keys, before the library and what is around the popup see them. */
  function onKeyDown(event: KeyboardEvent & { preventBaseUIHandler?: () => void }): void {
    if (event.key === 'Escape') {
      event.preventDefault();
      event.stopPropagation();
      close();
    } else if (event.key === 'Tab') {
      // On from the button, as if the popup had never been there.
      event.stopPropagation();
      event.preventBaseUIHandler?.();
      leave(button.current);
      close();
    } else if ((event.metaKey || event.ctrlKey) && event.key !== 'Meta' && event.key !== 'Control') {
      // A shortcut of the app acts as if the popup was closed first, so what it opens gives the focus
      // back to where it really was.
      event.preventBaseUIHandler?.();
      leave();
      close();
    } else if (event.key.length === 1 || /^(Arrow|Home|End|Page|Enter)/.test(event.key)) {
      event.stopPropagation();
    }
  }

  /** A held key, as the one that opened the popup, chooses nothing. The choice must not see it. */
  function onKeyDownCapture(event: KeyboardEvent): void {
    if (!event.repeat || (event.key !== 'Enter' && event.key !== ' ')) return;
    event.preventDefault();
    event.stopPropagation();
  }

  return { leave: () => leave(), keys: { onKeyDown, onKeyDownCapture } };
}
