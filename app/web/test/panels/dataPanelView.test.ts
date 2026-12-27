import { describe, expect, it } from 'vitest';
import { plainText } from '../../src/model/markedText';
import { type DataState, type Input, decide, initialState } from '../../src/panels/dataPanelMachine';
import { dataView } from '../../src/panels/dataPanelView';
import type { DecimalU64 } from '../../src/model/ids';
import type {
  PanelContent,
  PanelEntry,
  PanelResultContent,
  PanelState,
  PanelSummary,
  PluginPanel,
  ResultAnnouncement,
} from '../../src/model/panels';
import { parseDescriptor, parseResult } from '../../src/model/records';
import { drawnFirstPage, drive, effectsOf, issue, pageContent, pagedEntry, pagedSummary } from '../fixtures/paging';

const NOW = Date.parse('2026-12-01T12:00:00Z');

function descriptor(recordType = 'combine/log@1') {
  const parsed = parseDescriptor({ record_type: recordType });
  if (parsed === null) throw new Error('bad descriptor');
  return parsed;
}

function logResult(count = 2, errors: unknown[] = [], recordType = 'combine/log@1') {
  const records = Array.from({ length: count }, (_, i) => ({
    at: `10:00:0${i % 10}`,
    title: `t${i}`,
    level: 'info',
    text: `line ${i}`,
  }));
  const parsed = parseResult({ type: recordType, records, errors, as_of: new Date(NOW - 5_000).toISOString() });
  if (parsed === null) throw new Error('bad result');
  return parsed;
}

function announcement(resultId: string, overrides: Partial<ResultAnnouncement> = {}): ResultAnnouncement {
  return {
    resultId: resultId as DecimalU64,
    generation: '1' as DecimalU64,
    descriptorHash: 'h',
    recordType: 'combine/log@1',
    bytes: 10,
    records: 2,
    errors: 0,
    recordsCapped: false,
    asOfMs: NOW - 5_000,
    finishedMs: NOW - 5_000,
    mark: 'current',
    ...overrides,
  };
}

function pluginSummary(
  resultId: string | null,
  options: {
    state?: PanelState;
    error?: PanelSummary['error'];
    plugin?: Partial<PluginPanel>;
    announce?: Partial<ResultAnnouncement>;
  } = {},
): PanelSummary {
  return {
    id: 'p',
    title: null,
    renderer: 'records',
    revision: '1' as DecimalU64,
    state: options.state ?? 'validated',
    error: options.error ?? null,
    createdBy: null,
    lifetime: 'persistent',
    plugin: {
      reference: 'jira@1/log',
      kind: null,
      refresh: { policy: 'interval', intervalSecs: 60 },
      manifestHash: 'abc',
      announcement: resultId === null ? null : announcement(resultId, options.announce),
      ...options.plugin,
    },
  };
}

function pluginEntry(resultId: string | null, options: Parameters<typeof pluginSummary>[1] = {}): PanelEntry {
  return { kind: 'listed', summary: pluginSummary(resultId, options) };
}

function resultContent(
  resultId: string,
  count = 2,
  errors: unknown[] = [],
  recordType = 'combine/log@1',
): PanelResultContent {
  return {
    space: '/work',
    panel: 'p',
    resultId: resultId as DecimalU64,
    descriptorHash: 'h',
    kindHash: null,
    descriptor: descriptor(recordType),
    result: logResult(count, errors, recordType),
    appended: '0' as DecimalU64,
    linesDropped: '0' as DecimalU64,
  };
}

function staticSummary(revision: string, overrides: Partial<PanelSummary> = {}): PanelSummary {
  return {
    id: 'p',
    title: null,
    renderer: 'records',
    revision: revision as DecimalU64,
    state: 'validated',
    error: null,
    createdBy: { type: 'agent', slot: null },
    lifetime: 'scratch',
    plugin: null,
    ...overrides,
  };
}

function staticContent(revision: string): PanelContent {
  return {
    space: '/work',
    id: 'p',
    revision: revision as DecimalU64,
    renderer: 'records',
    source: '',
    state: 'validated',
    error: null,
    descriptor: descriptor(),
    result: logResult(),
  };
}


