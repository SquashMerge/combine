import type { HostId } from '../model/ids';
import type { ScalarValue } from '../model/panels';
import { emptySite, parsePanelView, serializePanelView } from '../model/panelView';
import type { DiffView, Pending, RowPlace, SiteAccess, SiteView } from '../model/panelView';
import type { Column, JsonObject } from '../model/records';
import { serializeTableView } from '../model/tableView';

/** What this run wrote for one site, or has saved for it, in two parts. */
interface Written {
  /** `table` is the entry to store for `view`, null for a site that has none. */
  layout?: Pick<SiteView, 'view' | 'sort' | 'query' | 'diff'> & { table: JsonObject | null };
  /** A position the user has not moved is given back only within the `mount` that wrote it. */
  position?: Pick<SiteView, 'place' | 'moved'> & { mount: symbol };
}

/** What one panel's sites keep, by each site's node path, for the kind they were drawn with. */
interface Panel {
  kind: string | null;
  /** A change to what is stored has not been serialized yet. */
  unsent: boolean;
  /** An update alone moved a place since the last entry. */
  later: boolean;
  sites: Map<string, Written>;
}

/**
 * The layout and place of every table and list drawn this run, by host and space, then panel. It
 * lives outside every drawn table and panel tile, so a newer draw of the same panel, or the panel
 * shown again, starts from it, and it wins over the stored value. A panel's entry goes when the
 * panel is removed or drawn with another kind, and all of it when the app quits.
 */
type Spaces = Map<string, Map<string, Panel>>;
const spaces: Spaces = new Map();

/** A list's rows come and go, so what the tables in them keep is bounded; the oldest written go first. */
export const ROW_SITES_MAX = 200;

const inRow = (path: string): boolean => path.includes('/items/');

const spaceKey = (hostId: HostId, space: string): string => JSON.stringify([hostId, space]);
const siteId = (kind: string | null, path: string): string => JSON.stringify([kind, path]);

/** Whether two places are the same as stored; `order` is not stored. The top is the top, whichever row is there. */
function samePlace(a: RowPlace | null, b: RowPlace | null): boolean {
  if (a === null || b === null) return a === b;
  const row = a.top === true && b.top === true
    || (a.key === b.key && a.index === b.index && a.offset === b.offset && a.top === b.top);
  return row && a.left === b.left
    && JSON.stringify(a.line) === JSON.stringify(b.line);
}

/** A native table's columns are stored apart, so its view is no part of its site. */
const layoutText = (site: SiteView, columns: readonly Column[] | null): string =>
  JSON.stringify([columns === null ? null : site.view, site.sort, site.query, site.diff ?? null]);

/** The sites of one mounted panel: what they keep, and which of them are returning to a place. */
export class PanelSites {
  /** Set by the panel as it renders. */
  pending: Pending = null;
  /** What the paths of the shown worktree's sites start with, also set by the panel. */
  scope = '';

  private mount = Symbol();
  private stored: ReturnType<typeof parsePanelView> = null;
  /** The client state has been seen, so there is a stored entry, or none. */
  private known = false;
  private readonly drawn = new Map<string, { kind: string | null; path: string; access: SiteAccess }>();
  private returningSites = new Set<string>();
  private wasReturning = new Set<string>();

  /**
   * `onChange` is told that there is something to store. `stored` is the panel's stored entry, null
   * for none, and undefined while the client state is unknown. `kept` is where this run's parts are.
   */
  constructor(
    private readonly hostId: HostId,
    private readonly space: string,
    private readonly panelId: string,
    private readonly onChange: () => void,
    stored?: unknown,
    private readonly kept: Spaces = spaces,
  ) {
    if (stored !== undefined) this.take(stored);
    this.reset();
  }

  /**
   * One object for each kind and path, so a drawing can tell another kind's site from its own. One in
   * a row isn't kept: rows come and go, and what is stored, which `drawn` is compared for, has none.
   */
  site(kind: string | null, path: string): SiteAccess {
    const id = siteId(kind, path);
    const drawn = this.drawn.get(id);
    if (drawn !== undefined) return drawn.access;
    const access: SiteAccess = {
      read: () => this.read(kind, path),
      write: (next, columns, place) => this.write(kind, path, next, columns, place),
      returning: () => this.returningSites.has(id),
      returned: () => this.wasReturning.has(id) && !this.returningSites.has(id),
      back: () => void this.returningSites.delete(id),
      leave: () => {
        if (this.hasPlace(kind, path)) this.hold(id);
      },
      pending: () => this.pending,
    };
    if (!inRow(path)) this.drawn.set(id, { kind, path, access });
    return access;
  }

