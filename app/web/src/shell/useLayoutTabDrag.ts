import { type MouseEvent, type PointerEvent, type RefObject, useEffect, useRef, useState } from 'react';
import { type Rect, slotPreview, tabSlotAt } from '../model/tileDrop';
import { SPACE_DRAG_THRESHOLD_PX } from './useSpaceDrag';

/** How often a drag held over one of the strip's arrows scrolls it. */
export const SCROLL_REPEAT_MS = 300;

/** A drag's hold over the strip's arrows. */
export interface ArrowHold {
  /**
   * Notes where the pointer is, and says whether it is on an arrow of `root` that has tabs to
   * scroll to; an idle one, kept unseen for its room, is no arrow. While it stays on one,
   * the strip scrolls and `onScrolled` is told, since the tabs then lie elsewhere under the pointer.
   */
  over: (root: Element | null, x: number, y: number) => boolean;
  stop: () => void;
}

export function holdOverArrows(onScrolled: () => void): ArrowHold {
  let held: HTMLElement | null = null;
  let timer: ReturnType<typeof setInterval> | undefined;
  const stop = (): void => {
    clearInterval(timer);
    held = null;
  };
  const over: ArrowHold['over'] = (root, x, y) => {
    const arrow = [...(root?.querySelectorAll<HTMLElement>('.layout-tab-arrow') ?? [])].find((element) => {
      if (element.style.visibility === 'hidden') return false;
      const { left, top, width, height } = element.getBoundingClientRect();
      return width > 0 && height > 0 && x >= left && x <= left + width && y >= top && y <= top + height;
    }) ?? null;
    if (arrow !== held) {
      stop();
      if (arrow !== null) {
        held = arrow;
        timer = setInterval(() => {
          // The arrows go once every tab fits; one left idle scrolls nothing until `over` drops it.
          if (arrow.isConnected) arrow.click();
          else stop();
          onScrolled();
        }, SCROLL_REPEAT_MS);
      }
    }
    return arrow !== null;
  };
  return { over, stop };
}

/** One press on a tab's label, from its pointer down until its pointer goes up or is cancelled. */
interface Gesture {
  id: string;
  pointer: number;
  x: number;
  y: number;
  element: HTMLElement;
  moved: boolean;
  /** The drag was cancelled; the gesture lasts until its pointer goes up, so its click is still the drag's. */
  cancelled: boolean;
  captured: boolean;
  arrows: ArrowHold;
  detach: () => void;
}

/** A drag in progress: the tab dragged, and the line where it would land, or null for nowhere. */
export interface LayoutTabDragState {
  id: string;
  line: Rect | null;
}

export interface LayoutTabDrag {
  drag: LayoutTabDragState | null;
  /** The pointer handler of the label that drags tab `id`. */
  handle: (id: string) => { onPointerDown: (event: PointerEvent<HTMLElement>) => void };
  /** True for the pointer click a drag's release makes, which must not choose a tab. */
  swallowClick: (event: MouseEvent<HTMLElement>) => boolean;
}

interface Options {
  /** The whole strip: a drop outside it does nothing. */
  strip: RefObject<HTMLElement | null>;
  /** The tab list: its children, in order, are the tabs. */
  list: RefObject<HTMLElement | null>;
  ids: readonly string[];
  enabled: boolean;
  /** Moves `id` to `index`, planned against the order drawn as the gesture ends. */
  onDrop: (id: string, index: number, order: readonly string[]) => void;
}

/** A drop: the index the tab would take, and the line that shows it. */
interface Target {
  index: number;
  line: Rect;
}

const rectOf = (element: Element): Rect => {
  const { left, top, width, height } = element.getBoundingClientRect();
  return { left, top, width, height };
};

/**
 * Drags a layout tab along the strip with pointer events, as `useSpaceDrag` drags a space: a press
 * becomes a drag once it has moved a few pixels, and Escape, a pointer cancel or the window losing
 * the focus cancel it.
 */
export function useLayoutTabDrag({ strip, list, ids, enabled, onDrop }: Options): LayoutTabDrag {
  const gesture = useRef<Gesture | null>(null);
  const swallow = useRef(false);
  const [drag, setDrag] = useState<LayoutTabDragState | null>(null);
  const latest = useRef({ ids, onDrop });
  latest.current = { ids, onDrop };

  const targetAt = (id: string, x: number, y: number): Target | null => {
    const box = strip.current?.getBoundingClientRect();
    const tabs = list.current;
    if (box === undefined || tabs === null) return null;
    if (x < box.left || x > box.right || y < box.top || y > box.bottom) return null;
    const rects = [...tabs.children].map(rectOf);
    const slot = tabSlotAt(rects, x, y);
    const from = latest.current.ids.indexOf(id);
    if (from < 0 || slot === from || slot === from + 1) return null;
    return { index: slot > from ? slot - 1 : slot, line: slotPreview(rectOf(tabs), rects, slot, y) };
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

  const finish = (current: Gesture): void => {
    if (gesture.current !== current) return;
    gesture.current = null;
    current.arrows.stop();
    current.detach();
    releaseCapture(current);
    setDrag(null);
    if (!current.moved) return;
    // The click this release makes comes in the same task; a later click is a new one.
    setTimeout(() => {
      if (gesture.current === null) swallow.current = false;
    }, 0);
  };

  const cancel = (current: Gesture): void => {
    if (!current.moved) {
      finish(current);
      return;
    }
    if (current.cancelled) return;
    current.cancelled = true;
    current.arrows.stop();
    releaseCapture(current);
    setDrag(null);
  };

  const finishRef = useRef(finish);
  finishRef.current = finish;
  useEffect(() => {
    if (!enabled && gesture.current !== null) finishRef.current(gesture.current);
  }, [enabled]);
  // Another window may close the dragged tab.
  useEffect(() => {
    if (gesture.current !== null && !ids.includes(gesture.current.id)) finishRef.current(gesture.current);
  }, [ids]);
  useEffect(
    () => () => {
      if (gesture.current !== null) finishRef.current(gesture.current);
    },
    [],
  );

  const start = (id: string, event: PointerEvent<HTMLElement>): void => {
    if (gesture.current !== null) finish(gesture.current);
    swallow.current = false;
    const last = { x: event.clientX, y: event.clientY };
    /** Draws the drag with the pointer where it was last seen. An arrow takes no drop. */
    const draw = (): void => {
      const onArrow = current.arrows.over(strip.current, last.x, last.y);
      setDrag({ id: current.id, line: onArrow ? null : (targetAt(current.id, last.x, last.y)?.line ?? null) });
    };
    const current: Gesture = {
      id,
      pointer: event.pointerId,
      x: event.clientX,
      y: event.clientY,
      element: event.currentTarget,
      moved: false,
      cancelled: false,
      captured: false,
      arrows: holdOverArrows(() => {
        if (gesture.current === current) draw();
      }),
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
      last.x = move.clientX;
      last.y = move.clientY;
      draw();
    };
    const onUp = (up: globalThis.PointerEvent): void => {
      if (up.pointerId !== current.pointer) return;
      const target = current.moved && !current.cancelled && !current.arrows.over(strip.current, up.clientX, up.clientY)
        ? targetAt(current.id, up.clientX, up.clientY)
        : null;
      finish(current);
      if (target !== null) latest.current.onDrop(current.id, target.index, latest.current.ids);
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

  const handle: LayoutTabDrag['handle'] = (id) => ({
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
