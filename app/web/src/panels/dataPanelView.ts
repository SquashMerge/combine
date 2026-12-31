import { timeLabels } from '../model/chartAxis';
import type { GlyphShape } from '../model/glyphs';
import { localZone } from '../model/localZone';
import type { MarkedText } from '../model/markedText';
import type { PluginTarget } from '../model/pluginManagement';
import type { PanelEntry, PanelSummary, PluginPanel, ResultAnnouncement } from '../model/panels';
import { displayCell, isStale, partialNotice, showingFirst, updatedAgo, viewKind } from '../model/records';
import { matchesResultOffer, type DataState, type DrawnResult, type ResultMeta } from './dataPanelMachine';
import { type LaterPagesView, laterPagesOf, pagesOf } from './laterPages';
import { viewMarked, viewState } from './viewPanelMachine';

export type DataViewState =
  | 'missing'
  | 'skipped'
  | 'loading'
  | 'empty'
  | 'untrusted'
  | 'missing-plugin'
  | 'kind-missing'
  | 'failed'
  | 'current'
  | 'stale'
  | 'last-run-failed'
  | 'dropped'
  | 'fetch-failed'
  | 'render-failed';

export interface Showing {
  /** How many records are loaded. */
  count: number;
  notes: string[];
}

export interface DataLine {
  text: MarkedText;
  /** A failure is an alert; anything else a status. */
  alert: boolean;
}

export interface DataView {
  state: DataViewState;
  glyph: GlyphShape | null;
  word: string | null;
  /** What follows the word, such as `· updated 3 min ago`. */
  detail: string | null;
  lines: DataLine[];
  /** The panel offers Review and approve. */
  reviewable: boolean;
  /** The drawn result is the last good one, shown greyed. */
  greyed: boolean;
  /** The drawn result is visible. */
  content: boolean;
  /** The partial-result and "showing first" lines, as status lines. */
  notices: string[];
  /**
   * What a stream behind a chart or a table left out or lost. The status says it after the age, so the
   * content never moves for it, and in no live region: it can change every second.
   */
  streamNotice: string | null;
  /**
   * The routine paging notes among `notices` ("Showing the first N records." and, for a table, the
   * loaded-rows note) and the count they name. A table that shows the panel's status on its toolbar
   * folds them into its count, as `first N loaded`; every other notice stays a line.
   */
  showing: Showing | null;
  /**
   * A newer result or revision is being pulled or drawn while this one stays shown, never greyed for
   * it. The status says so beside the age; nothing is added above the content, so it never moves.
   */
  pending: boolean;
  /**
   * The panel's last run failed and the panel offers Retry (#425): Failed with no result offered,
   * or Last run failed over a drawn one.
   */
  retryable: boolean;
  /** The plugin whose sources a failed panel offers to review, when one of them isn't approved. */
  sourceApproval: PluginTarget | null;
}

export const SOURCE_APPROVAL_COPY = "This plugin has a source you haven't approved on this host.";

/** The `error.code`s of a plugin panel whose plugin this host can't run. */
export const MISSING_PLUGIN_CODES: readonly string[] = ['plugin_missing', 'plugin_wrong_major', 'unknown_panel_type'];

/**
 * The most records a table result holds. Only a static records panel uses it: it has no
 * announcement, so no `records_capped` from the daemon. A plugin panel's notice follows the wire.
 */
export const TABLE_RECORD_CAP = 1_000;

/**
 * The most characters of a plugin panel's error message the header shows. The daemon's
 * `empty_with_errors` summary carries the loader's first error, at most 256 characters of it, so
 * the whole summary fits; anything longer is cut with `…`.
 */
export const PLUGIN_ERROR_SHOWN_MAX = 400;

/**
 * A plugin panel's error message as the header shows it: the loader's text may ride in it, so
 * control and bidirectional formatting characters become spaces, each run of whitespace one
 * space, both ends trimmed, and it is cut to {@link PLUGIN_ERROR_SHOWN_MAX} characters.
 */
