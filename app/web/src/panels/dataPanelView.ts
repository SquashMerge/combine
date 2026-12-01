import type { GlyphShape } from '../model/glyphs';
import type { MarkedText } from '../model/markedText';
import type { PanelEntry, PanelSummary, PluginPanel, ResultAnnouncement } from '../model/panels';
import { isStale, partialNotice, showingFirst, updatedAgo, viewKind } from '../model/records';
import type { DataState } from './dataPanelMachine';
import { viewMarked, viewState } from './viewPanelMachine';

export type DataViewState =
  | 'missing'
  | 'skipped'
  | 'loading'
  | 'untrusted'
  | 'missing-plugin'
  | 'failed'
  | 'current'
  | 'stale'
  | 'last-run-failed'
  | 'dropped'
  | 'fetch-failed'
  | 'render-failed';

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
}

/** The `error.code`s of a plugin panel whose plugin this host can't run. */
export const MISSING_PLUGIN_CODES: readonly string[] = ['plugin_missing', 'plugin_wrong_major', 'unknown_panel_type'];

/**
 * The most records a table result holds. Only a static records panel uses it: it has no
 * announcement, so no `records_capped` from the daemon. A plugin panel's notice follows the wire.
 */
export const TABLE_RECORD_CAP = 1_000;

const UNTRUSTED_COPY = "This panel's loader isn't approved on this host.";
const DROPPED_COPY = 'The result was dropped to save memory; it comes back at the next refresh.';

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
    ...overrides,
  };
}

const LOADING: Partial<DataView> = { glyph: 'half-ring', word: 'Loading…' };

/** `announcement` is a plugin panel's, whose `recordsCapped` decides the "showing first" line; null for a static panel. */
function noticesOf(state: DataState, announcement: ResultAnnouncement | null): string[] {
  const { meta } = state;
  if (meta === null) return [];
  const notices: string[] = [];
  const partial = partialNotice(meta.errors);
  if (partial !== null) notices.push(partial);
  if (announcement !== null) {
    if (announcement.recordsCapped) notices.push(showingFirst(announcement.records));
  } else if (viewKind(meta.recordType) === 'table' && meta.records === TABLE_RECORD_CAP) {
    notices.push(showingFirst(TABLE_RECORD_CAP));
  }
  return notices;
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
  switch (viewState(state.view, entry)) {
    case 'rendered':
      return base('current', {
        glyph: 'check',
        word: 'Current',
        detail: age(state.meta?.asOf ?? null, nowMs),
        content: true,
        notices: noticesOf(state, null),
      });
    case 'render_failed':
      return failure('render-failed');
    case 'failed':
      return failure('failed');
    case 'fetch_failed':
      return failure('fetch-failed');
    default: {
      const shown = state.view.shown?.status === 'rendered';
      return base('loading', { ...LOADING, content: shown, notices: shown ? noticesOf(state, null) : [] });
    }
  }
}

function pluginView(
  state: DataState,
  summary: PanelSummary,
  plugin: PluginPanel,
  nowMs: number,
): DataView {
  const shown = state.plugin.shown;
  const { announcement } = plugin;
  const drawn = state.plugin.visible;
  const message = summary.error?.message ?? null;
  if (summary.state === 'untrusted') {
    return base('untrusted', {
      glyph: 'bang',
      word: 'Untrusted',
      lines: [{ text: UNTRUSTED_COPY, alert: false }],
      reviewable: true,
    });
  }
  if (summary.state === 'failed') {
    const code = summary.error?.code ?? '';
    if (MISSING_PLUGIN_CODES.includes(code)) {
      const lines: DataLine[] = [
        { text: ['This panel needs ', { code: plugin.reference }, ", which isn't installed on this host."], alert: false },
      ];
      if (message !== null) lines.push({ text: message, alert: true });
      return base('missing-plugin', { glyph: 'square', word: 'Plugin missing', lines });
    }
    if (announcement !== null && drawn) {
      return base('last-run-failed', {
        glyph: 'cross',
        word: 'Last run failed',
        lines: [{ text: `Couldn't refresh: ${message ?? 'the last run failed'}`, alert: true }],
        greyed: true,
        content: true,
        notices: noticesOf(state, announcement),
      });
    }
    return base('failed', {
      glyph: 'cross',
      word: 'Failed',
      lines: message === null ? [] : [{ text: message, alert: true }],
    });
  }
  if (announcement === null) return base('loading', LOADING);
  const { failed, gone } = state.plugin;
  if (!drawn) {
    if (shown !== null && !shown.ok) {
      return base('render-failed', {
        glyph: 'cross',
        word: 'Failed',
        lines: [{ text: `Couldn't draw this panel: ${shown.message ?? ''}`, alert: true }],
      });
    }
    if (failed !== null && failed.resultId === announcement.resultId) {
      return base('fetch-failed', {
        glyph: 'cross',
        word: 'Failed',
        lines: [{ text: `Couldn't load the result: ${failed.message}`, alert: true }],
      });
    }
    if (gone === announcement.resultId) {
      return base('dropped', { lines: [{ text: DROPPED_COPY, alert: false }] });
    }
    return base('loading', LOADING);
  }
  const stale = isStale(announcement.mark, plugin.refresh?.intervalSecs ?? null, announcement.asOfMs, nowMs);
  const common = { content: true, notices: noticesOf(state, announcement) };
  const ago = `· ${updatedAgo(announcement.asOfMs, nowMs)}`;
  if (stale) return base('stale', { glyph: 'dashed-ring', word: 'Stale', detail: ago, ...common });
  return base('current', { glyph: 'check', word: 'Current', detail: ago, ...common });
}

/** Maps the machine's state and the panel's list entry to what the data panel draws. */
export function dataView(state: DataState, entry: PanelEntry, id: string, nowMs: number): DataView {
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
        : pluginView(state, entry.summary, plugin, nowMs);
    }
  }
}
