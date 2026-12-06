import { fireEvent, within } from '@testing-library/dom';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { parseDescriptor, parseResult } from '../../src/model/records';
import { TableSession } from '../../src/model/tableSession';
import { renderRecords } from '../../src/renderers/records/render';
import { tableColumns, tableRow } from '../../src/model/records';
import type { JsonObject } from '../../src/model/records';
import type { TableDraw } from '../../src/model/tableSession';
import { rowIdentities } from '../../src/model/tableView';
import { drawTable } from '../../src/renderers/records/table';
import { stubCanvas } from '../support/canvas';

const NOW = Date.parse('2026-12-01T12:00:00Z');

async function draw(
  descriptor: unknown,
  result: unknown,
  table?: TableSession<DocumentFragment>,
): Promise<HTMLElement> {
  const parsed = parseDescriptor(descriptor);
  const records = parseResult(result);
  if (parsed === null || records === null) throw new Error('bad fixture');
  const outcome = await renderRecords(parsed, records, { onOpen: () => undefined, nowMs: NOW, table });
  if (!outcome.ok) throw new Error(outcome.error.message);
  const mount = document.createElement('div');
  mount.append(outcome.fragment);
  document.body.append(mount);
  return mount;
}

const DESCRIPTOR = {
  record_type: 'combine/row@1',
  columns: [
    { id: 'name', label: 'Name', type: 'text' },
    { id: 'status', label: 'Status', type: 'text' },
    { id: 'n', label: 'N', type: 'number' },
  ],
};

function record(i: number, status: string, name = `item ${i}`): Record<string, unknown> {
  return { key: `k${i}`, cells: { name, status, n: i } };
}

const SAMPLE = {
  type: 'combine/row@1',
  records: [record(1, 'Backlog'), record(2, 'Done'), record(3, 'Backlog')],
};

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  document.body.replaceChildren();
});

const headerLabels = (root: Element) =>
  [...root.querySelectorAll('.records-header')].map((h) => h.firstElementChild?.textContent);
const firstRow = (root: Element) =>
  [...(root.querySelector('[role="row"][data-position]')?.querySelectorAll('[role="gridcell"]') ?? [])].map(
    (cell) => cell.textContent,
  );
const columnsButton = (root: Element) => within(root as HTMLElement).getByRole('button', { name: 'Columns' });
const chooser = () => within(document.body).getByRole('dialog', { name: 'Columns' });
const checkbox = (name: string) => within(chooser()).getByRole('checkbox', { name }) as HTMLInputElement;
const move = (label: string, way: 'up' | 'down') =>
  within(chooser()).getByRole('button', { name: `Move ${label} ${way}` }) as HTMLButtonElement;
const separator = (root: Element, label: string) =>
  within(root as HTMLElement).getByRole('separator', { name: `Resize ${label}` });
const template = (root: Element) => (root as HTMLElement).querySelector<HTMLElement>('.records-table')?.style.getPropertyValue('--records-template');
const openChooser = (root: Element) => {
  fireEvent.click(columnsButton(root));
  return chooser();
};

