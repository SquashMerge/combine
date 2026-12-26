import type { LayoutTab } from '../model/layout';
import { tabPanels } from '../model/layoutTabs';
import type { PanelList, PanelSummary } from '../model/panels';

/** When each panel of a space was first seen waiting for the records modal, in ms. */
export type FirstSeen = Map<string, number>;

/** What is kept of a space's layout tabs, to tell the panels a tab's closing took off the screen. */
export interface ClosedWithTab {
  tabs: ReadonlyMap<string, readonly string[]>;
  /** Panels no tile holds since the tab that held them went: the modal leaves them alone. */
  closed: Set<string>;
}

export function emptyClosedWithTab(): ClosedWithTab {
  return { tabs: new Map(), closed: new Set() };
}

/**
 * Notes the newest layout's tabs and returns the panels the modal doesn't open for: those in a tile
 * of any tab, and those a tab held when it went, until a tile holds them again. A panel `list`, an
 * authoritative one, no longer has is forgotten, so another that takes its ID starts afresh.
 */
export function noteLayoutTabs(
  memory: ClosedWithTab, tabs: readonly LayoutTab[], list: PanelList | null,
): ReadonlySet<string> {
  const next = new Map(tabs.map((tab) => [tab.id, tabPanels(tab)]));
  const inLayout = new Set([...next.values()].flat());
  for (const [id, panels] of memory.tabs) {
    if (!next.has(id)) for (const panel of panels) memory.closed.add(panel);
  }
  for (const panel of inLayout) memory.closed.delete(panel);
  if (list !== null) {
    const live = new Set(list.panels.filter((panel) => panel.state !== 'removed').map((panel) => panel.id));
    for (const panel of memory.closed) if (!live.has(panel)) memory.closed.delete(panel);
  }
  memory.tabs = next;
  return new Set([...inLayout, ...memory.closed]);
}

/** An agent's scratch records panel that no tile holds: the modal's to show. */
export function forModal(panel: PanelSummary): boolean {
  return (
    panel.renderer === 'records' &&
    panel.lifetime === 'scratch' &&
    (panel.plugin ?? null) === null &&
    panel.state !== 'removed'
  );
}

const waiting = (panel: PanelSummary, inLayout: ReadonlySet<string>): boolean =>
  forModal(panel) && !inLayout.has(panel.id);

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
