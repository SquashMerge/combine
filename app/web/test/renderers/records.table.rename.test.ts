import { fireEvent, within } from '@testing-library/dom';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { parseDescriptor, tableColumns, tableRow } from '../../src/model/records';
import type { JsonObject } from '../../src/model/records';
import { TableSession } from '../../src/model/tableSession';
import type { TableDraw } from '../../src/model/tableSession';
import { COLUMN_NAME_MAX, rowIdentities } from '../../src/model/tableView';
import { drawTable } from '../../src/renderers/records/table';
import type { LiveTable } from '../../src/renderers/records/table';
import { stubCanvas } from '../support/canvas';

const NOW = Date.parse('2026-12-01T12:00:00Z');

const COLUMNS = [
  { id: 'name', label: 'Name', type: 'text' },
  { id: 'status', label: 'Status', type: 'text' },
  { id: 'n', label: 'N', type: 'number' },
];

function build(records: JsonObject[], columns: unknown[] = COLUMNS): TableDraw {
  const descriptor = parseDescriptor({ record_type: 'combine/row@1', columns });
  if (descriptor === null) throw new Error('bad fixture');
  const cols = tableColumns(descriptor, records);
  const rows = records.map((record) => tableRow(descriptor, cols, record));
  return { columns: cols, rows, keys: rowIdentities(records, rows), nowMs: NOW };
}

function rec(i: number, status: string): JsonObject {
  return { key: `k${i}`, cells: { name: `item ${i}`, status, n: i } };
}

const SAMPLE = [rec(1, 'Backlog'), rec(2, 'Done'), rec(3, 'Backlog')];

function mount(draw: TableDraw = build(SAMPLE), session?: TableSession<DocumentFragment>): LiveTable {
  const table = drawTable(draw.columns, draw.rows, { onOpen: () => undefined, nowMs: NOW, keys: draw.keys, session });
  document.body.append(table.root);
  return table;
}

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  vi.useRealTimers();
  document.body.replaceChildren();
});

const headerLabels = (root: Element) =>
  [...root.querySelectorAll('.records-header')].map((h) => h.firstElementChild?.textContent);
const columnsButton = (root: Element) => within(root as HTMLElement).getByRole('button', { name: 'Columns' });
const chooser = () => within(document.body).getByRole('dialog', { name: 'Columns' });
const queryChooser = () => within(document.body).queryByRole('dialog', { name: 'Columns' });
const renameButton = (name: string) =>
  within(chooser()).getByRole('button', { name: `Rename ${name}` }) as HTMLButtonElement;
const resetButton = (name: string, original: string) =>
  within(chooser()).getByRole('button', { name: `Reset ${name} to ${original}` }) as HTMLButtonElement;
const field = (name: string) => within(chooser()).getByRole('textbox', { name: `Rename ${name}` }) as HTMLInputElement;
const openChooser = (root: Element) => {
  columnsButton(root).focus();
  fireEvent.click(columnsButton(root));
  return chooser();
};
/** Clicks Rename as a pointer would in a browser that focuses buttons on click. */
const startRename = (name: string) => {
  const button = renameButton(name);
  button.focus();
  fireEvent.click(button);
  return field(name);
};
const type = (input: HTMLInputElement, value: string) => fireEvent.input(Object.assign(input, { value }));
const press = (target: Element, key: string) => fireEvent.keyDown(target, { key });
const tick = () => new Promise((resolve) => setTimeout(resolve, 0));

