import { act, fireEvent, render, renderHook, screen, waitFor, within } from '@testing-library/react';
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { afterEach, describe, expect, it, vi } from 'vitest';
import d2Fixture from '../../../../crates/combined/tests/fixtures/d2-pr-jira.json';
import d2PrSchema from '../../../../crates/combined/src/core/records/schemas/pull_request.json';
import d2IssueDetailSchema from '../../../../crates/combined/src/core/records/schemas/issue_detail.json';
import { defaultClientState, emptySpaceState, type ClientState } from '../../src/model/clientState';
import type { RelatedRefChange } from '../../src/panels/DataPanel';
import type { DecimalU64, TermId } from '../../src/model/ids';
import type { LayoutNode, LayoutSnapshot } from '../../src/model/layout';
import { PANELS_LOADING, PanelRequestError, parseDetailEvent, type DetailView, type PanelList, type PanelResultContent, type PanelSummary, type ResultAnnouncement, type SelectionMutation } from '../../src/model/panels';
import { parseDescriptor, parseResult, type JsonObject } from '../../src/model/records';
import { App } from '../../src/shell/App';
import { useSpaceSelection } from '../../src/shell/useSpaceSelection';
import { WebPages } from '../../src/panels/webPages';
import { MemoryWebPagePort } from '../support/memoryWebPagePort';
import { forgetPanelView } from '../../src/panels/panelViewMemory';
import { DeferredClientStatePort } from '../support/deferredClientStatePort';
import { fakeXtermFactory } from '../support/fakeXterm';
import { MemoryClientStatePort } from '../support/memoryClientStatePort';
import { MemoryHostsPort } from '../support/memoryHostsPort';
import { MemoryLayoutPort, oneTab } from '../support/memoryLayoutPort';
import { holdDetailActivations, MemoryPanelPort, type HeldDetail } from '../support/memoryPanelPort';
import { MemoryTerminalPort, attachedEvent, cursor, gapEvent, startedEvent } from '../support/memoryTerminalPort';
import { HOST_A, HOST_B, host, snapshot, space, terminal } from '../support/snapshots';
import { FakeResizeObserver, installTerminalDom } from '../support/terminalDom';
import { ACTIVE_TERMINAL_TAB } from '../../src/model/terminalTabs';
import { chooseIn } from '../support/select';

const PATH = '/src/alpha';
const NATIVE = '7' as DecimalU64;
const VALUE = '{"backend":"linear","id":"7"}';
const list = (error: string | null = null): PanelList => ({
  space: PATH, panels: [], closedPanels: [], skipped: [], error,
});

const saved = (selectionState: Record<string, string> = { selected_issue: VALUE }): ClientState => ({
    ...defaultClientState(), lastSpace: { spaceId: PATH, selectedAtMs: '1' as DecimalU64 },
    spaces: { [PATH]: { ...emptySpaceState(PATH), selectionState } },
});

async function mount(options: {
  panels?: MemoryPanelPort; layout?: MemoryLayoutPort; state?: MemoryClientStatePort | DeferredClientStatePort; initial?: ClientState;
  terminals?: boolean;
  terminalPort?: MemoryTerminalPort;
  fake?: ReturnType<typeof fakeXtermFactory>;
  now?: () => number;
} = {}) {
  const panels = options.panels ?? new MemoryPanelPort();
  const layout = options.layout ?? new MemoryLayoutPort();
  const state = options.state ?? new MemoryClientStatePort(new Map([[HOST_A, options.initial ?? saved()]]));
  let request = '0' as DecimalU64;
  const onWatch = layout.onWatch;
  layout.onWatch = (host, space, id) => { request = id; onWatch?.(host, space, id); };
  const rendered = render(<App port={new MemoryHostsPort(snapshot([
    host('mac', HOST_A, { kind: 'connected' }, [
      space(HOST_A, PATH, options.terminals ? [terminal('term-1', 'build'), terminal('term-2', 'deploy')] : []),
      space(HOST_A, '/src/beta'),
    ], options.terminals ? { id: 'herdr-core', instance: 'core-a' } : null),
    host('remote', HOST_B, { kind: 'connected' }, [space(HOST_B, '/remote')]),
  ]))} clientStatePort={state} layoutPort={layout} panelPort={panels} terminalPort={options.terminalPort ?? new MemoryTerminalPort()}
    createAdapter={(options.fake ?? fakeXtermFactory()).factory} now={options.now} />);
  await waitFor(() => expect(layout.calls.filter((call) => call.kind === 'watch')).toHaveLength(1));
  const authority = (error: string | null = null, correlated = true, entries: PanelSummary[] = [], nativeSession = NATIVE) => act(() => panels.emit({
    kind: 'list', hostId: HOST_A, nativeSession,
    request: correlated ? request : null, list: { ...list(error), panels: entries },
  }));
  return { panels, layout, state, authority, ...rendered };
}

function unavailable(panels: MemoryPanelPort, mutation: SelectionMutation) {
  act(() => panels.emit({
    ...mutation, kind: 'selection_reply', outcome: 'unavailable',
    code: 'invalid_request', message: "the space's selection bindings are still loading; try again",
  }));
}

describe('App selection authority', () => {
  it('known_non_application_waits_for_newer_same_space_authority', async () => {
    const { panels, state, authority, unmount } = await mount();
    authority(null, false); // An uncorrelated cache/push cannot authorize the first restore.
    expect(panels.selections).toHaveLength(0);
    authority();
    expect(panels.selections).toHaveLength(1);
    const first = panels.selections[0]!;
    expect(first).toMatchObject({ reason: 'restore', valueJson: VALUE, nativeSession: NATIVE });
    unavailable(panels, first);
    expect(panels.selections).toHaveLength(1);
    expect(state.writes.filter((write) => write.kind === 'space')).toHaveLength(0);
    authority('cannot list');
    expect(panels.selections).toHaveLength(1);
    authority();
    expect(panels.selections).toHaveLength(2);
    expect(panels.selections[1]).toMatchObject({ ...first, mutation: expect.any(String) });
    expect(panels.selections[1]!.mutation).not.toBe(first.mutation);
    unmount();
  });

  it('installs_the_async_listener_before_watch_and_holds_early_lists_and_pushes', async () => {
    let listen = (): void => {};
    let watched = (): void => {};
    const panels = new MemoryPanelPort();
    panels.listenGate = new Promise<void>((resolve) => { listen = resolve; });
    const layout = new MemoryLayoutPort();
    layout.watchGate = new Promise<void>((resolve) => { watched = resolve; });
    layout.onWatch = (_host, _space, request) => {
      panels.emit({ kind: 'list', hostId: HOST_A, nativeSession: NATIVE, request, list: list() });
      panels.emit({ kind: 'list', hostId: HOST_A, nativeSession: NATIVE, request: null, list: list() });
    };
    const mounting = mount({ panels, layout });
    await act(async () => {});
    expect(layout.calls).toHaveLength(0);
    await act(async () => listen());
    const app = await mounting;
    expect(panels.selections).toHaveLength(0);
    await act(async () => watched());
    expect(panels.selections).toHaveLength(1);
    expect(panels.selections[0]!.reason).toBe('restore');
    app.unmount();
  });

  it.each([
    ['loading', PANELS_LOADING],
    ['list_error', 'cannot list panels'],
  ] as const)('buffered_valid_then_%s_waits_for_new_authority', async (_name, error) => {
    const panels = new MemoryPanelPort();
    const layout = new MemoryLayoutPort();
    let watched = (): void => {};
    layout.watchGate = new Promise<void>((resolve) => { watched = resolve; });
    layout.onWatch = (_host, _space, request) => {
      panels.emit({ kind: 'list', hostId: HOST_A, nativeSession: NATIVE, request, list: list() });
      panels.emit({ kind: 'list', hostId: HOST_A, nativeSession: NATIVE, request: null, list: list(error) });
    };
    const app = await mount({ panels, layout });
    expect(panels.selections).toHaveLength(0);
    await act(async () => watched());
    expect(panels.selections).toHaveLength(0);
    expect(app.state.writes.filter((write) => write.kind === 'space')).toHaveLength(0);
    app.authority(null, false);
    expect(panels.selections).toHaveLength(1);
    expect(panels.selections[0]).toMatchObject({ reason: 'restore', nativeSession: NATIVE, valueJson: VALUE });
  });

  it.each(['after_return', 'synchronous'] as const)(
    'buffered_valid_lists_do_not_release_known_rejection_%s', async (replyTiming) => {
      const panels = new MemoryPanelPort();
      const layout = new MemoryLayoutPort();
      let watched = (): void => {};
      layout.watchGate = new Promise<void>((resolve) => { watched = resolve; });
      layout.onWatch = (_host, _space, request) => {
        panels.emit({ kind: 'list', hostId: HOST_A, nativeSession: NATIVE, request, list: list() });
        panels.emit({ kind: 'list', hostId: HOST_A, nativeSession: NATIVE, request: null, list: list() });
      };
      if (replyTiming === 'synchronous') panels.onSelection = (mutation) => {
        if (panels.selections.length === 1) panels.emit({
          ...mutation, kind: 'selection_reply', outcome: 'unavailable',
          code: 'invalid_request', message: "the space's selection bindings are still loading; try again",
        });
      };
      const app = await mount({ panels, layout });
      expect(panels.selections).toHaveLength(0);
      await act(async () => watched());
      expect(panels.selections).toHaveLength(1);
      const first = panels.selections[0]!;
      if (replyTiming === 'after_return') unavailable(panels, first);
      expect(panels.selections).toHaveLength(1);
      expect(app.state.writes.filter((write) => write.kind === 'space')).toHaveLength(0);
      expect(screen.queryByText('selection dropped')).toBeNull();
      app.authority(null, false);
      expect(panels.selections).toHaveLength(2);
      expect(panels.selections[1]).toMatchObject({ ...first, mutation: expect.any(String) });
      expect(panels.selections[1]!.mutation).not.toBe(first.mutation);
    },
  );

  it('a_newer_valid_list_since_send_can_release_a_known_rejection_immediately', async () => {
    const { panels, authority } = await mount();
    authority();
    const first = panels.selections[0]!;
    authority();
    unavailable(panels, first);
    expect(panels.selections).toHaveLength(2);
    expect(panels.selections[1]!.mutation).not.toBe(first.mutation);
  });

  it('registers_before_invoke_so_an_early_reply_settles_each_restore_exactly_once', async () => {
    const panels = new MemoryPanelPort();
    panels.onSelection = (mutation) => panels.emit({
      ...mutation, kind: 'selection_reply', outcome: 'applied', valueJson: mutation.valueJson,
    });
    const app = await mount({ panels, initial: saved({ selected_pr: '"pr"', selected_issue: VALUE }) });
    app.authority();
    expect(panels.selections.map((mutation) => mutation.key)).toEqual(['selected_issue', 'selected_pr']);
    app.authority();
    expect(panels.selections).toHaveLength(2);
  });

  it('live_clear_before_host_load_is_merged_before_any_restore_snapshot_or_write', async () => {
    const state = new DeferredClientStatePort();
    const panels = new MemoryPanelPort();
    const mounting = mount({ state, panels });
    await waitFor(() => expect(state.loads).toContain(HOST_A));
    await waitFor(() => expect(panels.listenerCount()).toBe(2));
    act(() => panels.emit({
      kind: 'selection_cleared', hostId: HOST_A, nativeSession: NATIVE, space: PATH,
      key: 'selected_issue', reason: 'no_setter',
    }));
    expect(state.writes).toHaveLength(0);
    await act(async () => {
      state.resolve(HOST_A, saved());
      state.resolve(HOST_B, defaultClientState());
    });
    const app = await mounting;
    app.authority();
    expect(app.panels.selections).toHaveLength(0);
    const writes = state.writes.filter((write) => write.kind === 'space');
    expect(writes).toHaveLength(1);
    if (writes[0]?.kind !== 'space') throw new Error('no clear replacement');
    expect(writes[0].state.selectionState).toBeUndefined();
  });

  it.each(['transport', 'timeout', 'retirement', 'other operational error'] as const)(
    'never_replays_uncertain_or_retired_work_%s', async (mode) => {
      const { panels, authority, state } = await mount();
      if (mode === 'transport') panels.selectionError = new Error('send failed');
      if (mode === 'timeout') vi.useFakeTimers();
      authority();
      const first = panels.selections[0]!;
      if (mode === 'timeout') await act(async () => vi.advanceTimersByTime(15_001));
      if (mode === 'retirement') act(() => panels.emit({
        kind: 'disconnected', hostId: HOST_A, nativeSession: NATIVE,
      }));
      if (mode === 'other operational error') act(() => panels.emit({
        ...first, kind: 'selection_reply', outcome: 'unavailable', code: 'invalid_request',
        message: 'selection is not available',
      }));
      await act(async () => {});
      authority();
      expect(panels.selections).toHaveLength(1);
      expect(state.writes.filter((write) => write.kind === 'space')).toHaveLength(0);
      expect(screen.queryByText('selection dropped')).toBeNull();
    },
  );

  it('a_live_background_clear_removes_only_its_key_and_retired_pushes_cannot_restore_or_clear', async () => {
    const { panels, authority, state } = await mount({ initial: saved({ selected_issue: VALUE, selected_pr: '"pr"' }) });
    authority();
    fireEvent.click(screen.getByRole('button', { name: 'beta' }));
    act(() => panels.emit({
      kind: 'selection_cleared', hostId: HOST_A, nativeSession: NATIVE, space: PATH,
      key: 'selected_issue', reason: 'no_setter',
    }));
    await act(async () => {});
    const writes = state.writes.filter((write) => write.kind === 'space');
    expect(writes.at(-1)).toMatchObject({ path: PATH, state: { selectionState: { selected_pr: '"pr"' } } });
    expect(writes.at(-1)?.kind === 'space' && writes.at(-1)!.state.selectionState).not.toHaveProperty('selected_issue');
    act(() => panels.emit({ kind: 'disconnected', hostId: HOST_A, nativeSession: NATIVE }));
    act(() => panels.emit({
      kind: 'selection_cleared', hostId: HOST_A, nativeSession: NATIVE, space: PATH,
      key: 'selected_pr', reason: 'no_setter',
    }));
    expect(state.writes.filter((write) => write.kind === 'space')).toHaveLength(writes.length);
  });
});

