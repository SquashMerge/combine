import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { HostId } from '../../src/model/ids';
import { DataPanel, type DataPanelProps } from '../../src/panels/DataPanel';
import { createPageAttempts } from '../../src/panels/laterPages';
import { MemoryOpenUrlPort } from '../support/memoryOpenUrlPort';
import { MemoryPanelPort } from '../support/memoryPanelPort';
import type { DecimalU64 } from '../../src/model/ids';
import type {
  PanelContent,
  PanelEntry,
  PanelResultContent,
  PanelState,
  PanelSummary,
  PanelsEvent,
  PluginPanel,
  ResultAnnouncement,
} from '../../src/model/panels';
import { timeLabels } from '../../src/model/chartAxis';
import { localZone } from '../../src/model/localZone';
import { PanelRequestError } from '../../src/model/panels';
import { parseDescriptor, parseResult, type JsonObject } from '../../src/model/records';
import { resizeCharts, sizeCharts } from '../support/chartSize';
import * as lazy from '../../src/renderers/lazy';

vi.mock(import('../../src/renderers/lazy'), { spy: true });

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


const HOST = 'host-1' as HostId;

const SERIES = 'combine/series@1';

function chartResult(resultId: string, ys: number[]): PanelResultContent {
  const descriptor = parseDescriptor({ record_type: SERIES, x_axis: 'category' });
  const result = parseResult({
    type: SERIES,
    records: ys.map((y, i) => ({ series: 'cpu', x: `x${i}`, y })),
  });
  if (descriptor === null || result === null) throw new Error('bad fixture');
  return { ...resultContent(resultId), descriptor, result };
}

function staticChart(revision: string): PanelContent {
  const { descriptor, result } = chartResult('1', [1, 2, 3]);
  return { ...staticContent(revision), descriptor, result };
}

interface Seen {
  states: Set<string | null>;
  /** Every moment the content was hidden or empty, or the header said Loading…. */
  gaps: string[];
  stop: () => void;
}

/** Records every `data-view-state` and every moment the drawn content is hidden or empty. */
function watch(section: HTMLElement): Seen {
  const seen: Seen = { states: new Set(), gaps: [], stop: () => undefined };
  const look = (): void => {
    seen.states.add(section.getAttribute('data-view-state'));
    const content = section.querySelector<HTMLElement>('.data-panel-content');
    if (content === null || content.hidden || content.childElementCount === 0) seen.gaps.push('content hidden or empty');
    const word = section.querySelector('.data-panel-word')?.textContent;
    if (word === 'Loading…') seen.gaps.push('header says Loading…');
  };
  look();
  const observer = new MutationObserver(look);
  observer.observe(section, { subtree: true, childList: true, attributes: true });
  seen.stop = () => {
    look();
    observer.disconnect();
  };
  return seen;
}

function mount(entry: PanelEntry, port = new MemoryPanelPort(), initial?: Partial<DataPanelProps>) {
  const props = (next: PanelEntry, session: number, overrides?: Partial<DataPanelProps>): DataPanelProps => ({
    hostId: HOST,
    space: '/work',
    panelId: 'p',
    focused: false,
    entry: next,
    session,
    connected: true,
    now: () => NOW,
    port,
    ...overrides,
  });
  const view = render(<DataPanel {...props(entry, 1, initial)} />);
  return {
    port,
    rerender: (next: PanelEntry, session = 1, overrides?: Partial<DataPanelProps>) =>
      view.rerender(<DataPanel {...props(next, session, { ...initial, ...overrides })} />),
    section: () => view.container.querySelector('section.data-panel') as HTMLElement,
  };
}

const state = (section: HTMLElement) => section.getAttribute('data-view-state');
const pending = (section: HTMLElement) => section.querySelector('.data-panel-pending')?.textContent;
const staticEntry = (revision: string): PanelEntry => ({ kind: 'listed', summary: staticSummary(revision) });

async function shownPlugin(first: PanelResultContent, id = '5') {
  const mounted = mount(pluginEntry(id));
  await waitFor(() => expect(mounted.port.resultSends).toHaveLength(1));
  act(() => mounted.port.resultSends[0]?.resolve(first));
  await waitFor(() => expect(state(mounted.section())).toBe('current'));
  return mounted;
}

function expectKept(seen: Seen, section: HTMLElement, rows: string): void {
  seen.stop();
  expect(seen.gaps).toEqual([]);
  expect(seen.states.has('loading')).toBe(false);
  expect(section.querySelector(rows)).not.toBeNull();
}

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  document.body.replaceChildren();
});

describe('selection-empty withdrawal at result ingress', () => {
  it('withdraws_the_draw_kind_and_append_work_immediately_and_rejects_late_replies', async () => {
    const panel = mount(kindEntry('5', HASH_A));
    await act(async () => panel.port.resultSends[0]!.resolve(ownResult('5', HASH_A, 'Ada')));
    await act(async () => panel.port.kindSends[0]!.resolve(ownDefinition({
      node: 'list', item: { node: 'text', value: '/customer' },
    })));
    expect(screen.getByText('Ada')).toBeTruthy();
    panel.rerender(kindEntry('6', HASH_B));
    await act(async () => panel.port.resultSends[1]!.resolve(ownResult('6', HASH_B, 'Late')));
    expect(panel.port.kindSends).toHaveLength(2);
    const empty = pluginEntry(null, { plugin: { kind: { id: 'jira/customers', hash: HASH_B }, selectionEmpty: true } });
    panel.rerender(empty);
    expect(state(panel.section())).toBe('empty');
    expect(screen.queryByText('Ada')).toBeNull();
    expect(panel.port.resultSends).toHaveLength(2);
    act(() => panel.port.emitAppend(HOST, '/work', 'p', '6' as DecimalU64, '0' as DecimalU64, [{ customer: 'Append' }]));
    await act(async () => panel.port.kindSends[1]!.resolve(ownDefinition({
      node: 'list', item: { node: 'text', value: '/customer' },
    })));
    expect(state(panel.section())).toBe('empty');
    expect(screen.queryByText('Late')).toBeNull();
    expect(screen.queryByText('Append')).toBeNull();
  });

  it('null_without_empty_still_loads_and_a_successful_zero_record_result_is_a_normal_draw', async () => {
    const panel = mount(pluginEntry(null));
    expect(state(panel.section())).toBe('loading');
    panel.rerender(pluginEntry('5'));
    await act(async () => panel.port.resultSends[0]!.resolve(resultContent('5', 0)));
    await waitFor(() => expect(state(panel.section())).toBe('current'));
  });
});

