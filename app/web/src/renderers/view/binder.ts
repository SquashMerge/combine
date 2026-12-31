/**
 * The view language's binder: pointers, templates, formatters and the bound tree (SPEC.md, "The
 * view language"). One pure module with no imports of any kind, so the isolate and the client can
 * run the same code. It is written in the ES2020 subset QuickJS runs: no DOM, no clock, no locale.
 * The clock and the zone are inputs, never read from the environment.
 */

export type Tone = 'neutral' | 'info' | 'success' | 'warning' | 'danger' | 'muted';
export type Paging = 'button' | 'infinite';
export type TimeFormat = 'relative' | 'datetime' | 'date';

export const FORMATTERS: readonly string[] = [
  'time',
  'relative',
  'number',
  'bytes',
  'join',
  'truncate',
];

export const DEFAULT_THRESHOLD = 0.5;
export const DEFAULT_DWELL_MS = 0;
export const DEFAULT_TONE: Tone = 'neutral';
export const DEFAULT_PAGING: Paging = 'button';
export const DEFAULT_TIME_FORMAT: TimeFormat = 'relative';
export const DEFAULT_COLLAPSIBLE = true;
export const DEFAULT_FILTER = false;

/** One error shape for the view check (`at: 'view'`) and the binder (`at: 'result'`). */
export interface ViewError {
  at: 'view' | 'result';
  pointer: string;
  message: string;
}

export function errorText(e: ViewError): string {
  const subject = e.at === 'view' ? 'the view' : 'the result';
  return subject + (e.pointer === '' ? '' : ' at ' + e.pointer) + ' ' + e.message;
}

export type PointerParse = { ok: true; tokens: string[] } | { ok: false; reason: string };

const REASON_NO_SLASH = "doesn't start with /";
const REASON_TILDE = "has a ~ that isn't ~0 or ~1";
const REASON_OPEN = 'has a { with no }';
const REASON_CLOSE = 'has a } with no {';
const REASON_NESTED = 'has a { inside a substitution';
const REASON_ESCAPE = "has a \\ that escapes nothing";
const REASON_SUB_POINTER = "has a pointer that doesn't start with /";
const REASON_FORMATTER = 'has an unknown formatter';
const REASON_ARG_OPEN = 'has a formatter argument with no )';
const REASON_AFTER_FORMATTER = 'has text after a formatter';
const REASON_TIME_ARG = 'time takes no argument but date';
const REASON_RELATIVE_ARG = 'relative takes no argument';
const REASON_NUMBER_ARG = 'number takes a digit from 0 to 6';
const REASON_BYTES_ARG = 'bytes takes no argument';
const REASON_TRUNCATE_ARG = 'truncate needs a length from 1 to 10000';

const ESCAPABLE = '{}\\|:/()';

/** The tokens of pointer text that is known to be "" or to start with `/`. */
function readTokens(text: string): PointerParse {
  if (text === '') return { ok: true, tokens: [] };
  const tokens: string[] = [];
  const raw = text.slice(1).split('/');
  for (const part of raw) {
    let out = '';
    for (let i = 0; i < part.length; i++) {
      const c = part.charAt(i);
      if (c !== '~') {
        out += c;
        continue;
      }
      const next = part.charAt(i + 1);
      if (next === '0') out += '~';
      else if (next === '1') out += '/';
      else return { ok: false, reason: REASON_TILDE };
      i++;
    }
    tokens.push(out);
  }
  return { ok: true, tokens };
}

export function parsePointer(text: string): PointerParse {
  if (text !== '' && text.charAt(0) !== '/') return { ok: false, reason: REASON_NO_SLASH };
  return readTokens(text);
}

