import { emptyDict } from './dict';
import type { Column, JsonObject } from './records';
import { emptyTableView, parseTableView } from './tableView';
import type { TableViewState } from './tableView';
import type { TableSort } from './tableSession';

export const PANEL_VIEW_KEY = 'view';
export const PANEL_VIEW_VERSION = 1;
/** A stored entry longer than this is stored without places, then without filters, then not at all. */
export const PANEL_VIEW_MAX_CHARS = 16_384;
export const QUERY_MAX_CHARS = 1_024;
export const ROW_KEY_MAX_CHARS = 512;
/** The native records table's site; no View node path is this. */
export const NATIVE_SITE = 'records';

/** The row being read in a table or list, and where it sat in the viewport. */
export interface RowPlace {
  /** Null when the row has no stable key. */
  key: string | null;
  /** Position among the shown rows. */
  index: number;
  /** Pixels from the top of the rows' viewport to the row's top; negative when it starts above. */
  offset: number;
  /** Horizontal pixels; 0 for a list. */
  left: number;
  /** It was read with the scroll at the very top, which asks for whatever is newest there. */
  top?: true;
  /** The keys of the rows as then shown. Kept in memory only, never stored. */
  order?: readonly (string | null)[];
}

/** What one table or list of a panel keeps. */
export interface SiteView {
  view: TableViewState;
  sort: TableSort | null;
  query: string;
  place: RowPlace | null;
  /** The user has scrolled, pressed, clicked, sorted or filtered it. */
  moved: boolean;
}

/** Listed pages still coming or the session isn't live | unloaded pages exist | everything is loaded. */
export type Pending = 'arriving' | 'more' | null;

export interface SiteAccess {
  /** This run's parts over the stored ones. */
  read(): SiteView | undefined;
  write(next: SiteView, columns: readonly Column[] | null): void;
  /** It has a place it has not come back to. */
  returning(): boolean;
  /** Was returning since the mount or the last reset, and is back. */
  returned(): boolean;
  back(): void;
  /** Its drawing lost its height. */
  leave(): void;
  pending(): Pending;
}

export function emptySite(): SiteView {
  return { view: emptyTableView(), sort: null, query: '', place: null, moved: false };
}

/** A site and the table entry to store for it (`serializeTableView`), null for none. */
interface StoredSite {
  site: SiteView;
  table: JsonObject | null;
}

