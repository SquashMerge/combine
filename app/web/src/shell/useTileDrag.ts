import {
  type MouseEvent,
  type PointerEvent,
  type RefObject,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
} from 'react';
import {
  type DragSource,
  type DropTarget,
  type MoveOutcome,
  type Rect,
  TILE_DRAG_THRESHOLD_PX,
  slotPreview,
  tabSlotAt,
  zoneAt,
  zonePreview,
} from '../model/tileDrop';

/** Keys that only modify another one, so pressing them leaves a drag going. */
const MODIFIER_KEYS: ReadonlySet<string> = new Set(['Shift', 'Control', 'Alt', 'AltGraph', 'Meta', 'CapsLock']);

/** The controls of a tile bar: a press on one is theirs, never the start of a tile drag. */
const BAR_CONTROLS = 'button,select,input,textarea';

/** The primary button, as `button` names it and as its bit in `buttons`. */
const PRIMARY_BUTTON = 0;
const PRIMARY_HELD = 1;

/** One press on a tab or a tile bar, from its pointer down until its pointer goes up or is cancelled. */
interface Gesture {
  source: DragSource;
  pointer: number;
  x: number;
  y: number;
  /** Where the pointer was last seen. */
  last: { x: number; y: number };
  element: HTMLElement;
  /** It has moved past the threshold: it is a drag. */
  moved: boolean;
  /** The drag was cancelled; the gesture lasts until its pointer goes up, so its click is still the drag's. */
  cancelled: boolean;
  captured: boolean;
  detach: () => void;
}

/** A drag in progress: what is dragged, and where it would land with the overlay drawn there. */
export interface TileDragState {
  source: DragSource;
  target: DropTarget | null;
  preview: Rect | null;
}

interface PressHandlers {
  onPointerDown: (event: PointerEvent<HTMLElement>) => void;
}

export interface TileDrag {
  drag: TileDragState | null;
  /** The pointer handler of the tab button of `panel` in `tile`. */
  tabHandle: (tile: string, panel: string) => PressHandlers;
  /** The pointer handler of the bar of `tile`, whose empty area drags the whole tile. */
  barHandle: (tile: string, shown: string | null, tabCount: number) => PressHandlers;
  /**
   * True for the pointer click a drag's release makes, which must not select or focus; the caller
   * then ignores it. A click with no pointer behind it is never swallowed.
   */
  swallowClick: (event: MouseEvent<HTMLElement>) => boolean;
}

interface Options {
  /** The layout the tiles are drawn in. */
  layout: RefObject<HTMLElement | null>;
  enabled: boolean;
  /** What dropping the source on the target would do. */
  kindOf: (source: DragSource, target: DropTarget) => MoveOutcome['kind'];
  onDrop: (source: DragSource, target: DropTarget) => void;
}

interface Hit {
  target: DropTarget;
  preview: Rect;
}

function rectOf(element: Element): Rect {
  const { left, top, width, height } = element.getBoundingClientRect();
  return { left, top, width, height };
}

function within(rect: Rect, x: number, y: number): boolean {
  if (!(rect.width > 0 && rect.height > 0)) return false;
  return x >= rect.left && x <= rect.left + rect.width && y >= rect.top && y <= rect.top + rect.height;
}

/** The tab slot of a tile bar, or the zone of a tile body, under (x, y). */
function hitAt(layout: HTMLElement, x: number, y: number): Hit | null {
  for (const element of layout.querySelectorAll<HTMLElement>('.tile[data-tile-id]')) {
    const tile = element.dataset['tileId'] ?? '';
    const bar = element.querySelector(':scope > .tile-bar');
    const body = element.querySelector(':scope > .tile-body');
    if (bar === null || body === null) continue;
    const barRect = rectOf(bar);
    if (within(barRect, x, y)) {
      const wraps = [...bar.querySelectorAll('.tab-wrap')];
      const tabs = wraps.map(rectOf);
      const index = tabSlotAt(tabs, x, y);
      const order = wraps.map((wrap) => wrap.querySelector<HTMLElement>('[data-panel-id]')?.dataset['panelId'] ?? '');
      return { target: { tile, zone: 'tab', index, order }, preview: slotPreview(barRect, tabs, index, y) };
    }
    const bodyRect = rectOf(body);
    const zone = zoneAt(bodyRect, x, y);
    if (zone !== null) return { target: { tile, zone }, preview: zonePreview(bodyRect, zone) };
  }
  return null;
}

