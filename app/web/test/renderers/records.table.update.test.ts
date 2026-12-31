import { fireEvent, within } from '@testing-library/dom';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { parseDescriptor, tableColumns, tableRow } from '../../src/model/records';
import type { JsonObject } from '../../src/model/records';
import type { TableDraw } from '../../src/model/tableSession';
import { rowIdentities } from '../../src/model/tableView';
import { drawTable } from '../../src/renderers/records/table';
import type { LiveTable } from '../../src/renderers/records/table';

const NOW = Date.parse('2026-12-01T12:00:00Z');

const COLUMNS = [
  { id: 'name', label: 'Name', type: 'text' },
  { id: 'status', label: 'Status', type: 'text' },
];

function build(records: JsonObject[], columns: unknown[] = COLUMNS): TableDraw {
  const descriptor = parseDescriptor({ record_type: 'combine/row@1', columns });
  if (descriptor === null) throw new Error('bad fixture');
  const cols = tableColumns(descriptor, records);
  const rows = records.map((record) => tableRow(descriptor, cols, record));
  return { columns: cols, rows, keys: rowIdentities(records, rows), nowMs: NOW };
}

function rec(i: number, status: string): JsonObject {
  return { key: `k${i}`, cells: { name: `item ${i}`, status, extra: 'x' } };
}

function mount(draw: TableDraw): LiveTable {
  const table = drawTable(draw.columns, draw.rows, { onOpen: () => undefined, nowMs: NOW, keys: draw.keys });
  document.body.append(table.root);
  return table;
}

afterEach(() => {
  document.body.replaceChildren();
});

/**
 * Lets go of a press on `pressed` over `under`. With the two apart, the click goes to what holds both, as
 * UI Events says and WebKit does with a real mouse, and there is none when what was pressed has gone.
 */
function release(pressed: Element, under: Element): void {
  fireEvent.mouseUp(under);
  let target: Element | null = under;
  while (target !== null && !(pressed.isConnected && target.contains(pressed))) target = target.parentElement;
  if (target !== null) fireEvent.click(target);
}

const names = (root: Element) =>
  [...root.querySelectorAll('[role="row"][data-position]')].map(
    (row) => row.querySelector('[role="gridcell"]')?.textContent,
  );
const filterButton = (root: HTMLElement, label: string) =>
  within(root).getByRole('button', { name: new RegExp(`^Filter ${label}`) });
const many = (n: number, status = 'Open') => Array.from({ length: n }, (_, i) => rec(i, status));
const sized = (root: Element, height: number) =>
  Object.defineProperty(root.querySelector('.records-scroller'), 'clientHeight', {
    configurable: true,
    value: height,
  });

