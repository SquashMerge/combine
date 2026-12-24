import { compareDecimalU64, type DecimalU64 } from '../model/ids';
import type { DetailRowOrigin, ResultAnnouncement } from '../model/panels';
import type { JsonObject, RecordsResult } from '../model/records';
import { resolvePointer } from '../renderers/view/binder';
import { recordCollection } from '../renderers/view/LoadMore';
import type { DrawnResult } from './dataPanelMachine';

/** How a paged kind joins its pages: `append` keeps every page, `snapshot` shows the latest alone. */
export interface KindPaging {
  mode: 'append' | 'snapshot';
  key: string;
}

/** The kind definition's `paging`, or null when it has none or it can't be followed. */
export function kindPaging(definition: JsonObject): KindPaging | null {
  const paging = definition['paging'];
  if (paging === null || typeof paging !== 'object' || Array.isArray(paging)) return null;
  const { mode, key } = paging as Record<string, unknown>;
  if (mode !== 'append' && mode !== 'snapshot') return null;
  if (typeof key !== 'string' || (key !== '' && !key.startsWith('/'))) return null;
  return { mode, key };
}

/**
 * The text of a JSON value with object keys sorted at every level and arrays kept in order, so
 * two equal values have one key. `1` and `1.0` are one key, as JSON parsing makes them one number.
 */
export function canonicalKey(value: unknown): string {
  if (Array.isArray(value)) return `[${value.map(canonicalKey).join(',')}]`;
  if (value !== null && typeof value === 'object') {
    const entries = Object.entries(value as Record<string, unknown>)
      .sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0))
      .map(([name, item]) => `${JSON.stringify(name)}:${canonicalKey(item)}`);
    return `{${entries.join(',')}}`;
  }
  return JSON.stringify(value) ?? 'null';
}

function keyOf(record: JsonObject, pointer: string): string | null {
  try {
    const value = resolvePointer(record, pointer);
    return value === undefined ? null : canonicalKey(value);
  } catch {
    return null;
  }
}

/**
 * The records the pages draw. A record whose key is already present replaces that record at its first
 * position; any other is added at the end, and one whose key resolves to nothing is added without a key.
 * `snapshot` draws the latest page alone.
 */
export function mergePages(paging: KindPaging, pages: readonly RecordsResult[]): JsonObject[] {
  return mergeRows(paging, pages).map(({ record }) => record);
}

function mergeRows(paging: KindPaging, pages: readonly RecordsResult[]) {
  const drawn = paging.mode === 'snapshot' ? pages.slice(-1) : pages;
  const merged: { record: JsonObject; key: string | null; pageIndex: number; rowIndex: number }[] = [];
  const positions = new Map<string, number>();
  drawn.forEach((page, index) => {
    const pageIndex = paging.mode === 'snapshot' ? pages.length - 1 : index;
    page.records.forEach((record, rowIndex) => {
      const key = keyOf(record, paging.key);
      const at = key === null ? undefined : positions.get(key);
      const row = { record, key, pageIndex, rowIndex };
      if (at !== undefined) {
        merged[at] = row;
      } else {
        if (key !== null) positions.set(key, merged.length);
        merged.push(row);
      }
    });
  });
  return merged;
}

/** A pulled later page. */
export interface HeldPage {
  resultId: DecimalU64;
  result: RecordsResult;
}

export interface PageOffer {
  base: DecimalU64;
  tail: DecimalU64;
  cursor: string;
}

/** The accepted watch owns this slot, not the tile drawing the panel. */
export interface PageAttempts {
  /** Watch lifetime only; the caller must check its own draw and offer. */
  isLive(): boolean;
  /** The live watch's accepted first-page offer, whether or not it has a cursor. */
  currentFirstPage(): Readonly<ResultAnnouncement> | null;
  canAuto(offer: PageOffer): boolean;
  record(offer: PageOffer): void;
}

export function createPageAttempts(
  isLive: () => boolean,
  isCurrent: (offer: PageOffer) => boolean,
  firstPage: () => Readonly<ResultAnnouncement> | null = () => null,
): PageAttempts {
  let highest: PageOffer | undefined;
  return {
    isLive,
    currentFirstPage: () => isLive() ? firstPage() : null,
    canAuto(offer) {
      if (!isLive() || !isCurrent(offer)) return false;
      if (highest === undefined) return true;
      const base = compareDecimalU64(offer.base, highest.base);
      return base > 0 || (base === 0 && compareDecimalU64(offer.tail, highest.tail) > 0 && offer.cursor !== highest.cursor);
    },
    record({ base, tail, cursor }) {
      if (!isLive()) return;
      if (highest === undefined || (compareDecimalU64(base, highest.base) || compareDecimalU64(tail, highest.tail)) > 0) {
        highest = { base, tail, cursor };
      }
    },
  };
}

