import { fireEvent, within } from '@testing-library/dom';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { parseDescriptor, parseResult } from '../../src/model/records';
import { TableSession } from '../../src/model/tableSession';
import { renderRecords } from '../../src/renderers/records/render';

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

function result(...records: Record<string, unknown>[]) {
  return { type: 'combine/row@1', records };
}

const SAMPLE = result(
  record(1, 'Backlog'),
  record(2, 'Done'),
  record(3, 'Backlog'),
  record(4, 'Done', 'Other thing'),
  record(5, ''),
);

afterEach(() => {
  document.body.replaceChildren();
});

const names = (root: Element) =>
  [...root.querySelectorAll('[role="row"][data-position]')].map(
    (row) => row.querySelector('[role="gridcell"]')?.textContent,
  );
const count = (root: Element) => root.querySelector('.records-count')?.textContent;
const filterButton = (root: Element, label: string) =>
  within(root as HTMLElement).getByRole('button', { name: new RegExp(`^Filter ${label}( \\(filtered\\))?$`) });
const popover = () => within(document.body).getByRole('dialog');
const options = () => within(popover()).getAllByRole('option');
const optionText = (option: HTMLElement) => option.textContent;
const open = (root: Element, label: string) => {
  fireEvent.click(filterButton(root, label));
  return popover();
};

describe('column value filters', () => {
  it('each_column_offers_a_value_filter_listing_distinct_values_with_counts', async () => {
    const root = await draw(DESCRIPTOR, SAMPLE);
    for (const label of ['Name', 'Status', 'N']) {
      expect(filterButton(root, label).getAttribute('aria-haspopup')).toBe('dialog');
    }
    open(root, 'Status');
    expect(options().map(optionText)).toEqual(['(empty)1', 'Backlog2', 'Done2']);
    expect(within(popover()).getByRole('listbox', { name: 'Status values' })).toBeTruthy();
  });

  it('checking_values_multi_selects_and_unchecking_all_is_no_filter', async () => {
    const root = await draw(DESCRIPTOR, SAMPLE);
    open(root, 'Status');
    fireEvent.click(options()[1] as HTMLElement);
    expect(names(root)).toEqual(['item 1', 'item 3']);
    fireEvent.click(options()[2] as HTMLElement);
    expect(names(root)).toHaveLength(4);
    expect(options().map((o) => o.getAttribute('aria-selected'))).toEqual(['false', 'true', 'true']);
    fireEvent.click(options()[1] as HTMLElement);
    fireEvent.click(options()[2] as HTMLElement);
    expect(names(root)).toHaveLength(5);
    expect(count(root)).toBe('5 rows');
    expect(root.querySelector('.records-header-filtered')).toBeNull();
  });

  it('the_value_list_caps_at_200_and_shows_empty_values', async () => {
    const many = Array.from({ length: 205 }, (_, i) => record(i, `v${String(i).padStart(3, '0')}`));
    const root = await draw(DESCRIPTOR, result(record(999, ''), ...many));
    open(root, 'Status');
    expect(options()).toHaveLength(200);
    expect(optionText(options()[0] as HTMLElement)).toBe('(empty)1');
    expect(popover().textContent).toContain('Showing 200 of 206 values.');
    root.remove();
    document.body.replaceChildren();
    const small = await draw(DESCRIPTOR, result());
    open(small, 'Status');
    expect(popover().textContent).toContain('No values');
  });

  it('state_columns_list_glyph_and_word', async () => {
    const root = await draw(
      { record_type: 'combine/pull_request@1' },
      {
        type: 'combine/pull_request@1',
        records: [
          { ref: { id: '1' }, title: 'a', state: 'Merged', checks: { state: 'Failing', total: 2, failed: 1 } },
          { ref: { id: '2' }, title: 'b', state: 'Open', checks: { state: 'Failing', total: 2, failed: 1 } },
        ],
      },
    );
    open(root, 'Checks');
    const list = options();
    expect(list).toHaveLength(1);
    expect(list[0]?.querySelector('[data-state="Failing"] svg')).not.toBeNull();
    expect(list[0]?.textContent).toContain('Failing');
    expect(list[0]?.textContent?.endsWith('2')).toBe(true);
  });
});