describe('the column chooser', () => {
  it('the_chooser_hides_and_shows_columns', async () => {
    const root = await draw(DESCRIPTOR, SAMPLE);
    const button = columnsButton(root);
    expect(button.getAttribute('aria-haspopup')).toBe('dialog');
    expect(button.getAttribute('aria-expanded')).toBe('false');
    openChooser(root);
    expect(button.getAttribute('aria-expanded')).toBe('true');
    expect(within(chooser()).getAllByRole<HTMLInputElement>('checkbox').map((c) => c.checked)).toEqual([true, true, true]);
    fireEvent.click(checkbox('Status'));
    expect(headerLabels(root)).toEqual(['Name', 'N']);
    expect(firstRow(root)).toEqual(['item 1', '1']);
    expect(root.querySelector('[role="grid"]')?.getAttribute('aria-colcount')).toBe('2');
    expect(checkbox('Status').checked).toBe(false);
    fireEvent.click(checkbox('Status'));
    expect(headerLabels(root)).toEqual(['Name', 'Status', 'N']);
    expect(root.querySelector('[role="grid"]')?.getAttribute('aria-colcount')).toBe('3');
  });

  it('hiding_the_sorted_column_clears_the_sort_and_the_free_text_box_matches_shown_columns_only', async () => {
    const root = await draw(DESCRIPTOR, SAMPLE);
    const status = root.querySelectorAll('.records-header')[1] as HTMLElement;
    fireEvent.click(status);
    expect(status.getAttribute('aria-sort')).toBe('ascending');
    openChooser(root);
    fireEvent.click(checkbox('Status'));
    fireEvent.click(checkbox('Status'));
    expect((root.querySelectorAll('.records-header')[1] as HTMLElement).getAttribute('aria-sort')).toBe('none');
    fireEvent.click(checkbox('Status'));
    const box = root.querySelector('.records-filter') as HTMLInputElement;
    fireEvent.input(Object.assign(box, { value: 'backlog' }));
    expect(root.querySelector('.records-count')?.textContent).toBe('0 of 3 rows');
  });

  it('the_last_shown_column_cannot_be_hidden', async () => {
    const root = await draw(DESCRIPTOR, SAMPLE);
    openChooser(root);
    fireEvent.click(checkbox('Status'));
    fireEvent.click(checkbox('N'));
    const last = checkbox('Name');
    expect(last.disabled).toBe(true);
    expect(last.title).toBe('At least one column stays visible.');
    expect(checkbox('N').disabled).toBe(false);
    expect(checkbox('N').title).toBe('');
    fireEvent.click(last);
    expect(headerLabels(root)).toEqual(['Name']);
  });

  it('the_chooser_moves_columns_up_and_down_from_the_keyboard', async () => {
    const root = await draw(DESCRIPTOR, SAMPLE);
    columnsButton(root).focus();
    openChooser(root);
    expect(document.activeElement).toBe(checkbox('Name'));
    expect(move('Name', 'up').disabled).toBe(true);
    expect(move('N', 'down').disabled).toBe(true);
    const down = move('Name', 'down');
    down.focus();
    fireEvent.click(down);
    expect(headerLabels(root)).toEqual(['Status', 'Name', 'N']);
    expect(firstRow(root)).toEqual(['Backlog', 'item 1', '1']);
    expect(document.activeElement).toBe(move('Name', 'down'));
    fireEvent.click(move('Name', 'down'));
    expect(headerLabels(root)).toEqual(['Status', 'N', 'Name']);
    expect(move('Name', 'down').disabled).toBe(true);
    expect(document.activeElement).toBe(move('Name', 'up'));
    fireEvent.click(move('Name', 'up'));
    expect(headerLabels(root)).toEqual(['Status', 'Name', 'N']);
    expect(within(chooser()).getAllByRole('checkbox').map((c) => c.closest('label')?.textContent)).toEqual([
      'Status',
      'Name',
      'N',
    ]);
  });

  describe('the chooser list scroll', () => {
    const ROW = 28;
    const LIST_TOP = 100;
    const LIST_HEIGHT = 240;
    const WIDE = {
      record_type: 'combine/row@1',
      columns: Array.from({ length: 32 }, (_, i) => ({ id: `c${i}`, label: `C${i}`, type: 'text' })),
    };
    const wideDraw = (): TableDraw => {
      const descriptor = parseDescriptor(WIDE);
      if (descriptor === null) throw new Error('bad fixture');
      const records: JsonObject[] = [{ key: 'k1', cells: Object.fromEntries(WIDE.columns.map((c) => [c.id, 'x'])) }];
      const columns = tableColumns(descriptor, records);
      const rows = records.map((r) => tableRow(descriptor, columns, r));
      return { columns, rows, keys: rowIdentities(records, rows), nowMs: NOW };
    };
    const rect = (top: number, height: number) =>
      ({ top, bottom: top + height, left: 0, right: 200, width: 200, height, x: 0, y: top, toJSON: () => ({}) }) as DOMRect;

    /**
     * A 32-column table with its chooser open, laid out like a browser would: the list is 240 px
     * tall at y = 100 and scrolls, each column's row is 28 px. Records every focus() call's options.
     */
    function openWide() {
      const first = wideDraw();
      const table = drawTable(first.columns, first.rows, { onOpen: () => undefined, nowMs: NOW, keys: first.keys });
      const mount = document.createElement('div');
      mount.append(table.root);
      document.body.append(mount);
      const scroller = table.root.querySelector('.records-scroller') as HTMLElement;
      scroller.scrollTop = 40;
      columnsButton(mount).focus();
      openChooser(mount);
      const list = chooser().querySelector('.records-columns') as HTMLElement;
      Object.defineProperty(list, 'clientHeight', { configurable: true, value: LIST_HEIGHT });
      const original = HTMLElement.prototype.getBoundingClientRect;
      vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockImplementation(function (this: HTMLElement) {
        if (this === list) return rect(LIST_TOP, LIST_HEIGHT);
        const row = this.closest('.records-column');
        if (row !== null && row.parentElement === list) {
          return rect(LIST_TOP + [...list.children].indexOf(row) * ROW - list.scrollTop, ROW);
        }
        return original.call(this);
      });
      const calls: Array<FocusOptions | undefined> = [];
      const focus = HTMLElement.prototype.focus;
      vi.spyOn(HTMLElement.prototype, 'focus').mockImplementation(function (this: HTMLElement, options) {
        calls.push(options);
        focus.call(this, options);
      });
      const labelAt = (i: number) => list.children[i]?.querySelector('.records-column-name')?.textContent ?? '';
      return { table, list, scroller, calls, labelAt };
    }

    it('an_explicit_move_down_scrolls_only_the_list_to_keep_the_moved_button_in_sight', () => {
      const { list, scroller, calls, labelAt } = openWide();
      // Row 7 is the last fully in sight (y 296 to 324); moving its column down puts it at row 8 (324 to 352).
      expect(labelAt(7)).toBe('C7');
      const down = move('C7', 'down');
      down.focus();
      calls.length = 0;
      fireEvent.click(down);
      expect(labelAt(8)).toBe('C7');
      expect(document.activeElement).toBe(move('C7', 'down'));
      expect(list.scrollTop).toBe(12);
      expect(scroller.scrollTop).toBe(40);
      expect(calls.length).toBeGreaterThan(0);
      expect(calls.every((options) => options?.preventScroll === true)).toBe(true);
    });

    it('an_explicit_move_up_scrolls_the_list_back_to_the_moved_button', () => {
      const { list, scroller, labelAt } = openWide();
      list.scrollTop = 56;
      // Row 2 is the first in sight (y 100 to 128); moving its column up puts it at row 1 (72 to 100).
      expect(labelAt(2)).toBe('C2');
      const up = move('C2', 'up');
      up.focus();
      fireEvent.click(up);
      expect(labelAt(1)).toBe('C2');
      expect(document.activeElement).toBe(move('C2', 'up'));
      expect(list.scrollTop).toBe(28);
      expect(scroller.scrollTop).toBe(40);
    });

    it('a_passive_refresh_keeps_the_list_scroll_even_with_the_focused_control_out_of_sight', () => {
      const { table, list, scroller, calls } = openWide();
      const down = move('C20', 'down');
      down.focus();
      calls.length = 0;
      list.scrollTop = 0;
      table.update(wideDraw());
      // The rows are updated in place: the focused button is the same node, so nothing is focused again.
      expect(move('C20', 'down')).toBe(down);
      expect(document.activeElement).toBe(down);
      expect(list.scrollTop).toBe(0);
      expect(scroller.scrollTop).toBe(40);
      expect(calls).toEqual([]);
    });
  });

  it('a_move_does_not_take_focus_when_it_was_not_in_the_chooser', async () => {
    const root = await draw(DESCRIPTOR, SAMPLE);
    openChooser(root);
    const outside = document.createElement('input');
    document.body.append(outside);
    outside.focus();
    fireEvent.click(move('Name', 'down'));
    expect(headerLabels(root)).toEqual(['Status', 'Name', 'N']);
    expect(document.activeElement).toBe(outside);
  });

  it('a_filtered_column_is_named_so_in_the_chooser', async () => {
    const session = new TableSession<DocumentFragment>(() => undefined);
    session.seed({ version: 1, filters: { status: { values: ['Done'] } } });
    const root = await draw(DESCRIPTOR, SAMPLE, session);
    openChooser(root);
    expect(checkbox('Status · filtered')).toBeTruthy();
  });

  it('opening_the_columns_popover_never_takes_focus_from_outside_the_table', async () => {
    const root = await draw(DESCRIPTOR, SAMPLE);
    const input = document.createElement('input');
    document.body.append(input);
    input.focus();
    openChooser(root);
    expect(chooser()).toBeTruthy();
    expect(document.activeElement).toBe(input);
  });

  it('escape_and_a_press_outside_close_the_chooser', async () => {
    const root = await draw(DESCRIPTOR, SAMPLE);
    columnsButton(root).focus();
    openChooser(root);
    fireEvent.keyDown(checkbox('Name'), { key: 'Escape' });
    expect(within(document.body).queryByRole('dialog')).toBeNull();
    expect(document.activeElement).toBe(columnsButton(root));
    expect(columnsButton(root).getAttribute('aria-expanded')).toBe('false');
    openChooser(root);
    fireEvent.pointerDown(document.body);
    expect(within(document.body).queryByRole('dialog')).toBeNull();
  });
});

