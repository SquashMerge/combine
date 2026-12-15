import { emptyDict } from './dict';
import type { Dict } from './dict';
import { agoText, displayCell } from './records';
import type { Cell, Column, ColumnKind, JsonObject, StateView, TableRow } from './records';

export const TABLE_VIEW_KEY = 'table';
export const TABLE_VIEW_VERSION = 1;
export const COLUMN_MIN_WIDTH = 48;
/** The bound for a drag, a key press and a stored width. */
export const COLUMN_MAX_WIDTH = 4096;
/** The widest a column grows when fitted to its content. */
export const COLUMN_FIT_MAX = 600;
/** The start width of a column that is not measured. */
export const COLUMN_DEFAULT_WIDTH = 128;
export const RESIZE_STEP = 8;
export const RESIZE_STEP_LARGE = 32;
export const VALUE_LIST_MAX = 200;
/** A stored entry longer than this is stored without its filters, then not at all. */
export const TABLE_VIEW_MAX_CHARS = 16_384;
export const EMPTY_VALUE = '(empty)';
/** The longest custom column name, in UTF-16 code units, as an input's `maxLength` counts them. */
export const COLUMN_NAME_MAX = 64;

export interface ColumnFilter {
  /** The checked values; empty means no value filter. */
  values: readonly string[];
  /** A case-insensitive substring; blank means none. */
  contains: string;
}

/** One panel's column order, hidden columns, widths, custom column names and column filters. */
export interface TableViewState {
  order: readonly string[];
  hidden: readonly string[];
  widths: Dict<number>;
  /** Custom names by column id, each already cleaned (`cleanColumnName`) and never empty. */
  names: Dict<string>;
  filters: Dict<ColumnFilter>;
}

export interface ValueEntry {
  /** The value as filtered on; empty for a cell with no text (shown as `EMPTY_VALUE`). */
  value: string;
  count: number;
  state: StateView | null;
  selected: boolean;
}

export interface ValueList {
  /** At most `VALUE_LIST_MAX` entries. */
  entries: ValueEntry[];
  /** How many distinct values exist before the cap. */
  total: number;
}

export interface TableRowsInput {
  columns: readonly Column[];
  rows: readonly TableRow[];
  /** The shown text of every cell, by row then column. */
  texts: readonly (readonly string[])[];
  view: TableViewState;
  /** The free-text box. */
  query: string;
}

export function emptyTableView(): TableViewState {
  return {
    order: [],
    hidden: [],
    widths: emptyDict<number>(),
    names: emptyDict<string>(),
    filters: emptyDict<ColumnFilter>(),
  };
}