export function shownError(message: string): string {
  const line = displayCell(message).replace(/\s+/gu, ' ').trim();
  const chars = Array.from(line);
  if (chars.length <= PLUGIN_ERROR_SHOWN_MAX) return line;
  return `${chars.slice(0, PLUGIN_ERROR_SHOWN_MAX - 1).join('').trimEnd()}…`;
}

export const UNTRUSTED_COPY = "This panel won't run until you approve it.";
const DROPPED_COPY = 'The result was dropped to save memory; it comes back at the next refresh.';
/** What the status says, after a `·`, while a newer result or revision is pulled or drawn. */
export const PENDING_COPY = 'loading newer…';
/** What the status says, after a `·`, while a Retry is sent or its run may still be going. */
export const RETRYING_COPY = 'retrying…';
export const LOADED_ROWS_COPY = 'Filters and sort apply to the loaded rows only.';
export const PAGES_MISSING_COPY = 'Some loaded pages are no longer kept; refresh to load them again.';

function base(state: DataViewState, overrides: Partial<DataView> = {}): DataView {
  return {
    state,
    glyph: null,
    word: null,
    detail: null,
    lines: [],
    reviewable: false,
    greyed: false,
    content: false,
    notices: [],
    streamNotice: null,
    showing: null,
    pending: false,
    retryable: false,
    sourceApproval: null,
    ...overrides,
  };
}

const LOADING: Partial<DataView> = { glyph: 'half-ring', word: 'Loading…' };

/**
 * Whether `offer` names the drawn result: what Last run failed's Retry refreshes (#425). While a
 * different offer is still being pulled there is nothing to retry, so Retry is neither drawn nor
 * sent.
 */
export function drawnIsOffered(drawn: DrawnResult | null, offer: Readonly<ResultAnnouncement> | null): boolean {
  return drawn !== null && offer !== null && offer.resultId === drawn.resultId
    && offer.generation === drawn.announcement.generation
    && offer.descriptorHash === drawn.announcement.descriptorHash;
}

/**
 * The notices of the result `meta` describes. `announcement` is a plugin panel's, of that same
 * result, whose `recordsCapped` decides the "showing first" line; null for a static panel.
 */
function noticesOf(
  meta: ResultMeta | null,
  announcement: ResultAnnouncement | null,
  hasTable = meta !== null && viewKind(meta.recordType) === 'table',
  pages: LaterPagesView | null = null,
): Pick<DataView, 'notices' | 'showing'> {
  if (meta === null) return { notices: [], showing: null };
  const notices: string[] = [];
  let showing: Showing | null = null;
  const first = (count: number, table: boolean): void => {
    showing = { count, notes: table ? [showingFirst(count), LOADED_ROWS_COPY] : [showingFirst(count)] };
    notices.push(...showing.notes);
  };
  const partial = partialNotice(meta.errors);
  if (partial !== null) notices.push(partial);
  if (pages !== null) {
    if (pages.more || pages.truncated || pages.missing) {
      first(pages.loaded, pages.hasTable);
      if (pages.missing) notices.push(PAGES_MISSING_COPY);
    }
  } else if (announcement !== null && meta.more === true) {
    first(meta.records, hasTable);
  } else if (announcement !== null) {
    if (announcement.recordsCapped) first(announcement.records, hasTable);
  } else if (hasTable && meta.records === TABLE_RECORD_CAP) {
    first(TABLE_RECORD_CAP, true);
  }
  return { notices, showing };
}

function age(asOf: number | null, nowMs: number): string | null {
  return asOf === null ? null : `· ${updatedAgo(asOf, nowMs)}`;
}

