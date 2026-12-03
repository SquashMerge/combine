import { describe, expect, it } from 'vitest';
import {
  BARE_ENVELOPE_BYTES,
  envelopeBytes,
  LOG_RETENTION_BYTES,
  LOG_RETENTION_LINES,
  LogRetention,
  noteRecordBytes,
  recordBytes,
  utf8Length,
} from '../../src/model/logRetention';
import type { JsonObject } from '../../src/model/records';
import { longLines, repull, resultText } from '../support/logRepull';

const encoder = new TextEncoder();

describe('log retention bytes', () => {
  it.each(['plain', 'é', '€ and ✓', '𝄞 clef', 'tab\tand "quote" \\ \u0001'])('counts %j as UTF-8', (text) => {
    expect(utf8Length(text)).toBe(encoder.encode(text).length);
    expect(recordBytes({ text })).toBe(encoder.encode(JSON.stringify({ text })).length);
  });

  it('counts the envelope as the daemon writes it', () => {
    expect(BARE_ENVELOPE_BYTES).toBe(resultText([]).length);
    expect(envelopeBytes([{ a: 1 }])).toBe(resultText([]).length);
    const envelope = { as_of: '2026-12-01T09:00:00Z', errors: [{ source: 's', code: 'c', message: 'ü' }] };
    expect(envelopeBytes({ records: [], ...envelope })).toBe(encoder.encode(resultText([], envelope)).length);
    expect(envelopeBytes({ records: [], as_of: null })).toBe(resultText([], { as_of: null }).length);
  });
});

describe('the daemon\'s record lengths', () => {
  it('counts a record by the length it crossed with', () => {
    const records = [{ n: 1e20 }, { n: 1 }];
    expect(noteRecordBytes(records, [11, 7])).toBe(true);
    expect(records.map(recordBytes)).toEqual([11, 7]);
  });

  it.each([[[11]], [[11, -1]], [[11, 1.5]], [['11', 7]], [null], [undefined]])('ignores lengths %j that do not fit', (bytes) => {
    const records = [{ n: 1e20 }, { n: 1 }];
    expect(noteRecordBytes(records, bytes)).toBe(false);
    expect(records.map(recordBytes)).toEqual([27, 7]);
  });
});

describe('LogRetention', () => {
  it('keeps 1,000 lines of 4,096 bytes within 983,040 bytes, as a re-pull would', () => {
    const records = longLines(1000);
    const retention = new LogRetention();
    let kept: JsonObject[] = [];
    for (let i = 0; i < 10; i++) {
      kept.push(...records.slice(i * 100, i * 100 + 100));
      const out = retention.push(records.slice(i * 100, i * 100 + 100).map(recordBytes));
      kept = kept.slice(out);
    }
    expect(kept.length).toBeLessThan(300);
    expect(retention.count).toBe(kept.length);
    expect(retention.textBytes).toBe(encoder.encode(resultText(kept)).length);
    expect(retention.textBytes).toBeLessThanOrEqual(LOG_RETENTION_BYTES);
    expect(kept).toEqual(repull(records));
  });

  it('counts the envelope and the records drawn first', () => {
    const envelope = { as_of: '2026-12-01T09:00:00Z', errors: [{ source: 's', code: 'c', message: 'm'.repeat(2000) }] };
    const base = longLines(200);
    const more = longLines(100, 200);
    const retention = new LogRetention(envelopeBytes({ records: base, ...envelope }), base.map(recordBytes));
    expect(retention.count).toBe(200);
    const out = retention.push(more.map(recordBytes));
    expect([...base, ...more].slice(out)).toEqual(repull([...base, ...more], envelope));
  });

  it('keeps 5,000 short lines', () => {
    const retention = new LogRetention();
    const out = retention.push(Array.from({ length: 5003 }, () => 20));
    expect(out).toBe(3);
    expect(retention.count).toBe(LOG_RETENTION_LINES);
  });
});
