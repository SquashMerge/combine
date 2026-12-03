import { LOG_RETENTION_BYTES, LOG_RETENTION_LINES } from '../../src/model/logRetention';
import type { JsonObject } from '../../src/model/records';

const encoder = new TextEncoder();

export interface LogEnvelope {
  as_of?: unknown;
  errors?: unknown;
}

/** The daemon's result text for these records (core/streams.rs, `Ring::text`). */
export function resultText(records: readonly unknown[], envelope: LogEnvelope = {}): string {
  let text = `{"type":"combine/log@1","records":[${records.map((r) => JSON.stringify(r)).join(',')}`;
  text += 'as_of' in envelope ? `],"as_of":${JSON.stringify(envelope.as_of)}` : ']';
  if ('errors' in envelope) text += `,"errors":${JSON.stringify(envelope.errors)}`;
  return `${text}}`;
}

/** The UTF-8 bytes of the result text these records make. */
export function resultBytes(records: readonly unknown[], envelope: LogEnvelope = {}): number {
  return encoder.encode(resultText(records, envelope)).length;
}

/**
 * What a daemon re-pull shows of these records: the longest newest run whose result text keeps
 * both bounds, found by building the text itself.
 */
export function repull<T>(records: readonly T[], envelope: LogEnvelope = {}): T[] {
  const fits = (from: number): boolean =>
    records.length - from <= LOG_RETENTION_LINES && resultBytes(records.slice(from), envelope) <= LOG_RETENTION_BYTES;
  let lo = 0;
  let hi = records.length;
  while (lo < hi) {
    const mid = Math.floor((lo + hi) / 2);
    if (fits(mid)) hi = mid;
    else lo = mid + 1;
  }
  return records.slice(lo);
}

/** `n` log records whose texts are 4,096 bytes, numbered from `from`. */
export function longLines(n: number, from = 0): JsonObject[] {
  return Array.from({ length: n }, (_, i) => ({
    at: '2026-12-01T09:00:00Z',
    text: `line ${from + i} `.padEnd(4096, 'x'),
  }));
}
