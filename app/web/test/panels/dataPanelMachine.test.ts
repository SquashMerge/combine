import { describe, expect, it } from 'vitest';
import {
  type DataState,
  type Effect,
  type Input,
  decide,
  initialState,
} from '../../src/panels/dataPanelMachine';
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
import { type JsonObject, parseDescriptor, parseResult } from '../../src/model/records';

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


function run(state: DataState, ...inputs: Input[]): { state: DataState; effects: Effect[] } {
  let current = state;
  const effects: Effect[] = [];
  for (const input of inputs) {
    const decision = decide(current, input);
    current = decision.state;
    effects.push(...decision.effects);
  }
  return { state: current, effects };
}

const sync = (entry: PanelEntry, session = 1, connected = true): Extract<Input, { kind: 'sync' }> => ({
  kind: 'sync',
  entry,
  session,
  connected,
  focused: false,
});

const kinds = (effects: Effect[]) => effects.map((effect) => effect.kind);

describe('a plugin panel', () => {
  it('never sends a result with an unmatched kind hash to the kindless renderer', () => {
    const first = run(
      initialState(),
      sync(pluginEntry('5')),
      { kind: 'fetched', token: 1, content: resultContent('5') },
      { kind: 'rendered', token: 2, outcome: { ok: true, fragment: document.createDocumentFragment() } },
    );
    const refresh = run(first.state, sync(pluginEntry('6', {
      plugin: { kind: { id: 'jira/issues', hash: 'cd'.repeat(32) } },
    })));
    const candidate = resultContent('6');
    const unmatched = run(refresh.state, {
      kind: 'fetched',
      token: 3,
      content: { ...candidate, kindHash: 'ab'.repeat(32) },
    });

    // The current fill differs. The exact result's own hash is the only lookup key.
    expect(unmatched.effects).toEqual([{ kind: 'fetchKind', token: 3, hash: 'ab'.repeat(32) }]);
    expect(unmatched.state.plugin.drawn).toBe(first.state.plugin.drawn);
  });

  it('fetches the announced result once, and draws it', () => {
    const first = run(initialState(), sync(pluginEntry('5')), sync(pluginEntry('5')));
    expect(first.effects).toEqual([{ kind: 'fetchResult', token: 1, resultId: '5', urgent: false }]);
    const fetched = run(first.state, { kind: 'fetched', token: 1, content: resultContent('5') });
    expect(kinds(fetched.effects)).toEqual(['render']);
    expect(fetched.state.plugin.drawn).toBeNull();
    const drawn = run(fetched.state, { kind: 'rendered', token: 2, outcome: { ok: true, fragment: document.createDocumentFragment() } });
    expect(kinds(drawn.effects)).toEqual(['show']);
    expect(drawn.state.plugin.drawn).toMatchObject({ resultId: '5', session: 1, meta: { records: 2 } });
    expect(drawn.state.plugin.drawn?.announcement.resultId).toBe('5');
    expect(run(drawn.state, sync(pluginEntry('5'))).effects).toEqual([]);
  });

  it('fetches again when the announced result differs, even while one is in flight', () => {
    const first = run(initialState(), sync(pluginEntry('5')), sync(pluginEntry('6')));
    expect(first.effects.map((e) => e.kind === 'fetchResult' && e.resultId)).toEqual(['5', '6']);
    const stale = run(first.state, { kind: 'fetched', token: 1, content: resultContent('5') });
    expect(stale.effects).toEqual([]);
    expect(stale.state.plugin.shown).toBeNull();
  });

  it('fetches again in a new host session, and not while disconnected', () => {
    const shown = run(
      initialState(),
      sync(pluginEntry('5')),
      { kind: 'fetched', token: 1, content: resultContent('5') },
    );
    expect(run(shown.state, sync(pluginEntry('5'), 2, false)).effects).toEqual([]);
    const again = run(shown.state, sync(pluginEntry('5'), 2, true));
    expect(kinds(again.effects)).toEqual(['fetchResult']);
  });

  it('waits for the next announcement after result_gone', () => {
    const gone = run(
      initialState(),
      sync(pluginEntry('5')),
      { kind: 'fetchFailed', token: 1, message: 'gone', code: 'result_gone' },
      sync(pluginEntry('5')),
    );
    expect(gone.effects.map((e) => e.kind)).toEqual(['fetchResult']);
    expect(gone.state.plugin.gone).toEqual({ resultId: '5', session: 1, announcement: announcement('5') });
    const next = run(gone.state, sync(pluginEntry('6')));
    expect(kinds(next.effects)).toEqual(['fetchResult']);
    expect(next.state.plugin.gone).toBeNull();
  });

  it('forgets result_gone in a new host session, whose IDs are new', () => {
    const gone = run(
      initialState(),
      sync(pluginEntry('5')),
      { kind: 'fetchFailed', token: 1, message: 'gone', code: 'result_gone' },
    );
    const restarted = run(gone.state, sync(pluginEntry('5'), 2));
    expect(restarted.effects).toEqual([{ kind: 'fetchResult', token: 2, resultId: '5', urgent: false }]);
    expect(restarted.state.plugin.gone).toBeNull();
  });

  it('a_gone_offer_stays_quiet_until_its_target_changes_even_when_the_result_ID_is_reused', () => {
    const original = pluginEntry('5', { announce: { targetGeneration: '1' as DecimalU64 } });
    const gone = run(initialState(), sync(original), {
      kind: 'fetchFailed', token: 1, message: 'gone', code: 'result_gone',
    });
    const unchanged = run(gone.state, sync(original), sync(pluginEntry('5', {
      announce: { targetGeneration: '1' as DecimalU64, mark: 'stale', freshPublication: false },
    })), sync(original));
    expect(unchanged.effects).toEqual([]);
    const replacement = pluginEntry('5', { announce: { targetGeneration: '3' as DecimalU64, mark: 'stale' } });
    const retry = run(unchanged.state, sync(replacement), sync(replacement));
    expect(retry.effects).toEqual([{ kind: 'fetchResult', token: 2, resultId: '5', urgent: false }]);
    expect(retry.state.plugin.gone).toBeNull();
    const stillGone = run(retry.state, {
      kind: 'fetchFailed', token: 2, message: 'gone again', code: 'result_gone',
    }, sync(replacement), sync(replacement));
    expect(stillGone.effects).toEqual([]);
    expect(stillGone.state.plugin.gone?.announcement.targetGeneration).toBe('3');
  });

  it.each(['result', 'gone', 'load failure', 'kind', 'kind failure'] as const)(
    'reconciles_the_latest_reused_offer_when_the_old_pull_settles_with_%s', (settlement) => {
      let pending = run(initialState(), sync(pluginEntry('5', {
        announce: { targetGeneration: '1' as DecimalU64 },
      }))).state;
      const oldHash = 'ab'.repeat(32);
      const nextHash = 'cd'.repeat(32);
      if (settlement === 'kind' || settlement === 'kind failure') {
        pending = run(pending, {
          kind: 'fetched', token: 1, content: { ...resultContent('5'), kindHash: oldHash },
        }).state;
      }
      const latest = pluginEntry('5', {
        announce: { targetGeneration: '5' as DecimalU64, mark: 'stale', freshPublication: false },
      });
      const replaced = run(pending, sync(pluginEntry('5', {
        announce: { targetGeneration: '3' as DecimalU64, mark: 'stale' },
      })), { ...sync(latest), focused: true });
      expect(replaced.effects).toEqual([]);
      const reply: Input = settlement === 'result'
        ? { kind: 'fetched', token: 1, content: resultContent('5') }
        : settlement === 'kind'
          ? { kind: 'kindFetched', token: 1, hash: oldHash, definition: { record: 'combine/log@1' } }
          : { kind: 'fetchFailed', token: 1, message: 'old failure', code: settlement === 'gone' ? 'result_gone' : null };
      const settled = run(replaced.state, reply);
      expect(settled.effects).toEqual([{ kind: 'fetchResult', token: 2, resultId: '5', urgent: true }]);
      expect(settled.state.plugin).toMatchObject({
        failed: null, gone: null, rendering: null,
        fetching: { token: 2, announcement: { targetGeneration: '5' } },
      });
      expect(run(settled.state, reply, sync(latest)).effects).toEqual([]);
      const pulled = run(settled.state, {
        kind: 'fetched', token: 2, content: { ...resultContent('5'), kindHash: nextHash },
      });
      expect(pulled.effects).toEqual([{ kind: 'fetchKind', token: 2, hash: nextHash }]);
      const matched = run(pulled.state, {
        kind: 'kindFetched', token: 2, hash: nextHash, definition: { record: 'combine/log@1' },
      });
      expect(matched.state.plugin.rendering?.drawn).toMatchObject({
        announcement: { targetGeneration: '5' }, kind: { hash: nextHash },
      });
    },
  );

  it.each([
    { targetGeneration: '3' as DecimalU64 },
    { generation: '2' as DecimalU64 },
    { descriptorHash: 'new-descriptor' },
  ])('a_gone_pull_fences_each_offer_identity_field_%j', (announce) => {
    const gone = run(initialState(), sync(pluginEntry('5')), {
      kind: 'fetchFailed', token: 1, message: 'gone', code: 'result_gone',
    });
    const next = run(gone.state, sync(pluginEntry('5', { announce })));
    expect(next.effects).toEqual([{ kind: 'fetchResult', token: 2, resultId: '5', urgent: false }]);
    expect(next.state.plugin.gone).toBeNull();
  });

  it('a_retained_draw_can_be_reused_but_its_stream_resync_pulls_under_the_latest_offer', () => {
    const shown = run(initialState(), sync(pluginEntry('5', {
      announce: { targetGeneration: '1' as DecimalU64 },
    })), { kind: 'fetched', token: 1, content: resultContent('5') }, {
      kind: 'rendered', token: 2, outcome: { ok: true, fragment: document.createDocumentFragment() },
    });
    const latest = pluginEntry('5', {
      announce: { targetGeneration: '3' as DecimalU64, mark: 'stale', freshPublication: false },
    });
    const reused = run(shown.state, sync(latest));
    expect(reused.effects).toEqual([]);
    expect(reused.state.plugin.drawn?.announcement.targetGeneration).toBe('1');
    const resynced = run(reused.state, { kind: 'resync' });
    expect(resynced.effects).toEqual([{ kind: 'fetchResult', token: 3, resultId: '5', urgent: false }]);
    expect(resynced.state.plugin.fetching?.announcement.targetGeneration).toBe('3');
    const pulled = run(resynced.state, { kind: 'fetched', token: 3, content: resultContent('5') });
    expect(kinds(pulled.effects)).toEqual(['render']);
    expect(pulled.state.plugin.rendering?.drawn.announcement.targetGeneration).toBe('3');
  });

  it('keeps the drawn result and what describes it while a newer one is pulled', () => {
    const drawn = run(
      initialState(),
      sync(pluginEntry('5')),
      { kind: 'fetched', token: 1, content: resultContent('5') },
      { kind: 'rendered', token: 2, outcome: { ok: true, fragment: document.createDocumentFragment() } },
    );
    const newer = run(drawn.state, sync(pluginEntry('6', { announce: { recordsCapped: true } })), {
      kind: 'fetchFailed',
      token: 3,
      message: 'boom',
      code: null,
    });
    expect(newer.state.plugin.drawn).toMatchObject({ resultId: '5', announcement: { recordsCapped: false } });
    expect(newer.state.plugin.failed).toEqual({
      resultId: '6', session: 1, message: 'boom', stage: 'load', announcement: announcement('6', { recordsCapped: true }),
    });
  });

  describe('a replacement that fails to draw', () => {
    const ok = () => ({ ok: true as const, fragment: document.createDocumentFragment() });
    const failure = { ok: false as const, error: { message: 'bad draw' } };
    /** Result 5 drawn (fetch 1, render 2), then result 6 pulled and being drawn (fetch 3, render 4). */
    const drawingSix = () =>
      run(
        initialState(),
        sync(pluginEntry('5')),
        { kind: 'fetched', token: 1, content: resultContent('5') },
        { kind: 'rendered', token: 2, outcome: ok() },
        sync(pluginEntry('6')),
        { kind: 'fetched', token: 3, content: resultContent('6', 3) },
      ).state;

    it('keeps the result on screen, shows and clears nothing, and says the newer one failed to draw', () => {
      const failed = run(drawingSix(), { kind: 'rendered', token: 4, outcome: failure });
      expect(failed.effects).toEqual([]);
      expect(failed.state.plugin.drawn).toMatchObject({ resultId: '5', meta: { records: 2 } });
      expect(failed.state.plugin.shown).toEqual({
        resultId: '5', session: 1, ok: true, message: null, announcement: announcement('5'),
      });
      expect(failed.state.plugin.failed).toEqual({
        resultId: '6', session: 1, message: 'bad draw', stage: 'draw', announcement: announcement('6'),
      });
      expect(failed.state.plugin.rendering).toBeNull();
      // It isn't pulled again for the same announcement.
      expect(run(failed.state, sync(pluginEntry('6'))).effects).toEqual([]);
      // A newer result is pulled and drawn as usual, and clears the failure.
      const seven = run(failed.state, sync(pluginEntry('7')), { kind: 'fetched', token: 5, content: resultContent('7') });
      expect(seven.state.plugin.failed).toBeNull();
      expect(kinds(run(seven.state, { kind: 'rendered', token: 6, outcome: ok() }).effects)).toEqual(['show']);
    });

    it('draw r1, start drawing r2, start fetching r3, fail r2: the content and the r3 pull both stay', () => {
      const pulling = run(drawingSix(), sync(pluginEntry('7')));
      expect(pulling.effects).toEqual([{ kind: 'fetchResult', token: 5, resultId: '7', urgent: false }]);
      const failed = run(pulling.state, { kind: 'rendered', token: 4, outcome: failure });
      expect(failed.effects).toEqual([]);
      expect(failed.state.plugin.drawn).toMatchObject({ resultId: '5' });
      expect(failed.state.plugin.fetching).toMatchObject({ token: 5, resultId: '7' });
      expect(failed.state.plugin.failed).toBeNull();
      // The r3 pull then lands and draws over r1.
      const drawn = run(
        failed.state,
        { kind: 'fetched', token: 5, content: resultContent('7') },
        { kind: 'rendered', token: 6, outcome: ok() },
      );
      expect(kinds(drawn.effects)).toEqual(['render', 'show']);
      expect(drawn.state.plugin.drawn).toMatchObject({ resultId: '7' });
    });

    it('leaves a newer failed pull its own failure', () => {
      const pulling = run(drawingSix(), sync(pluginEntry('7')), { kind: 'fetchFailed', token: 5, message: 'timed out', code: null });
      const failed = run(pulling.state, { kind: 'rendered', token: 4, outcome: failure });
      expect(failed.state.plugin.failed).toEqual({
        resultId: '7', session: 1, message: 'timed out', stage: 'load', announcement: announcement('7'),
      });
      expect(failed.state.plugin.drawn).toMatchObject({ resultId: '5' });
    });

    it('a first draw with nothing to keep still fails and clears', () => {
      const failed = run(
        initialState(),
        sync(pluginEntry('5')),
        { kind: 'fetched', token: 1, content: resultContent('5') },
        { kind: 'rendered', token: 2, outcome: failure },
      );
      expect(failed.effects.at(-1)).toEqual({ kind: 'show', fragment: null });
      expect(failed.state.plugin.drawn).toBeNull();
      expect(failed.state.plugin.shown).toEqual({
        resultId: '5', session: 1, ok: false, message: 'bad draw', announcement: announcement('5'),
      });
    });
  });

  it('does not retry a failed pull until the announcement or session changes', () => {
    const failed = run(
      initialState(),
      sync(pluginEntry('5')),
      { kind: 'fetchFailed', token: 1, message: 'boom', code: null },
      sync(pluginEntry('5')),
    );
    expect(kinds(failed.effects)).toEqual(['fetchResult']);
    expect(failed.state.plugin.failed?.message).toBe('boom');
  });

  it('clears the result at once on a null announcement', () => {
    const shown = run(initialState(), sync(pluginEntry('5')), { kind: 'fetched', token: 1, content: resultContent('5') });
    const cleared = run(shown.state, sync(pluginEntry(null)));
    expect(cleared.effects).toEqual([{ kind: 'clear' }]);
    expect(cleared.state.plugin.shown).toBeNull();
    expect(cleared.state.meta).toBeNull();
    expect(run(cleared.state, sync(pluginEntry(null))).effects).toEqual([]);
  });

  it('selection_empty_also_withdraws_a_first_paused_draw_and_its_buffered_appends', () => {
    const held = run(initialState(),
      sync(pluginEntry('5')),
      { kind: 'fetched', token: 1, content: resultContent('5') },
      { kind: 'held', token: 2 },
    );
    expect(held.state.held?.plugin?.resultId).toBe('5');
    const cleared = run(held.state, sync(pluginEntry(null, { plugin: { selectionEmpty: true } })));
    expect(cleared.effects).toEqual([{ kind: 'clear' }]);
    expect(cleared.state.held).toBeNull();
    const late = run(cleared.state,
      { kind: 'rendered', token: 2, outcome: { ok: true, fragment: document.createDocumentFragment() } },
      { kind: 'append', resultId: '5' as DecimalU64, fromSeq: '0' as DecimalU64, records: [{ text: 'late' }], linesDropped: '0' as DecimalU64 },
    );
    expect(late.state.plugin.drawn).toBeNull();
    expect(late.effects).toEqual([]);
  });

  it('never fetches a plugin panel through get_panel', () => {
    const { effects } = run(initialState(), sync(pluginEntry('5')));
    expect(kinds(effects)).not.toContain('fetchPanel');
  });
});

