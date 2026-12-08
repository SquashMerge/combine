import { fireEvent, within } from '@testing-library/dom';
import { afterEach, expect, it, vi } from 'vitest';
import { parseDescriptor, parseResult } from '../../src/model/records';
import { TableSession } from '../../src/model/tableSession';
import { renderRecords } from '../../src/renderers/lazy';

const NOW = Date.parse('2026-12-01T12:00:00Z');

afterEach(() => {
  vi.restoreAllMocks();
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
    <span class="records-count" role="status">2 rows</span>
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
    <div class="records-row records-row-link" role="row" aria-rowindex="2" data-position="0" tabindex="0" style="top: 0px;">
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
    <div class="records-row" role="row" aria-rowindex="3" data-position="1" style="top: 28px;">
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
    <div class="records-row" role="row" aria-rowindex="2" data-position="0" style="top: 0px;" tabindex="0">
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
    <div class="records-row records-row-link" role="row" aria-rowindex="3" data-position="1" tabindex="-1" style="top: 28px;">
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
    <div class="records-row records-row-link" role="row" aria-rowindex="2" data-position="0" tabindex="0" style="top: 0px;">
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
    <div class="records-row records-row-link" role="row" aria-rowindex="2" data-position="0" tabindex="0" style="top: 0px;">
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