function staticView(state: DataState, entry: PanelEntry, id: string, nowMs: number): DataView {
  const marked = viewMarked(state.view, entry, id);
  const failure = (kind: DataViewState): DataView =>
    base(kind, {
      glyph: 'cross',
      word: 'Failed',
      lines: marked.error === null ? [] : [{ text: marked.error, alert: true }],
    });
  // A revision that drew is on screen, and stays while a newer one is pulled, drawn or fails.
  const kept = state.view.drawn !== null;
  const shown = (overrides: Partial<DataView> = {}): DataView =>
    base('current', {
      glyph: 'check',
      word: 'Current',
      detail: age(state.meta?.asOf ?? null, nowMs),
      content: true,
      ...noticesOf(state.meta, null),
      ...overrides,
    });
  switch (viewState(state.view, entry)) {
    case 'rendered':
      return shown();
    case 'render_failed':
      if (kept) {
        return shown({
          lines: [{ text: `Couldn't draw the newer result: ${state.view.shown?.error?.message ?? ''}`, alert: true }],
        });
      }
      return failure('render-failed');
    case 'failed':
      return failure('failed');
    case 'fetch_failed':
      if (kept) {
        return shown({
          lines: [{ text: `Couldn't load the newer result: ${state.view.fetchFailed?.message ?? ''}`, alert: true }],
        });
      }
      return failure('fetch-failed');
    default:
      return kept ? shown({ pending: true }) : base('loading', LOADING);
  }
}

/**
 * A kind draw keeps the pulled result's age and notices; only its mark can change without a new
 * draw. For legacy draws, use the list metadata as before when it describes the same result.
 */
function describing(drawn: DrawnResult, announcement: ResultAnnouncement | null, session: number): ResultAnnouncement {
  const described = announcement !== null && announcement.resultId === drawn.resultId && drawn.session === session
    ? (drawn.kind === null ? announcement : { ...drawn.announcement, mark: announcement.mark })
    : drawn.announcement;
  const { live } = drawn;
  if (live === undefined || live.updatedMs === null) return described;
  // What a stream brought is newer than the run that started it.
  return {
    ...described, asOfMs: live.updatedMs, finishedMs: Math.max(described.finishedMs, live.updatedMs),
    ...(live.replaced ? { recordsCapped: false } : {}),
  };
}

/** The word of a panel whose stream has stopped. */
export const NOT_LIVE = 'Not live';

/** The one line about a chart's or a table's stream: the first of these that applies. */
function streamNotice({ live, repair, descriptor }: DrawnResult, nowMs: number): string | null {
  const standing = live?.standing ?? null;
  if (repair?.tried === true) return 'Some points are missing. Trying again.';
  if (standing === null) return null;
  const { pointsSkipped, linesDropped } = standing;
  if (pointsSkipped > 0n) {
    // The points a stream adds are in time order, so the last one is the newest.
    const x = String(live?.records.at(-1)?.x ?? '');
    const t = Date.parse(x);
    const newest = descriptor?.xAxis !== 'time' || Number.isNaN(t) ? undefined : timeLabels([{ x, t }], nowMs, localZone)[0];
    return `${pointsSkipped} ${pointsSkipped === 1n ? 'point' : 'points'} left out: older than the newest point, ${
      newest === undefined ? '' : `${newest.text}, `}or in another unit.`;
  }
  if (linesDropped > 0n) {
    return `${linesDropped} ${linesDropped === 1n ? 'line' : 'lines'} from the source couldn't be used.`;
  }
  return null;
}

/**
 * Where a newer announced result stands while an older one stays drawn: being pulled or drawn
 * (`pending`, said in the header), or failed to load (a line). Neither once it is drawn, or when
 * the daemon dropped it.
 */
function replacement(
  state: DataState,
  drawn: DrawnResult,
  announcement: ResultAnnouncement,
): Pick<DataView, 'lines' | 'pending'> {
  const { resultId } = announcement;
  const { session } = state;
  const { fetching, rendering, failed } = state.plugin;
  const same = drawn.resultId === resultId && drawn.session === session;
  if (failed !== null && matchesResultOffer(failed, announcement, session)) {
    if (failed.stage === 'pages') {
      return { lines: [{ text: `Couldn't load more: ${shownError(failed.message)}`, alert: true }], pending: false };
    }
    const what = failed.stage === 'draw' ? 'draw' : 'load';
    const result = same ? 'the result' : 'the newer result';
    return { lines: [{ text: `Couldn't ${what} ${result}: ${shownError(failed.message)}`, alert: true }], pending: false };
  }
  if (same) return { lines: [], pending: false };
  const pending =
    (fetching !== null && fetching.resultId === resultId && fetching.session === session) ||
    (rendering !== null && rendering.resultId === resultId && rendering.drawn.session === session);
  return { lines: [], pending };
}

