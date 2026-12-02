import type { PanelList, PanelSummary } from '../model/panels';

/** When each panel of a space was first seen waiting for the records modal, in ms. */
export type FirstSeen = Map<string, number>;

/** An agent's scratch records panel that no tile holds: the modal's to show. */
function waiting(panel: PanelSummary, inLayout: ReadonlySet<string>): boolean {
  return (
    panel.renderer === 'records' &&
    panel.lifetime === 'scratch' &&
    (panel.plugin ?? null) === null &&
    panel.state !== 'removed' &&
    !inLayout.has(panel.id)
  );
}

/**
 * Records `nowMs` for each panel waiting for the modal that has no first-seen time, and forgets the
 * panels that no longer wait. A list not yet received changes nothing.
 */
export function noteFirstSeen(
  firstSeen: FirstSeen,
  list: PanelList | null,
  inLayout: ReadonlySet<string>,
  nowMs: number,
): void {
  if (list === null) return;
  const ids = new Set<string>();
  for (const panel of list.panels) {
    if (!waiting(panel, inLayout)) continue;
    ids.add(panel.id);
    if (!firstSeen.has(panel.id)) firstSeen.set(panel.id, nowMs);
  }
  for (const id of [...firstSeen.keys()]) {
    if (!ids.has(id)) firstSeen.delete(id);
  }
}

/** The panels waiting for the modal, newest first-seen first, ties by ID. The first is the one shown. */
export function recordsModalQueue(
  list: PanelList | null,
  inLayout: ReadonlySet<string>,
  firstSeen: ReadonlyMap<string, number>,
): PanelSummary[] {
  const queue = (list?.panels ?? []).filter((panel) => waiting(panel, inLayout));
  const seen = (panel: PanelSummary): number => firstSeen.get(panel.id) ?? 0;
  return queue.sort((a, b) => {
    const byTime = seen(b) - seen(a);
    if (byTime !== 0) return byTime;
    return a.id < b.id ? -1 : a.id > b.id ? 1 : 0;
  });
}
