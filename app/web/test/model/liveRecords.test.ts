import { describe, expect, it } from 'vitest';
import type { DecimalU64 } from '../../src/model/ids';
import {
  type Append, type LiveRecords, hasGap, heardOf, liveRecords, pulledAgain, taken, withoutResult,
} from '../../src/model/liveRecords';

const n = (value: number) => String(value) as DecimalU64;
const points = (from: number, count: number) => Array.from({ length: count }, (_, i) => ({ y: from + i }));
const ys = ({ records }: LiveRecords) => records.map(({ y }) => y);
const pulled = (count: number, appended: number, stream?: { live?: boolean; skipped?: number; updatedMs?: number | null }) => ({
  records: points(appended - count, count), appended: n(appended), linesDropped: n(0),
  ...(stream === undefined ? {} : {
    stream: { live: stream.live ?? true, pointsSkipped: n(stream.skipped ?? 0), updatedMs: stream.updatedMs ?? null },
  }),
});
const append = (from: number, count: number, more: Partial<Append> = {}): Append =>
  ({ fromSeq: n(from), records: points(from, count), linesDropped: n(0), ...more });

describe('points added to a chart', () => {
  const held = liveRecords(pulled(3, 3, {}));

  it('go at the end, and then the oldest go until as many are left as the daemon keeps', () => {
    const next = taken(held, append(3, 2, { kept: n(4), updatedMs: 9 }));
    expect(ys(next)).toEqual([1, 2, 3, 4]);
    expect(next).toMatchObject({ count: 5n, heard: 5n, short: false, updatedMs: 9 });
  });

  it('are taken from where the chart is when some are there already', () => {
    expect(ys(taken(held, append(1, 4, { kept: n(5) })))).toEqual([0, 1, 2, 3, 4]);
  });

  it('change nothing, not even the age, when all are older', () => {
    expect(taken(held, append(0, 2, { kept: n(1), updatedMs: 9 }))).toBe(held);
    expect(taken(held, append(0, 3, { kept: n(1), updatedMs: 9 }))).toBe(held);
  });

  it('may be none, to drop old ones or to say that the stream is alive', () => {
    const next = taken(held, append(3, 0, { kept: n(2), updatedMs: 9 }));
    expect(ys(next)).toEqual([1, 2]);
    expect(next.updatedMs).toBe(9);
    const same = taken(held, append(3, 0, { kept: n(3), updatedMs: 9 }));
    expect(same.records).toBe(held.records);
  });

  it('that begin further on leave a gap, which remembers how far the stream is', () => {
    const next = taken(held, append(6, 2, { kept: n(8) }));
    expect(ys(next)).toEqual([0, 1, 2]);
    expect(hasGap(next)).toBe(true);
    const later = pulledAgain(next, pulled(5, 5, {}));
    expect(ys(later)).toEqual([0, 1, 2, 3, 4]);
    expect(hasGap(later)).toBe(true);
    expect(hasGap(pulledAgain(later, pulled(8, 8, {})))).toBe(false);
  });

  it('leave a gap too when fewer are here than the daemon keeps', () => {
    const next = taken(held, append(3, 1, { kept: n(6) }));
    expect(ys(next)).toEqual([0, 1, 2, 3]);
    expect(hasGap(next)).toBe(true);
    expect(hasGap(pulledAgain(next, pulled(6, 6, {})))).toBe(false);
  });

  it('raise the count of dropped lines and never lower it', () => {
    const more = taken(held, append(3, 1, { linesDropped: n(4) }));
    expect(more.standing).toEqual({ live: true, linesDropped: 4n, pointsSkipped: 0n });
    expect(taken(more, append(4, 1, { linesDropped: n(2) })).standing).toBe(more.standing);
  });

  it('count as heard while they wait for a pull', () => {
    expect(hasGap(heardOf(held, append(3, 2)))).toBe(true);
    expect(heardOf(held, append(0, 2))).toBe(held);
  });
});

describe('a pull of the same result', () => {
  it('leaves newer points alone', () => {
    const held = taken(liveRecords(pulled(3, 3, {})), append(3, 2, { kept: n(5), updatedMs: 9 }));
    const next = pulledAgain(held, pulled(4, 4, { updatedMs: 4 }));
    expect(next.records).toBe(held.records);
    expect(next.updatedMs).toBe(9);
  });
});

describe('the records of a table', () => {
  const held = liveRecords(pulled(2, 4, {}));
  const replace = (seq: number) => ({ kind: 'replace' as const, seq: n(seq), records: points(90, 1), updatedMs: 7 });

  it('are replaced by newer ones only', () => {
    expect(taken(held, replace(4))).toBe(held);
    expect(taken(held, replace(3))).toBe(held);
    const next = taken(held, replace(9));
    expect(ys(next)).toEqual([90]);
    expect(next).toMatchObject({ count: 9n, replaced: true, updatedMs: 7 });
    expect(hasGap(next)).toBe(false);
  });
});

describe('where a stream stands', () => {
  const told = (live: boolean, dropped: number, skipped: number) =>
    ({ kind: 'stream_state' as const, live, linesDropped: n(dropped), pointsSkipped: n(skipped) });

  it('changes no record, its counts only grow, and it never comes back to life', () => {
    const held = liveRecords(pulled(2, 2, { skipped: 3 }));
    const next = taken(held, told(false, 4, 1));
    expect(next.records).toBe(held.records);
    expect(next.standing).toEqual({ live: false, linesDropped: 4n, pointsSkipped: 3n });
    expect(taken(next, told(true, 4, 3))).toBe(next);
  });

  it('ends a gap when the stream has ended or the daemon has dropped the result', () => {
    const gap = taken(liveRecords(pulled(2, 2, {})), append(6, 1));
    expect(hasGap(gap)).toBe(true);
    expect(hasGap(taken(gap, told(false, 0, 0)))).toBe(false);
    expect(hasGap(withoutResult(gap))).toBe(false);
    expect(hasGap(taken(withoutResult(gap), append(9, 1)))).toBe(false);
  });

  it('has nothing left of a table\'s base once an update came, also when a pull brought it', () => {
    expect(liveRecords(pulled(2, 0, {}), true).replaced).toBe(false);
    expect(liveRecords(pulled(2, 2, {}), true).replaced).toBe(true);
    expect(pulledAgain(liveRecords(pulled(2, 0, {}), true), pulled(2, 2, {}), true).replaced).toBe(true);
    expect(liveRecords(pulled(2, 2, {})).replaced).toBe(false);
  });

  it('is unknown for a result that no stream feeds', () => {
    expect(liveRecords(pulled(2, 0)).standing).toBeNull();
  });
});
