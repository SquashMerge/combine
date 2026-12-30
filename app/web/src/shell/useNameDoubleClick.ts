import { type MouseEvent, useCallback, useEffect, useRef } from 'react';
import type { RailEntry } from './RailMenu';

/** Does what the row's Rename… does, where it is offered and not dimmed. On the button around the name. */
export type NameDoubleClick = (event: MouseEvent<HTMLElement>, entries: () => readonly RailEntry[]) => void;

const NAME = '.space-name, .terminal-entry > .name';
/** How far apart the presses of a double click may be. */
const NEAR_PX = 5;

type Pointed = globalThis.MouseEvent;
const plain = (event: Pointed): boolean => !event.altKey && !event.ctrlKey && !event.metaKey && !event.shiftKey;
const topOf = (name: Element): number | null => (name.isConnected ? name.getBoundingClientRect().top : null);

/** Whether `target` is in the rail's list, and no button of its own but a row's. */
function onRow(target: EventTarget | null): boolean {
  if (!(target instanceof Element) || target.closest('nav[aria-label="Spaces"]') === null || target.closest('.tracker-tile') !== null) return false;
  const control = target.closest('button, a, input, [tabindex]');
  return control === null || control.matches('.space-button, .terminal-entry');
}

interface Press {
  name: Element | null;
  x: number;
  y: number;
  top: number | null;
  /** Where the name is once its click is done, null when it is gone, undefined until then. */
  put?: number | null;
}

/**
 * A double click on a name in the rail. The browser counts clicks by place and time alone: after the
 * first one the list may have moved, or a menu may have closed over it, and the second one meets another
 * row. So both presses have to be on the same name. With one exception: the first click selects its space,
 * which can fold the terminals of the one before and so move the list. The second press then still
 * belongs to the first name, and the row it meets isn't clicked.
 */
export function useNameDoubleClick(): NameDoubleClick {
  // The last two presses, wherever in the window they were made.
  const pressed = useRef<{ before: Press | null; last: Press | null }>({ before: null, last: null });
  useEffect(() => {
    /** The name that the press under way belongs to, though it is on something else. */
    let claimed: Element | null = null;
    const onMouseDown = (event: Pointed): void => {
      const before = event.detail === 2 ? pressed.current.last : null;
      const usable = event.button === 0 && plain(event);
      const on = usable && event.target instanceof Element ? event.target.closest(NAME) : null;
      claimed = null;
      if (before?.name != null && usable && on !== before.name && before.put !== undefined && before.put !== before.top
          // Moved by its own click, and by nothing since. When it is gone, the press does nothing.
          && (!before.name.isConnected || topOf(before.name) === before.put)
          && Math.abs(event.clientX - before.x) <= NEAR_PX && Math.abs(event.clientY - before.y) <= NEAR_PX && onRow(event.target)) {
        claimed = before.name;
        event.preventDefault();
        event.stopPropagation();
      }
      const name = claimed ?? on;
      pressed.current = { before, last: { name, x: event.clientX, y: event.clientY, top: name === null ? null : topOf(name) } };
    };
    const onClick = (event: Pointed): void => {
      if (claimed !== null) {
        event.preventDefault();
        event.stopPropagation();
        return;
      }
      const { last } = pressed.current;
      // The list is drawn anew before the next task.
      if (event.detail === 1 && last?.name != null) setTimeout(() => { last.put = topOf(last.name!); });
    };
    const onDoubleClick = (event: Pointed): void => {
      const name = claimed;
      if (name === null) return;
      claimed = null;
      event.preventDefault();
      event.stopPropagation();
      // To the button of the name as it is now. One that is gone gets nothing.
      if (name.isConnected) name.dispatchEvent(new globalThis.MouseEvent('dblclick', { bubbles: true, detail: 2 }));
    };
    document.addEventListener('mousedown', onMouseDown, true);
    document.addEventListener('click', onClick, true);
    document.addEventListener('dblclick', onDoubleClick, true);
    return () => {
      document.removeEventListener('mousedown', onMouseDown, true);
      document.removeEventListener('click', onClick, true);
      document.removeEventListener('dblclick', onDoubleClick, true);
    };
  }, []);
  return useCallback((event, entries) => {
    const { before, last } = pressed.current;
    if (last?.name == null || before?.name !== last.name || !event.currentTarget.contains(last.name) || !plain(event.nativeEvent)) return;
    const rename = entries().find(({ id }) => id === 'rename');
    if (rename !== undefined && rename.reason == null) rename.onPick(event);
  }, []);
}
