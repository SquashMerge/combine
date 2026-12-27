import { fireEvent, within } from '@testing-library/dom';
import { afterEach, expect, it, vi } from 'vitest';
import { parseDescriptor, parseResult } from '../../src/model/records';
import type { Cell, Column, TableRow } from '../../src/model/records';
import { TableSession, type TableDraw } from '../../src/model/tableSession';
import { loadRecordsTable, renderRecords, type RecordsTableFactory } from '../../src/renderers/lazy';
import { createTypeAhead } from '../../src/renderers/view/collectionKeys';

const NOW = Date.parse('2026-12-01T12:00:00Z');

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  document.body.replaceChildren();
});

it('preserves the ordinary records DOM through sort, filter and a live update', async () => {
  vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockReturnValue(84);
  vi.spyOn(HTMLElement.prototype, 'clientWidth', 'get').mockReturnValue(640);
  const descriptor = parseDescriptor({
    record_type: 'combine/row@1',
    columns: [
      { id: 'name', label: 'Name', type: 'text' },
      { id: 'state', label: 'State', type: 'state' },
      { id: 'seen', label: 'Seen', type: 'time' },
    ],
  });
  if (descriptor === null) throw new Error('bad fixture');
  const session = new TableSession<DocumentFragment>(() => undefined);
  const draw = async (records: unknown) => {
    const result = parseResult(records);
    if (result === null) throw new Error('bad fixture');
    const outcome = await renderRecords(descriptor, result, {
      onOpen: () => undefined,
      nowMs: NOW,
      table: session,
    });
    if (!outcome.ok) throw new Error(outcome.error.message);
    return outcome.fragment;
  };
  const beta = {
    key: 'b',
    url: 'https://example.test/b',
    cells: { name: 'Beta & Co.', state: 'Open', seen: '2026-12-01T11:59:30Z' },
  };
  const alpha = {
    key: 'a',
    cells: { name: 'Alpha', state: 'Done', seen: '2026-12-01T11:58:00Z' },
  };
  const initial = await draw([beta, alpha]);
  expect(session.present(initial)).toBe(false);
  document.body.append(initial);
  const ui = within(document.body);
  const grid = ui.getByRole('grid');
  const heading = ui.getByRole('columnheader', { name: /Name/ });
  const filter = ui.getByRole('searchbox', { name: 'Filter rows' });
  const html = (node: Element) => node.outerHTML.replaceAll('><', '>\n<');
  const changedDOM = () => [
    heading.getAttribute('aria-sort'),
    heading.querySelector('.records-sort')?.textContent,
    ui.getByRole('status').textContent,
    (ui.getByText('Clear filters') as HTMLButtonElement).hidden,
    grid.getAttribute('aria-rowcount'),
    html(grid.querySelector('.records-body')!),
  ];

  expect(html(document.body.firstElementChild!)).toMatchInlineSnapshot(`
    "<div class="combine-records">
    <div class="records-table" style="--records-columns: 3; --records-template: minmax(8rem, 1fr) minmax(8rem, 1fr) minmax(8rem, 1fr);">
    <div class="records-toolbar">
    <input class="records-filter" type="search" placeholder="Filter" aria-label="Filter rows" data-focus-id="table-filter">
    <button class="records-columns-button" type="button" title="Show, hide, move and rename columns" data-focus-id="table-columns" aria-haspopup="dialog" aria-expanded="false">Columns</button>
    <button class="records-clear" type="button" data-focus-id="table-clear" hidden="">Clear filters</button>
    <span class="records-tally">
    <span class="records-count" role="status">2 rows</span>
    </span>
    </div>
    <div class="records-scroller">
    <div class="records-grid" role="grid" aria-colcount="3" aria-rowcount="3">
    <div class="records-head" role="row">
    <div class="records-header" role="columnheader" aria-sort="none" tabindex="0" data-focus-id="sort:name">
    <span class="records-header-label">Name</span>
    <span class="records-sort">
    </span>
    <button class="records-header-filter" type="button" data-focus-id="filter:name" aria-haspopup="dialog" aria-expanded="false" aria-label="Filter Name" title="Filter Name">
    <svg width="12" height="12" viewBox="0 0 12 12" stroke="currentColor" aria-hidden="true" focusable="false" fill="none">
    <path d="M1.5 2h9L7 6.25V10l-2 1V6.25Z">
    </path>
    </svg>
    </button>
    <div class="records-resize" role="separator" aria-orientation="vertical" aria-label="Resize Name" aria-valuemin="48" aria-valuemax="4096" tabindex="0" data-focus-id="resize:name" aria-valuenow="128">
    </div>
    </div>
    <div class="records-header" role="columnheader" aria-sort="none" tabindex="0" data-focus-id="sort:state">
    <span class="records-header-label">State</span>
    <span class="records-sort">
    </span>
    <button class="records-header-filter" type="button" data-focus-id="filter:state" aria-haspopup="dialog" aria-expanded="false" aria-label="Filter State" title="Filter State">
    <svg width="12" height="12" viewBox="0 0 12 12" stroke="currentColor" aria-hidden="true" focusable="false" fill="none">
    <path d="M1.5 2h9L7 6.25V10l-2 1V6.25Z">
    </path>
    </svg>
    </button>
    <div class="records-resize" role="separator" aria-orientation="vertical" aria-label="Resize State" aria-valuemin="48" aria-valuemax="4096" tabindex="0" data-focus-id="resize:state" aria-valuenow="128">
    </div>
    </div>
    <div class="records-header" role="columnheader" aria-sort="none" tabindex="0" data-focus-id="sort:seen">
    <span class="records-header-label">Seen</span>
    <span class="records-sort">
    </span>
    <button class="records-header-filter" type="button" data-focus-id="filter:seen" aria-haspopup="dialog" aria-expanded="false" aria-label="Filter Seen" title="Filter Seen">
    <svg width="12" height="12" viewBox="0 0 12 12" stroke="currentColor" aria-hidden="true" focusable="false" fill="none">
    <path d="M1.5 2h9L7 6.25V10l-2 1V6.25Z">
    </path>
    </svg>
    </button>
    <div class="records-resize" role="separator" aria-orientation="vertical" aria-label="Resize Seen" aria-valuemin="48" aria-valuemax="4096" tabindex="0" data-focus-id="resize:seen" aria-valuenow="128">
    </div>
    </div>
    </div>
    <div class="records-body" style="height: 56px;">
    <div class="records-row records-row-link" role="row" aria-rowindex="2" data-position="0" data-view-at="/0" tabindex="0" style="top: 0px;">
    <div class="records-cell records-cell-text" role="gridcell">Beta &amp; Co.</div>
    <div class="records-cell records-cell-state" role="gridcell">
    <span class="records-state records-tone-neutral" data-state="Open">
    <svg class="records-glyph" data-glyph="ring" width="12" height="12" viewBox="0 0 12 12" fill="currentColor" stroke="currentColor" aria-hidden="true" focusable="false">
    <circle cx="6" cy="6" r="4" fill="none" stroke-width="2">
    </circle>
    </svg>
    <span class="records-state-word">Open</span>
    </span>
    </div>
    <div class="records-cell records-cell-time" role="gridcell" title="2026-12-01T11:59:30Z">just now</div>
    </div>
    <div class="records-row" role="row" aria-rowindex="3" data-position="1" data-view-at="/1" tabindex="-1" style="top: 28px;">
    <div class="records-cell records-cell-text" role="gridcell">Alpha</div>
    <div class="records-cell records-cell-state" role="gridcell">
    <span class="records-state records-tone-neutral" data-state="Done">
    <svg class="records-glyph" data-glyph="ring" width="12" height="12" viewBox="0 0 12 12" fill="currentColor" stroke="currentColor" aria-hidden="true" focusable="false">
    <circle cx="6" cy="6" r="4" fill="none" stroke-width="2">
    </circle>
    </svg>
    <span class="records-state-word">Done</span>
    </span>
    </div>
    <div class="records-cell records-cell-time" role="gridcell" title="2026-12-01T11:58:00Z">2 min ago</div>
    </div>
    </div>
    </div>
    </div>
    <p class="records-empty" hidden="">
    </p>
    </div>
    </div>"
  `);
  fireEvent.click(heading);
  expect(changedDOM()).toMatchInlineSnapshot(`
    [
      "ascending",
      "▲",
      "2 rows",
      true,
      "3",
      "<div class="records-body" style="height: 56px;">
    <div class="records-row" role="row" aria-rowindex="2" data-position="0" data-view-at="/1" tabindex="0" style="top: 0px;">
    <div class="records-cell records-cell-text" role="gridcell">Alpha</div>
    <div class="records-cell records-cell-state" role="gridcell">
    <span class="records-state records-tone-neutral" data-state="Done">
    <svg class="records-glyph" data-glyph="ring" width="12" height="12" viewBox="0 0 12 12" fill="currentColor" stroke="currentColor" aria-hidden="true" focusable="false">
    <circle cx="6" cy="6" r="4" fill="none" stroke-width="2">
    </circle>
    </svg>
    <span class="records-state-word">Done</span>
    </span>
    </div>
    <div class="records-cell records-cell-time" role="gridcell" title="2026-12-01T11:58:00Z">2 min ago</div>
    </div>
    <div class="records-row records-row-link" role="row" aria-rowindex="3" data-position="1" data-view-at="/0" tabindex="-1" style="top: 28px;">
    <div class="records-cell records-cell-text" role="gridcell">Beta &amp; Co.</div>
    <div class="records-cell records-cell-state" role="gridcell">
    <span class="records-state records-tone-neutral" data-state="Open">
    <svg class="records-glyph" data-glyph="ring" width="12" height="12" viewBox="0 0 12 12" fill="currentColor" stroke="currentColor" aria-hidden="true" focusable="false">
    <circle cx="6" cy="6" r="4" fill="none" stroke-width="2">
    </circle>
    </svg>
    <span class="records-state-word">Open</span>
    </span>
    </div>
    <div class="records-cell records-cell-time" role="gridcell" title="2026-12-01T11:59:30Z">just now</div>
    </div>
    </div>",
    ]
  `);
  fireEvent.input(filter, { target: { value: 'beta' } });
  expect(changedDOM()).toMatchInlineSnapshot(`
    [
      "ascending",
      "▲",
      "1 of 2 rows",
      false,
      "2",
      "<div class="records-body" style="height: 28px;">
    <div class="records-row records-row-link" role="row" aria-rowindex="2" data-position="0" data-view-at="/0" tabindex="0" style="top: 0px;">
    <div class="records-cell records-cell-text" role="gridcell">Beta &amp; Co.</div>
    <div class="records-cell records-cell-state" role="gridcell">
    <span class="records-state records-tone-neutral" data-state="Open">
    <svg class="records-glyph" data-glyph="ring" width="12" height="12" viewBox="0 0 12 12" fill="currentColor" stroke="currentColor" aria-hidden="true" focusable="false">
    <circle cx="6" cy="6" r="4" fill="none" stroke-width="2">
    </circle>
    </svg>
    <span class="records-state-word">Open</span>
    </span>
    </div>
    <div class="records-cell records-cell-time" role="gridcell" title="2026-12-01T11:59:30Z">just now</div>
    </div>
    </div>",
    ]
  `);
  const next = await draw([
    alpha,
    { ...beta, cells: { name: 'Beta updated', state: 'Done', seen: '2026-12-01T11:57:00Z' } },
  ]);
  expect(session.present(next)).toBe(true);
  expect(ui.getByRole('grid')).toBe(grid);
  expect(changedDOM()).toMatchInlineSnapshot(`
    [
      "ascending",
      "▲",
      "1 of 2 rows",
      false,
      "2",
      "<div class="records-body" style="height: 28px;">
    <div class="records-row records-row-link" role="row" aria-rowindex="2" data-position="0" data-view-at="/1" tabindex="0" style="top: 0px;">
    <div class="records-cell records-cell-text" role="gridcell">Beta updated</div>
    <div class="records-cell records-cell-state" role="gridcell">
    <span class="records-state records-tone-neutral" data-state="Done">
    <svg class="records-glyph" data-glyph="ring" width="12" height="12" viewBox="0 0 12 12" fill="currentColor" stroke="currentColor" aria-hidden="true" focusable="false">
    <circle cx="6" cy="6" r="4" fill="none" stroke-width="2">
    </circle>
    </svg>
    <span class="records-state-word">Done</span>
    </span>
    </div>
    <div class="records-cell records-cell-time" role="gridcell" title="2026-12-01T11:57:00Z">3 min ago</div>
    </div>
    </div>",
    ]
  `);
  session.clear();
});