describe('contains and combining', () => {
  it('text_columns_offer_a_case_insensitive_contains_and_others_do_not', async () => {
    const root = await draw(DESCRIPTOR, SAMPLE);
    open(root, 'Name');
    const box = within(popover()).getByRole('searchbox', { name: 'Name contains' }) as HTMLInputElement;
    fireEvent.input(Object.assign(box, { value: ' ITEM ' }));
    expect(names(root)).toEqual(['item 1', 'item 2', 'item 3', 'item 5']);
    fireEvent.input(Object.assign(box, { value: 'thing' }));
    expect(names(root)).toEqual(['Other thing']);
    expect(root.querySelector('.records-header-filtered')).not.toBeNull();
    fireEvent.click(filterButton(root, 'Name'));
    open(root, 'N');
    expect(within(popover()).queryByRole('searchbox')).toBeNull();
  });

  it('column_filters_and_the_free_text_box_combine_with_and', async () => {
    const root = await draw(DESCRIPTOR, SAMPLE);
    open(root, 'Status');
    fireEvent.click(options()[2] as HTMLElement);
    expect(names(root)).toEqual(['item 2', 'Other thing']);
    const text = root.querySelector('.records-filter') as HTMLInputElement;
    fireEvent.input(Object.assign(text, { value: 'other' }));
    expect(names(root)).toEqual(['Other thing']);
    // The list counts rows passing the box and every other column, not this column's own filter.
    expect(options().map(optionText)).toEqual(['✓Done1']);
  });

  it('a_filtered_header_is_marked_and_the_count_reads_n_of_m_rows', async () => {
    const root = await draw(DESCRIPTOR, SAMPLE);
    const button = filterButton(root, 'Status');
    expect(button.getAttribute('aria-label')).toBe('Filter Status');
    open(root, 'Status');
    fireEvent.click(options()[1] as HTMLElement);
    expect(button.getAttribute('aria-label')).toBe('Filter Status (filtered)');
    expect(button.title).toBe('Filter Status (filtered)');
    expect(button.closest('.records-header')?.classList.contains('records-header-filtered')).toBe(true);
    expect(button.closest('.records-header')?.textContent).toBe('Status');
    expect(count(root)).toBe('2 of 5 rows');
  });

  it('clear_filters_clears_every_column_filter_and_the_free_text_box', async () => {
    const root = await draw(DESCRIPTOR, SAMPLE);
    const clear = root.querySelector('.records-clear') as HTMLButtonElement;
    expect(clear.textContent).toBe('Clear filters');
    expect(clear.hidden).toBe(true);
    open(root, 'Status');
    fireEvent.click(options()[1] as HTMLElement);
    expect(clear.hidden).toBe(false);
    const text = root.querySelector('.records-filter') as HTMLInputElement;
    fireEvent.input(Object.assign(text, { value: 'item' }));
    fireEvent.click(clear);
    expect(text.value).toBe('');
    expect(names(root)).toHaveLength(5);
    expect(root.querySelector('.records-header-filtered')).toBeNull();
    expect(clear.hidden).toBe(true);
    expect(options().map((o) => o.getAttribute('aria-selected'))).toEqual(['false', 'false', 'false']);
  });

  it('every_filter_change_reaches_the_session', async () => {
    const saved = vi.fn();
    const session = new TableSession<DocumentFragment>(saved);
    const root = await draw(DESCRIPTOR, SAMPLE, session);
    open(root, 'Status');
    fireEvent.click(options()[1] as HTMLElement);
    expect(saved).toHaveBeenLastCalledWith({ version: 1, filters: { status: { values: ['Backlog'] } } });
    fireEvent.click(within(popover()).getByRole('button', { name: 'Clear the Status filter' }));
    expect(saved).toHaveBeenLastCalledWith(null);
    open(root, 'Name');
    const box = within(popover()).getByRole('searchbox') as HTMLInputElement;
    fireEvent.input(Object.assign(box, { value: 'x' }));
    expect(saved).toHaveBeenLastCalledWith({ version: 1, filters: { name: { contains: 'x' } } });
    fireEvent.click(within(root).getByRole('button', { name: 'Clear filters' }));
    expect(saved).toHaveBeenLastCalledWith(null);
    expect(saved).toHaveBeenCalledTimes(4);
  });

  it('a_stored_filter_value_no_row_holds_still_filters_and_marks_the_header', async () => {
    const session = new TableSession<DocumentFragment>(() => undefined);
    session.seed({ version: 1, filters: { status: { values: ['Gone'] } } });
    const root = await draw(DESCRIPTOR, SAMPLE, session);
    expect(names(root)).toEqual([]);
    expect(count(root)).toBe('0 of 5 rows');
    expect(filterButton(root, 'Status').getAttribute('aria-label')).toBe('Filter Status (filtered)');
    open(root, 'Status');
    expect(options().map(optionText)).toEqual(['(empty)1', 'Backlog2', 'Done2', '✓Gone0']);
  });

  it('every_table_kind_offers_filters', async () => {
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
      const buttons = root.querySelectorAll('.records-header-filter');
      const headers = root.querySelectorAll('.records-header');
      expect(buttons.length).toBeGreaterThan(0);
      expect(buttons).toHaveLength(headers.length);
      root.remove();
    }
  });
});

