import { type MouseEvent, type PointerEvent, type RefObject, useEffect, useRef, useState } from 'react';

/** How far a press must move before it is a drag, so a click still selects. */
export const SPACE_DRAG_THRESHOLD_PX = 4;

/** One press on a row button, from its pointer down until its pointer goes up or is cancelled. */
interface Gesture {
  id: string;
  pointer: number;
  x: number;
  y: number;
  element: HTMLElement;
  /** It has moved past the threshold: it is a drag. */
  moved: boolean;
  /** The drag was cancelled; the gesture lasts until its pointer goes up, so its click is still the drag's. */
  cancelled: boolean;
  captured: boolean;
  detach: () => void;
}

/** A drag in progress: the space dragged, and where it would land (null: nowhere, or where it is). */
export interface SpaceDragState {
  id: string;
  target: number | null;
}

export interface SpaceDrag {
  drag: SpaceDragState | null;
  /** The pointer handler of the row button that drags space `id`. */
  handle: (id: string) => { onPointerDown: (event: PointerEvent<HTMLElement>) => void };
  /**
   * True for the pointer click a drag's release makes, which must not select; the caller then
   * ignores it. A click with no pointer behind it (a key on the focused button) is never swallowed.
   */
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
  /** Whether the press under way is not for the row it is on, and so drags nothing. */
  isElsewhere?: () => boolean;
  /** Moves `id` to land before the row at `to`, or last when `to` is the row count. */
  onDrop: (id: string, to: number) => void;
}

/**
 * Drags a space row up or down within its host's section with pointer events (HTML5 drag and drop
 * fights the webview's own file drops). A press becomes a drag only once it has moved a few pixels,
 * so a click still selects; the click a drag's release makes is swallowed. The gesture is followed
 * on the window from its pointer down, so a release or cancel anywhere ends it, and a move with no
 * button held ends a press whose release was never seen. Escape, a pointer cancel or the window
 * losing the focus cancel the drag, and a release outside the section does nothing.
 */
export function useSpaceDrag({ section, list, ids, enabled, isElsewhere, onDrop }: Options): SpaceDrag {
  const gesture = useRef<Gesture | null>(null);
  // Set while a drag's own release click may still come; cleared by the next press, or just after
  // the gesture ends.
  const swallow = useRef(false);
  const [drag, setDrag] = useState<SpaceDragState | null>(null);
  const latest = useRef({ ids, isElsewhere, onDrop });
  latest.current = { ids, isElsewhere, onDrop };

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

  const releaseCapture = (current: Gesture): void => {
    if (!current.captured) return;
    current.captured = false;
    if (typeof current.element.releasePointerCapture !== 'function') return;
    try {
      current.element.releasePointerCapture(current.pointer);
    } catch {
      // The capture is already gone.
    }
  };

  /** Ends the gesture: no more listening, no drag shown, and its swallowed click cleared soon after. */
  const finish = (current: Gesture): void => {
    if (gesture.current !== current) return;
    gesture.current = null;
    current.detach();
    releaseCapture(current);
    setDrag(null);
    if (!current.moved) return;
    // The click this release makes comes in the same task; a later click is a new one.
    setTimeout(() => {
      if (gesture.current === null) swallow.current = false;
    }, 0);
  };

  /** Cancels a drag but keeps the gesture until its pointer goes up, so its click is still swallowed. */
  const cancel = (current: Gesture): void => {
    if (!current.moved) {
      finish(current);
      return;
    }
    if (current.cancelled) return;
    current.cancelled = true;
    releaseCapture(current);
    setDrag(null);
  };

  const finishRef = useRef(finish);
  finishRef.current = finish;
  useEffect(() => {
    if (!enabled && gesture.current !== null) finishRef.current(gesture.current);
  }, [enabled]);
  useEffect(
    () => () => {
      if (gesture.current !== null) finishRef.current(gesture.current);
    },
    [],
  );

  const start = (id: string, event: PointerEvent<HTMLElement>): void => {
    if (gesture.current !== null) finish(gesture.current);
    swallow.current = false;
    const current: Gesture = {
      id,
      pointer: event.pointerId,
      x: event.clientX,
      y: event.clientY,
      element: event.currentTarget,
      moved: false,
      cancelled: false,
      captured: false,
      detach: () => undefined,
    };
    const onMove = (move: globalThis.PointerEvent): void => {
      if (move.pointerId !== current.pointer) return;
      // No button is held: the release happened where it wasn't seen.
      if (move.buttons === 0) {
        finish(current);
        return;
      }
      if (current.cancelled) return;
      if (!current.moved) {
        const far =
          Math.abs(move.clientX - current.x) >= SPACE_DRAG_THRESHOLD_PX ||
          Math.abs(move.clientY - current.y) >= SPACE_DRAG_THRESHOLD_PX;
        if (!far) return;
        if (latest.current.isElsewhere?.() === true) {
          finish(current);
          return;
        }
        current.moved = true;
        swallow.current = true;
        if (typeof current.element.setPointerCapture === 'function') {
          try {
            current.element.setPointerCapture(current.pointer);
            current.captured = true;
          } catch {
            // No capture: the window still sees the gesture.
          }
        }
      }
      const target = targetAt(current.id, move.clientX, move.clientY);
      setDrag((shown) => (shown?.id === current.id && shown.target === target ? shown : { id: current.id, target }));
    };
    const onUp = (up: globalThis.PointerEvent): void => {
      if (up.pointerId !== current.pointer) return;
      const to = current.moved && !current.cancelled ? targetAt(current.id, up.clientX, up.clientY) : null;
      finish(current);
      if (to !== null) latest.current.onDrop(current.id, to);
    };
    const onCancel = (cancelled: globalThis.PointerEvent): void => {
      if (cancelled.pointerId === current.pointer) finish(current);
    };
    const onKeyDown = (key: KeyboardEvent): void => {
      if (key.key !== 'Escape' || !current.moved || current.cancelled) return;
      // The Escape is the drag's: nothing under it closes or acts on it.
      key.preventDefault();
      key.stopPropagation();
      cancel(current);
    };
    const onBlur = (): void => cancel(current);
    window.addEventListener('pointermove', onMove, true);
    window.addEventListener('pointerup', onUp, true);
    window.addEventListener('pointercancel', onCancel, true);
    window.addEventListener('keydown', onKeyDown, true);
    window.addEventListener('blur', onBlur);
    current.detach = () => {
      window.removeEventListener('pointermove', onMove, true);
      window.removeEventListener('pointerup', onUp, true);
      window.removeEventListener('pointercancel', onCancel, true);
      window.removeEventListener('keydown', onKeyDown, true);
      window.removeEventListener('blur', onBlur);
    };
    gesture.current = current;
  };

  const handle: SpaceDrag['handle'] = (id) => ({
    onPointerDown: (event) => {
      if (!enabled || event.button !== 0) return;
      start(id, event);
    },
  });

  const swallowClick = (event: MouseEvent<HTMLElement>): boolean => {
    if (!swallow.current || event.detail === 0) return false;
    swallow.current = false;
    event.preventDefault();
    return true;
  };

  return { drag, handle, swallowClick };
}
