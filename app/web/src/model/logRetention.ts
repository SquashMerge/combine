/**
 * Log retention, counted the way the daemon counts a stream's result (core/streams.rs, `Ring`): its
 * newest 5,000 records and at most 983,040 bytes of result text, the oldest out. The result text is
 * `{"type":"combine/log@1","records":[` and the records' compact JSON joined by commas, then `]` or
 * `],"as_of":<as_of>`, then `,"errors":<errors>` when it has errors, then `}`.
 */

/** The most lines a drawn log keeps; the oldest go first. */
export const LOG_RETENTION_LINES = 5000;

/** The most bytes of result text a drawn log keeps: the loader result cap. */
export const LOG_RETENTION_BYTES = 983_040;

const RESULT_HEAD = '{"type":"combine/log@1","records":[';
const AS_OF_KEY = '],"as_of":';
const ERRORS_KEY = ',"errors":';

/** The bytes of a result text outside its records when it has no `as_of` and no `errors`: the head, `]` and `}`. */
export const BARE_ENVELOPE_BYTES = RESULT_HEAD.length + 2;

/** The UTF-8 length of `text`. A lone surrogate counts 3, as the replacement character would. */
export function utf8Length(text: string): number {
  let bytes = 0;
  for (let i = 0; i < text.length; i++) {
    const c = text.charCodeAt(i);
    if (c < 0x80) bytes += 1;
    else if (c < 0x800) bytes += 2;
    else if (c >= 0xd800 && c <= 0xdbff && i + 1 < text.length) {
      const next = text.charCodeAt(i + 1);
      if (next >= 0xdc00 && next <= 0xdfff) {
        bytes += 4;
        i++;
      } else {
        bytes += 3;
      }
    } else bytes += 3;
  }
  return bytes;
}

/**
 * The bytes the daemon counts for each record object that crossed IPC with them. Numbers reach the
 * webview as JavaScript numbers, which don't keep serde_json's spelling (`1e+20`, `1.0`), so only
 * the app can count them; it sends the lengths beside the records (`recordBytes`).
 */
const daemonBytes = new WeakMap<object, number>();

/**
 * Notes `bytes[i]` as the daemon's length of `records[i]`, raw elements in their order before any
 * are filtered out. Lengths that don't fit the records are ignored. True when they were noted.
 */
export function noteRecordBytes(records: readonly unknown[], bytes: unknown): boolean {
  if (!Array.isArray(bytes) || bytes.length !== records.length) return false;
  if (!bytes.every((n) => Number.isSafeInteger(n) && (n as number) >= 0)) return false;
  records.forEach((record, i) => {
    if (typeof record === 'object' && record !== null) daemonBytes.set(record, bytes[i] as number);
  });
  return true;
}

/**
 * The bytes a record takes in the result text: the daemon's count when it crossed with one, else
 * its compact JSON as JavaScript writes it.
 */
export function recordBytes(record: unknown): number {
  if (typeof record === 'object' && record !== null) {
    const counted = daemonBytes.get(record);
    if (counted !== undefined) return counted;
  }
  return utf8Length(JSON.stringify(record) ?? 'null');
}

/**
 * The bytes of a result text outside its records, for a result parsed from JSON: `as_of` and
 * `errors` count when the envelope has them, whatever their value.
 */
export function envelopeBytes(value: unknown): number {
  let bytes = BARE_ENVELOPE_BYTES;
  if (typeof value !== 'object' || value === null || Array.isArray(value)) return bytes;
  const envelope = value as Record<string, unknown>;
  if (envelope['as_of'] !== undefined) bytes += AS_OF_KEY.length - 1 + recordBytes(envelope['as_of']);
  if (envelope['errors'] !== undefined) bytes += ERRORS_KEY.length + recordBytes(envelope['errors']);
  return bytes;
}

/**
 * The sizes of a log's records, oldest first, and how many of the oldest leave as more join. It
 * keeps the longest newest run of records within both bounds, as a daemon re-pull would show.
 */
export class LogRetention {
  private sizes: number[] = [];
  private start = 0;
  private bytes = 0;

  /** `envelope` is the result text's bytes outside its records; `initial` are sizes already drawn, not trimmed here. */
  constructor(
    private readonly envelope = BARE_ENVELOPE_BYTES,
    initial: readonly number[] = [],
  ) {
    for (const size of initial) {
      this.sizes.push(size);
      this.bytes += size;
    }
  }

  /** Records kept. */
  get count(): number {
    return this.sizes.length - this.start;
  }

  /** The bytes of the result text these records make. */
  get textBytes(): number {
    return this.envelope + this.bytes + Math.max(0, this.count - 1);
  }

  /** Adds records of these sizes, newest last, and returns how many of the oldest leave, the new ones included. */
  push(sizes: readonly number[]): number {
    for (const size of sizes) {
      this.sizes.push(size);
      this.bytes += size;
    }
    let out = 0;
    while (this.count > 0 && (this.count > LOG_RETENTION_LINES || this.textBytes > LOG_RETENTION_BYTES)) {
      this.bytes -= this.sizes[this.start] ?? 0;
      this.start++;
      out++;
    }
    if (this.start > 1024 && this.start * 2 > this.sizes.length) {
      this.sizes = this.sizes.slice(this.start);
      this.start = 0;
    }
    return out;
  }
}