describe('renaming a column from the chooser', () => {
  it('enter_keeps_the_name_for_the_header_filter_resize_chooser_and_popover', () => {
    const saved = vi.fn();
    const table = mount(build(SAMPLE), new TableSession<DocumentFragment>(saved));
    openChooser(table.root);
    const input = startRename('Status');
    expect(document.activeElement).toBe(input);
    expect(input.value).toBe('Status');
    expect(input.placeholder).toBe('Status');
    expect(input.maxLength).toBe(COLUMN_NAME_MAX);
    type(input, '  Stage  ');
    press(input, 'Enter');

    expect(headerLabels(table.root)).toEqual(['Name', 'Stage', 'N']);
    expect(saved).toHaveBeenLastCalledWith({ version: 1, names: { status: 'Stage' } });
    expect(within(table.root).getByRole('button', { name: 'Filter Stage' })).toBeTruthy();
    expect(within(table.root).getByRole('separator', { name: 'Resize Stage' })).toBeTruthy();
    // The chooser stays open, names the column and gives the focus back to its Rename button.
    expect(within(chooser()).getByRole('checkbox', { name: 'Stage' })).toBeTruthy();
    expect(within(chooser()).getByRole('button', { name: 'Move Stage up' })).toBeTruthy();
    expect(document.activeElement).toBe(renameButton('Stage'));
    expect(resetButton('Stage', 'Status')).toBeTruthy();

    fireEvent.click(within(table.root).getByRole('button', { name: 'Filter Stage' }));
    const popover = within(document.body).getByRole('dialog', { name: 'Filter Stage' });
    expect(within(popover).getByRole('listbox', { name: 'Stage values' })).toBeTruthy();
    expect(within(popover).getByRole('searchbox', { name: 'Stage contains' })).toBeTruthy();
    expect(within(popover).getByRole('button', { name: 'Clear the Stage filter' })).toBeTruthy();
    fireEvent.click(within(popover).getAllByRole('option').find((o) => o.textContent?.startsWith('Done')) as HTMLElement);
    expect(within(table.root).getByRole('button', { name: 'Filter Stage (filtered)' })).toBeTruthy();
  });

  it('escape_cancels_the_rename_and_leaves_the_chooser_open', () => {
    const saved = vi.fn();
    const table = mount(build(SAMPLE), new TableSession<DocumentFragment>(saved));
    openChooser(table.root);
    const input = startRename('Status');
    type(input, 'Stage');
    press(input, 'Escape');
    expect(queryChooser()).not.toBeNull();
    expect(within(chooser()).queryByRole('textbox')).toBeNull();
    expect(headerLabels(table.root)).toEqual(['Name', 'Status', 'N']);
    expect(saved).not.toHaveBeenCalled();
    expect(document.activeElement).toBe(renameButton('Status'));
    // A second Escape closes the chooser, as before.
    press(renameButton('Status'), 'Escape');
    expect(queryChooser()).toBeNull();
    expect(document.activeElement).toBe(columnsButton(table.root));
  });

  it('a_blur_keeps_the_name_and_the_focus_stays_where_it_went', async () => {
    const table = mount();
    openChooser(table.root);
    const input = startRename('Status');
    type(input, 'Stage');
    const up = within(chooser()).getByRole('button', { name: 'Move Status up' });
    up.focus();
    // The rename ends once the focus has moved, so the control taking it is never removed under it.
    expect(document.activeElement).toBe(up);
    await tick();
    expect(headerLabels(table.root)).toEqual(['Name', 'Stage', 'N']);
    expect(document.activeElement).toBe(within(chooser()).getByRole('button', { name: 'Move Stage up' }));
    expect(queryChooser()).not.toBeNull();
  });

  it('a_blur_that_changes_nothing_ends_the_rename_and_keeps_the_focus', async () => {
    const saved = vi.fn();
    const table = mount(build(SAMPLE), new TableSession<DocumentFragment>(saved));
    openChooser(table.root);
    startRename('Status');
    const down = within(chooser()).getByRole('button', { name: 'Move Status down' });
    down.focus();
    await tick();
    expect(within(chooser()).queryByRole('textbox')).toBeNull();
    expect(document.activeElement).toBe(within(chooser()).getByRole('button', { name: 'Move Status down' }));
    expect(saved).not.toHaveBeenCalled();
  });

  it('a_window_blur_keeps_the_field_open', async () => {
    const table = mount();
    openChooser(table.root);
    const input = startRename('Status');
    type(input, 'Sta');
    // The window losing the focus blurs the field but leaves it the active element.
    fireEvent.blur(input);
    await tick();
    expect(field('Status')).toBe(input);
    expect(input.value).toBe('Sta');
  });

  it('an_empty_name_or_reset_restores_the_label', () => {
    const saved = vi.fn();
    const table = mount(build(SAMPLE), new TableSession<DocumentFragment>(saved));
    openChooser(table.root);
    let input = startRename('Status');
    type(input, 'Stage');
    press(input, 'Enter');
    expect(headerLabels(table.root)).toEqual(['Name', 'Stage', 'N']);
    input = startRename('Stage');
    type(input, '   ');
    press(input, 'Enter');
    expect(headerLabels(table.root)).toEqual(['Name', 'Status', 'N']);
    expect(saved).toHaveBeenLastCalledWith(null);
    expect(within(chooser()).queryByRole('button', { name: /^Reset / })).toBeNull();

    input = startRename('Status');
    type(input, 'Stage');
    press(input, 'Enter');
    const reset = resetButton('Stage', 'Status');
    reset.focus();
    fireEvent.click(reset);
    expect(headerLabels(table.root)).toEqual(['Name', 'Status', 'N']);
    expect(saved).toHaveBeenLastCalledWith(null);
    expect(document.activeElement).toBe(renameButton('Status'));
  });

  it('a_name_is_plain_text_trimmed_and_at_most_64_characters', () => {
    const saved = vi.fn();
    const table = mount(build(SAMPLE), new TableSession<DocumentFragment>(saved));
    openChooser(table.root);
    let input = startRename('Status');
    type(input, '<img src=x onerror=alert(1)>');
    press(input, 'Enter');
    const header = table.root.querySelectorAll('.records-header')[1] as HTMLElement;
    expect(header.querySelector('img')).toBeNull();
    expect(header.firstElementChild?.textContent).toBe('<img src=x onerror=alert(1)>');
    expect(chooser().querySelector('img')).toBeNull();

    input = startRename('<img src=x onerror=alert(1)>');
    // maxLength limits typing; a longer value set by script is cut by the model.
    type(input, ` ${'y'.repeat(80)} `);
    press(input, 'Enter');
    expect(headerLabels(table.root)[1]).toBe('y'.repeat(COLUMN_NAME_MAX));
    expect(saved).toHaveBeenLastCalledWith({ version: 1, names: { status: 'y'.repeat(COLUMN_NAME_MAX) } });
  });

  it('the_sorted_header_is_announced_by_its_name', () => {
    const table = mount();
    openChooser(table.root);
    const input = startRename('Status');
    type(input, 'Stage');
    press(input, 'Enter');
    const header = within(table.root).getByRole('columnheader', { name: /^Stage/ });
    fireEvent.click(header);
    expect(header.getAttribute('aria-sort')).toBe('ascending');
  });

  it('fit_measures_the_name_in_the_header', () => {
    stubCanvas();
    const session = new TableSession<DocumentFragment>(() => undefined);
    session.seed({ version: 1, names: { n: 'A much longer name' } });
    const table = mount(build(SAMPLE), session);
    fireEvent.doubleClick(within(table.root).getByRole('separator', { name: 'Resize A much longer name' }));
    // Eight px a character: 18 * 8 + 48 = 192.
    expect(table.root.style.getPropertyValue('--records-template')).toBe('minmax(8rem, 1fr) minmax(8rem, 1fr) 192px');
  });

  it('copy_copies_the_cells_with_no_header_row', () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    vi.stubGlobal('navigator', { clipboard: { writeText } });
    const session = new TableSession<DocumentFragment>(() => undefined);
    session.seed({ version: 1, names: { status: 'Stage' } });
    const table = mount(build(SAMPLE), session);
    const row = table.root.querySelector('[role="row"][data-position]') as HTMLElement;
    fireEvent.keyDown(row, { key: 'c', metaKey: true });
    expect(writeText).toHaveBeenLastCalledWith('item 1\tBacklog\t1');
  });

  it('a_stored_name_shows_and_a_stored_name_of_a_gone_column_is_dropped', () => {
    const saved = vi.fn();
    const session = new TableSession<DocumentFragment>(saved);
    session.seed({ version: 1, names: { status: 'Stage', gone: 'Gone' } });
    const table = mount(build(SAMPLE), session);
    expect(headerLabels(table.root)).toEqual(['Name', 'Stage', 'N']);
    fireEvent.keyDown(within(table.root).getByRole('separator', { name: 'Resize N' }), { key: 'ArrowRight' });
    expect(saved).toHaveBeenLastCalledWith({ version: 1, widths: { n: 136 }, names: { status: 'Stage' } });
  });

  it('closing_the_chooser_keeps_a_name_being_typed', () => {
    const table = mount();
    openChooser(table.root);
    const input = startRename('Status');
    type(input, 'Stage');
    fireEvent.pointerDown(document.body);
    expect(queryChooser()).toBeNull();
    expect(headerLabels(table.root)).toEqual(['Name', 'Stage', 'N']);
  });

  it('a_name_being_typed_never_moves_the_focus_from_outside_the_table', async () => {
    const table = mount();
    openChooser(table.root);
    const input = startRename('Status');
    type(input, 'Stage');
    const outside = document.createElement('input');
    document.body.append(outside);
    // The focus leaving the popover closes it, which keeps the name; the focus stays where it went.
    outside.focus();
    await tick();
    expect(queryChooser()).toBeNull();
    expect(headerLabels(table.root)).toEqual(['Name', 'Stage', 'N']);
    expect(document.activeElement).toBe(outside);
    table.update(build([...SAMPLE, rec(4, 'Done')]));
    expect(document.activeElement).toBe(outside);
  });
});

