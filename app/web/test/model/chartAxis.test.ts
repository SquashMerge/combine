import { describe, expect, it } from 'vitest';
import { shareOf, timeLabels, valueAxis } from '../../src/model/chartAxis';

const labels = (...values: number[]) => valueAxis(values).ticks.map(({ label }) => label);

describe('the value axis', () => {
  it.each([
    ['a percentage under 60', [19.11, 57.34], ['0', '20', '40', '60']],
    ['a round highest value', [100], ['0', '20', '40', '60', '80', '100']],
    ['small numbers', [0.004], ['0', '0.001', '0.002', '0.003', '0.004']],
    ['tenths, without what a computer adds to them', [0.3], ['0', '0.1', '0.2', '0.3']],
    ['one decimal in every label', [2.4], ['0', '0.5', '1.0', '1.5', '2.0', '2.5']],
    ['nothing but zero', [0, 0], ['0', '0.2', '0.4', '0.6', '0.8', '1.0']],
    ['values on both sides of zero', [-10, 20], ['-10', '0', '10', '20']],
    ['ends that aren\'t round', [-3, 94], ['-20', '0', '20', '40', '60', '80', '100']],
    ['only negative values: zero is there too', [-42, -7], ['-50', '-40', '-30', '-20', '-10', '0']],
    ['thousands', [48_200], ['0', '10,000', '20,000', '30,000', '40,000', '50,000']],
    ['millions', [2_500_000], ['0', '0.5M', '1.0M', '1.5M', '2.0M', '2.5M']],
    ['billions', [7.2e9], ['0', '2B', '4B', '6B', '8B']],
    ['very small numbers', [0.00004], ['0', '1e-5', '2e-5', '3e-5', '4e-5']],
    ['very large numbers', [4e18], ['0', '1e18', '2e18', '3e18', '4e18']],
    ['a half in an exponent', [-2.4e18], ['-2.5e18', '-2e18', '-1.5e18', '-1e18', '-5e17', '0']],
  ])('%s', (_name, values, expected) => {
    expect(labels(...values)).toEqual(expected);
  });

  it('holds zero and every value, with 3 to 7 lines, whatever the size', () => {
    for (let exponent = -20; exponent <= 20; exponent += 1) {
      for (let part = 1; part < 10; part += 0.37) {
        const value = part * 10 ** exponent;
        for (const values of [[value], [-value], [-value / 3, value]]) {
          const { low, high, ticks } = valueAxis(values);
          const slack = (high - low) * 1e-6;
          expect(low).toBeLessThanOrEqual(Math.min(0, ...values) + slack);
          expect(high).toBeGreaterThanOrEqual(Math.max(0, ...values) - slack);
          expect(ticks.some((tick) => tick.value === 0)).toBe(true);
          expect(ticks.length).toBeGreaterThanOrEqual(3);
          expect(ticks.length).toBeLessThanOrEqual(7);
          expect(new Set(ticks.map(({ label }) => label)).size).toBe(ticks.length);
        }
      }
    }
  });

  it('gives numbers for the largest and the smallest there are', () => {
    const { MAX_VALUE: most, MIN_VALUE: least } = Number;
    for (const values of [
      [most], [-most], [-most, most], [-8e307, 8e307], [least], [-least], [-1e-301], [-1e-301, 1e-301], [],
    ]) {
      const axis = valueAxis(values);
      const { low, high, ticks } = axis;
      for (const value of values) {
        expect(value >= low && value <= high).toBe(true);
        expect(shareOf(value, axis)).toBeGreaterThanOrEqual(0);
        expect(shareOf(value, axis)).toBeLessThanOrEqual(1);
      }
      expect([shareOf(low, axis), shareOf(high, axis)]).toEqual([0, 1]);
      expect(Number.isFinite(low) && Number.isFinite(high) && high > low).toBe(true);
      expect(ticks.every(({ value }) => Number.isFinite(value))).toBe(true);
    }
  });
});

