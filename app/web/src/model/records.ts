import type { GlyphShape } from './glyphs';
import { localTime, type LocalTime, type ZoneAt } from './localZone';
import { openableUrl } from './urls';
import { envelopeBytes } from './logRetention';

export type ColumnKind = 'text' | 'number' | 'time' | 'url' | 'state' | 'user' | 'tags';
export type XAxis = 'time' | 'category';
export type ViewKind = 'table' | 'log' | 'chart' | 'object';
export type Tone = 'neutral' | 'muted' | 'success' | 'danger' | 'amber';

export interface Column {
  id: string;
  label: string;
  kind: ColumnKind;
  /** Its cells are marked for a moment when they change; left out when not asked for. */
  highlight?: true;
}

/** What a panel type's manifest says about drawing its records. */
export interface RecordsDescriptor {
  /**
   * Open wire string, preserved as received even when there is no default view: for example,
   * `combine/issue_detail@1`, `combine/pull_request_detail@1`, `combine/diff@1`, or an unknown ID.
   */
  recordType: string;
  columns: Column[] | null;
  xAxis: XAxis | null;
  /** The least a chart's value axis shows; left out when none is declared. */
  yAxis?: ValueRange;
}

export interface ValueRange {
  min: number;
  max: number;
}

export interface ResultError {
  source: string;
  code: string;
  message: string;
}

export type JsonObject = Record<string, unknown>;

export interface RecordsResult {
  records: JsonObject[];
  errors: ResultError[];
  /** Milliseconds since the epoch, or null when the result carries no `as_of`. */
  asOf: number | null;
  /**
   * The bytes of the result's text outside its records, as a streaming log's retention counts them
   * (see `envelopeBytes`). Absent, a log counts a bare result's.
   */
  envelopeBytes?: number;
  /** Replacement envelope evidence. Unknown or malformed page metadata is never complete. */
  page?: { nextCursor: string | null; truncated: boolean } | null;
  outcome?: 'ok' | 'partial' | 'failed';
}

/** The words of every state enum, by where they appear. */
export type StateKind = 'issue' | 'pull_request' | 'checks' | 'review' | 'check' | 'level' | 'row';

export interface StateView {
  shape: GlyphShape;
  word: string;
  tone: Tone;
}

export interface Cell {
  /** What the cell says, before any relative time replaces it. */
  text: string;
  kind: ColumnKind;
  /** Milliseconds for a time cell that parses. */
  time: number | null;
  state: StateView | null;
  /** The part after a state word, such as `2/5` for checks. */
  detail: string;
}

export interface TableRow {
  cells: Cell[];
  url: string | null;
}

export interface LogLine extends LocalTime {
  /** The time as the source gave it. */
  at: string;
  level: StateView | null;
  text: string;
}

export interface SeriesPoint {
  x: string;
  /** Milliseconds for a `time` axis point. */
  t: number;
  y: number;
}

export interface Series {
  name: string;
  unit: string;
  points: SeriesPoint[];
}

export interface ChartData {
  series: Series[];
  /** The x values of a `category` chart, in first-seen order. */
  categories: string[];
}

const COLUMN_KINDS: readonly ColumnKind[] = ['text', 'number', 'time', 'url', 'state', 'user', 'tags'];

