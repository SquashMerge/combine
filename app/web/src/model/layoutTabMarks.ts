import { type LayoutTab, layoutTiles } from './layout';
import type { PanelList } from './panels';
import { isTerminalTab } from './terminalTabs';

/**
 * What this window has seen arrive in a space's layout tabs (#289). Kept in memory only.
 */
export interface LayoutTabMarks {
  /** The layout session of the last live layout, or -1 before one. */
  session: number;
  /** The panels its tabs held. */
  held: ReadonlySet<string>;
  /** Per tab, the panels that arrived in it while it was hidden and that it still holds. */
  arrived: ReadonlyMap<string, ReadonlySet<string>>;
}

export const NO_TAB_MARKS: LayoutTabMarks = { session: -1, held: new Set(), arrived: new Map() };

/**
 * The marks after a live layout. A panel arrives in a hidden tab when no tab held it in the last
 * live layout and this window didn't place it. The first layout of a session, a first load or a
 * reconnect, brings no arrival. Showing a tab forgets its arrivals, and so does a panel leaving.
 */
export function nextTabMarks(
  previous: LayoutTabMarks,
  tabs: readonly LayoutTab[],
  session: number,
  shown: string,
  placedHere: ReadonlySet<string>,
): LayoutTabMarks {
  const held = new Set<string>();
  const arrived = new Map<string, ReadonlySet<string>>();
  const sameSession = previous.session === session;
  for (const tab of tabs) {
    const panels = [...layoutTiles(tab.root).values()]
      .flatMap((tile) => tile.panels)
      .filter((panel) => !isTerminalTab(panel));
    for (const panel of panels) held.add(panel);
    if (tab.id === shown) continue;
    const kept = panels.filter(
      (panel) =>
        previous.arrived.get(tab.id)?.has(panel) === true ||
        (sameSession && !previous.held.has(panel) && !placedHere.has(panel)),
    );
    if (kept.length > 0) arrived.set(tab.id, new Set(kept));
  }
  return { session, held, arrived };
}

/** The marks once `tab` is shown, also with no live layout. The same object when nothing changes. */
export function withoutTabMarks(marks: LayoutTabMarks, tab: string): LayoutTabMarks {
  if (!marks.arrived.has(tab)) return marks;
  const arrived = new Map(marks.arrived);
  arrived.delete(tab);
  return { ...marks, arrived };
}

/** The tabs marked "new": those where a panel an agent made has arrived. */
export function markedTabs(marks: LayoutTabMarks, list: PanelList | null): ReadonlySet<string> {
  const byAgent = new Set(
    (list?.panels ?? []).filter((panel) => panel.createdBy?.type === 'agent').map((panel) => panel.id),
  );
  return new Set(
    [...marks.arrived].filter(([, panels]) => [...panels].some((panel) => byAgent.has(panel))).map(([tab]) => tab),
  );
}
