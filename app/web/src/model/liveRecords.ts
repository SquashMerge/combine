import type { DecimalU64 } from './ids';
import type { ResultStream } from './panels';
import type { JsonObject } from './records';

/** Points a stream adds to a chart. `kept` is how many are left once the oldest are dropped. */
export interface Append {
  kind?: 'append';
  fromSeq: DecimalU64;
  records: JsonObject[];
  linesDropped: DecimalU64;
  kept?: DecimalU64;
  updatedMs?: number;
}

/** All records of a table or a category chart, in place of those before. */
export interface Replace {
  kind: 'replace';
  seq: DecimalU64;
  records: JsonObject[];
  updatedMs: number;
}

export interface StreamState {
  kind: 'stream_state';
  live: boolean;
  linesDropped: DecimalU64;
  pointsSkipped: DecimalU64;
}

export type StreamMessage = Append | Replace | StreamState;

interface Standing {
  live: boolean;
  linesDropped: bigint;
  pointsSkipped: bigint;
}

/**
 * What the app holds of a chart or a table that a stream updates, under one result ID. The daemon
 * alone decides which points a chart keeps: here they are only added at the end and dropped from
 * the front.
 */
export interface LiveRecords {
  records: readonly JsonObject[];
  /** How many points were taken since the base result, or how often the table was replaced. */
  count: bigint;
  /** The highest count heard of. While it is above `count`, points are missing. */
  heard: bigint;
  /** Fewer points are here than the daemon keeps. */
  short: boolean;
  /** The daemon no longer holds the result, so no pull brings what is missing. */
  gone: boolean;
  /** Whether all records came from the stream, so nothing of the base result is left. */
  replaced: boolean;
  /** Null while nothing tells of a stream. */
  standing: Standing | null;
  /** When the newest line behind the records was read; null when they are the base result's. */
  updatedMs: number | null;
}

const larger = (a: bigint, b: bigint): bigint => (a > b ? a : b);

/** What a pull answered. */
export interface Pulled {
  records: readonly JsonObject[];
  appended: DecimalU64;
  linesDropped: DecimalU64;
  stream?: ResultStream | undefined;
}

/** `whole` says that an update brings all records, as a table's does. */
export function liveRecords({ records, appended, linesDropped, stream }: Pulled, whole = false): LiveRecords {
  const count = BigInt(appended);
  return {
    records,
    count,
    heard: count,
    short: false,
    gone: false,
    replaced: whole && count > 0n,
    standing: stream === undefined ? null
      : { live: stream.live, linesDropped: BigInt(linesDropped), pointsSkipped: BigInt(stream.pointsSkipped) },
    updatedMs: stream?.updatedMs ?? null,
  };
}

/** Counts only grow under one result ID, and a stream that ended doesn't come back. */
function joined(held: Standing | null, told: Standing | null): Standing | null {
  if (held === null || told === null) return held ?? told;
  const next = {
    live: held.live && told.live,
    linesDropped: larger(held.linesDropped, told.linesDropped),
    pointsSkipped: larger(held.pointsSkipped, told.pointsSkipped),
  };
  return next.live === held.live && next.linesDropped === held.linesDropped && next.pointsSkipped === held.pointsSkipped
    ? held : next;
}

/** Joins what a later pull of the same result answered: its records unless they are older. */
export function pulledAgain(held: LiveRecords, pulled: Pulled, whole = false): LiveRecords {
  const next = liveRecords(pulled);
  const standing = joined(held.standing, next.standing);
  if (next.count < held.count) return { ...held, standing };
  return { ...next, heard: larger(held.heard, next.heard), replaced: held.replaced || (whole && next.count > 0n), standing };
}

/** Notes how far the stream is, from a message that can't be taken yet. */
export function heardOf(held: LiveRecords, message: StreamMessage): LiveRecords {
  if (message.kind === 'replace' || message.kind === 'stream_state') return held;
  const heard = BigInt(message.fromSeq) + BigInt(message.records.length);
  return heard > held.heard ? { ...held, heard } : held;
}

/** Takes one message. What doesn't change anything gives back the same object. */
export function taken(held: LiveRecords, message: StreamMessage): LiveRecords {
  if (message.kind === 'stream_state') {
    const standing = joined(held.standing, {
      live: message.live, linesDropped: BigInt(message.linesDropped), pointsSkipped: BigInt(message.pointsSkipped),
    });
    return standing === held.standing ? held : { ...held, standing };
  }
  if (message.kind === 'replace') {
    const count = BigInt(message.seq);
    if (count <= held.count) return held;
    return {
      ...held, records: message.records, count, heard: larger(held.heard, count), short: false, replaced: true,
      updatedMs: message.updatedMs,
    };
  }
  const from = BigInt(message.fromSeq);
  const end = from + BigInt(message.records.length);
  if (from > held.count) return heardOf(held, message);
  // An empty batch where the chart stands says that nothing new came, which is news.
  if (end < held.count || (end === held.count && message.records.length > 0)) return held;
  const added = message.records.slice(Number(held.count - from));
  const all = [...held.records, ...added];
  const kept = message.kept === undefined ? all.length : Number(message.kept);
  return {
    ...held,
    records: added.length === 0 && kept >= all.length ? held.records : all.slice(Math.max(0, all.length - kept)),
    count: end,
    heard: larger(held.heard, end),
    short: all.length < kept,
    standing: held.standing && joined(held.standing, {
      live: true, linesDropped: BigInt(message.linesDropped), pointsSkipped: 0n,
    }),
    updatedMs: message.updatedMs ?? held.updatedMs,
  };
}

/** Whether points are missing that a pull could still bring. */
export function hasGap({ heard, count, short, gone, standing }: LiveRecords): boolean {
  return !gone && standing?.live !== false && (heard > count || short);
}

/** The daemon no longer holds the result: no pull can close a gap, also not one that comes later. */
export function withoutResult(held: LiveRecords): LiveRecords {
  return { ...held, gone: true };
}
