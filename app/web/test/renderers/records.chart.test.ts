import { afterEach, describe, expect, it } from 'vitest';
import { parseDescriptor, parseResult } from '../../src/model/records';
import { renderRecords } from '../../src/renderers/records/render';

const NOW = Date.parse('2026-12-01T12:00:00Z');

/** Draws records into the document, as the data panel does, and returns the mount point. */
async function draw(
  descriptor: unknown,
  result: unknown,
  zone: (ms: number) => number = () => 0,
): Promise<HTMLElement> {
  const parsed = parseDescriptor(descriptor);
  const records = parseResult(result);
  if (parsed === null || records === null) throw new Error('bad fixture');
  const outcome = await renderRecords(parsed, records, { onOpen: () => undefined, nowMs: NOW, zone });
  if (!outcome.ok) throw new Error(outcome.error.message);
  const mount = document.createElement('div');
  mount.append(outcome.fragment);
  document.body.append(mount);
  return mount;
}

afterEach(() => {
  document.body.replaceChildren();
});

const TIME = { record_type: 'combine/series@1', x_axis: 'time' };
const CATEGORY = { record_type: 'combine/series@1', x_axis: 'category' };

const labels = (root: Element) =>
  [...root.querySelectorAll('.records-axis-label')].map((label) => label.textContent);

