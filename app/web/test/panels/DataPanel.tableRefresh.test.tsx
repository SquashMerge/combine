import { fireEvent, within } from '@testing-library/dom';
import { act, render, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { DecimalU64, HostId } from '../../src/model/ids';
import { DataPanel, type DataPanelProps } from '../../src/panels/DataPanel';
import { MemoryPanelPort } from '../support/memoryPanelPort';
import type {
  PanelContent,
  PanelEntry,
  PanelResultContent,
  PanelSummary,
  ResultAnnouncement,
} from '../../src/model/panels';
import { type JsonObject, parseDescriptor, parseResult } from '../../src/model/records';

const NOW = Date.parse('2026-12-01T12:00:00Z');
const HOST = 'host-1' as HostId;
const COLUMNS = [
  { id: 'name', label: 'Name', type: 'text' },
  { id: 'status', label: 'Status', type: 'text' },
];

function descriptor(recordType = 'combine/row@1') {
  const parsed = parseDescriptor({ record_type: recordType, columns: COLUMNS });
  if (parsed === null) throw new Error('bad descriptor');
  return parsed;
}

function rec(i: number, status = 'Open'): JsonObject {
  return { key: `k${i}`, cells: { name: `item ${i}`, status } };
}

function tableResult(records: JsonObject[], recordType = 'combine/row@1') {
  const parsed = parseResult({ type: recordType, records, as_of: new Date(NOW - 5_000).toISOString() });
  if (parsed === null) throw new Error('bad result');
  return parsed;
}

const many = (n: number, from = 0, status = 'Open') => Array.from({ length: n }, (_, i) => rec(from + i, status));

function announcement(resultId: string): ResultAnnouncement {
  return {
    resultId: resultId as DecimalU64,
    generation: '1' as DecimalU64,
    descriptorHash: 'h',
    recordType: 'combine/row@1',
    bytes: 10,
    records: 2,
    errors: 0,
    recordsCapped: false,
    asOfMs: NOW - 5_000,
    finishedMs: NOW - 5_000,
    mark: 'current',
  };
}

function pluginEntry(resultId: string): PanelEntry {
  const summary: PanelSummary = {
    id: 'p',
    title: null,
    renderer: 'records',
    revision: '1' as DecimalU64,
    state: 'validated',
    error: null,
    createdBy: null,
    lifetime: 'persistent',
    plugin: {
      reference: 'jira@1/table',
      refresh: { policy: 'interval', intervalSecs: 60 },
      manifestHash: 'abc',
      announcement: announcement(resultId),
    },
  };
  return { kind: 'listed', summary };
}

function resultContent(resultId: string, records: JsonObject[], recordType = 'combine/row@1'): PanelResultContent {
  return {
    space: '/work',
    panel: 'p',
    resultId: resultId as DecimalU64,
    descriptorHash: 'h',
    descriptor: descriptor(recordType),
    result: tableResult(records, recordType),
    appended: '0' as DecimalU64,
    linesDropped: '0' as DecimalU64,
  };
}

const staticEntry = (revision: string): PanelEntry => ({
  kind: 'listed',
  summary: {
    id: 'p',
    title: null,
    renderer: 'records',
    revision: revision as DecimalU64,
    state: 'validated',
    error: null,
    createdBy: { type: 'agent', slot: null },
    lifetime: 'scratch',
    plugin: null,
  },
});

function staticContent(revision: string, records: JsonObject[], recordType = 'combine/row@1'): PanelContent {
  return {
    space: '/work',
    id: 'p',
    revision: revision as DecimalU64,
    renderer: 'records',
    source: '',
    state: 'validated',
    error: null,
    descriptor: descriptor(recordType),
    result: tableResult(records, recordType),
  };
}

interface Seen {
  states: Set<string | null>;
  gaps: string[];
  stop: () => void;
}

/** Records every `data-view-state` and every moment the content is hidden or empty, or says Loading…. */
function watch(section: HTMLElement): Seen {
  const seen: Seen = { states: new Set(), gaps: [], stop: () => undefined };
  const look = (): void => {
    seen.states.add(section.getAttribute('data-view-state'));
    const content = section.querySelector<HTMLElement>('.data-panel-content');
    if (content === null || content.hidden || content.childElementCount === 0) seen.gaps.push('content hidden or empty');
    if (section.querySelector('.data-panel-word')?.textContent === 'Loading…') seen.gaps.push('header says Loading…');
  };
  look();
  const observer = new MutationObserver((records) => {
    for (const record of records) {
      if (record.attributeName === 'data-view-state' && record.oldValue !== null) seen.states.add(record.oldValue);
    }
    look();
  });
  observer.observe(section, { subtree: true, childList: true, attributes: true, attributeOldValue: true });
  seen.stop = () => {
    look();
    observer.disconnect();
  };
  return seen;
}

type Extra = Pick<DataPanelProps, 'storedTable' | 'onTableView'>;

function mount(entry: PanelEntry, extra: Extra = {}) {
  const port = new MemoryPanelPort();
  const props = (next: PanelEntry, session: number, more: Extra): DataPanelProps => ({
    hostId: HOST,
    space: '/work',
    panelId: 'p',
    focused: false,
    entry: next,
    session,
    connected: true,
    now: () => NOW,
    port,
    ...more,
  });
  const view = render(<DataPanel {...props(entry, 1, extra)} />);
  return {
    port,
    rerender: (next: PanelEntry, session = 1, more: Extra = extra) =>
      view.rerender(<DataPanel {...props(next, session, more)} />),
    unmount: () => view.unmount(),
    section: () => view.container.querySelector('section.data-panel') as HTMLElement,
  };
}

const state = (section: HTMLElement) => section.getAttribute('data-view-state');
const table = (section: HTMLElement) => section.querySelector('.records-table') as HTMLElement;
const names = (root: Element) =>
  [...root.querySelectorAll('[role="row"][data-position]')].map((row) => row.querySelector('[role="gridcell"]')?.textContent);
const template = (root: HTMLElement) => root.style.getPropertyValue('--records-template');

async function shownPlugin(first: PanelResultContent, extra: Extra = {}) {
  const mounted = mount(pluginEntry('5'), extra);
  await waitFor(() => expect(mounted.port.resultSends).toHaveLength(1));
  act(() => mounted.port.resultSends[0]?.resolve(first));
  await waitFor(() => expect(state(mounted.section())).toBe('current'));
  return mounted;
}

async function shownStatic(first: PanelContent, extra: Extra = {}) {
  const mounted = mount(staticEntry('3'), extra);
  await waitFor(() => expect(mounted.port.sends).toHaveLength(1));
  act(() => mounted.port.sends[0]?.resolve(first));
  await waitFor(() => expect(state(mounted.section())).toBe('current'));
  return mounted;
}

function expectKept(seen: Seen, section: HTMLElement): void {
  seen.stop();
  expect(seen.gaps).toEqual([]);
  expect(seen.states.has('loading')).toBe(false);
  expect(section.querySelector('.records-table [data-position]')).not.toBeNull();
}

beforeEach(() => vi.useRealTimers());
afterEach(() => {
  vi.useRealTimers();
  document.body.replaceChildren();
});

describe('a table panel refreshing in place', () => {
  it('a_plugin_refresh_updates_the_table_in_place_and_never_renders_empty_or_loading', async () => {
    const mounted = await shownPlugin(resultContent('5', many(3)));
    const before = table(mounted.section());
    const grid = template(before);
    const seen = watch(mounted.section());
    mounted.rerender(pluginEntry('6'));
    await waitFor(() => expect(mounted.port.resultSends).toHaveLength(2));
    expect(mounted.section().textContent).toContain('Loading a newer result…');
    expect(table(mounted.section())).toBe(before);
    expect(names(before)).toHaveLength(3);
    act(() => mounted.port.resultSends[1]?.resolve(resultContent('6', many(5))));
    await waitFor(() => expect(names(before)).toHaveLength(5));
    expect(table(mounted.section())).toBe(before);
    expect(template(before)).toBe(grid);
    expectKept(seen, mounted.section());
  });

  it('a_static_revision_updates_the_table_in_place_and_never_renders_empty_or_loading', async () => {
    const mounted = await shownStatic(staticContent('3', many(3)));
    const before = table(mounted.section());
    const grid = template(before);
    const seen = watch(mounted.section());
    mounted.rerender(staticEntry('4'));
    await waitFor(() => expect(mounted.port.sends).toHaveLength(2));
    expect(mounted.section().textContent).toContain('Loading a newer result…');
    expect(table(mounted.section())).toBe(before);
    act(() => mounted.port.sends[1]?.resolve(staticContent('4', many(6))));
    await waitFor(() => expect(names(before)).toHaveLength(6));
    expect(mounted.section().textContent).not.toContain('Loading a newer result…');
    expect(table(mounted.section())).toBe(before);
    expect(template(before)).toBe(grid);
    expectKept(seen, mounted.section());
  });

  it('a_reconnect_repull_keeps_the_table_in_place', async () => {
    const mounted = await shownPlugin(resultContent('5', many(3)));
    const before = table(mounted.section());
    const seen = watch(mounted.section());
    mounted.rerender(pluginEntry('5'), 2);
    await waitFor(() => expect(mounted.port.resultSends).toHaveLength(2));
    expect(names(before)).toHaveLength(3);
    act(() => mounted.port.resultSends[1]?.resolve(resultContent('5', many(4))));
    await waitFor(() => expect(names(before)).toHaveLength(4));
    expect(table(mounted.section())).toBe(before);
    expectKept(seen, mounted.section());
  });

  it('a_refresh_keeps_sort_filters_scroll_selection_popover_widths_and_focus', async () => {
    const mounted = await shownPlugin(resultContent('5', [rec(2, 'Done'), rec(1, 'Open'), rec(3, 'Open'), ...many(60, 10)]));
    const root = table(mounted.section());
    const scroller = root.querySelector('.records-scroller') as HTMLElement;
    Object.defineProperty(scroller, 'clientHeight', { configurable: true, value: 280 });
    const header = root.querySelector('.records-header') as HTMLElement;
    fireEvent.click(header);
    fireEvent.click(header);
    const text = root.querySelector('.records-filter') as HTMLInputElement;
    fireEvent.input(Object.assign(text, { value: 'item' }));
    fireEvent.keyDown(root.querySelector('.records-resize') as HTMLElement, { key: 'ArrowRight' });
    const grid = template(root);
    scroller.scrollTop = 600;
    fireEvent.scroll(scroller);
    const row = root.querySelector('[data-position="40"]') as HTMLElement;
    fireEvent.click(row);
    const selected = (root.querySelector('[tabindex="0"][data-position]') as HTMLElement).textContent;
    fireEvent.click(within(root).getByRole('button', { name: /^Filter Status/ }));
    const list = within(document.body).getByRole('listbox');
    const filterButton = within(root).getByRole('button', { name: /^Filter Status/ });
    filterButton.focus();
    const scrolled = scroller.scrollTop;
    expect(scrolled).toBeGreaterThan(0);

    mounted.rerender(pluginEntry('6'));
    await waitFor(() => expect(mounted.port.resultSends).toHaveLength(2));
    act(() => mounted.port.resultSends[1]?.resolve(resultContent('6', [rec(0), rec(2, 'Done'), rec(1, 'Open'), rec(3, 'Open'), ...many(60, 10)])));
    await waitFor(() => expect(root.querySelectorAll('[data-position]').length).toBeGreaterThan(0));
    await waitFor(() => expect(root.querySelector('.records-count')?.textContent).toContain('64'));

    expect(table(mounted.section())).toBe(root);
    expect(header.getAttribute('aria-sort')).toBe('descending');
    expect(text.value).toBe('item');
    expect(template(root)).toBe(grid);
    expect(scroller.scrollTop).toBe(scrolled);
    expect((root.querySelector('[tabindex="0"][data-position]') as HTMLElement).textContent).toBe(selected);
    expect(within(document.body).getByRole('listbox')).toBe(list);
    expect(document.activeElement).toBe(filterButton);
  });

  it('plugin_and_static_tables_of_every_kind_filter_and_save', async () => {
    const kinds = ['combine/row@1', 'combine/issue@1', 'combine/pull_request@1', 'combine/check@1'];
    for (const kind of kinds) {
      for (const plugin of [true, false]) {
        const saved: Array<JsonObject | null> = [];
        const records = [rec(1, 'Open'), rec(2, 'Done')];
        const mounted = plugin
          ? await shownPlugin(resultContent('5', records, kind), { onTableView: (v) => saved.push(v) })
          : await shownStatic(staticContent('3', records, kind), { onTableView: (v) => saved.push(v) });
        const root = table(mounted.section());
        expect(root, kind).not.toBeNull();
        vi.useFakeTimers();
        const text = root.querySelector('.records-filter') as HTMLInputElement;
        expect(text).not.toBeNull();
        expect(within(root).queryAllByRole('button', { name: /^Filter / }).length).toBeGreaterThan(0);
        expect(within(root).queryByRole('button', { name: 'Columns' })).not.toBeNull();
        expect(root.querySelector('.records-resize')).not.toBeNull();
        fireEvent.keyDown(root.querySelector('.records-resize') as HTMLElement, { key: 'ArrowRight' });
        act(() => void vi.advanceTimersByTime(500));
        expect(saved, kind).toHaveLength(1);
        expect(saved[0]).not.toBeNull();
        vi.useRealTimers();
        mounted.unmount();
        document.body.replaceChildren();
      }
    }
  });
});

describe('a table panel saving and seeding its view', () => {
  const widen = (root: HTMLElement) =>
    fireEvent.keyDown(root.querySelector('.records-resize') as HTMLElement, { key: 'ArrowRight' });

  it('choices_are_saved_once_500_ms_after_the_last_change_and_on_unmount', async () => {
    const saved: Array<JsonObject | null> = [];
    const mounted = await shownPlugin(resultContent('5', many(3)), { onTableView: (v) => saved.push(v) });
    const root = table(mounted.section());
    vi.useFakeTimers();
    widen(root);
    act(() => void vi.advanceTimersByTime(400));
    widen(root);
    act(() => void vi.advanceTimersByTime(400));
    expect(saved).toHaveLength(0);
    act(() => void vi.advanceTimersByTime(100));
    expect(saved).toHaveLength(1);
    act(() => void vi.advanceTimersByTime(5_000));
    expect(saved).toHaveLength(1);
    widen(root);
    mounted.unmount();
    expect(saved).toHaveLength(2);
    act(() => void vi.advanceTimersByTime(5_000));
    expect(saved).toHaveLength(2);
    expect(saved[1]).toMatchObject({ version: 1 });
  });

  it('the_stored_table_view_state_is_applied_at_mount_and_once_it_arrives', async () => {
    const stored = { version: 1, widths: { name: 320 } };
    const rows = resultContent('5', many(3));
    const first = await shownPlugin(rows, { storedTable: stored });
    expect(template(table(first.section()))).toContain('320px');
    first.unmount();
    document.body.replaceChildren();

    const late = await shownPlugin(rows, { storedTable: undefined });
    const root = table(late.section());
    expect(template(root)).not.toContain('320px');
    late.rerender(pluginEntry('5'), 1, { storedTable: stored });
    await waitFor(() => expect(template(table(late.section()))).toContain('320px'));
    expect(table(late.section())).toBe(root);
  });

  it('a_remount_within_the_save_window_shows_the_flushed_state', async () => {
    const saved: Array<JsonObject | null> = [];
    const rows = resultContent('5', many(3));
    const first = await shownPlugin(rows, { storedTable: null, onTableView: (v) => saved.push(v) });
    widen(table(first.section()));
    const grid = template(table(first.section()));
    first.unmount();
    document.body.replaceChildren();
    expect(saved).toHaveLength(1);

    const again = await shownPlugin(rows, { storedTable: null });
    expect(template(table(again.section()))).not.toBe(grid);
    again.rerender(pluginEntry('5'), 1, { storedTable: saved[0] });
    await waitFor(() => expect(template(table(again.section()))).toBe(grid));
  });

  it('a_refresh_never_moves_focus_from_outside_the_panel', async () => {
    const mounted = await shownPlugin(resultContent('5', many(3)));
    const input = document.createElement('input');
    document.body.append(input);
    input.focus();
    mounted.rerender(pluginEntry('6'));
    await waitFor(() => expect(mounted.port.resultSends).toHaveLength(2));
    act(() => mounted.port.resultSends[1]?.resolve(resultContent('6', many(5))));
    await waitFor(() => expect(names(table(mounted.section()))).toHaveLength(5));
    expect(document.activeElement).toBe(input);
  });
});