export function formatPointer(tokens: readonly string[]): string {
  let out = '';
  for (const token of tokens) {
    out += '/' + token.replace(/~/g, '~0').replace(/\//g, '~1');
  }
  return out;
}

export interface Formatter {
  name: string;
  arg: string | null;
}

export type TemplatePart =
  | { kind: 'text'; text: string }
  | { kind: 'sub'; tokens: string[]; formatter: Formatter | null; default: string | null };

export type Binding =
  | { kind: 'pointer'; tokens: string[] }
  | { kind: 'template'; parts: TemplatePart[] };

export type BindingParse = { ok: true; binding: Binding } | { ok: false; reason: string };

type Scan = { ok: true; text: string; end: number } | { ok: false; reason: string };

/**
 * Reads template text from `start` to the first unescaped character in `stops`, decoding escapes.
 * A `{` is never allowed inside a substitution, and running out of text fails with `unclosed`.
 */
function scan(text: string, start: number, stops: string, unclosed: string): Scan {
  let out = '';
  let i = start;
  while (i < text.length) {
    const c = text.charAt(i);
    if (c === '\\') {
      const next = text.charAt(i + 1);
      if (i + 1 >= text.length || ESCAPABLE.indexOf(next) < 0) {
        return { ok: false, reason: REASON_ESCAPE };
      }
      out += next;
      i += 2;
      continue;
    }
    if (c === '{') return { ok: false, reason: REASON_NESTED };
    if (stops.indexOf(c) >= 0) return { ok: true, text: out, end: i };
    out += c;
    i++;
  }
  return { ok: false, reason: unclosed };
}

/** The reason a formatter's argument is refused, or null when it is fine. */
function argumentReason(name: string, arg: string | null): string | null {
  switch (name) {
    case 'time':
      return arg === null || arg === 'date' ? null : REASON_TIME_ARG;
    case 'relative':
      return arg === null ? null : REASON_RELATIVE_ARG;
    case 'number':
      return arg === null || /^[0-6]$/.test(arg) ? null : REASON_NUMBER_ARG;
    case 'bytes':
      return arg === null ? null : REASON_BYTES_ARG;
    case 'truncate':
      return arg !== null && /^[1-9][0-9]{0,4}$/.test(arg) && Number(arg) <= 10000
        ? null
        : REASON_TRUNCATE_ARG;
    default:
      return null;
  }
}

type SubParse = { ok: true; part: TemplatePart; end: number } | { ok: false; reason: string };

/** Parses the substitution whose `{` is at `open`; `end` is the index after its `}`. */
function parseSubstitution(text: string, open: number): SubParse {
  const pointer = scan(text, open + 1, ':|}', REASON_OPEN);
  if (!pointer.ok) return pointer;
  if (pointer.text !== '' && pointer.text.charAt(0) !== '/') {
    return { ok: false, reason: REASON_SUB_POINTER };
  }
  const parsed = readTokens(pointer.text);
  if (!parsed.ok) return parsed;
  let i = pointer.end;
  let formatter: Formatter | null = null;
  let dflt: string | null = null;
  if (text.charAt(i) === ':') {
    i++;
    let name = '';
    while (/[a-z]/.test(text.charAt(i)) && i < text.length) {
      name += text.charAt(i);
      i++;
    }
    if (FORMATTERS.indexOf(name) < 0) return { ok: false, reason: REASON_FORMATTER };
    let arg: string | null = null;
    if (text.charAt(i) === '(') {
      const read = scan(text, i + 1, ')', REASON_ARG_OPEN);
      if (!read.ok) return read;
      arg = read.text;
      i = read.end + 1;
    }
    const next = text.charAt(i);
    if (i >= text.length) return { ok: false, reason: REASON_OPEN };
    if (next !== '|' && next !== '}') return { ok: false, reason: REASON_AFTER_FORMATTER };
    const reason = argumentReason(name, arg);
    if (reason !== null) return { ok: false, reason };
    formatter = { name, arg };
  }
  if (text.charAt(i) === '|') {
    const read = scan(text, i + 1, '}', REASON_OPEN);
    if (!read.ok) return read;
    dflt = read.text;
    i = read.end;
  }
  return {
    ok: true,
    part: { kind: 'sub', tokens: parsed.tokens, formatter, default: dflt },
    end: i + 1,
  };
}

export function parseBinding(text: string): BindingParse {
  if (text.charAt(0) === '/') {
    const pointer = parsePointer(text);
    if (!pointer.ok) return pointer;
    return { ok: true, binding: { kind: 'pointer', tokens: pointer.tokens } };
  }
  const parts: TemplatePart[] = [];
  let literal = '';
  let i = 0;
  while (i < text.length) {
    const c = text.charAt(i);
    if (c === '\\') {
      const next = text.charAt(i + 1);
      if (i + 1 >= text.length || ESCAPABLE.indexOf(next) < 0) {
        return { ok: false, reason: REASON_ESCAPE };
      }
      literal += next;
      i += 2;
    } else if (c === '}') {
      return { ok: false, reason: REASON_CLOSE };
    } else if (c === '{') {
      const sub = parseSubstitution(text, i);
      if (!sub.ok) return sub;
      if (literal !== '') parts.push({ kind: 'text', text: literal });
      literal = '';
      parts.push(sub.part);
      i = sub.end;
    } else {
      literal += c;
      i++;
    }
  }
  if (literal !== '') parts.push({ kind: 'text', text: literal });
  return { ok: true, binding: { kind: 'template', parts } };
}

const hasOwn = Object.prototype.hasOwnProperty;

function isObject(value: unknown): value is { [name: string]: unknown } {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

/** Walks own members only: an object's own member, or a decimal array index below the length. */
function walk(root: unknown, tokens: readonly string[]): unknown {
  let value = root;
  for (const token of tokens) {
    if (Array.isArray(value)) {
      if (!/^(0|[1-9][0-9]*)$/.test(token)) return undefined;
      const index = Number(token);
      if (index >= value.length || !hasOwn.call(value, index)) return undefined;
      value = value[index];
    } else if (isObject(value)) {
      if (!hasOwn.call(value, token)) return undefined;
      value = value[token];
    } else {
      return undefined;
    }
  }
  return value;
}

/** The value at a pointer; `undefined` is absent. Throws on a malformed pointer. */
export function resolvePointer(root: unknown, pointer: string): unknown {
  const parsed = parsePointer(pointer);
  if (!parsed.ok) throw new Error(`malformed pointer ${JSON.stringify(pointer)}: ${parsed.reason}`);
  return walk(root, parsed.tokens);
}

export const EMIT_PAYLOAD_BYTES = 16384;
export const EMIT_PAYLOAD_DEPTH = 32;

/** Copy only JSON data. Count the serialized bytes as we go, without invoking getters or toJSON. */
export function serializeEmitPayload(value: unknown): string | null {
  if (!isObject(value)) return null;
  let remaining = EMIT_PAYLOAD_BYTES;
  const parts: string[] = [];
  function write(text: string): boolean {
    if (text.length > remaining) return false;
    for (const character of text) {
      const unit = character.charCodeAt(0);
      remaining -= character.length === 2 ? 4 : unit < 0x80 ? 1 : unit < 0x800 ? 2 : 3;
    }
    if (remaining < 0) return false;
    parts.push(text);
    return true;
  }
  function quoted(text: string): boolean {
    return text.length <= remaining && write(JSON.stringify(text));
  }
  function dataProperty(object: object, name: string | number): unknown {
    return Object.getOwnPropertyDescriptor(object, name)?.value;
  }
  function visit(value: unknown, depth: number): boolean {
    if (typeof value === 'string') return quoted(value);
    if (value === null || typeof value === 'boolean') return write(JSON.stringify(value));
    if (typeof value === 'number') return Number.isFinite(value) && write(JSON.stringify(value));
    if (depth >= EMIT_PAYLOAD_DEPTH) return false;
    if (Array.isArray(value)) {
      if (!write('[')) return false;
      for (let index = 0; index < value.length; index++) {
        if ((index !== 0 && !write(',')) || !visit(dataProperty(value, index), depth + 1)) return false;
      }
      return write(']');
    }
    if (!isObject(value)) return false;
    const prototype: unknown = Object.getPrototypeOf(value);
    if (prototype !== null && prototype !== Object.prototype) return false;
    if (!write('{')) return false;
    let first = true;
    for (const name of Object.keys(value)) {
      if ((!first && !write(',')) || !quoted(name) || !write(':')
        || !visit(dataProperty(value, name), depth + 1)) return false;
      first = false;
    }
    return write('}');
  }
  return visit(value, 0) ? parts.join('') : null;
}

export type Zone = number | ((ms: number) => number);
export interface BindInputs {
  now_ms: number;
  zone: Zone;
}

export type BoundAction =
  | { type: 'select'; value: string }
  | { type: 'open_url'; url: string }
  | { type: 'copy'; value: string }
  | { type: 'set_state'; key: string; value: string }
  | { type: 'refresh' }
  | { type: 'emit'; topic: string; payload: EmitPayload };

type EmitPayload = { readonly [name: string]: unknown };

export interface BoundVisibility {
  do: BoundAction[];
  threshold: number;
  dwell_ms: number;
}

export interface BoundOn {
  click?: BoundAction[];
  double_click?: BoundAction[];
  context_menu?: BoundAction[];
  key?: { [name: string]: BoundAction[] };
  appear?: BoundVisibility;
  disappear?: BoundVisibility;
}

export interface RelatedRefLocator {
  readonly list: 'detail' | 'record';
  readonly index: number;
}

type BoundLink = { node: 'link'; label: string } & (
  | { url: string; optional?: true; related_ref?: never }
  | { related_ref: RelatedRefLocator | false; url?: never; optional?: never }
  | { url?: never; optional?: never; related_ref?: never }
);

/** A line of the code a thread was written on. */
export interface ThreadLine {
  text: string;
  changed: boolean;
  /** The text is only the line's start. */
  cut: boolean;
}

export interface ThreadComment {
  author: string;
  created_at: string;
  url: string;
  body_markdown: string;
  /** The text is only its start. */
  cut: boolean;
  /** Hidden by the project: there is no text. */
  hidden: boolean;
}

/** One review thread on a file. The words in it are other people's, never the app's or the user's. */
export interface BoundThread {
  id: string;
  url: string;
  side: 'old' | 'new';
  /** Its first line now. Absent, with `end` there, for a range that starts on the other side. */
  start?: number;
  /** Its last line now. Absent for an outdated thread, and for one on the whole file. */
  end?: number;
  /** What it was written on: the last lines, on its side. */
  /** `before` are the lines the hunk had just above them on that side, which tell them from their twins. */
  was?: { start: number; end: number; lines: ThreadLine[]; before?: ThreadLine[] };
  resolved: boolean;
  outdated: boolean;
  /** The first, then the latest. */
  comments: ThreadComment[];
  comments_total: number;
}

export interface BoundThreads {
  items: BoundThread[];
  /** The file's threads among those loaded; more than `items` when some were left out. */
  total: number;
  /** Of everything the diff is of, on a page's first file. */
  all?: { total: number; loaded: number };
  /**
   * Set by the app, never bound: the threads are another diff's than this one, and `absent` says why
   * a file that is there only for them has no patch.
   */
  /** `strict`: the local changes' base may already hold what the reviewers saw added. */
  local?: { absent?: 'unchanged' | 'unseen'; strict?: boolean };
}

export interface BoundDiff {
  node: 'diff';
  patch: string;
  truncated?: true;
  path?: string;
  old_path?: string;
  status?: string;
  additions?: number;
  deletions?: number;
  binary?: true;
  threads?: BoundThreads;
  /** Where the file's changes are on the web. */
  url?: string;
  on?: BoundOn;
}

export type TextPart = 'description' | 'comment' | 'review';

/** Which text of an issue or a pull request a `markdown` node draws. `null` where the record doesn't say. */
export interface BoundAbout {
  part: TextPart;
  id: string | null;
  author: string | null;
  url: string | null;
}

export type BoundNode = (
  | { node: 'stack' | 'row'; children: BoundNode[]; on?: BoundOn }
  | {
      node: 'section';
      title: string;
      collapsible: boolean;
      children: BoundNode[];
      on?: BoundOn;
    }
  | { node: 'empty'; text: string }
  | { node: 'list'; paging: Paging; items: BoundItem[] }
  | { node: 'table'; paging: Paging; columns: BoundColumn[]; rows: BoundRow[] }
  | { node: 'fields'; fields: { label: string; value: BoundNode }[]; on?: BoundOn }
  | { node: 'markdown'; text: string; about?: BoundAbout; on?: BoundOn }
  | BoundDiff
  | { node: 'text' | 'badge'; text: string; tone: Tone; on?: BoundOn }
  | { node: 'chips'; texts: string[]; on?: BoundOn }
  | { node: 'time'; format: TimeFormat; text: string; on?: BoundOn }
  | BoundLink
) & {
  tooltip?: string;
  /** On a piece with `animate`: its value as the record has it, for telling whether it changed. */
  mark?: string;
};

export interface BoundItem {
  at: string;
  item: BoundNode;
  on?: BoundOn;
}

export interface BoundColumn {
  label: string;
  sort?: string;
  filter: boolean;
}

export interface BoundRow {
  at: string;
  cells: BoundNode[];
  on?: BoundOn;
}

export type BindResult = { ok: true; tree: BoundNode | null } | { ok: false; errors: ViewError[] };
type ObservedBindResult =
  | { ok: true; tree: BoundNode | null; relativeUntilMs: number | null }
  | Extract<BindResult, { ok: false }>;

const MESSAGE_LIST = 'must be a list';
const MESSAGE_SCALAR = 'must be a string, number, boolean or null';
const MESSAGE_TIME = 'must be an RFC 3339 time or epoch milliseconds';
const MESSAGE_NUMBER = 'must be a number';
const MESSAGE_BYTES = 'must be a number, 0 or more';
const BAD_VIEW = 'bindView needs a view the view check accepts';

const MINUTE_MS = 60000;
const HOUR_MS = 60 * MINUTE_MS;
const DAY_MS = 24 * HOUR_MS;
const MAX_EPOCH_MS = 8.64e15;
const BYTE_UNITS = ['B', 'KiB', 'MiB', 'GiB', 'TiB', 'PiB', 'EiB'];

/** Binder errors travel as an Error that this map ties to its ViewError. */
const stops = new WeakMap<Error, ViewError>();

function stop(path: readonly string[], message: string): Error {
  const error = new Error(message);
  stops.set(error, { at: 'result', pointer: formatPointer(path), message });
  return error;
}

function badView(): Error {
  return new Error(BAD_VIEW);
}

function pad2(n: number): string {
  return n < 10 ? '0' + n : String(n);
}

function isLeap(year: number): boolean {
  return year % 4 === 0 && (year % 100 !== 0 || year % 400 === 0);
}

function monthLength(year: number, month: number): number {
  if (month === 2) return isLeap(year) ? 29 : 28;
  return month === 4 || month === 6 || month === 9 || month === 11 ? 30 : 31;
}

/** Days since 1970-01-01 of a proleptic Gregorian date (Howard Hinnant's days_from_civil). */
function daysFromCivil(year: number, month: number, day: number): number {
  const y = month <= 2 ? year - 1 : year;
  const era = Math.floor(y / 400);
  const yoe = y - era * 400;
  const doy = Math.floor((153 * (month + (month > 2 ? -3 : 9)) + 2) / 5) + day - 1;
  const doe = yoe * 365 + Math.floor(yoe / 4) - Math.floor(yoe / 100) + doy;
  return era * 146097 + doe - 719468;
}

/** The inverse of {@link daysFromCivil}: `[year, month, day]`. */
function civilFromDays(days: number): [number, number, number] {
  const z = days + 719468;
  const era = Math.floor(z / 146097);
  const doe = z - era * 146097;
  const yoe = Math.floor(
    (doe - Math.floor(doe / 1460) + Math.floor(doe / 36524) - Math.floor(doe / 146096)) / 365,
  );
  const doy = doe - (365 * yoe + Math.floor(yoe / 4) - Math.floor(yoe / 100));
  const mp = Math.floor((5 * doy + 2) / 153);
  const day = doy - Math.floor((153 * mp + 2) / 5) + 1;
  const month = mp < 10 ? mp + 3 : mp - 9;
  return [yoe + era * 400 + (month <= 2 ? 1 : 0), month, day];
}

const RFC3339 = /^(\d{4})-(\d{2})-(\d{2})[Tt ](\d{2}):(\d{2}):(\d{2})(\.\d+)?([Zz]|[+-]\d{2}:\d{2})$/;

/** The instant, in epoch milliseconds, of an RFC 3339 string or an epoch-milliseconds number. */
function parseInstant(value: unknown): number | null {
  if (typeof value === 'number') {
    return isFinite(value) && Math.abs(value) <= MAX_EPOCH_MS ? Math.floor(value) : null;
  }
  if (typeof value !== 'string') return null;
  const m = RFC3339.exec(value);
  if (m === null) return null;
  const year = Number(m[1]);
  const month = Number(m[2]);
  const day = Number(m[3]);
  const hour = Number(m[4]);
  const minute = Number(m[5]);
  const second = Number(m[6]);
  if (month < 1 || month > 12 || day < 1 || day > monthLength(year, month)) return null;
  if (hour > 23 || minute > 59 || second > 60) return null;
  const fraction = ((m[7] ?? '').slice(1) + '000').slice(0, 3);
  const zoneText = m[8] ?? 'Z';
  let offsetMinutes = 0;
  if (zoneText !== 'Z' && zoneText !== 'z') {
    const offsetHour = Number(zoneText.slice(1, 3));
    const offsetMinute = Number(zoneText.slice(4, 6));
    if (offsetHour > 23 || offsetMinute > 59) return null;
    offsetMinutes = (zoneText.charAt(0) === '-' ? -1 : 1) * (offsetHour * 60 + offsetMinute);
  }
  const minuteStart =
    (daysFromCivil(year, month, day) * 1440 + hour * 60 + minute - offsetMinutes) * MINUTE_MS;
  if (second === 60) {
    // A leap second, admitted where the record checks admit one: in UTC the minute is 23:59 on
    // the last day of its month. Whatever its fraction, it is the last millisecond of that
    // minute, as the record checks order it: it never rolls over to the next day, and no leap
    // instant is earlier than a :59 one, so a relative age never runs backwards.
    const utcDay = Math.floor(minuteStart / DAY_MS);
    const [utcYear, utcMonth, utcDate] = civilFromDays(utcDay);
    if (minuteStart - utcDay * DAY_MS !== DAY_MS - MINUTE_MS) return null;
    if (utcDate !== monthLength(utcYear, utcMonth)) return null;
    return minuteStart + MINUTE_MS - 1;
  }
  return minuteStart + second * 1000 + Number(fraction);
}

function zoneOffset(zone: Zone, ms: number): number {
  const offset = typeof zone === 'function' ? zone(ms) : zone;
  if (!Number.isInteger(offset) || offset < -1439 || offset > 1439) {
    throw new RangeError('zone must be an integer from -1439 to 1439 minutes');
  }
  return offset;
}

function formatInstant(ms: number, zone: Zone, dateOnly: boolean): string {
  const local = ms + zoneOffset(zone, ms) * MINUTE_MS;
  const days = Math.floor(local / DAY_MS);
  const minutes = Math.floor((local - days * DAY_MS) / MINUTE_MS);
  const [year, month, day] = civilFromDays(days);
  const date =
    (year < 0 ? '-' : '') + String(Math.abs(year)).padStart(4, '0') + '-' + pad2(month) + '-' + pad2(day);
  if (dateOnly) return date;
  return date + ' ' + pad2(Math.floor(minutes / 60)) + ':' + pad2(minutes % 60);
}

/** The records table's age text (`agoText` in src/model/records.ts). */
function formatRelative(thenMs: number, run: Run): string {
  if (run.relativeUntilMs !== undefined) {
    const boundary = thenMs + MINUTE_MS;
    run.relativeUntilMs = Math.max(run.relativeUntilMs ?? boundary, boundary);
  }
  const age = run.inputs.now_ms - thenMs;
  if (age < MINUTE_MS) return 'just now';
  if (age < HOUR_MS) return Math.floor(age / MINUTE_MS) + ' min ago';
  if (age < 48 * HOUR_MS) return Math.floor(age / HOUR_MS) + ' h ago';
  return Math.floor(age / DAY_MS) + ' d ago';
}

function formatNumber(n: number, arg: string | null): string {
  if (Math.abs(n) >= 1e21) return String(n);
  const fixed = n.toFixed(arg === null ? 3 : Number(arg));
  let negative = fixed.charAt(0) === '-';
  const body = negative ? fixed.slice(1) : fixed;
  const dot = body.indexOf('.');
  const whole = dot < 0 ? body : body.slice(0, dot);
  let fraction = dot < 0 ? '' : body.slice(dot + 1);
  if (arg === null) fraction = fraction.replace(/0+$/, '');
  if (/^0*$/.test(whole + fraction)) negative = false;
  const grouped = whole.replace(/\B(?=(\d{3})+(?!\d))/g, ',');
  return (negative ? '-' : '') + grouped + (fraction === '' ? '' : '.' + fraction);
}

function formatBytes(n: number): string {
  let k = 0;
  while (k < 6 && n >= 1024 ** (k + 1)) k++;
  const render = (unit: number): string => {
    if (unit === 0) return n.toFixed(0);
    const x = n / 1024 ** unit;
    return Math.abs(x) >= 1e21 ? String(x) : x.toFixed(1);
  };
  let text = render(k);
  while (parseFloat(text) >= 1024 && k < 6) {
    k++;
    text = render(k);
  }
  if (text.slice(-2) === '.0') text = text.slice(0, -2);
  return text + ' ' + (BYTE_UNITS[k] ?? 'B');
}

export function truncateText(text: string, length: number): string {
  const points = Array.from(text);
  if (points.length <= length) return text;
  return points.slice(0, length - 1).join('') + '…';
}

interface Context {
  value: unknown;
  path: readonly string[];
  top: boolean;
}

interface Run {
  records: readonly unknown[];
  inputs: BindInputs;
  bindings: Map<string, Binding>;
  pointers: Map<string, string[]>;
  emitPayloads: WeakMap<object, EmitPayload | null>;
  relativeUntilMs?: number | null;
}

/** A scalar's text; null and absent are empty. Anything else is an error at `path`. */
function scalarText(value: unknown, path: readonly string[]): string {
  if (value === undefined || value === null) return '';
  if (typeof value === 'string') return value;
  if (typeof value === 'number') return String(value);
  if (typeof value === 'boolean') return value ? 'yes' : 'no';
  throw stop(path, MESSAGE_SCALAR);
}

function formatValue(
  formatter: Formatter,
  value: unknown,
  path: readonly string[],
  run: Run,
): string {
  const { name, arg } = formatter;
  if (name === 'time' || name === 'relative') {
    const ms = parseInstant(value);
    if (ms === null) throw stop(path, MESSAGE_TIME);
    return name === 'relative'
      ? formatRelative(ms, run)
      : formatInstant(ms, run.inputs.zone, arg === 'date');
  }
  if (name === 'number') {
    if (typeof value !== 'number') throw stop(path, MESSAGE_NUMBER);
    return formatNumber(value, arg);
  }
  if (name === 'bytes') {
    if (typeof value !== 'number' || !(value >= 0)) throw stop(path, MESSAGE_BYTES);
    return formatBytes(value);
  }
  if (name === 'join') {
    if (!Array.isArray(value)) throw stop(path, MESSAGE_LIST);
    const texts: string[] = [];
    value.forEach((element: unknown, index) => {
      if (element !== null) texts.push(scalarText(element, [...path, String(index)]));
    });
    return texts.join(arg === null ? ', ' : arg);
  }
  if (name === 'truncate') {
    return truncateText(scalarText(value, path), Number(arg));
  }
  throw badView();
}

function parseCached(run: Run, text: string): Binding {
  let binding = run.bindings.get(text);
  if (binding === undefined) {
    const parsed = parseBinding(text);
    if (!parsed.ok) throw badView();
    binding = parsed.binding;
    run.bindings.set(text, binding);
  }
  return binding;
}

function pointerCached(run: Run, text: string): string[] {
  let tokens = run.pointers.get(text);
  if (tokens === undefined) {
    const parsed = parsePointer(text);
    if (!parsed.ok) throw badView();
    tokens = parsed.tokens;
    run.pointers.set(text, tokens);
  }
  return tokens;
}

function substitutionText(
  part: Extract<TemplatePart, { kind: 'sub' }>,
  ctx: Context,
  run: Run,
): string {
  const path = [...ctx.path, ...part.tokens];
  const value = walk(ctx.value, part.tokens);
  let text = '';
  if (value !== undefined && value !== null) {
    text = part.formatter === null ? scalarText(value, path) : formatValue(part.formatter, value, path, run);
  }
  return text === '' && part.default !== null ? part.default : text;
}

function bindText(run: Run, ctx: Context, text: string): string {
  const binding = parseCached(run, text);
  if (binding.kind === 'pointer') {
    return scalarText(walk(ctx.value, binding.tokens), [...ctx.path, ...binding.tokens]);
  }
  let out = '';
  for (const part of binding.parts) {
    out += part.kind === 'text' ? part.text : substitutionText(part, ctx, run);
  }
  return out;
}

/** The text a pointer member shows: an absent value is empty text. */
function pointerText(run: Run, ctx: Context, text: string): string {
  const tokens = pointerCached(run, text);
  return scalarText(walk(ctx.value, tokens), [...ctx.path, ...tokens]);
}

function member(node: { [name: string]: unknown }, name: string): unknown {
  return hasOwn.call(node, name) ? node[name] : undefined;
}

function needString(node: { [name: string]: unknown }, name: string): string {
  const value = member(node, name);
  if (typeof value !== 'string') throw badView();
  return value;
}

function needObject(value: unknown): { [name: string]: unknown } {
  if (!isObject(value)) throw badView();
  return value;
}

function needList(value: unknown): unknown[] {
  if (!Array.isArray(value)) throw badView();
  return value;
}

function bindAction(run: Run, ctx: Context, action: unknown): BoundAction | null {
  const a = needObject(action);
  switch (needString(a, 'type')) {
    case 'select':
      return {
        type: 'select',
        value: formatPointer([...ctx.path, ...pointerCached(run, needString(a, 'value'))]),
      };
    case 'open_url':
      return { type: 'open_url', url: pointerText(run, ctx, needString(a, 'url')) };
    case 'copy':
      return { type: 'copy', value: bindText(run, ctx, needString(a, 'value')) };
    case 'set_state':
      return {
        type: 'set_state',
        key: needString(a, 'key'),
        value: bindText(run, ctx, needString(a, 'value')),
      };
    case 'refresh':
      return { type: 'refresh' };
    case 'emit': {
      const payload = member(a, 'payload');
      const value = typeof payload === 'string' ? walk(ctx.value, pointerCached(run, payload)) : payload;
      if (!isObject(value)) return null;
      let bound = run.emitPayloads.get(value);
      if (bound === undefined) {
        // Every item can share the same detached literal without copying it per row.
        const json = serializeEmitPayload(value);
        bound = json === null ? null : JSON.parse(json) as EmitPayload;
        run.emitPayloads.set(value, bound);
      }
      return bound === null ? null : { type: 'emit', topic: needString(a, 'topic'), payload: bound };
    }
    default:
      throw badView();
  }
}

function bindActions(run: Run, ctx: Context, actions: unknown): BoundAction[] {
  return needList(actions).flatMap((action) => {
    const bound = bindAction(run, ctx, action);
    return bound === null ? [] : [bound];
  });
}

function bindVisibility(run: Run, ctx: Context, value: unknown): BoundVisibility {
  const v = needObject(value);
  const threshold = member(v, 'threshold');
  const dwell = member(v, 'dwell_ms');
  return {
    do: bindActions(run, ctx, member(v, 'do')),
    threshold: typeof threshold === 'number' ? threshold : DEFAULT_THRESHOLD,
    dwell_ms: typeof dwell === 'number' ? dwell : DEFAULT_DWELL_MS,
  };
}

function bindOn(run: Run, ctx: Context, on: unknown): BoundOn | undefined {
  if (on === undefined) return undefined;
  const triggers = needObject(on);
  const out: BoundOn = {};
  for (const trigger of Object.keys(triggers).sort()) {
    const value = triggers[trigger];
    if (trigger === 'click' || trigger === 'double_click' || trigger === 'context_menu') {
      const actions = bindActions(run, ctx, value);
      if (actions.length > 0) out[trigger] = actions;
    }
    else if (trigger === 'appear') out.appear = bindVisibility(run, ctx, value);
    else if (trigger === 'disappear') out.disappear = bindVisibility(run, ctx, value);
    else if (trigger === 'key') {
      const keys = needObject(value);
      const bound: { [name: string]: BoundAction[] } = {};
      for (const name of Object.keys(keys).sort()) {
        const actions = bindActions(run, ctx, keys[name]);
        if (actions.length > 0) bound[name] = actions;
      }
      if (Object.keys(bound).length > 0) out.key = bound;
    } else throw badView();
  }
  return out;
}

function bindTooltip(run: Run, ctx: Context, node: { [name: string]: unknown }): string | undefined {
  if (member(node, 'tooltip') === undefined) return undefined;
  const text = bindText(run, ctx, needString(node, 'tooltip'));
  return text === '' ? undefined : text;
}

function withTooltip<T extends object>(bound: T, tooltip: string | undefined): T {
  if (tooltip !== undefined) (bound as { tooltip?: string }).tooltip = tooltip;
  return bound;
}

function withOn<T extends object>(bound: T, on: BoundOn | undefined): T {
  if (on !== undefined) (bound as { on?: BoundOn }).on = on;
  return bound;
}

/**
 * What the change of a value goes by: the record's value, not its text. So neither another format, nor an age
 * that grew, nor the same instant with another offset is a change. Absent and null are the same.
 */
function markValue(value: unknown, instant: boolean): unknown {
  if (value === undefined || value === null) return null;
  return instant ? parseInstant(value) : value;
}

function bindingMark(run: Run, ctx: Context, text: string): unknown {
  const binding = parseCached(run, text);
  if (binding.kind === 'pointer') return markValue(walk(ctx.value, binding.tokens), false);
  return binding.parts.flatMap((part) => part.kind === 'text' ? [] : [markValue(
    walk(ctx.value, part.tokens),
    part.formatter !== null && (part.formatter.name === 'time' || part.formatter.name === 'relative'),
  )]);
}

function withMark<T extends object>(bound: T, node: { [name: string]: unknown }, value: () => unknown): T {
  if (member(node, 'animate') !== undefined) (bound as { mark?: string }).mark = JSON.stringify(value());
  return bound;
}

function bindChildren(run: Run, ctx: Context, children: unknown): BoundNode[] {
  return needList(children).map((child) => bindNode(run, ctx, child));
}

interface Collected {
  at: string;
  ctx: Context;
}

/** The item contexts of a `list` or a `table`. */
function collect(run: Run, ctx: Context, node: { [name: string]: unknown }): Collected[] {
  const items = member(node, 'items');
  if (items === undefined) {
    if (!ctx.top) throw badView();
    return run.records.map((record, index) => ({
      at: formatPointer([String(index)]),
      ctx: { value: record, path: [String(index)], top: false },
    }));
  }
  if (typeof items !== 'string') throw badView();
  const tokens = pointerCached(run, items);
  const value = walk(ctx.value, tokens);
  if (value === undefined || value === null) return [];
  const base = [...ctx.path, ...tokens];
  if (!Array.isArray(value)) throw stop(base, MESSAGE_LIST);
  return value.map((element: unknown, index) => {
    const path = [...base, String(index)];
    return { at: formatPointer(path), ctx: { value: element, path, top: false } };
  });
}

function pagingOf(node: { [name: string]: unknown }): Paging {
  const paging = member(node, 'paging');
  return paging === undefined ? DEFAULT_PAGING : (needString(node, 'paging') as Paging);
}

function bindEmpty(run: Run, ctx: Context, node: { [name: string]: unknown }): BoundNode | null {
  const empty = member(node, 'empty');
  return empty === undefined ? null : bindNode(run, ctx, empty, true);
}

function bindChips(run: Run, ctx: Context, pointer: string): string[] {
  const tokens = pointerCached(run, pointer);
  const base = [...ctx.path, ...tokens];
  const value = walk(ctx.value, tokens);
  if (value === undefined || value === null) return [];
  if (!Array.isArray(value)) throw stop(base, MESSAGE_LIST);
  const texts: string[] = [];
  value.forEach((element: unknown, index) => {
    if (element !== null) texts.push(scalarText(element, [...base, String(index)]));
  });
  return texts;
}

function bindTime(run: Run, ctx: Context, node: { [name: string]: unknown }): BoundNode {
  const formatValueName = member(node, 'format');
  const format =
    formatValueName === undefined ? DEFAULT_TIME_FORMAT : (needString(node, 'format') as TimeFormat);
  const tokens = pointerCached(run, needString(node, 'value'));
  const path = [...ctx.path, ...tokens];
  const value = walk(ctx.value, tokens);
  let text = '';
  if (value !== undefined && value !== null) {
    const ms = parseInstant(value);
    if (ms === null) throw stop(path, MESSAGE_TIME);
    text =
      format === 'relative'
        ? formatRelative(ms, run)
        : formatInstant(ms, run.inputs.zone, format === 'date');
  }
  const tooltip = bindTooltip(run, ctx, node);
  return withMark(
    withTooltip(withOn({ node: 'time', format, text }, bindOn(run, ctx, member(node, 'on'))), tooltip),
    node, () => markValue(value, true),
  );
}

/** The value at an optional pointer. Absent and null are both `undefined`. */
function diffValue<T>(
  run: Run,
  ctx: Context,
  node: { [name: string]: unknown },
  name: string,
  accepts: (value: unknown) => value is T,
  message: string,
): T | undefined {
  if (member(node, name) === undefined) return undefined;
  const tokens = pointerCached(run, needString(node, name));
  const value = walk(ctx.value, tokens);
  if (value === undefined || value === null) return undefined;
  if (!accepts(value)) throw stop([...ctx.path, ...tokens], message);
  return value;
}

function bindAbout(run: Run, ctx: Context, node: { [name: string]: unknown }): BoundAbout | undefined {
  const about = member(node, 'about');
  if (about === undefined) return undefined;
  const from = needObject(about);
  const text = (name: string) => diffValue(run, ctx, from, name, isText, 'must be a string or null') ?? null;
  return { part: needString(from, 'part') as TextPart, id: text('id'), author: text('author'), url: text('url') };
}

function isText(value: unknown): value is string {
  return typeof value === 'string';
}

function isCount(value: unknown): value is number {
  return Number.isSafeInteger(value) && (value as number) >= 0;
}

type Check<T> = readonly [accepts: (value: unknown) => value is T, message: string];

const isBoolean = (value: unknown): value is boolean => typeof value === 'boolean';
const TEXT: Check<string> = [isText, 'must be a string'];
const FLAG: Check<boolean> = [isBoolean, 'must be true or false'];
const COUNT: Check<number> = [isCount, 'must be a number, 0 or more'];
const isPositive = (value: unknown): value is number => isCount(value) && value > 0;
const LINE: Check<number> = [isPositive, 'must be a line number'];
const HTTPS: Check<string> = [
  (value): value is string => isText(value) && /^https:\/\/[^\s\u0000-\u001f\u007f]+$/.test(value),
  'must be an https URL',
];
const SIDE: Check<'old' | 'new'> = [
  (value): value is 'old' | 'new' => value === 'old' || value === 'new', 'must be old or new',
];

/** A value inside a record's `threads`, with its place for the error a wrong one gives. */
interface Held {
  value: unknown;
  at: readonly string[];
}

function inside(held: Held, name: string): Held {
  if (!isObject(held.value)) throw stop([...held.at], 'must be an object');
  return { value: member(held.value, name), at: [...held.at, name] };
}

function need<T>(held: Held, name: string, [accepts, message]: Check<T>): T {
  const { value, at } = inside(held, name);
  if (!accepts(value)) throw stop([...at], message);
  return value;
}

/** Absent and null are both `undefined`. */
function maybe<T>(held: Held, read: (held: Held) => T): T | undefined {
  return held.value === undefined || held.value === null ? undefined : read(held);
}

function maybeLine(held: Held, name: string): number | undefined {
  return maybe(inside(held, name), () => need(held, name, LINE));
}

function listOf<T>(held: Held, name: string, least: number, most: number, read: (held: Held) => T): T[] {
  const { value, at } = inside(held, name);
  if (!Array.isArray(value) || value.length < least || value.length > most) {
    throw stop([...at], `must be a list of ${least} to ${most} entries`);
  }
  return value.map((entry: unknown, index) => read({ value: entry, at: [...at, String(index)] }));
}

function bindThread(held: Held): BoundThread {
  const thread: BoundThread = {
    id: need(held, 'id', TEXT),
    url: need(held, 'url', HTTPS),
    side: need(held, 'side', SIDE),
    resolved: need(held, 'resolved', FLAG),
    outdated: need(held, 'outdated', FLAG),
    comments: listOf(held, 'comments', 1, 10, (comment) => ({
      author: need(comment, 'author', TEXT),
      created_at: need(comment, 'created_at', TEXT),
      url: need(comment, 'url', HTTPS),
      body_markdown: need(comment, 'body_markdown', TEXT),
      cut: need(comment, 'cut', FLAG),
      hidden: need(comment, 'hidden', FLAG),
    })),
    comments_total: need(held, 'comments_total', [isPositive, 'must be a number, 1 or more']),
  };
  const start = maybeLine(held, 'start');
  const end = maybeLine(held, 'end');
  if (start !== undefined && (end === undefined || start > end)) {
    throw stop([...held.at, 'start'], 'must be a line up to end');
  }
  if (start !== undefined) thread.start = start;
  if (end !== undefined) thread.end = end;
  const lineOf = (line: Held): ThreadLine => ({
    text: need(line, 'text', TEXT),
    changed: need(line, 'changed', FLAG),
    cut: need(line, 'cut', FLAG),
  });
  const was = maybe(inside(held, 'was'), (quote) => {
    const before = maybe(inside(quote, 'before'), () => listOf(quote, 'before', 0, 3, lineOf));
    return {
      start: need(quote, 'start', LINE),
      end: need(quote, 'end', LINE),
      lines: listOf(quote, 'lines', 1, 20, lineOf),
      ...(before === undefined ? {} : { before }),
    };
  });
  if (was !== undefined && was.start > was.end) throw stop([...held.at, 'was', 'start'], 'must be a line up to end');
  if (was !== undefined) thread.was = was;
  return thread;
}

function bindThreads(held: Held): BoundThreads {
  const threads: BoundThreads = {
    items: listOf(held, 'items', 0, 100, bindThread),
    total: need(held, 'total', COUNT),
  };
  const all = maybe(inside(held, 'all'), (counts) => ({
    total: need(counts, 'total', COUNT), loaded: need(counts, 'loaded', COUNT),
  }));
  if (all !== undefined) threads.all = all;
  return threads;
}

function bindDiff(run: Run, ctx: Context, node: { [name: string]: unknown }): BoundNode {
  const tokens = pointerCached(run, needString(node, 'patch'));
  const value = walk(ctx.value, tokens);
  if (value !== undefined && value !== null && typeof value !== 'string') {
    throw stop([...ctx.path, ...tokens], 'must be a string or null');
  }
  const bound: BoundDiff = { node: 'diff', patch: value ?? '' };
  if (member(node, 'truncated') !== undefined
    && walk(ctx.value, pointerCached(run, needString(node, 'truncated'))) === true) {
    bound.truncated = true;
  }
  for (const name of ['path', 'old_path', 'status'] as const) {
    const text = diffValue(run, ctx, node, name, isText, 'must be a string or null');
    if (text !== undefined) bound[name] = text;
  }
  for (const name of ['additions', 'deletions'] as const) {
    const count = diffValue(run, ctx, node, name, isCount, 'must be a number, 0 or more');
    if (count !== undefined) bound[name] = count;
  }
  if (member(node, 'binary') !== undefined
    && walk(ctx.value, pointerCached(run, needString(node, 'binary'))) === true) {
    bound.binary = true;
  }
  if (member(node, 'threads') !== undefined) {
    const at = pointerCached(run, needString(node, 'threads'));
    const threads = maybe({ value: walk(ctx.value, at), at: [...ctx.path, ...at] }, bindThreads);
    if (threads !== undefined) bound.threads = threads;
  }
  const url = diffValue(run, ctx, node, 'url', ...HTTPS);
  if (url !== undefined) bound.url = url;
  const tooltip = bindTooltip(run, ctx, node);
  return withTooltip(withOn(bound, bindOn(run, ctx, member(node, 'on'))), tooltip);
}

/** The daemon resolves the Ref itself. Only the original slot of a supported entry leaves the binder. */
function bindRelatedRef(run: Run, ctx: Context): RelatedRefLocator | false | undefined {
  const path = ctx.path;
  if (path[0] !== '0' || path[path.length - 2] !== 'links') return undefined;
  const list = path.length === 3 ? 'detail'
    : path.length === 4 && (path[1] === 'issue' || path[1] === 'pull_request') ? 'record'
    : undefined;
  const index = Number(path[path.length - 1]);
  if (list === undefined || !Number.isInteger(index) || index < 0 || index > 31
    || walk(run.records, path) !== ctx.value || !isObject(ctx.value)) return undefined;

  const ref = member(ctx.value, 'ref');
  if (ref === undefined || ref === null) return undefined;
  if (!isObject(ref) || Object.keys(ref).length !== 4
    || !['backend', 'site', 'scope', 'id'].every((key) => {
      const value = member(ref, key);
      return typeof value === 'string' && value.length > 0;
    })) return false;
  const kind = member(ctx.value, 'type');
  const backend = member(ref, 'backend');
  const site = member(ref, 'site');
  if (kind !== 'issue' && kind !== 'pull_request') return false;
  const supported = backend === 'github' ? site === 'github.com'
    : kind === 'issue' && (backend === 'jira' || (backend === 'linear' && site === 'linear.app'));
  return supported ? { list, index } : false;
}

function bindLink(run: Run, ctx: Context, node: { [name: string]: unknown }): BoundNode {
  // By its label: a new address behind the same words is nothing to see.
  const marked = (link: BoundLink) =>
    withMark(link, node, () => link.label === '' ? null : bindingMark(run, ctx, needString(node, 'label')));
  const label = () => bindText(run, ctx, needString(node, 'label'));
  let bound: BoundLink;
  if (member(node, 'related_ref') === true) {
    const related = bindRelatedRef(run, ctx);
    if (related === undefined) return marked({ node: 'link', label: '' });
    bound = { node: 'link', label: label(), related_ref: related };
  } else if (member(node, 'optional') === true) {
    const url = walk(ctx.value, pointerCached(run, needString(node, 'url')));
    if (typeof url !== 'string' || url === '') return marked({ node: 'link', label: '' });
    bound = { node: 'link', label: label(), url, optional: true };
  } else {
    bound = { node: 'link', label: label(), url: pointerText(run, ctx, needString(node, 'url')) };
  }
  return marked(withTooltip(bound, bindTooltip(run, ctx, node)));
}

function bindNode(run: Run, ctx: Context, view: unknown, isEmpty = false): BoundNode {
  const node = needObject(view);
  const kind = needString(node, 'node');
  if (!isEmpty && ctx.top && run.records.length === 0) {
    const empty = bindEmpty(run, ctx, node);
    if (empty !== null) return empty;
  }
  switch (kind) {
    case 'stack':
    case 'row': {
      const tooltip = bindTooltip(run, ctx, node);
      const on = bindOn(run, ctx, member(node, 'on'));
      return withTooltip(
        withOn({ node: kind, children: bindChildren(run, ctx, member(node, 'children')) }, on),
        tooltip,
      );
    }
    case 'section': {
      const title = bindText(run, ctx, needString(node, 'title'));
      const tooltip = bindTooltip(run, ctx, node);
      const on = bindOn(run, ctx, member(node, 'on'));
      const collapsible = member(node, 'collapsible');
      return withTooltip(
        withOn(
          {
            node: 'section',
            title,
            collapsible: typeof collapsible === 'boolean' ? collapsible : DEFAULT_COLLAPSIBLE,
            children: bindChildren(run, ctx, member(node, 'children')),
          },
          on,
        ),
        tooltip,
      );
    }
    case 'empty':
      return withTooltip(
        { node: 'empty', text: needString(node, 'text') },
        bindTooltip(run, ctx, node),
      );
    case 'list': {
      const collected = collect(run, ctx, node);
      if (collected.length === 0) {
        const empty = bindEmpty(run, ctx, node);
        if (empty !== null) return empty;
      }
      const tooltip = bindTooltip(run, ctx, node);
      const template = member(node, 'item');
      const on = member(node, 'on');
      return withTooltip(
        {
          node: 'list',
          paging: pagingOf(node),
          items: collected.map((entry) => {
            const item = bindNode(run, entry.ctx, template);
            return withOn({ at: entry.at, item }, bindOn(run, entry.ctx, on));
          }),
        },
        tooltip,
      );
    }
    case 'table': {
      const collected = collect(run, ctx, node);
      if (collected.length === 0) {
        const empty = bindEmpty(run, ctx, node);
        if (empty !== null) return empty;
      }
      const tooltip = bindTooltip(run, ctx, node);
      const columns = needList(member(node, 'columns')).map(needObject);
      const on = member(node, 'on');
      return withTooltip(
        {
          node: 'table',
          paging: pagingOf(node),
          columns: columns.map((column) => {
            const bound: BoundColumn = {
              label: needString(column, 'label'),
              filter: member(column, 'filter') === true ? true : DEFAULT_FILTER,
            };
            const sort = member(column, 'sort');
            if (sort !== undefined) bound.sort = needString(column, 'sort');
            return bound;
          }),
          rows: collected.map((entry) => {
            const cells = columns.map((column) => bindNode(run, entry.ctx, member(column, 'cell')));
            return withOn({ at: entry.at, cells }, bindOn(run, entry.ctx, on));
          }),
        },
        tooltip,
      );
    }
    case 'fields': {
      const tooltip = bindTooltip(run, ctx, node);
      const on = bindOn(run, ctx, member(node, 'on'));
      const fields = needList(member(node, 'fields')).map((field) => {
        const f = needObject(field);
        return { label: needString(f, 'label'), value: bindNode(run, ctx, member(f, 'value')) };
      });
      return withTooltip(withOn({ node: 'fields', fields }, on), tooltip);
    }
    case 'markdown': {
      const text = bindText(run, ctx, needString(node, 'value'));
      const tooltip = bindTooltip(run, ctx, node);
      const about = bindAbout(run, ctx, node);
      return withTooltip(withOn({ node: 'markdown', text, ...(about === undefined ? {} : { about }) }, bindOn(run, ctx, member(node, 'on'))), tooltip);
    }
    case 'diff':
      return bindDiff(run, ctx, node);
    case 'text': {
      const text = bindText(run, ctx, needString(node, 'value'));
      const tone = member(node, 'tone');
      const tooltip = bindTooltip(run, ctx, node);
      return withMark(withTooltip(
        withOn(
          { node: 'text', text, tone: tone === undefined ? DEFAULT_TONE : (needString(node, 'tone') as Tone) },
          bindOn(run, ctx, member(node, 'on')),
        ),
        tooltip,
      ), node, () => bindingMark(run, ctx, needString(node, 'value')));
    }
    case 'badge': {
      const text = bindText(run, ctx, needString(node, 'value'));
      const tones = member(node, 'tones');
      const fallback = member(node, 'tone');
      let tone: Tone = fallback === undefined ? DEFAULT_TONE : (needString(node, 'tone') as Tone);
      if (tones !== undefined) {
        const table = needObject(tones);
        if (hasOwn.call(table, text)) tone = table[text] as Tone;
      }
      const tooltip = bindTooltip(run, ctx, node);
      return withMark(
        withTooltip(withOn({ node: 'badge', text, tone }, bindOn(run, ctx, member(node, 'on'))), tooltip),
        node, () => bindingMark(run, ctx, needString(node, 'value')),
      );
    }
    case 'chips': {
      const texts = bindChips(run, ctx, needString(node, 'value'));
      const tooltip = bindTooltip(run, ctx, node);
      return withMark(
        withTooltip(withOn({ node: 'chips', texts }, bindOn(run, ctx, member(node, 'on'))), tooltip),
        node, () => texts,
      );
    }
    case 'time':
      return bindTime(run, ctx, node);
    case 'link':
      return bindLink(run, ctx, node);
    default:
      throw badView();
  }
}

/**
 * Binds a checked view to a result's records. The first binder error comes back in `errors`; bad
 * inputs and a view the check would refuse throw, since they are programmer errors.
 */
export function bindView(view: unknown, records: readonly unknown[], inputs: BindInputs): BindResult;
export function bindView(
  view: unknown, records: readonly unknown[], inputs: BindInputs, observeRelative: true,
): ObservedBindResult;
export function bindView(
  view: unknown, records: readonly unknown[], inputs: BindInputs, observeRelative = false,
): BindResult | ObservedBindResult {
  if (!Array.isArray(records)) throw new TypeError('records must be an array');
  if (typeof inputs.now_ms !== 'number' || !isFinite(inputs.now_ms)) {
    throw new RangeError('now_ms must be a finite number');
  }
  if (typeof inputs.zone !== 'function') zoneOffset(inputs.zone, 0);
  const run: Run = {
    records, inputs, bindings: new Map(), pointers: new Map(), emitPayloads: new WeakMap(),
    relativeUntilMs: observeRelative ? null : undefined,
  };
  const top: Context = { value: records[0], path: ['0'], top: true };
  try {
    const tree = isObject(view) && Object.keys(view).length === 0 ? null : bindNode(run, top, view);
    return observeRelative ? { ok: true, tree, relativeUntilMs: run.relativeUntilMs ?? null } : { ok: true, tree };
  } catch (error) {
    const found = error instanceof Error ? stops.get(error) : undefined;
    if (found === undefined) throw error;
    return { ok: false, errors: [found] };
  }
}
