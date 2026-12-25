import { fireEvent } from '@testing-library/dom';
import { act, render, screen, waitFor } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { DecimalU64, HostId } from '../../src/model/ids';
import {
  type PanelContent,
  type PanelEntry,
  PanelRequestError,
  type PanelResultContent,
  type ResultAnnouncement,
} from '../../src/model/panels';
import { type JsonObject, parseDescriptor, parseResult } from '../../src/model/records';
import { DataPanel, type DataPanelProps, type DrawRecords } from '../../src/panels/DataPanel';
import { forgetPanelView } from '../../src/panels/panelViewMemory';
import { TableStatusHost } from '../../src/panels/tableStatus';
import { renderRecords } from '../../src/renderers/lazy';
import type { RenderOutcome } from '../../src/model/render';
import { LOADED_ROWS_COPY } from '../../src/panels/dataPanelView';
import { MemoryPanelPort } from '../support/memoryPanelPort';

// A table panel says its status on its table's toolbar line, right after the row count (SPEC.md,
// Data panels, One header line); every other panel keeps it on the line above its content.

const NOW = Date.parse('2026-12-16T12:00:00Z');
const HOST = 'host-1' as HostId;
const COLUMNS = [
  { id: 'name', label: 'Name', type: 'text' },
  { id: 'status', label: 'Status', type: 'text' },
];
const TABLE = 'combine/row@1';
const LOG = 'combine/log@1';

function rec(i: number): JsonObject {
  return { key: `k${i}`, cells: { name: `item ${i}`, status: i % 2 === 0 ? 'Open' : 'Done' } };
}

function logLine(i: number): JsonObject {
  return { at: `10:00:0${i % 10}`, title: `t${i}`, level: 'info', text: `line ${i}` };
}

const many = (n: number, of: (i: number) => JsonObject = rec) => Array.from({ length: n }, (_, i) => of(i));

function parts(recordType: string, records: JsonObject[], errors: unknown[] = []) {
  const descriptor = parseDescriptor(recordType === TABLE ? { record_type: recordType, columns: COLUMNS } : { record_type: recordType });
  const result = parseResult({ type: recordType, records, errors, as_of: new Date(NOW - 5_000).toISOString() });
  if (descriptor === null || result === null) throw new Error('bad fixture');
  return { descriptor, result };
}