describe('updating a live table in place', () => {
  it('update_keeps_the_table_and_its_toolbar_nodes', () => {
    const table = mount(build([rec(1, 'Open')]));
    const nodes = ['.records-toolbar', '.records-filter', '.records-count', '.records-grid', '.records-body'].map(
      (selector) => table.root.querySelector(selector),
    );
    expect(table.attached).toBe(true);
    table.update(build([rec(1, 'Open'), rec(2, 'Done')]));
    const after = ['.records-toolbar', '.records-filter', '.records-count', '.records-grid', '.records-body'].map(
      (selector) => table.root.querySelector(selector),
    );
    after.forEach((node, i) => expect(node).toBe(nodes[i]));
    expect(table.root.querySelector('.records-count')?.textContent).toBe('2 rows');
  });

  it('the_body_is_never_empty_during_an_update_of_a_non_empty_result', () => {
    const table = mount(build(many(5)));
    const body = table.root.querySelector('.records-body') as HTMLElement;
    const observer = new MutationObserver(() => undefined);
    observer.observe(body, { childList: true });
    table.update(build(many(6, 'Done')));
    // Replays each change in order: the body holds rows after every one of them.
    let rows = 5;
    for (const record of observer.takeRecords()) {
      rows += record.addedNodes.length - record.removedNodes.length;
      expect(rows).toBeGreaterThan(0);
    }
    observer.disconnect();
    expect(rows).toBe(6);
    expect(body.children.length).toBe(6);
  });

  it('an_update_that_changes_nothing_touches_no_row_and_a_changed_cell_alone_is_drawn_again', () => {
    const table = mount(build(many(5)));
    const body = table.root.querySelector('.records-body') as HTMLElement;
    const before = [...body.children];
    const observer = new MutationObserver(() => undefined);
    observer.observe(body, { childList: true, subtree: true, characterData: true, attributes: true });
    table.update(build(many(5)));
    // The body's own height is set again on every update; no row or cell changes.
    expect(observer.takeRecords().filter((r) => !(r.target === body && r.type === 'attributes'))).toEqual([]);
    expect([...body.children]).toEqual(before);

    table.update(build([rec(0, 'Open'), rec(1, 'Done'), rec(2, 'Open'), rec(3, 'Open'), rec(4, 'Open')]));
    const touched = observer.takeRecords().filter((r) => !(r.target === body && r.type === 'attributes'));
    observer.disconnect();
    const after = [...body.children];
    expect(after).toEqual(before);
    expect(new Set(touched.map((r) => r.target))).toEqual(new Set([before[1]?.children[1]]));
    expect(after[1]?.textContent).toBe('item 1Done');
  });

  it('a_press_on_a_row_that_an_update_moves_opens_nothing_and_a_click_opens_the_record_behind_the_row', () => {
    const opened: string[] = [];
    const linked = (i: number, url: string): JsonObject => ({ ...rec(i, 'Open'), url: `https://example.com/${url}` });
    const draw = build([linked(0, 'old-0'), linked(1, 'old-1')]);
    const table = drawTable(draw.columns, draw.rows, { onOpen: (url) => opened.push(url), nowMs: NOW, keys: draw.keys });
    document.body.append(table.root);
    const pressed = table.root.querySelector('[data-position="0"]') as HTMLElement;
    fireEvent.mouseDown(pressed);
    table.update(build([linked(1, 'new-1'), linked(0, 'new-0')]));
    const under = table.root.querySelector('[data-position="0"]') as HTMLElement;
    expect(under).not.toBe(pressed);
    release(pressed, under);
    expect(opened).toEqual([]);
    // Pressed again, and changed where it stands before the release: the record it shows then.
    fireEvent.mouseDown(under);
    table.update(build([linked(1, 'newer-1'), linked(0, 'new-0')]));
    release(under, table.root.querySelector('[data-position="0"]') as HTMLElement);
    expect(opened).toEqual(['https://example.com/newer-1']);
  });

  it('a_row_moved_by_an_update_keeps_its_node_in_its_new_place', () => {
    const table = mount(build(many(3)));
    const body = table.root.querySelector('.records-body') as HTMLElement;
    const [first, second, third] = [...body.children] as HTMLElement[];
    table.update(build([rec(9, 'Open'), rec(2, 'Open'), rec(0, 'Open'), rec(1, 'Open')]));
    const rows = [...body.children] as HTMLElement[];
    expect(names(table.root)).toEqual(['item 9', 'item 2', 'item 0', 'item 1']);
    expect(rows.slice(1)).toEqual([third, first, second]);
    expect(rows.map((row) => [row.dataset.position, row.getAttribute('aria-rowindex'), row.style.top])).toEqual([
      ['0', '2', '0px'],
      ['1', '3', '28px'],
      ['2', '4', '56px'],
      ['3', '5', '84px'],
    ]);
  });

  it('an_update_during_a_press_keeps_the_focus_and_the_selected_text_of_a_row_that_is_not_the_active_one', () => {
    const table = mount(build(many(4)));
    const row = table.root.querySelector('[data-position="2"]') as HTMLElement;
    const name = row.children[0] as HTMLElement;
    // A drag over a text: the press gives its row the focus, and no click has made it the active one.
    row.focus();
    getSelection()?.selectAllChildren(name);
    table.update(build(many(4, 'Done')));
    expect(document.activeElement).toBe(row);
    expect(getSelection()?.toString()).toBe('item 2');
    expect(row.textContent).toBe('item 2Done');
  });

  it('the_keys_act_on_the_row_that_a_press_without_a_click_gave_the_focus', () => {
    const onOpen = vi.fn();
    const linked = (status: string) => build(many(4, status).map((row, i) => ({ ...row, url: `https://example.com/${i}` })));
    const first = linked('Open');
    const table = drawTable(first.columns, first.rows, { onOpen, nowMs: NOW, keys: first.keys });
    document.body.append(table.root);
    const at = (position: number) => table.root.querySelector(`[data-position="${position}"]`) as HTMLElement;
    const row = at(2);
    row.focus();
    getSelection()?.selectAllChildren(row.children[0] as HTMLElement);
    table.update(linked('Done'));
    expect([document.activeElement === row, getSelection()?.toString()]).toEqual([true, 'item 2']);
    fireEvent.keyDown(row, { key: 'Enter' });
    expect(onOpen.mock.calls).toEqual([['https://example.com/2']]);
    fireEvent.keyDown(row, { key: 'ArrowDown' });
    expect(document.activeElement).toBe(at(3));
  });

  it('the_row_count_is_written_when_it_changes_and_announced_only_after_the_users_own_filter', () => {
    const table = mount(build(many(5)));
    const count = table.root.querySelector('.records-count') as HTMLElement;
    const observer = new MutationObserver(() => undefined);
    observer.observe(count, { childList: true, characterData: true, subtree: true, attributes: true });
    table.update(build(many(5, 'Done')));
    expect(observer.takeRecords()).toEqual([]);
    observer.disconnect();
    table.update(build(many(6)));
    expect([count.textContent, count.getAttribute('aria-live')]).toEqual(['6 rows', 'off']);
    fireEvent.input(table.root.querySelector('.records-filter') as HTMLElement, { target: { value: 'item 1' } });
    expect([count.textContent, count.getAttribute('aria-live')]).toEqual(['1 of 6 rows', null]);
    table.update(build(many(12)));
    expect([count.textContent, count.getAttribute('aria-live')]).toEqual(['3 of 12 rows', 'off']);
  });

  it('a_focused_row_kept_by_an_update_keeps_the_focus', () => {
    const table = mount(build(many(3)));
    const row = table.root.querySelector('[data-position="1"]') as HTMLElement;
    fireEvent.click(row);
    expect(document.activeElement).toBe(row);
    let blurred = false;
    row.addEventListener('blur', () => {
      blurred = true;
    });
    table.update(build(many(4)));
    expect(document.activeElement).toBe(row);
    expect(blurred).toBe(false);
  });

  describe('the focused row and the scroll through a refresh', () => {
    /** Counts the focus and blur events `node` gets, and every focus() call with its options. */
    function watchFocus(node: HTMLElement) {
      const events: string[] = [];
      node.addEventListener('focus', () => events.push('focus'));
      node.addEventListener('blur', () => events.push('blur'));
      const calls: Array<FocusOptions | undefined> = [];
      const original = HTMLElement.prototype.focus;
      const spy = vi.spyOn(HTMLElement.prototype, 'focus').mockImplementation(function (this: HTMLElement, options) {
        calls.push(options);
        original.call(this, options);
      });
      return { events, calls, stop: () => spy.mockRestore() };
    }
    const positionsInOrder = (root: Element) =>
      [...root.querySelectorAll<HTMLElement>('.records-body > [data-position]')].map((row) => Number(row.dataset.position));
    const scrolledTable = (records: JsonObject[], top: number) => {
      const table = mount(build(records));
      sized(table.root, 280);
      const scroller = table.root.querySelector('.records-scroller') as HTMLElement;
      scroller.scrollTop = top;
      fireEvent.scroll(scroller);
      return { table, scroller };
    };

    it('a_reorder_that_moves_the_focused_row_never_moves_its_node_fires_no_focus_event_and_keeps_the_scroll', () => {
      const { table, scroller } = scrolledTable(many(100), 1200);
      const row = table.root.querySelector('[data-position="45"]') as HTMLElement;
      fireEvent.click(row);
      expect(document.activeElement).toBe(row);
      const watch = watchFocus(row);
      const others = many(100).filter((_, i) => i !== 45);
      // Within the rows in view: three new rows above it move it down to 48.
      table.update(build([rec(500, 'Open'), rec(501, 'Open'), rec(502, 'Open'), ...many(100)]));
      expect(row.dataset.position).toBe('48');
      // Out of view: it moves to the top, which is drawn only because it holds the focus.
      table.update(build([rec(45, 'Open'), ...others]));
      expect(row.dataset.position).toBe('0');
      // Back into the middle, among the rows in view.
      table.update(build(many(100)));
      watch.stop();
      expect(document.activeElement).toBe(row);
      expect(row.isConnected).toBe(true);
      expect(watch.events).toEqual([]);
      expect(watch.calls.every((options) => options?.preventScroll === true)).toBe(true);
      expect(scroller.scrollTop).toBe(1200);
      const order = positionsInOrder(table.root);
      expect(order).toEqual([...order].sort((a, b) => a - b));
      expect((table.root.querySelector('[tabindex="0"][data-position]') as HTMLElement).textContent).toContain('item 45');
    });

    it('an_offscreen_focused_row_whose_text_changes_keeps_the_focus_without_scrolling', () => {
      const { table, scroller } = scrolledTable(many(100), 0);
      const row = table.root.querySelector('[data-position="5"]') as HTMLElement;
      fireEvent.click(row);
      scroller.scrollTop = 1200;
      fireEvent.scroll(scroller);
      expect(document.activeElement).toBe(row);
      const watch = watchFocus(row);
      table.update(build(many(100).map((record, i) => (i === 5 ? rec(5, 'Done') : record))));
      watch.stop();
      const now = table.root.querySelector('[data-position="5"]') as HTMLElement;
      expect(now).toBe(row);
      expect(now.textContent).toBe('item 5Done');
      expect(document.activeElement).toBe(now);
      expect(watch.events).toEqual([]);
      expect(watch.calls.every((options) => options?.preventScroll === true)).toBe(true);
      expect(scroller.scrollTop).toBe(1200);
    });

    it('an_unchanged_refresh_calls_no_focus_at_all', () => {
      const { table, scroller } = scrolledTable(many(100), 1200);
      const row = table.root.querySelector('[data-position="45"]') as HTMLElement;
      fireEvent.click(row);
      const watch = watchFocus(row);
      table.update(build(many(100)));
      watch.stop();
      expect(watch.calls).toEqual([]);
      expect(watch.events).toEqual([]);
      expect(scroller.scrollTop).toBe(1200);
    });
  });

  it('update_keeps_sort_filters_and_free_text', () => {
    const table = mount(build([rec(2, 'Done'), rec(1, 'Open'), rec(3, 'Open')]));
    const header = table.root.querySelector('.records-header') as HTMLElement;
    fireEvent.click(header);
    fireEvent.click(header);
    const text = table.root.querySelector('.records-filter') as HTMLInputElement;
    fireEvent.input(Object.assign(text, { value: 'item' }));
    fireEvent.click(filterButton(table.root, 'Status'));
    const open = within(document.body).getAllByRole('option')[1] as HTMLElement;
    fireEvent.click(open);
    table.update(build([rec(4, 'Open'), rec(5, 'Open'), rec(6, 'Done')]));
    expect(header.getAttribute('aria-sort')).toBe('descending');
    expect(text.value).toBe('item');
    expect(names(table.root)).toEqual(['item 5', 'item 4']);
    expect(table.root.querySelector('.records-count')?.textContent).toBe('2 of 3 rows');
  });

  it('update_keeps_widths_order_and_hidden_columns', () => {
    const more = [...COLUMNS, { id: 'extra', label: 'Extra', type: 'text' }];
    const table = mount(build(many(100), more));
    sized(table.root, 280);
    const scroller = table.root.querySelector('.records-scroller') as HTMLElement;
    const labels = () =>
      [...table.root.querySelectorAll('.records-header')].map((h) => h.firstElementChild?.textContent);
    const template = () => table.root.style.getPropertyValue('--records-template');
    fireEvent.keyDown(table.root.querySelector('.records-resize') as HTMLElement, { key: 'ArrowRight' });
    fireEvent.click(within(table.root).getByRole('button', { name: 'Columns' }));
    const chooser = within(document.body).getByRole('dialog', { name: 'Columns' });
    fireEvent.click(within(chooser).getByRole('button', { name: 'Move Extra up' }));
    fireEvent.click(within(chooser).getByRole('checkbox', { name: 'Status' }));
    expect(labels()).toEqual(['Name', 'Extra']);
    expect(template()).toBe('136px minmax(8rem, 1fr)');
    scroller.scrollTop = 700;
    fireEvent.scroll(scroller);
    fireEvent.keyDown(table.root.querySelector('.records-resize') as HTMLElement, { key: 'ArrowRight' });
    expect(scroller.scrollTop).toBe(700);
    const nodes = [...table.root.querySelectorAll('.records-header')];
    const grid = template();
    table.update(build(many(120, 'Done'), more));
    expect(labels()).toEqual(['Name', 'Extra']);
    expect(template()).toBe(grid);
    [...table.root.querySelectorAll('.records-header')].forEach((node, i) => expect(node).toBe(nodes[i]));
    expect(scroller.scrollTop).toBe(700);
  });

  it('update_keeps_the_scroll_position_and_the_selected_row_by_identity', () => {
    const table = mount(build(many(100)));
    sized(table.root, 280);
    const scroller = table.root.querySelector('.records-scroller') as HTMLElement;
    scroller.scrollTop = 1400;
    fireEvent.scroll(scroller);
    const row = table.root.querySelector('[data-position="55"]') as HTMLElement;
    fireEvent.click(row);
    expect((table.root.querySelector('[tabindex="0"][data-position]') as HTMLElement).textContent).toContain(
      'item 55',
    );
    table.update(build([rec(500, 'Open'), rec(501, 'Open'), ...many(100)]));
    expect(scroller.scrollTop).toBe(1400);
    const active = table.root.querySelector('[tabindex="0"][data-position]') as HTMLElement;
    expect(active.textContent).toContain('item 55');
    expect(active.dataset.position).toBe('57');
    table.update(build(many(10)));
    expect((table.root.querySelector('[tabindex="0"][data-position]') as HTMLElement).dataset.position).toBe('9');
  });

  it('update_keeps_an_open_popover_and_refreshes_its_counts', () => {
    const table = mount(build([rec(1, 'Open'), rec(2, 'Done')]));
    fireEvent.click(filterButton(table.root, 'Status'));
    const list = within(document.body).getByRole('listbox');
    list.scrollTop = 7;
    const texts = () => within(list).getAllByRole('option').map((o) => o.textContent);
    expect(texts()).toEqual(['Done1', 'Open1']);
    table.update(build([rec(1, 'Open'), rec(2, 'Done'), rec(3, 'Done'), rec(4, 'New')]));
    expect(within(document.body).getByRole('listbox')).toBe(list);
    expect(list.scrollTop).toBe(7);
    expect(texts()).toEqual(['Done2', 'New1', 'Open1']);
  });

  it('update_keeps_focus_on_the_focused_control_and_never_takes_it_from_outside', () => {
    const table = mount(build([rec(1, 'Open')]));
    const outside = document.createElement('input');
    document.body.append(outside);
    outside.focus();
    table.update(build([rec(1, 'Open'), rec(2, 'Open')]));
    expect(document.activeElement).toBe(outside);
    const button = filterButton(table.root, 'Name');
    button.focus();
    table.update(build([rec(1, 'Open')]));
    expect(document.activeElement).toBe(button);
    const row = table.root.querySelector('[data-position="0"]') as HTMLElement;
    row.focus();
    table.update(build([rec(0, 'Open'), rec(1, 'Open')]));
    expect(document.activeElement).toBe(table.root.querySelector('[data-position="1"]'));
  });

  it('a_popover_opened_after_an_update_with_rebuilt_columns_lists_the_updated_values', () => {
    const table = mount(build([rec(1, 'Open'), rec(2, 'Done')]));
    table.update(build([rec(1, 'Open'), rec(2, 'Done'), rec(3, 'Done'), rec(4, 'New')]));
    fireEvent.click(filterButton(table.root, 'Status'));
    const texts = within(document.body).getAllByRole('option').map((o) => o.textContent);
    expect(texts).toEqual(['Done2', 'New1', 'Open1']);
  });

  it('update_with_new_columns_keeps_state_by_column_id', () => {
    const table = mount(build([rec(2, 'Done'), rec(1, 'Open')]));
    const status = table.root.querySelectorAll('.records-header')[1] as HTMLElement;
    fireEvent.click(status);
    fireEvent.click(filterButton(table.root, 'Status'));
    fireEvent.click(within(document.body).getAllByRole('option')[0] as HTMLElement);
    const before = table.root.querySelector('.records-header');
    const more = [...COLUMNS, { id: 'extra', label: 'Extra', type: 'text' }];
    table.update(build([rec(3, 'Done'), rec(4, 'Open'), rec(5, 'Done')], more));
    expect(table.root.querySelector('.records-header')).not.toBe(before);
    const headers = [...table.root.querySelectorAll('.records-header')];
    expect(headers.map((h) => h.firstElementChild?.textContent)).toEqual(['Name', 'Status', 'Extra']);
    expect(headers[1]?.getAttribute('aria-sort')).toBe('ascending');
    expect(headers[1]?.classList.contains('records-header-filtered')).toBe(true);
    expect(names(table.root)).toEqual(['item 3', 'item 5']);
    // The popover follows its column, and closes with it, handing the focus to the free-text box.
    expect(within(document.body).queryByRole('dialog')).not.toBeNull();
    const option = within(document.body).getAllByRole('option')[0] as HTMLElement;
    option.focus();
    table.update(build([rec(3, 'Done')], [COLUMNS[0]]));
    expect(within(document.body).queryByRole('dialog')).toBeNull();
    expect(document.activeElement).toBe(table.root.querySelector('.records-filter'));
  });
});

