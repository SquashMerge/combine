import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { afterEach, describe, expect, it } from 'vitest';
import { LogPause } from '../../src/model/logPause';
import { LogRetention, recordBytes, utf8Length } from '../../src/model/logRetention';
import { parsePanelsChanged } from '../../src/model/panels';
import type { JsonObject } from '../../src/model/records';
import { renderRecords } from '../../src/renderers/records/render';

/**
 * Written by app/src-tauri/tests/log_retention_fixture.rs from a real `combined` stream ring: the
 * app's lengths of each append's records and of the pulled result, one record as the daemon wrote
 * it, and how many records the ring kept.
 */
interface Fixture {
  lines: number;
  batch: number;
  textBytes: number;
  extLogs: number;
  at: string;
  sampleRecord: string;
  appendRecordBytes: number[][];
  result: { recordBytes: number[]; envelopeBytes: number; bytes: number };
  ringKept: number;
}

const fixture = JSON.parse(
  readFileSync(resolve(import.meta.dirname, '..', 'fixtures', 'log-retention-numeric.json'), 'utf8'),
) as Fixture;

/** Line `n`'s record as the webview gets it: its numbers are JavaScript's now. */
function record(n: number): JsonObject {
  return {
    at: fixture.at,
    text: `line ${n} `.padEnd(fixture.textBytes, 'x'),
    ext: { logs: Array.from({ length: fixture.extLogs }, () => 1e20) },
  };
}

/** The `append` events the app emits for the ring's appends, with or without its lengths. */
function appendEvents(withBytes = true): unknown[] {
  return fixture.appendRecordBytes.map((bytes, b) => ({
    kind: 'append', nativeSession: '1',
    hostId: 'host-1',
    space: '/work',
    panel: 'log',
    resultId: '7',
    fromSeq: String(b * fixture.batch),
    records: Array.from({ length: fixture.batch }, (_, i) => record(b * fixture.batch + i)),
    ...(withBytes ? { recordBytes: bytes } : {}),
    linesDropped: '0',
  }));
}

function appendedRecords(event: unknown): JsonObject[] {
  const parsed = parsePanelsChanged(event);
  if (parsed.kind !== 'append') throw new Error('not an append');
  return parsed.records;
}

/** The base the stream started from: the ring's text of no records. */
async function drawBase(pause: LogPause<DocumentFragment>): Promise<HTMLElement> {
  const event = parsePanelsChanged({
    kind: 'result', nativeSession: '1',
    hostId: 'host-1',
    request: '1',
    result: {
      space: '/work',
      panel: 'log',
      resultId: '7',
      descriptorHash: 'ab'.repeat(32),
      kindHash: null,
      descriptor: { record_type: 'combine/log@1' },
      result: { type: 'combine/log@1', records: [] },
      recordBytes: [],
      envelopeBytes: '{"type":"combine/log@1","records":[]}'.length,
      appended: '0',
      linesDropped: '0',
    },
  });
  if (event.kind !== 'result') throw new Error('not a result');
  const outcome = await renderRecords(event.result.descriptor, event.result.result, {
    onOpen: () => undefined,
    nowMs: 0,
    logPause: pause,
  });
  if (!outcome.ok) throw new Error(outcome.error.message);
  pause.stamp(outcome.fragment, { resultId: 7, appended: 0 });
  pause.arrive(outcome.fragment);
  const root = document.createElement('div');
  root.append(outcome.fragment);
  document.body.append(root);
  return root;
}

function rows(root: HTMLElement): string[] {
  return [...root.querySelectorAll('[role="log"] .records-log-text')].map((row) => row.textContent ?? '');
}

/** The ring's tail: the texts of the newest `ringKept` lines. */
const ringTail = Array.from({ length: fixture.ringKept }, (_, i) => record(fixture.lines - fixture.ringKept + i).text);

afterEach(() => {
  document.body.replaceChildren();
});

describe('log retention against the daemon ring', () => {
  it('has the daemon spell its numbers otherwise than JavaScript', () => {
    const sample = JSON.parse(fixture.sampleRecord) as unknown;
    expect(sample).toEqual(record(0));
    expect(fixture.sampleRecord).toContain('1e+20');
    expect(utf8Length(fixture.sampleRecord)).toBe(fixture.appendRecordBytes[0]?.[0]);
    expect(recordBytes(record(0))).not.toBe(fixture.appendRecordBytes[0]?.[0]);
  });

  it('parses the pulled result with the ring\'s own byte count', () => {
    const records = ringTail.map((_, i) => record(fixture.lines - fixture.ringKept + i));
    const event = parsePanelsChanged({
      kind: 'result', nativeSession: '1',
      hostId: 'host-1',
      request: '2',
      result: {
        space: '/work',
        panel: 'log',
        resultId: '7',
        descriptorHash: 'ab'.repeat(32),
        kindHash: null,
        descriptor: { record_type: 'combine/log@1' },
        result: { type: 'combine/log@1', records },
        recordBytes: fixture.result.recordBytes,
        envelopeBytes: fixture.result.envelopeBytes,
        appended: String(fixture.lines),
        linesDropped: '0',
      },
    });
    if (event.kind !== 'result') throw new Error('not a result');
    const result = event.result.result;
    expect(result.envelopeBytes).toBe(fixture.result.envelopeBytes);
    const retention = new LogRetention(result.envelopeBytes, result.records.map(recordBytes));
    expect(retention.count).toBe(fixture.ringKept);
    expect(retention.textBytes).toBe(fixture.result.bytes);
    expect(retention.push([])).toBe(0);
  });

  it('keeps exactly the ring\'s records live', async () => {
    const pause = new LogPause<DocumentFragment>();
    const root = await drawBase(pause);
    for (const event of appendEvents()) pause.append(7, appendedRecords(event));
    expect(rows(root)).toHaveLength(fixture.ringKept);
    expect(rows(root)).toEqual(ringTail);
  });

  it('keeps exactly the ring\'s records after a paused hold, counting every line', async () => {
    const pause = new LogPause<DocumentFragment>();
    const root = await drawBase(pause);
    const toggle = root.querySelector('.records-log-pause') as HTMLButtonElement;
    toggle.click();
    for (const event of appendEvents()) pause.append(7, appendedRecords(event));
    expect(rows(root)).toHaveLength(0);
    expect(pause.newLines).toBe(fixture.lines);
    toggle.click();
    expect(rows(root)).toEqual(ringTail);
  });

  it('keeps fewer than the ring without the daemon\'s lengths', async () => {
    const pause = new LogPause<DocumentFragment>();
    const root = await drawBase(pause);
    for (const event of appendEvents(false)) pause.append(7, appendedRecords(event));
    expect(rows(root).length).toBeLessThan(fixture.ringKept);
  });
});
