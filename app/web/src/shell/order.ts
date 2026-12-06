import type { SpaceView } from '../model/hosts';

function before(a: string, b: string): number {
  if (a < b) return -1;
  if (a > b) return 1;
  return 0;
}

function byName(a: SpaceView, b: SpaceView): number {
  const nameA = a.name;
  const nameB = b.name;
  return (
    before(nameA.toLowerCase(), nameB.toLowerCase()) ||
    before(nameA, nameB) ||
    before(a.key.path, b.key.path)
  );
}

/**
 * A host's spaces in rail order: those the user's `order` names (space IDs, which are paths) first,
 * in its order, then the rest by name. An ID named twice counts at its first place; one that names
 * no listed space is skipped.
 */
export function sortSpaces(spaces: readonly SpaceView[], order: readonly string[] = []): SpaceView[] {
  const rank = new Map<string, number>();
  for (const [index, id] of order.entries()) {
    if (!rank.has(id)) rank.set(id, index);
  }
  return [...spaces].sort((a, b) => {
    const rankA = rank.get(a.key.path);
    const rankB = rank.get(b.key.path);
    if (rankA !== undefined && rankB !== undefined) return rankA - rankB;
    if (rankA !== undefined) return -1;
    if (rankB !== undefined) return 1;
    return byName(a, b);
  });
}

/**
 * The IDs of `shown` (the spaces in rail order) with `id` moved so that it lands before the space
 * at `to` in `shown`, or last when `to` is `shown.length`; null when that leaves the order as it is.
 */
export function moveSpace(shown: readonly string[], id: string, to: number): string[] | null {
  const from = shown.indexOf(id);
  if (from < 0 || to < 0 || to > shown.length || to === from || to === from + 1) return null;
  const next = shown.filter((other) => other !== id);
  next.splice(to > from ? to - 1 : to, 0, id);
  return next;
}

/**
 * The space order to store after a move: every listed space in its new order, then, unless the
 * list is authoritative (a live list of a connected host), the stored IDs it doesn't list, in their
 * stored order. So a gone space's ID is dropped only against a live list, never against a list kept
 * through a drop.
 */
export function orderToStore(
  moved: readonly string[],
  stored: readonly string[],
  authoritative: boolean,
): string[] {
  const next = [...moved];
  if (authoritative) return next;
  const listed = new Set(moved);
  for (const id of stored) {
    if (!listed.has(id)) {
      listed.add(id);
      next.push(id);
    }
  }
  return next;
}