function isObject(value: unknown): value is JsonObject {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function finite(value: unknown): number {
  return typeof value === 'number' && Number.isFinite(value) ? Math.round(value) : 0;
}

function parsePlace(value: unknown): RowPlace | null {
  if (!isObject(value)) return null;
  const { key, index, offset, left } = value;
  if (typeof index !== 'number' || !Number.isInteger(index) || index < 0) return null;
  return {
    key: typeof key === 'string' ? key : null, index, offset: finite(offset), left: finite(left),
    ...(value.top === true ? { top: true as const } : {}),
  };
}

function parseSort(value: unknown): TableSort | null {
  return isObject(value) && typeof value.id === 'string'
    ? { id: value.id, descending: value.descending === true }
    : null;
}

/** Reads a stored entry. Junk, and another version, read as nothing; a bad field drops alone. */
export function parsePanelView(stored: unknown): { kind: string | null; sites: Map<string, StoredSite> } | null {
  if (!isObject(stored) || stored.version !== PANEL_VIEW_VERSION) return null;
  const sites = new Map<string, StoredSite>();
  for (const [path, raw] of Object.entries(isObject(stored.sites) ? stored.sites : {})) {
    if (!isObject(raw)) continue;
    const table = isObject(raw.table) ? raw.table : null;
    const place = parsePlace(raw.place);
    const site = {
      view: parseTableView(table),
      sort: parseSort(raw.sort),
      query: typeof raw.query === 'string' ? raw.query : '',
      place,
      moved: place !== null,
    };
    sites.set(path, { site, table });
  }
  return { kind: typeof stored.kind === 'string' ? stored.kind : null, sites };
}

function storedPlace({ key, index, offset, left, top }: RowPlace): JsonObject {
  const place: JsonObject = { index, offset: Math.round(offset), left: Math.round(left), ...(top ? { top } : {}) };
  return key === null || key.length > ROW_KEY_MAX_CHARS ? place : { key, ...place };
}

/**
 * The entry to store for a panel's sites: nothing that is the default, and no site inside a list
 * item, whose path names a row by its position. It is null when there is nothing to say, and when
 * the entry is over `PANEL_VIEW_MAX_CHARS` even without places and filters.
 */
export function serializePanelView(kind: string | null, sites: ReadonlyMap<string, StoredSite>): JsonObject | null {
  const parts = emptyDict<JsonObject>();
  for (const [path, { site, table }] of sites) {
    if (path.includes('/items/')) continue;
    const part: JsonObject = {};
    if (table !== null) part.table = table;
    if (site.sort !== null) part.sort = { id: site.sort.id, descending: site.sort.descending };
    if (site.query !== '' && site.query.length <= QUERY_MAX_CHARS) part.query = site.query;
    if (site.moved && site.place !== null) part.place = storedPlace(site.place);
    parts[path] = part;
  }
  const entry = (): JsonObject | null => {
    for (const [path, part] of Object.entries(parts)) {
      if (Object.keys(part).length === 0) delete parts[path];
    }
    return Object.keys(parts).length === 0 ? null : { version: PANEL_VIEW_VERSION, kind, sites: parts };
  };
  const fits = (value: JsonObject | null): boolean =>
    value === null || JSON.stringify(value).length <= PANEL_VIEW_MAX_CHARS;
  let out = entry();
  if (fits(out)) return out;
  for (const part of Object.values(parts)) delete part.place;
  out = entry();
  if (fits(out)) return out;
  for (const part of Object.values(parts)) {
    delete part.query;
    if (!isObject(part.table)) continue;
    const { filters: _filters, ...table } = part.table;
    // A table entry left with its version alone says nothing.
    if (Object.keys(table).length > 1) part.table = table;
    else delete part.table;
  }
  out = entry();
  return fits(out) ? out : null;
}

/**
 * Which drawn row to put at the place's offset: its own, else the nearest surviving row below it in
 * the old order, else the nearest above, else the one at its index. Null means wait: the row may be
 * on a page that is not here yet. A drawing `returning` to a place read at the very top goes to the
 * top (`top`), whatever row is first by now.
 */
export function resolvePlace(
  place: RowPlace,
  keys: readonly (string | null)[],
  pending: Pending,
  returning = false,
): { index: number; by: 'key' | 'near' | 'index' | 'top' } | null {
  if (returning && place.top && keys.length > 0) return { index: 0, by: 'top' };
  const own = place.key === null ? -1 : keys.indexOf(place.key);
  if (own >= 0) return { index: own, by: 'key' };
  if (keys.length === 0 || pending === 'arriving') return null;
  if (pending === 'more') {
    return place.key === null && place.index < keys.length ? { index: place.index, by: 'index' } : null;
  }
  if (place.order !== undefined) {
    const positions = new Map(keys.map((key, index) => [key, index]));
    const below = place.order.slice(place.index + 1);
    const above = place.order.slice(0, place.index).reverse();
    for (const key of [...below, ...above]) {
      const index = key === null ? undefined : positions.get(key);
      if (index !== undefined) return { index, by: 'near' };
    }
  }
  return { index: Math.min(place.index, keys.length - 1), by: 'index' };
}

/**
 * A position read with no act of the user's is at the very top, or not, as the one the user made
 * was: rows a refresh adds above the row being read don't take the user off the top.
 */
export function withKeptTop(next: RowPlace | null, kept: SiteView | undefined): RowPlace | null {
  if (next === null || !kept?.moved || kept.place === null) return next;
  const { top: _top, ...place } = next;
  return kept.place.top ? { ...place, top: true } : place;
}

/** What a drawing still owes a selection whose row it has not shown. It goes with the drawing. */
export interface PendingReveal {
  /** A returning table or list reveals it once its row is drawn. */
  wanted: boolean;
  /** It is a new selection, so where it is revealed is where the user then reads. */
  fresh: boolean;
}

/**
 * What a change of the held selection does to a table or list that keeps a position. One returning
 * to it reveals only a `chosen` value, a new one the app didn't send again, and keeps wanting it
 * until its row is drawn. `quiet` reveals nothing: so is one that is back, for the value sent again
 * or, with the value it had, when it is shown again.
 */
export function selectionReveal(
  pending: PendingReveal,
  { returning, returned, appeared, chosen, resent, shownAgain }: {
    returning: boolean; returned: boolean; appeared: boolean; chosen: boolean; resent: boolean; shownAgain: boolean;
  },
): PendingReveal & { quiet: boolean } {
  const wanted = appeared || !returning ? returning && chosen : pending.wanted;
  return {
    wanted,
    fresh: appeared ? chosen : pending.fresh,
    quiet: !wanted && (returning || (returned && (appeared ? resent : shownAgain))),
  };
}

/**
 * Who moved a scroller from where its drawing last put it (`seen`): nobody (within a pixel), the
 * browser clamping it to a shorter content, or the user.
 */
export function scrollCause(
  seen: { top: number; left: number },
  now: { top: number; left: number; maxTop: number; maxLeft: number },
): 'same' | 'clamp' | 'user' {
  const axis = (was: number, is: number, max: number): 'same' | 'clamp' | 'user' => {
    if (Math.abs(is - was) <= 1) return 'same';
    return is < was && Math.abs(is - max) <= 1 ? 'clamp' : 'user';
  };
  const causes = [axis(seen.top, now.top, now.maxTop), axis(seen.left, now.left, now.maxLeft)];
  if (causes.includes('user')) return 'user';
  return causes.includes('clamp') ? 'clamp' : 'same';
}