function isObject(value: unknown): value is JsonObject {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function strings(value: unknown): string[] {
  if (!Array.isArray(value)) return [];
  const out: string[] = [];
  for (const item of value) {
    if (typeof item === 'string' && !out.includes(item)) out.push(item);
  }
  return out;
}

function clampWidth(px: number, max: number): number {
  return Math.min(max, Math.max(COLUMN_MIN_WIDTH, px));
}

/**
 * A custom column name made plain text: control and direction characters become spaces, then it is
 * trimmed and cut to `COLUMN_NAME_MAX`, never inside a surrogate pair. Empty means no custom name.
 */
export function cleanColumnName(raw: string): string {
  const name = displayCell(raw).trim();
  if (name.length <= COLUMN_NAME_MAX) return name;
  let cut = name.slice(0, COLUMN_NAME_MAX);
  const last = cut.charCodeAt(cut.length - 1);
  if (last >= 0xd800 && last <= 0xdbff) cut = cut.slice(0, -1);
  return cut.trimEnd();
}

/** A column's label as drawn when it has no custom name. */
export function columnLabel(column: Column): string {
  return displayCell(column.label);
}

/** The column's custom name, or null when it has none or the name is its label. */
export function customName(view: TableViewState, column: Column): string | null {
  if (!Object.hasOwn(view.names, column.id)) return null;
  const name = view.names[column.id] as string;
  return name === columnLabel(column) ? null : name;
}

/** What the column is called in this view: its custom name, else its label. Always plain text. */
export function columnName(view: TableViewState, column: Column): string {
  return customName(view, column) ?? columnLabel(column);
}

/** Reads a stored entry. Junk, and another version, read as the default view; it never throws. */
export function parseTableView(stored: unknown): TableViewState {
  const view = emptyTableView();
  if (!isObject(stored) || stored.version !== TABLE_VIEW_VERSION) return view;
  const widths = emptyDict<number>();
  if (isObject(stored.widths)) {
    for (const [id, px] of Object.entries(stored.widths)) {
      if (typeof px === 'number' && Number.isFinite(px)) widths[id] = Math.round(clampWidth(px, COLUMN_MAX_WIDTH));
    }
  }
  // An entry stored before names existed has none; a name that isn't a string, or is blank, is dropped.
  const names = emptyDict<string>();
  if (isObject(stored.names)) {
    for (const [id, raw] of Object.entries(stored.names)) {
      if (typeof raw !== 'string') continue;
      const name = cleanColumnName(raw);
      if (name !== '') names[id] = name;
    }
  }
  const filters = emptyDict<ColumnFilter>();
  if (isObject(stored.filters)) {
    for (const [id, raw] of Object.entries(stored.filters)) {
      if (!isObject(raw)) continue;
      const values = strings(raw.values);
      const contains = typeof raw.contains === 'string' ? raw.contains : '';
      if (values.length > 0 || contains.trim() !== '') filters[id] = { values, contains };
    }
  }
  return { order: strings(stored.order), hidden: strings(stored.hidden), widths, names, filters };
}

/** Every column: stored ids that exist first, in stored order, then the rest in default order. */
export function columnOrder(columns: readonly Column[], view: TableViewState): Column[] {
  const byId = new Map(columns.map((column) => [column.id, column]));
  const out: Column[] = [];
  for (const id of view.order) {
    const column = byId.get(id);
    if (column !== undefined && !out.includes(column)) out.push(column);
  }
  for (const column of columns) {
    if (!out.includes(column)) out.push(column);
  }
  return out;
}

/** The columns drawn, in order. It is never empty unless there are no columns. */
export function shownColumns(columns: readonly Column[], view: TableViewState): Column[] {
  const ordered = columnOrder(columns, view);
  const shown = ordered.filter((column) => !view.hidden.includes(column.id));
  return shown.length > 0 ? shown : ordered.slice(0, 1);
}

/** Hides or shows a column. Hiding the last shown column is refused: the same object comes back. */
export function withHidden(
  view: TableViewState,
  columns: readonly Column[],
  id: string,
  hidden: boolean,
): TableViewState {
  if (!columns.some((column) => column.id === id)) return view;
  const isHidden = view.hidden.includes(id);
  if (hidden === isHidden) return view;
  if (!hidden) return { ...view, hidden: view.hidden.filter((other) => other !== id) };
  const shown = shownColumns(columns, view);
  if (shown.length === 1 && shown[0]?.id === id) return view;
  return { ...view, hidden: [...view.hidden, id] };
}

/** Moves a column one place up (-1) or down (1) among all columns. */
export function withMoved(
  view: TableViewState,
  columns: readonly Column[],
  id: string,
  direction: -1 | 1,
): TableViewState {
  const ids = columnOrder(columns, view).map((column) => column.id);
  const from = ids.indexOf(id);
  const to = from + direction;
  if (from < 0 || to < 0 || to >= ids.length) return view;
  [ids[from], ids[to]] = [ids[to] as string, ids[from] as string];
  return { ...view, order: ids };
}

/** Sets a column's width, clamped to the bounds and rounded. */
export function withWidth(view: TableViewState, id: string, px: number): TableViewState {
  if (!Number.isFinite(px)) return view;
  const widths = emptyDict<number>();
  for (const [key, value] of Object.entries(view.widths)) widths[key] = value;
  widths[id] = Math.round(clampWidth(px, COLUMN_MAX_WIDTH));
  return { ...view, widths };
}

/**
 * Gives the column a custom name, cleaned (`cleanColumnName`). A name that is empty once cleaned, or
 * that is the column's label, restores the label; the label is matched before the name is cut to
 * `COLUMN_NAME_MAX`, so a longer label is never stored cut short. An unchanged name gives back the
 * same object.
 */
export function withName(view: TableViewState, column: Column, raw: string): TableViewState {
  const label = columnLabel(column);
  const name = cleanColumnName(raw);
  const keep = name !== '' && displayCell(raw).trim() !== label.trim() && name !== label;
  const current = Object.hasOwn(view.names, column.id) ? view.names[column.id] : undefined;
  if (keep ? current === name : current === undefined) return view;
  const names = emptyDict<string>();
  for (const [key, value] of Object.entries(view.names)) {
    if (key !== column.id) names[key] = value;
  }
  if (keep) names[column.id] = name;
  return { ...view, names };
}

/** Restores the column's label. */
export function withoutName(view: TableViewState, column: Column): TableViewState {
  return withName(view, column, '');
}

/** The width a column fits to, from the widest content in px. */
export function fitWidth(px: number): number {
  if (Number.isNaN(px)) return COLUMN_MIN_WIDTH;
  return Math.ceil(clampWidth(px, COLUMN_FIT_MAX));
}

function withFilter(view: TableViewState, id: string, filter: ColumnFilter): TableViewState {
  const filters = emptyDict<ColumnFilter>();
  for (const [key, value] of Object.entries(view.filters)) {
    if (key !== id) filters[key] = value;
  }
  if (filter.values.length > 0 || filter.contains.trim() !== '') filters[id] = filter;
  return { ...view, filters };
}

function filterOf(view: TableViewState, id: string): ColumnFilter {
  return Object.hasOwn(view.filters, id) ? (view.filters[id] as ColumnFilter) : { values: [], contains: '' };
}

/** Checks the value, or unchecks it when it is checked. */
export function withValueToggled(view: TableViewState, id: string, value: string): TableViewState {
  const filter = filterOf(view, id);
  const values = filter.values.includes(value)
    ? filter.values.filter((other) => other !== value)
    : [...filter.values, value];
  return withFilter(view, id, { ...filter, values });
}

export function withContains(view: TableViewState, id: string, contains: string): TableViewState {
  return withFilter(view, id, { ...filterOf(view, id), contains });
}

export function withoutFilter(view: TableViewState, id: string): TableViewState {
  return withFilter(view, id, { values: [], contains: '' });
}

export function withoutFilters(view: TableViewState): TableViewState {
  return { ...view, filters: emptyDict<ColumnFilter>() };
}

/** Contains is offered on these kinds only. */
export function offersContains(kind: ColumnKind): boolean {
  return kind === 'text' || kind === 'url' || kind === 'user' || kind === 'tags';
}

function containsOf(view: TableViewState, column: Column): string {
  return offersContains(column.kind) ? filterOf(view, column.id).contains.trim().toLowerCase() : '';
}

export function isFiltered(view: TableViewState, column: Column): boolean {
  return filterOf(view, column.id).values.length > 0 || containsOf(view, column) !== '';
}

export function anyFiltered(view: TableViewState, columns: readonly Column[]): boolean {
  return columns.some((column) => isFiltered(view, column));
}

/** A time cell says how long ago at draw; every other cell says what it holds. */
export function shownText(cell: Cell, nowMs: number): string {
  return cell.kind === 'time' && cell.time !== null ? agoText(cell.time, nowMs) : cell.text;
}

export function compareCells(a: Cell, b: Cell): number {
  if (a.kind === 'time' || a.kind === 'number') {
    const left = a.kind === 'time' ? a.time : Number.parseFloat(a.text);
    const right = b.kind === 'time' ? b.time : Number.parseFloat(b.text);
    const leftOk = left !== null && !Number.isNaN(left);
    const rightOk = right !== null && !Number.isNaN(right);
    if (leftOk && rightOk) return left - right;
    if (leftOk !== rightOk) return leftOk ? -1 : 1;
  }
  return a.text.localeCompare(b.text, undefined, { numeric: true, sensitivity: 'base' });
}

/**
 * The order of two cells in a sorted column. A time cell without a time sorts after every timed
 * cell in either direction, and two of them compare equal so the sort keeps their load order.
 */
export function compareSorted(a: Cell, b: Cell, descending: boolean): number {
  if (a.kind === 'time') {
    const aMissing = a.time === null;
    const bMissing = b.time === null;
    if (aMissing && bMissing) return 0;
    if (aMissing !== bMissing) return aMissing ? 1 : -1;
  }
  return (descending ? -1 : 1) * compareCells(a, b);
}

/** The value a cell is filtered on: a state's word, else the shown text; empty when blank. */
export function filterValue(cell: Cell, shown: string): string {
  const value = cell.state !== null ? cell.state.word : shown;
  return value.trim() === '' ? '' : value;
}

/**
 * How each row is found again after a refresh: its key, else its url, else its first cell, with
 * duplicates numbered. The source, the value and the ordinal are separate fields of a JSON array, so
 * no value can read as another value's duplicate.
 */
export function rowIdentities(records: readonly JsonObject[], rows: readonly TableRow[]): string[] {
  const seen = new Map<string, number>();
  return rows.map((row, index) => {
    const key = records[index]?.key;
    const [source, value] =
      typeof key === 'string' && key !== ''
        ? ['k', key]
        : row.url !== null
          ? ['u', row.url]
          : ['t', row.cells[0]?.text ?? ''];
    const base = JSON.stringify([source, value]);
    const n = (seen.get(base) ?? 0) + 1;
    seen.set(base, n);
    return JSON.stringify([source, value, n]);
  });
}

function passes(input: TableRowsInput, row: number, skip: Column | null, skipValues: boolean): boolean {
  const { columns, rows, texts, view, query } = input;
  const cells = rows[row]?.cells ?? [];
  for (let c = 0; c < columns.length; c += 1) {
    const column = columns[c] as Column;
    const cell = cells[c];
    if (cell === undefined) continue;
    const shown = texts[row]?.[c] ?? '';
    const filter = filterOf(view, column.id);
    if (!(skipValues && column === skip) && filter.values.length > 0) {
      if (!filter.values.includes(filterValue(cell, shown))) return false;
    }
    const contains = containsOf(view, column);
    if (contains !== '' && !shown.toLowerCase().includes(contains)) return false;
  }
  const needle = query.trim().toLowerCase();
  if (needle === '') return true;
  const shownIds = new Set(shownColumns(columns, view).map((column) => column.id));
  const haystack = columns
    .flatMap((column, c) => (shownIds.has(column.id) ? [texts[row]?.[c] ?? ''] : []))
    .join('\n')
    .toLowerCase();
  return haystack.includes(needle);
}

/** The rows that pass every column filter and the free-text box, in row order. */
export function matchingRows(input: TableRowsInput): number[] {
  return input.rows.flatMap((_, row) => (passes(input, row, null, false) ? [row] : []));
}

/**
 * The distinct values of `column` with how many rows hold each, counted over the rows that pass
 * every filter but this column's own value filter. Checked values no such row holds come last, with a count of 0.
 */
export function valueList(input: TableRowsInput, column: Column): ValueList {
  const index = input.columns.indexOf(column);
  const present = new Map<string, { count: number; cell: Cell }>();
  if (index >= 0) {
    input.rows.forEach((row, r) => {
      if (!passes(input, r, column, true)) return;
      const cell = row.cells[index];
      if (cell === undefined) return;
      const value = filterValue(cell, input.texts[r]?.[index] ?? '');
      const held = present.get(value);
      if (held === undefined) present.set(value, { count: 1, cell });
      else held.count += 1;
    });
  }
  const checked = filterOf(input.view, column.id).values;
  const rank = (value: string): number => (value === '' ? 0 : 1);
  const found = [...present.entries()].sort(
    ([a, left], [b, right]) => rank(a) - rank(b) || compareCells(left.cell, right.cell),
  );
  const entries: ValueEntry[] = found.map(([value, { count, cell }]) => ({
    value,
    count,
    state: cell.state,
    selected: checked.includes(value),
  }));
  const absent = checked
    .filter((value) => !present.has(value))
    .sort((a, b) => a.localeCompare(b, undefined, { numeric: true, sensitivity: 'base' }));
  for (const value of absent) entries.push({ value, count: 0, state: null, selected: true });
  return { entries: entries.slice(0, VALUE_LIST_MAX), total: entries.length };
}

/**
 * The entry to store for a view: only the current columns, nothing that is the default. It is null
 * for the default view, and when the entry is over `TABLE_VIEW_MAX_CHARS` even without its filters.
 */
export function serializeTableView(view: TableViewState, columns: readonly Column[]): JsonObject | null {
  const ordered = columnOrder(columns, view);
  const ids = new Set(ordered.map((column) => column.id));
  const entry: JsonObject = { version: TABLE_VIEW_VERSION };
  if (ordered.some((column, i) => column !== columns[i])) entry.order = ordered.map((column) => column.id);
  const hidden = columns.filter((column) => view.hidden.includes(column.id)).map((column) => column.id);
  if (hidden.length > 0) entry.hidden = hidden;
  const widths = emptyDict<unknown>();
  for (const column of columns) {
    if (Object.hasOwn(view.widths, column.id)) widths[column.id] = view.widths[column.id];
  }
  if (Object.keys(widths).length > 0) entry.widths = widths;
  const names = emptyDict<unknown>();
  for (const column of columns) {
    const name = customName(view, column);
    if (name !== null) names[column.id] = name;
  }
  if (Object.keys(names).length > 0) entry.names = names;
  const filters = emptyDict<unknown>();
  for (const column of columns) {
    if (!ids.has(column.id)) continue;
    const filter = filterOf(view, column.id);
    const part = emptyDict<unknown>();
    if (filter.values.length > 0) part.values = [...filter.values];
    if (offersContains(column.kind) && filter.contains.trim() !== '') part.contains = filter.contains;
    if (Object.keys(part).length > 0) filters[column.id] = part;
  }
  if (Object.keys(filters).length > 0) entry.filters = filters;
  if (Object.keys(entry).length === 1) return null;
  if (JSON.stringify(entry).length <= TABLE_VIEW_MAX_CHARS) return entry;
  delete entry.filters;
  if (Object.keys(entry).length === 1 || JSON.stringify(entry).length > TABLE_VIEW_MAX_CHARS) return null;
  return entry;
}
