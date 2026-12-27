import {
  type CSSProperties,
  type KeyboardEvent,
  type MouseEvent,
  type PointerEvent,
  type RefObject,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
} from 'react';
import {
  type PopupBox,
  type PopupEdge,
  type PopupKind,
  POPUP_MIN,
  type Size,
  keepPopup,
  movePopup,
  nudgePopup,
  placePopup,
  resizePopup,
} from '../model/popupBox';
import { type Rect, TILE_DRAG_THRESHOLD_PX } from '../model/tileDrop';

/** Where the user left the popup, and what keeps a change. Without it the popup stays as it is drawn. */
export interface PopupPlacement {
  box: PopupBox | null;
  /** Null puts it back to its standard size and place. */
  onBox(box: PopupBox | null): void;
}

/** What a press on belongs to, also in the header. */
const CONTROLS = 'button,a,input,select,textarea,label,summary,[role="tab"],[contenteditable="true"]';

const PRIMARY_HELD = 1;

/** One press on the header, an edge or a corner, until its pointer goes up or is cancelled. */
interface Gesture {
  pointer: number;
  x: number;
  y: number;
  /** Null moves the popup. */
  edge: PopupEdge | null;
  before: Rect;
  stored: PopupBox | null;
  pressed: Element;
  moved: boolean;
  /** Put back by Escape or a lost window; it lasts until its pointer goes up. */
  cancelled: boolean;
  next: PopupBox | null;
  detach: () => void;
}

export interface PopupBoxHandlers {
  /** For the popup's own element, whose header carries `data-popup-header`. */
  props: {
    style?: CSSProperties;
    'data-placed'?: true;
    'data-sized'?: string;
    onPointerDown?: (event: PointerEvent<HTMLElement>) => void;
    onMouseDown?: (event: MouseEvent<HTMLElement>) => void;
    onDoubleClick?: (event: MouseEvent<HTMLElement>) => void;
  };
  /** For the grip; null when the popup can't be moved. */
  onGripKeyDown: ((event: KeyboardEvent<HTMLElement>) => void) | null;
}

const windowSize = (): Size => ({ width: window.innerWidth, height: window.innerHeight });

function rectOf(element: Element): Rect {
  const { left, top, width, height } = element.getBoundingClientRect();
  return { left, top, width, height };
}

/** Whether the press is on the header, or on the popup's empty border above the header's end. */
function onHeader(dialog: HTMLElement, event: MouseEvent<HTMLElement>): boolean {
  const target = event.target as Element;
  if (target.closest(CONTROLS) !== null) return false;
  if (target.closest('[data-popup-header]') !== null) {
    // Not the scrollbar of a long title.
    return target.clientWidth === 0 || event.clientX - target.getBoundingClientRect().left <= target.clientWidth;
  }
  const header = dialog.querySelector('[data-popup-header]');
  return target === dialog && header !== null && event.clientY < header.getBoundingClientRect().bottom;
}

/**
 * Moves a popup by its header and resizes it by its edges, corners and grip, with the gestures of
 * `useTileDrag`: a press becomes a drag only once it has moved a few pixels and is followed on the
 * window from then on. Escape, a cancelled pointer, a lost capture or the window losing the focus put
 * the popup back where the drag began. The box is kept on release, and drawn inside the window
 * whatever it says.
 */