function announcement(resultId: string, overrides: Partial<ResultAnnouncement>): ResultAnnouncement {
  return {
    resultId: resultId as DecimalU64,
    generation: '1' as DecimalU64,
    descriptorHash: 'h',
    recordType: TABLE,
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

function pluginEntry(resultId: string, overrides: Partial<ResultAnnouncement> = {}): PanelEntry {
  return {
    kind: 'listed',
    summary: {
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
        announcement: announcement(resultId, overrides),
      },
    },
  };
}

function resultContent(resultId: string, recordType: string, records: JsonObject[], errors: unknown[] = []): PanelResultContent {
  return {
    space: '/work',
    panel: 'p',
    resultId: resultId as DecimalU64,
    descriptorHash: 'h',
    kindHash: null,
    ...parts(recordType, records, errors),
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

function staticContent(revision: string, records: JsonObject[]): PanelContent {
  return {
    space: '/work',
    id: 'p',
    revision: revision as DecimalU64,
    renderer: 'records',
    source: '',
    state: 'validated',
    error: null,
    ...parts(TABLE, records),
  };
}

function mount(entry: PanelEntry, extra: Pick<DataPanelProps, 'draw'> = {}) {
  const port = new MemoryPanelPort();
  const props = (next: PanelEntry): DataPanelProps => ({
    hostId: HOST, space: '/work', panelId: 'p', focused: false, entry: next, session: 1, connected: true,
    now: () => NOW, port, ...extra,
  });
  const view = render(<DataPanel {...props(entry)} />);
  return {
    port,
    rerender: (next: PanelEntry) => view.rerender(<DataPanel {...props(next)} />),
    section: () => view.container.querySelector('section.data-panel') as HTMLElement,
  };
}

async function shownPlugin(
  first: PanelResultContent, overrides: Partial<ResultAnnouncement> = {}, extra: Pick<DataPanelProps, 'draw'> = {},
) {
  const mounted = mount(pluginEntry('5', overrides), extra);
  await waitFor(() => expect(mounted.port.resultSends).toHaveLength(1));
  act(() => mounted.port.resultSends[0]?.resolve(first));
  await waitFor(() => expect(mounted.section().getAttribute('data-view-state')).toBe('current'));
  return mounted;
}

async function shownStatic(first: PanelContent) {
  const mounted = mount(staticEntry('3'));
  await waitFor(() => expect(mounted.port.sends).toHaveLength(1));
  act(() => mounted.port.sends[0]?.resolve(first));
  await waitFor(() => expect(mounted.section().getAttribute('data-view-state')).toBe('current'));
  return mounted;
}

/** The text a reader sees: hidden elements and the decorative glyph left out. */
function shownText(node: Node): string {
  if (node instanceof Element && (node.hasAttribute('hidden') || node.tagName.toLowerCase() === 'svg')) return '';
  if (node.nodeType === Node.TEXT_NODE) return node.textContent ?? '';
  return [...node.childNodes].map(shownText).join('');
}

const tally = (section: HTMLElement) => section.querySelector('.records-toolbar > .records-tally') as HTMLElement;
const lines = (section: HTMLElement) =>
  [...section.querySelectorAll(':scope > p')].map((line) => `${line.className}: ${line.textContent}`);

afterEach(() => {
  // What a table keeps lasts for the run, and every test here draws under one panel ID.
  forgetPanelView(HOST, '/work', 'p');
  vi.restoreAllMocks();
  document.body.replaceChildren();
});

describe('a table panel status on its toolbar line', () => {
  it('a_lock_queue_table_says_its_status_right_after_the_row_count_with_nothing_above_the_table', async () => {
    const { section } = await shownStatic(staticContent('3', many(10)));
    const line = tally(section());
    expect(section().querySelector('.data-panel-header')).toBeNull();
    expect(lines(section())).toEqual([]);
    // The count, then the status: `10 rows · ✓ Current · updated just now`.
    expect([...line.children].map((child) => child.className)).toEqual(['records-count', 'records-status']);
    expect(shownText(line)).toBe('10 rows· Current· updated just now');
    expect(line.querySelector('.records-status .state-glyph')?.getAttribute('data-glyph')).toBe('check');
    expect(line.querySelector('.records-status .data-panel-loaded')?.hasAttribute('hidden')).toBe(true);
  });

  it('a_capped_result_folds_the_paging_notes_into_the_count_and_titles_them', async () => {
    const { section } = await shownPlugin(resultContent('5', TABLE, many(20)), { records: 20, recordsCapped: true });
    expect(screen.queryByText(/Showing the first/)).toBeNull();
    expect(screen.queryByText(LOADED_ROWS_COPY)).toBeNull();
    expect(lines(section())).toEqual([]);
    const line = tally(section());
    expect(shownText(line)).toBe('20 rows· first 20 loaded· Current· updated just now');
    expect(line.querySelector('.data-panel-loaded')?.getAttribute('title')).toBe(LOADED_ROWS_COPY);

    // Filtered, the count says how many of the loaded rows match.
    fireEvent.input(screen.getByRole('searchbox', { name: 'Filter rows' }), { target: { value: 'item 1' } });
    expect(shownText(line)).toBe('11 of 20 rows· first 20 loaded· Current· updated just now');
  });

  it('a_static_table_at_the_cap_folds_the_cap_into_the_count', async () => {
    const { section } = await shownStatic(staticContent('3', many(1_000)));
    expect(lines(section())).toEqual([]);
    expect(shownText(tally(section()))).toBe('1,000 rows· first 1,000 loaded· Current· updated just now');
  });

  it('keeps_every_problem_a_visible_line_above_the_table', async () => {
    const errors = [{ source: 'jira', code: 'timeout', message: 'slow' }];
    const mounted = await shownPlugin(resultContent('5', TABLE, many(3), errors), { errors: 1 });
    expect(lines(mounted.section())).toEqual(['data-panel-status: Some sources failed: jira (timeout). slow']);

    mounted.rerender(pluginEntry('6', { errors: 1 }));
    await waitFor(() => expect(mounted.port.resultSends).toHaveLength(2));
    act(() => mounted.port.resultSends[1]?.reject(new PanelRequestError(null, 'timed out')));
    await waitFor(() => expect(lines(mounted.section())).toEqual([
      "data-panel-error: Couldn't load the newer result: timed out",
      'data-panel-status: Some sources failed: jira (timeout). slow',
    ]));
    // The status stays on the toolbar line.
    expect(mounted.section().querySelector('.data-panel-header')).toBeNull();
    expect(shownText(tally(mounted.section()))).toBe('3 rows· Current· updated just now');
  });

  it('the_status_stays_a_polite_live_region_and_a_refresh_never_moves_the_focus', async () => {
    const mounted = await shownPlugin(resultContent('5', TABLE, many(3)));
    const filter = screen.getByRole('searchbox', { name: 'Filter rows' });
    filter.focus();
    const note = tally(mounted.section()).querySelector('.data-panel-pending') as HTMLElement;
    expect(note.getAttribute('role')).toBe('status');
    expect(note.getAttribute('aria-live')).toBe('polite');
    expect(note.textContent).toBe('');

    mounted.rerender(pluginEntry('6'));
    await waitFor(() => expect(mounted.port.resultSends).toHaveLength(2));
    expect(note.textContent).toBe('· loading newer…');
    expect(shownText(tally(mounted.section()))).toBe('3 rows· Current· updated just now· loading newer…');
    expect(document.activeElement).toBe(filter);

    act(() => mounted.port.resultSends[1]?.resolve(resultContent('6', TABLE, many(4))));
    await waitFor(() => expect(note.textContent).toBe(''));
    expect(tally(mounted.section()).querySelector('.data-panel-pending')).toBe(note);
    expect(shownText(tally(mounted.section()))).toBe('4 rows· Current· updated just now');
    expect(document.activeElement).toBe(filter);
  });

  it('a_log_panel_keeps_its_status_on_the_line_above_its_content', async () => {
    const { section } = await shownPlugin(resultContent('5', LOG, many(2, logLine)), { recordType: LOG });
    const header = section().querySelector(':scope > .data-panel-header') as HTMLElement;
    expect(header).not.toBeNull();
    expect(header.querySelector('.data-panel-word')?.textContent).toBe('Current');
    expect(header.querySelector('.data-panel-pending')?.getAttribute('role')).toBe('status');
    expect(section().querySelector('.records-status')).toBeNull();
  });
});

describe('the toolbar slots a table panel holds', () => {
  it('lets_go_of_the_table_and_slot_of_a_draw_a_newer_draw_superseded', async () => {
    // Every slot attached, and whether it is still held.
    const slots = new Map<HTMLElement, boolean>();
    const attach = TableStatusHost.prototype.attach;
    vi.spyOn(TableStatusHost.prototype, 'attach').mockImplementation(function (this: TableStatusHost, slot) {
      slots.set(slot, true);
      const detach = attach.call(this, slot);
      return () => {
        slots.set(slot, false);
        detach();
      };
    });
    const held = () => [...slots.values()].filter(Boolean).length;
    // The six-row draw finishes only when released, after a newer draw is shown.
    let release: () => void = () => undefined;
    let retired: RenderOutcome | null = null;
    const draw: DrawRecords = (descriptor, result, options) => {
      const drawing = renderRecords(descriptor, result, options);
      if (result.records.length !== 6) return drawing;
      return drawing.then((outcome) => new Promise((resolve) => {
        retired = outcome;
        release = () => resolve(outcome);
      }));
    };
    const mounted = await shownPlugin(resultContent('5', TABLE, many(3)), {}, { draw });
    expect(held()).toBe(1);

    mounted.rerender(pluginEntry('6'));
    await waitFor(() => expect(mounted.port.resultSends).toHaveLength(2));
    act(() => mounted.port.resultSends[1]?.resolve(resultContent('6', TABLE, many(6))));
    await waitFor(() => expect(retired).not.toBeNull());
    mounted.rerender(pluginEntry('7'));
    await waitFor(() => expect(mounted.port.resultSends).toHaveLength(3));
    act(() => mounted.port.resultSends[2]?.resolve(resultContent('7', TABLE, many(7))));
    await waitFor(() => expect(mounted.section().querySelector('.records-count')?.textContent).toBe('7 rows'));
    await act(async () => release());

    expect(mounted.section().querySelectorAll('.records-table')).toHaveLength(1);
    expect(held()).toBe(1);
    const shown = mounted.section().querySelector('.records-status');
    expect([...slots].filter(([, live]) => live).map(([slot]) => slot)).toEqual([shown]);
    // The superseded draw's slot is emptied with its table.
    const superseded = (retired as RenderOutcome | null);
    expect(superseded?.ok && superseded.fragment.querySelector('.records-status')?.childNodes.length).toBe(0);
  });
});
