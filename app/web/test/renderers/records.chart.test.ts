import { afterEach, describe, expect, it } from 'vitest';
import { parseDescriptor, parseResult } from '../../src/model/records';
import { renderRecords } from '../../src/renderers/records/render';

const NOW = Date.parse('2026-12-01T12:00:00Z');

/** Draws records into the document, as the data panel does, and returns the mount point. */
async function draw(
  descriptor: unknown,
  result: unknown,
  onOpen: (url: string) => void = () => undefined,
): Promise<HTMLElement> {
  const parsed = parseDescriptor(descriptor);
  const records = parseResult(result);
  if (parsed === null || records === null) throw new Error('bad fixture');
  const outcome = await renderRecords(parsed, records, { onOpen, nowMs: NOW });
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
    expect(labels(root)).toContain('2026-12-01 00:00');
    expect(labels(root)).toContain('2026-12-01 02:00');
  });

  it('runs the y axis from min(0, min y) to max y with 4 ticks', async () => {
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