type Presentation = Parameters<RecordsTableFactory>[2]['presentation'];

const NAME: Column = { id: 'name', label: 'Name', kind: 'text' };
const plain = (text: string): Cell => ({ text, kind: 'text', time: null, state: null, detail: '' });
const row = (...cells: Cell[]): TableRow => ({ cells, url: null });
const projected = (columns: Column[], rows: TableRow[]): TableDraw => ({
  columns,
  rows,
  keys: rows.map((_, i) => `/${i}`),
  nowMs: NOW,
});
const paintedRows = (root: HTMLElement) => [...root.querySelectorAll<HTMLElement>('[data-position]')];

async function mountPresented(draw: TableDraw, presentation: Presentation) {
  const factory = await loadRecordsTable();
  const table = factory(draw.columns, draw.rows, {
    keys: draw.keys,
    nowMs: draw.nowMs,
    onOpen: () => undefined,
    presentation,
  });
  document.body.append(table.root);
  return table;
}

it('reuses equal presentation keys but redraws a changed tone with the same text', async () => {
  let tone = 'success';
  const draw = vi.fn((owner: Document) => {
    const piece = owner.createElement('span');
    piece.className = `piece-${tone}`;
    piece.textContent = 'Ready';
    return piece;
  });
  const projection = projected([NAME], [row(plain('Ready'))]);
  const { root, live } = await mountPresented(projection, {
    cell: () => ({ key: tone, draw }),
    column: () => ({ filterable: false }),
  });
  const first = paintedRows(root)[0];
  expect(first?.firstElementChild?.firstElementChild?.className).toBe('piece-success');
  live.update({ ...projection, nowMs: NOW + 1_000 });
  expect(paintedRows(root)[0]).toBe(first);
  expect(draw).toHaveBeenCalledTimes(1);

  tone = 'warning';
  live.update({ ...projection, nowMs: NOW + 2_000 });
  const changed = paintedRows(root)[0];
  expect(changed?.firstElementChild?.firstElementChild?.className).toBe('piece-warning');
  expect(changed?.textContent).toBe(first?.textContent);
  expect(changed).not.toBe(first);
  expect(draw).toHaveBeenCalledTimes(2);
  live.dispose();
});