/** What a paged View panel holds beyond its first page. */
export interface LaterPages {
  /** The first page these pages follow. */
  base: { resultId: DecimalU64; session: number } | null;
  /** The listed later pages of that first page, as the newest announcement naming it said. */
  announced: DecimalU64[];
  held: HeldPage[];
  /** Listed pages the daemon no longer holds. */
  gone: DecimalU64[];
  /** The target generation the pulls of the `gone` pages were sent under. */
  goneUnder?: DecimalU64 | undefined;
  /** `targetGeneration` is the one announced when the pull was sent. */
  pulling: { token: number; resultId: DecimalU64; targetGeneration?: DecimalU64 | undefined } | null;
  /** The `request_page` awaiting its answer and the accepted first-page announcement it used. */
  request: (PageOffer & { token: number; session: number; announcement: ResultAnnouncement }) | null;
  /** A page the daemon published that its announcement doesn't list yet. */
  awaiting: DecimalU64 | null;
  /** Why the last Load more didn't load; the view says it. */
  problem: { message: string; alert: boolean } | null;
}

export function initialLaterPages(): LaterPages {
  return { base: null, announced: [], held: [], gone: [], pulling: null, request: null, awaiting: null, problem: null };
}

export function pagesOf(plugin: { pages?: LaterPages }): LaterPages {
  return plugin.pages ?? initialLaterPages();
}

/** What the panel draws and says about a paged View panel's pages. */
export interface LaterPagesView {
  /** The assembled records. */
  records: JsonObject[];
  /** Each record's identity, `null` where its key resolves to nothing. */
  keys: readonly (string | null)[];
  origins: readonly DetailRowOrigin[];
  loaded: number;
  /** The cursor of the next page, when the drawn pages end with an offer. */
  offer: string | null;
  /** The last result in the drawn prefix (the first page if there is no drawn later page). */
  tail: DecimalU64;
  truncated: boolean;
  /** The drawn pages stop at a listed page the daemon no longer holds. */
  missing: boolean;
  /** The drawn pages stop at a listed page not pulled yet. */
  waiting: boolean;
  /** A newer first page is announced and not drawn: the drawn pages are frozen. */
  newer: boolean;
  control: 'more' | 'loading' | null;
  /** More records exist than are drawn. */
  more: boolean;
  hasTable: boolean;
  problem: LaterPages['problem'];
}

export function laterPagesOf(input: {
  drawn: DrawnResult | null;
  announcement: ResultAnnouncement | null;
  pages: LaterPages;
  session: number;
  connected: boolean;
}): LaterPagesView | null {
  const { drawn, announcement, pages, session, connected } = input;
  const draw = drawn?.view;
  if (drawn === null || draw == null) return null;
  const paging = kindPaging(draw.kind.definition);
  if (paging === null) return null;

  const first = draw.content.result;
  const prefix: RecordsResult[] = [first];
  const resultIds = [drawn.resultId];
  let tail = drawn.resultId;
  let missing = false;
  let waiting = false;
  for (const id of pages.announced) {
    const held = pages.held.find((page) => page.resultId === id);
    if (held !== undefined) {
      prefix.push(held.result);
      resultIds.push(held.resultId);
      tail = held.resultId;
    } else {
      if (pages.gone.includes(id)) missing = true;
      else waiting = true;
      break;
    }
  }
  const rows = mergeRows(paging, prefix);
  const records = rows.map(({ record }) => record);
  const end = prefix[prefix.length - 1]?.page ?? null;
  const truncated = end?.truncated === true;
  const offer = end !== null && !end.truncated ? end.nextCursor : null;
  const newer = announcement === null || announcement.resultId !== drawn.resultId || drawn.session !== session;
  const loading = pages.request !== null || pages.awaiting !== null || waiting;
  let control: LaterPagesView['control'] = null;
  if (connected && !newer) {
    if (loading) control = 'loading';
    else if (offer !== null && !missing) control = 'more';
  }
  return {
    records,
    keys: rows.map(({ key }) => key),
    origins: rows.map(({ pageIndex, rowIndex }) => ({
      firstResultId: drawn.resultId, rowResultId: resultIds[pageIndex]!, rowIndex,
    })),
    loaded: records.length,
    offer,
    tail,
    truncated,
    missing,
    waiting,
    newer,
    control,
    more: offer !== null || waiting || pages.awaiting !== null,
    hasTable: drawn.hasTable || recordCollection(draw.kind.definition['view'])?.node === 'table',
    problem: pages.problem,
  };
}
