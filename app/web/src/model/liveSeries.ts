/** The colours of a chart, and so the most series it draws. */
export const MAX_SERIES = 6;
/** Two points further apart than this many of their series' usual distance have a gap between them. */
const GAP_SPACINGS = 5;
/** With fewer points a series has no usual distance. */
const GAP_POINTS = 4;

/**
 * The colour of each drawn series, by name. One that had a colour keeps it for as long as it is in
 * the chart, and a new one gets the first that is free, so a chart that moves on never swaps two.
 */
export function seriesColours(held: ReadonlyMap<string, number>, names: readonly string[]): Map<string, number> {
  const colours = new Map<string, number>();
  for (const name of names) {
    const colour = held.get(name);
    if (colour !== undefined) colours.set(name, colour);
  }
  const taken = new Set(colours.values());
  for (const name of names) {
    if (colours.has(name)) continue;
    let free = 0;
    while (taken.has(free)) free += 1;
    if (free >= MAX_SERIES) break;
    colours.set(name, free);
    taken.add(free);
  }
  return colours;
}

/** A series' points, in time order, in runs without a gap. */
export function unbroken<T extends { t: number }>(points: readonly T[]): T[][] {
  if (points.length === 0) return [];
  const spacings = points.slice(1).map((point, index) => point.t - (points[index] as T).t);
  const sorted = [...spacings].sort((a, b) => a - b);
  const usual = sorted[Math.floor((sorted.length - 1) / 2)] ?? 0;
  const runs: T[][] = [[points[0] as T]];
  points.slice(1).forEach((point, index) => {
    const gap = points.length >= GAP_POINTS && usual > 0 && (spacings[index] as number) > usual * GAP_SPACINGS;
    if (gap) runs.push([point]);
    else runs[runs.length - 1]?.push(point);
  });
  return runs;
}