describe('the chart', () => {
  it('draws a polyline per series on a time axis, by parsed time', async () => {
    const root = await draw(TIME, [
      { series: 'a', x: '2026-12-01T02:00:00Z', y: 20 },
      { series: 'a', x: '2026-12-01T00:00:00Z', y: 10 },
      { series: 'b', x: '2026-12-01T01:00:00Z', y: 5, unit: 'ms' },
    ]);
    const lines = root.querySelectorAll('svg polyline');
    expect(lines).toHaveLength(2);
    expect(root.querySelectorAll('svg rect')).toHaveLength(0);
    const first = (lines[0]?.getAttribute('points') ?? '').split(' ');
    expect(first).toHaveLength(2);
    expect(Number(first[0]?.split(',')[0])).toBeLessThan(Number(first[1]?.split(',')[0]));
    expect(lines[0]?.getAttribute('class')).toContain('records-series-0');
    expect(lines[1]?.getAttribute('class')).toContain('records-series-1');
    expect(labels(root).slice(-2)).toEqual(['00:00', '02:00']);
  });

  it('shows the times in the reader\'s zone, and the whole time on hover', async () => {
    const root = await draw(TIME, [
      { series: 'a', x: '2026-12-01T02:00:00Z', y: 20 },
      { series: 'a', x: '2026-12-01T06:00:00Z', y: 10 },
    ], () => -300);
    expect(labels(root).slice(-2)).toEqual(['2026-11-30 21:00', '2026-12-01 01:00']);
    expect([...root.querySelectorAll('svg title')].map((title) => title.textContent)).toEqual([
      '2026-11-30 21:00:00 UTC-05:00, given as 2026-12-01T02:00:00Z',
      '2026-12-01 01:00:00 UTC-05:00, given as 2026-12-01T06:00:00Z',
    ]);
  });

  it('has one time label for one point', async () => {
    const root = await draw(TIME, [{ series: 'a', x: '2026-12-01T02:00:00Z', y: 20 }]);
    expect(labels(root).slice(-1)).toEqual(['02:00:00']);
    expect(root.querySelectorAll('svg title')).toHaveLength(1);
    expect(root.querySelectorAll('svg circle')).toHaveLength(1);
  });

  it('runs the y axis over zero and every value, with a line at each round step', async () => {
    const root = await draw(TIME, [
      { series: 'a', x: '2026-12-01T00:00:00Z', y: -10 },
      { series: 'a', x: '2026-12-01T01:00:00Z', y: 20 },
    ]);
    expect(root.querySelectorAll('.records-grid-line')).toHaveLength(4);
    expect(labels(root).slice(0, 4)).toEqual(['-10', '0', '10', '20']);
    const positive = await draw(TIME, [
      { series: 'a', x: '2026-12-01T00:00:00Z', y: 50 },
      { series: 'a', x: '2026-12-01T01:00:00Z', y: 60 },
    ]);
    expect(labels(positive).slice(0, 4)).toEqual(['0', '20', '40', '60']);
    const uneven = await draw(TIME, [
      { series: 'a', x: '2026-12-01T00:00:00Z', y: 19.11 },
      { series: 'a', x: '2026-12-01T01:00:00Z', y: 57.34 },
    ]);
    expect(labels(uneven).slice(0, 4)).toEqual(['0', '20', '40', '60']);
    const [, lastPoint] = (uneven.querySelector('polyline')?.getAttribute('points') ?? '').split(' ');
    const top = Number(uneven.querySelectorAll('.records-grid-line')[3]?.getAttribute('y1'));
    expect(Number(lastPoint?.split(',')[1])).toBeGreaterThan(top);
  });

  it.each([[8e307], [Number.MAX_VALUE]])('draws values from -%s to it without a number that isn\'t one', async (most) => {
    const line = await draw(TIME, [
      { series: 'a', x: '2026-12-01T00:00:00Z', y: -most },
      { series: 'a', x: '2026-12-01T01:00:00Z', y: most },
    ]);
    const bars = await draw(CATEGORY, [{ series: 'a', x: 'one', y: -most }, { series: 'a', x: 'two', y: most }]);
    for (const root of [line, bars]) {
      expect(root.querySelectorAll('.records-grid-line').length).toBeGreaterThan(2);
      for (const shape of root.querySelectorAll('svg *')) {
        for (const { value } of shape.attributes) expect(value).not.toMatch(/NaN|Infinity/u);
      }
    }
  });

  it('squeezes a label that is too long for the space at the left', async () => {
    const root = await draw(CATEGORY, [{ series: 'a', x: 'one', y: -2.4e-200 }]);
    const [longest, next] = root.querySelectorAll('.records-axis-label');
    expect(longest?.textContent).toBe('-2.5e-200');
    expect(longest?.getAttribute('textLength')).toBe(longest?.getAttribute('x'));
    expect(next?.textContent).toBe('-2e-200');
    expect(next?.hasAttribute('textLength')).toBe(false);
  });

  it('says the times and the values in its name, and announces nothing', async () => {
    const name = (root: Element) => root.querySelector('svg')?.getAttribute('aria-label');
    const times = await draw(TIME, [
      { series: 'a', x: '2026-12-01T02:00:00Z', y: 57.34 },
      { series: 'b', x: '2026-12-01T01:00:00Z', y: 19.11 },
    ]);
    expect(name(times)).toBe('Chart of 2 series, from 01:00 to 02:00, values from 19.11 to 57.34');
    expect(times.querySelector('[aria-live], [role="status"], [role="alert"]')).toBeNull();
    const autumn = await draw(TIME, [
      { series: 'a', x: '2026-11-01T05:50:00Z', y: -1 },
      { series: 'a', x: '2026-11-01T06:10:00Z', y: 1 },
    ], (ms) => (ms < Date.parse('2026-11-01T06:00:00Z') ? -240 : -300));
    expect(name(autumn))
      .toBe('Chart of 1 series, from 2026-11-01 01:50 UTC-04:00 to 01:10 UTC-05:00, values from -1 to 1');
    expect(name(await draw(TIME, [{ series: 'a', x: '2026-12-01T02:00:00Z', y: 20 }])))
      .toBe('Chart of 1 series, at 02:00:00, value 20');
    expect(name(await draw(CATEGORY, [{ series: 'a', x: 'one', y: 3 }, { series: 'a', x: 'two', y: 7 }])))
      .toBe('Chart of 1 series, values from 3 to 7');
    // The values as they are, not rounded as the labels of the axis.
    expect(name(await draw(CATEGORY, [{ series: 'a', x: 'one', y: 1_000_001 }, { series: 'a', x: 'two', y: 1_000_002 }])))
      .toBe('Chart of 1 series, values from 1000001 to 1000002');
    expect(name(await draw(CATEGORY, [{ series: 'a', x: 'one', y: 1_234_567 }])))
      .toBe('Chart of 1 series, value 1234567');
  });

  it('hangs the bars of only negative values from the zero line', async () => {
    const root = await draw(CATEGORY, [{ series: 'a', x: 'one', y: -42 }, { series: 'a', x: 'two', y: -7 }]);
    const lines = [...root.querySelectorAll('.records-grid-line')];
    const zero = Number(lines[lines.length - 1]?.getAttribute('y1'));
    expect(labels(root)[lines.length - 1]).toBe('0');
    const bars = [...root.querySelectorAll('svg rect')];
    expect(bars.map((bar) => Number(bar.getAttribute('y')))).toEqual([zero, zero]);
  });

  it('draws grouped bars on a category axis in first-seen order', async () => {
    const root = await draw(CATEGORY, [
      { series: 's', x: 'zeta', y: 1 },
      { series: 't', x: 'zeta', y: 2 },
      { series: 's', x: 'alpha', y: 3 },
    ]);
    expect(root.querySelectorAll('svg polyline')).toHaveLength(0);
    const bars = [...root.querySelectorAll('svg rect')];
    expect(bars).toHaveLength(3);
    const xs = bars.map((bar) => Number(bar.getAttribute('x')));
    expect(xs[0]).toBeLessThan(xs[1]!);
    expect(xs[1]).toBeLessThan(xs[2]!);
    expect(labels(root).slice(4)).toEqual(['zeta', 'alpha']);
  });

  it('shows a legend with each name and unit, and at most six series', async () => {
    const points = Array.from({ length: 8 }, (_, i) => ({
      series: `s${i}`,
      x: '2026-12-01T00:00:00Z',
      y: i,
      unit: i === 0 ? 'ms' : '',
    }));
    const root = await draw(TIME, points);
    const legend = [...root.querySelectorAll('.records-legend-item')].map((item) => item.textContent);
    expect(legend).toEqual(['s0 (ms)', 's1', 's2', 's3', 's4', 's5']);
    expect(root.querySelector('.records-note')?.textContent).toBe('Showing 6 of 8 series');
    expect(root.querySelectorAll('svg polyline')).toHaveLength(6);
    const colours = [...root.querySelectorAll('.records-swatch')].map((s) => s.getAttribute('class'));
    expect(colours.map((c) => c?.match(/records-series-(\d)/)?.[1])).toEqual(['0', '1', '2', '3', '4', '5']);
  });

  it('says No data for an empty result and for points that fit no axis', async () => {
    expect((await draw(TIME, [])).textContent).toBe('No data');
    const bad = await draw(TIME, [{ series: 'a', x: 'never', y: 1 }]);
    expect(bad.textContent).toBe('No data');
    expect(bad.querySelector('svg')).toBeNull();
  });
});
