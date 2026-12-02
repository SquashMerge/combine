import { type KeyboardEvent, type MouseEvent, type PointerEvent, useCallback, useEffect, useRef, useState } from 'react';
import type { SplitDirection } from '../model/layout';
import {
  DEFAULT_RATIO,
  NUDGE_STEP,
  NUDGE_STEP_LARGE,
  arrowSign,
  clampRatio,
  ratioLimits,
} from '../model/splitRatio';

/** How long a run of key nudges waits before it is sent as one `set_ratio`. */
export const NUDGE_DEBOUNCE_MS = 300;

/** How far a press must move before it is a drag. */
const DRAG_THRESHOLD_PX = 2;

/** A ratio this close to the pushed one is the same ratio. */
const SAME_RATIO = 1e-9;

export type SetRatio = (leaves: string[], ratio: number, onRefused: () => void) => void;

interface Options {
  dir: SplitDirection;
  /** The ratio the layout holds. */
  pushed: number;
  /** The tiles under the split, which address it. */
  leaves: string[];
  disabled: boolean;
  onSetRatio: SetRatio | undefined;
}

interface Drag {
  pointer: number;
  /** The pointer's start along the split's axis, in pixels. */
  from: number;
  startRatio: number;
  /** The pixels the two sides share. */
  available: number;
  moved: boolean;
}

export interface SplitResize {
  /** The ratio to draw: the user's own while they are dragging or waiting on a reply, else the layout's. */
  ratio: number;
  dragging: boolean;
  handle: {
    ref: (element: HTMLDivElement | null) => void;
    onPointerDown: (event: PointerEvent<HTMLDivElement>) => void;
    onPointerMove: (event: PointerEvent<HTMLDivElement>) => void;
    onPointerUp: (event: PointerEvent<HTMLDivElement>) => void;
    onPointerCancel: (event: PointerEvent<HTMLDivElement>) => void;
    onMouseDown: (event: MouseEvent<HTMLDivElement>) => void;
    onKeyDown: (event: KeyboardEvent<HTMLDivElement>) => void;
    onDoubleClick: () => void;
  };
}

/**
 * The interaction of one split's divider. A drag or a key nudge changes only the local ratio, so
 * the panes follow it; one `set_ratio` goes out on release, or after the nudges stop. The local
 * ratio is kept until the layout pushes a different one or the change is refused. While the user
 * is dragging or has a nudge waiting, a push doesn't replace it.
 */