  /**
   * Takes the stored entry as it is now. It never replaces what this run wrote. Returns true when
   * what a site reads changed.
   */
  seed(stored: unknown): boolean {
    if (stored === undefined) return false;
    // A change made while the client state was unknown can be stored now.
    if (this.panel()?.unsent === true) this.onChange();
    const before = this.drawnText();
    const earlier = this.stored;
    this.take(stored);
    const kind = this.stored?.kind ?? null;
    for (const [path, { site }] of this.stored?.sites ?? []) {
      if (site.place === null || this.written(kind, path)?.position?.moved === true) continue;
      const old = earlier?.kind === kind ? earlier.sites.get(path)?.site.place : undefined;
      if (!samePlace(old ?? null, site.place)) this.hold(siteId(kind, path));
    }
    return this.drawnText() !== before;
  }

  /** A position nobody moved is no longer given back: what is drawn next starts as a new one does. */
  dropUnmoved(): void {
    this.mount = Symbol();
  }

  /** Every site with a place to come back to is returning to it again. */
  reset(): void {
    this.returningSites = new Set();
    this.wasReturning = new Set();
    for (const source of [this.panel(), this.stored]) {
      for (const path of source?.sites.keys() ?? []) {
        const kind = source?.kind ?? null;
        if (this.hasPlace(kind, path)) this.hold(siteId(kind, path));
      }
    }
  }

  /**
   * The entry to store, null to remove it, or undefined when there is nothing to send: no change
   * since the last one, nothing kept for the panel, or the client state still unknown. A place that
   * an update alone moved is a change only when the panel is `leaving`.
   */
  serialize(leaving = false): JsonObject | null | undefined {
    const panel = this.panel();
    if (!this.known || panel === undefined || !(panel.unsent || (leaving && panel.later))) return undefined;
    panel.unsent = false;
    panel.later = false;
    this.keepStored(panel);
    const sites = new Map<string, { site: SiteView; table: JsonObject | null }>();
    for (const [path, { layout }] of panel.sites) {
      const site = this.read(panel.kind, path);
      if (site !== undefined) sites.set(path, { site, table: layout?.table ?? null });
    }
    return serializePanelView(panel.kind, sites, this.scope);
  }

  private take(stored: unknown): void {
    this.known = true;
    this.stored = parsePanelView(stored);
  }

  /**
   * Moves the stored parts this run has not written into its memory. A size limit may cut them
   * from the entry about to be stored, and what the sites read must not change with it.
   */
  private keepStored(panel: Panel): void {
    if (this.stored?.kind !== panel.kind) return;
    for (const [path, { site, table }] of this.stored.sites) {
      const written: Written = { ...panel.sites.get(path) };
      written.layout ??= { view: site.view, sort: site.sort, query: site.query, diff: site.diff, table };
      if (site.moved && written.position?.moved !== true) {
        written.position = { place: site.place, moved: true, mount: this.mount };
      }
      panel.sites.set(path, written);
    }
  }

  private panel(): Panel | undefined {
    return this.kept.get(spaceKey(this.hostId, this.space))?.get(this.panelId);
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
    const { view, sort, query, diff } = layout ?? emptySite();
    return {
      view, sort, query, place: position?.place ?? null, moved: position?.moved ?? false,
      ...(diff === undefined ? {} : { diff }),
    };
  }