describe('review fixes for live table updates', () => {
  const statusText = [
    { id: 'name', label: 'Name', type: 'text' },
    { id: 'status', label: 'Status', type: 'text' },
  ];
  const scoreNumber = [
    { id: 'name', label: 'Name', type: 'text' },
    { id: 'status', label: 'Score', type: 'number' },
  ];
  const scored = (n: number): JsonObject => ({ key: `k${n}`, cells: { name: `item ${n}`, status: n } });
  const dialog = () => within(document.body).getByRole('dialog');

  it('an_open_filter_follows_a_schema_refresh_of_its_column_under_the_same_id', () => {
    const table = mount(build([rec(1, 'Open'), rec(2, 'Done')], statusText));
    const opener = filterButton(table.root, 'Status');
    opener.focus();
    fireEvent.click(opener);
    expect(document.activeElement).toBe(within(dialog()).getByRole('searchbox', { name: 'Status contains' }));

    table.update(build([scored(1), scored(2)], scoreNumber));
    expect(filterButton(table.root, 'Score')).toBeTruthy();
    expect(dialog().getAttribute('aria-label')).toBe('Filter Score');
    expect(within(dialog()).queryByRole('searchbox')).toBeNull();
    expect(within(dialog()).getByRole('listbox').getAttribute('aria-label')).toBe('Score values');
    expect(within(dialog()).getByRole('button', { name: 'Clear the Score filter' })).toBeTruthy();
    expect(within(dialog()).getAllByRole('option').map((o) => o.textContent)).toEqual(['11', '21']);
    // The Contains box the focus was in is gone, so the focus falls back inside the dialog.
    expect(dialog().contains(document.activeElement)).toBe(true);
    fireEvent.keyDown(document.activeElement as HTMLElement, { key: 'Escape' });
    expect(within(document.body).queryByRole('dialog')).toBeNull();

    // And back: a numeric column refreshed to text gains a Contains box under its new name.
    fireEvent.click(filterButton(table.root, 'Score'));
    table.update(build([rec(1, 'Open')], statusText));
    expect(dialog().getAttribute('aria-label')).toBe('Filter Status');
    const box = within(dialog()).getByRole('searchbox', { name: 'Status contains' }) as HTMLInputElement;
    fireEvent.input(Object.assign(box, { value: 'zzz' }));
    expect(names(table.root)).toEqual([]);
  });

  it('a_refresh_to_zero_matches_moves_the_focus_from_the_removed_row_to_the_free_text_box', () => {
    const table = mount(build([rec(1, 'Open'), rec(2, 'Done')]));
    const row = table.root.querySelector('[data-position="1"]') as HTMLElement;
    fireEvent.click(row);
    expect(document.activeElement).toBe(table.root.querySelector('[data-position="1"]'));
    table.update(build([]));
    expect(document.activeElement).toBe(table.root.querySelector('.records-filter'));
  });

  it('a_refresh_to_zero_matches_never_takes_the_focus_from_outside', () => {
    const table = mount(build([rec(1, 'Open')]));
    const outside = document.createElement('input');
    document.body.append(outside);
    outside.focus();
    table.update(build([]));
    expect(document.activeElement).toBe(outside);
  });

  it('a_focused_header_whose_column_goes_hands_the_focus_to_the_free_text_box', () => {
    const table = mount(build([rec(1, 'Open')]));
    const status = table.root.querySelectorAll('.records-header')[1] as HTMLElement;
    status.focus();
    table.update(build([rec(1, 'Open')], [COLUMNS[0]]));
    expect(document.activeElement).toBe(table.root.querySelector('.records-filter'));
  });

  it('a_keyboard_opened_filter_with_no_contains_and_no_values_takes_the_focus_and_escape_closes_it', () => {
    const table = mount(build([], scoreNumber));
    const opener = filterButton(table.root, 'Score');
    opener.focus();
    fireEvent.click(opener);
    expect(dialog().contains(document.activeElement)).toBe(true);
    fireEvent.keyDown(document.activeElement as HTMLElement, { key: 'Escape' });
    expect(within(document.body).queryByRole('dialog')).toBeNull();
    expect(document.activeElement).toBe(filterButton(table.root, 'Score'));
  });

  it('when_every_option_goes_while_the_focus_is_in_the_list_the_focus_stays_in_the_dialog', () => {
    const table = mount(build([scored(1), scored(2)], scoreNumber));
    const opener = filterButton(table.root, 'Score');
    opener.focus();
    fireEvent.click(opener);
    expect(document.activeElement?.getAttribute('role')).toBe('option');
    table.update(build([], scoreNumber));
    expect(within(dialog()).queryAllByRole('option')).toHaveLength(0);
    expect(dialog().contains(document.activeElement)).toBe(true);
    fireEvent.keyDown(document.activeElement as HTMLElement, { key: 'Escape' });
    expect(within(document.body).queryByRole('dialog')).toBeNull();
  });

  it('a_refresh_that_removes_the_focused_column_choice_keeps_the_focus_in_the_columns_dialog', () => {
    const table = mount(build([rec(1, 'Open')]));
    const opener = within(table.root).getByRole('button', { name: 'Columns' });
    opener.focus();
    fireEvent.click(opener);
    const chooser = within(document.body).getByRole('dialog', { name: 'Columns' });
    (within(chooser).getByRole('checkbox', { name: 'Status' }) as HTMLElement).focus();
    table.update(build([rec(1, 'Open')], [COLUMNS[0]]));
    expect(within(document.body).getByRole('dialog', { name: 'Columns' })).toBe(chooser);
    expect(chooser.contains(document.activeElement)).toBe(true);
    fireEvent.keyDown(document.activeElement as HTMLElement, { key: 'Escape' });
    expect(within(document.body).queryByRole('dialog')).toBeNull();
    expect(document.activeElement).toBe(opener);
  });

  it('a_refresh_that_removes_the_focused_column_choice_moves_to_the_nearest_enabled_control', () => {
    const more = [...COLUMNS, { id: 'extra', label: 'Extra', type: 'text' }];
    const table = mount(build([rec(1, 'Open')], more));
    const opener = within(table.root).getByRole('button', { name: 'Columns' });
    opener.focus();
    fireEvent.click(opener);
    const chooser = within(document.body).getByRole('dialog', { name: 'Columns' });
    (within(chooser).getByRole('checkbox', { name: 'Status' }) as HTMLElement).focus();
    table.update(build([rec(1, 'Open')], [COLUMNS[0] as object, more[2] as object]));
    expect(document.activeElement).toBe(within(chooser).getByRole('checkbox', { name: 'Extra' }));
  });

  it('a_literal_duplicate_suffix_is_not_confused_with_a_numbered_duplicate', () => {
    const records: JsonObject[] = [
      { cells: { name: 'x', status: 'first' } },
      { cells: { name: 'x', status: 'second' } },
      { cells: { name: 'x#2', status: 'literal' } },
    ];
    const table = mount(build(records));
    fireEvent.click(table.root.querySelector('[data-position="2"]') as HTMLElement);
    expect(document.activeElement?.textContent).toContain('literal');
    table.update(build(records.map((record) => ({ ...record }))));
    const active = table.root.querySelector('[tabindex="0"][data-position]') as HTMLElement;
    expect(active.textContent).toContain('literal');
    expect(document.activeElement).toBe(active);
  });
});