function drawn(
  entry: Parameters<typeof pluginEntry>,
  count = 2,
  errors: unknown[] = [],
  recordType = 'combine/log@1',
): DataState {
  let state = initialState();
  const step = (input: Input) => {
    const decision = decide(state, input);
    state = decision.state;
    return decision;
  };
  const synced = pluginEntry(...entry);
  step({ kind: 'sync', entry: synced, session: 1, connected: true, focused: false });
  step({ kind: 'fetched', token: 1, content: resultContent('5', count, errors, recordType) });
  step({ kind: 'rendered', token: 2, outcome: { ok: true, fragment: document.createDocumentFragment() } });
  return state;
}

const view = (state: DataState, entry: ReturnType<typeof pluginEntry>, now = NOW) =>
  dataView(state, entry, 'p', now);
const text = (lines: ReturnType<typeof view>['lines']) => lines.map((line) => plainText(line.text));

describe('dataView', () => {
  it('loading: a half-ring and Loading…', () => {
    const entry = pluginEntry('5');
    const v = view(initialState(), entry);
    expect([v.state, v.glyph, v.word]).toEqual(['loading', 'half-ring', 'Loading…']);
    expect(view(initialState(), { kind: 'loading' }).state).toBe('loading');
  });

  it('untrusted: a bang, the copy and the review button', () => {
    const v = view(initialState(), pluginEntry(null, { state: 'untrusted' }));
    expect([v.state, v.glyph, v.word, v.reviewable]).toEqual(['untrusted', 'bang', 'Needs your approval', true]);
    expect(text(v.lines)).toEqual(["This panel won't run until you approve it."]);
  });

  it.each(['plugin_missing', 'plugin_wrong_major', 'unknown_panel_type'])('missing plugin: %s', (code) => {
    const entry = pluginEntry(null, {
      state: 'failed',
      error: { code, message: 'no such plugin', line: null, column: null, snippet: null },
    });
    const v = view(initialState(), entry);
    expect([v.state, v.glyph, v.word]).toEqual(['missing-plugin', 'square', 'Plugin missing']);
    expect(text(v.lines)).toEqual([
      "This panel needs jira@1/log, which isn't installed on this host.",
      'no such plugin',
    ]);
  });

  it('failed: a cross and the daemon message', () => {
    const entry = pluginEntry(null, {
      state: 'failed',
      error: { code: 'loader_error', message: 'the loader threw', line: null, column: null, snippet: null },
    });
    const v = view(initialState(), entry);
    expect([v.state, v.glyph, v.word]).toEqual(['failed', 'cross', 'Failed']);
    expect(text(v.lines)).toEqual(['the loader threw']);
  });

  it('current: a check and the age', () => {
    const entry = pluginEntry('5');
    const v = view(drawn(['5']), entry);
    expect([v.state, v.glyph, v.word, v.detail, v.content, v.greyed]).toEqual([
      'current',
      'check',
      'Current',
      '· updated just now',
      true,
      false,
    ]);
    expect(view(drawn(['5']), entry, NOW + 3 * 60_000).detail).toBe('· updated 3 min ago');
  });

  it('stale once the interval and its grace have passed, and the age keeps counting', () => {
    const entry = pluginEntry('5');
    const v = view(drawn(['5']), entry, NOW + 2 * 60_000);
    expect([v.state, v.glyph, v.word, v.detail]).toEqual(['stale', 'dashed-ring', 'Stale', '· updated 2 min ago']);
  });

  it('still current while the next run of a 60 s panel is due, pulled and drawn: stale from 90 s after it finished', () => {
    const finished = NOW - 5_000;
    const entry = pluginEntry('5', { announce: { asOfMs: finished - 2_000, finishedMs: finished } });
    const state = drawn(['5', { announce: { asOfMs: finished - 2_000, finishedMs: finished } }]);
    expect(view(state, entry, finished + 60_000).state).toBe('current');
    expect(view(state, entry, finished + 89_999).state).toBe('current');
    expect(view(state, entry, finished + 90_000).state).toBe('stale');
  });

  it('a manual panel is never stale by age', () => {
    const entry = pluginEntry('5', { plugin: { refresh: { policy: 'manual', intervalSecs: null } } });
    expect(view(drawn(['5']), entry, NOW + 86_400_000).state).toBe('current');
  });

  it('a_young_selection_stale_draw_is_stale_without_an_interval_but_interval_only_staleness_keeps_its_grace', () => {
    const cached = {
      plugin: { refresh: { policy: 'manual' as const, intervalSecs: null } },
      announce: { targetGeneration: '3' as DecimalU64, mark: 'stale' as const, freshPublication: false },
    };
    const state = drawn(['5', cached]);
    const stale = view(state, pluginEntry('5', cached));
    expect([stale.state, stale.glyph, stale.word, stale.content]).toEqual(['stale', 'dashed-ring', 'Stale', true]);
    expect(view(state, pluginEntry('5', {
      ...cached,
      state: 'failed',
      error: { code: 'loader_error', message: 'refresh failed', line: null, column: null, snippet: null },
      announce: { ...cached.announce, mark: 'failed' },
    })).state).toBe('last-run-failed');

    const finished = NOW - 5_000;
    const current = drawn(['5', {
      announce: { targetGeneration: '1' as DecimalU64, freshPublication: true },
    }]);
    // Both announcements retain the original draw under a newer target generation.
    const refreshing = {
      announce: { targetGeneration: '2' as DecimalU64, freshPublication: false },
    };
    const interval = pluginEntry('5', refreshing);
    const withinGrace = view(current, interval, finished + 89_999);
    expect([withinGrace.state, withinGrace.word]).toEqual(['current', 'Current']);
    const changed = view(current, pluginEntry('5', {
      announce: { ...refreshing.announce, mark: 'stale' },
    }), finished + 60_000);
    expect([changed.state, changed.word]).toEqual(['stale', 'Stale']);
    expect(view(current, interval, finished + 90_000).state).toBe('stale');
  });

  it('last run failed: the last good result stays, greyed', () => {
    const base = drawn(['5']);
    const entry = pluginEntry('5', {
      state: 'failed',
      error: { code: 'loader_error', message: 'the loader threw', line: null, column: null, snippet: null },
      announce: { mark: 'failed' },
    });
    const v = view(base, entry);
    expect([v.state, v.glyph, v.word, v.greyed, v.content]).toEqual(['last-run-failed', 'cross', 'Last run failed', true, true]);
    expect(text(v.lines)).toEqual(["Couldn't refresh: the loader threw"]);
  });

  const KIND_MESSAGE = "This panel fills acme@1/x, which isn't installed on this host: the plugin acme isn't installed";
  const kindMissing = {
    code: 'kind_missing',
    message: KIND_MESSAGE,
    line: null,
    column: null,
    snippet: null,
  };

  it('kind missing keeps the last result greyed', () => {
    const entry = pluginEntry('5', { state: 'failed', error: kindMissing, announce: { mark: 'failed' } });
    const v = view(drawn(['5']), entry);
    expect([v.state, v.glyph, v.word, v.greyed, v.content]).toEqual(['kind-missing', 'square', 'Kind missing', true, true]);
    expect(v.lines).toEqual([{ text: KIND_MESSAGE, alert: false }]);
  });

  it('kind missing with nothing drawn shows the word and the message', () => {
    const v = view(initialState(), pluginEntry(null, { state: 'failed', error: kindMissing }));
    expect([v.state, v.glyph, v.word, v.greyed, v.content]).toEqual(['kind-missing', 'square', 'Kind missing', false, false]);
    expect(v.lines).toEqual([{ text: KIND_MESSAGE, alert: false }]);
  });

  it('dropped: announced, gone, nothing drawn', () => {
    let state = initialState();
    state = decide(state, { kind: 'sync', entry: pluginEntry('5'), session: 1, connected: true, focused: false }).state;
    state = decide(state, { kind: 'fetchFailed', token: 1, message: 'x', code: 'result_gone' }).state;
    const v = view(state, pluginEntry('5'));
    expect(v.state).toBe('dropped');
    expect(text(v.lines)).toEqual(['The result was dropped to save memory; it comes back at the next refresh.']);
  });

  it('fetch-failed', () => {
    let state = initialState();
    state = decide(state, { kind: 'sync', entry: pluginEntry('5'), session: 1, connected: true, focused: false }).state;
    state = decide(state, { kind: 'fetchFailed', token: 1, message: 'timed out', code: null }).state;
    const v = view(state, pluginEntry('5'));
    expect(v.state).toBe('fetch-failed');
    expect(text(v.lines)).toEqual(["Couldn't load the result: timed out"]);
  });

  it('notices: the partial line, and the first 1,000 of a table', () => {
    const errors = [
      { source: 'jira', code: 'timeout', message: 'slow' },
      { source: 'jira', code: 'timeout', message: 'slow' },
    ];
    expect(view(drawn(['5'], 2, errors), pluginEntry('5')).notices).toEqual([
      'Some sources failed: jira (timeout). slow',
    ]);
    const capped = pluginEntry('5', { announce: { recordType: 'combine/row@1', records: 1_000, recordsCapped: true } });
    const table = drawn(['5'], 1_000, [], 'combine/row@1');
    expect(view(table, capped).notices).toEqual(['Showing the first 1,000 records.', 'Filters and sort apply to the loaded rows only.']);
    const log = drawn(['5'], 1_000);
    expect(view(log, pluginEntry('5')).notices).toEqual([]);
  });

  it("a plugin panel's 'showing first' line follows the wire's records_capped, not a client count", () => {
    const table = drawn(['5'], 1_000, [], 'combine/row@1');
    // 1,000 records drawn, but the daemon says the result wasn't capped: no line.
    const uncapped = pluginEntry('5', { announce: { recordType: 'combine/row@1', records: 1_000, recordsCapped: false } });
    expect(view(table, uncapped).notices).toEqual([]);
    // The daemon says capped: the line counts the announced records.
    const capped = pluginEntry('5', { announce: { recordType: 'combine/row@1', records: 1_000, recordsCapped: true } });
    expect(view(table, capped).notices).toEqual(['Showing the first 1,000 records.', 'Filters and sort apply to the loaded rows only.']);
    // The kept result of a failed run keeps its line.
    const failed = pluginEntry('5', {
      state: 'failed',
      error: { code: 'loader_error', message: 'boom', line: null, column: null, snippet: null },
      announce: { recordType: 'combine/row@1', records: 1_000, recordsCapped: true, mark: 'failed' },
    });
    const v = view(table, failed);
    expect(v.state).toBe('last-run-failed');
    expect(v.notices).toEqual(['Showing the first 1,000 records.', 'Filters and sort apply to the loaded rows only.']);
  });

  describe('a newer result announced while an older one is drawn', () => {
    const TEN_MIN = 10 * 60_000;
    const older = () => drawn(['5', { announce: { asOfMs: NOW - TEN_MIN, finishedMs: NOW - TEN_MIN } }], 1);
    const newer = pluginEntry('6', {
      announce: { asOfMs: NOW, records: 1_000, recordsCapped: true, recordType: 'combine/row@1' },
    });
    const pulled = (state: DataState) =>
      decide(state, { kind: 'sync', entry: newer, session: 1, connected: true, focused: false }).state;

    it('keeps the drawn result its own age, freshness and notices, and says the pull failed', () => {
      const failed = decide(pulled(older()), { kind: 'fetchFailed', token: 3, message: 'timed out', code: null }).state;
      const v = view(failed, newer);
      expect([v.state, v.word, v.detail, v.content]).toEqual(['stale', 'Stale', '· updated 10 min ago', true]);
      expect(v.notices).toEqual([]);
      expect(v.lines).toEqual([{ text: "Couldn't load the newer result: timed out", alert: true }]);
      expect(v.pending).toBe(false);
    });

    it('marks the newer one pending, with no line, while it is pulled and drawn, then describes it once drawn', () => {
      const pending = pulled(older());
      const v = view(pending, newer);
      expect([v.state, v.detail, v.notices, v.lines, v.pending]).toEqual(['stale', '· updated 10 min ago', [], [], true]);

      let state = decide(pending, { kind: 'fetched', token: 3, content: resultContent('6', 1_000, [], 'combine/row@1') }).state;
      expect([view(state, newer).lines, view(state, newer).pending]).toEqual([[], true]);
      expect(view(state, newer).detail).toBe('· updated 10 min ago');
      state = decide(state, { kind: 'rendered', token: 4, outcome: { ok: true, fragment: document.createDocumentFragment() } }).state;
      const shown = view(state, newer);
      expect([shown.state, shown.detail, shown.notices, shown.lines, shown.pending]).toEqual([
        'current',
        '· updated just now',
        ['Showing the first 1,000 records.', 'Filters and sort apply to the loaded rows only.'],
        [],
        false,
      ]);
    });

    it('keeps the drawn result when the newer one fails to draw, and says so in a line', () => {
      let state = decide(pulled(older()), { kind: 'fetched', token: 3, content: resultContent('6', 1_000, [], 'combine/row@1') }).state;
      state = decide(state, { kind: 'rendered', token: 4, outcome: { ok: false, error: { message: 'bad draw' } } }).state;
      const v = view(state, newer);
      expect([v.state, v.detail, v.content, v.pending, v.notices]).toEqual(['stale', '· updated 10 min ago', true, false, []]);
      expect(v.lines).toEqual([{ text: "Couldn't draw the newer result: bad draw", alert: true }]);
    });

    it('a failed run whose newer result is pulled stays pending in the header, with only its own line', () => {
      const entry = pluginEntry('6', {
        state: 'failed',
        error: { code: 'loader_error', message: 'boom', line: null, column: null, snippet: null },
        announce: { mark: 'failed' },
      });
      const state = decide(older(), { kind: 'sync', entry, session: 1, connected: true, focused: false }).state;
      const v = view(state, entry);
      expect([v.state, v.pending]).toEqual(['last-run-failed', true]);
      expect(text(v.lines)).toEqual(["Couldn't refresh: boom"]);
    });

    it('keeps the kept result of a failed run described by its own announcement', () => {
      const failed = decide(pulled(older()), { kind: 'fetchFailed', token: 3, message: 'timed out', code: null }).state;
      const entry = pluginEntry('6', {
        state: 'failed',
        error: { code: 'loader_error', message: 'boom', line: null, column: null, snippet: null },
        announce: { records: 1_000, recordsCapped: true, mark: 'failed' },
      });
      const v = view(failed, entry);
      expect(v.state).toBe('last-run-failed');
      expect(v.notices).toEqual([]);
      expect(text(v.lines)).toEqual(["Couldn't refresh: boom", "Couldn't load the newer result: timed out"]);
    });
  });

  it('a result_gone of an older host session is forgotten', () => {
    let state = initialState();
    state = decide(state, { kind: 'sync', entry: pluginEntry('5'), session: 1, connected: true, focused: false }).state;
    state = decide(state, { kind: 'fetchFailed', token: 1, message: 'x', code: 'result_gone' }).state;
    state = decide(state, { kind: 'sync', entry: pluginEntry('5'), session: 2, connected: true, focused: false }).state;
    expect(view(state, pluginEntry('5')).state).toBe('loading');
  });

  it('a static panel: current once drawn, with the age from as_of', () => {
    const entry = { kind: 'listed', summary: staticSummary('3') } as const;
    let state = initialState();
    state = decide(state, { kind: 'sync', entry, session: 1, connected: true, focused: false }).state;
    expect(dataView(state, entry, 'p', NOW).state).toBe('loading');
    state = decide(state, { kind: 'fetched', token: 1, content: staticContent('3') }).state;
    state = decide(state, { kind: 'rendered', token: 2, outcome: { ok: true, fragment: document.createDocumentFragment() } }).state;
    const v = dataView(state, entry, 'p', NOW);
    expect([v.state, v.word, v.detail]).toEqual(['current', 'Current', '· updated just now']);
  });

  describe('a static panel with a newer revision', () => {
    const LOADED_ROWS = 'Filters and sort apply to the loaded rows only.';

    function tableContent(revision: string, rows: number): PanelContent {
      const descriptor = parseDescriptor({
        record_type: 'combine/row@1',
        columns: [{ id: 'name', label: 'Name', type: 'text' }],
      });
      const result = parseResult({
        type: 'combine/row@1',
        records: Array.from({ length: rows }, (_, i) => ({ key: `k${i}`, cells: { name: `item ${i}` } })),
        as_of: new Date(NOW - 5_000).toISOString(),
      });
      if (descriptor === null || result === null) throw new Error('bad fixture');
      return { ...staticContent(revision), descriptor, result };
    }

    const entryOf = (revision: string): PanelEntry => ({ kind: 'listed', summary: staticSummary(revision) });

    function shown(content: PanelContent): DataState {
      let state = initialState();
      state = decide(state, { kind: 'sync', entry: entryOf('3'), session: 1, connected: true, focused: false }).state;
      state = decide(state, { kind: 'fetched', token: 1, content }).state;
      return decide(state, {
        kind: 'rendered',
        token: 2,
        outcome: { ok: true, fragment: document.createDocumentFragment() },
      }).state;
    }

    it('a_static_panel_loading_a_newer_revision_reads_current_with_its_rows', () => {
      const state = decide(shown(tableContent('3', 1_000)), {
        kind: 'sync',
        entry: entryOf('4'),
        session: 1,
        connected: true,
        focused: false,
      }).state;
      const v = dataView(state, entryOf('4'), 'p', NOW);
      expect([v.state, v.word, v.detail, v.content]).toEqual(['current', 'Current', '· updated just now', true]);
      expect(v.notices).toEqual(['Showing the first 1,000 records.', LOADED_ROWS]);
      expect([v.lines, v.pending]).toEqual([[], true]);
    });

    it('a_static_panel_whose_newer_revision_fails_to_fetch_keeps_its_rows', () => {
      let state = decide(shown(tableContent('3', 2)), {
        kind: 'sync',
        entry: entryOf('4'),
        session: 1,
        connected: true,
        focused: false,
      }).state;
      state = decide(state, { kind: 'fetchFailed', token: 3, message: 'timed out', code: null }).state;
      const v = dataView(state, entryOf('4'), 'p', NOW);
      expect([v.state, v.word, v.content, v.notices, v.pending]).toEqual(['current', 'Current', true, [], false]);
      expect(v.lines).toEqual([{ text: "Couldn't load the newer result: timed out", alert: true }]);
    });

    it('a_static_panel_whose_newer_revision_fails_to_draw_keeps_its_rows_and_says_so', () => {
      let state = decide(shown(tableContent('3', 2)), {
        kind: 'sync',
        entry: entryOf('4'),
        session: 1,
        connected: true,
        focused: false,
      }).state;
      state = decide(state, { kind: 'fetched', token: 3, content: tableContent('4', 5) }).state;
      state = decide(state, { kind: 'rendered', token: 4, outcome: { ok: false, error: { message: 'bad draw' } } }).state;
      const v = dataView(state, entryOf('4'), 'p', NOW);
      expect([v.state, v.word, v.detail, v.content, v.pending]).toEqual(['current', 'Current', '· updated just now', true, false]);
      expect(v.lines).toEqual([{ text: "Couldn't draw the newer result: bad draw", alert: true }]);
      // A still newer revision is pending over the kept rows, not Loading.
      const five = decide(state, { kind: 'sync', entry: entryOf('5'), session: 1, connected: true, focused: false }).state;
      const pending = dataView(five, entryOf('5'), 'p', NOW);
      expect([pending.state, pending.content, pending.pending, pending.lines]).toEqual(['current', true, true, []]);
    });

    it('a_static_panel_whose_first_draw_fails_says_failed_with_nothing_shown', () => {
      let state = initialState();
      state = decide(state, { kind: 'sync', entry: entryOf('3'), session: 1, connected: true, focused: false }).state;
      state = decide(state, { kind: 'fetched', token: 1, content: tableContent('3', 2) }).state;
      state = decide(state, { kind: 'rendered', token: 2, outcome: { ok: false, error: { message: 'bad draw' } } }).state;
      const v = dataView(state, entryOf('3'), 'p', NOW);
      expect([v.state, v.word, v.content]).toEqual(['render-failed', 'Failed', false]);
    });

    it('a_capped_table_says_filters_and_sort_apply_to_the_loaded_rows_only', () => {
      expect(dataView(shown(tableContent('3', 1_000)), entryOf('3'), 'p', NOW).notices).toEqual([
        'Showing the first 1,000 records.',
        LOADED_ROWS,
      ]);
      expect(dataView(shown(tableContent('3', 999)), entryOf('3'), 'p', NOW).notices).toEqual([]);
      const log = { ...staticContent('3'), result: logResult(1_000) };
      expect(dataView(shown(log), entryOf('3'), 'p', NOW).notices).toEqual([]);
    });
  });

  it('a static panel that failed validation says why', () => {
    const entry = {
      kind: 'listed',
      summary: staticSummary('3', {
        state: 'failed',
        error: { code: 'invalid_output', message: 'bad records', line: null, column: null, snippet: null },
      }),
    } as const;
    const v = dataView(initialState(), entry, 'p', NOW);
    expect([v.state, v.glyph, v.word]).toEqual(['failed', 'cross', 'Failed']);
    expect(text(v.lines)).toEqual(['Validation failed: bad records']);
  });

  it('missing and skipped panels name the ID', () => {
    expect(text(dataView(initialState(), { kind: 'missing' }, 'p', NOW).lines)).toEqual(['Panel p is missing']);
    expect(text(dataView(initialState(), { kind: 'skipped', reason: 'bad json' }, 'p', NOW).lines)).toEqual([
      "Panel p isn't loaded: bad json",
    ]);
  });

  it('offers a source review only on a failed plugin panel that names its plugin', () => {
    const target = { name: 'jira', scope: { type: 'host' } } as const;
    const line = "This plugin has a source you haven't approved on this host.";
    const failed = (sourceApproval?: typeof target) => dataView(initialState(), pluginEntry(null, {
      state: 'failed',
      error: { code: 'not_approved', message: 'no', line: null, column: null, snippet: null },
      ...(sourceApproval === undefined ? {} : { plugin: { sourceApproval } }),
    }), 'p', NOW);
    expect(failed(target).sourceApproval).toEqual(target);
    expect(text(failed(target).lines)).toEqual(['no', line]);
    expect(failed().sourceApproval).toBeNull();
    expect(text(failed().lines)).toEqual(['no']);
  });

  it('offers a source review on a failed panel that still has a result', () => {
    const target = { name: 'jira', scope: { type: 'host' } } as const;
    const entry = pluginEntry('5', {
      state: 'failed',
      error: { code: 'not_approved', message: 'no', line: null, column: null, snippet: null },
      announce: { mark: 'failed' },
      plugin: { sourceApproval: target },
    });
    const v = view(drawn(['5']), entry);
    expect([v.state, v.content]).toEqual(['last-run-failed', true]);
    expect(v.sourceApproval).toEqual(target);
    expect(text(v.lines)).toEqual(["Couldn't refresh: no", "This plugin has a source you haven't approved on this host."]);
  });
});