export function usePopupBox(
  popup: PopupKind,
  dialog: RefObject<HTMLElement | null>,
  placement: PopupPlacement | undefined,
): PopupBoxHandlers {
  const min = POPUP_MIN[popup];
  /** Where a drag has the popup now; it wins over the kept box. */
  const [dragged, setDragged] = useState<PopupBox | null>(null);
  const [room, setRoom] = useState(windowSize);
  const [own, setOwn] = useState<Size | null>(null);
  const gesture = useRef<Gesture | null>(null);
  /** The last press was a drag, so a double-click its release completes isn't one. */
  const wasDrag = useRef(false);
  const latest = useRef(placement);
  latest.current = placement;
  const box = dragged ?? placement?.box ?? null;
  const placed = box !== null;

  useEffect(() => {
    const onResize = (): void => setRoom(windowSize());
    onResize();
    window.addEventListener('resize', onResize);
    return () => window.removeEventListener('resize', onResize);
  }, []);

  // The popup's own size changes with what it shows, so a placed one is moved to stay in the window.
  useLayoutEffect(() => {
    const element = dialog.current;
    if (!placed || element === null) return;
    const measure = (): void => {
      const { width, height } = element.getBoundingClientRect();
      setOwn((old) => (old?.width === width && old.height === height ? old : { width, height }));
    };
    measure();
    if (typeof ResizeObserver === 'undefined') return;
    const observer = new ResizeObserver(measure);
    observer.observe(element);
    return () => observer.disconnect();
  }, [dialog, placed]);

  useEffect(() => () => gesture.current?.detach(), []);

  if (placement === undefined) return { props: {}, onGripKeyDown: null };

  const start = (event: PointerEvent<HTMLElement>, edge: PopupEdge | null): void => {
    const element = event.currentTarget;
    const current: Gesture = {
      pointer: event.pointerId, x: event.clientX, y: event.clientY, edge,
      before: rectOf(element), stored: latest.current?.box ?? null, pressed: event.target as Element,
      moved: false, cancelled: false, next: null, detach: () => undefined,
    };
    const finish = (): void => {
      current.detach();
      gesture.current = null;
      setDragged(null);
    };
    const cancel = (): void => {
      current.cancelled = true;
      setDragged(null);
    };
    const onMove = (move: globalThis.PointerEvent): void => {
      if (move.pointerId !== current.pointer) return;
      if ((move.buttons & PRIMARY_HELD) === 0) {
        // Released where it wasn't seen.
        finish();
        return;
      }
      if (current.cancelled) return;
      const dx = move.clientX - current.x;
      const dy = move.clientY - current.y;
      if (!current.moved) {
        if (Math.abs(dx) < TILE_DRAG_THRESHOLD_PX && Math.abs(dy) < TILE_DRAG_THRESHOLD_PX) return;
        current.moved = true;
        wasDrag.current = true;
        try {
          // The pressed edge keeps its cursor this way.
          (edge === null ? element : current.pressed).setPointerCapture(current.pointer);
        } catch {
          // No capture: the window still sees the gesture.
        }
      }
      const after = edge === null
        ? movePopup(current.before, dx, dy, windowSize())
        : resizePopup(current.before, edge, dx, dy, windowSize(), min);
      current.next = keepPopup(current.stored, current.before, after);
      setDragged(current.next);
    };
    const onUp = (up: globalThis.PointerEvent): void => {
      if (up.pointerId !== current.pointer) return;
      finish();
      if (current.cancelled || up.button !== 0) return;
      if (current.moved) {
        if (current.next !== null && current.next !== current.stored) latest.current?.onBox(current.next);
      } else if (edge === null) {
        // The press's default was held back, so give the focus where it would have gone.
        const target = current.pressed.closest<HTMLElement>('[tabindex]');
        if (target !== null && element.contains(target)) target.focus({ preventScroll: true });
      }
    };
    const onLost = (lost: globalThis.PointerEvent): void => {
      if (lost.pointerId === current.pointer) finish();
    };
    const onKeyDown = (key: globalThis.KeyboardEvent): void => {
      if (key.key !== 'Escape' || !current.moved || current.cancelled) return;
      // The Escape is the drag's: it closes nothing.
      key.preventDefault();
      key.stopPropagation();
      cancel();
    };
    window.addEventListener('pointermove', onMove, true);
    window.addEventListener('pointerup', onUp, true);
    window.addEventListener('pointercancel', onLost, true);
    window.addEventListener('lostpointercapture', onLost, true);
    window.addEventListener('keydown', onKeyDown, true);
    window.addEventListener('blur', cancel);
    current.detach = () => {
      window.removeEventListener('pointermove', onMove, true);
      window.removeEventListener('pointerup', onUp, true);
      window.removeEventListener('pointercancel', onLost, true);
      window.removeEventListener('lostpointercapture', onLost, true);
      window.removeEventListener('keydown', onKeyDown, true);
      window.removeEventListener('blur', cancel);
    };
    gesture.current = current;
  };

  const shown = box === null || own === null ? null : placePopup(box, own, room, min);
  const style: CSSProperties | undefined = box === null ? undefined : {
    left: shown?.left ?? box.left,
    top: shown?.top ?? box.top,
    ...(box.width === null ? {} : { width: shown?.width ?? box.width }),
    ...(box.height === null ? {} : {
      height: shown?.height ?? box.height,
      '--popup-height': `${shown?.height ?? box.height}px`,
    }),
  };

  return {
    props: {
      ...(style === undefined ? {} : { style, 'data-placed': true as const }),
      ...(box === null || box.height === null ? {} : { 'data-sized': 'height' }),
      onPointerDown: (event) => {
        // A press starts anew: what a lost release left behind ends here.
        gesture.current?.detach();
        gesture.current = null;
        wasDrag.current = false;
        setDragged(null);
        if (event.button !== 0) return;
        const edge = (event.target as Element).closest<HTMLElement>('[data-popup-edge]')?.dataset['popupEdge'];
        if (edge !== undefined) start(event, edge as PopupEdge);
        else if (onHeader(event.currentTarget, event)) start(event, null);
      },
      // The mouse press would otherwise select text or move the focus as the drag begins.
      onMouseDown: (event) => {
        if (gesture.current !== null) event.preventDefault();
      },
      onDoubleClick: (event) => {
        if (!wasDrag.current && onHeader(event.currentTarget, event)) placement.onBox(null);
      },
    },
    onGripKeyDown: (event) => {
      const element = dialog.current;
      if (element === null || event.ctrlKey || event.metaKey) return;
      if (event.key === 'Home') {
        event.preventDefault();
        placement.onBox(null);
        return;
      }
      // A cancelled drag may never see its release, so it doesn't hold the keys back.
      if (gesture.current?.cancelled === false) return;
      const before = rectOf(element);
      const after = nudgePopup(before, event.key, event.altKey, event.shiftKey, windowSize(), min);
      if (after === null) return;
      event.preventDefault();
      const next = keepPopup(placement.box, before, after);
      if (next !== null && next !== placement.box) placement.onBox(next);
    },
  };
}