afterEach(() => vi.useRealTimers());

const HASH = 'ab'.repeat(32);
function summary(panel: string, id: string, announce: Partial<ResultAnnouncement> = {}): PanelSummary {
  return {
    id: panel, title: panel, renderer: 'records', revision: '1' as DecimalU64,
    state: 'validated', error: null, lifetime: 'persistent', createdBy: null,
    plugin: {
      reference: `${panel}@1/list`, kind: { id: `${panel}/list`, hash: HASH }, manifestHash: 'manifest',
      refresh: { policy: 'manual', intervalSecs: null },
      announcement: {
        resultId: id as DecimalU64, generation: '1' as DecimalU64, targetGeneration: '1' as DecimalU64,
        descriptorHash: 'descriptor', recordType: 'plugin/items@1', bytes: 10, records: 1, errors: 0,
        recordsCapped: false, asOfMs: 1, finishedMs: 1, mark: 'current', freshPublication: true, ...announce,
      },
    },
  };
}

const definition = (paged = false): JsonObject => ({
  record: { type: 'object', properties: { title: { type: 'string' }, ref: { type: 'object' } } },
  selection: { sets: 'selected_issue', value: '/ref', schema: { type: 'object' } },
  ...(paged ? { paging: { mode: 'append', key: '/ref' } } : {}),
  view: { node: 'list', item: { node: 'text', value: '/title' }, on: { click: [{ type: 'select', value: '/ref' }] } },
});

function result(panel: string, id: string, records: JsonObject[], extra: Record<string, unknown> = {}): PanelResultContent {
  return {
    space: PATH, panel, resultId: id as DecimalU64, descriptorHash: 'descriptor', kindHash: HASH,
    descriptor: parseDescriptor({ record_type: 'plugin/items@1' })!,
    result: parseResult({ records, ...extra })!, appended: '0' as DecimalU64, linesDropped: '0' as DecimalU64,
  };
}

const ROW = { title: 'Selected issue', ref: { id: '7', backend: 'linear' } };
const tileLayout: LayoutSnapshot = {
  space: PATH, layoutRevision: '1' as DecimalU64, readOnly: false, error: null, dropped: null,
  tabs: oneTab({ type: 'split', dir: 'h', ratio: 0.5,
    a: { type: 'tile', id: 'left', panels: ['a'], active: 'a' },
    b: { type: 'tile', id: 'right', panels: ['b'], active: 'b' } }),
};

function applied(panels: MemoryPanelPort, mutation: SelectionMutation, valueJson: string | null = mutation.valueJson) {
  act(() => panels.emit({ ...mutation, kind: 'selection_reply', outcome: 'applied', valueJson }));
}

async function lists(options: Parameters<typeof mount>[0] = {}, paged = false) {
  const app = await mount({ initial: saved({}), ...options });
  act(() => app.layout.push(HOST_A, tileLayout));
  app.authority(null, true, [summary('a', '10'), summary('b', '20')]);
  await waitFor(() => expect(app.panels.resultSends).toHaveLength(2));
  await act(async () => {
    for (const send of app.panels.resultSends) send.resolve(result(send.panel, send.resultId, [ROW]));
  });
  await act(async () => {
    for (const send of app.panels.kindSends) send.resolve(definition(paged));
  });
  await waitFor(() => expect(screen.getAllByRole('listitem').filter((node) => node.textContent === ROW.title)).toHaveLength(2));
  const row = (panel: string) => within(document.querySelector(`section[data-panel-id="${panel}"]`) as HTMLElement).getByText(ROW.title);
  return { ...app, row };
}

function shippedKind(kind: string): JsonObject {
  return JSON.parse(readFileSync(resolve(import.meta.dirname, `../../../../crates/combined/src/core/kinds/${kind}.json`), 'utf8')) as JsonObject;
}

const loadingDetail: DetailView = {
  panel: '@detail/2/0', title: 'Issue detail', state: 'fetching', error: null,
  plugin: { reference: 'linear@1/issue-detail', kind: null, manifestHash: null, refresh: null, announcement: null },
};

function measureRows() {
  vi.stubGlobal('ResizeObserver', FakeResizeObserver);
  vi.spyOn(HTMLElement.prototype, 'clientWidth', 'get').mockImplementation(function (this: HTMLElement) {
    return this.isConnected ? 640 : 0;
  });
  vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockImplementation(function (this: HTMLElement) {
    if (!this.isConnected) return 0;
    return this.classList.contains('records-scroller') || this.classList.contains('combine-view__list-scroll') ? 84 : 120;
  });
}

function bodyRow(text: string): HTMLElement {
  const row = screen.getByText(text).closest<HTMLElement>('[role="row"], [role="listitem"]');
  if (row === null) throw new Error(`No row for ${text}`);
  return row;
}

async function finishDetail(owner: HeldDetail, panels: MemoryPanelPort, views: readonly DetailView[] = [loadingDetail]) {
  expect(owner.mutation).toBeDefined();
  owner.update(views);
  applied(panels, owner.mutation!);
  await act(async () => owner.adoption?.());
}

const firstRecord = {
  ...ROW, ref: { backend: 'github', site: 'github.com', scope: 'other/repo', id: '7' },
  title: 'Zebra issue', state: 'open', assignees: [], labels: [], updated_at: '2026-01-01T00:00:00Z',
};
const anotherRecord = { ...firstRecord, title: 'Alpha issue', ref: { ...firstRecord.ref, id: '8' } };

describe('App placed GitHub followers', () => {
  afterEach(() => {
    for (const panel of ['pr-list', 'issue-list', 'pr-detail', 'checks', 'diff', 'issue-detail']) {
      forgetPanelView(HOST_A, PATH, panel);
    }
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  });

  type ListRow = Pick<typeof firstRecord, 'ref' | 'title' | 'updated_at'>;
  type Follower<Row extends ListRow> = {
    kind: string;
    draw(row: Row, label: string): { record: JsonObject; marker: string };
  };

  type FixtureShape = {
    type?: string | string[];
    required?: string[];
    enum?: string[];
    additionalProperties?: boolean;
    properties?: Record<string, FixtureShape>;
    items?: FixtureShape;
  };

  function shippedShape(name: string): FixtureShape {
    const path = resolve(import.meta.dirname, `../../../../crates/combined/src/core/records/schemas/${name}.json`);
    return JSON.parse(readFileSync(path, 'utf8')) as FixtureShape;
  }

  // Guard the fixture shape that parseResult doesn't check; the daemon owns full result validation.
  function expectFixtureShape(value: unknown, shape: FixtureShape, at: string): void {
    if (shape.enum) expect(shape.enum, `${at}: shipped enum`).toContain(value);
    if (shape.type === 'array') {
      if (!Array.isArray(value)) throw new Error(`${at}: expected an array`);
      const { items } = shape;
      if (items) value.forEach((item, i) => expectFixtureShape(item, items, `${at}/${i}`));
    }
    if (shape.type !== 'object') return;
    if (typeof value !== 'object' || value === null || Array.isArray(value)) {
      throw new Error(`${at}: expected an object`);
    }
    const { properties = {}, required = [], additionalProperties } = shape;
    for (const key of required) {
      expect(Object.hasOwn(value, key), `${at}/${key}: required by shipped schema`).toBe(true);
    }
    for (const [key, member] of Object.entries(value)) {
      if (Object.hasOwn(properties, key)) {
        expectFixtureShape(member, properties[key]!, `${at}/${key}`);
      } else {
        expect(additionalProperties, `${at}/${key}: not declared in shipped schema`).not.toBe(false);
      }
    }
  }

  function tile(panel: string): LayoutNode {
    return { type: 'tile', id: `${panel}-tile`, panels: [panel], active: panel };
  }

  function placedPanel(panel: string) {
    const section = document.querySelector<HTMLElement>(
      `[data-tile-id="${panel}-tile"] section[data-panel-id="${panel}"]`,
    );
    if (section === null) throw new Error(`No placed ${panel} panel in its tile`);
    return section;
  }

  async function clickThroughFollowers<Row extends ListRow>(
    source: { kind: string; panelType: string; key: string },
    rows: readonly [Row, Row],
    followers: readonly Follower<Row>[],
  ) {
    measureRows();
    const panels = new MemoryPanelPort();
    const activations = holdDetailActivations(panels);
    const app = await mount({ panels, initial: saved({}) });
    const placements = [source.kind, ...followers.map(({ kind }) => kind)];
    const root = placements.map(tile).reduceRight((b, a) => ({ type: 'split', dir: 'h', ratio: 0.5, a, b }));
    act(() => app.layout.push(HOST_A, { ...tileLayout, tabs: oneTab(root) }));

    const envelopeShape = shippedShape('envelope');
    const placed = placements.map((kind, index) => {
      const definition = shippedKind(kind);
      const hash = String(index + 1).repeat(64);
      const panelType = index === 0 ? source.panelType : kind;
      const base = summary(kind, '0');
      const plugin = {
        ...base.plugin!, reference: `github@2/${panelType}`, kind: { id: `combine/${kind}`, hash },
      };
      const entry = { ...base, title: definition.title as string, plugin: { ...plugin, announcement: null } };
      const recordType = definition.record as string;
      const schemaName = /^combine\/([a-z_]+)@1$/.exec(recordType)?.[1];
      if (schemaName === undefined) throw new Error(`No shipped schema for ${kind}: ${recordType}`);
      const recordShape = shippedShape(schemaName);
      return {
        entry, definition, hash,
        offer(id: string, generation: string, records: JsonObject[]) {
          const announcement = {
            ...base.plugin!.announcement!, resultId: id as DecimalU64, generation: generation as DecimalU64,
            targetGeneration: generation as DecimalU64, recordType, records: records.length,
          };
          const extra = definition.paging === undefined
            ? { type: recordType }
            : { type: recordType, page: { next_cursor: null, truncated: false } };
          const at = `${kind} result ${id}`;
          expectFixtureShape({ records, ...extra }, envelopeShape, at);
          records.forEach((record, i) => expectFixtureShape(record, recordShape, `${at}/records/${i}`));
          return {
            entry: { ...entry, plugin: { ...plugin, announcement } },
            content: { ...result(kind, id, records, extra), kindHash: hash,
              descriptor: parseDescriptor({ record_type: recordType })! },
          };
        },
      };
    });

    const servedKinds = new Set<string>();
    async function servePulls(after: number, offers: { content: PanelResultContent }[]) {
      const pulls = await waitFor(() => {
        const sends = panels.resultSends.slice(after);
        expect(sends).toHaveLength(offers.length);
        return offers.map(({ content }) => {
          const send = sends.find((item) => item.hostId === HOST_A && item.space === PATH
            && item.panel === content.panel && item.resultId === content.resultId);
          expect(send, `public pull for ${content.panel} result ${content.resultId}`).toBeDefined();
          return { send: send!, content };
        });
      });
      await act(async () => {
        for (const { send, content } of pulls) send.resolve(content);
      });
      for (const { content } of offers) {
        const kind = placed.find(({ entry }) => entry.id === content.panel)!;
        if (servedKinds.has(kind.hash)) continue;
        const send = await waitFor(() => {
          const request = panels.kindSends.find((send) => send.hostId === HOST_A && send.hash === kind.hash);
          expect(request, `shipped kind pull for ${content.panel}`).toBeDefined();
          return request!;
        });
        await act(async () => send.resolve(kind.definition));
        servedKinds.add(kind.hash);
      }
    }

    const sourceOffer = placed[0]!.offer('10', '7', [...rows]);
    app.authority(null, true, [sourceOffer.entry, ...placed.slice(1).map(({ entry }) => entry)]);
    await servePulls(0, [sourceOffer]);
    const sourceView = within(placedPanel(source.kind));
    await sourceView.findByText(rows[0].title);
    let previous: string[] = [];
    for (const [index, row] of rows.entries()) {
      const clicked = sourceView.getByText(row.title).closest<HTMLElement>('[role="row"]')!;
      const tabIndexBeforeClick = clicked.getAttribute('tabindex');
      fireEvent.pointerDown(clicked, { pointerId: 1, button: 0 });
      fireEvent.pointerUp(clicked, { pointerId: 1, button: 0 });
      fireEvent.click(clicked);
      expect(activations, `${row.title} should enqueue a detail-row gesture (prior tabindex: ${tabIndexBeforeClick ?? 'missing'})`)
        .toHaveLength(index + 1);
      expect(panels.selections).toHaveLength(index + 1);
      const owner = activations[index]!;
      const mutation = panels.selections[index]!;
      expect(owner.scope).toEqual({ hostId: HOST_A, nativeSession: NATIVE, space: PATH });
      expect(owner.source).toEqual({
        sourcePanel: source.kind, firstResultId: '10', rowResultId: '10',
        rowIndex: index, targetGeneration: '7', layoutTab: 'main', shownPanels: placed.map(({ entry }) => entry.id),
      });
      expect(owner.mutation).toBe(mutation);
      expect(mutation).toEqual({
        hostId: HOST_A, nativeSession: NATIVE, space: PATH,
        mutation: expect.any(String), reason: 'gesture', key: source.key, valueJson: JSON.stringify(row.ref),
      });
      expect(mutation.mutation).not.toBe(panels.selections[index - 1]?.mutation);
      applied(panels, mutation);
      expect(owner.receiptDelivered).toBe(true);
      await act(async () => owner.admit('pinned'));

      const draws = followers.map(({ draw }) => draw(row, index === 0 ? 'Amber' : 'Cobalt'));
      const offers = draws.map(({ record }, follower) =>
        placed[follower + 1]!.offer(String(20 + index * followers.length + follower), String(index + 1), [record]));
      const after = panels.resultSends.length;
      app.authority(null, false, [sourceOffer.entry, ...offers.map(({ entry }) => entry)]);
      await servePulls(after, offers);
      for (const [follower, { kind }] of followers.entries()) {
        const panel = placedPanel(kind);
        const view = within(panel);
        expect(await view.findByText(draws[follower]!.marker)).toBeTruthy();
        expect(panel.getAttribute('data-view-state')).toBe('current');
        if (index > 0) expect(view.queryByText(previous[follower]!)).toBeNull();
      }
      previous = draws.map(({ marker }) => marker);
      expect(screen.queryByTestId('detail-modal')).toBeNull();
    }
  }

  it('PR row clicks update all placed followers', async () => {
    const pr = (row: ListRow, title: string) => ({
      ref: row.ref, title, state: 'Open', author: 'contributor', head: 'feature', base: 'main',
      url: `https://github.com/${row.ref.scope}/pull/${row.ref.id}`,
      updated_at: row.updated_at, assignees: [],
      checks: { state: 'Passing', total: 1, failed: 0 }, review: { state: 'Approved' },
    });
    await clickThroughFollowers({ kind: 'pr-list', panelType: 'pull-requests', key: 'selected_pr' }, [
      pr(firstRecord, 'Amber pull request'), pr(anotherRecord, 'Cobalt pull request'),
    ], [
      { kind: 'pr-detail', draw: (row, label) => {
        const marker = `${label} PR description`;
        return { marker, record: {
          pull_request: { ...row, additions: 1, deletions: 1 }, body_markdown: marker, comments: [], links: [],
        } };
      } },
      { kind: 'checks', draw: (row, label) => {
        const marker = `${label} build check`;
        return { marker, record: {
          ref: { ...row.ref, id: `pr-${row.ref.id}-check-1` }, name: marker, state: 'Passed',
          native_state: 'SUCCESS', url: row.url,
          subject: { ref: row.ref, type: 'pull_request' },
        } };
      } },
      { kind: 'diff', draw: (_row, label) => {
        const marker = `src/${label.toLowerCase()}.ts`;
        return { marker, record: {
          path: marker, status: 'Modified', binary: false, additions: 1, deletions: 1, truncated: false,
          patch: `diff --git a/${marker} b/${marker}\n--- a/${marker}\n+++ b/${marker}\n@@ -1 +1 @@\n-before\n+${label}\n`,
        } };
      } },
    ]);
  });

  it('issue row clicks update placed issue detail', async () => {
    const issue = (row: typeof firstRecord, title: string) => ({
      ...row, title, state: 'Open', native_state: 'OPEN',
      url: `https://github.com/${row.ref.scope}/issues/${row.ref.id}`,
    });
    await clickThroughFollowers({ kind: 'issue-list', panelType: 'issues', key: 'selected_issue' }, [
      issue(firstRecord, 'Amber issue'), issue(anotherRecord, 'Cobalt issue'),
    ], [
      { kind: 'issue-detail', draw: (row, label) => {
        const marker = `${label} issue description`;
        return { marker, record: { issue: row, body_markdown: marker, comments: [], links: [] } };
      } },
    ]);
  });
});

