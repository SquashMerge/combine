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
import { parseDescriptor, parseResult } from '../../src/model/records';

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

const sync = (entry: PanelEntry, session = 1, connected = true): Input => ({
  kind: 'sync',
  entry,
  session,
  connected,
  focused: false,
});

const kinds = (effects: Effect[]) => effects.map((effect) => effect.kind);

describe('a plugin panel', () => {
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
    expect(gone.state.plugin.gone).toEqual({ resultId: '5', session: 1 });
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
    expect(newer.state.plugin.failed).toEqual({ resultId: '6', session: 1, message: 'boom' });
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

  it('draws nothing but a failure when the host sent no records', () => {
    const content = { ...staticContent('3'), descriptor: null, result: null };
    const { effects } = run(initialState(), sync(entry('3')), { kind: 'fetched', token: 1, content });
    expect(effects[1]).toMatchObject({ kind: 'render', descriptor: null, result: null });
  });
});

describe('unmount', () => {
  it('stops everything', () => {
    const { state } = run(initialState(), sync(pluginEntry('5')), { kind: 'unmount' });
    expect(run(state, sync(pluginEntry('6'))).effects).toEqual([]);
  });
});
