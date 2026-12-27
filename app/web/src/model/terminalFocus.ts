import type { Dict } from './dict';
import type { TermId } from './ids';
import { type LayoutNode, layoutTiles, shownPanel } from './layout';
import { type TerminalTabsContext, terminalTabEntry } from './terminalTabs';

/** A terminal as one tile shows it: where a user action's focus request puts the keyboard focus (#295). */
export interface TerminalFocusTarget {
  tile: string;
  terminal: TermId;
}

/**
 * Where selecting a space puts the keyboard focus (#295): the terminal its focused tile shows, from
 * the follow-active tab or a pinned terminal tab. `'wait'` while that tile's pinned tab waits for
 * the host's first terminal list; null when the tile shows no terminal: no tab, another panel, no
 * active terminal, the Tracker, the web pages, or a terminal tab that is missing or gone.
 */
export function spaceFocusTarget(
  root: LayoutNode,
  focusedTile: string,
  activeTabs: Readonly<Dict<string>>,
  ctx: TerminalTabsContext,
): TerminalFocusTarget | 'wait' | null {
  const tile = layoutTiles(root).get(focusedTile);
  if (tile === undefined) return null;
  const tab = shownPanel({ id: focusedTile, ...tile }, activeTabs);
  const entry = tab === null ? null : terminalTabEntry(tab, ctx);
  if (entry === null) return null;
  switch (entry.kind) {
    case 'pending':
      return 'wait';
    case 'follow-active':
    case 'pinned':
      return entry.terminal === null ? null : { tile: focusedTile, terminal: entry.terminal.id };
    case 'tracker':
    case 'web':
    case 'unknown':
    case 'gone':
      return null;
  }
}