async function detailSource({
  kind = shippedKind('issue-list'), records = [firstRecord, anotherRecord] as JsonObject[],
  extra = {} as Record<string, unknown>, laterPages = [] as DecimalU64[],
  layout = tileLayout,
} = {}) {
  const panels = new MemoryPanelPort();
  const activations = holdDetailActivations(panels);
  const app = await mount({ panels, initial: saved({}) });
  act(() => app.layout.push(HOST_A, layout));
  app.authority(null, true, [summary('a', '10', { laterPages })]);
  await waitFor(() => expect(panels.resultSends.some((send) => send.panel === 'a')).toBe(true));
  await act(async () => panels.resultSends.find((send) => send.panel === 'a')!.resolve(result('a', '10', records, extra)));
  await act(async () => panels.kindSends[0]!.resolve(kind));
  return { ...app, activations };
}

describe('App private detail from the committed row', () => {
  afterEach(() => {
    forgetPanelView(HOST_A, PATH, 'a');
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  });

  it('uses the original record index after sorting and filtering, commits selection once, and restores a refreshed Ref', async () => {
    measureRows();
    const app = await detailSource();
    const filter = await screen.findByLabelText('Filter rows');
    fireEvent.click(within(screen.getByTestId('view-table')).getByText('Title'));
    fireEvent.input(filter, { target: { value: 'Alpha' } });
    const row = bodyRow(anotherRecord.title);
    fireEvent.click(row);
    expect(document.activeElement).toBe(row);
    const [owner] = app.activations;
    expect(owner?.source).toEqual({
      sourcePanel: 'a', firstResultId: '10', rowResultId: '10', rowIndex: 1, targetGeneration: '1', layoutTab: 'main', shownPanels: ['a', 'b'],
    });
    expect(app.panels.selections).toHaveLength(1);
    expect(app.panels.selections[0]?.valueJson).toBe(JSON.stringify(anotherRecord.ref));
    expect(screen.queryByTestId('detail-modal')).toBeNull();
    await finishDetail(owner!, app.panels);
    expect(document.activeElement).toBe(screen.getByRole('heading', { name: 'Issue detail' }));
    expect(document.querySelector('.shell')?.hasAttribute('inert')).toBe(true);
    app.authority(null, false, [summary('a', '11')]);
    await waitFor(() => expect(app.panels.resultSends.at(-1)?.resultId).toBe('11'));
    const newTitle = 'Alpha refreshed';
    await act(async () => app.panels.resultSends.at(-1)!.resolve(result('a', '11', [
      { ...anotherRecord, title: newTitle }, firstRecord,
    ])));
    await act(async () => app.panels.kindSends.at(-1)!.resolve(shippedKind('issue-list')));
    expect(screen.getByTestId('detail-modal')).toBeTruthy();
    fireEvent.click(screen.getByTestId('detail-close'));
    await waitFor(() => expect(document.activeElement).toBe(bodyRow(newTitle)));
    expect(app.panels.selections).toHaveLength(1);
    expect(owner!.retired).toBe(true);
    expect(app.state.writes.at(-1)).toMatchObject({ state: { selectionState: { selected_issue: JSON.stringify(anotherRecord.ref) } } });
  });

  it('returns focus to the originating Ref after its panel moves to another tile in the same watch', async () => {
    const panels = new MemoryPanelPort();
    const owners = holdDetailActivations(panels);
    const app = await lists({ panels });
    const oldRow = app.row('a').closest<HTMLElement>('[role="listitem"]')!;
    expect(oldRow.closest('[data-tile-id="left"]')).not.toBeNull();
    fireEvent.click(oldRow);
    const [owner] = owners;
    await finishDetail(owner!, panels);

    const resultCount = panels.resultSends.length;
    const kindCount = panels.kindSends.length;
    act(() => app.layout.push(HOST_A, {
      ...tileLayout, layoutRevision: '2' as DecimalU64,
      tabs: oneTab({ type: 'split', dir: 'h', ratio: 0.5,
        a: { type: 'tile', id: 'left', panels: [], active: null },
        b: { type: 'tile', id: 'right', panels: ['b', 'a'], active: 'a' } }),
    }));
    await waitFor(() => expect(panels.resultSends[resultCount]).toMatchObject({ panel: 'a', resultId: '10' }));
    await act(async () => panels.resultSends[resultCount]!.resolve(result('a', '10', [ROW])));
    await act(async () => panels.kindSends[kindCount]!.resolve(definition()));
    const movedRow = (await screen.findByText(ROW.title)).closest<HTMLElement>('[role="listitem"]')!;
    expect(movedRow.closest('[data-tile-id="right"]')).not.toBeNull();
    expect(oldRow.isConnected).toBe(false);
    expect(app.layout.calls.filter((call) => call.kind === 'watch')).toHaveLength(1);
    expect(document.activeElement).toBe(screen.getByRole('heading', { name: 'Issue detail' }));

    const savedWrites = app.state.writes.length;
    fireEvent.click(screen.getByTestId('detail-close'));
    expect(document.activeElement).toBe(movedRow);
    expect(owner!.retired).toBe(true);
    expect(panels.selections).toHaveLength(1);
    expect(panels.selections[0]?.valueJson).toBe(JSON.stringify(ROW.ref));
    expect(app.state.writes).toHaveLength(savedWrites);
  });

  it.each(['snapshot', 'append'] as const)('uses the winning %s result and index, not the recycled list position', async (mode) => {
    measureRows();
    const first = { ...firstRecord, title: 'Old offer' };
    const winner = { ...first, title: 'Winning offer' };
    const intermediate = { ...first, title: 'Earlier duplicate' };
    const other = Array.from({ length: 60 }, (_, i) => ({
      ...first, title: `Other issue ${i}`, ref: { ...first.ref, id: String(100 + i) },
    }));
    const page = { next_cursor: 'next', truncated: false };
    const app = await detailSource({ kind: { ...definition(true), paging: { mode, key: '/ref' } },
      records: [...other, first], extra: { page }, laterPages: ['15' as DecimalU64] });
    await waitFor(() => expect(app.panels.resultSends.at(-1)?.resultId).toBe('15'));
    await act(async () => app.panels.resultSends.at(-1)!.resolve(result('a', '15',
      mode === 'append' ? [intermediate, winner] : [anotherRecord, winner],
      { page: { ...page, next_cursor: null } },
    )));
    const viewport = await screen.findByTestId('view-list');
    if (mode === 'append') {
      viewport.scrollTop = 60 * 28;
      fireEvent.scroll(viewport);
    }
    const row = (await screen.findByText(winner.title)).closest<HTMLElement>('[role="listitem"]')!;
    row.focus();
    fireEvent.keyDown(row, { key: 'Enter', ctrlKey: true });
    fireEvent.keyDown(row, { key: 'Enter', repeat: true });
    expect(app.panels.selections).toHaveLength(0);
    fireEvent.keyDown(row, { key: 'Enter' });
    expect(app.activations[0]?.source).toMatchObject({
      sourcePanel: 'a', firstResultId: '10', rowResultId: '15', rowIndex: 1,
    });
    await finishDetail(app.activations[0]!, app.panels);
    const close = screen.getByTestId('detail-close');
    close.focus();
    expect(fireEvent.keyDown(close, { key: 'Enter', repeat: true })).toBe(false);
    expect(screen.getByTestId('detail-modal')).toBeTruthy();
    fireEvent.keyUp(close, { key: 'Enter' });
    fireEvent.keyDown(close, { key: 'Escape' });
    expect(document.activeElement).toBe(bodyRow(winner.title));
    expect(app.panels.selections).toHaveLength(1);
  });

  it('uses the supplied PR detail set from a real PR list and does not switch an inactive local tab', async () => {
    measureRows();
    const layout: LayoutSnapshot = { ...tileLayout, tabs: oneTab({
      type: 'tile', id: 'left', panels: ['a', 'pinned'], active: 'a',
    }) };
    const pr = { ...firstRecord, title: 'Fix issue badges', author: 'contributor',
      checks: { state: 'success' }, review: { state: 'approved' } };
    const app = await detailSource({ kind: shippedKind('pr-list'), records: [pr], layout });
    await screen.findByText(pr.title);
    const row = bodyRow(pr.title);
    fireEvent.click(row);
    const owner = app.activations[0]!;
    expect(owner.mutation).toMatchObject({ key: 'selected_pr', valueJson: JSON.stringify(pr.ref) });
    // The independent authority decides that Checks is pinned, even while it isn't painted.
    applied(app.panels, owner.mutation!);
    await act(async () => owner.admit('pinned'));
    expect(screen.queryByTestId('detail-modal')).toBeNull();
    expect(document.activeElement).toBe(row);
    expect(app.panels.selections).toHaveLength(1);
    fireEvent.click(row);
    const prViews = ['pr-detail', 'checks', 'diff'].map((kind, index) => ({
      ...loadingDetail, title: kind, panel: `@detail/3/${index}`,
      plugin: { ...loadingDetail.plugin, kind: { id: `combine/${kind}`, hash: HASH } },
    }));
    await finishDetail(app.activations[1]!, app.panels, prViews);
    expect(within(screen.getByTestId('detail-modal')).getAllByRole('tab').map((tab) => tab.textContent)).toEqual(['Detail', 'Checks', 'Diff']);
    // Where the user leaves the popup is kept for the next one, and in the app's own file.
    const grip = screen.getByRole('button', { name: 'Move or resize' });
    fireEvent.keyDown(grip, { key: 'ArrowDown', altKey: true });
    const placed = screen.getByTestId('detail-modal').style.cssText;
    expect(placed).toContain('left: 12px');
    fireEvent.click(screen.getByTestId('detail-close'));
    expect(document.activeElement).toBe(row);
    const kept = app.state as MemoryClientStatePort;
    await waitFor(() => expect(kept.popupWrites.map(({ popup }) => popup)).toEqual(['detail']));
    fireEvent.click(row);
    await finishDetail(app.activations[2]!, app.panels, prViews);
    expect(screen.getByTestId('detail-modal').style.cssText).toBe(placed);
  });

  it.each(['pointer', 'key', 'wheel', 'blur', 'focus', 'palette', 'settings', 'draw', 'clear', 'disconnect'] as const)(
    'does not steal focus when %s overtakes a gesture, and does not resend after handoff', async (interrupt) => {
      const panels = new MemoryPanelPort();
      const owners = holdDetailActivations(panels);
      const app = await lists({ panels });
      const row = app.row('a').closest<HTMLElement>('[role="listitem"]')!;
      fireEvent.click(row);
      const owner = owners[0]!;
      expect(owner.mutation).toBeDefined();
      switch (interrupt) {
        case 'pointer': fireEvent.pointerDown(screen.getByRole('button', { name: 'alpha' })); break;
        case 'key': fireEvent.keyDown(row, { key: 'x' }); break;
        case 'wheel': fireEvent.wheel(row); break;
        case 'blur': fireEvent.blur(window); break;
        case 'focus': screen.getByRole('button', { name: 'alpha' }).focus(); break;
        case 'palette': fireEvent.keyDown(document, { key: 'k', metaKey: true }); break;
        case 'settings': fireEvent.keyDown(document, { key: ',', metaKey: true }); break;
        case 'draw': app.authority(null, false, [summary('a', '11'), summary('b', '20')]); break;
        case 'clear': act(() => panels.emit({ kind: 'selection_cleared', nativeSession: NATIVE, hostId: HOST_A,
          space: PATH, key: 'selected_issue', reason: 'no_setter' })); break;
        case 'disconnect': act(() => panels.emit({ kind: 'disconnected', nativeSession: NATIVE, hostId: HOST_A })); break;
      }
      owner.update([loadingDetail]);
      applied(panels, owner.mutation!);
      await act(async () => owner.adoption?.());
      expect(owner.retired).toBe(true);
      expect(screen.queryByTestId('detail-modal')).toBeNull();
      expect(panels.selections).toHaveLength(1);
      if (interrupt === 'wheel') expect(app.state.writes.at(-1)).toMatchObject({
        state: { selectionState: { selected_issue: JSON.stringify(ROW.ref) } },
      });
    },
  );

  it('keeps Records discovery and order while deferring its focus-free presentation until detail closes', async () => {
    const panels = new MemoryPanelPort();
    const owners = holdDetailActivations(panels);
    let now = 1;
    const app = await lists({ panels, now: () => now });
    const row = app.row('a').closest<HTMLElement>('[role="listitem"]')!;
    fireEvent.click(row);
    await finishDetail(owners[0]!, panels);
    const scratch = (id: string, title: string): PanelSummary => ({
      ...summary(id, '1'), title, plugin: null, lifetime: 'scratch', createdBy: { type: 'agent', slot: null },
    });
    const older = scratch('a-old', 'First records');
    const newer = scratch('z-new', 'Second records');
    app.authority(null, false, [summary('a', '10'), summary('b', '20'), older]);
    now++;
    app.authority(null, false, [summary('a', '10'), summary('b', '20'), newer, older]);
    expect(screen.queryByRole('heading', { name: 'Second records' })).toBeNull();
    expect(document.activeElement).toBe(screen.getByRole('heading', { name: 'Issue detail' }));
    fireEvent.click(screen.getByTestId('detail-close'));
    expect(await screen.findByRole('heading', { name: 'Second records' })).toBeTruthy();
    expect(screen.queryByRole('heading', { name: 'First records' })).toBeNull();
    expect(screen.getByText('1 more waiting')).toBeTruthy();
    expect(document.activeElement).toBe(row);
  });

  it('falls back to the originating panel, not an unrelated row, when the selected Ref is gone', async () => {
    measureRows();
    const kind = { ...definition(), view: { node: 'list', item: { node: 'stack', children: [
      { node: 'text', value: '/title' },
      { node: 'table', items: '/nested', columns: [{ label: 'Child', cell: { node: 'text', value: '/label' } }] },
    ] }, on: { click: [{ type: 'select', value: '/ref' }] } } };
    const item = { ...ROW, nested: [{ label: 'Inner cell' }] };
    const app = await detailSource({ kind, records: [item] });
    fireEvent.click(await screen.findByText(item.title));
    await finishDetail(app.activations[0]!, app.panels);
    app.authority(null, false, [summary('a', '11', { freshPublication: false })]);
    await waitFor(() => expect(app.panels.resultSends.at(-1)?.resultId).toBe('11'));
    const other = { ...item, title: 'Other row', ref: { ...ROW.ref, id: '8' } };
    await act(async () => app.panels.resultSends.at(-1)!.resolve(result('a', '11', [other])));
    await act(async () => app.panels.kindSends.at(-1)!.resolve(kind));
    fireEvent.click(screen.getByTestId('detail-close'));
    expect(screen.getByLabelText('Filter rows')).toBeTruthy(); // The nested collection is not a fallback.
    expect(document.activeElement).toBe(document.querySelector('section[data-panel-id="a"]'));
    expect(app.panels.selections).toHaveLength(1);
  });

  it.each(['plain predecessor', 'same-Ref predecessor'] as const)(
    'preserves the later gesture’s exact proof during a %s flight', async (mode) => {
      const panels = new MemoryPanelPort();
      const owners = holdDetailActivations(panels);
      const app = await lists({ panels });
      const first = app.row('a').closest<HTMLElement>('[role="listitem"]')!;
      first.focus();
      if (mode === 'plain predecessor') fireEvent.keyDown(first, { key: 'Escape' });
      else fireEvent.click(first);
      const earlier = panels.selections[0]!;
      const second = app.row('b').closest<HTMLElement>('[role="listitem"]')!;
      fireEvent.click(second);
      const successor = owners.at(-1)!;
      expect(owners).toHaveLength(mode === 'plain predecessor' ? 1 : 2);
      expect(successor.source).toMatchObject({ sourcePanel: 'b', firstResultId: '20', rowResultId: '20', rowIndex: 0 });
      expect(successor.mutation).toBeUndefined();
      expect(panels.selections).toHaveLength(1);
      if (mode === 'same-Ref predecessor') expect(owners[0]?.retired).toBe(true);
      applied(panels, earlier);
      expect(panels.selections).toHaveLength(2);
      expect(successor.mutation).toMatchObject({ key: 'selected_issue', valueJson: JSON.stringify(ROW.ref) });
      expect(successor.mutation?.mutation).not.toBe(earlier.mutation);
      if (mode === 'same-Ref predecessor') {
        expect(app.state.writes.at(-1)).toMatchObject({ state: { selectionState: { selected_issue: JSON.stringify(ROW.ref) } } });
      }
      await finishDetail(successor, panels);
      expect(screen.getByTestId('detail-modal')).toBeTruthy();
      expect(panels.selections).toHaveLength(2);
    },
  );

  it.each(['competing commit', 'lost authority', 'native not ready', 'reconnect'] as const)(
    'does not send waiting detail proof after %s', async (mode) => {
      const panels = new MemoryPanelPort();
      const owners = holdDetailActivations(panels);
      const app = await lists({ panels });
      const opener = app.row('a').closest<HTMLElement>('[role="listitem"]')!;
      opener.focus();
      fireEvent.keyDown(opener, { key: 'Escape' });
      const earlier = panels.selections[0]!;
      fireEvent.click(app.row('b'));
      const later = owners[0]!;
      expect(later.mutation).toBeUndefined();
      if (mode === 'reconnect') {
        act(() => panels.emit({ kind: 'disconnected', hostId: HOST_A, nativeSession: NATIVE }));
        await waitFor(() => expect(app.layout.calls.filter((call) => call.kind === 'watch')).toHaveLength(2));
        app.authority(null, true, [summary('a', '11'), summary('b', '21')], '8' as DecimalU64);
        applied(panels, earlier);
        expect(panels.selections).toHaveLength(1);
      } else if (mode === 'lost authority') {
        app.authority(PANELS_LOADING, false);
        applied(panels, earlier);
        expect(panels.selections).toHaveLength(1);
        app.authority(null, false, [summary('a', '10'), summary('b', '20')]);
        expect(panels.selections).toHaveLength(2);
      } else if (mode === 'native not ready') {
        unavailable(panels, earlier);
        expect(panels.selections).toHaveLength(1);
        app.authority(null, false, [summary('a', '10'), summary('b', '20')]);
        const retried = panels.selections[1]!;
        expect(retried.valueJson).toBeNull();
        applied(panels, retried);
        expect(panels.selections).toHaveLength(3);
      } else {
        act(() => panels.emit({ ...earlier, kind: 'selection_reply', outcome: 'ignored',
          valueJson: JSON.stringify({ ...ROW.ref, id: '19' }) }));
        expect(panels.selections).toHaveLength(2);
      }
      expect(later.retired).toBe(true);
      expect(later.mutation).toBeUndefined();
      expect(screen.queryByTestId('detail-modal')).toBeNull();
    },
  );

  it('recovers a definitively unapplied detail gesture as ordinary selection only', async () => {
    const panels = new MemoryPanelPort();
    const owners = holdDetailActivations(panels);
    const app = await lists({ panels });
    fireEvent.click(app.row('a'));
    const [owner] = owners;
    expect(owners).toHaveLength(1);
    const first = owner!.mutation!;
    expect(first).toMatchObject({ reason: 'gesture', valueJson: JSON.stringify(ROW.ref) });
    unavailable(panels, first);
    expect(owner!.retired).toBe(true);
    expect(panels.selections).toHaveLength(1);
    expect(app.state.writes.filter((write) => write.kind === 'space')).toEqual([]);

    const focused = screen.getByRole('button', { name: 'alpha' });
    focused.focus();
    app.authority(null, false, [summary('a', '10'), summary('b', '20')]);
    expect(panels.selections).toHaveLength(2);
    const retried = panels.selections[1]!;
    // Without the detail's own source, it says itself where the row was.
    expect(retried).toEqual({ ...first, mutation: expect.any(String), chosenIn: { panel: 'a', resultId: '10', row: 0 } });
    expect(retried.mutation).not.toBe(first.mutation);
    unavailable(panels, first); // The original receipt cannot settle the ordinary retry.
    applied(panels, retried);
    applied(panels, retried);

    const writes = app.state.writes.filter((write) => write.kind === 'space');
    expect(writes).toHaveLength(1);
    expect(writes[0]).toMatchObject({ state: { selectionState: { selected_issue: first.valueJson } } });
    expect(owners).toHaveLength(1);
    expect(panels.selections).toHaveLength(2);
    expect(screen.queryByTestId('detail-modal')).toBeNull();
    expect(document.activeElement).toBe(focused);
  });

  it('does not replay an unanswered detail gesture after fresh authority', async () => {
    const panels = new MemoryPanelPort();
    const owners = holdDetailActivations(panels);
    const app = await lists({ panels });
    vi.useFakeTimers();
    fireEvent.click(app.row('a'));
    expect(owners[0]?.mutation).toBeDefined();
    await act(async () => vi.advanceTimersByTime(15_001));
    expect(owners[0]?.retired).toBe(true);
    app.authority(null, false, [summary('a', '10'), summary('b', '20')]);
    expect(panels.selections).toHaveLength(1);
    expect(owners).toHaveLength(1);
    expect(app.state.writes.filter((write) => write.kind === 'space')).toEqual([]);
    expect(screen.queryByTestId('detail-modal')).toBeNull();
  });

  it.each(['terminal state', 'deadline'] as const)(
    'never focuses after %s between adoption and claiming, even when the row and watch stand', async (mode) => {
      const now = vi.spyOn(performance, 'now').mockReturnValue(0);
      const panels = new MemoryPanelPort();
      const owners = holdDetailActivations(panels);
      const app = await lists({ panels });
      const row = app.row('a').closest<HTMLElement>('[role="listitem"]')!;
      fireEvent.click(row);
      const owner = owners[0]!;
      const claim = vi.spyOn(owner, 'claim');
      const focus = vi.fn((event: FocusEvent) => {
        const target = event.target;
        return target instanceof HTMLElement && target.closest('[data-testid="detail-modal"]') !== null;
      });
      document.addEventListener('focusin', focus);
      try {
        owner.update([loadingDetail]);
        applied(panels, owner.mutation!);
        await act(async () => {
          owner.adoption?.();
          await Promise.resolve();
          expect(screen.queryByTestId('detail-modal')).toBeNull();
          if (mode === 'terminal state') owner.update([]);
          else now.mockReturnValue(5_000);
        });
        expect(claim).toHaveBeenCalledTimes(1);
        expect(screen.queryByTestId('detail-modal')).toBeNull();
        expect(focus.mock.results.some(({ value }) => value === true)).toBe(false);
        expect(document.activeElement).toBe(row);
        expect(owner.receiptDelivered).toBe(true);
        expect(panels.selections).toHaveLength(1);
      } finally {
        document.removeEventListener('focusin', focus);
      }
    },
  );

  it.each(['none', 'interaction', 'watch loss'] as const)(
    'restores the same semantic list through a collection shift and real virtualization (%s)', async (interrupt) => {
      measureRows();
      const records = [{ ...ROW, hints: [{ text: 'Temporary collection' }] }];
      const listView = (label: string) => ({ ...definition().view as JsonObject,
        item: { node: 'text', value: `${label} {/title}` } });
      const kind = { ...definition(), view: { node: 'stack', children: [
        { node: 'list', items: '/hints', item: { node: 'text', value: '/text' }, empty: { node: 'empty', text: 'No hints' } },
        listView('Origin:'), listView('Other:'),
      ] } };
      const app = await detailSource({ kind, records });
      expect(screen.getAllByTestId('view-list')).toHaveLength(3);
      fireEvent.click(bodyRow('Origin: Selected issue'));
      await finishDetail(app.activations[0]!, app.panels);
      app.authority(null, false, [summary('a', '11', { freshPublication: false })]);
      await waitFor(() => expect(app.panels.resultSends.at(-1)?.resultId).toBe('11'));
      const refilled = Array.from({ length: 80 }, (_, index) => ({
        ...ROW, title: `Other issue ${index}`, ref: { ...ROW.ref, id: String(index + 100) }, hints: [],
      }));
      await act(async () => app.panels.resultSends.at(-1)!.resolve(result('a', '11', [...refilled, { ...ROW, hints: [] }])));
      await act(async () => app.panels.kindSends.at(-1)!.resolve(kind));
      expect(screen.getAllByTestId('view-list')).toHaveLength(2);
      const viewport = screen.getAllByTestId('view-list')[0]!;
      viewport.scrollTop = 0;
      fireEvent.scroll(viewport);
      expect(within(viewport).queryByText('Origin: Selected issue')).toBeNull();

      const frames: FrameRequestCallback[] = [];
      vi.spyOn(window, 'requestAnimationFrame').mockImplementation((callback) => frames.push(callback));
      fireEvent.click(screen.getByTestId('detail-close'));
      expect(viewport.scrollTop).toBeGreaterThan(0);
      const restored = bodyRow('Origin: Selected issue');
      expect(document.activeElement).not.toBe(restored);
      expect(frames).not.toHaveLength(0);
      if (interrupt === 'interaction') {
        const outside = screen.getByRole('button', { name: 'alpha' });
        fireEvent.pointerDown(outside);
        outside.focus();
      } else if (interrupt === 'watch loss') {
        act(() => app.panels.emit({ kind: 'disconnected', hostId: HOST_A, nativeSession: NATIVE }));
      }
      const before = document.activeElement;
      act(() => { for (const callback of frames.splice(0)) callback(performance.now()); });
      expect(document.activeElement).toBe(interrupt === 'none' ? restored : before);
      expect(app.panels.selections).toHaveLength(1);
    },
  );

  it('retires on changed agent input, not on same-input refresh, and does not retarget or focus again', async () => {
    const panels = new MemoryPanelPort();
    const owners = holdDetailActivations(panels);
    const app = await lists({ panels });
    fireEvent.click(app.row('a'));
    const owner = owners[0]!;
    await finishDetail(owner, panels);
    const heading = screen.getByRole('heading', { name: 'Issue detail' });
    const close = screen.getByTestId('detail-close');
    close.focus();
    app.authority(null, false, [summary('a', '11', { freshPublication: false }), summary('b', '20')]);
    await waitFor(() => expect(panels.resultSends.at(-1)?.resultId).toBe('11'));
    await act(async () => panels.resultSends.at(-1)!.resolve(result('a', '11', [ROW])));
    await act(async () => panels.kindSends.at(-1)!.resolve(definition()));
    expect(heading.isConnected).toBe(true);
    expect(owner.isLive()).toBe(true);
    expect(document.activeElement).toBe(close);

    app.authority(null, false, [summary('a', '12', { freshPublication: false }), summary('b', '20')]);
    await waitFor(() => expect(panels.resultSends.at(-1)?.resultId).toBe('12'));
    const agentInput = { ...ROW, title: 'Agent-selected input', ref: { ...ROW.ref, id: '42' } };
    await act(async () => panels.resultSends.at(-1)!.resolve(result('a', '12', [agentInput])));
    await act(async () => panels.kindSends.at(-1)!.resolve(definition()));
    expect(screen.getByText(agentInput.title)).toBeTruthy();
    expect(document.activeElement).toBe(close);

    // A changed followed value is daemon authority: the webview receives this terminal
    // snapshot on the owner, not a new local gesture or a new activation to display.
    const { detailModal: { stateRetired } } = JSON.parse(readFileSync(
      resolve(import.meta.dirname, '../fixtures/ipc-contract.json'), 'utf8',
    ));
    const { event } = parseDetailEvent(stateRetired);
    if (event.type !== 'state') throw new Error('Expected a terminal modal snapshot');
    act(() => owner.update(event.views));
    act(() => owner.update([{ ...loadingDetail, title: 'An unrelated selection' }]));
    expect(screen.getByText('This detail is no longer available.')).toBeTruthy();
    expect(screen.queryByText('An unrelated selection')).toBeNull();
    expect(document.activeElement).toBe(close);
    expect(panels.selections).toHaveLength(1);
    expect(owners).toHaveLength(1);
  });

  it('never arms detail from restore, a replayed receipt, a refreshed draw, or a reconnect', async () => {
    const panels = new MemoryPanelPort();
    const owners = holdDetailActivations(panels);
    const app = await lists({ panels, initial: saved() });
    expect(panels.selections.map(({ reason }) => reason)).toEqual(['restore']);
    const restore = panels.selections[0]!;
    const outside = screen.getByRole('button', { name: 'alpha' });
    outside.focus();
    applied(panels, restore, VALUE);
    applied(panels, restore, VALUE);
    app.authority(null, false, [summary('a', '11'), summary('b', '20')]);
    await waitFor(() => expect(panels.resultSends.at(-1)?.resultId).toBe('11'));
    await act(async () => panels.resultSends.at(-1)!.resolve(result('a', '11', [ROW])));
    await act(async () => panels.kindSends.at(-1)!.resolve(definition()));
    act(() => panels.emit({ kind: 'disconnected', hostId: HOST_A, nativeSession: NATIVE }));
    await waitFor(() => expect(app.layout.calls.filter((call) => call.kind === 'watch')).toHaveLength(2));
    app.authority(null, true, [summary('a', '12'), summary('b', '20')], '8' as DecimalU64);
    expect(owners).toHaveLength(0);
    expect(screen.queryByTestId('detail-modal')).toBeNull();
    expect(document.activeElement).toBe(outside);
  });

  it('does not treat nested links or disclosure as a row activation', async () => {
    const view = { ...definition(), view: {
      node: 'list', item: { node: 'section', title: '/title', collapsible: true, children: [
        { node: 'link', label: 'Open issue in browser', url: '/url' },
      ] }, on: { click: [{ type: 'select', value: '/ref' }] },
    } };
    const app = await detailSource({ kind: view, records: [
      { ...ROW, url: 'https://example.com/issue/7' },
    ] });
    const row = bodyRow(ROW.title);
    const disclosure = row.querySelector('summary')!;
    fireEvent.click(disclosure);
    const link = within(row).getByText('Open issue in browser');
    fireEvent.click(link);
    fireEvent.keyDown(link, { key: 'Enter' });
    expect(app.panels.selections).toHaveLength(0);
    expect(app.activations).toHaveLength(0);
    row.focus();
    fireEvent.keyDown(row, { key: 'Enter' });
    expect(app.activations).toHaveLength(1);
    await finishDetail(app.activations[0]!, app.panels, [{
      ...loadingDetail, title: 'A declared future fill', plugin: { ...loadingDetail.plugin, reference: 'future@1/one' },
    }]);
    expect(screen.getByRole('heading', { name: 'A declared future fill' })).toBeTruthy();
  });

  it.each(['before row', 'while adopting', 'after detail takes focus'] as const)(
    'arbitrates canvas focus and reattach %s', async (order) => {
      installTerminalDom();
      const terminalPort = new MemoryTerminalPort();
      const fake = fakeXtermFactory();
      const panels = new MemoryPanelPort();
      const owners = holdDetailActivations(panels);
      const initial = saved({});
      initial.spaces[PATH] = { ...initial.spaces[PATH]!, focusedTile: 'left', activeTerminal: 'term-1' as TermId };
      const app = await mount({ panels, terminals: true, terminalPort, fake, initial });
      act(() => app.layout.push(HOST_A, { ...tileLayout, tabs: oneTab({ type: 'split', dir: 'h', ratio: 0.5,
        a: { type: 'tile', id: 'left', panels: [ACTIVE_TERMINAL_TAB], active: ACTIVE_TERMINAL_TAB },
        b: { type: 'tile', id: 'right', panels: ['a'], active: 'a' } }) }));
      app.authority(null, true, [summary('a', '10')]);
      let stream = await waitFor(() => {
        expect(terminalPort.streams[0]?.commands('attach')).toHaveLength(1);
        return terminalPort.streams[0]!;
      });
      await act(async () => panels.resultSends[0]!.resolve(result('a', '10', [ROW])));
      await act(async () => panels.kindSends[0]!.resolve(definition()));
      const row = bodyRow(ROW.title);
      const rail = screen.getByRole('button', { name: 'alpha' });
      if (order === 'before row') {
        rail.focus();
        fireEvent.click(rail);
        fireEvent.pointerDown(row, { pointerId: 1, button: 0 });
        fireEvent.pointerUp(row, { pointerId: 1, button: 0 });
      }
      fireEvent.click(row);
      if (order === 'before row') {
        expect(owners).toHaveLength(0);
        applied(panels, panels.selections[0]!);
      } else if (order === 'while adopting') {
        const owner = owners[0]!;
        applied(panels, owner.mutation!);
        owner.update([loadingDetail]);
        chooseIn(screen.getByTestId('terminal-switcher'), 'term-2');
        await act(async () => owner.adoption?.());
        expect(owner.retired).toBe(true);
        stream = await waitFor(() => {
          const next = terminalPort.streams.find((item) =>
            item.commands('attach').some((command) => command.op === 'attach' && command.terminal === 'term-2'));
          expect(next).toBeDefined();
          return next!;
        });
      } else {
        await finishDetail(owners[0]!, panels);
        // A reattach that completes while the shell is inert may not focus or replay later.
        act(() => {
          stream.emit(attachedEvent(1, 7));
          stream.emit(gapEvent(7, null));
        });
        await waitFor(() => expect(stream.commands('attach')).toHaveLength(2));
      }
      await act(async () => {
        stream.emit(attachedEvent(order === 'after detail takes focus' ? 2 : 1, 8));
        stream.emit(startedEvent(cursor(8, 1, 0)));
      });
      if (order === 'after detail takes focus') {
        expect(document.activeElement).toBe(screen.getByRole('heading', { name: 'Issue detail' }));
        expect(fake.instances.at(-1)?.focused).toBe(false);
        fireEvent.click(screen.getByTestId('detail-close'));
        fireEvent.focus(window);
        expect(stream.commands('focus')).toEqual([]);
      } else {
        expect(screen.queryByTestId('detail-modal')).toBeNull();
        if (order === 'while adopting') {
          expect(fake.instances.at(-1)?.focused).toBe(true);
          expect(stream.commands('focus')).toEqual([{ op: 'focus', attachment: '8' }]);
        }
      }
      expect(panels.selections).toHaveLength(1);
    },
  );
});

