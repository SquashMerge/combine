import { describe, expect, it } from 'vitest';
import type { Cell, Column, JsonObject, StateView, TableRow } from '../../src/model/records';
import {
  COLUMN_FIT_MAX,
  COLUMN_MAX_WIDTH,
  COLUMN_MIN_WIDTH,
  COLUMN_NAME_MAX,
  TABLE_VIEW_MAX_CHARS,
  VALUE_LIST_MAX,
  anyFiltered,
  cleanColumnName,
  columnName,
  columnOrder,
  customName,
  emptyTableView,
  fitWidth,
  isFiltered,
  matchingRows,
  offersContains,
  parseTableView,
  rowIdentities,
  serializeTableView,
  shownColumns,
  shownText,
  valueList,
  withContains,
  withHidden,
  withMoved,
  withName,
  withValueToggled,
  withWidth,
  withoutFilter,
  withoutFilters,
  withoutName,
} from '../../src/model/tableView';
import type { TableRowsInput, TableViewState } from '../../src/model/tableView';

const NOW = Date.UTC(2026, 0, 1, 12, 0, 0);

function cell(text: string, kind: Cell['kind'] = 'text', extra: Partial<Cell> = {}): Cell {
  return { text, kind, time: null, state: null, detail: '', ...extra };
}

function stateCell(word: string): Cell {
  const state: StateView = { shape: 'ring', word, tone: 'neutral' };
  return cell(word, 'state', { state });
}

function row(cells: Cell[], url: string | null = null): TableRow {
  return { cells, url };
}

const columns: Column[] = [
  { id: 'title', label: 'Title', kind: 'text' },
  { id: 'status', label: 'Status', kind: 'state' },
  { id: 'n', label: 'Count', kind: 'number' },
];

function input(rows: TableRow[], view: TableViewState, query = '', cols: Column[] = columns): TableRowsInput {
  return {
    columns: cols,
    rows,
    texts: rows.map((r) => r.cells.map((c) => shownText(c, NOW))),
    view,
    query,
  };
}

const sample: TableRow[] = [
  row([cell('Alpha'), stateCell('Open'), cell('3', 'number')]),
  row([cell('Beta'), stateCell('Closed'), cell('10', 'number')]),
  row([cell('Gamma'), stateCell('Open'), cell('2', 'number')]),
  row([cell(''), stateCell('Open'), cell('', 'number')]),
];

describe('value list', () => {
  it('value_list_counts_each_distinct_value_faceted', () => {
    const base = emptyTableView();
    const status = columns[1] as Column;
    const all = valueList(input(sample, base), status);
    expect(all.entries.map((e) => [e.value, e.count])).toEqual([
      ['Closed', 1],
      ['Open', 3],
    ]);
    const faceted = valueList(input(sample, withContains(base, 'title', 'alpha')), status);
    expect(faceted.entries.map((e) => [e.value, e.count])).toEqual([['Open', 1]]);
    // Its own value filter is not applied.
    const own = withValueToggled(base, 'status', 'Closed');
    expect(valueList(input(sample, own), status).entries.map((e) => [e.value, e.count, e.selected])).toEqual([
      ['Closed', 1, true],
      ['Open', 3, false],
    ]);
    // Another column's value filter and the free-text box both narrow the counts.
    const other = withValueToggled(base, 'title', 'Beta');
    expect(valueList(input(sample, other), status).entries.map((e) => [e.value, e.count])).toEqual([
      ['Closed', 1],
    ]);
    expect(valueList(input(sample, base, 'gam'), status).entries.map((e) => [e.value, e.count])).toEqual([
      ['Open', 1],
    ]);
  });

  it('value_list_caps_at_200_lists_empty_as_empty_and_keeps_absent_selected_values', () => {
    const many = Array.from({ length: 250 }, (_, i) => row([cell(`v${i}`), stateCell('Open'), cell('1', 'number')]));
    const title = columns[0] as Column;
    const capped = valueList(input(many, emptyTableView()), title);
    expect(capped.entries).toHaveLength(VALUE_LIST_MAX);
    expect(capped.total).toBe(250);

    const view = withValueToggled(withValueToggled(emptyTableView(), 'title', 'zzz'), 'title', 'b10');
    const list = valueList(input(sample, view), title);
    expect(list.entries[0]).toMatchObject({ value: '', count: 1, selected: false });
    expect(list.entries.slice(-2).map((e) => [e.value, e.count, e.selected])).toEqual([
      ['b10', 0, true],
      ['zzz', 0, true],
    ]);
    expect(list.total).toBe(6);
  });

  it('state_values_use_the_state_word_and_carry_the_glyph', () => {
    const list = valueList(input(sample, emptyTableView()), columns[1] as Column);
    expect(list.entries.map((e) => e.value)).toEqual(['Closed', 'Open']);
    expect(list.entries[0]?.state).toMatchObject({ word: 'Closed', shape: 'ring' });
    const withDetail = [row([cell('a'), { ...stateCell('Failing'), detail: '2/5' }, cell('1', 'number')])];
    expect(valueList(input(withDetail, emptyTableView()), columns[1] as Column).entries[0]?.value).toBe('Failing');
  });

  it('time_values_are_the_relative_text_as_drawn', () => {
    const cols: Column[] = [{ id: 'when', label: 'When', kind: 'time' }];
    const rows = [
      row([cell('2026-01-01T11:00:00Z', 'time', { time: NOW - 3_600_000 })]),
      row([cell('2026-01-01T10:00:00Z', 'time', { time: NOW - 7_200_000 })]),
    ];
    const list = valueList(input(rows, emptyTableView(), '', cols), cols[0] as Column);
    expect(list.entries.map((e) => e.value)).toEqual(['2 h ago', '1 h ago']);
    const checked = withValueToggled(emptyTableView(), 'when', '1 h ago');
    expect(matchingRows(input(rows, checked, '', cols))).toEqual([0]);
  });
});