function unshownFailure(state: DataState, announcement: ResultAnnouncement): {
  state: 'render-failed' | 'fetch-failed';
  line: DataLine;
} | null {
  const { shown, failed } = state.plugin;
  if (shown !== null && !shown.ok && matchesResultOffer(shown, announcement, state.session)) {
    return {
      state: 'render-failed',
      line: { text: `Couldn't draw this panel: ${shownError(shown.message ?? '')}`, alert: true },
    };
  }
  if (failed !== null && matchesResultOffer(failed, announcement, state.session)) {
    return {
      state: 'fetch-failed',
      line: { text: `Couldn't load the result: ${shownError(failed.message)}`, alert: true },
    };
  }
  return null;
}

function pluginView(
  state: DataState,
  summary: PanelSummary,
  plugin: PluginPanel,
  nowMs: number,
  precomputed?: LaterPagesView | null,
): DataView {
  const { announcement } = plugin;
  const { drawn } = state.plugin;
  const pages = precomputed !== undefined ? precomputed : laterPagesOf({
    drawn, announcement, pages: pagesOf(state.plugin), session: state.session, connected: state.connected,
  });
  const problem: DataLine[] = pages?.problem == null ? []
    : [{ text: `Couldn't load more: ${shownError(pages.problem.message)}`, alert: pages.problem.alert }];
  const firstFailure = announcement !== null && drawn === null ? unshownFailure(state, announcement) : null;
  const raw = summary.error?.message ?? null;
  const message = raw === null ? null : shownError(raw);
  if (summary.state === 'untrusted') {
    return base('untrusted', {
      glyph: 'bang',
      word: 'Needs your approval',
      lines: [{ text: UNTRUSTED_COPY, alert: false }],
      reviewable: true,
    });
  }
  // A background refresh that couldn't load the later pages again published nothing, so the drawn
  // result is as current as it was (#434).
  const catchUpFailed = summary.error?.code === 'later_page_failed' && announcement !== null;
  if (summary.state === 'failed' && !catchUpFailed) {
    const sourceApproval = plugin.sourceApproval ?? null;
    const unapproved: DataLine[] = sourceApproval === null ? [] : [{ text: SOURCE_APPROVAL_COPY, alert: false }];
    const code = summary.error?.code ?? '';
    if (MISSING_PLUGIN_CODES.includes(code)) {
      const lines: DataLine[] = [
        { text: ['This panel needs ', { code: plugin.reference }, ", which isn't installed on this host."], alert: false },
      ];
      if (message !== null) lines.push({ text: message, alert: true });
      return base('missing-plugin', { glyph: 'square', word: 'Plugin missing', lines });
    }
    if (code === 'kind_missing') {
      const lines: DataLine[] = message === null ? [] : [{ text: message, alert: false }];
      if (announcement !== null && drawn !== null) {
        const described = describing(drawn, announcement, state.session);
        const newer = replacement(state, drawn, announcement);
        return base('kind-missing', {
          glyph: 'square',
          word: 'Kind missing',
          detail: `· ${updatedAgo(described.asOfMs, nowMs)}`,
          lines: [...lines, ...newer.lines],
          pending: newer.pending,
          greyed: true,
          content: true,
          ...noticesOf(drawn.meta, described, drawn.hasTable, pages),
        });
      }
      if (firstFailure !== null) lines.push(firstFailure.line);
      return base('kind-missing', { glyph: 'square', word: 'Kind missing', lines });
    }
    if (announcement !== null && drawn !== null) {
      const described = describing(drawn, announcement, state.session);
      const newer = replacement(state, drawn, announcement);
      return base('last-run-failed', {
        glyph: 'cross',
        word: 'Last run failed',
        detail: drawn.kind === null ? null : `· ${updatedAgo(described.asOfMs, nowMs)}`,
        lines: [
          { text: `Couldn't refresh: ${message ?? 'the last run failed'}`, alert: true }, ...newer.lines, ...unapproved,
        ],
        sourceApproval,
        pending: newer.pending,
        greyed: true,
        content: true,
        retryable: drawnIsOffered(drawn, announcement),
        ...noticesOf(drawn.meta, described, drawn.hasTable, pages),
      });
    }
    const lines: DataLine[] = message === null ? [] : [{ text: message, alert: true }];
    if (firstFailure !== null) lines.push(firstFailure.line);
    lines.push(...unapproved);
    return base('failed', {
      glyph: 'cross',
      word: 'Failed',
      lines,
      sourceApproval,
      // With a result offered but not yet drawn, the panel is still loading it. A Retry names
      // the failed run shown, which only a loader failure has.
      retryable: announcement === null && plugin.failedGeneration !== undefined,
    });
  }
  if (announcement === null) return plugin.selectionEmpty === true
    ? base('empty', { word: 'Empty' }) : base('loading', LOADING);
  if (drawn === null) {
    if (firstFailure !== null) {
      return base(firstFailure.state, {
        glyph: 'cross',
        word: 'Failed',
        lines: [firstFailure.line],
      });
    }
    const { gone } = state.plugin;
    if (gone !== null && matchesResultOffer(gone, announcement, state.session)) {
      return base('dropped', { lines: [{ text: DROPPED_COPY, alert: false }] });
    }
    return base('loading', LOADING);
  }
  const described = describing(drawn, announcement, state.session);
  const stale = described.mark === 'stale'
    || isStale(described.mark, plugin.refresh?.intervalSecs ?? null, described.finishedMs, nowMs);
  const newer = replacement(state, drawn, announcement);
  const kindRefresh =
    drawn.kind !== null || plugin.kind != null || state.plugin.fetching?.content != null ||
    state.plugin.rendering?.drawn.kind != null || state.plugin.failed?.kindResult === true;
  // A replacement whose later pages can't be pulled leaves the drawn list as good as it was.
  const missedPages = state.plugin.failed?.stage === 'pages' && newer.lines.length > 0;
  // One "Couldn't load more" line at a time: a replacement's missing page, else the last Load
  // more's own problem, else the failed catch-up.
  const more: DataLine[] = missedPages ? [] : problem.length > 0 || !catchUpFailed ? problem
    : [{ text: `Couldn't load more: ${message ?? 'the last run failed'}`, alert: true }];
  const common = {
    content: true,
    streamNotice: streamNotice(drawn, nowMs),
    greyed: described.mark === 'failed' || (kindRefresh && !missedPages && newer.lines.length > 0),
    ...noticesOf(drawn.meta, described, drawn.hasTable, pages),
    ...newer,
  };
  const withProblem = { ...common, lines: [...common.lines, ...more] };
  const ago = `· ${updatedAgo(described.asOfMs, nowMs)}`;
  // What a stopped stream left looks like a running one's, so the word that is never cut says it.
  if (drawn.live?.standing?.live === false) {
    return base(stale ? 'stale' : 'current', { glyph: 'dashed-ring', word: NOT_LIVE, detail: ago, ...withProblem });
  }
  if (stale) return base('stale', { glyph: 'dashed-ring', word: 'Stale', detail: ago, ...withProblem });
  return base('current', { glyph: 'check', word: 'Current', detail: ago, ...withProblem });
}

/** Maps the machine's state and the panel's list entry to what the data panel draws. */
export function dataView(
  state: DataState,
  entry: PanelEntry,
  id: string,
  nowMs: number,
  pages?: LaterPagesView | null,
): DataView {
  switch (entry.kind) {
    case 'loading':
      return base('loading', LOADING);
    case 'missing':
      return base('missing', { lines: [{ text: ['Panel ', { code: id }, ' is missing'], alert: false }] });
    case 'skipped':
      return base('skipped', {
        lines: [{ text: ['Panel ', { code: id }, ` isn't loaded: ${entry.reason}`], alert: false }],
      });
    case 'listed': {
      const plugin = entry.summary.plugin ?? null;
      return plugin === null
        ? staticView(state, entry, id, nowMs)
        : pluginView(state, entry.summary, plugin, nowMs, pages);
    }
  }
}