describe('App selection through the existing V4 draw', () => {
  it('pulls_a_reused_offer_after_panels_then_clear_and_reselection_replies_then_old_result_gone', async () => {
    const app = await mount({ initial: saved({}) });
    act(() => app.layout.push(HOST_A, tileLayout));
    app.authority(null, true, [summary('a', '10'), summary('b', '20')]);
    await waitFor(() => expect(app.panels.resultSends).toHaveLength(2));
    const oldPull = app.panels.resultSends.find((send) => send.panel === 'a')!;
    await act(async () => app.panels.resultSends.find((send) => send.panel === 'b')!.resolve(result('b', '20', [ROW])));
    await act(async () => app.panels.kindSends[0]!.resolve(definition()));
    const section = (panel: string) => document.querySelector(`section[data-panel-id="${panel}"]`) as HTMLElement;
    const row = () => within(section('b')).getByText(ROW.title).closest('[role="listitem"]')!;
    fireEvent.click(row());
    applied(app.panels, app.panels.selections[0]!, VALUE);
    fireEvent.keyDown(row(), { key: 'Escape' });
    fireEvent.click(row());
    const reused = summary('a', '10', {
      targetGeneration: '3' as DecimalU64, mark: 'stale', freshPublication: false,
    });
    // The flush announces the replacement before acknowledging either selection or rejecting
    // the pull captured before withdrawal (data_panels_wire.rs's clear/reselection ordering).
    app.authority(null, false, [reused, summary('b', '20')]);
    applied(app.panels, app.panels.selections[1]!);
    applied(app.panels, app.panels.selections[2]!, VALUE);
    expect(app.panels.resultSends).toHaveLength(2);
    await act(async () => oldPull.reject(new PanelRequestError('result_gone', 'the old offer was withdrawn')));
    await waitFor(() => expect(app.panels.resultSends).toHaveLength(3));
    expect(app.panels.resultSends[2]).toMatchObject({ panel: 'a', resultId: '10' });
    expect(section('a').getAttribute('data-view-state')).toBe('loading');
    expect(section('b').getAttribute('data-view-state')).toBe('current');
    app.authority(null, false, [reused, summary('b', '20')]);
    expect(app.panels.resultSends).toHaveLength(3);
    const retained = { ...ROW, title: 'Retained issue' };
    await act(async () => app.panels.resultSends[2]!.resolve(result('a', '10', [retained])));
    expect(app.panels.kindSends).toHaveLength(2);
    expect(within(section('a')).queryByText(retained.title)).toBeNull();
    await act(async () => app.panels.kindSends[1]!.resolve(definition()));
    expect(within(section('a')).getByText(retained.title)).toBeTruthy();
    expect(section('a').getAttribute('data-view-state')).toBe('stale');
    expect(app.panels.selections).toHaveLength(3); // Cached reuse is never absence evidence.
    app.authority(null, false, [reused, summary('b', '20')]);
    expect(app.panels.resultSends).toHaveLength(3);
  });

  it('restores_in_byte_order_before_early_gestures_and_never_restores_again_on_tab_switch', async () => {
    const app = await lists({ initial: saved({ selected_pr: '"pr"', selected_issue: VALUE }) });
    expect(app.panels.selections.map((send) => send.key)).toEqual(['selected_issue']);
    fireEvent.click(app.row('a'));
    expect(app.panels.selections).toHaveLength(1);
    applied(app.panels, app.panels.selections[0]!);
    expect(app.panels.selections[1]).toMatchObject({ reason: 'restore', key: 'selected_pr' });
    applied(app.panels, app.panels.selections[1]!);
    expect(app.panels.selections[2]).toMatchObject({ reason: 'gesture', key: 'selected_issue', valueJson: JSON.stringify(ROW.ref) });
    applied(app.panels, app.panels.selections[2]!, VALUE);
    fireEvent.click(screen.getByRole('button', { name: 'beta' }));
    fireEvent.click(screen.getByRole('button', { name: 'alpha' }));
    app.authority(null, true, [summary('a', '10'), summary('b', '20')]);
    expect(app.panels.selections).toHaveLength(3);
  });

  it('cross_plugin_tiles_mark_structurally_equal_values_and_Escape_uses_the_null_gesture_path', async () => {
    const app = await lists();
    fireEvent.click(app.row('a'));
    const gesture = app.panels.selections[0]!;
    expect(gesture).toMatchObject({ reason: 'gesture', valueJson: JSON.stringify(ROW.ref) });
    applied(app.panels, gesture, VALUE);
    expect(app.row('a').closest('[role="listitem"]')?.getAttribute('aria-current')).toBe('true');
    expect(app.row('b').closest('[role="listitem"]')?.getAttribute('aria-current')).toBe('true');
    fireEvent.click(app.row('b')); // Same value transfers the setting list.
    applied(app.panels, app.panels.selections[1]!, VALUE);
    fireEvent.keyDown(app.row('b').closest('[role="listitem"]')!, { key: 'Escape' });
    expect(app.panels.selections[2]).toMatchObject({ reason: 'gesture', valueJson: null });
    applied(app.panels, app.panels.selections[2]!);
    expect(app.row('a').closest('[role="listitem"]')?.hasAttribute('aria-current')).toBe(false);
  });

  it('list_error_revokes_sends_and_an_old_correlated_list_cannot_reauthorize_the_replacement_watch', async () => {
    const app = await lists();
    app.authority(PANELS_LOADING);
    fireEvent.click(app.row('a'));
    expect(app.panels.selections).toHaveLength(0);
    app.authority(null, false, [summary('a', '10'), summary('b', '20')]);
    expect(app.panels.selections).toHaveLength(1);
    unavailable(app.panels, app.panels.selections[0]!);
    fireEvent.click(screen.getByRole('button', { name: 'beta' }));
    fireEvent.click(screen.getByRole('button', { name: 'alpha' }));
    act(() => app.panels.emit({
      kind: 'list', hostId: HOST_A, nativeSession: NATIVE, request: '1' as DecimalU64,
      list: { ...list(), panels: [summary('a', '10'), summary('b', '20')] },
    }));
    expect(app.panels.selections).toHaveLength(1);
  });

  it('only_semantic_refusal_notifies_and_a_refused_restore_removes_only_its_still_applicable_saved_key', async () => {
    const app = await lists({ initial: saved({ selected_issue: VALUE, selected_pr: '"pr"' }) });
    const restore = app.panels.selections[0]!;
    act(() => app.panels.emit({
      ...restore, kind: 'selection_reply', outcome: 'refused', code: 'unknown_key', message: 'no setter',
    }));
    expect(screen.getByText('selection dropped')).toBeTruthy();
    const writes = app.state.writes.filter((write) => write.kind === 'space');
    expect(writes.at(-1)).toMatchObject({ state: { selectionState: { selected_pr: '"pr"' } } });
    expect(writes.at(-1)?.kind === 'space' && writes.at(-1)!.state.selectionState).not.toHaveProperty('selected_issue');
  });

  it('a_refused_restore_is_dropped_even_when_a_same_key_gesture_queues_and_is_also_refused', async () => {
    const app = await lists({ initial: saved({ selected_issue: VALUE, selected_pr: '"pr"' }) });
    fireEvent.click(app.row('a'));
    expect(app.panels.selections).toHaveLength(1);
    act(() => app.panels.emit({
      ...app.panels.selections[0]!, kind: 'selection_reply', outcome: 'refused',
      code: 'schema_mismatch', message: 'invalid saved value',
    }));
    const writes = () => app.state.writes.filter((write) => write.kind === 'space');
    expect(writes().at(-1)?.state.selectionState).toEqual({ selected_pr: '"pr"' });
    expect(app.panels.selections[1]).toMatchObject({ reason: 'restore', key: 'selected_pr' });
    applied(app.panels, app.panels.selections[1]!);
    expect(app.panels.selections[2]).toMatchObject({ reason: 'gesture', key: 'selected_issue' });
    act(() => app.panels.emit({
      ...app.panels.selections[2]!, kind: 'selection_reply', outcome: 'refused',
      code: 'schema_mismatch', message: 'invalid gesture value',
    }));
    expect(writes().at(-1)?.state.selectionState).toEqual({ selected_pr: '"pr"' });
    expect(app.row('a').closest('[role="listitem"]')?.hasAttribute('aria-current')).toBe(false);
    expect(screen.getByText('selection dropped')).toBeTruthy();

    act(() => app.panels.emit({ kind: 'disconnected', hostId: HOST_A, nativeSession: NATIVE }));
    await waitFor(() => expect(app.layout.calls.filter((call) => call.kind === 'watch')).toHaveLength(2));
    app.authority(null, true, [summary('a', '10'), summary('b', '20')], '8' as DecimalU64);
    expect(app.panels.selections.slice(3).map((send) => [send.reason, send.key])).toEqual([['restore', 'selected_pr']]);
  });

  it('an_accepted_gesture_queued_behind_a_refused_restore_writes_only_its_acknowledged_canonical_value', async () => {
    const app = await lists({
      initial: saved({ selected_issue: '{"backend":"linear","id":"0"}', selected_pr: '"pr"' }),
    });
    fireEvent.click(app.row('a'));
    expect(app.panels.selections).toHaveLength(1);
    act(() => app.panels.emit({
      ...app.panels.selections[0]!, kind: 'selection_reply', outcome: 'refused',
      code: 'schema_mismatch', message: 'invalid saved value',
    }));
    applied(app.panels, app.panels.selections[1]!);
    await act(async () => {});
    const writes = () => app.state.writes.filter((write) => write.kind === 'space');
    expect(writes().at(-1)?.state.selectionState).toEqual({ selected_pr: '"pr"' });
    expect(app.panels.selections[2]).toMatchObject({ reason: 'gesture', key: 'selected_issue' });
    applied(app.panels, app.panels.selections[2]!, VALUE);
    await act(async () => {});
    expect(writes().at(-1)?.state.selectionState).toEqual({ selected_issue: VALUE, selected_pr: '"pr"' });
    expect(app.row('a').closest('[role="listitem"]')?.getAttribute('aria-current')).toBe('true');
  });

  it('a_fresh_pull_announced_before_a_real_click_uses_the_value_and_owner_at_arrival', async () => {
    const app = await lists();
    app.authority(null, false, [summary('a', '11'), summary('b', '20')]);
    await waitFor(() => expect(app.panels.resultSends).toHaveLength(3));
    fireEvent.click(app.row('a')); // Old coherent A remains interactive while B is pulled.
    applied(app.panels, app.panels.selections[0]!, VALUE);
    await act(async () => app.panels.resultSends[2]!.resolve(result('a', '11', [])));
    expect(app.panels.selections[1]).toMatchObject({
      reason: 'cleared', valueJson: null, expectedJson: VALUE,
    });
  });

  it('same_value_transfer_to_B_prevents_A_absence_from_clearing_and_reordered_object_keys_match_B', async () => {
    const app = await lists();
    fireEvent.click(app.row('a'));
    applied(app.panels, app.panels.selections[0]!, VALUE);
    fireEvent.click(app.row('b'));
    applied(app.panels, app.panels.selections[1]!, VALUE);
    app.authority(null, false, [summary('a', '11'), summary('b', '21')]);
    await waitFor(() => expect(app.panels.resultSends).toHaveLength(4));
    await act(async () => {
      app.panels.resultSends[2]!.resolve(result('a', '11', []));
      app.panels.resultSends[3]!.resolve(result('b', '21', [{ ...ROW, ref: { backend: 'linear', id: '7' } }]));
    });
    expect(app.panels.selections).toHaveLength(2);
  });

  it('a_refused_gesture_keeps_the_previous_owner_and_future_fresh_absence_can_still_clear_it', async () => {
    const app = await lists();
    fireEvent.click(app.row('a'));
    applied(app.panels, app.panels.selections[0]!, VALUE);
    fireEvent.click(app.row('b'));
    act(() => app.panels.emit({
      ...app.panels.selections[1]!, kind: 'selection_reply', outcome: 'refused',
      code: 'schema_mismatch', message: 'invalid value',
    }));
    app.authority(null, false, [summary('a', '11'), summary('b', '20')]);
    await act(async () => app.panels.resultSends[2]!.resolve(result('a', '11', [])));
    expect(app.panels.selections[2]).toMatchObject({ reason: 'cleared', expectedJson: VALUE });
  });

  it('an_append_received_while_the_fresh_base_pull_is_held_is_not_absence_evidence', async () => {
    const app = await lists();
    fireEvent.click(app.row('a'));
    applied(app.panels, app.panels.selections[0]!, VALUE);
    app.authority(null, false, [summary('a', '11'), summary('b', '20')]);
    act(() => app.panels.emit({
      kind: 'append', hostId: HOST_A, nativeSession: NATIVE, space: PATH, panel: 'a',
      resultId: '11' as DecimalU64, fromSeq: '0' as DecimalU64, records: [ROW], linesDropped: '0' as DecimalU64,
    }));
    await act(async () => app.panels.resultSends[2]!.resolve(result('a', '11', [])));
    expect(app.panels.selections).toHaveLength(1);
  });

  it.each([
    { name: 'complete whole replacement', clears: true },
    { name: 'complete first page', paged: true, envelope: { page: { next_cursor: null, truncated: false } }, clears: true },
    { name: 'first page with more', paged: true, envelope: { page: { next_cursor: 'next', truncated: false } } },
    { name: 'truncated first page', paged: true, envelope: { page: { next_cursor: null, truncated: true } } },
    { name: 'paged result without page evidence', paged: true },
    { name: 'page metadata on a nonpaged kind', envelope: { page: { next_cursor: null, truncated: false } } },
    { name: 'partial source error', envelope: { errors: [{ source: 'source', code: 'failed', message: 'failed' }] } },
    { name: 'explicit partial', envelope: { outcome: 'partial' } },
    { name: 'capped 1000', announce: { recordsCapped: true, records: 1000 } },
    { name: 'announcement errors', announce: { errors: 1 } },
    { name: 'stream combined pull', appended: '1' },
    { name: 'trimmed pull', linesDropped: '1' },
    { name: 'retained reuse', announce: { freshPublication: false } },
    { name: 'stale publication', announce: { mark: 'stale' as const } },
    { name: 'failed publication', announce: { mark: 'failed' as const } },
  ])('refresh_evidence_$name', async ({ clears, paged, envelope, announce, appended, linesDropped }) => {
    const app = await lists({}, paged);
    fireEvent.click(app.row('a'));
    applied(app.panels, app.panels.selections[0]!, VALUE);
    app.authority(null, false, [summary('a', '11', announce), summary('b', '20')]);
    await waitFor(() => expect(app.panels.resultSends).toHaveLength(3));
    const content = result('a', '11', [], envelope);
    if (appended !== undefined) content.appended = appended as DecimalU64;
    if (linesDropped !== undefined) content.linesDropped = linesDropped as DecimalU64;
    await act(async () => app.panels.resultSends[2]!.resolve(content));
    expect(app.panels.selections).toHaveLength(clears ? 2 : 1);
    if (clears) expect(app.panels.selections[1]).toMatchObject({ reason: 'cleared', expectedJson: VALUE });
  });

  it('defers_absence_only_for_the_gesture_already_pending_at_first_arrival', async () => {
    const app = await lists();
    app.authority(null, false, [summary('a', '11'), summary('b', '20')]);
    fireEvent.click(app.row('a'));
    await act(async () => app.panels.resultSends[2]!.resolve(result('a', '11', [])));
    expect(app.panels.selections).toHaveLength(1);
    applied(app.panels, app.panels.selections[0]!, VALUE);
    expect(app.panels.selections[1]).toMatchObject({ reason: 'cleared', expectedJson: VALUE });
  });

  it('a_later_gesture_does_not_inherit_consumed_absence_evidence_across_remount', async () => {
    const app = await lists();
    app.authority(null, false, [summary('a', '11'), summary('b', '20')]);
    await act(async () => app.panels.resultSends[2]!.resolve(result('a', '11', [])));
    fireEvent.click(app.row('b'));
    applied(app.panels, app.panels.selections[0]!, VALUE);
    fireEvent.click(screen.getByRole('button', { name: 'beta' }));
    fireEvent.click(screen.getByRole('button', { name: 'alpha' }));
    act(() => app.layout.push(HOST_A, tileLayout));
    app.authority(null, true, [summary('a', '11'), summary('b', '20')]);
    await waitFor(() => expect(app.panels.resultSends).toHaveLength(5));
    await act(async () => {
      app.panels.resultSends[3]!.resolve(result('a', '11', []));
      app.panels.resultSends[4]!.resolve(result('b', '20', []));
    });
    await act(async () => {
      for (const send of app.panels.kindSends) send.resolve(definition());
    });
    expect(app.panels.selections).toHaveLength(1);
  });

  it('superseded_offer_and_late_clear_reply_cannot_erase_a_newer_gesture', async () => {
    const app = await lists();
    fireEvent.click(app.row('a'));
    applied(app.panels, app.panels.selections[0]!, VALUE);
    app.authority(null, false, [summary('a', '11'), summary('b', '20')]);
    app.authority(null, false, [summary('a', '12'), summary('b', '20')]);
    await act(async () => app.panels.resultSends[2]!.resolve(result('a', '11', [])));
    expect(app.panels.selections).toHaveLength(1);
    await act(async () => app.panels.resultSends[3]!.resolve(result('a', '12', [])));
    expect(app.panels.selections).toHaveLength(2);
    const clear = app.panels.selections[1]!;
    fireEvent.click(app.row('b'));
    applied(app.panels, clear, null);
    expect(app.panels.selections[2]).toMatchObject({ reason: 'gesture' });
    applied(app.panels, app.panels.selections[2]!, '{"id":"8"}');
    applied(app.panels, clear, null); // Already settled: stale correlation is not a second clear.
    await act(async () => {});
    const writes = app.state.writes.filter((write) => write.kind === 'space');
    expect(writes.at(-1)).toMatchObject({ state: { selectionState: { selected_issue: '{"id":"8"}' } } });
  });
});