describe('a static records panel', () => {
  const entry = (revision: string) => ({ kind: 'listed', summary: staticSummary(revision) }) as const;

  it('follows the view panel rules: fetch a newer revision, draw it and report it', () => {
    const first = run(initialState(), sync(entry('3')), sync(entry('3')));
    expect(first.effects).toEqual([{ kind: 'fetchPanel', token: 1, revision: '3', urgent: false }]);
    const fetched = run(first.state, { kind: 'fetched', token: 1, content: staticContent('3') });
    const render = fetched.effects[0];
    expect(render?.kind).toBe('render');
    expect(render?.kind === 'render' && render.result?.records).toHaveLength(2);
    const drawn = run(fetched.state, {
      kind: 'rendered',
      token: render?.kind === 'render' ? render.token : 0,
      outcome: { ok: true, fragment: document.createDocumentFragment() },
    });
    expect(kinds(drawn.effects)).toEqual(['show', 'report']);
    expect(drawn.state.view.shown?.revision).toBe('3');
  });

  it('fetches a newer revision and ignores an older one', () => {
    const shown = run(initialState(), sync(entry('3')), { kind: 'fetched', token: 1, content: staticContent('3') });
    expect(run(shown.state, sync(entry('2'))).effects).toEqual([]);
    expect(kinds(run(shown.state, sync(entry('4'))).effects)).toEqual(['fetchPanel']);
  });

  it('keeps the drawn revision and its meta when a newer revision fails to draw, and reports the failure', () => {
    const ok = { ok: true as const, fragment: document.createDocumentFragment() };
    const shown = run(
      initialState(),
      sync(entry('3')),
      { kind: 'fetched', token: 1, content: staticContent('3') },
      { kind: 'rendered', token: 2, outcome: ok },
      { kind: 'reportDone', sent: true },
    );
    const four = { ...staticContent('4'), result: logResult(5) };
    const failed = run(
      shown.state,
      sync(entry('4')),
      { kind: 'fetched', token: 3, content: four },
      { kind: 'rendered', token: 4, outcome: { ok: false, error: { message: 'bad draw' } } },
    );
    expect(kinds(failed.effects)).toEqual(['fetchPanel', 'render', 'report']);
    expect(failed.effects.at(-1)).toMatchObject({ kind: 'report', shown: { revision: '4', status: 'render_failed' } });
    expect(failed.state.view.drawn).toBe('3');
    expect(failed.state.meta).toMatchObject({ records: 2 });
    // A newer revision is pulled while the drawn one stays, and draws over it.
    const five = run(failed.state, sync(entry('5')));
    expect(kinds(five.effects)).toEqual(['fetchPanel']);
    expect(five.state.view.drawn).toBe('3');
  });

  it('a first static draw with nothing to keep still fails and clears', () => {
    const failed = run(
      initialState(),
      sync(entry('3')),
      { kind: 'fetched', token: 1, content: staticContent('3') },
      { kind: 'rendered', token: 2, outcome: { ok: false, error: { message: 'bad draw' } } },
    );
    expect(failed.effects).toContainEqual({ kind: 'show', fragment: null });
    expect(failed.state.view.drawn).toBeNull();
    expect(failed.state.meta).toBeNull();
  });

  it('draws nothing but a failure when the host sent no records', () => {
    const content = { ...staticContent('3'), descriptor: null, result: null };
    const { effects } = run(initialState(), sync(entry('3')), { kind: 'fetched', token: 1, content });
    expect(effects[1]).toMatchObject({ kind: 'render', descriptor: null, result: null });
  });
});