export function useSplitResize({ dir, pushed, leaves, disabled, onSetRatio }: Options): SplitResize {
  const [local, setLocal] = useState<number | null>(null);
  const [dragging, setDragging] = useState(false);
  const element = useRef<HTMLDivElement | null>(null);
  const drag = useRef<Drag | null>(null);
  const timer = useRef<ReturnType<typeof setTimeout> | null>(null);
  // A drag is in progress or a nudge hasn't been sent yet.
  const holding = useRef(false);
  const ratio = local ?? pushed;
  const latest = useRef({ ratio, pushed, leaves, onSetRatio });
  latest.current = { ratio, pushed, leaves, onSetRatio };
  // The ratio the user last chose; `ratio` lags it by a render.
  const chosen = useRef(ratio);
  // Counts the drags, nudges and resets started, so a refusal undoes only the edit it answers.
  const edit = useRef(0);
  // Which split this hook addresses: the axis and the tiles under it. A different one is a
  // different split, whatever its ratio.
  const identity = `${dir}\u0000${leaves.join('\u0000')}`;

  const stopTimer = useCallback(() => {
    if (timer.current === null) return;
    clearTimeout(timer.current);
    timer.current = null;
  }, []);

  const abandon = useCallback(() => {
    stopTimer();
    drag.current = null;
    holding.current = false;
    setDragging(false);
    setLocal(null);
  }, [stopTimer]);

  const send = useCallback((value: number) => {
    holding.current = false;
    const { pushed: current, leaves: under, onSetRatio: set } = latest.current;
    if (set === undefined || Math.abs(value - current) < SAME_RATIO) {
      setLocal(null);
      return;
    }
    const mine = edit.current;
    set(under, value, () => {
      if (edit.current === mine) setLocal(null);
    });
  }, []);

  useEffect(() => {
    if (!holding.current) setLocal(null);
  }, [pushed]);

  useEffect(() => abandon, [identity, abandon]);

  useEffect(() => {
    if (disabled) abandon();
  }, [disabled, abandon]);

  useEffect(() => stopTimer, [stopTimer]);

  const measure = (): number => {
    const handle = element.current;
    const parent = handle?.parentElement;
    if (!handle || !parent) return 0;
    const box = parent.getBoundingClientRect();
    const own = handle.getBoundingClientRect();
    return dir === 'h' ? box.width - own.width : box.height - own.height;
  };

  const preview = (value: number): void => {
    chosen.current = value;
    setLocal(value);
  };

  const onPointerDown = (event: PointerEvent<HTMLDivElement>): void => {
    if (disabled || event.button !== 0) return;
    event.preventDefault();
    // A press is a new edit only once it moves: until then an earlier edit's pending nudge and
    // its refusal are left alone.
    if (typeof event.currentTarget.setPointerCapture === 'function') {
      event.currentTarget.setPointerCapture(event.pointerId);
    }
    drag.current = {
      pointer: event.pointerId,
      from: dir === 'h' ? event.clientX : event.clientY,
      startRatio: ratio,
      available: measure(),
      moved: false,
    };
    setDragging(true);
  };

  const onPointerMove = (event: PointerEvent<HTMLDivElement>): void => {
    const current = drag.current;
    if (current === null || current.pointer !== event.pointerId || !(current.available > 0)) return;
    const at = dir === 'h' ? event.clientX : event.clientY;
    if (!current.moved) {
      if (Math.abs(at - current.from) < DRAG_THRESHOLD_PX) return;
      current.moved = true;
      current.startRatio = holding.current ? chosen.current : latest.current.ratio;
      stopTimer();
      edit.current += 1;
      holding.current = true;
    }
    preview(
      clampRatio(current.startRatio + (at - current.from) / current.available, ratioLimits(dir, current.available)),
    );
  };

  const onPointerUp = (event: PointerEvent<HTMLDivElement>): void => {
    const current = drag.current;
    if (current === null || current.pointer !== event.pointerId) return;
    drag.current = null;
    setDragging(false);
    if (typeof event.currentTarget.releasePointerCapture === 'function') {
      event.currentTarget.releasePointerCapture(event.pointerId);
    }
    if (current.moved) send(chosen.current);
  };

  const onPointerCancel = (event: PointerEvent<HTMLDivElement>): void => {
    if (drag.current?.pointer === event.pointerId) abandon();
  };

  const onKeyDown = (event: KeyboardEvent<HTMLDivElement>): void => {
    if (disabled || drag.current !== null || event.altKey || event.ctrlKey || event.metaKey) return;
    const limits = ratioLimits(dir, measure());
    const sign = arrowSign(dir, event.key);
    let next: number;
    const base = holding.current ? chosen.current : ratio;
    if (sign !== 0) next = base + sign * (event.shiftKey ? NUDGE_STEP_LARGE : NUDGE_STEP);
    else if (event.key === 'Home') next = limits.min;
    else if (event.key === 'End') next = limits.max;
    else return;
    event.preventDefault();
    if (!holding.current) edit.current += 1;
    // Keep a nudge toward a limit from coming back past it, and a Home or End from moving off it.
    preview(clampRatio(next, limits));
    holding.current = true;
    stopTimer();
    timer.current = setTimeout(() => {
      timer.current = null;
      send(chosen.current);
    }, NUDGE_DEBOUNCE_MS);
  };

  const onDoubleClick = (): void => {
    if (disabled) return;
    stopTimer();
    drag.current = null;
    edit.current += 1;
    preview(DEFAULT_RATIO);
    send(DEFAULT_RATIO);
  };

  return {
    ratio,
    dragging,
    handle: {
      ref: (node) => {
        element.current = node;
      },
      onPointerDown,
      onPointerMove,
      onPointerUp,
      onPointerCancel,
      // A mouse press would otherwise move the focus, or start a text selection, as the drag begins.
      onMouseDown: (event) => event.preventDefault(),
      onKeyDown,
      onDoubleClick,
    },
  };
}