it('keeps native fallback, skips missing cells and retains outer metadata on custom and blank cells', async () => {
  const at = '2026-12-01T11:59:30Z';
  const cols: Column[] = [NAME, { id: 'state', label: 'State', kind: 'state' }, { id: 'time', label: 'Time', kind: 'time' }];
  const cells = [
    plain('Ready'),
    { ...plain('Passed'), kind: 'state', state: { shape: 'check', word: 'Passed', tone: 'success' } },
    { ...plain(at), kind: 'time', time: Date.parse(at) },
  ] satisfies Cell[];
  const projection = projected(cols, [row(...cells), row(plain('Other'))]);
  let blankTime = false;
  const draw = vi.fn((owner: Document) => owner.createTextNode('Custom'));
  const present = vi.fn<Presentation['cell']>(({ column, rowId }) => {
    if (column.id === 'name' && rowId === '/0') return { key: 'name', draw };
    if (column.id === 'time' && blankTime) return { key: 'blank', draw: () => null };
    return undefined;
  });
  const { root, live } = await mountPresented(projection, {
    cell: present,
    column: () => ({ filterable: false }),
  });
  expect(present.mock.calls.map(([site]) => [site.rowId, site.columnIndex])).toEqual([
    ['/0', 0], ['/0', 1], ['/0', 2], ['/1', 0],
  ]);
  expect(present.mock.calls[0]?.[0].column).toBe(NAME);
  expect(present.mock.calls[0]?.[0].row).toBe(projection.rows[0]);
  const before = within(paintedRows(root)[0]!).getAllByRole('gridcell');
  expect(before.map((cell) => cell.textContent)).toEqual(['Custom', 'Passed', 'just now']);
  expect(before[1]?.querySelector('[data-glyph="check"]')).not.toBeNull();
  expect(before[2]?.title).toBe(at);
  expect(draw).toHaveBeenCalledWith(document);
  expect(within(paintedRows(root)[1]!).getAllByRole('gridcell')).toHaveLength(1);

  blankTime = true;
  live.update(projection);
  const blank = within(paintedRows(root)[0]!).getAllByRole('gridcell')[2];
  expect(blank?.outerHTML).toBe(`<div class="records-cell records-cell-time" role="gridcell" title="${at}"></div>`);
  blankTime = false;
  live.update(projection);
  expect(within(paintedRows(root)[0]!).getByTitle(at).textContent).toBe('just now');

  live.update({ ...projection, rows: [row({ ...cells[0]!, kind: 'number' })], keys: ['/0'] });
  const custom = within(paintedRows(root)[0]!).getByRole('gridcell');
  expect(custom.className).toBe('records-cell records-cell-number');
  expect(custom.textContent).toBe('Custom');
  live.dispose();
});

