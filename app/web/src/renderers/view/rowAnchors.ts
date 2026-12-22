/**
 * The reading position of a paged list or View table across a replacement draw, by row identity:
 * one row and where it sat in the viewport.
 */
export interface RowAnchor {
  key: string;
  /** Pixels from the top of the rows' viewport to the row's top; negative when it starts above. */
  offset: number;
  /** The keys of the rows as then shown, `null` for a row without one. */
  order: readonly (string | null)[];
  /** Where `key` is in `order`. */
  index: number;
}

/** What the panel keeps the anchor in, for one of its draws. */
export interface RowAnchorAccess {
  /** The identity of the record drawn at this pointer. */
  keyAt(at: string): string | null;
  /** The anchor an earlier draw of the same kind and host session left. */
  read(): RowAnchor | undefined;
  write(anchor: RowAnchor): void;
}

/**
 * The row of the new draw to put at the anchor's offset: the anchor's row, else the nearest
 * surviving row below it in the old order, else the nearest above. Null when no row survives.
 */
export function resolveAnchor(
  anchor: RowAnchor, newOrder: readonly (string | null)[],
): { index: number; offset: number } | null {
  const positions = new Map(newOrder.map((key, index) => [key, index]));
  const below = anchor.order.slice(anchor.index + 1);
  const above = anchor.order.slice(0, anchor.index).reverse();
  for (const key of [anchor.key, ...below, ...above]) {
    const index = key === null ? undefined : positions.get(key);
    if (index !== undefined) return { index, offset: anchor.offset };
  }
  return null;
}
