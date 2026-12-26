/** Compares two sequences by their longest common subsequence. Pure. */

/** For each part of either side, whether it is outside what both have in common. */
export interface Differing {
  old: boolean[];
  new: boolean[];
  /** What the comparison took: the parts of one side times those of the other, without the shared ends. */
  steps: number;
}

/** `null` when it would take more than `most` steps. The same two always give the same answer. */
export function differing(a: readonly string[], b: readonly string[], most: number): Differing | null {
  const old = a.map(() => true);
  const fresh = b.map(() => true);
  let head = 0;
  while (head < a.length && head < b.length && a[head] === b[head]) {
    old[head] = false;
    fresh[head] = false;
    head += 1;
  }
  let tail = 0;
  while (tail < a.length - head && tail < b.length - head && a[a.length - 1 - tail] === b[b.length - 1 - tail]) {
    old[a.length - 1 - tail] = false;
    fresh[b.length - 1 - tail] = false;
    tail += 1;
  }
  const rows = a.length - head - tail;
  const columns = b.length - head - tail;
  const steps = rows * columns;
  if (steps > most) return null;
  if (steps === 0) return { old, new: fresh, steps };
  // length[i][j] is the longest common subsequence of the middles from i and from j.
  const width = columns + 1;
  const length = new Uint32Array((rows + 1) * width);
  const at = (i: number, j: number): number => length[i * width + j] ?? 0;
  for (let i = rows - 1; i >= 0; i -= 1) {
    for (let j = columns - 1; j >= 0; j -= 1) {
      length[i * width + j] = a[head + i] === b[head + j] ? at(i + 1, j + 1) + 1 : Math.max(at(i + 1, j), at(i, j + 1));
    }
  }
  for (let i = 0, j = 0; i < rows && j < columns;) {
    if (a[head + i] === b[head + j]) {
      old[head + i] = false;
      fresh[head + j] = false;
      i += 1;
      j += 1;
    } else if (at(i + 1, j) >= at(i, j + 1)) {
      i += 1;
    } else {
      j += 1;
    }
  }
  return { old, new: fresh, steps };
}