it('invalidates equal-text rows when the visible column order changes and passes authored indices', async () => {
  const other: Column = { ...NAME, id: 'other' };
  const projection = projected([NAME, other], [row(plain('Equal'), plain('Equal'))]);
  const draw = vi.fn((owner: Document) => owner.createTextNode('Equal'));
  const cell = vi.fn<Presentation['cell']>(() => ({ key: 'same', draw }));
  const { root, live } = await mountPresented(projection, { cell, column: () => ({ filterable: false }) });
  const before = paintedRows(root)[0];
  cell.mockClear();
  fireEvent.click(within(root).getByRole('button', { name: 'Columns' }));
  const chooser = within(root).getByRole('dialog', { name: 'Columns' });
  fireEvent.click(chooser.querySelector('[data-focus-id="up:other"]')!);
  expect(cell.mock.calls.map(([site]) => [site.column.id, site.columnIndex])).toEqual([['other', 1], ['name', 0]]);
  expect(paintedRows(root)[0]).not.toBe(before);
  expect(paintedRows(root)[0]?.textContent).toBe(before?.textContent);
  expect(draw).toHaveBeenCalledTimes(4);
  live.dispose();
});

it('repaints the attached range and draws custom DOM only for painted rows and the active row', async () => {
  const projection = projected([NAME], Array.from({ length: 100 }, (_, i) => row(plain(`item ${i}`))));
  const draw = vi.fn((owner: Document, text: string) => owner.createTextNode(text));
  const cell = vi.fn<Presentation['cell']>(({ row, rowId }) => ({
    key: rowId,
    draw: (owner) => draw(owner, row.cells[0]!.text),
  }));
  const { root, live } = await mountPresented(projection, { cell, column: () => ({ filterable: false }) });
  expect(root.className).toBe('combine-records');
  expect(root.firstElementChild).toBe(live.root);
  expect(live.attached).toBe(true);
  expect(paintedRows(root)).toHaveLength(40);
  expect(cell).toHaveBeenCalledTimes(40);
  expect(draw).toHaveBeenCalledTimes(40);

  const scroller = root.querySelector<HTMLElement>('.records-scroller')!;
  Object.defineProperty(scroller, 'clientHeight', { value: 56 });
  const first = paintedRows(root)[0];
  first?.focus();
  live.setView();
  expect(paintedRows(root)).toHaveLength(12);
  expect(document.activeElement).toBe(first);
  expect(draw).toHaveBeenCalledTimes(40);

  cell.mockClear();
  draw.mockClear();
  scroller.scrollTop = 60 * 28;
  fireEvent.scroll(scroller);
  const positions = [0, ...Array.from({ length: 22 }, (_, i) => i + 50)];
  expect(paintedRows(root).map((row) => Number(row.dataset.position))).toEqual(positions);
  expect(cell.mock.calls.map(([site]) => site.rowId)).toEqual(positions.map((i) => `/${i}`));
  expect(draw.mock.calls.map(([, text]) => text)).toEqual(positions.slice(1).map((i) => `item ${i}`));
  expect(document.activeElement).toBe(first);
  live.dispose();
});