describe('a paged list whose later pages did not load', () => {
  const failedCatchUp = (): PanelEntry => ({
    kind: 'listed',
    summary: {
      ...pagedSummary('10'),
      state: 'failed',
      error: { code: 'later_page_failed', message: 'page 2 timed out', line: null, column: null, snippet: null },
    },
  });
  const drawnList = () => drawnFirstPage('10', pageContent('10', [issue(1)], 'c2')).state;
  const sync = (state: DataState, entry: PanelEntry) =>
    drive(state, { kind: 'sync', entry, session: 1, connected: true, focused: false });

  it('shows a failed catch-up as a load-more problem', () => {
    const entry = failedCatchUp();
    const v = dataView(sync(drawnList(), entry).state, entry, 'issues', 1_500);
    expect([v.state, v.word, v.greyed, v.content, v.retryable]).toEqual(['current', 'Current', false, true, false]);
    expect(v.lines).toEqual([{ text: "Couldn't load more: page 2 timed out", alert: true }]);
  });

  it('offers no source review for a failed catch-up', () => {
    const entry = failedCatchUp();
    if (entry.kind !== 'listed' || entry.summary.plugin == null) throw new Error('not a plugin panel');
    entry.summary.plugin.sourceApproval = { name: 'github', scope: { type: 'host' } };
    const v = dataView(sync(drawnList(), entry).state, entry, 'issues', 1_500);
    expect([v.state, v.sourceApproval]).toEqual(['current', null]);
  });

  it('shows one load-more problem at a time', () => {
    const entry = failedCatchUp();
    const asked = drive(sync(drawnList(), entry).state, { kind: 'loadMore' });
    const failed = drive(asked.state, {
      kind: 'pageRequested', token: effectsOf(asked.effects, 'requestPage')[0]!.token,
      outcome: { outcome: 'failed', code: 'loader_failed', message: 'exit 1' },
    });
    const v = dataView(failed.state, entry, 'issues', 1_500);
    expect(text(v.lines)).toEqual(["Couldn't load more: exit 1"]);
  });

  it.each([
    { name: 'a failed catch-up', loadMoreFails: false, state: 'failed' as const },
    { name: "a failed Load more's problem", loadMoreFails: true, state: 'validated' as const },
  ])("shows a replacement's missing page in place of $name", ({ loadMoreFails, state }) => {
    let before = drawnList();
    if (loadMoreFails) {
      const asked = drive(sync(before, pagedEntry('10')).state, { kind: 'loadMore' });
      before = drive(asked.state, {
        kind: 'pageRequested', token: effectsOf(asked.effects, 'requestPage')[0]!.token,
        outcome: { outcome: 'failed', code: 'loader_failed', message: 'exit 1' },
      }).state;
    }
    const entry: PanelEntry = {
      kind: 'listed',
      summary: {
        ...pagedSummary('20', ['21']),
        state,
        error: state === 'validated' ? null
          : { code: 'later_page_failed', message: 'page 2 timed out', line: null, column: null, snippet: null },
      },
    };
    const synced = sync(before, entry);
    const fetched = drive(synced.state, {
      kind: 'fetched', token: effectsOf(synced.effects, 'fetchResult')[0]!.token,
      content: pageContent('20', [issue(1)], 'd2'),
    });
    const prepared = drive(fetched.state, {
      kind: 'prepared', token: fetched.state.plugin.rendering!.token, outcome: { kind: 'view', hasTable: false },
    });
    const failed = drive(prepared.state, {
      kind: 'pageFetchFailed', token: effectsOf(prepared.effects, 'fetchPage')[0]!.token,
      code: 'result_gone', message: 'gone',
    });

    const v = dataView(failed.state, entry, 'issues', 1_500);

    expect(text(v.lines)).toEqual(["Couldn't load more: some loaded pages are no longer kept"]);
  });

  it("says why a replacement wasn't drawn, without greying the list it keeps", () => {
    const entry = pagedEntry('20', ['21']);
    const synced = sync(drawnList(), entry);
    const fetched = drive(synced.state, {
      kind: 'fetched', token: effectsOf(synced.effects, 'fetchResult')[0]!.token,
      content: pageContent('20', [issue(1)], 'd2'),
    });
    const prepared = drive(fetched.state, {
      kind: 'prepared', token: fetched.state.plugin.rendering!.token, outcome: { kind: 'view', hasTable: false },
    });
    expect(dataView(prepared.state, entry, 'issues', 1_500).pending).toBe(true);
    const failed = drive(prepared.state, {
      kind: 'pageFetchFailed', token: effectsOf(prepared.effects, 'fetchPage')[0]!.token,
      code: 'result_gone', message: 'gone',
    });
    const v = dataView(failed.state, entry, 'issues', 1_500);
    expect([v.state, v.greyed, v.content, v.pending]).toEqual(['current', false, true, false]);
    expect(text(v.lines)).toEqual(["Couldn't load more: some loaded pages are no longer kept"]);
  });
});