describe('focus and keys', () => {
  function terminal(): HTMLInputElement {
    const input = document.createElement('input');
    document.body.append(input);
    input.focus();
    return input;
  }

  it('opening_a_popover_never_takes_focus_from_outside_the_table', async () => {
    const root = await draw(DESCRIPTOR, SAMPLE);
    const input = terminal();
    fireEvent.click(filterButton(root, 'Name'));
    expect(popover()).toBeTruthy();
    expect(document.activeElement).toBe(input);
  });

  it('keyboard_opens_moves_into_and_escape_returns_to_the_button', async () => {
    const root = await draw(DESCRIPTOR, SAMPLE);
    const button = filterButton(root, 'Name');
    button.focus();
    fireEvent.click(button);
    const box = within(popover()).getByRole('searchbox');
    expect(document.activeElement).toBe(box);
    fireEvent.keyDown(box, { key: 'Escape' });
    expect(within(document.body).queryByRole('dialog')).toBeNull();
    expect(document.activeElement).toBe(button);
    expect(button.getAttribute('aria-expanded')).toBe('false');
    // A column without Contains opens on its first option.
    const n = filterButton(root, 'N');
    n.focus();
    fireEvent.click(n);
    expect(document.activeElement).toBe(options()[0]);
  });

  it('the_value_list_works_from_the_keyboard', async () => {
    const root = await draw(DESCRIPTOR, SAMPLE);
    const button = filterButton(root, 'N');
    button.focus();
    fireEvent.click(button);
    const list = options();
    expect(document.activeElement).toBe(list[0]);
    expect(list.map((o) => o.tabIndex)).toEqual([0, -1, -1, -1, -1]);
    fireEvent.keyDown(list[0] as HTMLElement, { key: 'ArrowDown' });
    expect(document.activeElement).toBe(list[1]);
    fireEvent.keyDown(list[1] as HTMLElement, { key: 'End' });
    expect(document.activeElement).toBe(list[4]);
    fireEvent.keyDown(list[4] as HTMLElement, { key: 'Home' });
    fireEvent.keyDown(list[0] as HTMLElement, { key: 'ArrowUp' });
    expect(document.activeElement).toBe(list[0]);
    fireEvent.keyDown(list[0] as HTMLElement, { key: 'ArrowDown' });
    fireEvent.keyDown(document.activeElement as HTMLElement, { key: ' ' });
    expect(names(root)).toEqual(['item 2']);
    // The focus stays on the option it was on, by value, through the redraw.
    expect(optionText(document.activeElement as HTMLElement)).toBe('✓21');
    fireEvent.keyDown(document.activeElement as HTMLElement, { key: 'Enter' });
    expect(names(root)).toHaveLength(5);
  });

  it('clicking_the_label_sorts_and_the_filter_button_and_separator_do_not', async () => {
    const root = await draw(DESCRIPTOR, SAMPLE);
    const header = filterButton(root, 'Name').closest('.records-header') as HTMLElement;
    fireEvent.click(header.querySelector('.records-header-label') as Element);
    expect(header.getAttribute('aria-sort')).toBe('ascending');
    fireEvent.click(filterButton(root, 'Name'));
    fireEvent.doubleClick(filterButton(root, 'Name'));
    expect(header.getAttribute('aria-sort')).toBe('ascending');
    fireEvent.keyDown(filterButton(root, 'Name'), { key: 'Enter' });
    expect(header.getAttribute('aria-sort')).toBe('ascending');
    const separator = header.querySelector('.records-resize') as HTMLElement;
    fireEvent.click(separator);
    fireEvent.doubleClick(separator);
    fireEvent.pointerDown(separator);
    fireEvent.keyDown(separator, { key: 'Enter' });
    expect(header.getAttribute('aria-sort')).toBe('ascending');
    fireEvent.keyDown(header, { key: 'Enter' });
    expect(header.getAttribute('aria-sort')).toBe('descending');
  });

  it('a pointer press outside closes the popover and leaves the focus alone', async () => {
    const root = await draw(DESCRIPTOR, SAMPLE);
    const input = terminal();
    fireEvent.click(filterButton(root, 'Name'));
    fireEvent.pointerDown(document.body);
    expect(within(document.body).queryByRole('dialog')).toBeNull();
    expect(document.activeElement).toBe(input);
  });
});