describe('complete space replacement coordination', () => {
  async function writingApp() {
    const state = new DeferredClientStatePort();
    state.holdSpaceWrites = true;
    const mounting = mount({ state, terminals: true });
    await waitFor(() => expect(state.loads).toContain(HOST_A));
    await act(async () => {
      state.resolve(HOST_A, {
        ...saved(),
        spaces: { [PATH]: {
          ...emptySpaceState(PATH), activeTerminal: 'term-1' as TermId,
          focusedTile: 'left', activeTabs: { left: 'rec' }, selectionState: { selected_issue: VALUE },
        } },
      });
      state.resolve(HOST_B, {
        ...defaultClientState(),
        spaces: { '/remote': { ...emptySpaceState('/remote'), selectionState: { selected_issue: '"remote"' } } },
      });
    });
    const app = await mounting;
    const entry: PanelSummary = { ...summary('rec', '10'), plugin: null };
    app.panels.autoAnswer({
      rec: {
        space: PATH, id: 'rec', revision: '1' as DecimalU64, renderer: 'records', state: 'validated',
        error: null, source: '',
        descriptor: parseDescriptor({ record_type: 'combine/row@1', columns: [{ id: 'name', label: 'Name', type: 'text' }] }),
        result: parseResult([{ key: 'row', cells: { name: 'A row' } }]),
      },
    });
    act(() => app.layout.push(HOST_A, {
      ...tileLayout, tabs: oneTab({ type: 'tile', id: 'left', panels: ['rec'], active: 'rec' }),
    }));
    app.authority(null, true, [entry]);
    await waitFor(() => expect(screen.getByRole('separator', { name: 'Resize Name' })).toBeTruthy());
    return { ...app, state };
  }

  const replacements = (state: DeferredClientStatePort) => state.writes.filter((write) =>
    write.kind === 'space' && write.hostId === HOST_A && write.path === PATH);
  const chooseDeploy = () => fireEvent.click(document.querySelector('[data-term-id="term-2"] button')!);
  const resize = () => fireEvent.keyDown(screen.getByRole('separator', { name: 'Resize Name' }), { key: 'ArrowRight' });

  it('a_held_terminal_replacement_coalesces_debounced_view_state_and_a_background_clear_even_after_failure', async () => {
    const app = await writingApp();
    chooseDeploy();
    expect(replacements(app.state)).toHaveLength(1);
    expect(replacements(app.state)[0]).toMatchObject({ state: { activeTerminal: 'term-2', selectionState: { selected_issue: VALUE } } });
    resize();
    await act(() => new Promise((resolve) => setTimeout(resolve, 600)));
    fireEvent.click(screen.getByRole('button', { name: 'beta' }));
    act(() => app.panels.emit({
      kind: 'selection_cleared', hostId: HOST_A, nativeSession: NATIVE,
      space: PATH, key: 'selected_issue', reason: 'schema_changed',
    }));
    expect(replacements(app.state)).toHaveLength(1);
    await act(async () => app.state.spaceCompletions[0]!.reject(new Error('first save failed')));
    expect(replacements(app.state)).toHaveLength(2);
    const latest = replacements(app.state)[1];
    expect(latest).toMatchObject({
      state: {
        activeTerminal: 'term-2', focusedTile: 'left', activeTabs: { left: 'rec' },
        viewState: { rec: { table: { widths: { name: expect.any(Number) } } } },
      },
    });
    if (latest?.kind !== 'space') throw new Error('no latest replacement');
    expect(latest.state.selectionState).toBeUndefined();
    await act(async () => app.state.spaceCompletions[1]!.resolve());
    expect(replacements(app.state)).toHaveLength(2);
  });

  it('a_held_restore_refusal_save_does_not_overwrite_new_terminal_and_view_fields', async () => {
    const app = await writingApp();
    const restore = app.panels.selections[0]!;
    act(() => app.panels.emit({
      ...restore, kind: 'selection_reply', outcome: 'refused', code: 'unknown_key', message: 'no setter',
    }));
    expect(replacements(app.state)).toHaveLength(1);
    chooseDeploy();
    resize();
    await act(() => new Promise((resolve) => setTimeout(resolve, 600)));
    expect(replacements(app.state)).toHaveLength(1);
    // A separate host's write can complete before this one; neither completion restores a snapshot.
    act(() => app.panels.emit({
      kind: 'selection_cleared', hostId: HOST_B, nativeSession: '19' as DecimalU64,
      space: '/remote', key: 'selected_issue', reason: 'no_setter',
    }));
    expect(app.state.spaceCompletions).toHaveLength(2);
    await act(async () => app.state.spaceCompletions[1]!.resolve());
    await act(async () => app.state.spaceCompletions[0]!.resolve());
    expect(replacements(app.state)).toHaveLength(2);
    const latest = replacements(app.state)[1];
    if (latest?.kind !== 'space') throw new Error('no latest replacement');
    expect(latest.state.activeTerminal).toBe('term-2');
    expect(latest.state.selectionState).toBeUndefined();
    expect(latest.state.viewState).toHaveProperty('rec.table.widths.name');
    await act(async () => app.state.spaceCompletions[2]!.resolve());
    expect(replacements(app.state)).toHaveLength(2);
  });
});