describe('resizing columns', () => {
  it('dragging_a_separator_resizes_the_column_to_its_left_never_under_48', async () => {
    const saved = vi.fn();
    const session = new TableSession<DocumentFragment>(saved);
    const root = await draw(DESCRIPTOR, SAMPLE, session);
    const handle = separator(root, 'Status');
    expect(handle.getAttribute('aria-valuemin')).toBe('48');
    expect(handle.getAttribute('aria-valuemax')).toBe('4096');
    expect(template(root)).toBe('minmax(8rem, 1fr) minmax(8rem, 1fr) minmax(8rem, 1fr)');
    fireEvent.pointerDown(handle, { clientX: 300 });
    fireEvent.pointerMove(handle, { clientX: 372 });
    expect(template(root)).toBe('minmax(8rem, 1fr) 200px minmax(8rem, 1fr)');
    expect(saved).not.toHaveBeenCalled();
    fireEvent.pointerUp(handle, { clientX: 372 });
    expect(template(root)).toBe('minmax(8rem, 1fr) 200px minmax(8rem, 1fr)');
    expect(saved).toHaveBeenCalledTimes(1);
    expect(saved).toHaveBeenLastCalledWith({ version: 1, widths: { status: 200 } });
    expect(handle.getAttribute('aria-valuenow')).toBe('200');
    fireEvent.pointerDown(handle, { clientX: 372 });
    fireEvent.pointerMove(handle, { clientX: 0 });
    fireEvent.pointerUp(handle, { clientX: 0 });
    expect(template(root)).toBe('minmax(8rem, 1fr) 48px minmax(8rem, 1fr)');
    expect(saved).toHaveBeenLastCalledWith({ version: 1, widths: { status: 48 } });
  });

  it('a_cancelled_drag_restores_the_stored_widths', async () => {
    const saved = vi.fn();
    const root = await draw(DESCRIPTOR, SAMPLE, new TableSession<DocumentFragment>(saved));
    const handle = separator(root, 'Name');
    fireEvent.pointerDown(handle, { clientX: 100 });
    fireEvent.pointerMove(handle, { clientX: 180 });
    fireEvent(handle, new MouseEvent('pointercancel', { bubbles: true }));
    expect(template(root)).toBe('minmax(8rem, 1fr) minmax(8rem, 1fr) minmax(8rem, 1fr)');
    expect(saved).not.toHaveBeenCalled();
  });

  it('double_click_and_enter_fit_to_the_widest_header_or_loaded_cell_at_most_600', async () => {
    stubCanvas();
    const long = 'x'.repeat(100);
    const root = await draw(DESCRIPTOR, {
      type: 'combine/row@1',
      records: [record(1, 'Done', 'abcd'), record(2, 'Done', long)],
    });
    // Eight px a character: the header gives 4 * 8 + 48 = 80, a cell 100 * 8 + 16 = 816, so the cap.
    fireEvent.doubleClick(separator(root, 'Name'));
    expect(template(root)).toBe('600px minmax(8rem, 1fr) minmax(8rem, 1fr)');
    // N: the header gives 8 + 48 = 56, the cells 8 + 16 = 24.
    fireEvent.keyDown(separator(root, 'N'), { key: 'Enter' });
    expect(template(root)).toBe('600px minmax(8rem, 1fr) 56px');
    // Status: the header gives 6 * 8 + 48 = 96, the cells 4 * 8 + 16 = 48.
    fireEvent.doubleClick(separator(root, 'Status'));
    expect(template(root)).toBe('600px 96px 56px');
  });

  it('fit_after_an_in_place_update_measures_the_current_cells', () => {
    stubCanvas();
    const build = (records: JsonObject[]): TableDraw => {
      const descriptor = parseDescriptor(DESCRIPTOR);
      if (descriptor === null) throw new Error('bad fixture');
      const columns = tableColumns(descriptor, records);
      const rows = records.map((r) => tableRow(descriptor, columns, r));
      return { columns, rows, keys: rowIdentities(records, rows), nowMs: NOW };
    };
    const first = build([record(1, 'Done', 'ab')]);
    const table = drawTable(first.columns, first.rows, { onOpen: () => undefined, nowMs: NOW, keys: first.keys });
    const mount = document.createElement('div');
    mount.append(table.root);
    document.body.append(mount);
    table.update(build([record(1, 'Done', 'x'.repeat(30))]));
    // The header gives 4 * 8 + 48 = 80; the cell gives 30 * 8 + 16 = 256.
    fireEvent.doubleClick(separator(mount, 'Name'));
    expect(template(mount)).toBe('256px minmax(8rem, 1fr) minmax(8rem, 1fr)');
    table.update(build([record(1, 'Done', 'y'.repeat(20))]));
    fireEvent.keyDown(separator(mount, 'Name'), { key: 'Enter' });
    expect(template(mount)).toBe('176px minmax(8rem, 1fr) minmax(8rem, 1fr)');
  });

  it('a_plain_click_on_a_separator_stores_nothing', async () => {
    const saved = vi.fn();
    const root = await draw(DESCRIPTOR, SAMPLE, new TableSession<DocumentFragment>(saved));
    const handle = separator(root, 'Name');
    fireEvent.pointerDown(handle, { clientX: 50 });
    fireEvent.pointerUp(handle, { clientX: 50 });
    expect(saved).not.toHaveBeenCalled();
  });

  it('fit_adds_room_for_a_state_cells_glyph', async () => {
    stubCanvas();
    const root = await draw(
      { record_type: 'combine/check@1' },
      { type: 'combine/check@1', records: [{ name: 'c', state: 'Passing' }] },
    );
    const handle = root.querySelectorAll('.records-resize')[1] as HTMLElement;
    fireEvent.doubleClick(handle);
    expect(template(root)).toMatch(/^minmax\(8rem, 1fr\) \d+px/);
  });

  it('arrow_keys_resize_a_focused_separator_by_8_or_32_with_shift', async () => {
    const saved = vi.fn();
    const root = await draw(DESCRIPTOR, SAMPLE, new TableSession<DocumentFragment>(saved));
    const handle = separator(root, 'Name');
    handle.focus();
    // Unmeasured, a column starts from 128 px.
    fireEvent.keyDown(handle, { key: 'ArrowRight' });
    expect(saved).toHaveBeenLastCalledWith({ version: 1, widths: { name: 136 } });
    fireEvent.keyDown(handle, { key: 'ArrowRight', shiftKey: true });
    expect(saved).toHaveBeenLastCalledWith({ version: 1, widths: { name: 168 } });
    fireEvent.keyDown(handle, { key: 'ArrowLeft' });
    fireEvent.keyDown(handle, { key: 'ArrowLeft', shiftKey: true });
    expect(saved).toHaveBeenLastCalledWith({ version: 1, widths: { name: 128 } });
    expect(saved).toHaveBeenCalledTimes(4);
    expect(document.activeElement).toBe(handle);
    expect(template(root)).toBe('128px minmax(8rem, 1fr) minmax(8rem, 1fr)');
    for (let i = 0; i < 4; i += 1) fireEvent.keyDown(handle, { key: 'ArrowLeft', shiftKey: true });
    expect(handle.getAttribute('aria-valuenow')).toBe('48');
  });

  it('every_column_choice_reaches_the_session', async () => {
    const saved = vi.fn();
    const session = new TableSession<DocumentFragment>(saved);
    const root = await draw(DESCRIPTOR, SAMPLE, session);
    openChooser(root);
    fireEvent.click(checkbox('N'));
    expect(saved).toHaveBeenLastCalledWith({ version: 1, hidden: ['n'] });
    fireEvent.click(move('Name', 'down'));
    expect(saved).toHaveBeenLastCalledWith({
      version: 1,
      order: ['status', 'name', 'n'],
      hidden: ['n'],
    });
    fireEvent.keyDown(separator(root, 'Name'), { key: 'ArrowRight' });
    expect(saved).toHaveBeenLastCalledWith({
      version: 1,
      order: ['status', 'name', 'n'],
      hidden: ['n'],
      widths: { name: 136 },
    });
    expect(saved).toHaveBeenCalledTimes(3);
    expect(session.view.hidden).toEqual(['n']);
  });
});