function sameState(a: TileDragState, b: TileDragState): boolean {
  return (
    a.source === b.source &&
    a.target?.tile === b.target?.tile &&
    a.target?.zone === b.target?.zone &&
    a.preview?.left === b.preview?.left &&
    a.preview?.top === b.preview?.top &&
    a.preview?.width === b.preview?.width &&
    a.preview?.height === b.preview?.height
  );
}

/**
 * Drags a tab, or a whole tile by its bar, with pointer events, as `useSpaceDrag` drags a space
 * row: a press becomes a drag only once it has moved a few pixels, the click its release makes is
 * swallowed, and the gesture is followed on the window from its pointer down. Escape, any other
 * key, a pointer cancel or the window losing the focus cancel the drag.
 */
export function useTileDrag({ layout, enabled, kindOf, onDrop }: Options): TileDrag {
  const gesture = useRef<Gesture | null>(null);
  // Set while a drag's own release click may still come; cleared by the next press, or just after
  // the gesture ends.
  const swallow = useRef(false);
  const [drag, setDrag] = useState<TileDragState | null>(null);
  const latest = useRef({ kindOf, onDrop });
  latest.current = { kindOf, onDrop };

  const dropAt = (source: DragSource, x: number, y: number) => {
    const hit = layout.current === null ? null : hitAt(layout.current, x, y);
    if (hit === null) return null;
    return { ...hit, kind: latest.current.kindOf(source, hit.target) };
  };

  /** The drag as it shows with the pointer where it was last seen. */
  const stateAt = ({ source, last }: Gesture): TileDragState => {
    const drop = dropAt(source, last.x, last.y);
    const shown = drop !== null && (drop.kind === 'move' || drop.kind === 'too-large') ? drop : null;
    return { source, target: shown?.target ?? null, preview: shown?.preview ?? null };
  };

  // What is drawn can change under a still pointer, so every render of an active drag hit-tests
  // again, and the preview stays where a release would land.
  useLayoutEffect(() => {
    const current = gesture.current;
    if (current === null || current.cancelled || drag === null) return;
    const next = stateAt(current);
    if (!sameState(drag, next)) setDrag(next);
  });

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

  /** Ends the block on text selection of the press on a bar that is held. */
  const releaseSelection = useRef<() => void>(() => undefined);

  /**
   * A bar isn't selectable, but a pointer dragged from its empty part would still select the panel
   * text it passes, whether or not that press can drag the tile. Selection is blocked only while the
   * press is held: a release can go unseen once the window loses the focus, so that ends the block,
   * and so does any new press.
   */
  const blockSelection = (pointer: number): void => {
    releaseSelection.current();
    const onSelectStart = (selection: Event): void => selection.preventDefault();
    const end = (): void => {
      window.removeEventListener('selectstart', onSelectStart, true);
      window.removeEventListener('pointermove', onMove, true);
      window.removeEventListener('pointerup', onEnd, true);
      window.removeEventListener('pointercancel', onEnd, true);
      window.removeEventListener('pointerdown', end, true);
      window.removeEventListener('blur', end);
    };
    const onEnd = (event: globalThis.PointerEvent): void => {
      if (event.pointerId === pointer) end();
    };
    // A move without the primary button: it was released somewhere that didn't say so.
    const onMove = (event: globalThis.PointerEvent): void => {
      if ((event.buttons & PRIMARY_HELD) === 0) onEnd(event);
    };
    window.addEventListener('selectstart', onSelectStart, true);
    window.addEventListener('pointermove', onMove, true);
    window.addEventListener('pointerup', onEnd, true);
    window.addEventListener('pointercancel', onEnd, true);
    window.addEventListener('pointerdown', end, true);
    window.addEventListener('blur', end);
    releaseSelection.current = end;
  };

  const finishRef = useRef(finish);
  finishRef.current = finish;
  useEffect(() => {
    if (!enabled && gesture.current !== null) finishRef.current(gesture.current);
  }, [enabled]);
  useEffect(
    () => () => {
      if (gesture.current !== null) finishRef.current(gesture.current);
      releaseSelection.current();
    },
    [],
  );

  const start = (source: DragSource, event: PointerEvent<HTMLElement>): void => {
    if (gesture.current !== null) finish(gesture.current);
    swallow.current = false;
    const current: Gesture = {
      source,
      pointer: event.pointerId,
      x: event.clientX,
      y: event.clientY,
      last: { x: event.clientX, y: event.clientY },
      element: event.currentTarget,
      moved: false,
      cancelled: false,
      captured: false,
      detach: () => undefined,
    };
    /** The primary button was released here: drops if a drag is showing. */
    const release = (x: number, y: number): void => {
      const drop = current.moved && !current.cancelled ? dropAt(current.source, x, y) : null;
      finish(current);
      // A stale drop draws no preview but is still handed on: the user is told the layout changed.
      if (drop !== null && drop.kind !== 'none') latest.current.onDrop(current.source, drop.target);
    };
    const onMove = (move: globalThis.PointerEvent): void => {
      if (move.pointerId !== current.pointer) return;
      if ((move.buttons & PRIMARY_HELD) === 0) {
        // With another button still down, the primary's release is a move that names it. Any other
        // move without it means the release happened where it wasn't seen.
        if (move.button === PRIMARY_BUTTON && move.buttons !== 0) release(move.clientX, move.clientY);
        else finish(current);
        return;
      }
      if (current.cancelled) return;
      if (!current.moved) {
        const far =
          Math.abs(move.clientX - current.x) >= TILE_DRAG_THRESHOLD_PX ||
          Math.abs(move.clientY - current.y) >= TILE_DRAG_THRESHOLD_PX;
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
      current.last = { x: move.clientX, y: move.clientY };
      const next = stateAt(current);
      setDrag((previous) => (previous !== null && sameState(previous, next) ? previous : next));
    };
    const onUp = (up: globalThis.PointerEvent): void => {
      if (up.pointerId !== current.pointer) return;
      // Another button's release: the primary's happened earlier, unseen.
      if (up.button === PRIMARY_BUTTON) release(up.clientX, up.clientY);
      else finish(current);
    };
    const onCancel = (cancelled: globalThis.PointerEvent): void => {
      if (cancelled.pointerId === current.pointer) finish(current);
    };
    const onKeyDown = (key: KeyboardEvent): void => {
      if (MODIFIER_KEYS.has(key.key) || !current.moved || current.cancelled) return;
      // The Escape is the drag's: nothing under it closes or acts on it. Any other key goes on.
      if (key.key === 'Escape') {
        key.preventDefault();
        key.stopPropagation();
      }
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

  const tabHandle: TileDrag['tabHandle'] = (tile, panel) => ({
    onPointerDown: (event) => {
      if (!enabled || event.button !== 0) return;
      start({ kind: 'tab', tile, panel }, event);
    },
  });

  const barHandle: TileDrag['barHandle'] = (tile, shown, tabCount) => ({
    onPointerDown: (event) => {
      if (event.button !== 0 || (event.target as Element).closest(BAR_CONTROLS) !== null) return;
      blockSelection(event.pointerId);
      if (!enabled || shown === null || tabCount === 0) return;
      start({ kind: 'tile', tile, shown }, event);
    },
  });

  const swallowClick = (event: MouseEvent<HTMLElement>): boolean => {
    if (!swallow.current || event.detail === 0) return false;
    swallow.current = false;
    event.preventDefault();
    return true;
  };

  return { drag, tabHandle, barHandle, swallowClick };
}
