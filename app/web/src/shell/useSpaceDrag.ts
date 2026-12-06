import { type MouseEvent, type PointerEvent, type RefObject, useEffect, useRef, useState } from 'react';

/** How far a press must move before it is a drag, so a click still selects. */
export const SPACE_DRAG_THRESHOLD_PX = 4;

interface Press {
  id: string;
  pointer: number;
  x: number;
  y: number;
  element: HTMLElement;
  moved: boolean;
  cancelled: boolean;
}

/** A drag in progress: the space dragged, and where it would land (null: nowhere, or where it is). */
export interface SpaceDragState {
  id: string;
  target: number | null;
}

export interface SpaceDrag {
  drag: SpaceDragState | null;
  /** The pointer handlers of the row button that drags space `id`. */
  handle: (id: string) => {
    onPointerDown: (event: PointerEvent<HTMLElement>) => void;
    onPointerMove: (event: PointerEvent<HTMLElement>) => void;
    onPointerUp: (event: PointerEvent<HTMLElement>) => void;
    onPointerCancel: (event: PointerEvent<HTMLElement>) => void;
  };
  /** True for the click a drag's release makes, which must not select; the caller then ignores it. */
  swallowClick: (event: MouseEvent<HTMLElement>) => boolean;
}

interface Options {
  /** The host's section: a drop outside it does nothing. */
  section: RefObject<HTMLElement | null>;
  /** The host's list of spaces: its items, in order, are the rows. */
  list: RefObject<HTMLElement | null>;
  /** The IDs of the rows, in rail order. */
  ids: readonly string[];
  enabled: boolean;
  /** Moves `id` to land before the row at `to`, or last when `to` is the row count. */
  onDrop: (id: string, to: number) => void;
}

/**
 * Drags a space row up or down within its host's section with pointer events (HTML5 drag and drop
 * fights the webview's own file drops). A press becomes a drag only once it has moved a few pixels,
 * so a click still selects; the click a drag's release makes is swallowed. Escape, a pointer cancel
 * or the window losing the focus cancel the drag, and a release outside the section does nothing.
 */
export function useSpaceDrag({ section, list, ids, enabled, onDrop }: Options): SpaceDrag {
  const press = useRef<Press | null>(null);
  const swallow = useRef(false);
  const [drag, setDrag] = useState<SpaceDragState | null>(null);
  const latest = useRef({ ids, onDrop });
  latest.current = { ids, onDrop };

  /** Where a release at (x, y) would put the space, or null outside the section or where it is. */
  const targetAt = (id: string, x: number, y: number): number | null => {
    const box = section.current?.getBoundingClientRect();
    const items = list.current?.children;
    if (box === undefined || items === undefined) return null;
    if (x < box.left || x > box.right || y < box.top || y > box.bottom) return null;
    let to = 0;
    for (const item of items) {
      const row = item.firstElementChild ?? item;
      const rect = row.getBoundingClientRect();
      if (y <= rect.top + rect.height / 2) break;
      to += 1;
    }
    const from = latest.current.ids.indexOf(id);
    return from < 0 || to === from || to === from + 1 ? null : to;
  };

  const release = (current: Press): void => {
    if (typeof current.element.releasePointerCapture === 'function') {
      try {
        current.element.releasePointerCapture(current.pointer);
      } catch {
        // The capture is already gone.
      }
    }
  };

  const cancel = (): void => {
    const current = press.current;
    if (current === null || !current.moved || current.cancelled) return;
    current.cancelled = true;
    release(current);
    setDrag(null);
  };
  const cancelRef = useRef(cancel);
  cancelRef.current = cancel;

  const dragging = drag !== null;
  useEffect(() => {
    if (!dragging) return;
    function onKeyDown(event: KeyboardEvent): void {
      if (event.key !== 'Escape') return;
      // The Escape is the drag's: nothing under it closes or acts on it.
      event.preventDefault();
      event.stopPropagation();
      cancelRef.current();
    }
    function onBlur(): void {
      cancelRef.current();
    }
    window.addEventListener('keydown', onKeyDown, true);
    window.addEventListener('blur', onBlur);
    return () => {
      window.removeEventListener('keydown', onKeyDown, true);
      window.removeEventListener('blur', onBlur);
    };
  }, [dragging]);

  useEffect(() => {
    if (!enabled) cancelRef.current();
  }, [enabled]);

  const handle: SpaceDrag['handle'] = (id) => ({
    onPointerDown: (event) => {
      if (!enabled || event.button !== 0) return;
      swallow.current = false;
      press.current = {
        id,
        pointer: event.pointerId,
        x: event.clientX,
        y: event.clientY,
        element: event.currentTarget,
        moved: false,
        cancelled: false,
      };
    },
    onPointerMove: (event) => {
      const current = press.current;
      if (current === null || current.pointer !== event.pointerId || current.cancelled) return;
      if (!current.moved) {
        const far =
          Math.abs(event.clientX - current.x) >= SPACE_DRAG_THRESHOLD_PX ||
          Math.abs(event.clientY - current.y) >= SPACE_DRAG_THRESHOLD_PX;
        if (!far) return;
        current.moved = true;
        swallow.current = true;
        if (typeof current.element.setPointerCapture === 'function') {
          try {
            current.element.setPointerCapture(current.pointer);
          } catch {
            // No capture: moves over the row still drive the drag.
          }
        }
      }
      const target = targetAt(current.id, event.clientX, event.clientY);
      setDrag((shown) => (shown?.id === current.id && shown.target === target ? shown : { id: current.id, target }));
    },
    onPointerUp: (event) => {
      const current = press.current;
      if (current === null || current.pointer !== event.pointerId) return;
      press.current = null;
      if (!current.moved) return;
      release(current);
      // The click this release makes comes in the same task; a later one is a new click.
      setTimeout(() => {
        if (press.current === null) swallow.current = false;
      }, 0);
      if (current.cancelled) return;
      setDrag(null);
      const to = targetAt(current.id, event.clientX, event.clientY);
      if (to !== null) latest.current.onDrop(current.id, to);
    },
    onPointerCancel: (event) => {
      const current = press.current;
      if (current === null || current.pointer !== event.pointerId) return;
      cancel();
      press.current = null;
      swallow.current = false;
    },
  });

  const swallowClick = (event: MouseEvent<HTMLElement>): boolean => {
    if (!swallow.current) return false;
    swallow.current = false;
    event.preventDefault();
    return true;
  };

  return { drag, handle, swallowClick };
}