describe('a declared range', () => {
  const axis = (range: [number, number], values: number[], bars = false) => {
    const { low, high, ticks } = valueAxis(values, { min: range[0], max: range[1] }, bars);
    return [low, high, ticks.map(({ label }) => label)];
  };
  it('is shown exactly, with lines at the round numbers in it', () => {
    expect(axis([0, 100], [3])).toEqual([0, 100, ['0', '20', '40', '60', '80', '100']]);
    expect(axis([0, 64], [3])).toEqual([0, 64, ['0', '20', '40', '60']]);
    expect(axis([30, 90], [50])).toEqual([30, 90, ['40', '60', '80']]);
    expect(axis([0, 64], [])).toEqual([0, 64, ['0', '20', '40', '60']]);
  });
  it('gives way to a value outside it, at that end alone', () => {
    expect(axis([0, 64], [70])).toEqual([0, 80, ['0', '20', '40', '60', '80']]);
    expect(axis([0, 64], [-3])).toEqual([-20, 64, ['-20', '0', '20', '40', '60']]);
  });
  it('holds zero under bars', () => {
    expect(axis([40, 60], [50], true)).toEqual([0, 60, ['0', '20', '40', '60']]);
    expect(axis([-60, -40], [-50], true)).toEqual([-60, 0, ['-60', '-40', '-20', '0']]);
  });
});

const NOW = Date.parse('2026-12-30T19:30:00Z');
const NEW_YORK = () => -300;
const INDIA = () => 330;
const points = (...times: string[]) => times.map((x) => ({ x, t: Date.parse(x) }));
const texts = (zone: (ms: number) => number, ...times: string[]) =>
  timeLabels(points(...times), NOW, zone).map(({ text }) => text);

/** New York around the end of summer time in 2026: 01:59 is followed by 01:00. */
const AUTUMN = (ms: number) => (ms < Date.parse('2026-11-01T06:00:00Z') ? -240 : -300);