describe('a refresh while a column is being renamed', () => {
  it('keeps_the_field_its_text_its_caret_and_its_focus', () => {
    const table = mount();
    openChooser(table.root);
    const input = startRename('Status');
    type(input, 'Stage');
    input.setSelectionRange(2, 2);
    const row = input.closest('li');
    const focus = vi.spyOn(HTMLElement.prototype, 'focus');
    const blurs = vi.fn();
    input.addEventListener('blur', blurs);

    table.update(build([rec(4, 'Done'), ...SAMPLE]));

    expect(field('Status')).toBe(input);
    expect(input.closest('li')).toBe(row);
    expect(document.activeElement).toBe(input);
    expect(input.value).toBe('Stage');
    expect(input.selectionStart).toBe(2);
    expect(input.selectionEnd).toBe(2);
    expect(focus).not.toHaveBeenCalled();
    expect(blurs).not.toHaveBeenCalled();
    // The rest of the chooser is redrawn around the row, in order.
    expect([...chooser().querySelectorAll('.records-columns > li')].map((li) => li.querySelector('input')?.dataset.focusId)).toEqual([
      'show:name',
      'show:status',
      'show:n',
    ]);
    press(input, 'Enter');
    expect(headerLabels(table.root)).toEqual(['Name', 'Stage', 'N']);
  });

  it('keeps_the_field_when_another_column_comes_or_goes', () => {
    const table = mount();
    openChooser(table.root);
    const input = startRename('Status');
    type(input, 'Stage');
    input.setSelectionRange(1, 3);
    const focus = vi.spyOn(HTMLElement.prototype, 'focus');
    const extra = [...COLUMNS, { id: 'owner', label: 'Owner', type: 'text' }];
    table.update(build(SAMPLE, extra));
    expect(field('Status')).toBe(input);
    expect(within(chooser()).getByRole('checkbox', { name: 'Owner' })).toBeTruthy();
    table.update(build(SAMPLE, [COLUMNS[1], COLUMNS[2]]));
    expect(field('Status')).toBe(input);
    expect(within(chooser()).queryByRole('checkbox', { name: 'Name' })).toBeNull();
    expect(document.activeElement).toBe(input);
    expect([input.value, input.selectionStart, input.selectionEnd]).toEqual(['Stage', 1, 3]);
    expect(focus).not.toHaveBeenCalled();
  });

  it('a_refresh_that_removes_the_column_drops_the_rename_and_keeps_the_focus_in_the_chooser', () => {
    const table = mount();
    openChooser(table.root);
    startRename('Status');
    table.update(build(SAMPLE, [COLUMNS[0], COLUMNS[2]]));
    expect(within(chooser()).queryByRole('textbox')).toBeNull();
    expect(chooser().contains(document.activeElement)).toBe(true);
  });
});

describe('the chooser stays keyboard accessible', () => {
  it('every_row_has_a_named_rename_button_in_its_tab_order', () => {
    const table = mount();
    openChooser(table.root);
    const tabbable = [...chooser().querySelectorAll<HTMLElement>('input, button')].map(
      (control) => control.getAttribute('aria-label') ?? control.closest('label')?.textContent,
    );
    expect(tabbable).toEqual([
      'Name',
      'Rename Name',
      'Move Name up',
      'Move Name down',
      'Status',
      'Rename Status',
      'Move Status up',
      'Move Status down',
      'N',
      'Rename N',
      'Move N up',
      'Move N down',
    ]);
    expect(columnsButton(table.root).title).toBe('Show, hide, move and rename columns');
  });

  it('opening_the_chooser_from_outside_never_starts_a_rename_or_takes_the_focus', () => {
    const table = mount();
    const outside = document.createElement('input');
    document.body.append(outside);
    outside.focus();
    fireEvent.click(columnsButton(table.root));
    expect(within(chooser()).queryByRole('textbox')).toBeNull();
    expect(document.activeElement).toBe(outside);
  });
});
