import type { HostId } from '../model/ids';
import { emptySite, parsePanelView, serializePanelView } from '../model/panelView';
import type { Pending, RowPlace, SiteAccess, SiteView } from '../model/panelView';
import type { Column, JsonObject } from '../model/records';
import { serializeTableView } from '../model/tableView';

/** What this run wrote for one site, in two parts. */
interface Written {
  /** `table` is the entry to store for `view`, null for a site that has none. */
  layout?: Pick<SiteView, 'view' | 'sort' | 'query'> & { table: JsonObject | null };
  /** A position the user has not moved is given back only within the `mount` that wrote it. */
  position?: Pick<SiteView, 'place' | 'moved'> & { mount: symbol };
}

/** What one panel's sites keep, by each site's node path, for the kind they were drawn with. */
interface Panel {
  kind: string | null;
  /** A change to what is stored has not been serialized yet. */
  unsent: boolean;
  sites: Map<string, Written>;
}

/**
 * The layout and place of every table and list drawn this run, by host and space, then panel. It
 * lives outside every drawn table and panel tile, so a newer draw of the same panel, or the panel
 * shown again, starts from it, and it wins over the stored value. A panel's entry goes when the
 * panel is removed or drawn with another kind, and all of it when the app quits.
 */
const spaces = new Map<string, Map<string, Panel>>();

const spaceKey = (hostId: HostId, space: string): string => JSON.stringify([hostId, space]);
const siteKey = (kind: string | null, path: string): string => JSON.stringify([kind, path]);

/** Whether two places are the same as stored; `order` is not stored. */
function samePlace(a: RowPlace | null, b: RowPlace | null): boolean {
  if (a === null || b === null) return a === b;
  return a.key === b.key && a.index === b.index && a.offset === b.offset && a.left === b.left;
}

/** A native table's columns are stored apart, so its view is no part of its site. */
const layoutText = (site: SiteView, columns: readonly Column[] | null): string =>
  JSON.stringify([columns === null ? null : site.view, site.sort, site.query]);

/** The sites of one mounted panel: what they keep, and which of them are returning to a place. */
export class PanelSites {
  /** Set by the panel as it renders. */
  pending: Pending = null;

  private readonly mount = Symbol();
  private stored: ReturnType<typeof parsePanelView> = null;
  private seeded: string | undefined;
  private readonly drawn = new Map<string, { kind: string | null; path: string }>();
  private returningSites = new Set<string>();
  private wasReturning = new Set<string>();

  /**
   * `onChange` is told that there is something to store. `stored` is the panel's stored entry, null
   * for none, and undefined while the client state is unknown.
   */
  constructor(
    private readonly hostId: HostId,
    private readonly space: string,
    private readonly panelId: string,
    private readonly onChange: () => void,
    stored?: unknown,
  ) {
    if (stored !== undefined) this.take(stored);
    this.reset();
  }

  site(kind: string | null, path: string): SiteAccess {
    const id = siteKey(kind, path);
    this.drawn.set(id, { kind, path });
    return {
      read: () => this.read(kind, path),
      write: (next, columns) => this.write(kind, path, next, columns),
      returning: () => this.returningSites.has(id),
      returned: () => this.wasReturning.has(id) && !this.returningSites.has(id),
      back: () => void this.returningSites.delete(id),
      leave: () => {
        if (this.hasPlace(kind, path)) this.hold(id);
      },
      pending: () => this.pending,
    };
  }

  /**
   * Takes the stored entry as it is now. It never replaces what this run wrote. Returns true when
   * what a site reads changed.
   */
  seed(stored: unknown): boolean {
    if (stored === undefined) return false;
    // A change made while the client state was unknown can be stored now.
    if (this.panel()?.unsent === true) this.onChange();
    if (JSON.stringify(stored) === this.seeded) return false;
    const before = this.drawnText();
    const earlier = this.stored;
    this.take(stored);
    const kind = this.stored?.kind ?? null;
    for (const [path, { site }] of this.stored?.sites ?? []) {
      if (site.place === null || this.written(kind, path)?.position?.moved === true) continue;
      const old = earlier?.kind === kind ? earlier.sites.get(path)?.site.place : undefined;
      if (!samePlace(old ?? null, site.place)) this.hold(siteKey(kind, path));
    }
    return this.drawnText() !== before;
  }

  /** Every site with a place to come back to is returning to it again. */
  reset(): void {
    this.returningSites = new Set();
    this.wasReturning = new Set();
    for (const source of [this.panel(), this.stored]) {
      for (const path of source?.sites.keys() ?? []) {
        const kind = source?.kind ?? null;
        if (this.hasPlace(kind, path)) this.hold(siteKey(kind, path));
      }
    }
  }