type D2FieldSchema = {
  type: string;
  required?: readonly string[];
  properties?: Readonly<Record<string, D2FieldSchema>>;
  items?: D2FieldSchema;
};

// Check required members and field types here; the daemon validates the whole offer.
function d2CheckFields(schema: D2FieldSchema, value: unknown, path: string): void {
  switch (schema.type) {
    case 'object': {
      if (typeof value !== 'object' || value === null || Array.isArray(value)) break;
      const fields = value as JsonObject;
      for (const name of schema.required ?? []) {
        if (!Object.hasOwn(fields, name)) throw new Error(`${path}.${name} is required`);
      }
      for (const [name, field] of Object.entries(schema.properties ?? {})) {
        if (Object.hasOwn(fields, name)) d2CheckFields(field, fields[name], `${path}.${name}`);
      }
      return;
    }
    case 'array':
      if (!Array.isArray(value)) break;
      if (schema.items !== undefined) {
        const items = schema.items;
        value.forEach((item, index) => d2CheckFields(items, item, `${path}[${index}]`));
      }
      return;
    case 'string':
      if (typeof value === 'string') return;
      break;
    case 'integer':
      if (Number.isInteger(value)) return;
      break;
    default:
      throw new Error(`${path}: unsupported field type ${schema.type}`);
  }
  throw new Error(`${path} must be ${schema.type}`);
}