it('uses the current column policy and hands focus off only when a control goes away', async () => {
  const score: Column = { id: 'score', label: 'Score', kind: 'text' };
  const projection = projected([NAME, score], [
    row(plain('B'), plain('2')),
    row(plain('A'), plain('3')),
    row(plain('C'), plain('1')),
  ]);
  let sortable = true;
  let filterable = true;
  let direction = 1;
  const { root, live } = await mountPresented(projection, {
    cell: () => undefined,
    column: (column) => column.id === NAME.id ? {
      filterable,
      ...(sortable ? {
        compare: (left: TableRow, right: TableRow, descending: boolean) =>
          direction * (descending ? -1 : 1) * (Number(left.cells[1]?.text) - Number(right.cells[1]?.text)),
      } : {}),
    } : { filterable: false },
  });
  const ui = within(root);
  const names = () => paintedRows(root).map((row) => row.firstElementChild?.textContent);
  const header = ui.getByRole('columnheader', { name: /Name/ });
  const funnel = ui.getByRole('button', { name: 'Filter Name' });
  const search = ui.getByRole('searchbox', { name: 'Filter rows' });
  expect(ui.queryByRole('button', { name: /Filter Score/ })).toBeNull();
  fireEvent.keyDown(header, { key: 'Enter' });
  expect(names()).toEqual(['C', 'B', 'A']);
  fireEvent.click(header);
  expect(names()).toEqual(['A', 'B', 'C']);
  fireEvent.click(header);
  expect(names()).toEqual(['B', 'A', 'C']);
  fireEvent.click(header);
  direction = -1;
  live.update(projection);
  expect(names()).toEqual(['A', 'B', 'C']);

  funnel.focus();
  fireEvent.click(funnel);
  const dialog = ui.getByRole('dialog', { name: 'Filter Name' });
  const current = { ...projection, columns: [{ ...NAME, label: 'Current' }, score] };
  live.update(current);
  expect(ui.getByRole('dialog', { name: 'Filter Current' })).toBe(dialog);
  expect(within(dialog).getAllByRole('option').map((option) => option.textContent)).toEqual(['A1', 'B1', 'C1']);
  const contains = within(dialog).getByRole('searchbox', { name: 'Current contains' });
  fireEvent.input(contains, { target: { value: 'b' } });
  expect(names()).toEqual(['B']);
  live.setView();
  expect(ui.getByRole('dialog', { name: 'Filter Current' })).toBe(dialog);
  expect(document.activeElement).toBe(contains);
  expect(header.getAttribute('aria-sort')).toBe('ascending');
  expect(names()).toEqual(['B']);

  filterable = false;
  const focus = vi.spyOn(HTMLElement.prototype, 'focus');
  live.update(current);
  expect(ui.queryByRole('dialog')).toBeNull();
  expect(ui.queryByRole('button', { name: /Filter Current/ })).toBeNull();
  expect(names()).toEqual(['A', 'B', 'C']);
  expect(document.activeElement).toBe(search);
  expect(focus).toHaveBeenLastCalledWith({ preventScroll: true });
  fireEvent.click(funnel);
  fireEvent.input(contains, { target: { value: 'missing' } });
  expect(ui.queryByRole('dialog')).toBeNull();
  expect(names()).toEqual(['A', 'B', 'C']);

  (ui.getByRole('separator', { name: 'Resize Current' }) as HTMLElement).focus();
  sortable = false;
  live.update(current);
  expect(document.activeElement?.getAttribute('aria-label')).toBe('Resize Current');
  expect(header.hasAttribute('aria-sort')).toBe(false);
  expect(header.querySelector('.records-sort')).toBeNull();
  expect(fireEvent.keyDown(header, { key: 'Enter' })).toBe(true);
  expect(names()).toEqual(['B', 'A', 'C']);
  sortable = filterable = true;
  live.update(current);
  expect(header.getAttribute('aria-sort')).toBe('none');
  expect(ui.getByRole('button', { name: 'Filter Current' })).toBe(funnel);
  // A filter discarded with its capability stays gone; stale popover events cannot restore it.
  fireEvent.input(contains, { target: { value: 'missing' } });
  expect(names()).toEqual(['B', 'A', 'C']);
  header.focus();
  sortable = false;
  live.update(current);
  expect(document.activeElement).toBe(search);

  funnel.focus();
  live.update(projected([score], [row(plain('2')), row(plain('3')), row(plain('1'))]));
  expect(document.activeElement).toBe(search);
  live.dispose();
});

it('lets a header that is not sortable take focus but not the tab stop, fresh or after a policy change', async () => {
  const projection = projected([NAME], [row(plain('First'))]);
  let sortable = false;
  const { root, live } = await mountPresented(projection, {
    cell: () => undefined,
    column: () => ({ filterable: false, ...(sortable ? { compare: () => 0 } : {}) }),
  });
  const header = within(root).getByRole('columnheader', { name: /Name/ });
  // Unlike a fresh row (#410), a header is built as a tab stop, so the attribute is always there.
  expect(header.getAttribute('tabindex')).toBe('-1');
  header.focus();
  expect(document.activeElement).toBe(header);
  sortable = true;
  live.update(projection);
  expect(header.getAttribute('tabindex')).toBe('0');
  sortable = false;
  live.update(projection);
  expect(header.getAttribute('tabindex')).toBe('-1');
  live.dispose();
});

it('keeps the current original label under a native rename and drops settings for a removed column', async () => {
  const other: Column = { ...NAME, id: 'other' };
  const projection = projected([NAME, other], [row(plain('A'), plain('B'))]);
  const { root, live } = await mountPresented(projection, {
    cell: () => undefined,
    column: () => ({ filterable: true }),
  });
  const ui = within(root);
  const columns = ui.getByRole('button', { name: 'Columns' });
  fireEvent.click(columns);
  const chooser = within(ui.getByRole('dialog', { name: 'Columns' }));
  fireEvent.click(chooser.getAllByRole('button', { name: 'Rename Name' })[0]!);
  const field = chooser.getByRole('textbox', { name: 'Rename Name' });
  expect((field as HTMLInputElement).value).toBe('Name');
  fireEvent.input(field, { target: { value: '  My\u202Ename  ' } });
  fireEvent.keyDown(field, { key: 'Enter' });

  const renamed = { ...projection, columns: [{ ...NAME, label: '' }, other] };
  live.update(renamed);
  expect(ui.getByRole('columnheader', { name: /My name/ })).not.toBeNull();
  expect(ui.getByRole('separator', { name: 'Resize My name' })).not.toBeNull();
  expect(ui.getByRole('button', { name: 'Filter My name' })).not.toBeNull();
  fireEvent.click(chooser.getByRole('button', { name: 'Reset My name to' }));
  expect(ui.getAllByRole('columnheader')[0]?.firstElementChild?.textContent).toBe('');
  fireEvent.click(chooser.getByRole('button', { name: 'Rename' }));
  const unnamed = chooser.getByRole('textbox', { name: 'Rename' });
  expect((unnamed as HTMLInputElement).value).toBe('');
  fireEvent.input(unnamed, { target: { value: 'New name' } });
  fireEvent.keyDown(unnamed, { key: 'Enter' });
  fireEvent.keyDown(ui.getByRole('separator', { name: 'Resize New name' }), { key: 'ArrowRight' });
  fireEvent.click(chooser.getByRole('button', { name: 'Move New name down' }));
  fireEvent.click(chooser.getByRole('button', { name: 'Move New name up' }));
  fireEvent.click(chooser.getByRole('checkbox', { name: 'New name' }));

  live.update(projected([other], [row(plain('B'))]));
  live.update(renamed);
  expect(ui.getAllByRole('columnheader').map((node) => node.firstElementChild?.textContent)).toEqual(['Name', '']);
  expect(ui.getByRole('separator', { name: 'Resize' }).getAttribute('aria-valuenow')).toBe('128');
  expect(chooser.queryByRole('button', { name: /Reset New name/ })).toBeNull();
  live.dispose();
});

