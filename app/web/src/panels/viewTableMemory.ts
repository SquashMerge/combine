import type { HostId } from '../model/ids';
import type { ViewTableMemory, ViewTableMemoryAccess } from '../model/tableSession';

/** What one panel's View tables keep, by each table's node path, for the kind they were drawn with. */
interface PanelTables {
  kindHash: string;
  tables: Map<string, ViewTableMemory>;
}

/**
 * The layout of every kind View table drawn this session: its sort, free-text box and view state,
 * by host and space, then panel. It lives in memory only, outside every drawn table and panel
 * tile, so a newer draw of the same panel, or the panel shown again after a space switch, starts
 * from it. A panel's entry goes when the panel is removed or drawn with another kind, and all of
 * it when the app quits; keeping it across restarts is V10 #249.
 */
const spaces = new Map<string, Map<string, PanelTables>>();

const spaceKey = (hostId: HostId, space: string): string => JSON.stringify([hostId, space]);

/** Where the tables of one panel's draw with this kind keep their layout, for each table's node path. */
export function viewTableMemory(
  hostId: HostId,
  space: string,
  panelId: string,
  kindHash: string,
): (path: string) => ViewTableMemoryAccess {
  const key = spaceKey(hostId, space);
  return (path) => ({
    read() {
      const kept = spaces.get(key)?.get(panelId);
      return kept?.kindHash === kindHash ? kept.tables.get(path) : undefined;
    },
    write(memory) {
      let panels = spaces.get(key);
      if (panels === undefined) {
        panels = new Map();
        spaces.set(key, panels);
      }
      let kept = panels.get(panelId);
      if (kept?.kindHash !== kindHash) {
        kept = { kindHash, tables: new Map() };
        panels.set(panelId, kept);
      }
      kept.tables.set(path, memory);
    },
  });
}

/** Drops what the panel's tables keep, unless they were drawn with `kindHash`. */
export function forgetViewTables(hostId: HostId, space: string, panelId: string, kindHash?: string): void {
  const key = spaceKey(hostId, space);
  const panels = spaces.get(key);
  const kept = panels?.get(panelId);
  if (panels === undefined || kept === undefined || kept.kindHash === kindHash) return;
  panels.delete(panelId);
  if (panels.size === 0) spaces.delete(key);
}

/** Keeps what the tables of the space's `keep` panels keep, and drops every other panel's. */
export function keepViewTables(hostId: HostId, space: string, keep: ReadonlySet<string>): void {
  const key = spaceKey(hostId, space);
  const panels = spaces.get(key);
  if (panels === undefined) return;
  for (const panel of [...panels.keys()]) if (!keep.has(panel)) panels.delete(panel);
  if (panels.size === 0) spaces.delete(key);
}
