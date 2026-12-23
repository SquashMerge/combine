import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import type { DecimalU64 } from '../../src/model/ids';
import type { PanelEntry, PanelResultContent, PanelSummary, ResultAnnouncement } from '../../src/model/panels';
import { type JsonObject, parseDescriptor, parseResult } from '../../src/model/records';
import { type DataState, type Effect, type Input, decide, initialState } from '../../src/panels/dataPanelMachine';

export const SPACE = '/work';
export const PANEL = 'issues';
export const KIND_HASH = 'c3'.repeat(32);
export const DESCRIPTOR_HASH = 'h';

type Mode = 'append' | 'snapshot';

const record = { type: 'object', properties: { id: { type: 'integer' }, title: { type: 'string' } } };

export const PAGED_LIST_KIND = (mode: Mode): JsonObject => ({
  record,
  paging: { mode, key: '/id' },
  view: { node: 'list', item: { node: 'text', value: '/title' } },
});

export const PAGED_TABLE_KIND = (mode: Mode): JsonObject => ({
  record,
  paging: { mode, key: '/id' },
  view: { node: 'table', columns: [{ label: 'Title', cell: { node: 'text', value: '/title' } }] },
});

export function issue(n: number, title = `Issue ${n}`): JsonObject {
  return { id: n, title };
}

/** A pulled page; `nextCursor` null with `truncated` false ends the list. */
export function pageContent(
  resultId: string,
  records: JsonObject[],
  nextCursor: string | null,
  truncated = false,
): PanelResultContent {
  const result = parseResult({ records, page: { next_cursor: nextCursor, truncated } });
  const descriptor = parseDescriptor({ record_type: 'plugin/issues@1' });
  if (result === null || descriptor === null) throw new Error('bad page');
  return {
    space: SPACE, panel: PANEL, resultId: resultId as DecimalU64, descriptorHash: DESCRIPTOR_HASH, kindHash: KIND_HASH,
    descriptor, result, appended: '0' as DecimalU64, linesDropped: '0' as DecimalU64,
  };
}

export function pagedAnnouncement(resultId: string, laterPages: string[] = []): ResultAnnouncement {
  return {
    resultId: resultId as DecimalU64, generation: '1' as DecimalU64, targetGeneration: '1' as DecimalU64,
    descriptorHash: DESCRIPTOR_HASH, recordType: 'plugin/issues@1', bytes: 100, records: 2, errors: 0,
    recordsCapped: false, asOfMs: 1_000, finishedMs: 1_000, mark: 'current', freshPublication: true,
    ...(laterPages.length === 0 ? {} : { laterPages: laterPages as DecimalU64[] }),
  };
}

export function pagedSummary(
  resultId: string, laterPages: string[] = [], changes: Partial<ResultAnnouncement> = {},
): PanelSummary {
  return {
    id: PANEL, title: null, renderer: 'records', revision: '1' as DecimalU64, state: 'validated', error: null,
    createdBy: null, lifetime: 'persistent',
    plugin: {
      reference: 'gh@1/issues', kind: { id: 'gh/issues', hash: KIND_HASH },
      refresh: { policy: 'manual', intervalSecs: null }, manifestHash: 'm',
      announcement: { ...pagedAnnouncement(resultId, laterPages), ...changes },
    },
  };
}

export function pagedEntry(
  resultId: string, laterPages: string[] = [], changes: Partial<ResultAnnouncement> = {},
): PanelEntry {
  return { kind: 'listed', summary: pagedSummary(resultId, laterPages, changes) };
}

export interface Driven {
  state: DataState;
  effects: Effect[];
}

/** Applies inputs in order, collecting the effects they ask for. */
export function drive(state: DataState, ...inputs: Input[]): Driven {
  const effects: Effect[] = [];
  for (const input of inputs) {
    const decision = decide(state, input);
    state = decision.state;
    effects.push(...decision.effects);
  }
  return { state, effects };
}

export function effectsOf<K extends Effect['kind']>(effects: Effect[], kind: K): Extract<Effect, { kind: K }>[] {
  return effects.filter((effect): effect is Extract<Effect, { kind: K }> => effect.kind === kind);
}

/** A machine that has drawn the first page `resultId` of a paged list kind, connected in session 1. */
export function drawnFirstPage(
  resultId: string,
  first: PanelResultContent,
  options: { kind?: JsonObject; laterPages?: string[]; hasTable?: boolean; empty?: boolean } = {},
): Driven {
  let driven = drive(initialState(), {
    kind: 'sync', entry: pagedEntry(resultId, options.laterPages), session: 1, connected: true, focused: false,
  });
  const fetch = effectsOf(driven.effects, 'fetchResult')[0];
  if (fetch === undefined) throw new Error('no pull');
  driven = drive(driven.state, { kind: 'fetched', token: fetch.token, content: first });
  const kind = effectsOf(driven.effects, 'fetchKind')[0];
  if (kind === undefined) throw new Error('no kind pull');
  const after = drive(driven.state, {
    kind: 'kindFetched', token: kind.token, hash: KIND_HASH, definition: options.kind ?? PAGED_LIST_KIND('append'),
  });
  const token = after.state.plugin.rendering?.token;
  if (token === undefined) throw new Error('no draw');
  const presented = drive(after.state, { kind: 'prepared', token, outcome: options.empty === true ? { kind: 'empty' } : { kind: 'view', hasTable: options.hasTable ?? false },
  });
  return { state: presented.state, effects: [...after.effects, ...presented.effects] };
}

export interface PagingEventFixture {
  pageRequestedPublished: Record<string, unknown>;
  pageRequestedFailed: Record<string, unknown>;
  pageRequestedSuperseded: Record<string, unknown>;
  pageRequestedRefused: Record<string, unknown>;
  pagedList: Record<string, unknown>;
}

/** The events the Tauri side pins in `paging-event.json`. */
export function loadPagingEventFixture(): PagingEventFixture {
  const file = resolve(import.meta.dirname, 'paging-event.json');
  return JSON.parse(readFileSync(file, 'utf8')) as PagingEventFixture;
}