describe('the labels of a time axis', () => {
  it('shows only the time for a part of the reader\'s today', () => {
    expect(texts(NEW_YORK, '2026-12-30T19:05:00Z', '2026-12-30T19:10:00Z')).toEqual(['14:05', '14:10']);
    expect(texts(INDIA, '2026-12-30T19:05:00Z', '2026-12-30T19:10:00Z')).toEqual(['00:35', '00:40']);
  });

  it('goes by the instant, not by the offset the time was given with', () => {
    expect(texts(NEW_YORK, '2026-12-30T20:05:00+01:00', '2026-12-30T14:10:00-05:00')).toEqual(['14:05', '14:10']);
  });

  it('names a day that isn\'t today once', () => {
    expect(texts(NEW_YORK, '2026-12-29T19:05:00Z', '2026-12-29T19:10:00Z')).toEqual(['2026-12-29 14:05', '14:10']);
  });

  it('gives both dates when the ends are on different days of the reader', () => {
    expect(texts(NEW_YORK, '2026-12-30T04:50:00Z', '2026-12-30T05:10:00Z'))
      .toEqual(['2026-12-29 23:50', '2026-12-30 00:10']);
    // The same two instants are on one day further east.
    expect(texts(INDIA, '2026-12-30T04:50:00Z', '2026-12-30T05:10:00Z')).toEqual(['2026-12-30 10:20', '10:40']);
    expect(texts(() => 0, '2025-12-31T23:00:00Z', '2026-01-01T01:00:00Z'))
      .toEqual(['2025-12-31 23:00', '2026-01-01 01:00']);
  });

  it('shows seconds under two minutes', () => {
    expect(texts(NEW_YORK, '2026-12-30T19:05:01Z', '2026-12-30T19:06:59Z')).toEqual(['14:05:01', '14:06:59']);
    expect(texts(NEW_YORK, '2026-12-30T19:05:00Z', '2026-12-30T19:07:00Z')).toEqual(['14:05', '14:07']);
  });

  it('has one label for one instant and none for no points', () => {
    expect(texts(NEW_YORK, '2026-12-30T19:05:01Z', '2026-12-30T19:05:01Z')).toEqual(['14:05:01']);
    expect(texts(NEW_YORK)).toEqual([]);
  });

  it('takes the earliest and the latest, in whatever order they come', () => {
    expect(texts(NEW_YORK, '2026-12-30T19:10:00Z', '2026-12-30T19:20:00Z', '2026-12-30T19:05:00Z'))
      .toEqual(['14:05', '14:20']);
  });

  it('uses the offset each end has when the clocks change between them', () => {
    expect(texts(AUTUMN, '2026-11-01T05:30:00Z', '2026-11-01T07:30:00Z')).toEqual(['2026-11-01 01:30', '02:30']);
  });

  it('adds the offsets where the later end reads the same or earlier', () => {
    expect(texts(AUTUMN, '2026-11-01T05:50:00Z', '2026-11-01T06:10:00Z'))
      .toEqual(['2026-11-01 01:50 UTC-04:00', '01:10 UTC-05:00']);
    expect(texts(AUTUMN, '2026-11-01T05:30:00Z', '2026-11-01T06:30:00Z'))
      .toEqual(['2026-11-01 01:30 UTC-04:00', '01:30 UTC-05:00']);
    expect(texts(AUTUMN, '2026-11-01T05:59:30Z', '2026-11-01T06:00:30Z'))
      .toEqual(['2026-11-01 01:59:30 UTC-04:00', '01:00:30 UTC-05:00']);
    // Clocks that go back at midnight, to the day before.
    const atMidnight = (ms: number) => (ms < Date.parse('2026-11-01T04:00:00Z') ? -240 : -300);
    expect(texts(atMidnight, '2026-11-01T03:50:00Z', '2026-11-01T04:10:00Z')).toEqual(['2026-10-31 23:50 UTC-04:00', '23:10 UTC-05:00']);
  });

  it('shows milliseconds for ends within a second', () => {
    expect(texts(NEW_YORK, '2026-12-30T19:05:01.200Z', '2026-12-30T19:05:01.700Z')).toEqual(['14:05:01.200', '14:05:01.700']);
  });

  it('shows times for midnights in several offsets, where a later day can come first', () => {
    expect(texts(NEW_YORK, '2026-12-02T00:00:00+14:00', '2026-12-01T00:00:00-12:00'))
      .toEqual(['2026-12-01 05:00', '07:00']);
    // One offset, however it is written.
    expect(texts(NEW_YORK, '2026-12-01T00:00:00Z', '2026-12-02T00:00:00+00:00', '2026-12-03T00:00:00-00:00'))
      .toEqual(['2026-12-01', '2026-12-03']);
  });

  it('keeps the days of points that stand for days', () => {
    expect(texts(NEW_YORK, '2026-12-01T00:00:00Z', '2026-12-02T00:00:00.000Z', '2026-12-30T00:00:00Z'))
      .toEqual(['2026-12-01', '2026-12-30']);
    expect(texts(INDIA, '2026-12-01T00:00:00-05:00', '2026-12-30T00:00:00-05:00')).toEqual(['2026-12-01', '2026-12-30']);
    // One point at another time of day, and they are times again.
    expect(texts(NEW_YORK, '2026-12-01T00:00:00Z', '2026-12-30T12:00:00Z'))
      .toEqual(['2026-11-30 19:00', '2026-12-30 07:00']);
  });

  it('tells the whole time, the zone and the time as given on hover', () => {
    const [first] = timeLabels(points('2026-12-30T19:05:07Z', '2026-12-30T19:30:00Z'), NOW, NEW_YORK);
    expect(first?.title).toBe('2026-12-30 14:05:07 UTC-05:00, given as 2026-12-30T19:05:07Z');
    const [east] = timeLabels(points('2026-12-30T19:05:07Z'), NOW, INDIA);
    expect(east?.title).toBe('2026-12-31 00:35:07 UTC+05:30, given as 2026-12-30T19:05:07Z');
  });
});
