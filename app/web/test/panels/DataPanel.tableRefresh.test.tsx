import { fireEvent, within } from '@testing-library/dom';
import { act, render, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { DecimalU64, HostId } from '../../src/model/ids';
import { DataPanel, type DataPanelProps, type DrawRecords } from '../../src/panels/DataPanel';
import { renderRecords } from '../../src/renderers/lazy';
import { MemoryPanelPort } from '../support/memoryPanelPort';
import {
  type PanelContent,
  type PanelEntry,
  PanelRequestError,
  type PanelResultContent,
  type PanelSummary,
  type PanelsEvent,
  type ResultAnnouncement,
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

interface RunTimes {
  asOfMs: number;
  finishedMs: number;
}

function announcement(resultId: string, times: RunTimes = { asOfMs: NOW - 5_000, finishedMs: NOW - 5_000 }): ResultAnnouncement {
  return {
    resultId: resultId as DecimalU64,
    generation: '1' as DecimalU64,
    descriptorHash: 'h',
    recordType: 'combine/row@1',
    bytes: 10,
    records: 2,
    errors: 0,
    recordsCapped: false,
    ...times,
    mark: 'current',
  };
}

function pluginEntry(resultId: string, times?: RunTimes): PanelEntry {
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
      kind: null,
      refresh: { policy: 'interval', intervalSecs: 60 },
      manifestHash: 'abc',
      announcement: announcement(resultId, times),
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
    kindHash: null,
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

/**
 * Records every element added to or removed from the panel's section other than its content. Each
 * sits ahead of the content, so adding or removing one moves the table and changes its height.
 */
function aheadOfContent(section: HTMLElement): { stop: () => string[] } {
  const seen: string[] = [];
  const take = (records: MutationRecord[]): void => {
    for (const record of records) {
      for (const [sign, nodes] of [['+', record.addedNodes], ['-', record.removedNodes]] as const) {
        for (const node of nodes) {
          if (node instanceof Element && !node.classList.contains('data-panel-content')) {
            seen.push(`${sign}${node.className}: ${node.textContent ?? ''}`);
          }
        }
      }
    }
  };
  const observer = new MutationObserver(take);
  observer.observe(section, { childList: true });
  return {
    stop: () => {
      take(observer.takeRecords());
      observer.disconnect();
      return seen;
    },
  };
}

type Extra = Pick<DataPanelProps, 'storedTable' | 'onTableView' | 'now' | 'draw'>;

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
/** A table panel's status sits on the table's toolbar line, right after the row count. */
const toolbarStatus = (section: HTMLElement) =>
  section.querySelector('.records-toolbar .records-count + .records-status .data-panel-toolbar-status');
const pendingNote = (section: HTMLElement) => toolbarStatus(section)?.querySelector('.data-panel-pending') ?? null;
const PENDING = '· loading newer…';

async function shownPlugin(first: PanelResultContent, extra: Extra = {}, times?: RunTimes) {
  const mounted = mount(pluginEntry('5', times), extra);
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

describe('a table that a stream replaces', () => {
  const n = (value: number) => String(value) as DecimalU64;
  const where = { hostId: HOST, nativeSession: n(1), space: '/work', panel: 'p', resultId: n(5) };
  const stream = { live: true, pointsSkipped: n(0), updatedMs: null };
  const replace = (seq: number, records: JsonObject[]): PanelsEvent =>
    ({ ...where, kind: 'replace', seq: n(seq), records, updatedMs: NOW });
  const notice = (section: HTMLElement) => section.querySelector('[data-testid="stream-notice"]')?.textContent.replace(/^· /u, '') || null;

  it('changes the cells that differ where they stand, and keeps the filter, the focus and the row', async () => {
    const mounted = await shownPlugin({ ...resultContent('5', many(4)), stream });
    const before = table(mounted.section());
    const filter = before.querySelector('.records-filter') as HTMLInputElement;
    fireEvent.input(filter, { target: { value: 'item' } });
    const row = before.querySelector('[data-position="1"]') as HTMLElement;
    fireEvent.click(row);
    const cells = [...row.children];
    const seen = watch(mounted.section());
    act(() => {
      mounted.port.emit(replace(1, many(4)));
      mounted.port.emit(replace(2, [rec(1, 'Done'), rec(0), rec(2)]));
    });
    expect(pendingNote(mounted.section())?.textContent).toBe('');
    await waitFor(() => expect(names(before)).toEqual(['item 1', 'item 0', 'item 2']));
    expect(table(mounted.section())).toBe(before);
    expect(before.querySelector('[data-position="0"]')).toBe(row);
    expect([...row.children]).toEqual(cells);
    expect(row.textContent).toBe('item 1Done');
    expect(document.activeElement).toBe(row);
    expect(filter.value).toBe('item');
    expect(toolbarStatus(mounted.section())?.textContent).toContain('updated just now');
    expectKept(seen, mounted.section());
  });

  it('says before the row count, whole, that its stream has stopped, until a newer result', async () => {
    const mounted = await shownPlugin({ ...resultContent('5', many(2)), stream });
    const told = (live: boolean): PanelsEvent => ({ ...where, kind: 'stream_state', live, linesDropped: n(4), pointsSkipped: n(0) });
    const toolbar = mounted.section().querySelector('.records-toolbar') as HTMLElement;
    const lead = toolbar.querySelector('.records-lead') as HTMLElement;
    const tally = toolbar.querySelector('.records-tally') as HTMLElement;
    // The tally as it is said when pointed at, where it is cut.
    const text = () => {
      fireEvent.pointerEnter(tally);
      return [lead.textContent, tally.title];
    };
    const running = ['', '2 rows · Current · updated just now · 4 lines from the source couldn\'t be used.'];
    act(() => mounted.port.emit(told(true)));
    expect(text()).toEqual(running);
    act(() => mounted.port.emit(told(false)));
    expect(text()).toEqual(['Not live', '2 rows · updated just now · 4 lines from the source couldn\'t be used.']);
    expect(lead.querySelector('[data-glyph="dashed-ring"]')).not.toBeNull();
    expect(lead.nextElementSibling).toBe(toolbar.querySelector('.records-clear'));
    // A result's stream doesn't come back; a newer result brings its own.
    mounted.rerender(pluginEntry('6'));
    await waitFor(() => expect(mounted.port.resultSends).toHaveLength(2));
    await act(async () => mounted.port.resultSends[1]?.resolve({ ...resultContent('6', many(2)), stream }));
    await waitFor(() => expect(text()).toEqual(['', '2 rows · Current · updated just now']));
    expect(tally.querySelector('.state-glyph + .data-panel-word')).not.toBeNull();
  });

  it('says what it lost though no valid replacement ever came', async () => {
    const mounted = await shownPlugin({ ...resultContent('5', many(2)), stream });
    act(() => mounted.port.emit({
      ...where, kind: 'stream_state', live: true, linesDropped: n(4), pointsSkipped: n(0),
    }));
    expect(notice(mounted.section())).toBe('4 lines from the source couldn\'t be used.');
    const line = mounted.section().querySelector('[data-testid="stream-notice"]');
    expect(line?.closest('.data-panel-toolbar-status')).not.toBeNull();
    expect(line?.closest('[role="status"], [aria-live]')).toBeNull();
    expect(names(table(mounted.section()))).toHaveLength(2);
  });
});

describe('a table panel refreshing in place', () => {
  it('a_plugin_refresh_updates_the_table_in_place_and_never_renders_empty_or_loading', async () => {
    const mounted = await shownPlugin(resultContent('5', many(3)));
    const before = table(mounted.section());
    const grid = template(before);
    const seen = watch(mounted.section());
    mounted.rerender(pluginEntry('6'));
    await waitFor(() => expect(mounted.port.resultSends).toHaveLength(2));
    expect(pendingNote(mounted.section())?.textContent).toBe(PENDING);
    expect(table(mounted.section())).toBe(before);
    expect(names(before)).toHaveLength(3);
    act(() => mounted.port.resultSends[1]?.resolve(resultContent('6', many(5))));
    await waitFor(() => expect(names(before)).toHaveLength(5));
    expect(pendingNote(mounted.section())?.textContent).toBe('');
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
    expect(pendingNote(mounted.section())?.textContent).toBe(PENDING);
    expect(table(mounted.section())).toBe(before);
    act(() => mounted.port.sends[1]?.resolve(staticContent('4', many(6))));
    await waitFor(() => expect(names(before)).toHaveLength(6));
    expect(pendingNote(mounted.section())?.textContent).toBe('');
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

  it('a_refresh_while_a_column_is_renamed_keeps_the_field_its_text_and_its_caret', async () => {
    const saved: Array<JsonObject | null> = [];
    const mounted = await shownPlugin(resultContent('5', many(3)), { onTableView: (v) => saved.push(v) });
    const root = table(mounted.section());
    const columns = within(root).getByRole('button', { name: 'Columns' });
    columns.focus();
    fireEvent.click(columns);
    const rename = within(document.body).getByRole('button', { name: 'Rename Status' });
    rename.focus();
    fireEvent.click(rename);
    const field = within(document.body).getByRole('textbox', { name: 'Rename Status' }) as HTMLInputElement;
    fireEvent.input(Object.assign(field, { value: 'Stage' }));
    field.setSelectionRange(3, 3);

    mounted.rerender(pluginEntry('6'));
    await waitFor(() => expect(mounted.port.resultSends).toHaveLength(2));
    act(() => mounted.port.resultSends[1]?.resolve(resultContent('6', many(5))));
    await waitFor(() => expect(names(root)).toHaveLength(5));

    expect(table(mounted.section())).toBe(root);
    expect(within(document.body).getByRole('textbox', { name: 'Rename Status' })).toBe(field);
    expect(document.activeElement).toBe(field);
    expect([field.value, field.selectionStart, field.selectionEnd]).toEqual(['Stage', 3, 3]);
    fireEvent.keyDown(field, { key: 'Enter' });
    expect(root.querySelectorAll('.records-header')[1]?.firstElementChild?.textContent).toBe('Stage');
    mounted.unmount();
    expect(saved.at(-1)).toEqual({ version: 1, names: { status: 'Stage' } });
  });

  it('an_unmount_while_a_column_is_renamed_saves_the_name_typed', async () => {
    const saved: Array<JsonObject | null> = [];
    const mounted = await shownPlugin(resultContent('5', many(3)), { onTableView: (v) => saved.push(v) });
    const root = table(mounted.section());
    const columns = within(root).getByRole('button', { name: 'Columns' });
    columns.focus();
    fireEvent.click(columns);
    const rename = within(document.body).getByRole('button', { name: 'Rename Status' });
    rename.focus();
    fireEvent.click(rename);
    const field = within(document.body).getByRole('textbox', { name: 'Rename Status' }) as HTMLInputElement;
    fireEvent.input(Object.assign(field, { value: 'Stage' }));
    mounted.unmount();
    expect(saved).toEqual([{ version: 1, names: { status: 'Stage' } }]);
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

describe('a table panel refreshing on its interval', () => {
  const sleep = (ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms));
  /** Waits on real time, so it works while only the clock's interval is faked. */
  async function until(check: () => boolean, what: string): Promise<void> {
    for (let i = 0; i < 200; i += 1) {
      if (check()) return;
      await act(() => sleep(10));
    }
    throw new Error(`timed out waiting for ${what}`);
  }

  it('a_plugin_refresh_adds_or_removes_nothing_ahead_of_the_table_and_says_pending_on_the_toolbar_line', async () => {
    const mounted = await shownPlugin(resultContent('5', many(40)));
    const section = mounted.section();
    const before = table(section);
    // No line above the table: the status is on its toolbar line.
    expect(section.querySelector('.data-panel-header')).toBeNull();
    const note = pendingNote(section);
    expect(note?.getAttribute('role')).toBe('status');
    expect(note?.getAttribute('aria-live')).toBe('polite');
    expect(note?.textContent).toBe('');
    const moved = aheadOfContent(section);
    mounted.rerender(pluginEntry('6'));
    await waitFor(() => expect(mounted.port.resultSends).toHaveLength(2));
    expect(note?.textContent).toBe(PENDING);
    act(() => mounted.port.resultSends[1]?.resolve(resultContent('6', many(40))));
    await waitFor(() => expect(note?.textContent).toBe(''));
    expect(moved.stop()).toEqual([]);
    expect(section.querySelector('.data-panel-header')).toBeNull();
    expect(pendingNote(section)).toBe(note);
    expect(table(section)).toBe(before);
  });

  it('the_toolbar_keeps_the_count_word_age_and_note_in_one_line_box_and_an_idle_note_is_empty', async () => {
    const mounted = await shownPlugin(resultContent('5', many(3)));
    const section = mounted.section();
    const tally = section.querySelector('.records-toolbar > .records-tally') as HTMLElement;
    const classes = (node: Element) => [...node.children].map((child) => child.getAttribute('class'));
    // The count and the status share one inline box, which the toolbar cuts with `…`.
    expect(classes(tally)).toEqual(['records-count', 'records-status']);
    expect(tally.querySelector('.records-count')?.textContent).toBe('3 rows');
    // Every row is loaded, so the count has no paging part.
    expect((tally.querySelector('.data-panel-loaded') as HTMLElement).hidden).toBe(true);
    const summary = toolbarStatus(section) as HTMLElement;
    expect(summary.querySelector('svg')?.getAttribute('data-glyph')).toBe('check');
    expect(classes(summary)).toEqual([
      'data-panel-separator', 'state-glyph', 'data-panel-word', 'data-panel-detail', 'data-panel-pending', 'data-panel-notice',
    ]);
    expect(summary.textContent).toBe('· Current· updated just now');
    const note = pendingNote(section) as HTMLElement;
    // Idle, the note has no child at all, so `:empty` takes its margin away.
    expect(note.childNodes).toHaveLength(0);
    expect(note.matches(':empty')).toBe(true);
    mounted.rerender(pluginEntry('6'));
    await waitFor(() => expect(mounted.port.resultSends).toHaveLength(2));
    expect(note.matches(':empty')).toBe(false);
    expect(note.firstElementChild?.getAttribute('aria-hidden')).toBe('true');
    expect(classes(summary)).toEqual([
      'data-panel-separator', 'state-glyph', 'data-panel-word', 'data-panel-detail', 'data-panel-pending', 'data-panel-notice',
    ]);
    act(() => mounted.port.resultSends[1]?.resolve(resultContent('6', many(3))));
    await waitFor(() => expect(note.matches(':empty')).toBe(true));
    expect(toolbarStatus(section)).toBe(summary);
  });

  it('a_static_revision_adds_or_removes_nothing_ahead_of_the_table_and_says_pending_on_the_toolbar_line', async () => {
    const mounted = await shownStatic(staticContent('3', many(40)));
    const section = mounted.section();
    expect(section.querySelector('.data-panel-header')).toBeNull();
    const note = pendingNote(section);
    const moved = aheadOfContent(section);
    mounted.rerender(staticEntry('4'));
    await waitFor(() => expect(mounted.port.sends).toHaveLength(2));
    expect(note?.textContent).toBe(PENDING);
    act(() => mounted.port.sends[1]?.resolve(staticContent('4', many(41))));
    await waitFor(() => expect(names(table(section)).length).toBeGreaterThan(0));
    await waitFor(() => expect(note?.textContent).toBe(''));
    expect(moved.stop()).toEqual([]);
    expect(section.querySelector('.data-panel-header')).toBeNull();
    expect(pendingNote(section)).toBe(note);
  });

  it('a_failed_newer_pull_still_says_so_above_the_table', async () => {
    const mounted = await shownStatic(staticContent('3', many(3)));
    mounted.rerender(staticEntry('4'));
    await waitFor(() => expect(mounted.port.sends).toHaveLength(2));
    act(() => mounted.port.sends[1]?.reject(new PanelRequestError(null, 'timed out')));
    await waitFor(() =>
      expect(mounted.section().querySelector('.data-panel-error')?.textContent).toBe(
        "Couldn't load the newer result: timed out",
      ),
    );
    expect(pendingNote(mounted.section())?.textContent).toBe('');
    expect(names(table(mounted.section()))).toHaveLength(3);
  });

  it('a_refresh_on_time_never_reads_stale_and_a_late_one_does', async () => {
    vi.useFakeTimers({ toFake: ['setInterval', 'clearInterval'] });
    const clock = { now: NOW };
    const now = () => clock.now;
    // Run 1 fetched at NOW - 2 s and finished at NOW - 0.5 s, so run 2 is due at NOW + 59.5 s.
    const mounted = mount(pluginEntry('5', { asOfMs: NOW - 2_000, finishedMs: NOW - 500 }), { now });
    await until(() => mounted.port.resultSends.length === 1, 'the first pull');
    act(() => mounted.port.resultSends[0]?.resolve(resultContent('5', many(40))));
    const section = mounted.section();
    await until(() => state(section) === 'current', 'the first draw');
    const states: Array<string | null> = [];
    const observer = new MutationObserver(() => states.push(state(section)));
    observer.observe(section, { attributes: true, attributeFilter: ['data-view-state'] });

    // The panel's 30 s clock ticks at NOW + 30 s and NOW + 60 s, while run 2 is still running.
    clock.now = NOW + 30_000;
    act(() => void vi.advanceTimersByTime(30_000));
    clock.now = NOW + 60_000;
    act(() => void vi.advanceTimersByTime(30_000));
    expect(state(section)).toBe('current');
    // Run 2 fetched at NOW + 60 s and finished at NOW + 61.5 s; it is pulled and drawn.
    clock.now = NOW + 61_500;
    mounted.rerender(pluginEntry('6', { asOfMs: NOW + 60_000, finishedMs: NOW + 61_500 }), 1, { now });
    await until(() => mounted.port.resultSends.length === 2, 'the second pull');
    act(() => mounted.port.resultSends[1]?.resolve(resultContent('6', many(40))));
    await until(() => pendingNote(section)?.textContent === '', 'the second draw');
    expect(state(section)).toBe('current');

    // Run 3 never comes: 90 s after run 2 finished, the next tick reads Stale.
    clock.now = NOW + 61_500 + 89_999;
    act(() => void vi.advanceTimersByTime(30_000));
    expect(state(section)).toBe('current');
    clock.now = NOW + 61_500 + 90_000;
    act(() => void vi.advanceTimersByTime(30_000));
    expect(state(section)).toBe('stale');
    observer.disconnect();
    expect(states.slice(0, -1)).not.toContain('stale');
  });
});

describe('a table panel whose newer result fails to draw', () => {
  /** Draws as the app does, but fails the draw of a result of `count` records. */
  const failingAt = (count: number): DrawRecords => (descriptor, result, options) =>
    result.records.length === count
      ? Promise.resolve({ ok: false, error: { message: 'bad draw' } })
      : renderRecords(descriptor, result, options);
  const errorLine = (section: HTMLElement) => section.querySelector('.data-panel-error')?.textContent;

  it('a_plugin_table_keeps_its_rows_and_says_the_newer_result_failed_to_draw', async () => {
    const mounted = await shownPlugin(resultContent('5', many(3)), { draw: failingAt(7) });
    const section = mounted.section();
    const before = table(section);
    const seen = watch(section);
    mounted.rerender(pluginEntry('6'), 1, { draw: failingAt(7) });
    await waitFor(() => expect(mounted.port.resultSends).toHaveLength(2));
    act(() => mounted.port.resultSends[1]?.resolve(resultContent('6', many(7))));
    await waitFor(() => expect(errorLine(section)).toBe("Couldn't draw the newer result: bad draw"));
    expect(table(section)).toBe(before);
    expect(names(before)).toHaveLength(3);
    expect(state(section)).toBe('current');
    expect(pendingNote(section)?.textContent).toBe('');
    expectKept(seen, section);
  });

  it('a_static_table_keeps_its_rows_and_says_the_newer_revision_failed_to_draw', async () => {
    const mounted = await shownStatic(staticContent('3', many(3)), { draw: failingAt(7) });
    const section = mounted.section();
    const before = table(section);
    const seen = watch(section);
    mounted.rerender(staticEntry('4'), 1, { draw: failingAt(7) });
    await waitFor(() => expect(mounted.port.sends).toHaveLength(2));
    act(() => mounted.port.sends[1]?.resolve(staticContent('4', many(7))));
    await waitFor(() => expect(errorLine(section)).toBe("Couldn't draw the newer result: bad draw"));
    expect(table(section)).toBe(before);
    expect(names(before)).toHaveLength(3);
    expect(state(section)).toBe('current');
    expectKept(seen, section);
  });
});