it('keeps native row keyboard and direct copy on the text projection', async () => {
  const writeText = vi.fn().mockResolvedValue(undefined);
  vi.stubGlobal('navigator', { clipboard: { writeText } });
  const projection = projected([NAME], [row(plain('First')), row(plain('Second'))]);
  const { root, live } = await mountPresented(projection, {
    cell: ({ row }) => ({
      key: row.cells[0]!.text,
      draw: (owner) => owner.createTextNode(`[${row.cells[0]!.text}]`),
    }),
    column: () => ({ filterable: false }),
  });
  const [first, second] = paintedRows(root);
  first?.focus();
  fireEvent.keyDown(first!, { key: 'ArrowDown' });
  expect(document.activeElement).toBe(second);
  expect(second?.textContent).toBe('[Second]');
  fireEvent.keyDown(second!, { key: 'c', metaKey: true });
  expect(writeText).toHaveBeenCalledExactlyOnceWith('Second');
  live.dispose();
});

it('focuses an inactive detail row before dispatching its click and moves the roving tab stop', async () => {
  const projection = projected([NAME], [row(plain('First')), row(plain('Second'))]);
  let focusedAtDispatch: Element | null = null;
  const pointer = vi.fn(() => {
    focusedAtDispatch = document.activeElement;
    return true;
  });
  const { root, live } = await mountPresented(projection, {
    cell: () => undefined,
    column: () => ({ filterable: false }),
    collection: {
      enabled: () => true,
      focusBeforeDetail: () => () => true,
      pointer,
      key: () => false,
      textColumn: () => NAME.id,
      matchesSelection: () => false,
      typeAhead: createTypeAhead(),
    },
  });
  const [first, second] = paintedRows(root);
  const tabOrder = () => paintedRows(root).map((row) => row.getAttribute('tabindex'));
  expect(tabOrder()).toEqual(['0', '-1']);
  first!.focus();
  fireEvent.click(second!);
  expect(pointer).toHaveBeenCalledExactlyOnceWith(
    { row: projection.rows[1], rowId: '/1', position: 1 }, expect.any(MouseEvent), second,
  );
  expect(focusedAtDispatch).toBe(second);
  expect(document.activeElement).toBe(second);
  expect(tabOrder()).toEqual(['-1', '0']);
  live.dispose();
});

it.each(['filter', 'chooser'] as const)('makes retained controls inert after disposal with an open %s', async (open) => {
  const projection = projected([NAME], Array.from({ length: 80 }, (_, i) => row(plain(`item ${i}`))));
  const cell = vi.fn<Presentation['cell']>(() => undefined);
  const column = vi.fn<Presentation['column']>(() => ({ filterable: true, compare: () => 0 }));
  const { root, live } = await mountPresented(projection, { cell, column });
  const ui = within(root);
  const header = ui.getByRole('columnheader', { name: /Name/ });
  const funnel = ui.getByRole('button', { name: 'Filter Name' });
  const chooser = ui.getByRole('button', { name: 'Columns' });
  const search = ui.getByRole('searchbox', { name: 'Filter rows' });
  fireEvent.input(search, { target: { value: 'item' } });
  const clear = ui.getByRole('button', { name: 'Clear filters' });
  const handle = ui.getByRole('separator', { name: 'Resize Name' });
  const scroller = root.querySelector<HTMLElement>('.records-scroller')!;
  const first = paintedRows(root)[0]!;
  fireEvent.pointerDown(handle, { clientX: 100 });
  const opener = open === 'filter' ? funnel : chooser;
  opener.focus();
  fireEvent.click(opener);
  const dialog = within(ui.getByRole('dialog'));
  let retained: () => void;
  if (open === 'filter') {
    const contains = dialog.getByRole('searchbox', { name: 'Name contains' });
    const option = dialog.getAllByRole('option')[0]!;
    const clearFilter = dialog.getByRole('button', { name: 'Clear the Name filter' });
    retained = () => {
      fireEvent.input(contains, { target: { value: 'missing' } });
      fireEvent.click(option);
      fireEvent.click(clearFilter);
    };
  } else {
    fireEvent.click(dialog.getByRole('button', { name: 'Rename Name' }));
    const draft = dialog.getByRole('textbox', { name: 'Rename Name' });
    fireEvent.input(draft, { target: { value: 'Must not be saved' } });
    retained = () => {
      fireEvent.blur(draft);
      fireEvent.keyDown(draft, { key: 'Enter' });
    };
  }

  const before = root.querySelector('.records-body')!.innerHTML;
  cell.mockClear();
  column.mockClear();
  const focus = vi.spyOn(HTMLElement.prototype, 'focus');
  live.dispose();
  expect(ui.queryByRole('dialog')).toBeNull();
  expect(header.firstElementChild?.textContent).toBe('Name');
  expect(root.querySelector('.records-body')?.innerHTML).toBe(before);
  const disposedDOM = root.outerHTML;
  const active = document.activeElement;
  retained();
  fireEvent.click(funnel);
  fireEvent.click(chooser);
  fireEvent.click(clear);
  fireEvent.click(header);
  fireEvent.keyDown(header, { key: 'Enter' });
  fireEvent.pointerMove(handle, { clientX: 140 });
  fireEvent.pointerUp(handle);
  fireEvent.doubleClick(handle);
  fireEvent.keyDown(handle, { key: 'ArrowRight' });
  fireEvent.click(first);
  fireEvent.keyDown(first, { key: 'End' });
  fireEvent.input(search);
  Object.defineProperty(scroller, 'clientHeight', { value: 56 });
  scroller.scrollTop = 40 * 28;
  fireEvent.scroll(scroller);
  live.update(projected([NAME], [row(plain('Replaced'))]));
  live.setView();
  live.dispose();
  expect(root.outerHTML).toBe(disposedDOM);
  expect((search as HTMLInputElement).value).toBe('item');
  expect(document.activeElement).toBe(active);
  expect(focus).not.toHaveBeenCalled();
  expect(cell).not.toHaveBeenCalled();
  expect(column).not.toHaveBeenCalled();
});