type D2Envelope = (typeof d2Fixture)[keyof typeof d2Fixture];

function d2Offer(
  panel: string, title: string, reference: string, kindId: string, kindHash: string,
  kind: JsonObject, envelope: D2Envelope, id: string, generation: string,
) {
  const descriptorHash = `${kindId}-descriptor`;
  const descriptor = parseDescriptor({ columns: null, record_type: kind.record, x_axis: null });
  const parsed = parseResult(envelope);
  if (descriptor === null || parsed === null) throw new Error(`Invalid offer for ${panel}`);
  const entry = summary(panel, id, {
    generation: generation as DecimalU64, targetGeneration: generation as DecimalU64,
    descriptorHash, recordType: descriptor.recordType, records: parsed.records.length,
    bytes: new TextEncoder().encode(JSON.stringify(envelope)).length,
  });
  const content: PanelResultContent = {
    space: PATH, panel, resultId: id as DecimalU64, descriptorHash, kindHash, descriptor, result: parsed,
    appended: '0' as DecimalU64, linesDropped: '0' as DecimalU64,
  };
  return {
    entry: {
      ...entry, title,
      plugin: { ...entry.plugin!, reference, kind: { id: kindId, hash: kindHash }, selectionEmpty: false },
    },
    content, kind,
  };
}

describe('D2 placed Jira detail follows GitHub PR rows', () => {
  afterEach(() => {
    forgetPanelView(HOST_A, PATH, 'd2-github-prs');
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  });

  it('d2_pr_rows_update_then_empty_the_same_placed_jira_detail', async () => {
    measureRows();
    const panels = new MemoryPanelPort();
    const activations = holdDetailActivations(panels);
    const app = await mount({ panels, initial: saved({}) });
    const prPanel = 'd2-github-prs';
    const jiraPanel = 'd2-jira-detail';
    const pr = d2Offer(prPanel, 'GitHub PR List', 'github@2/pull-requests', 'combine/pr-list', '10'.repeat(32),
      shippedKind('pr-list'), d2Fixture.pr_list, '10', '4');
    const jiraKind = shippedKind('issue-detail');
    const jira = (envelope: D2Envelope, id: string, generation: string) =>
      d2Offer(jiraPanel, 'Jira Issue Detail', 'jira@2/issue-detail', 'combine/issue-detail', '20'.repeat(32),
        jiraKind, envelope, id, generation);
    const populated = jira(d2Fixture.jira_detail, '20', '2');
    const empty = jira(d2Fixture.jira_empty, '21', '3');

    async function answerPublicPull(offer: ReturnType<typeof d2Offer>, index: number) {
      const { panel, resultId, kindHash } = offer.content;
      await waitFor(() => expect(panels.resultSends[index]).toMatchObject({ hostId: HOST_A, space: PATH, panel, resultId }));
      expect(panels.resultSends).toHaveLength(index + 1);
      const kindStart = panels.kindSends.length;
      await act(async () => panels.resultSends[index]!.resolve(offer.content));
      const kindRequest = panels.kindSends.slice(kindStart).find((send) => send.hash === kindHash);
      if (kindRequest !== undefined) {
        expect(kindRequest.hostId).toBe(HOST_A);
        await act(async () => kindRequest.resolve(offer.kind));
      }
    }

    act(() => app.layout.push(HOST_A, { ...tileLayout, tabs: oneTab({ type: 'split', dir: 'h', ratio: 0.5,
      a: { type: 'tile', id: 'left', panels: [prPanel], active: prPanel },
      b: { type: 'tile', id: 'right', panels: [jiraPanel], active: jiraPanel },
    }) }));
    app.authority(null, true, [pr.entry, { ...populated.entry, state: 'fetching',
      plugin: { ...populated.entry.plugin, announcement: null },
    }]);
    await answerPublicPull(pr, 0);

    const prTab = screen.getByRole('tab', { name: 'GitHub PR List', selected: true });
    const jiraTab = screen.getByRole('tab', { name: 'Jira Issue Detail', selected: true });
    const jiraTile = jiraTab.closest<HTMLElement>('[data-tile-id="right"]')!;
    const jiraSection = jiraTile.querySelector<HTMLElement>(`section[data-panel-id="${jiraPanel}"]`)!;
    expect(prTab.closest('[data-tile-id="left"]')).not.toBeNull();
    expect(jiraSection).not.toBeNull();
    expect(jiraTile).not.toBe(prTab.closest('[data-tile-id]'));

    async function clickPr(index: number, row: HTMLElement) {
      const record = d2Fixture.pr_list.records[index]!;
      fireEvent.click(row);
      expect(activations).toHaveLength(index + 1);
      expect(panels.selections).toHaveLength(index + 1);
      const owner = activations[index]!;
      expect(owner.scope).toEqual({ hostId: HOST_A, nativeSession: NATIVE, space: PATH });
      expect(owner.activation).toBe(String(index + 2));
      expect(owner.source).toEqual({
        sourcePanel: prPanel, firstResultId: '10', rowResultId: '10', rowIndex: index, targetGeneration: '4', layoutTab: 'main',
        shownPanels: [prPanel, jiraPanel],
      });
      expect(owner.mutation).toEqual({
        hostId: HOST_A, nativeSession: NATIVE, space: PATH, key: 'selected_pr', reason: 'gesture',
        valueJson: JSON.stringify(record.ref), mutation: expect.stringMatching(/\S/),
      });
      expect(owner.mutation).toBe(panels.selections[index]);
      expect(owner.mutation!.mutation).not.toBe(activations[index - 1]?.mutation?.mutation);
      expect(owner.receiptDelivered).toBe(false);
      expect(owner.retired).toBe(false);
      expect(panels.resultSends).toHaveLength(index + 1);

      applied(panels, owner.mutation!);
      expect(owner.receiptDelivered).toBe(true);
      await act(async () => owner.admit('pinned'));
      expect(owner.retired).toBe(true);
      expect(screen.queryByTestId('detail-modal')).toBeNull();
    }

    const first = d2Fixture.pr_list.records[0]!;
    const second = d2Fixture.pr_list.records[1]!;
    await screen.findByText(first.title);
    const firstRow = bodyRow(first.title);
    const secondRow = bodyRow(second.title);
    expect(firstRow.closest('[data-tile-id="left"]')).toBe(prTab.closest('[data-tile-id="left"]'));
    expect(secondRow.closest('[data-tile-id="left"]')).toBe(prTab.closest('[data-tile-id="left"]'));
    await clickPr(0, firstRow);
    expect(document.activeElement).toBe(firstRow);
    app.authority(null, false, [pr.entry, populated.entry]);
    await answerPublicPull(populated, 1);
    const { issue, body_markdown: body } = d2Fixture.jira_detail.records[0]!;
    const detail = within(jiraSection);
    for (const marker of [issue.ref.id, issue.title, body]) {
      expect((await detail.findByText(marker)).closest('[hidden]')).toBeNull();
    }
    expect(jiraSection.getAttribute('data-view-state')).toBe('current');

    // This base predates the inactive-row click fix. ArrowDown uses the real roving focus path.
    expect(document.activeElement).toBe(firstRow);
    fireEvent.keyDown(firstRow, { key: 'ArrowDown' });
    expect(document.activeElement).toBe(secondRow);
    expect(activations).toHaveLength(1);
    expect(panels.selections).toHaveLength(1);
    await clickPr(1, secondRow);
    expect(detail.queryByText('No issue selected.')).toBeNull();
    expect(detail.getByText(body).closest('[hidden]')).toBeNull();
    app.authority(null, false, [pr.entry, empty.entry]);
    await answerPublicPull(empty, 2);

    const emptyMessage = await detail.findByText('No issue selected.');
    expect(emptyMessage.closest('[hidden]')).toBeNull();
    expect(jiraSection.getAttribute('data-view-state')).toBe('current');
    expect(jiraSection.closest('[data-tile-id="right"]')).toBe(jiraTile);
    expect(screen.getByRole('tab', { name: 'Jira Issue Detail', selected: true })).toBe(jiraTab);
    expect(detail.queryByText(issue.title)).toBeNull();
    expect(detail.queryByText(body)).toBeNull();
  });

  it('d2_pr_jira_offer_shapes_match_shipped_contracts', () => {
    const { pr_list: list, jira_detail: populated, jira_empty: empty } = d2Fixture;
    const prKind = shippedKind('pr-list');
    const issueKind = shippedKind('issue-detail');
    expect(prKind).toMatchObject({
      record: 'combine/pull_request@1',
      selection: { sets: 'selected_pr', value: '/ref', schema: d2PrSchema.properties.ref },
      paging: { mode: 'snapshot', key: '/ref' },
      view: { on: { click: [{ type: 'select', value: '/ref' }] } },
    });
    expect(issueKind.record).toBe('combine/issue_detail@1');
    expect(issueKind).not.toHaveProperty('paging');
    expect(list.type).toBe(prKind.record);
    expect(list.page).toEqual({ next_cursor: null, truncated: false });
    expect(list.records.map((record) => record.ref.id)).toEqual(['21', '22']);
    list.records.forEach((record, index) => d2CheckFields(d2PrSchema, record, `pr_list.records[${index}]`));
    expect(populated.type).toBe(issueKind.record);
    expect(populated).not.toHaveProperty('page');
    expect(populated.records).toHaveLength(1);
    d2CheckFields(d2IssueDetailSchema, populated.records[0], 'jira_detail.records[0]');
    expect(empty).toEqual({ type: issueKind.record, records: [] });

    const prWithoutAuthor = structuredClone(list.records[0]!);
    Reflect.deleteProperty(prWithoutAuthor, 'author');
    expect(() => d2CheckFields(d2PrSchema, prWithoutAuthor, 'pr_list.records[0]'))
      .toThrow('pr_list.records[0].author is required');
    const detailWithoutUpdatedAt = structuredClone(populated.records[0]!);
    Reflect.deleteProperty(detailWithoutUpdatedAt.issue, 'updated_at');
    expect(() => d2CheckFields(d2IssueDetailSchema, detailWithoutUpdatedAt, 'jira_detail.records[0]'))
      .toThrow('jira_detail.records[0].issue.updated_at is required');
  });
});