describe('appends to a log panel', () => {
  const fragment = () => document.createDocumentFragment();

  /** A log result `id` drawn with `appended` records already appended: fetch is token 1, render token 2. */
  function drawnLog(id = '5', appended = '0', recordType = 'combine/log@1'): DataState {
    return run(
      initialState(),
      sync(pluginEntry(id)),
      { kind: 'fetched', token: 1, content: { ...resultContent(id, 2, [], recordType), appended: appended as DecimalU64 } },
      { kind: 'rendered', token: 2, outcome: { ok: true, fragment: fragment() } },
    ).state;
  }

  const lines = (from: number, count: number): JsonObject[] =>
    Array.from({ length: count }, (_, i) => ({ at: '10:00:00', text: `line ${from + i}` }));

  const append = (resultId: string, fromSeq: number, records: JsonObject[], linesDropped = '0'): Input => ({
    kind: 'append',
    resultId: resultId as DecimalU64,
    fromSeq: String(fromSeq) as DecimalU64,
    records,
    linesDropped: linesDropped as DecimalU64,
  });

  it('carries the stream of the fetched result on its render effect', () => {
    const fetched = run(initialState(), sync(pluginEntry('5')), {
      kind: 'fetched',
      token: 1,
      content: { ...resultContent('5'), appended: '7' as DecimalU64 },
    });
    expect(fetched.effects.find((e) => e.kind === 'render')).toMatchObject({ kind: 'render', stream: { resultId: '5', appended: '7' } });
    const staticPanel = run(initialState(), sync({ kind: 'listed', summary: staticSummary('3') }), {
      kind: 'fetched',
      token: 1,
      content: staticContent('3'),
    });
    expect(staticPanel.effects.find((e) => e.kind === 'render')).toMatchObject({ stream: null });
  });

  it('applies an append at the appended count and advances it', () => {
    const { state, effects } = run(drawnLog('5', '3'), append('5', 3, lines(0, 2), '4'));
    expect(effects).toEqual([{ kind: 'append', resultId: '5', records: lines(0, 2), linesDropped: '4' }]);
    expect(state.plugin.drawn?.appended).toBe('5');
  });

  it('applies only the tail of an append that overlaps what is held', () => {
    const { state, effects } = run(drawnLog('5', '3'), append('5', 1, lines(0, 4)));
    expect(effects).toEqual([{ kind: 'append', resultId: '5', records: lines(2, 2), linesDropped: '0' }]);
    expect(state.plugin.drawn?.appended).toBe('5');
    const stale = run(state, append('5', 0, lines(0, 3)));
    expect(stale.effects).toEqual([{ kind: 'append', resultId: '5', records: [], linesDropped: '0' }]);
    expect(stale.state.plugin.drawn?.appended).toBe('5');
  });

  it('pulls the result again, in the background, on a gap', () => {
    const { state, effects } = run(drawnLog('5', '3'), append('5', 4, lines(0, 1)));
    expect(effects).toEqual([{ kind: 'fetchResult', token: 3, resultId: '5', urgent: false }]);
    expect(state.plugin.fetching).toMatchObject({ token: 3, resultId: '5' });
    expect(state.plugin.drawn?.appended).toBe('3');
  });

  it('ignores an append for another result and one for a result that is not a log', () => {
    expect(run(drawnLog('5'), append('6', 0, lines(0, 1))).effects).toEqual([]);
    expect(run(drawnLog('5', '0', 'combine/row@1'), append('5', 0, lines(0, 1))).effects).toEqual([]);
    expect(run(initialState(), append('5', 0, lines(0, 1))).effects).toEqual([]);
  });

  it('waits for the next announcement after a re-pull is answered result_gone', () => {
    const gap = run(drawnLog('5', '3'), append('5', 9, lines(0, 1)));
    const gone = run(gap.state, { kind: 'fetchFailed', token: 3, message: 'gone', code: 'result_gone' });
    expect(gone.effects).toEqual([]);
    expect(run(gone.state, append('5', 3, lines(0, 1))).effects).toEqual([]);
    expect(run(gone.state, sync(pluginEntry('5'))).effects).toEqual([]);
  });

  it('applies four contiguous 100-record appends as four effects with no fetch', () => {
    const inputs = [0, 1, 2, 3].map((i) => append('5', i * 100, lines(i * 100, 100)));
    const { state, effects } = run(drawnLog('5'), ...inputs);
    expect(kinds(effects)).toEqual(['append', 'append', 'append', 'append']);
    expect(state.plugin.drawn?.appended).toBe('400');
  });

  it('buffers a burst that arrives while the result is fetching and applies it once drawn', () => {
    const inputs = [0, 1, 2, 3].map((i) => append('5', i * 100, lines(i * 100, 100)));
    const fetching = run(initialState(), sync(pluginEntry('5')), ...inputs);
    expect(fetching.effects.map((e) => e.kind)).toEqual(['fetchResult']);
    const fetched = run(fetching.state, {
      kind: 'fetched',
      token: 1,
      content: { ...resultContent('5'), appended: '100' as DecimalU64 },
    });
    const rendered = run(fetched.state, { kind: 'rendered', token: 2, outcome: { ok: true, fragment: fragment() } });
    expect(kinds(rendered.effects)).toEqual(['show', 'append', 'append', 'append', 'append']);
    const applied = rendered.effects.filter((e) => e.kind === 'append');
    expect(applied.map((e) => e.kind === 'append' && e.records.length)).toEqual([0, 100, 100, 100]);
    expect(rendered.state.plugin.drawn?.appended).toBe('400');
    expect(rendered.state.plugin.appends).toEqual([]);
  });

  it('buffers appends while rendering, and flushes them after the draw is held', () => {
    const rendering = run(
      initialState(),
      sync(pluginEntry('5')),
      { kind: 'fetched', token: 1, content: resultContent('5') },
      append('5', 0, lines(0, 3), '4'),
    );
    expect(rendering.effects.map((e) => e.kind)).toEqual(['fetchResult', 'render']);
    const held = run(rendering.state, { kind: 'held', token: 2 });
    expect(held.effects).toEqual([{ kind: 'append', resultId: '5', records: lines(0, 3) }]);
    expect(held.state.held?.plugin?.drawn).toMatchObject({ appended: '3', linesDropped: '4' });
  });

  it('keeps at most 5,000 buffered records, the oldest batches out', () => {
    const inputs = Array.from({ length: 52 }, (_, i) => append('5', i * 100, lines(i * 100, 100)));
    const { state } = run(initialState(), sync(pluginEntry('5')), ...inputs);
    const total = state.plugin.appends.reduce((sum, batch) => sum + batch.records.length, 0);
    expect(total).toBe(5000);
    expect(state.plugin.appends[0]?.fromSeq).toBe('200');
  });

  it('pulls the result again on a resync, only when one is drawn and nothing is fetching', () => {
    const resynced = run(drawnLog('5'), { kind: 'resync' });
    expect(resynced.effects).toEqual([{ kind: 'fetchResult', token: 3, resultId: '5', urgent: false }]);
    expect(run(resynced.state, { kind: 'resync' }).effects).toEqual([]);
    expect(run(initialState(), { kind: 'resync' }).effects).toEqual([]);
  });
});

describe('unmount', () => {
  it('stops everything', () => {
    const { state } = run(initialState(), sync(pluginEntry('5')), { kind: 'unmount' });
    expect(run(state, sync(pluginEntry('6'))).effects).toEqual([]);
  });
});