const enabledPresentation: Presentation = {
  cell: () => undefined,
  column: () => ({ filterable: true }),
};

it.each(['Filter Name', 'Columns'])('cleans up %s when its initial focus disposes the table', async (name) => {
  const other: Column = { id: 'other', label: 'Other', kind: 'text' };
  const { root, live } = await mountPresented(projected([NAME, other], [row(plain('A'), plain('B'))]), enabledPresentation);
  const outside = document.createElement('button');
  document.body.append(outside);
  const opener = within(root).getByRole('button', { name });
  opener.focus();
  root.addEventListener('focusin', (event) => {
    if (!(event.target as Element).closest('[role="dialog"]')) return;
    live.dispose();
    outside.focus();
  });
  const add = vi.spyOn(document, 'addEventListener');
  const remove = vi.spyOn(document, 'removeEventListener');
  fireEvent.click(opener);
  expect(within(root).queryByRole('dialog')).toBeNull();
  expect(opener.getAttribute('aria-expanded')).toBe('false');
  expect(document.activeElement).toBe(outside);
  const listeners = add.mock.calls.filter(([type]) => type === 'pointerdown');
  expect(listeners).toHaveLength(1);
  expect(remove).toHaveBeenCalledWith(...listeners[0]!);
});

it.each(['Filter Name', 'Columns'])('dismisses %s synchronously from its initial focus', async (name) => {
  const other: Column = { id: 'other', label: 'Other', kind: 'text' };
  const { root, live } = await mountPresented(projected([NAME, other], [row(plain('A'), plain('B'))]), enabledPresentation);
  const opener = within(root).getByRole('button', { name });
  opener.focus();
  root.addEventListener('focusin', (event) => {
    const target = event.target as Element;
    if (target.closest('[role="dialog"]')) fireEvent.keyDown(target, { key: 'Escape' });
  });
  fireEvent.click(opener);
  expect(within(root).queryByRole('dialog')).toBeNull();
  expect(opener.getAttribute('aria-expanded')).toBe('false');
  expect(document.activeElement).toBe(opener);
  live.dispose();
});

it('does not retake focus after a row movement disposes the table', async () => {
  const { root, live } = await mountPresented(projected([NAME], [row(plain('A')), row(plain('B'))]), enabledPresentation);
  const outside = document.createElement('button');
  document.body.append(outside);
  const [first, second] = paintedRows(root);
  second!.addEventListener('focus', () => {
    live.dispose();
    outside.focus();
  }, { once: true });
  first!.focus();
  fireEvent.keyDown(first!, { key: 'ArrowDown' });
  expect(document.activeElement).toBe(outside);
});

it('commits a draft on normal chooser close but ignores its retired Reset', async () => {
  const { root, live } = await mountPresented(projected([NAME], [row(plain('A'))]), enabledPresentation);
  const ui = within(root);
  const opener = ui.getByRole('button', { name: 'Columns' });
  fireEvent.click(opener);
  const chooser = within(ui.getByRole('dialog'));
  fireEvent.click(chooser.getByRole('button', { name: 'Rename Name' }));
  const rename = chooser.getByRole('textbox');
  fireEvent.input(rename, { target: { value: 'First name' } });
  fireEvent.keyDown(rename, { key: 'Enter' });
  const retiredReset = chooser.getByRole('button', { name: 'Reset First name to Name' });

  fireEvent.click(chooser.getByRole('button', { name: 'Rename First name' }));
  fireEvent.input(chooser.getByRole('textbox'), { target: { value: 'Kept draft' } });
  fireEvent.click(opener);
  expect(ui.queryByRole('dialog')).toBeNull();
  expect(ui.getByRole('columnheader').firstElementChild?.textContent).toBe('Kept draft');

  fireEvent.click(opener);
  fireEvent.click(retiredReset);
  expect(ui.getByRole('columnheader').firstElementChild?.textContent).toBe('Kept draft');
  fireEvent.click(ui.getByRole('button', { name: 'Reset Kept draft to Name' }));
  expect(ui.getByRole('columnheader').firstElementChild?.textContent).toBe('Name');
  live.dispose();
});

it('ignores a Reset retired while its column is being edited', async () => {
  const { root, live } = await mountPresented(projected([NAME], [row(plain('A'))]), enabledPresentation);
  const ui = within(root);
  fireEvent.click(ui.getByRole('button', { name: 'Columns' }));
  const chooser = within(ui.getByRole('dialog'));
  fireEvent.click(chooser.getByRole('button', { name: 'Rename Name' }));
  const first = chooser.getByRole('textbox');
  fireEvent.input(first, { target: { value: 'Saved name' } });
  fireEvent.keyDown(first, { key: 'Enter' });

  const retired = chooser.getByRole('button', { name: 'Reset Saved name to Name' });
  fireEvent.click(chooser.getByRole('button', { name: 'Rename Saved name' }));
  const editor = chooser.getByRole('textbox');
  fireEvent.input(editor, { target: { value: 'Next name' } });
  expect(retired.isConnected).toBe(false);
  fireEvent.click(retired);
  expect(ui.getByRole('columnheader').firstElementChild?.textContent).toBe('Saved name');
  expect(chooser.getByRole('textbox')).toBe(editor);
  expect(document.activeElement).toBe(editor);

  fireEvent.keyDown(editor, { key: 'Enter' });
  expect(ui.getByRole('columnheader').firstElementChild?.textContent).toBe('Next name');
  fireEvent.click(chooser.getByRole('button', { name: 'Reset Next name to Name' }));
  expect(ui.getByRole('columnheader').firstElementChild?.textContent).toBe('Name');
  live.dispose();
});