  private write(
    kind: string | null, path: string, next: SiteView, columns: readonly Column[] | null, place?: 'now' | 'later',
  ): void {
    const waiting = this.panel();
    if (place === 'now' && waiting?.kind === kind && waiting.later) {
      waiting.later = false;
      waiting.unsent = true;
      this.onChange();
    }
    const now = this.read(kind, path) ?? emptySite();
    const layout = layoutText(next, columns) !== layoutText(now, columns);
    // A drawing the user never moved doesn't replace a place the user did, in another drawing.
    const position = (next.moved || !now.moved) && (next.moved !== now.moved || !samePlace(next.place, now.place)
      || next.place?.order !== now.place?.order);
    if (!layout && !position) return;

    const key = spaceKey(this.hostId, this.space);
    let panels = this.kept.get(key);
    if (panels === undefined) {
      panels = new Map();
      this.kept.set(key, panels);
    }
    let panel = panels.get(this.panelId);
    if (panel?.kind !== kind) {
      panel = { kind, unsent: false, later: false, sites: new Map() };
      panels.set(this.panelId, panel);
    }
    const written: Written = { ...panel.sites.get(path) };
    if (layout) {
      const table = columns === null ? null : serializeTableView(next.view, columns);
      written.layout = { view: next.view, sort: next.sort, query: next.query, diff: next.diff, table };
    }
    if (position) written.position = { place: next.place, moved: next.moved, mount: this.mount };
    if (inRow(path)) {
      panel.sites.delete(path);
      const rows = [...panel.sites.keys()].filter(inRow);
      for (const old of rows.slice(0, Math.max(0, rows.length + 1 - ROW_SITES_MAX))) {
        panel.sites.delete(old);
        this.returningSites.delete(siteId(kind, old));
        this.wasReturning.delete(siteId(kind, old));
      }
    }
    panel.sites.set(path, written);

    const changed = layout || (position && !samePlace(next.moved ? next.place : null, now.moved ? now.place : null));
    // A site inside a list item is never stored.
    if (!changed || inRow(path)) return;
    if (place === 'later' && !layout) {
      panel.later = true;
      return;
    }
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

/** What the diffs of all popups share, for every space and host, until the app quits. */
let popupDiffs: Pick<DiffView, 'wrap' | 'tree' | 'viewed'> = {};
export function forgetPopupDiffs(): void {
  popupDiffs = {};
}

/**
 * How the tables and lists of one popup were left. Nothing is stored: a diff's wrap, choice of tree and
 * viewed marks are every popup's, and the rest goes with this object, which lasts as long as the popup.
 */
export class PopupSites {
  /** Which review threads are shown whole. */
  readonly opened = new Set<string>();
  private readonly spaces: Spaces = new Map();

  /** The sites of one of its tabs, for each time the tab is drawn. */
  panel(hostId: HostId, space: string, panelId: string): PanelSites {
    return new PanelSites(hostId, space, panelId, () => undefined, null, this.spaces);
  }

  /** The tab's site for its diff, with what the popups share. */
  diff(site: SiteAccess): SiteAccess {
    return {
      ...site,
      read: () => {
        const own = site.read();
        const diff: DiffView = { ...own?.diff, ...popupDiffs };
        return Object.keys(diff).length === 0 ? own : { ...own ?? emptySite(), diff };
      },
      write: ({ diff = {}, ...next }, columns, place) => {
        const { wrap, tree, viewed, ...own } = diff;
        popupDiffs = {
          ...(wrap === undefined ? {} : { wrap }), ...(tree === undefined ? {} : { tree }),
          ...(viewed === undefined ? {} : { viewed }),
        };
        site.write(Object.keys(own).length === 0 ? next : { ...next, diff: own }, columns, place);
      },
    };
  }
}

/** A base typed into the dialog of a Local changes or a file panel, and not saved yet. */
export interface TypedBase {
  text: string;
  /** The setting's value when the dialog opened, which a save expects. */
  expected: ScalarValue | null;
}

/** It lives here so a split tile or another tab shown keeps the dialog, as they keep a comment. */
const typedBases = new Map<string, Map<string, TypedBase>>();

export const typedBase = (hostId: HostId, space: string, panelId: string): TypedBase | undefined =>
  typedBases.get(spaceKey(hostId, space))?.get(panelId);

export function keepTypedBase(hostId: HostId, space: string, panelId: string, typed: TypedBase | null): void {
  const key = spaceKey(hostId, space);
  const panels = typedBases.get(key) ?? new Map<string, TypedBase>();
  if (typed === null) panels.delete(panelId);
  else panels.set(panelId, typed);
  if (panels.size === 0) typedBases.delete(key);
  else typedBases.set(key, panels);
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
  for (const panel of [...typedBases.get(key)?.keys() ?? []]) {
    if (!keep.has(panel)) keepTypedBase(hostId, space, panel, null);
  }
  const panels = spaces.get(key);
  if (panels === undefined) return;
  for (const panel of [...panels.keys()]) if (!keep.has(panel)) panels.delete(panel);
  if (panels.size === 0) spaces.delete(key);
}