  /**
   * The entry to store, null to remove it, or undefined when there is nothing to send: no change
   * since the last one, nothing kept for the panel, or the client state still unknown.
   */
  serialize(): JsonObject | null | undefined {
    const panel = this.panel();
    if (this.seeded === undefined || panel === undefined || !panel.unsent) return undefined;
    panel.unsent = false;
    const kept = this.stored?.kind === panel.kind ? this.stored.sites : undefined;
    const sites = new Map(kept);
    for (const [path, { layout }] of panel.sites) {
      const site = this.read(panel.kind, path);
      if (site === undefined) continue;
      const table = layout === undefined ? (kept?.get(path)?.table ?? null) : layout.table;
      sites.set(path, { site, table });
    }
    return serializePanelView(panel.kind, sites);
  }

  private take(stored: unknown): void {
    this.seeded = JSON.stringify(stored);
    this.stored = parsePanelView(stored);
  }

  private panel(): Panel | undefined {
    return spaces.get(spaceKey(this.hostId, this.space))?.get(this.panelId);
  }

  private written(kind: string | null, path: string): Written | undefined {
    const panel = this.panel();
    return panel?.kind === kind ? panel.sites.get(path) : undefined;
  }

  private read(kind: string | null, path: string): SiteView | undefined {
    const run = this.written(kind, path);
    const kept = this.stored?.kind === kind ? this.stored.sites.get(path)?.site : undefined;
    const own = run?.position;
    const position = own?.moved === true ? own
      : kept?.moved === true ? kept
      : own?.mount === this.mount ? own
      : undefined;
    const layout = run?.layout ?? kept;
    if (layout === undefined && position === undefined) return undefined;
    const { view, sort, query } = layout ?? emptySite();
    return { view, sort, query, place: position?.place ?? null, moved: position?.moved ?? false };
  }

  private write(kind: string | null, path: string, next: SiteView, columns: readonly Column[] | null): void {
    const now = this.read(kind, path) ?? emptySite();
    const layout = layoutText(next, columns) !== layoutText(now, columns);
    const position = next.moved !== now.moved || !samePlace(next.place, now.place)
      || next.place?.order !== now.place?.order;
    if (!layout && !position) return;

    const key = spaceKey(this.hostId, this.space);
    let panels = spaces.get(key);
    if (panels === undefined) {
      panels = new Map();
      spaces.set(key, panels);
    }
    let panel = panels.get(this.panelId);
    if (panel?.kind !== kind) {
      panel = { kind, unsent: false, sites: new Map() };
      panels.set(this.panelId, panel);
    }
    const written: Written = { ...panel.sites.get(path) };
    if (layout) {
      const table = columns === null ? null : serializeTableView(next.view, columns);
      written.layout = { view: next.view, sort: next.sort, query: next.query, table };
    }
    if (position) written.position = { place: next.place, moved: next.moved, mount: this.mount };
    panel.sites.set(path, written);

    const changed = layout || !samePlace(next.moved ? next.place : null, now.moved ? now.place : null);
    // A site inside a list item is never stored.
    if (!changed || path.includes('/items/')) return;
    panel.unsent = true;
    this.onChange();
  }

  private hasPlace(kind: string | null, path: string): boolean {
    const site = this.read(kind, path);
    return site?.moved === true && site.place !== null;
  }

  private hold(id: string): void {
    this.returningSites.add(id);
    this.wasReturning.add(id);
  }

  private drawnText(): string {
    return JSON.stringify([...this.drawn.values()].map(({ kind, path }) => this.read(kind, path) ?? null));
  }
}

/** Drops what the panel's sites keep, unless they were drawn with the kind `except`. */
export function forgetPanelView(hostId: HostId, space: string, panelId: string, except?: string | null): void {
  const key = spaceKey(hostId, space);
  const panels = spaces.get(key);
  const kept = panels?.get(panelId);
  if (panels === undefined || kept === undefined || kept.kind === except) return;
  panels.delete(panelId);
  if (panels.size === 0) spaces.delete(key);
}

/** Keeps what the sites of the space's `keep` panels keep, and drops every other panel's. */
export function keepPanelViews(hostId: HostId, space: string, keep: ReadonlySet<string>): void {
  const key = spaceKey(hostId, space);
  const panels = spaces.get(key);
  if (panels === undefined) return;
  for (const panel of [...panels.keys()]) if (!keep.has(panel)) panels.delete(panel);
  if (panels.size === 0) spaces.delete(key);
}