it.each(['Enter', 'Escape'])('ignores %s from a superseded rename editor', async (key) => {
  const { root, live } = await mountPresented(projected([NAME], [row(plain('A'))]), enabledPresentation);
  const ui = within(root);
  fireEvent.click(ui.getByRole('button', { name: 'Columns' }));
  const chooser = within(ui.getByRole('dialog'));
  fireEvent.click(chooser.getByRole('button', { name: 'Rename Name' }));
  const retired = chooser.getByRole('textbox');
  fireEvent.input(retired, { target: { value: 'First name' } });
  fireEvent.keyDown(retired, { key: 'Enter' });

  fireEvent.click(chooser.getByRole('button', { name: 'Rename First name' }));
  const editor = chooser.getByRole('textbox');
  fireEvent.input(editor, { target: { value: 'Second name' } });
  expect(retired.isConnected).toBe(false);
  fireEvent.keyDown(retired, { key });
  expect(ui.getByRole('columnheader').firstElementChild?.textContent).toBe('First name');
  expect(chooser.queryByRole('textbox')).toBe(editor);
  expect(document.activeElement).toBe(editor);

  fireEvent.keyDown(editor, { key: 'Enter' });
  expect(ui.getByRole('columnheader').firstElementChild?.textContent).toBe('Second name');
  expect(chooser.queryByRole('textbox')).toBeNull();
  live.dispose();
});

it.each(['Rename', 'Reset', 'Move', 'Show'] as const)(
  'ignores retired %s when a column returns under the same ID in the open chooser',
  async (action) => {
    const other: Column = { id: 'other', label: 'Other', kind: 'text' };
    const projection = projected([NAME, other], [row(plain('A'), plain('B'))]);
    const { root, live } = await mountPresented(projection, enabledPresentation);
    const ui = within(root);
    fireEvent.click(ui.getByRole('button', { name: 'Columns' }));
    const dialog = ui.getByRole('dialog');
    const chooser = within(dialog);
    const rename = (name: string) => {
      fireEvent.click(chooser.getByRole('button', { name: 'Rename Name' }));
      const editor = chooser.getByRole('textbox');
      fireEvent.input(editor, { target: { value: name } });
      fireEvent.keyDown(editor, { key: 'Enter' });
    };
    const controls = (name: string) => ({
      Rename: chooser.getByRole('button', { name: `Rename ${name}` }),
      Reset: chooser.getByRole('button', { name: `Reset ${name} to Name` }),
      Move: chooser.getByRole('button', { name: `Move ${name} down` }),
      Show: chooser.getByRole('checkbox', { name }),
    });
    const activate = (control: HTMLElement) => {
      if (control instanceof HTMLInputElement) {
        control.checked = false;
        fireEvent.change(control);
      } else fireEvent.click(control);
    };
    const read = () => ({
      headings: ui.getAllByRole('columnheader').map((node) => node.firstElementChild?.textContent),
      editing: chooser.queryByRole('textbox') !== null,
    });
    rename('Old name');
    const retired = controls('Old name')[action];
    live.update(projected([other], [row(plain('B'))]));
    live.update(projection);
    expect(ui.getByRole('dialog')).toBe(dialog);
    rename('Current name');
    const current = controls('Current name')[action];
    expect(retired.isConnected).toBe(false);
    expect(current).not.toBe(retired);
    activate(retired);
    expect(read()).toEqual({ headings: ['Current name', 'Other'], editing: false });

    activate(current);
    expect(read()).toEqual({
      Rename: { headings: ['Current name', 'Other'], editing: true },
      Reset: { headings: ['Name', 'Other'], editing: false },
      Move: { headings: ['Other', 'Current name'], editing: false },
      Show: { headings: ['Other'], editing: false },
    }[action]);
    live.dispose();
  },
);

it('accepts Contains only from the current box after a same-ID column kind change', async () => {
  const projection = projected([NAME], [row(plain('1')), row(plain('2'))]);
  const { root, live } = await mountPresented(projection, enabledPresentation);
  const ui = within(root);
  const texts = () => paintedRows(root).map((row) => row.textContent);
  fireEvent.click(ui.getByRole('button', { name: 'Filter Name' }));
  const dialog = ui.getByRole('dialog');
  const oldBox = within(dialog).getByRole('searchbox', { name: 'Name contains' });
  fireEvent.input(oldBox, { target: { value: '2' } });
  expect(texts()).toEqual(['2']);
  fireEvent.input(oldBox, { target: { value: '' } });

  live.update(projected([{ ...NAME, kind: 'number' }], [row(plain('1')), row(plain('2'))]));
  expect(within(dialog).queryByRole('searchbox')).toBeNull();
  fireEvent.input(oldBox, { target: { value: 'missing' } });
  live.update(projection);
  expect(ui.getByRole('dialog')).toBe(dialog);
  const currentBox = within(dialog).getByRole('searchbox', { name: 'Name contains' });
  expect(currentBox).not.toBe(oldBox);
  expect(texts()).toEqual(['1', '2']);
  fireEvent.input(oldBox, { target: { value: 'still missing' } });
  expect(texts()).toEqual(['1', '2']);
  fireEvent.input(currentBox, { target: { value: '1' } });
  expect(texts()).toEqual(['1']);
  live.dispose();
});
