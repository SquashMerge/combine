import type { SplitDirection } from './layout';

/** What a split resets to on a double-click. */
export const DEFAULT_RATIO = 0.5;

/** A keyboard nudge, and a Shift nudge, as a share of the split. */
export const NUDGE_STEP = 0.02;
export const NUDGE_STEP_LARGE = 0.1;

/**
 * The least a side may shrink to, along the split's axis: a tab strip and a few terminal
 * columns (`h`, side by side) or rows (`v`, stacked).
 */
export const MIN_SIDE_PX: Readonly<Record<SplitDirection, number>> = { h: 160, v: 120 };

/** The limits used when the split's size isn't known. */
const UNMEASURED: RatioLimits = { min: 0.1, max: 0.9 };

export interface RatioLimits {
  min: number;
  max: number;
}

/**
 * The ratios that leave both sides at least the minimum, given the pixels the two sides share.
 * A split too small for two minimums can only stay in the middle.
 */
export function ratioLimits(dir: SplitDirection, available: number): RatioLimits {
  if (!(available > 0)) return UNMEASURED;
  const min = MIN_SIDE_PX[dir] / available;
  if (min >= DEFAULT_RATIO) return { min: DEFAULT_RATIO, max: DEFAULT_RATIO };
  return { min, max: 1 - min };
}

export function clampRatio(ratio: number, { min, max }: RatioLimits): number {
  return Math.min(max, Math.max(min, ratio));
}

/** The arrow key that moves the divider toward `a` (-1) or `b` (+1) for the direction, or 0. */
export function arrowSign(dir: SplitDirection, key: string): -1 | 0 | 1 {
  if (key === (dir === 'h' ? 'ArrowLeft' : 'ArrowUp')) return -1;
  if (key === (dir === 'h' ? 'ArrowRight' : 'ArrowDown')) return 1;
  return 0;
}