describe('matching', () => {
  it('contains_is_case_insensitive_and_only_on_text_url_user_and_tags', () => {
    expect(offersContains('text')).toBe(true);
    expect(offersContains('url')).toBe(true);
    expect(offersContains('user')).toBe(true);
    expect(offersContains('tags')).toBe(true);
    expect(offersContains('number')).toBe(false);
    expect(offersContains('time')).toBe(false);
    expect(offersContains('state')).toBe(false);
    const view = withContains(emptyTableView(), 'title', '  ALPH ');
    expect(matchingRows(input(sample, view))).toEqual([0]);
    const onNumber = withContains(emptyTableView(), 'n', '3');
    expect(matchingRows(input(sample, onNumber))).toEqual([0, 1, 2, 3]);
    expect(isFiltered(onNumber, columns[2] as Column)).toBe(false);
    expect(isFiltered(view, columns[0] as Column)).toBe(true);
  });

  it('filters_and_the_free_text_box_combine_with_and', () => {
    let view = withValueToggled(emptyTableView(), 'status', 'Open');
    expect(matchingRows(input(sample, view))).toEqual([0, 2, 3]);
    view = withContains(view, 'title', 'a');
    expect(matchingRows(input(sample, view))).toEqual([0, 2]);
    expect(matchingRows(input(sample, view, 'gam'))).toEqual([2]);
    view = withValueToggled(view, 'status', 'Closed');
    expect(matchingRows(input(sample, view))).toEqual([0, 1, 2]);
    expect(anyFiltered(view, columns)).toBe(true);
    expect(anyFiltered(withoutFilters(view), columns)).toBe(false);
    expect(isFiltered(withoutFilter(view, 'status'), columns[1] as Column)).toBe(false);
  });

  it('a_stored_value_absent_from_rows_still_filters', () => {
    const view = withValueToggled(emptyTableView(), 'status', 'Merged');
    expect(matchingRows(input(sample, view))).toEqual([]);
    expect(isFiltered(view, columns[1] as Column)).toBe(true);
  });

  it('the free-text box matches the shown columns only', () => {
    const view = withHidden(emptyTableView(), columns, 'title', true);
    expect(matchingRows(input(sample, view, 'alpha'))).toEqual([]);
    expect(matchingRows(input(sample, view, 'closed'))).toEqual([1]);
  });
});

