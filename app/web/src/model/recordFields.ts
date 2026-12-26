/** A record as names and values: what the record sheet says about each, whatever the record's type. */
import { type JsonObject, displayCell } from './records';
import { openableUrl } from './urls';

/** A longer text shows its start. */
export const TEXT_START = 2_000;
/** A longer list or object shows its first entries. */
export const ENTRIES_FIRST = 100;
export const ENTRIES_MORE = 1_000;
/** Objects and lists inside a value are open down to this level, and closed below it. */
export const OPEN_LEVELS = 2;
/** What lies deeper is its JSON text. */
export const MAX_LEVELS = 6;
/** The longest text that is a line of a plain list. */
const LINE_MAX = 200;

const DIFF_TYPE = 'combine/diff@1';
const RFC_3339 = /^\d{4}-\d\d-\d\d[Tt]\d\d:\d\d:\d\d(\.\d+)?([Zz]|[+-]\d\d:\d\d)$/;

export type FieldValue =
  /** What has no text of its own: `null`, `empty list`. */
  | { is: 'word'; text: string }
  | { is: 'number'; text: string }
  /** `size` is there when `text` is only the start of it. `time` is in milliseconds. */
  | { is: 'text'; text: string; size: string | null; url: string | null; time: number | null }
  /** A list whose items are a line each. */
  | { is: 'lines'; items: readonly unknown[] }
  | { is: 'group'; entries: readonly (readonly [name: string, value: unknown])[]; size: string };

const isObject = (value: unknown): value is JsonObject => typeof value === 'object' && value !== null && !Array.isArray(value);
const count = (n: number, one: string): string => `${n.toLocaleString('en-US')} ${one}${n === 1 ? '' : 's'}`;

/** The characters that could reorder or hide text become spaces, as in every cell, but lines stay lines. */
export const displayText = (text: string): string => text.split(/\r\n|\r|\n/).map(displayCell).join('\n');

export function textSize(text: string): string {
  const bytes = new TextEncoder().encode(text).length;
  return bytes < 1_024 ? count(bytes, 'byte') : `${Math.round(bytes / 1_024).toLocaleString('en-US')} KB`;
}

const startOf = (text: string): string => text.slice(0, /[\uD800-\uDBFF]/.test(text.charAt(TEXT_START - 1)) ? TEXT_START - 1 : TEXT_START);

const isLine = (item: unknown): boolean =>
  typeof item === 'number' || (typeof item === 'string' && item !== '' && item.length <= LINE_MAX && !/[\r\n]/.test(item));

/** What a value is drawn as. `whole` is of a long text the user asked for all of. */
export function fieldValue(value: unknown, level: number, whole = false): FieldValue {
  if (typeof value === 'string') {
    if (value === '') return { is: 'word', text: 'empty text' };
    const cut = !whole && value.length > TEXT_START;
    const time = RFC_3339.test(value) ? Date.parse(value) : Number.NaN;
    return {
      is: 'text', text: displayText(cut ? startOf(value) : value), size: value.length > TEXT_START ? textSize(value) : null,
      url: /\s/u.test(value) ? null : openableUrl(value), time: Number.isNaN(time) ? null : time,
    };
  }
  if (Array.isArray(value)) {
    if (value.length === 0) return { is: 'word', text: 'empty list' };
    if (value.every(isLine)) return { is: 'lines', items: value };
  } else if (!isObject(value)) return { is: value === null ? 'word' : 'number', text: String(value) };
  else if (Object.keys(value).length === 0) return { is: 'word', text: 'empty object' };
  if (level > MAX_LEVELS) return fieldValue(JSON.stringify(value), level, whole);
  return Array.isArray(value)
    ? { is: 'group', entries: value.map((item, at) => [String(at + 1), item]), size: count(value.length, 'item') }
    : { is: 'group', entries: Object.entries(value), size: count(Object.keys(value).length, 'field') };
}

/** Whether the panel draws this text itself, so that the sheet only says how long it is. */
export const drawnByPanel = (recordType: string, name: string, value: unknown): value is string =>
  recordType === DIFF_TYPE && name === 'patch' && typeof value === 'string' && value !== '';

/** What a record is called: the first of these it has as a text, else its place in the panel. */
export function recordName(record: JsonObject, index: number): string {
  for (const from of [record, record['issue'], record['pull_request']]) {
    if (!isObject(from)) continue;
    for (const name of ['title', 'name', 'path', 'text', 'key']) {
      const value = from[name];
      const text = typeof value === 'string' ? displayCell(value).trim() : '';
      if (text !== '') return text;
    }
  }
  return `Record ${index + 1}`;
}

/** What tells a record from the others of its panel, besides the panel's own key for it. */
const identity = (record: unknown): string | null => {
  if (!isObject(record)) return null;
  const name = ['ref', 'key', 'path'].find((each) => record[each] !== undefined && record[each] !== null);
  return name === undefined ? null : JSON.stringify([name, record[name]]);
};

/** A record on screen: its place in the panel's records, and the panel's key for it if it has one. */
export interface ShownRecord {
  record: JsonObject;
  index: number;
  key: string | null;
}

export function recordAt(records: readonly unknown[], keys: readonly (string | null)[] | undefined, index: number): ShownRecord | null {
  const record = records[index];
  return isObject(record) ? { record, index, key: keys?.[index] ?? null } : null;
}

/**
 * Where a record is among newer ones, or null when it isn't there or can't be told. It goes by the
 * panel's key, then by a `ref`, `key` or `path` no other record has. Without one, only an equal record
 * in the same place is the same, or an equal one anywhere when `moves`, as a log's lines do.
 */
export function findRecord(
  records: readonly unknown[], keys: readonly (string | null)[] | undefined, shown: ShownRecord, moves = false,
): ShownRecord | null {
  if (records[shown.index] === shown.record) return recordAt(records, keys, shown.index);
  const moved = moves ? records.indexOf(shown.record) : -1;
  if (moved >= 0) return recordAt(records, keys, moved);
  if (shown.key !== null && keys !== undefined) {
    const at = keys.indexOf(shown.key);
    return at < 0 ? null : recordAt(records, keys, at);
  }
  const wanted = identity(shown.record);
  if (wanted !== null) {
    const found = records.flatMap((record, at) => identity(record) === wanted ? [at] : []);
    if (found.length < 2) return found[0] === undefined ? null : recordAt(records, keys, found[0]);
  }
  const text = JSON.stringify(shown.record);
  if (JSON.stringify(records[shown.index]) === text) return recordAt(records, keys, shown.index);
  return moves ? recordAt(records, keys, records.findIndex((record) => JSON.stringify(record) === text)) : null;
}
