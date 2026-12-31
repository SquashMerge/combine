import { describe, expect, it } from 'vitest';
import { ChangedValues, MARK_MS, tableValues, type MarkableValue } from '../../src/model/changedValues';
import { parseDescriptor, tableColumns, tableRow, type JsonObject } from '../../src/model/records';
import { rowIdentities } from '../../src/model/tableView';

const S = 1_000;
const one = (value: string, id = 'a'): MarkableValue[] => [{ id, value }];

/** The seconds at which the value changed after standing, of `steps`: a value at a second. */
function flips(steps: readonly (readonly [seconds: number, value: string])[]): number[] {
  const values = new ChangedValues();
  return steps.filter(([seconds, value]) => values.see(one(value), seconds * S).size > 0).map(([seconds]) => seconds);
}

describe('a value that changed', () => {
  it('is marked when it stood for 30 seconds since the app first saw it or it last changed', () => {
    expect(flips([[0, 'ok'], [60, 'down']])).toEqual([60]);
    expect(flips([[0, 'ok'], [30, 'down']])).toEqual([30]);
    expect(flips([[0, 'ok'], [29, 'down']])).toEqual([]);
    // Drawn again in between, without a change.
    expect(flips([[0, 'ok'], [20, 'ok'], [40, 'down']])).toEqual([40]);
    // A table refreshed every minute, which changes each time.
    expect(flips([[0, '1'], [60, '2'], [120, '3']])).toEqual([60, 120]);
  });

  it('is never marked when it changes every second or every ten', () => {
    const every = (step: number) => flips(Array.from({ length: 200 }, (_, i) => [i * step, String(i)] as const));
    expect(every(1)).toEqual([]);
    expect(every(10)).toEqual([]);
  });

  it('marks a flip and not its way back within 30 seconds, and then the next one', () => {
    expect(flips([[0, 'a'], [60, 'b'], [70, 'a'], [110, 'c']])).toEqual([60, 110]);
  });

  it('is new after it was gone, and never marked while two have its place', () => {
    const values = new ChangedValues();
    values.see(one('ok'), 0);
    values.see([], 40 * S);
    expect(values.see(one('down'), 41 * S).size).toBe(0);
    values.see([...one('ok', 'b'), ...one('up', 'b')], 50 * S);
    expect(values.see([...one('down', 'b'), ...one('down', 'b')], 100 * S).size).toBe(0);
  });
});

describe('marks', () => {
  const ids = (n: number) => new Set(Array.from({ length: n }, (_, i) => `v${i}`));

  it('are drawn for 20 at once, and for none of 21', () => {
    const marked = (n: number) => {
      const values = new ChangedValues();
      values.see([...ids(n)].map((id) => ({ id, value: 'x' })), 0);
      values.mark(ids(n), 0);
      return [...ids(n)].filter((id) => values.isMarked(id)).length;
    };
    expect(marked(20)).toBe(20);
    expect(marked(21)).toBe(0);
  });

  it('end two seconds after they began, each at its own time, and with their value', () => {
    const values = new ChangedValues();
    const both = [...one('1', 'a'), ...one('1', 'b')];
    values.see(both, 0);
    values.mark(new Set(['a']), 0);
    values.mark(new Set(['b']), 500);
    expect(values.expire(MARK_MS - 1)).toBe(MARK_MS);
    expect(values.expire(MARK_MS)).toBe(MARK_MS + 500);
    expect([values.isMarked('a'), values.isMarked('b')]).toEqual([false, true]);
    values.see(one('1', 'a'), MARK_MS);
    expect(values.expire(MARK_MS)).toBeNull();
  });
});

describe('the values of a table', () => {
  const columns = [
    { id: 'name', label: 'Name', type: 'text' },
    { id: 'state', label: 'State', type: 'state', highlight: true },
    { id: 'since', label: 'Since', type: 'time', highlight: true },
    { id: 'load', label: 'Load', type: 'number', highlight: false },
  ];
  function of(records: JsonObject[]) {
    const descriptor = parseDescriptor({ record_type: 'combine/row@1', columns })!;
    const drawn = tableColumns(descriptor, records);
    const rows = records.map((record) => tableRow(descriptor, drawn, record));
    return tableValues({
      columns: drawn, rows, keys: rowIdentities(records, rows), nowMs: 0, source: { recordType: 'combine/row@1', records },
    });
  }

  it('are those of the columns that ask for it, in rows with a key', () => {
    const cells = { name: 'web', state: 'Up', since: '2026-12-01T10:00:00Z', load: 4 };
    expect(of([{ key: 'a', cells }, { cells }, { key: 'b' }]).map(({ value }) => JSON.parse(value) as unknown)).toEqual([
      'Up', Date.parse(cells.since), null, null,
    ]);
  });

  it('are the same for one instant written in two ways', () => {
    const at = (since: string) => of([{ key: 'a', cells: { since } }]);
    expect(at('2026-12-01T10:00:00Z')).toEqual(at('2026-12-01T12:00:00+02:00'));
    expect(at('2026-12-01T10:00:00Z')).not.toEqual(at('2026-12-01T10:00:01Z'));
    // No time at all is compared as it is.
    expect(at('soon')).not.toEqual(at('later'));
  });
});
