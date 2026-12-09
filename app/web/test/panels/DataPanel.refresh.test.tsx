import { act, render, waitFor } from '@testing-library/react';
import { afterEach, describe, expect, it } from 'vitest';
import type { HostId } from '../../src/model/ids';
import { DataPanel, type DataPanelProps } from '../../src/panels/DataPanel';
import { MemoryPanelPort } from '../support/memoryPanelPort';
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

function mount(entry: PanelEntry) {
  const port = new MemoryPanelPort();
  const props = (next: PanelEntry, session: number): DataPanelProps => ({
    hostId: HOST,
    space: '/work',
    panelId: 'p',
    focused: false,
    entry: next,
    session,
    connected: true,
    now: () => NOW,
    port,
  });
  const view = render(<DataPanel {...props(entry, 1)} />);
  return {
    port,
    rerender: (next: PanelEntry, session = 1) => view.rerender(<DataPanel {...props(next, session)} />),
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

afterEach(() => document.body.replaceChildren());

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
    const mounted = await shownPlugin(chartResult('5', [1, 2, 3]));
    const chart = mounted.section().querySelector<HTMLElement>('[data-scroll-id="chart"]');
    expect(chart).not.toBeNull();
    if (chart === null) return;
    chart.scrollTop = 40;
    chart.scrollLeft = 12;
    const seen = watch(mounted.section());
    mounted.rerender(pluginEntry('6'));
    await waitFor(() => expect(mounted.port.resultSends).toHaveLength(2));
    act(() => mounted.port.resultSends[1]?.resolve(chartResult('6', [4, 5, 6])));
    await waitFor(() => expect(mounted.section().querySelector('[data-scroll-id="chart"]')).not.toBe(chart));
    expectKept(seen, mounted.section(), '.records-chart-svg');
    const next = mounted.section().querySelector<HTMLElement>('[data-scroll-id="chart"]');
    expect([next?.scrollTop, next?.scrollLeft]).toEqual([40, 12]);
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