describe('which held values the app sent again', () => {
  const space = { hostId: HOST_A, path: PATH };

  /** The selections of one watched space, its saved value restored and accepted. */
  function restored() {
    const panels = new MemoryPanelPort();
    const states = new Map([[HOST_A, saved()]]);
    const statesRef = { current: states };
    const { result } = renderHook(() => useSpaceSelection(panels, states, statesRef, () => {}));
    act(() => {
      result.current.onWatch(space);
      result.current.onAuthority(space, NATIVE, list());
    });
    const mutation = panels.selections[0]!;
    act(() => result.current.onEvent({ ...mutation, kind: 'selection_reply', outcome: 'applied', valueJson: VALUE }));
    const resent = () => result.current.view(space, 1).resent!.has('selected_issue');
    expect(resent()).toBe(true);
    return { selections: result, resent };
  }

  it('not_one_cleared', () => {
    const { selections, resent } = restored();
    act(() => selections.current.onEvent({
      kind: 'selection_cleared', hostId: HOST_A, nativeSession: NATIVE, space: PATH, key: 'selected_issue', reason: 'no_setter',
    }));
    expect(resent()).toBe(false);
  });

  it('not_one_a_related_record_committed', () => {
    const { selections, resent } = restored();
    let mutation = '';
    const request = { hostId: HOST_A, space: PATH, detail: { current: () => true } } as unknown as RelatedRefChange;
    act(() => void selections.current.related(space, request, () => ({
      owner: {
        enqueue: (sent: { mutation: string }) => {
          mutation = sent.mutation;
          return Promise.resolve('1' as DecimalU64);
        },
        receipt: () => {},
      } as unknown as HeldDetail,
      current: () => true, cancel: () => {}, watch: () => true, admit: () => true, refuse: () => {},
    })));
    expect(resent()).toBe(true);
    act(() => selections.current.onEvent({
      kind: 'selection_reply', outcome: 'applied', hostId: HOST_A, nativeSession: NATIVE, space: PATH, mutation,
      key: 'selected_issue', valueJson: VALUE,
    }));
    expect(resent()).toBe(false);
  });
});

describe('what a page of a plugin selects', () => {
  const at = { hostId: HOST_A, path: PATH };
  const BOARD = { hostId: HOST_A, space: PATH, panel: 'board' };
  const ONE = '{"id":1}';

  /** The queue of all selections and one open page, with nothing saved unless given. */
  async function open(initial: Record<string, string> = {}) {
    const panels = new MemoryPanelPort();
    const port = new MemoryWebPagePort();
    const pages = new WebPages(port);
    const states = new Map([[HOST_A, saved(initial)]]);
    const statesRef = { current: states };
    const tell = (space: { path: string }, values: Readonly<Record<string, string>>, number: number) => port.selection(HOST_A, space.path, values, number);
    const watched = () => pages.watch();
    const { result } = renderHook(() => useSpaceSelection(panels, states, statesRef, () => {}, tell, watched));
    pages.selectWith(result.current.fromPage);
    await Promise.resolve();
    act(() => {
      result.current.onWatch(at);
      result.current.onAuthority(at, NATIVE, list());
    });
    pages.attach(BOARD, { hole: document.createElement('div'), onPress: () => {}, onLeave: () => {} });
    port.say('board', { type: 'loaded', version: 'v1' });
    let shown = { view: 4, document: 1 };
    const loads = (now: Partial<typeof shown> = {}) => {
      shown = { ...shown, ...now };
      act(() => port.say('board', { type: 'document', ...shown }));
    };
    loads();
    const wants = (call: number, valueJson: string | null = ONE, key = 'issue', by = port.by(shown)) =>
      act(() => port.say('board', { type: 'select', by, call, key, valueJson }));
    const reply = (index: number, outcome: { outcome: 'applied' | 'ignored'; valueJson: string | null } | { outcome: 'refused' | 'unavailable'; code: string; message: string }) =>
      act(async () => {
        const { hostId, nativeSession, space, mutation, key } = panels.selections[index]!;
        result.current.onEvent({ kind: 'selection_reply', hostId, nativeSession, space, mutation, key, ...outcome });
      });
    const why = () => port.answers.map(({ call, problem }) => [call, problem?.why ?? null]);
    return { panels, port, pages, selections: result, wants, loads, reply, why };
  }

  it('goes through the queue of all selections, and its script hears what came of it', async () => {
    const { panels, port, selections, wants, reply, why } = await open({ team: '"a"' });
    // The pages hear nothing before what was saved is selected again.
    expect(port.selections).toEqual([]);
    wants(1);
    expect(panels.selections).toHaveLength(1);
    await reply(0, { outcome: 'applied', valueJson: '"a"' });
    expect(port.selections).toEqual([{ space: PATH, values: { team: '"a"' } }]);
    expect(panels.selections[1]).toMatchObject({ key: 'issue', valueJson: ONE, reason: 'gesture' });
    expect(why()).toEqual([]);
    await reply(1, { outcome: 'applied', valueJson: ONE });
    expect(port.selections.at(-1)).toEqual({ space: PATH, values: { issue: ONE, team: '"a"' } });
    expect(why()).toEqual([[1, null]]);
    // A value the host doesn't take is the page's own trouble.
    wants(2, '"wrong"');
    await reply(2, { outcome: 'refused', code: 'invalid_value', message: 'not an issue' });
    expect(port.answers.at(-1)).toEqual({ view: 4, call: 2, problem: { why: 'refused', text: 'not an issue' } });
    expect(selections.current.notice).toBeNull();
    // One that has to be asked again is still waited for.
    wants(3, null);
    await reply(3, { outcome: 'unavailable', code: 'invalid_request', message: "the space's selection bindings are still loading; try again" });
    expect(why()).toHaveLength(2);
    act(() => selections.current.onAuthority(at, NATIVE, list()));
    await reply(4, { outcome: 'applied', valueJson: null });
    expect(port.selections.at(-1)).toEqual({ space: PATH, values: { team: '"a"' } });
    expect(why()).toEqual([[1, null], [2, 'refused'], [3, null]]);
    expect(port.selections).toHaveLength(3);
  });

  it('a replaced page selects nothing', async () => {
    const { panels, port, pages, selections, wants, loads, reply, why } = await open();
    wants(1);
    wants(2, '{"id":2}');
    expect(panels.selections).toHaveLength(1);
    act(() => pages.reload(BOARD));
    // What was sent already still lands.
    await reply(0, { outcome: 'applied', valueJson: ONE });
    expect(why()).toEqual([[2, 'dropped'], [1, null]]);
    expect(panels.selections).toHaveLength(1);
    // Nor does one whose space was left.
    act(() => port.say('board', { type: 'loaded', version: 'v1' }));
    loads({ view: 5 });
    wants(3);
    wants(4);
    act(() => selections.current.onWatch({ hostId: HOST_A, path: '/src/beta' }));
    expect(why().slice(2)).toEqual([[4, 'dropped']]);
    wants(5);
    await reply(1, { outcome: 'applied', valueJson: ONE });
    expect(why().slice(3)).toEqual([[5, 'dropped'], [3, null]]);
    expect(panels.selections).toHaveLength(2);
  });

  it('a document that the page loaded itself takes over nothing of the one before', async () => {
    const { panels, wants, loads, reply, why } = await open();
    wants(1);
    wants(2, '{"id":2}');
    loads({ document: 2 });
    await reply(0, { outcome: 'applied', valueJson: ONE });
    expect(panels.selections).toHaveLength(1);
    expect(why()).toEqual([[2, 'dropped'], [1, null]]);
    wants(3);
    expect(panels.selections).toHaveLength(2);
  });

  it('counts only for the watch it was made in', async () => {
    const { panels, port, selections, wants, reply, why } = await open();
    const away = () => act(() => selections.current.onWatch({ hostId: HOST_A, path: '/src/beta' }));
    const back = () => act(() => {
      selections.current.onWatch(at);
      selections.current.onAuthority(at, NATIVE, list());
    });
    const before = port.by();
    // One is sent, and has to be asked again once the user is back.
    wants(1);
    away();
    back();
    await reply(0, { outcome: 'unavailable', code: 'invalid_request', message: "the space's selection bindings are still loading; try again" });
    expect(why()).toEqual([[1, 'dropped']]);
    // Another arrives only then.
    wants(2, ONE, 'issue', before);
    expect(why()).toEqual([[1, 'dropped'], [2, 'dropped']]);
    expect(panels.selections).toHaveLength(1);
    // Over another connection it is another watch too.
    const last = port.by();
    act(() => selections.current.onEvent({ kind: 'disconnected', hostId: HOST_A, nativeSession: NATIVE }));
    expect(port.by()).not.toEqual(last);
    back();
    wants(3);
    expect(why()).toHaveLength(3);
  });

  it('hears that it is done once the app has the value', async () => {
    const { port, wants, reply, why } = await open();
    let arrive = (): void => {};
    port.hands = new Promise((resolve) => { arrive = resolve; });
    wants(1);
    await reply(0, { outcome: 'applied', valueJson: ONE });
    expect(port.selections.at(-1)).toEqual({ space: PATH, values: { issue: ONE } });
    expect(why()).toEqual([]);
    await act(async () => arrive());
    expect(why()).toEqual([[1, null]]);
    const [first] = port.numbers;
    expect(port.numbers).toEqual([first, first! + 1]);
  });

  it("hears that the app didn't get the value, which is told again with the next change", async () => {
    const said = vi.spyOn(console, 'error').mockImplementation(() => {});
    const { port, wants, reply, why } = await open();
    port.hands = Promise.reject(new Error('gone'));
    port.hands.catch(() => {});
    wants(1);
    await reply(0, { outcome: 'applied', valueJson: ONE });
    expect(why()).toEqual([[1, 'unknown']]);
    port.hands = Promise.resolve();
    // The very same value: it isn't taken for one that the pages have.
    wants(2);
    await reply(1, { outcome: 'ignored', valueJson: ONE });
    expect(port.selections.slice(-2)).toEqual([1, 2].map(() => ({ space: PATH, values: { issue: ONE } })));
    expect(why()).toEqual([[1, 'unknown'], [2, null]]);
    expect(said).toHaveBeenCalledOnce();
    said.mockRestore();
  });

  it('Reload leaves a view whose document nobody told of yet', async () => {
    const { panels, port, pages, wants, loads, why } = await open();
    act(() => port.say('board', { type: 'loading', version: 'v2', view: 5 }));
    act(() => pages.reload(BOARD));
    loads({ view: 5 });
    wants(1);
    expect(why()).toEqual([[1, 'dropped']]);
    act(() => port.say('board', { type: 'loading', version: 'v2', view: 6 }));
    loads({ view: 6 });
    wants(2);
    expect(panels.selections).toHaveLength(1);
  });

  it('hears of a host that is gone, or silent', async () => {
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
    try {
      const { panels, selections, wants, why } = await open();
      wants(1);
      act(() => void vi.advanceTimersByTime(15_000));
      expect(why()).toEqual([[1, 'unknown']]);
      panels.selectionError = new Error('not connected');
      wants(2);
      await act(async () => {});
      expect(why().slice(1)).toEqual([[2, 'offline']]);
      panels.selectionError = null;
      wants(3);
      wants(4);
      act(() => selections.current.onEvent({ kind: 'disconnected', hostId: HOST_A, nativeSession: NATIVE }));
      expect(why().slice(2)).toEqual([[4, 'offline'], [3, 'offline']]);
      wants(5);
      expect(why().at(-1)).toEqual([5, 'offline']);
    } finally {
      vi.useRealTimers();
    }
  });
});