describe('columns', () => {
  it('shown_columns_never_empty_and_follow_the_stored_order', () => {
    const view = parseTableView({ version: 1, order: ['n', 'gone', 'title'], hidden: ['n'] });
    expect(columnOrder(columns, view).map((c) => c.id)).toEqual(['n', 'title', 'status']);
    expect(shownColumns(columns, view).map((c) => c.id)).toEqual(['title', 'status']);
    const all = parseTableView({ version: 1, order: ['status'], hidden: ['title', 'status', 'n'] });
    expect(shownColumns(columns, all).map((c) => c.id)).toEqual(['status']);
  });

  it('the_last_shown_column_cannot_be_hidden', () => {
    let view = withHidden(emptyTableView(), columns, 'title', true);
    view = withHidden(view, columns, 'status', true);
    expect(shownColumns(columns, view).map((c) => c.id)).toEqual(['n']);
    expect(withHidden(view, columns, 'n', true)).toBe(view);
    const shown = withHidden(view, columns, 'title', false);
    expect(shownColumns(columns, shown).map((c) => c.id)).toEqual(['title', 'n']);
    expect(withHidden(view, columns, 'missing', true)).toBe(view);
  });

  it('moving_a_column_up_and_down', () => {
    const view = withMoved(emptyTableView(), columns, 'title', 1);
    expect(columnOrder(columns, view).map((c) => c.id)).toEqual(['status', 'title', 'n']);
    const back = withMoved(view, columns, 'title', -1);
    expect(columnOrder(columns, back).map((c) => c.id)).toEqual(['title', 'status', 'n']);
    expect(withMoved(back, columns, 'title', -1)).toBe(back);
    expect(withMoved(back, columns, 'n', 1)).toBe(back);
  });

  it('widths_clamp_to_48_and_4096_and_fit_to_600', () => {
    expect(withWidth(emptyTableView(), 'n', 10).widths.n).toBe(COLUMN_MIN_WIDTH);
    expect(withWidth(emptyTableView(), 'n', 99_999).widths.n).toBe(COLUMN_MAX_WIDTH);
    expect(withWidth(emptyTableView(), 'n', 100.6).widths.n).toBe(101);
    const view = emptyTableView();
    expect(withWidth(view, 'n', Number.NaN)).toBe(view);
    expect(fitWidth(5)).toBe(48);
    expect(fitWidth(99.2)).toBe(100);
    expect(fitWidth(5000)).toBe(COLUMN_FIT_MAX);
  });
});

describe('stored entry', () => {
  it('parse_reads_a_stored_entry_and_drops_junk_without_throwing', () => {
    const view = parseTableView({
      version: 1,
      order: ['b', 'a', 'b', 4],
      hidden: ['a'],
      widths: { a: 10, b: 'wide', c: 200.4, d: Number.POSITIVE_INFINITY },
      filters: { a: { values: ['x', 'x', 2], contains: 'q' }, b: { values: [] }, c: 'junk', d: { contains: '  ' } },
    });
    expect(view.order).toEqual(['b', 'a']);
    expect(view.hidden).toEqual(['a']);
    expect({ ...view.widths }).toEqual({ a: 48, c: 200 });
    expect({ ...view.filters }).toEqual({ a: { values: ['x'], contains: 'q' } });
    for (const junk of [null, undefined, 'x', 7, [], { version: 1, order: 'a', widths: [], filters: 4 }]) {
      expect(() => parseTableView(junk)).not.toThrow();
      expect(parseTableView(junk)).toMatchObject({ order: [], hidden: [] });
    }
    const proto = parseTableView(JSON.parse('{"version":1,"widths":{"__proto__":100}}'));
    expect(proto.widths.__proto__).toBe(100);
    expect(Object.getPrototypeOf(proto.widths)).toBeNull();
  });

  it('parse_ignores_another_version', () => {
    const view = parseTableView({ version: 2, order: ['a'], hidden: ['b'], widths: { a: 100 } });
    expect(view).toEqual(emptyTableView());
  });

  it('serialize_keeps_only_current_columns_and_leaves_out_defaults', () => {
    const view = parseTableView({
      version: 1,
      order: ['status', 'gone', 'title', 'n'],
      hidden: ['n', 'gone'],
      widths: { title: 120, gone: 90 },
      filters: {
        title: { values: ['Alpha'], contains: 'al' },
        gone: { values: ['x'] },
        n: { contains: '3' },
        status: { values: [] },
      },
    });
    expect(serializeTableView(view, columns)).toEqual({
      version: 1,
      order: ['status', 'title', 'n'],
      hidden: ['n'],
      widths: { title: 120 },
      filters: { title: { values: ['Alpha'], contains: 'al' } },
    });
    const inOrder = withWidth(emptyTableView(), 'n', 100);
    expect(serializeTableView(inOrder, columns)).toEqual({ version: 1, widths: { n: 100 } });
  });

  it('a_proto_column_keeps_its_width_and_filter_through_a_round_trip', () => {
    const cols: Column[] = [
      { id: 'a', label: 'A', kind: 'text' },
      { id: '__proto__', label: 'P', kind: 'text' },
    ];
    const view = withValueToggled(withWidth(emptyTableView(), '__proto__', 120), '__proto__', 'x');
    const entry = serializeTableView(view, cols);
    const back = parseTableView(JSON.parse(JSON.stringify(entry)));
    expect(back.widths.__proto__).toBe(120);
    expect(back.filters.__proto__?.values).toEqual(['x']);
  });

  it('serialize_returns_null_for_the_default_view', () => {
    expect(serializeTableView(emptyTableView(), columns)).toBeNull();
    expect(serializeTableView(parseTableView({ version: 1, order: ['title', 'status', 'n'] }), columns)).toBeNull();
    expect(serializeTableView(parseTableView({ version: 1, hidden: ['gone'] }), columns)).toBeNull();
  });

  it('serialize_drops_filters_over_16384_characters', () => {
    const huge = 'x'.repeat(TABLE_VIEW_MAX_CHARS);
    const big = withValueToggled(withWidth(emptyTableView(), 'n', 100), 'title', huge);
    expect(serializeTableView(big, columns)).toEqual({ version: 1, widths: { n: 100 } });
    const onlyFilters = withValueToggled(emptyTableView(), 'title', huge);
    expect(serializeTableView(onlyFilters, columns)).toBeNull();
  });
});