const HASH_A = 'ab'.repeat(32);
const HASH_B = 'cd'.repeat(32);
const HASH_C = 'ef'.repeat(32);
const OWN = 'jira/customers@1';

function ownResult(id: string, hash: string, customer: string): PanelResultContent {
  const result = parseResult([{ customer }]);
  if (result === null) throw new Error('bad result');
  return { ...resultContent(id, 1, [], OWN), result, kindHash: hash };
}

function ownDefinition(view: JsonObject): JsonObject {
  return { record: { type: 'object', properties: { customer: { type: 'string' } } }, view };
}

function kindEntry(id: string, hash: string, announce?: Partial<ResultAnnouncement>): PanelEntry {
  return pluginEntry(id, { plugin: { kind: { id: 'jira/customers', hash } }, announce });
}

function gate() {
  let open = (): void => { throw new Error('gate is not set'); };
  const promise = new Promise<void>((resolve) => { open = resolve; });
  return { open, promise };
}

const preparedTree: JsonObject = {
  node: 'section', title: 'Customer details', children: [
    { node: 'table', columns: [{ label: 'Customer', cell: { node: 'text', value: '/customer' } }] },
    { node: 'markdown', value: '**{/customer}** <img src=x onerror=alert(1)>' },
  ],
};

describe('a data panel refreshing', () => {
  it('a_plugin_log_refresh_never_renders_empty_or_loading', async () => {
    const mounted = await shownPlugin(resultContent('5'));
    const seen = watch(mounted.section());
    mounted.rerender(pluginEntry('6'));
    await waitFor(() => expect(mounted.port.resultSends).toHaveLength(2));
    expect(pending(mounted.section())).toBe('· loading newer…');
    expect(mounted.section().textContent).toContain('line 1');
    act(() => mounted.port.resultSends[1]?.resolve(resultContent('6', 3)));
    await waitFor(() => expect(mounted.section().querySelectorAll('.records-log-line')).toHaveLength(3));
    expectKept(seen, mounted.section(), '.records-log-line');
  });

  it('keeps the existing log while the next result has no matched kind definition', async () => {
    const mounted = await shownPlugin(resultContent('5'));
    const shown = mounted.section().querySelector('[role="log"]');
    const hash = 'ab'.repeat(32);
    mounted.rerender(pluginEntry('6', { plugin: { kind: { id: 'jira/issues', hash } } }));
    await waitFor(() => expect(mounted.port.resultSends).toHaveLength(2));
    await act(async () => {
      mounted.port.resultSends[1]?.resolve({ ...resultContent('6', 3), kindHash: hash });
    });
    expect(mounted.section().querySelector('[role="log"]')).toBe(shown);
    expect(mounted.section().querySelectorAll('.records-log-line')).toHaveLength(2);
    expect(mounted.section().textContent).not.toContain('line 2');
    // Pulled and waiting for its kind: not greyed, only the status says so.
    expect(shown?.closest('.data-panel-content')?.hasAttribute('data-greyed')).toBe(false);
    expect(pending(mounted.section())).toBe('· loading newer…');
    await act(async () => mounted.port.kindSends[0]?.reject(new PanelRequestError('invalid_request', 'definition gone')));
    expect(screen.getByRole('alert').textContent).toContain("Couldn't load the newer result: definition gone");
    expect(mounted.section().querySelector('[role="log"]')).toBe(shown);
    expect(shown?.closest('.data-panel-content')?.getAttribute('data-greyed')).toBe('true');
  });

  it.each(['table first', 'Markdown first'])('prepares the actual modules offscreen (%s), then reveals at zero size', async (order) => {
    const actual = await vi.importActual<typeof lazy>('../../src/renderers/lazy');
    const tableGate = gate();
    const markdownGate = gate();
    const table = vi.mocked(lazy.loadRecordsTable).mockImplementationOnce(async () => {
      const [factory] = await Promise.all([actual.loadRecordsTable(), tableGate.promise]);
      return factory;
    });
    const markdown = vi.mocked(lazy.renderSource).mockImplementationOnce(async (...args) => {
      const [sanitized] = await Promise.all([actual.renderSource(...args), markdownGate.promise]);
      return sanitized;
    });
    const mounted = await shownPlugin(resultContent('5'));
    const old = screen.getByRole('log');
    const focus = screen.getByRole('button', { name: 'Pause log' });
    focus.focus();
    const seen = watch(mounted.section());
    vi.stubGlobal('ResizeObserver', class {
      observe() {}
      disconnect() {}
    });
    const height = vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockReturnValue(0);
    const width = vi.spyOn(HTMLElement.prototype, 'clientWidth', 'get').mockReturnValue(0);
    table.mockClear();
    markdown.mockClear();

    mounted.rerender(kindEntry('6', HASH_B));
    await act(async () => mounted.port.resultSends[1]?.resolve(ownResult('6', HASH_A, 'Ada')));
    expect(mounted.port.kindSends[0]?.hash).toBe(HASH_A);
    await act(async () => mounted.port.kindSends[0]?.resolve(ownDefinition(preparedTree)));
    const staging = screen.getByTestId('kind-result-view');
    const stillPreparing = () => {
      expect(staging.hasAttribute('hidden')).toBe(true);
      expect(staging.hasAttribute('inert')).toBe(true);
      expect(staging.childElementCount).toBe(0);
      expect(screen.queryByTestId('view-table')).toBeNull();
      expect(screen.queryByText('Loading Markdown…')).toBeNull();
      expect(screen.getByRole('log')).toBe(old);
      expect(document.activeElement).toBe(focus);
    };
    stillPreparing();
    const finishTable = () => act(async () => { tableGate.open(); await table.mock.results[0]?.value; });
    const finishMarkdown = () => act(async () => { markdownGate.open(); await markdown.mock.results[0]?.value; });
    const [first, last] = order === 'table first' ? [finishTable, finishMarkdown] : [finishMarkdown, finishTable];
    await first();
    stillPreparing();
    await last();

    expect(screen.getByTestId('kind-result-view')).toBe(staging);
    expect(staging.dataset.viewPhase).toBe('drawn');
    expect(staging.hasAttribute('inert')).toBe(false);
    expect(screen.getByText('Ada', { selector: 'strong' })).toBeTruthy();
    expect(staging.querySelector('img,[onerror]')).toBeNull();
    expect(screen.queryByRole('log')).toBeNull();
    expect(screen.queryByRole('grid')).toBeNull();
    expectKept(seen, mounted.section(), '[data-testid="view-markdown"]');

    const details = staging.querySelector('details')!;
    details.open = false;
    height.mockReturnValue(100);
    width.mockReturnValue(450);
    fireEvent(details, new Event('toggle'));
    expect(screen.queryByRole('grid')).toBeNull();
    details.open = true;
    fireEvent(details, new Event('toggle'));
    expect(screen.getByRole('gridcell').textContent).toBe('Ada');
    expect(table).toHaveBeenCalledTimes(1);
    expect(markdown).toHaveBeenCalledTimes(1);
  });

  it('reuses a matching definition only in the live panel session and ignores lookups retired by reconnect or identity', async () => {
    const mounted = mount(kindEntry('5', HASH_A));
    const definition = ownDefinition({ node: 'text', value: '/customer' });
    const { port } = mounted;
    await act(async () => port.resultSends[0]?.resolve(ownResult('5', HASH_A, 'previous')));
    await act(async () => port.kindSends[0]?.resolve(definition));
    const previous = screen.getByText('previous');
    mounted.rerender(kindEntry('5', HASH_B));
    expect(screen.getByText('previous')).toBe(previous);
    expect(port.resultSends).toHaveLength(1);
    mounted.rerender(kindEntry('6', HASH_B));
    await act(async () => port.resultSends[1]?.resolve(ownResult('6', HASH_A, 'same definition')));
    expect(port.kindSends.map(({ hash }) => hash)).toEqual([HASH_A]);
    expect(screen.getByText('same definition')).toBeTruthy();
    expect(previous.isConnected).toBe(false);

    mounted.rerender(kindEntry('7', HASH_B));
    await act(async () => port.resultSends[2]?.resolve(ownResult('7', HASH_B, 'retired lookup')));
    mounted.rerender(kindEntry('7', HASH_B), 2, { connected: false });
    expect(screen.getByText('same definition')).toBeTruthy();
    mounted.rerender(kindEntry('6', HASH_B), 2);
    await act(async () => port.resultSends[3]?.resolve(ownResult('6', HASH_A, 'new session')));
    expect(port.kindSends.map(({ hash }) => hash)).toEqual([HASH_A, HASH_B, HASH_A]);
    await act(async () => port.kindSends[1]?.resolve(definition));
    expect(screen.queryByText('retired lookup')).toBeNull();
    expect(screen.getByText('same definition')).toBeTruthy();
    await act(async () => port.kindSends[2]?.resolve(definition));
    expect(screen.getByText('new session')).toBeTruthy();

    mounted.rerender(kindEntry('7', HASH_B), 2);
    await act(async () => port.resultSends[4]?.resolve(ownResult('7', HASH_B, 'retired space')));
    const other = { hostId: 'host-2' as HostId, space: '/other' };
    mounted.rerender(kindEntry('7', HASH_B), 2, other);
    expect(screen.queryByText('new session')).toBeNull();
    await act(async () => port.resultSends[5]?.resolve({
      ...ownResult('7', HASH_B, 'other space'), space: other.space,
    }));
    expect(port.kindSends[4]).toMatchObject({ hostId: other.hostId, hash: HASH_B });
    await act(async () => port.kindSends[4]?.resolve(definition));
    await act(async () => port.kindSends[3]?.resolve(definition));
    expect(screen.queryByText('retired space')).toBeNull();
    expect(screen.getByText('other space')).toBeTruthy();
  });

  it.each(['retired reply first', 'current reply first'])('draws only the current matched pair (%s)', async (order) => {
    const mounted = mount(kindEntry('5', HASH_A));
    const { port } = mounted;
    await act(async () => port.resultSends[0]?.resolve(ownResult('5', HASH_A, 'last good')));
    await act(async () => port.kindSends[0]?.resolve(ownDefinition({ node: 'text', value: '/customer' })));
    const old = screen.getByText('last good');

    const result = (id: string, hash: string, retired: string, current: string) => ({
      ...ownResult(id, hash, 'wrong definition'),
      result: parseResult([{ customer: 'wrong definition', retired, current }])!,
    });
    mounted.rerender(kindEntry('6', HASH_B));
    await act(async () => port.resultSends[1]?.resolve(result('6', HASH_B, 'retired pair', 'wrong result')));
    mounted.rerender(kindEntry('7', HASH_B));
    const oldStillShown = () => {
      expect(screen.getByText('last good')).toBe(old);
      expect(old.closest('[data-testid="kind-result-view"]')?.hasAttribute('data-greyed')).toBe(false);
      expect(pending(mounted.section())).toBe('· loading newer…');
      expect(screen.queryByText(/^(retired pair|wrong definition|wrong result|mixed pair)$/)).toBeNull();
    };
    const retiredReply = () => act(async () => port.kindSends[1]?.resolve(
      ownDefinition({ node: 'text', value: '/retired' }),
    ));
    oldStillShown();
    if (order === 'retired reply first') {
      await retiredReply();
      oldStillShown();
    }

    await act(async () => port.resultSends[2]?.resolve(result('7', HASH_C, 'mixed pair', 'current pair')));
    expect(port.kindSends.map(({ hash }) => hash)).toEqual([HASH_A, HASH_B, HASH_C]);
    oldStillShown();
    await act(async () => port.kindSends[2]?.resolve(ownDefinition({ node: 'text', value: '/current' })));
    const current = screen.getByText('current pair');
    expect(old.isConnected).toBe(false);
    expect(current.closest('[data-testid="kind-result-view"]')?.hasAttribute('data-greyed')).toBe(false);
    if (order === 'current reply first') await retiredReply();
    expect(screen.getByText('current pair')).toBe(current);
    expect(screen.queryByText(/^(retired pair|wrong definition|wrong result|mixed pair)$/)).toBeNull();
  });

  it('ignores queued appends from a retired listener when the live session reuses the result ID', async () => {
    const port = new MemoryPanelPort();
    const listen = vi.spyOn(port, 'onPanelsEvent');
    const entry = kindEntry('5', HASH_A);
    const mounted = mount(entry, port);
    const definition = { record: 'combine/log@1', view: {} };
    const result = { ...resultContent('5'), kindHash: HASH_A };
    await act(async () => port.resultSends[0]?.resolve(result));
    await act(async () => port.kindSends[0]?.resolve(definition));
    const old = await screen.findByRole('log');
    const retired = listen.mock.calls[0]![0];

    mounted.rerender(entry, 2, { connected: false });
    mounted.rerender(entry, 2);
    await act(async () => port.resultSends[1]?.resolve({ ...result, result: logResult(3) }));
    await act(async () => port.kindSends[1]?.resolve(definition));
    await waitFor(() => expect(screen.getByRole('log')).not.toBe(old));
    const live = screen.getByRole('log');
    expect(port.listenerCount()).toBe(1);
    const append = (from: string, text: string): Extract<PanelsEvent, { kind: 'append' }> => ({
      kind: 'append', nativeSession: '1' as DecimalU64, hostId: HOST, space: '/work', panel: 'p', resultId: result.resultId,
      fromSeq: from as DecimalU64, records: [{ text }], linesDropped: '0' as DecimalU64,
    });
    act(() => {
      retired(append('0', 'retired line'));
      retired(append('4', 'retired gap'));
    });
    expect(live.querySelectorAll('.records-log-line')).toHaveLength(3);
    expect(port.resultSends).toHaveLength(2);

    act(() => port.emit(append('0', 'live line')));
    expect(screen.getByText('live line')).toBeTruthy();
    expect(port.resultSends).toHaveLength(2);
    act(() => port.emit(append('4', 'live gap')));
    expect(port.resultSends[2]?.resultId).toBe(result.resultId);
  });

  it.each([
    ['a newer announcement', '7', 1],
    ['a reconnect with a reused ID', '6', 2],
  ] as const)('keeps the previous draw when an asset settles in the same commit as %s', async (_label, nextId, session) => {
    const actual = await vi.importActual<typeof lazy>('../../src/renderers/lazy');
    const asset = gate();
    const markdown = vi.mocked(lazy.renderSource).mockImplementationOnce(async (...args) => {
      const [sanitized] = await Promise.all([actual.renderSource(...args), asset.promise]);
      return sanitized;
    });
    markdown.mockClear();
    const mounted = mount(kindEntry('5', HASH_A, { asOfMs: NOW - 600_000 }));
    const { port } = mounted;
    const text = ownDefinition({ node: 'text', value: '/customer' });
    await act(async () => port.resultSends[0]?.resolve(ownResult('5', HASH_A, 'last coherent customer')));
    await act(async () => port.kindSends[0]?.resolve(text));
    const old = screen.getByTestId('kind-result-view');
    expect(mounted.section().querySelector('.data-panel-detail')?.textContent).toBe('· updated 10 min ago');

    mounted.rerender(kindEntry('6', HASH_B, { recordsCapped: true, records: 1_000 }));
    await act(async () => port.resultSends[1]?.resolve(ownResult('6', HASH_B, 'retired customer')));
    await act(async () => port.kindSends[1]?.resolve(ownDefinition({ node: 'markdown', value: '/customer' })));
    expect(mounted.section().querySelector('[data-view-phase="preparing"]')).not.toBeNull();

    await act(async () => {
      asset.open();
      await markdown.mock.results[0]?.value;
      // Let the batch enqueue its state update, but keep both updates in this act's commit.
      await Promise.resolve();
      mounted.rerender(kindEntry(nextId, HASH_A), session);
    });
    expect(screen.getByTestId('kind-result-view')).toBe(old);
    expect(old.dataset.greyed).toBeUndefined();
    expect(pending(mounted.section())).toBe('· loading newer…');
    expect(mounted.section().querySelector('.data-panel-detail')?.textContent).toBe('· updated 10 min ago');
    expect(screen.queryByText('retired customer')).toBeNull();
    expect(screen.queryByText(/Showing the first/)).toBeNull();

    await act(async () => port.resultSends[2]?.resolve(ownResult(nextId, HASH_A, 'current customer')));
    if (session === 2) await act(async () => port.kindSends[2]?.resolve(text));
    expect(screen.getByText('current customer')).toBeTruthy();
    expect(old.isConnected).toBe(false);
    expect(mounted.section().querySelector('.data-panel-detail')?.textContent).toBe('· updated just now');
  });

  it('fences session effects to the exact shown draw, including reconnect with a reused result ID', async () => {
    const actual = await vi.importActual<typeof lazy>('../../src/renderers/lazy');
    const pendingAsset = gate();
    vi.mocked(lazy.renderSource).mockImplementationOnce(async (...args) => {
      await pendingAsset.promise;
      return actual.renderSource(...args);
    });
    const port = new MemoryPanelPort();
    const open = new MemoryOpenUrlPort();
    const writeText = vi.fn().mockResolvedValue(undefined);
    vi.stubGlobal('navigator', { clipboard: { writeText } });
    const onViewStateChange = vi.fn();
    const requestSelection = vi.fn(() => 'accepted' as const);
    const selection = (session: number, value: string): NonNullable<DataPanelProps['viewSelection']> => ({
      scope: { hostId: HOST, space: '/work', session },
      held: new Map([['old_customer', value], ['new_customer', value]]),
      requestSelection,
    });
    const firstEntry = kindEntry('5', HASH_A);
    let accepted = firstEntry;
    const watch = () => createPageAttempts(() => true, () => false,
      () => accepted.kind === 'listed' ? accepted.summary.plugin?.announcement ?? null : null);
    const panel = mount(firstEntry, port, {
      openUrlPort: open, onViewStateChange, viewSelection: selection(1, 'old'),
      nativeSession: port.nativeSession, pageAttempts: watch(),
    });
    const oldUrl = 'https://example.test/last-good';
    const newUrl = 'https://example.test/reconnected';
    const result = (id: string, hash: string, customer: string, url: string) => ({
      ...ownResult(id, hash, customer),
      result: parseResult([{ customer, url }])!,
    });
    const definition = (key: string) => ({
      ...ownDefinition({ node: 'list', item: { node: 'text', value: '/customer' }, on: {
        click: [
          { type: 'open_url', url: '/url' }, { type: 'copy', value: '/customer' },
          { type: 'select', value: '/customer' }, { type: 'refresh' },
          { type: 'set_state', key: 'local', value: '/customer' },
        ],
        key: { F2: [{ type: 'refresh' }] },
      } }),
      selection: { sets: key, value: '/customer', schema: { type: 'string' } },
    });
    await act(async () => port.resultSends[0]?.resolve(result('5', HASH_A, 'old', oldUrl)));
    await act(async () => port.kindSends[0]?.resolve(definition('old_customer')));
    const previous = screen.getByTestId('kind-result-view');
    const row = within(previous).getByRole('listitem');
    expect(row.getAttribute('aria-current')).toBe('true');
    expect(port.refreshRequests).toEqual([]);

    panel.rerender({ kind: 'loading' });
    expect(previous.hidden).toBe(true);
    fireEvent.click(row);
    fireEvent.keyDown(row, { key: 'Enter' });
    expect(open.urls).toEqual([]);
    expect(writeText).not.toHaveBeenCalled();
    expect(port.refreshRequests).toEqual([]);
    expect(onViewStateChange).not.toHaveBeenCalled();
    expect(requestSelection).not.toHaveBeenCalled();

    panel.rerender(firstEntry);
    fireEvent.keyDown(row, { key: 'F2' });
    const refresh = { hostId: HOST, space: '/work', panel: 'p', resultId: '5', provenance: 'gesture' };
    expect(port.refreshRequests).toMatchObject([{ ...refresh, nativeSession: '1' }]);
    const signal = port.refreshRequests[0]?.signal;
    expect(signal?.aborted).toBe(false);

    const candidate = kindEntry('6', HASH_B);
    accepted = candidate;
    panel.rerender(candidate);
    expect(signal?.aborted).toBe(true);
    await act(async () => port.resultSends[1]?.resolve(result('6', HASH_B, 'candidate', newUrl)));
    await act(async () => port.kindSends[1]?.resolve(ownDefinition({
      node: 'markdown', value: '**{/customer}**', on: { click: [{ type: 'refresh' }] },
    })));
    const staged = panel.section().querySelector<HTMLElement>('[data-view-phase="preparing"]')!;
    expect(staged.hidden).toBe(true);
    expect(staged.childElementCount).toBe(0);
    fireEvent.click(staged);
    fireEvent.keyDown(staged, { key: 'Enter' });
    expect(port.refreshRequests).toHaveLength(1);
    expect(requestSelection).not.toHaveBeenCalled();

    fireEvent.keyDown(row, { key: 'Enter' });
    const shown = { hostId: HOST, space: '/work', panelId: 'p', session: 1, resultId: '5', kindHash: HASH_A, drawToken: 2 };
    expect(port.refreshRequests).toHaveLength(1);
    expect(onViewStateChange).toHaveBeenCalledExactlyOnceWith({
      key: 'local', value: 'old', trigger: { kind: 'key', key: 'Enter' },
    });
    expect(requestSelection).toHaveBeenCalledExactlyOnceWith({
      ...shown, key: 'old_customer', value: 'old', reason: 'gesture', applicable: expect.any(Function),
    });
    expect(open.urls).toEqual([oldUrl]);
    expect(writeText).toHaveBeenCalledExactlyOnceWith('old');
    expect(port.resultSends).toHaveLength(2);

    // The machine retires the candidate before receiving new props.
    act(() => port.emit({ kind: 'disconnected', nativeSession: '1' as DecimalU64, hostId: HOST }));
    expect(staged.isConnected).toBe(false);
    expect(previous.hidden).toBe(false);
    fireEvent.click(row);
    expect(fireEvent.keyDown(row, { key: 'Escape' })).toBe(true);
    expect(row.getAttribute('aria-current')).toBeNull();
    panel.rerender(candidate, 1, { connected: false });
    fireEvent.click(row);
    expect(port.resultSends).toHaveLength(2);

    const reconnected = kindEntry('5', HASH_C);
    accepted = reconnected;
    panel.rerender(reconnected, 2, {
      viewSelection: selection(2, 'new'), nativeSession: port.nativeSession,
      pageAttempts: watch(),
    });
    await waitFor(() => expect(port.resultSends).toHaveLength(3));
    await act(async () => port.resultSends[2]?.resolve(result('5', HASH_C, 'new', newUrl)));
    expect(screen.getByTestId('kind-result-view')).toBe(previous);
    expect(previous.hidden).toBe(false);
    fireEvent.contextMenu(row);
    fireEvent.keyDown(row, { key: 'Enter' });
    expect(open.urls).toEqual([oldUrl, oldUrl, oldUrl, oldUrl]);
    expect(writeText.mock.calls).toEqual([['old'], ['old'], ['old'], ['old']]);
    expect(port.refreshRequests).toHaveLength(1);
    expect(onViewStateChange).toHaveBeenCalledOnce();
    expect(requestSelection).toHaveBeenCalledOnce();

    await act(async () => port.kindSends[2]?.resolve(definition('new_customer')));
    await act(async () => pendingAsset.open());
    expect(previous.isConnected).toBe(false);
    expect(staged.isConnected).toBe(false);
    fireEvent.click(row);
    fireEvent.keyDown(row, { key: 'Enter' });
    fireEvent.click(staged);
    expect(port.refreshRequests).toHaveLength(1);
    expect(onViewStateChange).toHaveBeenCalledOnce();
    expect(requestSelection).toHaveBeenCalledOnce();
    expect(open.urls).toHaveLength(4);
    expect(writeText).toHaveBeenCalledTimes(4);

    const live = screen.getByRole('listitem');
    expect(live.textContent).toBe('new');
    expect(live.getAttribute('aria-current')).toBe('true');
    const identity = { ...shown, session: 2, kindHash: HASH_C, drawToken: 6 };
    fireEvent.click(live);
    expect(port.refreshRequests).toMatchObject([{ ...refresh, nativeSession: '1' }, { ...refresh, nativeSession: '2' }]);
    expect(onViewStateChange).toHaveBeenNthCalledWith(2, { key: 'local', value: 'new', trigger: { kind: 'click' } });
    expect(requestSelection).toHaveBeenNthCalledWith(2, {
      ...identity, key: 'new_customer', value: 'new', reason: 'gesture', applicable: expect.any(Function),
    });
    expect(open.urls).toHaveLength(5);
    expect(open.urls.at(-1)).toBe(newUrl);
    expect(writeText).toHaveBeenLastCalledWith('new');
    expect(port.resultSends).toHaveLength(3);
    expect([...port.sends, ...port.creates, ...port.actions]).toEqual([]);
  });

  it('keeps held selection above keyed draws and reveals a matching appended row without stealing focus', async () => {
    vi.stubGlobal('ResizeObserver', undefined);
    vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockImplementation(function (this: HTMLElement) {
      return this.isConnected && this.classList.contains('combine-view__list-scroll') ? 112 : 0;
    });
    const port = new MemoryPanelPort();
    const requestSelection = vi.fn(() => 'refused' as const);
    const onViewStateChange = vi.fn();
    const viewSelection = {
      scope: { hostId: HOST, space: '/work', session: 1 },
      held: new Map([['selected_customer', 'held']]),
      requestSelection,
    };
    const panel = mount(kindEntry('5', HASH_A), port, {
      viewSelection, onViewStateChange, nativeSession: port.nativeSession,
      pageAttempts: createPageAttempts(() => true, () => false),
    });
    const definition = {
      ...ownDefinition({
        node: 'list', item: { node: 'text', value: '/customer' },
        on: { appear: { do: [{ type: 'refresh' }] }, click: [{ type: 'select', value: '/customer' }] },
      }),
      selection: { sets: 'selected_customer', value: '/ref', schema: { type: 'string' } },
    };
    const rows = Array.from({ length: 50 }, (_, index) => ({ customer: `Customer ${index}`, ref: `ref-${index}` }));
    const appended = { customer: 'Appended match', ref: 'held' };
    const result = (id: string, records: readonly unknown[], count = '0') => ({
      ...ownResult(id, HASH_A, 'unused'),
      result: parseResult(records)!,
      appended: count as DecimalU64,
    });
    const current = () => panel.section().querySelector('[aria-current="true"]');
    await act(async () => port.resultSends[0]?.resolve(result('5', [appended, ...rows])));
    await act(async () => port.kindSends[0]?.resolve(definition));
    const first = screen.getByTestId('kind-result-view');
    expect(current()?.textContent).toBe('Appended match');
    const { unmount } = render(<button type="button">Outside the panel</button>);
    const outside = screen.getByRole('button', { name: 'Outside the panel' });
    outside.focus();

    panel.rerender(kindEntry('6', HASH_A));
    expect(screen.getByTestId('kind-result-view')).toBe(first);
    expect(current()?.textContent).toBe('Appended match');
    await act(async () => port.resultSends[1]?.resolve(result('6', rows)));
    const second = screen.getByTestId('kind-result-view');
    expect(second).not.toBe(first);
    expect(current()).toBeNull();
    expect(document.activeElement).toBe(outside);

    act(() => port.emitAppend(HOST, '/work', 'p', '6' as DecimalU64, '0' as DecimalU64, [appended]));
    expect(port.resultSends[2]?.resultId).toBe('6');
    expect(current()).toBeNull();
    await act(async () => port.resultSends[2]?.resolve(result('6', [...rows, appended], '1')));
    expect(screen.getByTestId('kind-result-view')).not.toBe(second);
    expect(current()?.textContent).toBe('Appended match');
    expect(current()?.getAttribute('aria-posinset')).toBe('51');
    expect(screen.getByTestId('view-list').scrollTop).toBe(47 * 28);
    expect(document.activeElement).toBe(outside);
    expect(port.resultSends).toHaveLength(3);
    expect(port.kindSends).toHaveLength(1);
    expect(requestSelection).not.toHaveBeenCalled();
    expect(port.refreshRequests).toEqual([]);
    expect(onViewStateChange).not.toHaveBeenCalled();
    unmount();
  });

  it('keeps the grey kind draw on current Step 3 failure and discards superseded preparation', async () => {
    const actual = await vi.importActual<typeof lazy>('../../src/renderers/lazy');
    const superseded = gate();
    const markdown = vi.mocked(lazy.renderSource).mockImplementationOnce(async (...args) => {
      const [sanitized] = await Promise.all([actual.renderSource(...args), superseded.promise]);
      return sanitized;
    });
    markdown.mockClear();
    const mounted = mount(kindEntry('5', HASH_A));
    const { port } = mounted;
    await act(async () => port.resultSends[0]?.resolve(ownResult('5', HASH_A, 'old customer')));
    await act(async () => port.kindSends[0]?.resolve(ownDefinition({ node: 'text', value: '/customer' })));
    const old = screen.getByTestId('kind-result-view');
    const age = mounted.section().querySelector('.data-panel-detail')?.textContent;

    mounted.rerender(kindEntry('6', HASH_B));
    await act(async () => port.resultSends[1]?.resolve(ownResult('6', HASH_B, 'obsolete customer')));
    await act(async () => port.kindSends[1]?.resolve(ownDefinition({ node: 'markdown', value: '/customer' })));
    const obsolete = screen.getAllByTestId('kind-result-view').find((node) => node !== old);
    expect(obsolete?.dataset.viewPhase).toBe('preparing');
    expect(old.dataset.greyed).toBeUndefined();
    expect(pending(mounted.section())).toBe('· loading newer…');
    expect(mounted.section().querySelector('.data-panel-detail')?.textContent).toBe(age);

    mounted.rerender(kindEntry('7', HASH_B));
    expect(obsolete?.isConnected).toBe(false);
    await act(async () => port.resultSends[2]?.resolve(ownResult('7', HASH_B, 'x'.repeat(204_801))));
    await act(async () => port.kindSends[2]?.resolve(ownDefinition({ node: 'markdown', value: '/customer' })));
    expect((await screen.findByRole('alert')).textContent).toContain('Step 3 /text: Markdown: The source is larger');
    await act(async () => { superseded.open(); await markdown.mock.results[0]?.value; });
    expect(screen.getByTestId('kind-result-view')).toBe(old);
    expect(old.textContent).toBe('old customer');
    expect(old.dataset.greyed).toBe('true');

    mounted.rerender(pluginEntry('5', {
      state: 'failed',
      error: {
        code: 'kind_missing', message: 'This panel fills jira/customers@1: kind no longer installed',
        line: null, column: null, snippet: null,
      },
      announce: { mark: 'failed', asOfMs: NOW - 600_000, recordsCapped: true },
    }));
    expect(screen.getByText('Kind missing')).toBeTruthy();
    expect(screen.getByText(/kind no longer installed/)).toBeTruthy();
    expect(screen.getByTestId('kind-result-view')).toBe(old);
    expect(old.dataset.greyed).toBe('true');
    expect(mounted.section().querySelector('.data-panel-detail')?.textContent).toBe(age);
    expect(screen.queryByText(/Showing the first/)).toBeNull();
    expect(port.kindSends).toHaveLength(3);

    mounted.rerender(pluginEntry(null));
    expect(screen.queryByTestId('kind-result-view')).toBeNull();
  });

  it('a_refresh_keeps_focus_on_the_log_scroller_and_never_takes_it_from_outside', async () => {
    const mounted = await shownPlugin(resultContent('5'));
    const scroller = mounted.section().querySelector('[role="log"]') as HTMLElement;
    scroller.focus();
    mounted.rerender(pluginEntry('6'));
    await waitFor(() => expect(mounted.port.resultSends).toHaveLength(2));
    act(() => mounted.port.resultSends[1]?.resolve(resultContent('6', 3)));
    await waitFor(() => expect(mounted.section().querySelectorAll('.records-log-line')).toHaveLength(3));
    const next = mounted.section().querySelector('[role="log"]');
    expect(next).not.toBe(scroller);
    expect(document.activeElement).toBe(next);

    const input = document.createElement('input');
    document.body.append(input);
    input.focus();
    mounted.rerender(pluginEntry('9'));
    await waitFor(() => expect(mounted.port.resultSends).toHaveLength(3));
    act(() => mounted.port.resultSends[2]?.resolve(resultContent('9', 4)));
    await waitFor(() => expect(mounted.section().querySelectorAll('.records-log-line')).toHaveLength(4));
    expect(document.activeElement).toBe(input);
  });

  it('a_static_log_and_chart_revision_never_renders_empty_or_loading', async () => {
    sizeCharts();
    for (const [first, rows] of [
      [staticContent('3'), '.records-log-line'],
      [staticChart('3'), '.records-chart-svg'],
    ] as const) {
      const mounted = mount(staticEntry('3'));
      await waitFor(() => expect(mounted.port.sends).toHaveLength(1));
      act(() => mounted.port.sends[0]?.resolve(first));
      await waitFor(() => expect(state(mounted.section())).toBe('current'));
      const seen = watch(mounted.section());
      mounted.rerender(staticEntry('4'));
      await waitFor(() => expect(mounted.port.sends).toHaveLength(2));
      expect(pending(mounted.section())).toBe('· loading newer…');
      act(() => mounted.port.sends[1]?.resolve({ ...first, revision: '4' as DecimalU64 }));
      await waitFor(() => expect(pending(mounted.section())).toBe(''));
      expectKept(seen, mounted.section(), rows);
    }
  });

  it('a_plugin_chart_refresh_never_renders_empty_or_loading_and_keeps_its_scroll', async () => {
    sizeCharts();
    const mounted = await shownPlugin(chartResult('5', [1, 2, 3]));
    const chart = mounted.section().querySelector<HTMLElement>('[data-scroll-id="chart"]');
    expect(chart).not.toBeNull();
    if (chart === null) return;
    await waitFor(() => expect(chart.querySelectorAll('rect')).toHaveLength(3));
    chart.scrollTop = 40;
    chart.scrollLeft = 12;
    const seen = watch(mounted.section());
    mounted.rerender(pluginEntry('6'));
    await waitFor(() => expect(mounted.port.resultSends).toHaveLength(2));
    act(() => mounted.port.resultSends[1]?.resolve(chartResult('6', [4, 5, 6, 7])));
    await waitFor(() => expect(chart.querySelectorAll('rect')).toHaveLength(4));
    expectKept(seen, mounted.section(), '.records-chart-svg');
    const next = mounted.section().querySelector<HTMLElement>('[data-scroll-id="chart"]');
    expect(next).toBe(chart);
    expect([next?.scrollTop, next?.scrollLeft]).toEqual([40, 12]);
  });

  describe('of a chart that a stream adds to', () => {
    const n = (value: number) => String(value) as DecimalU64;
    const time = (second: number) => new Date(NOW + second * 1_000).toISOString();
    const points = (from: number, count: number): JsonObject[] =>
      Array.from({ length: count }, (_, i) => ({ series: 'cpu', x: time(from + i), y: from + i }));
    const stream = (more: Partial<NonNullable<PanelResultContent['stream']>> = {}) =>
      ({ live: true, pointsSkipped: n(0), updatedMs: null, ...more });
    function content(count: number, told = stream()): PanelResultContent {
      const descriptor = parseDescriptor({ record_type: SERIES, x_axis: 'time' });
      if (descriptor === null) throw new Error('bad fixture');
      return {
        ...resultContent('5'), descriptor, result: { records: points(0, count), errors: [], asOf: null },
        appended: n(count), stream: told,
      };
    }
    const where = { hostId: HOST, nativeSession: n(1), space: '/work', panel: 'p', resultId: n(5) };
    const append = (from: number, count: number, kept: number): PanelsEvent => ({
      ...where, kind: 'append', fromSeq: n(from), records: points(from, count), linesDropped: n(0), kept: n(kept), updatedMs: NOW,
    });
    const told = (live: boolean, linesDropped: number, pointsSkipped: number): PanelsEvent =>
      ({ ...where, kind: 'stream_state', live, linesDropped: n(linesDropped), pointsSkipped: n(pointsSkipped) });
    const drawnPoints = (section: HTMLElement) =>
      section.querySelector('polyline')?.getAttribute('points')?.split(' ').length ?? 0;
    const notice = (section: HTMLElement) => section.querySelector('[data-testid="stream-notice"]')?.textContent.replace(/^· /u, '') ?? null;

    /** Frames that the test runs itself. */
    function frames() {
      const waiting = new Map<number, FrameRequestCallback>();
      let id = 0;
      vi.stubGlobal('requestAnimationFrame', (callback: FrameRequestCallback) => { waiting.set(id += 1, callback); return id; });
      vi.stubGlobal('cancelAnimationFrame', (gone: number) => { waiting.delete(gone); });
      return {
        waiting,
        run: () => act(async () => {
          const all = [...waiting.values()];
          waiting.clear();
          all.forEach((callback) => callback(0));
          await Promise.resolve();
        }),
      };
    }

    async function shown(first = content(3)) {
      sizeCharts();
      const draw = vi.fn(lazy.renderRecords);
      const mounted = mount(pluginEntry('5', { announce: { recordType: SERIES } }), undefined, { draw });
      await waitFor(() => expect(mounted.port.resultSends).toHaveLength(1));
      await act(async () => mounted.port.resultSends[0]?.resolve(first));
      await waitFor(() => expect(drawnPoints(mounted.section())).toBe(3));
      return { ...mounted, draw, chart: mounted.section().querySelector('.records-chart') };
    }

    it('draws all that came once in the next frame, where the chart stands, with no word of loading', async () => {
      const clock = frames();
      const { port, section, draw, chart } = await shown();
      clock.waiting.clear();
      const outside = document.body.appendChild(document.createElement('button'));
      outside.focus();
      const seen = watch(section());
      act(() => {
        for (let i = 0; i < 10; i += 1) port.emit(append(3 + i, 1, 4 + i));
      });
      expect(drawnPoints(section())).toBe(3);
      expect(clock.waiting.size).toBe(1);
      expect(pending(section())).toBe('');
      await clock.run();
      await waitFor(() => expect(drawnPoints(section())).toBe(13));
      expect(draw).toHaveBeenCalledTimes(2);
      expect(section().querySelector('.records-chart')).toBe(chart);
      expect(document.activeElement).toBe(outside);
      expect(section().querySelector('.data-panel-detail')?.textContent).toBe('· updated just now');
      expectKept(seen, section(), 'polyline');
    });

    it('draws nothing in a hidden window, and once when it shows again', async () => {
      const clock = frames();
      const { port, section, draw } = await shown();
      clock.waiting.clear();
      const hidden = vi.spyOn(document, 'hidden', 'get').mockReturnValue(true);
      act(() => {
        port.emit(append(3, 1, 4));
        port.emit(append(4, 1, 5));
      });
      expect(clock.waiting.size).toBe(0);
      hidden.mockReturnValue(false);
      act(() => { document.dispatchEvent(new Event('visibilitychange')); });
      expect(clock.waiting.size).toBe(1);
      await clock.run();
      await waitFor(() => expect(drawnPoints(section())).toBe(5));
      expect(draw).toHaveBeenCalledTimes(2);
    });

    it('says in one line, which is not announced, what a stream left out, the first that applies', async () => {
      const { port, section } = await shown(content(3, stream({ pointsSkipped: n(1) })));
      // In the status line, which is one line high: nothing above the chart comes or goes with it.
      const around = () => [...section().children].map((child) => child.className);
      const before = around();
      const newest = timeLabels([{ x: time(2), t: NOW + 2_000 }], NOW, localZone)[0]?.text;
      expect(notice(section())).toBe(`1 point left out: older than the newest point, ${newest}, or in another unit.`);
      const line = section().querySelector('[data-testid="stream-notice"]');
      expect(line?.closest('[role], [aria-live]')).toBeNull();
      expect(line?.closest('.data-panel-summary')).not.toBeNull();
      expect(line?.closest('.data-panel-summary')?.getAttribute('title')).toBe(`Current · updated just now · ${notice(section())}`);
      act(() => port.emit(told(true, 3, 12)));
      expect(notice(section())).toMatch(/^12 points left out: /u);
      act(() => port.emit(told(false, 3, 12)));
      expect(section().querySelector('.data-panel-summary')?.textContent).toMatch(/^Not live· updated just now· 12 points left out: /u);
      expect(around()).toEqual(before);
    });

    it('paints nothing of an earlier connection, and what waited once the same one is back', async () => {
      const clock = frames();
      const { port, section, rerender, draw } = await shown();
      const listed = pluginEntry('5', { announce: { recordType: SERIES } });
      clock.waiting.clear();
      act(() => port.emit(append(3, 1, 4)));
      rerender(listed, 1, { connected: false });
      await clock.run();
      expect(drawnPoints(section())).toBe(3);
      rerender(listed, 1);
      await clock.run();
      await waitFor(() => expect(drawnPoints(section())).toBe(4));

      act(() => port.emit(append(4, 1, 5)));
      rerender(listed, 2);
      await clock.run();
      await clock.run();
      expect(drawnPoints(section())).toBe(4);
      expect(draw).toHaveBeenCalledTimes(2);
    });

    it('paints nothing of an earlier connection that ended while it was drawn', async () => {
      const clock = frames();
      let finish: () => void = () => undefined;
      const { port, section, rerender, draw } = await shown();
      clock.waiting.clear();
      draw.mockImplementationOnce(async (...args) => {
        await new Promise<void>((resolve) => { finish = resolve; });
        return lazy.renderRecords(...args);
      });
      act(() => port.emit(append(3, 1, 4)));
      await clock.run();
      rerender(pluginEntry('5', { announce: { recordType: SERIES } }), 2);
      await act(async () => { finish(); await Promise.resolve(); });
      await clock.run();
      expect(drawnPoints(section())).toBe(3);
    });

    it('says how many lines it couldn\'t use, and nothing while all is well', async () => {
      const { port, section } = await shown();
      expect(notice(section())).toBeNull();
      act(() => port.emit(told(true, 1, 0)));
      expect(notice(section())).toBe('1 line from the source couldn\'t be used.');
      act(() => port.emit(told(true, 3, 0)));
      expect(notice(section())).toBe('3 lines from the source couldn\'t be used.');
    });

    it('asks again for missing points 5 s after an answer that lacks them, with nothing else coming', async () => {
      const { port, section } = await shown();
      vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
      try {
        act(() => port.emit(append(6, 1, 7)));
        expect(port.resultSends).toHaveLength(2);
        expect(notice(section())).toBeNull();
        await act(async () => port.resultSends[1]?.resolve(content(4)));
        expect(notice(section())).toBe('Some points are missing. Trying again.');
        act(() => { vi.advanceTimersByTime(4_999); });
        expect(port.resultSends).toHaveLength(2);
        act(() => { vi.advanceTimersByTime(1); });
        expect(port.resultSends).toHaveLength(3);
        await act(async () => {
          port.resultSends[2]?.resolve(content(7));
          await vi.advanceTimersByTimeAsync(100);
        });
        expect(notice(section())).toBeNull();
      } finally {
        vi.useRealTimers();
      }
      await waitFor(() => expect(drawnPoints(section())).toBe(7));
    });

    it('is drawn once in a frame when a new size comes just before newer points', async () => {
      const { port, section } = await shown();
      let frame = 0;
      let counting = requestAnimationFrame(function count() {
        frame += 1;
        counting = requestAnimationFrame(count);
      });
      const drawn: { frame: number; width: string | null; points: number }[] = [];
      const observer = new MutationObserver((all) => all.forEach(({ addedNodes }) => addedNodes.forEach((node) => {
        if (node instanceof SVGSVGElement) {
          drawn.push({ frame, width: node.getAttribute('width'), points: drawnPoints(section()) });
        }
      })));
      observer.observe(section(), { childList: true, subtree: true });
      try {
        act(() => {
          resizeCharts(250, 180);
          port.emit(append(3, 1, 4));
        });
        await waitFor(() => expect(drawnPoints(section())).toBe(4));
        await new Promise((resolve) => { setTimeout(resolve, 60); });
        expect(new Set(drawn.map((one) => one.frame)).size).toBe(drawn.length);
        expect(drawn.at(-1)).toMatchObject({ width: '250', points: 4 });
      } finally {
        cancelAnimationFrame(counting);
        observer.disconnect();
      }
    });

    it('is drawn again at another width without a pull', async () => {
      const { port, section, draw } = await shown();
      act(() => resizeCharts(250, 180));
      await waitFor(() => expect(section().querySelector('.records-chart-svg')?.getAttribute('width')).toBe('250'));
      expect(port.resultSends).toHaveLength(1);
      expect(draw).toHaveBeenCalledTimes(1);
    });
  });

  it('a_reconnect_repull_never_renders_empty_or_loading', async () => {
    const mounted = await shownPlugin(resultContent('5'));
    const seen = watch(mounted.section());
    mounted.rerender(pluginEntry('5'), 2);
    await waitFor(() => expect(mounted.port.resultSends).toHaveLength(2));
    expect(mounted.section().textContent).toContain('line 1');
    act(() => mounted.port.resultSends[1]?.resolve(resultContent('5', 3)));
    await waitFor(() => expect(mounted.section().querySelectorAll('.records-log-line')).toHaveLength(3));
    expectKept(seen, mounted.section(), '.records-log-line');
  });
});