function isObject(value: unknown): value is JsonObject {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function text(value: unknown): string {
  if (typeof value === 'string') return value;
  if (typeof value === 'number' || typeof value === 'boolean') return String(value);
  return '';
}

function list(value: unknown): unknown[] {
  return Array.isArray(value) ? value : [];
}

function field(record: JsonObject, name: string): string {
  return text(record[name]);
}

/** Replaces the characters that could reorder or hide text with spaces. It never cuts. */
export function displayCell(value: string): string {
  return value.replace(
    /[\u0000-\u001f\u007f-\u009f\u061c\u200e\u200f\u202a-\u202e\u2066-\u2069]/gu,
    ' ',
  );
}

export function parseDescriptor(value: unknown): RecordsDescriptor | null {
  if (!isObject(value) || typeof value.record_type !== 'string') return null;
  let columns: Column[] | null = null;
  if (Array.isArray(value.columns)) {
    columns = [];
    for (const raw of value.columns) {
      if (!isObject(raw) || typeof raw.id !== 'string') continue;
      const kind = COLUMN_KINDS.find((candidate) => candidate === raw.type) ?? 'text';
      columns.push({ id: raw.id, label: text(raw.label) || raw.id, kind, ...(raw.highlight === true ? { highlight: true } : {}) });
    }
  }
  const xAxis = value.x_axis === 'time' || value.x_axis === 'category' ? value.x_axis : null;
  const range = isObject(value.y_axis) ? value.y_axis : {};
  const { min, max } = range;
  return {
    recordType: value.record_type, columns, xAxis,
    ...(typeof min === 'number' && typeof max === 'number' && min < max ? { yAxis: { min, max } } : {}),
  };
}

function parseErrors(value: unknown): ResultError[] {
  return list(value).flatMap((raw) =>
    isObject(raw)
      ? [{ source: field(raw, 'source'), code: field(raw, 'code'), message: field(raw, 'message') }]
      : [],
  );
}

/** A loader result: a bare array of records, or an envelope holding them. Null for anything else. */
export function parseResult(value: unknown): RecordsResult | null {
  if (Array.isArray(value)) {
    return { records: value.filter(isObject), errors: [], asOf: null, envelopeBytes: envelopeBytes(value), outcome: 'ok' };
  }
  if (!isObject(value) || !Array.isArray(value.records)) return null;
  const asOf = typeof value.as_of === 'string' ? Date.parse(value.as_of) : Number.NaN;
  const errors = parseErrors(value.errors);
  const page = value.page;
  return {
    records: value.records.filter(isObject),
    errors,
    asOf: Number.isNaN(asOf) ? null : asOf,
    envelopeBytes: envelopeBytes(value),
    outcome: value.outcome === 'failed' || value.outcome === 'partial' ? value.outcome
      : errors.length === 0 ? 'ok' : 'partial',
    ...(page === undefined ? {} : {
      page: isObject(page) && (page.next_cursor === null || typeof page.next_cursor === 'string')
        && typeof page.truncated === 'boolean'
        ? { nextCursor: page.next_cursor, truncated: page.truncated } : null,
    }),
  };
}

/** `combine/issue@1` is `issue`. */
function typeName(recordType: string): string {
  const name = recordType.slice(recordType.lastIndexOf('/') + 1);
  const at = name.indexOf('@');
  return at === -1 ? name : name.slice(0, at);
}

export function viewKind(recordType: string): ViewKind | null {
  switch (typeName(recordType)) {
    case 'row':
    case 'issue':
    case 'pull_request':
    case 'check':
      return 'table';
    case 'log':
      return 'log';
    case 'series':
      return 'chart';
    case 'object':
      return 'object';
    default:
      return null;
  }
}

function view(shape: GlyphShape, word: string, tone: Tone = 'neutral'): StateView {
  return { shape, word, tone };
}

/** A state word's glyph, word and tone. A word this client doesn't know is drawn as a ring. */
export function stateCell(kind: StateKind, word: string): StateView {
  const shown = displayCell(word);
  switch (kind) {
    case 'issue':
      switch (word) {
        case 'Open':
          return view('ring', shown);
        case 'InProgress':
          return view('half-ring', 'In progress');
        case 'Closed':
          return view('check', shown, 'muted');
      }
      break;
    case 'pull_request':
      switch (word) {
        case 'Open':
          return view('ring', shown);
        case 'Draft':
          return view('dashed-ring', shown, 'muted');
        case 'Merged':
          return view('check', shown, 'success');
        case 'Closed':
          return view('square', shown, 'muted');
      }
      break;
    case 'checks':
      switch (word) {
        case 'Passing':
          return view('check', shown, 'success');
        case 'Failing':
          return view('cross', shown, 'danger');
        case 'Pending':
          return view('half-ring', shown, 'amber');
        case 'None':
          return view('dashed-ring', shown, 'muted');
      }
      break;
    case 'review':
      switch (word) {
        case 'Approved':
          return view('check', shown, 'success');
        case 'ChangesRequested':
          return view('bang', 'Changes requested', 'danger');
        case 'ReviewRequired':
          return view('ring', 'Review required', 'amber');
        case 'None':
          return view('dashed-ring', shown, 'muted');
      }
      break;
    case 'check':
      switch (word) {
        case 'Queued':
          return view('ring', shown);
        case 'Running':
          return view('half-ring', shown, 'amber');
        case 'Passed':
          return view('check', shown, 'success');
        case 'Failed':
          return view('cross', shown, 'danger');
        case 'Cancelled':
          return view('square', shown, 'muted');
        case 'Skipped':
          return view('dashed-ring', shown, 'muted');
      }
      break;
    case 'level':
      switch (word) {
        case 'error':
          return view('cross', shown, 'danger');
        case 'warn':
          return view('bang', shown, 'amber');
        case 'info':
          return view('ring', shown);
        case 'debug':
          return view('dashed-ring', shown, 'muted');
      }
      break;
    case 'row':
      break;
  }
  return view('ring', shown);
}

const AGO_MINUTE = 60_000;
const AGO_HOUR = 60 * AGO_MINUTE;
const AGO_DAY = 24 * AGO_HOUR;

/** `just now`, `N min ago`, `N h ago` (under 48 h), else `N d ago`. A future time is just now. */
export function agoText(thenMs: number, nowMs: number): string {
  const age = nowMs - thenMs;
  if (age < AGO_MINUTE) return 'just now';
  if (age < AGO_HOUR) return `${Math.floor(age / AGO_MINUTE)} min ago`;
  if (age < 48 * AGO_HOUR) return `${Math.floor(age / AGO_HOUR)} h ago`;
  return `${Math.floor(age / AGO_DAY)} d ago`;
}

export function updatedAgo(asOfMs: number, nowMs: number): string {
  return `updated ${agoText(asOfMs, nowMs)}`;
}

/** The least time past its interval before an interval panel's result reads stale. */
export const STALE_GRACE_MIN_MS = 30_000;

/**
 * A failed last run, or an interval panel whose result is overdue: now is at least the interval,
 * plus a grace of half the interval and at least {@link STALE_GRACE_MIN_MS}, after `finishedMs`,
 * the end of the run that made it. On success the daemon starts the next run an interval after the
 * last one published, which for most runs is that end, so the grace covers that run, its pull and
 * its draw. A failed attempt arms the interval again, from when it failed.
 * A background refresh that loads later pages publishes after that end, so a slow one can make the
 * list read stale for a while although its refreshes run on time.
 */
export function isStale(
  mark: 'current' | 'failed',
  intervalSecs: number | null,
  finishedMs: number,
  nowMs: number,
): boolean {
  if (mark === 'failed') return true;
  if (intervalSecs === null) return false;
  const intervalMs = intervalSecs * 1000;
  return nowMs - finishedMs >= intervalMs + Math.max(STALE_GRACE_MIN_MS, intervalMs / 2);
}

const NOTICE_SOURCES = 5;

/** The most characters of a loader's error message a notice shows. */
const NOTICE_MESSAGE_CHARS = 256;

/** A loader's text as one plain line, cut with `…`. */
function noticeMessage(message: string): string {
  const characters = [...displayCell(message).replace(/\s+/gu, ' ').trim()];
  return characters.length <= NOTICE_MESSAGE_CHARS
    ? characters.join('')
    : `${characters.slice(0, NOTICE_MESSAGE_CHARS - 1).join('').trimEnd()}…`;
}

/** One line naming the sources that failed, with the first one's message, or null when none did. */
export function partialNotice(errors: readonly ResultError[]): string | null {
  const named: string[] = [];
  for (const error of errors) {
    const entry = displayCell(`${error.source} (${error.code})`);
    if (!named.includes(entry)) named.push(entry);
  }
  if (named.length === 0) return null;
  const shown = named.slice(0, NOTICE_SOURCES);
  const more = named.length - shown.length;
  const tail = more > 0 ? `, and ${more} more` : '';
  const message = noticeMessage(errors[0]!.message);
  return `Some sources failed: ${shown.join(', ')}${tail}.${message === '' ? '' : ` ${message}`}`;
}

export function showingFirst(count: number): string {
  return `Showing the first ${count.toLocaleString('en-US')} records.`;
}

function cell(
  kind: ColumnKind,
  value: string,
  extra: Partial<Pick<Cell, 'time' | 'state' | 'detail'>> = {},
): Cell {
  return { text: displayCell(value), kind, time: null, state: null, detail: '', ...extra };
}

function timeCell(value: string): Cell {
  const ms = Date.parse(value);
  return cell('time', value, { time: Number.isNaN(ms) ? null : ms });
}

function stateKindCell(kind: StateKind, word: string): Cell {
  const state = stateCell(kind, word);
  return cell('state', state.word, { state });
}

function plain(value: string): Cell {
  return cell('text', value);
}

function refId(record: JsonObject): string {
  const ref = record.ref;
  return isObject(ref) ? field(ref, 'id') : '';
}

function names(value: unknown): string {
  return list(value).map(text).filter((name) => name !== '').join(', ');
}

function linkWord(link: JsonObject): string {
  const state = field(link, 'state');
  if (state === '') return '';
  const type = typeName(field(link, 'type'));
  const kind: StateKind = type === 'issue' || type === 'pull_request' || type === 'check' ? type : 'row';
  return stateCell(kind, state).word;
}

function linked(record: JsonObject): string {
  return list(record.links)
    .filter(isObject)
    .map((link) => [field(link, 'label'), linkWord(link)].filter((part) => part !== '').join(' · '))
    .join('; ');
}

function hasLinks(records: readonly JsonObject[]): boolean {
  return records.some((record) => list(record.links).length > 0);
}

function column(id: string, label: string, kind: ColumnKind = 'text'): Column {
  return { id, label, kind };
}

/** The table's columns for a record type, in order. */
export function tableColumns(
  descriptor: RecordsDescriptor,
  records: readonly JsonObject[],
): Column[] {
  const extra = hasLinks(records) ? [column('links', 'Linked')] : [];
  switch (typeName(descriptor.recordType)) {
    case 'issue':
      return [
        column('id', 'ID'),
        column('title', 'Title'),
        column('state', 'State', 'state'),
        column('assignees', 'Assignees'),
        column('updated_at', 'Updated', 'time'),
        ...extra,
      ];
    case 'pull_request':
      return [
        column('number', 'Number'),
        column('title', 'Title'),
        column('state', 'State', 'state'),
        column('author', 'Author'),
        column('checks', 'Checks', 'state'),
        column('review', 'Review', 'state'),
        column('updated_at', 'Updated', 'time'),
        ...extra,
      ];
    case 'check':
      return [
        column('name', 'Name'),
        column('state', 'State', 'state'),
        column('subject', 'Subject'),
        column('finished_at', 'Finished', 'time'),
      ];
    default:
      return descriptor.columns ?? [];
  }
}

function rowCell(col: Column, value: unknown): Cell {
  switch (col.kind) {
    case 'time':
      return timeCell(text(value));
    case 'state':
      return stateKindCell('row', text(value));
    case 'tags':
      return cell('tags', names(value));
    case 'number':
      return cell('number', text(value));
    default:
      return cell(col.kind, text(value));
  }
}

function typedCell(type: string, col: Column, record: JsonObject): Cell {
  switch (col.id) {
    case 'id':
    case 'number':
      return plain(refId(record));
    case 'state':
      return stateKindCell(type === 'check' || type === 'issue' ? type : 'pull_request', field(record, 'state'));
    case 'assignees':
      return plain(names(record.assignees));
    case 'updated_at':
    case 'finished_at':
      return timeCell(field(record, col.id));
    case 'links':
      return plain(linked(record));
    case 'checks': {
      const checks = record.checks;
      if (!isObject(checks)) return cell('state', '');
      const state = stateCell('checks', field(checks, 'state'));
      const detail = `${text(checks.failed) || '0'}/${text(checks.total) || '0'}`;
      return { ...cell('state', `${state.word} ${detail}`), state, detail };
    }
    case 'review': {
      const review = record.review;
      return isObject(review) ? stateKindCell('review', field(review, 'state')) : cell('state', '');
    }
    case 'subject': {
      const subject = record.subject;
      if (!isObject(subject)) return plain('');
      return plain(`${typeName(field(subject, 'type'))} ${refId(subject)}`);
    }
    default:
      return plain(field(record, col.id));
  }
}

/** A record's cells for `columns`, and the URL a click on the row opens, if it has one. */
export function tableRow(
  descriptor: RecordsDescriptor,
  columns: readonly Column[],
  record: JsonObject,
): TableRow {
  const type = typeName(descriptor.recordType);
  const cells = isObject(record.cells) ? record.cells : {};
  return {
    cells: columns.map((col) =>
      type === 'row' ? rowCell(col, cells[col.id]) : typedCell(type, col, record),
    ),
    url: openableUrl(typeof record.url === 'string' ? record.url : null),
  };
}

/** A log record's time in the zone, its level and its text. */
export function logLine(record: JsonObject, zone: ZoneAt): LogLine {
  const at = displayCell(field(record, 'at'));
  const level = field(record, 'level');
  return {
    at,
    ...localTime(at, zone),
    level: level === '' ? null : stateCell('level', level),
    text: displayCell(field(record, 'text')),
  };
}

/** The series of a `series` result, in first-seen order. Points that don't fit the axis are dropped. */
export function chartData(xAxis: XAxis | null, records: readonly JsonObject[]): ChartData {
  const byName = new Map<string, Series>();
  const categories: string[] = [];
  for (const record of records) {
    const name = field(record, 'series');
    const y = record.y;
    const x = field(record, 'x');
    if (typeof y !== 'number' || !Number.isFinite(y)) continue;
    // `Date` knows no leap second: it is drawn with the second before it.
    const t = xAxis === 'time' ? Date.parse(x.replace(/^(.{17})60/u, (_, before: string) => `${before}59`)) : 0;
    if (Number.isNaN(t)) continue;
    let series = byName.get(name);
    if (series === undefined) {
      series = { name: displayCell(name), unit: displayCell(field(record, 'unit')), points: [] };
      byName.set(name, series);
    }
    const shown = displayCell(x);
    series.points.push({ x: shown, t, y });
    if (xAxis !== 'time' && !categories.includes(shown)) categories.push(shown);
  }
  return { series: [...byName.values()], categories };
}