describe('column names', () => {
  const title = columns[0] as Column;
  const status = columns[1] as Column;

  it('rename_sets_the_name_the_view_shows_and_reset_restores_the_label', () => {
    const view = withName(emptyTableView(), status, 'Stage');
    expect(columnName(view, status)).toBe('Stage');
    expect(customName(view, status)).toBe('Stage');
    expect(columnName(view, title)).toBe('Title');
    expect(customName(view, title)).toBeNull();
    const reset = withoutName(view, status);
    expect(columnName(reset, status)).toBe('Status');
    expect(customName(reset, status)).toBeNull();
    expect({ ...reset.names }).toEqual({});
    // The rest of the view is untouched.
    const wide = withName(withWidth(emptyTableView(), 'n', 100), status, 'Stage');
    expect(wide.widths.n).toBe(100);
  });

  it('a_name_is_trimmed_and_an_empty_or_blank_name_restores_the_label', () => {
    const view = withName(emptyTableView(), status, '  Stage \t ');
    expect(view.names.status).toBe('Stage');
    for (const blank of ['', '   ', '\t\n']) {
      const cleared = withName(view, status, blank);
      expect(columnName(cleared, status)).toBe('Status');
      expect(Object.hasOwn(cleared.names, 'status')).toBe(false);
    }
  });

  it('a_name_is_at_most_64_characters_and_never_cut_inside_a_surrogate_pair', () => {
    expect(COLUMN_NAME_MAX).toBe(64);
    expect(cleanColumnName('x'.repeat(100))).toBe('x'.repeat(64));
    expect(cleanColumnName('x'.repeat(64))).toBe('x'.repeat(64));
    // The emoji's first half would be the 64th unit: it is dropped whole.
    expect(cleanColumnName(`${'x'.repeat(63)}😀`)).toBe('x'.repeat(63));
    expect(cleanColumnName(`${'x'.repeat(62)}😀`)).toBe(`${'x'.repeat(62)}😀`);
    // A cut that leaves a space at the end is trimmed again.
    expect(cleanColumnName(`${'x'.repeat(63)} yz`)).toBe('x'.repeat(63));
    expect(withName(emptyTableView(), status, 'y'.repeat(70)).names.status).toBe('y'.repeat(64));
  });

  it('a_name_is_plain_text_with_control_and_direction_characters_as_spaces', () => {
    expect(cleanColumnName('a\u0000b\u202ec\u2066d\n')).toBe('a b c d');
    expect(cleanColumnName('<b>x</b>')).toBe('<b>x</b>');
  });

  it('the_label_itself_or_an_unchanged_name_changes_nothing', () => {
    const base = emptyTableView();
    expect(withName(base, status, 'Status')).toBe(base);
    expect(withName(base, status, '  Status ')).toBe(base);
    expect(withName(base, status, '')).toBe(base);
    expect(withoutName(base, status)).toBe(base);
    const named = withName(base, status, 'Stage');
    expect(withName(named, status, ' Stage ')).toBe(named);
    // Renaming back to the label removes the name.
    expect(Object.hasOwn(withName(named, status, 'Status').names, 'status')).toBe(false);
  });

  it('a_label_over_64_characters_given_as_the_name_is_matched_before_the_cut_and_never_stored', () => {
    const label = `Long ${'y'.repeat(70)}`;
    const long: Column = { id: 'long', label, kind: 'text' };
    const base = emptyTableView();
    expect(withName(base, long, label)).toBe(base);
    expect(withName(base, long, `  ${label} `)).toBe(base);
    expect(columnName(base, long)).toBe(label);
    // An edited name is cut to 64 as any other.
    expect(withName(base, long, `${label}!`).names.long).toBe(label.slice(0, COLUMN_NAME_MAX));
  });

  it('parse_reads_names_and_drops_junk', () => {
    const view = parseTableView({
      version: 1,
      names: { title: '  Heading  ', status: 4, n: '   ', gone: 'Gone', long: 'z'.repeat(90), ctl: 'a\u0000b' },
    });
    expect({ ...view.names }).toEqual({ title: 'Heading', gone: 'Gone', long: 'z'.repeat(64), ctl: 'a b' });
    for (const junk of ['names', 7, [], null]) {
      expect({ ...parseTableView({ version: 1, names: junk }).names }).toEqual({});
    }
    const proto = parseTableView(JSON.parse('{"version":1,"names":{"__proto__":"P"}}'));
    expect(proto.names.__proto__).toBe('P');
    expect(Object.getPrototypeOf(proto.names)).toBeNull();
  });

  it('an_entry_stored_without_names_still_loads_whole', () => {
    const stored = {
      version: 1,
      order: ['status', 'title', 'n'],
      hidden: ['n'],
      widths: { title: 120 },
      filters: { title: { values: ['Alpha'] } },
    };
    const view = parseTableView(stored);
    expect({ ...view.names }).toEqual({});
    expect(view.order).toEqual(['status', 'title', 'n']);
    expect(view.hidden).toEqual(['n']);
    expect(view.widths.title).toBe(120);
    expect(view.filters.title?.values).toEqual(['Alpha']);
    expect(columnName(view, title)).toBe('Title');
    expect(serializeTableView(view, columns)).toEqual(stored);
  });

  it('serialize_keeps_names_of_current_columns_only_and_never_the_label', () => {
    const view = parseTableView({
      version: 1,
      widths: { gone: 90 },
      names: { status: 'Stage', gone: 'Gone', title: 'Title' },
    });
    expect(serializeTableView(view, columns)).toEqual({ version: 1, names: { status: 'Stage' } });
    expect(serializeTableView(parseTableView({ version: 1, names: { gone: 'Gone', title: 'Title' } }), columns)).toBeNull();
  });

  it('names_round_trip_through_the_stored_entry', () => {
    let view = withName(emptyTableView(), status, 'Stage');
    view = withName(view, columns[2] as Column, '# of items');
    view = withWidth(withHidden(view, columns, 'title', true), 'n', 80);
    const entry = serializeTableView(view, columns);
    expect(entry).toEqual({
      version: 1,
      hidden: ['title'],
      widths: { n: 80 },
      names: { status: 'Stage', n: '# of items' },
    });
    const back = parseTableView(JSON.parse(JSON.stringify(entry)));
    expect(columns.map((column) => columnName(back, column))).toEqual(['Title', 'Stage', '# of items']);
    expect(serializeTableView(back, columns)).toEqual(entry);
    const cols: Column[] = [{ id: '__proto__', label: 'P', kind: 'text' }];
    const proto = parseTableView(JSON.parse(JSON.stringify(serializeTableView(withName(emptyTableView(), cols[0] as Column, 'Q'), cols))));
    expect(columnName(proto, cols[0] as Column)).toBe('Q');
  });

  it('names_stay_when_filters_are_dropped_over_16384_characters', () => {
    const huge = 'x'.repeat(TABLE_VIEW_MAX_CHARS);
    const big = withValueToggled(withName(emptyTableView(), status, 'Stage'), 'title', huge);
    expect(serializeTableView(big, columns)).toEqual({ version: 1, names: { status: 'Stage' } });
  });
});

describe('row identities', () => {
  it('row_identities_use_key_then_url_then_first_cell_and_number_duplicates', () => {
    const records: JsonObject[] = [{ key: 'a' }, { key: 'a' }, { key: '' }, {}, {}, { key: 'a' }];
    const rows = [
      row([cell('one')], null),
      row([cell('two')], null),
      row([cell('three')], 'https://x/1'),
      row([cell('four')], null),
      row([cell('four')], null),
      row([cell('six')], null),
    ];
    expect(rowIdentities(records, rows)).toEqual([
      '["k","a",1]',
      '["k","a",2]',
      '["u","https://x/1",1]',
      '["t","four",1]',
      '["t","four",2]',
      '["k","a",3]',
    ]);
  });

  it('row_identities_keep_a_literal_duplicate_suffix_apart_from_a_numbered_duplicate', () => {
    const rows = [row([cell('x')]), row([cell('x')]), row([cell('x#2')]), row([cell('x')], 'x')];
    const records: JsonObject[] = [{}, {}, {}, {}];
    const ids = rowIdentities(records, rows);
    expect(new Set(ids).size).toBe(4);
    expect(ids[1]).not.toBe(ids[2]);
  });
});