describe('stored state and the table kinds', () => {
  it('a_stored_state_naming_gone_columns_draws_without_error', async () => {
    const session = new TableSession<DocumentFragment>(() => undefined);
    session.seed({
      version: 1,
      order: ['gone', 'n', 'name'],
      hidden: ['also-gone', 'status'],
      widths: { gone: 300, name: 90 },
    });
    const root = await draw(DESCRIPTOR, SAMPLE, session);
    expect(headerLabels(root)).toEqual(['N', 'Name']);
    expect(template(root)).toBe('minmax(8rem, 1fr) 90px');
    openChooser(root);
    expect(within(chooser()).getAllByRole('checkbox')).toHaveLength(3);
  });

  it('a_stored_state_hiding_every_column_shows_the_first', async () => {
    const session = new TableSession<DocumentFragment>(() => undefined);
    session.seed({ version: 1, hidden: ['name', 'status', 'n'] });
    const root = await draw(DESCRIPTOR, SAMPLE, session);
    expect(headerLabels(root)).toEqual(['Name']);
  });

  it('every_table_kind_offers_columns_and_resize', async () => {
    const kinds: [string, Record<string, unknown>][] = [
      ['combine/row@1', { cells: { name: 'a' } }],
      ['combine/issue@1', { ref: { id: '1' }, title: 't', state: 'Open' }],
      ['combine/pull_request@1', { ref: { id: '1' }, title: 't', state: 'Open' }],
      ['combine/check@1', { name: 'ci', state: 'Passing' }],
    ];
    for (const [type, rec] of kinds) {
      const descriptor =
        type === 'combine/row@1'
          ? { record_type: type, columns: [{ id: 'name', label: 'Name', type: 'text' }] }
          : { record_type: type };
      const root = await draw(descriptor, { type, records: [rec] });
      const headers = root.querySelectorAll('.records-header');
      expect(columnsButton(root)).toBeTruthy();
      expect(root.querySelectorAll('[role="separator"]')).toHaveLength(headers.length);
      expect(headers.length).toBeGreaterThan(0);
      const handle = root.querySelector('.records-resize') as HTMLElement;
      fireEvent.keyDown(handle, { key: 'ArrowRight' });
      expect(handle.getAttribute('aria-valuenow')).toBe('136');
      root.remove();
    }
  });
});

describe('copying and sorting', () => {
  it('copy_takes_the_shown_columns_in_display_order', async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    vi.stubGlobal('navigator', { clipboard: { writeText } });
    const root = await draw(DESCRIPTOR, SAMPLE);
    openChooser(root);
    fireEvent.click(checkbox('Status'));
    fireEvent.click(move('N', 'up'));
    fireEvent.click(move('N', 'up'));
    expect(headerLabels(root)).toEqual(['N', 'Name']);
    const row = root.querySelector('[role="row"][data-position]') as HTMLElement;
    fireEvent.keyDown(row, { key: 'c', metaKey: true });
    expect(writeText).toHaveBeenLastCalledWith('1\titem 1');
  });

  it('clicking_the_separator_does_not_sort', async () => {
    const root = await draw(DESCRIPTOR, SAMPLE);
    const handle = separator(root, 'Name');
    fireEvent.click(handle);
    fireEvent.doubleClick(handle);
    fireEvent.pointerDown(handle);
    expect(handle.closest('.records-header')?.getAttribute('aria-sort')).toBe('none');
  });
});
