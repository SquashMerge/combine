import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { parseDescriptor, parseResult } from '../../src/model/records';
import { adoptInPlace } from '../../src/renderers/inPlace';
import { renderRecords } from '../../src/renderers/records/render';
import { drawCharts, resizeCharts, sizeCharts } from '../support/chartSize';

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
  drawCharts();
  return mount;
}

beforeEach(() => sizeCharts());

afterEach(() => {
  vi.unstubAllGlobals();
  document.body.replaceChildren();
});

const TIME = { record_type: 'combine/series@1', x_axis: 'time' };
const CATEGORY = { record_type: 'combine/series@1', x_axis: 'category' };

const nextFrame = () => new Promise((resolve) => { requestAnimationFrame(resolve); });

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
    resizeCharts(135, 200);
    const root = await draw(CATEGORY, [{ series: 'a', x: 'one', y: -2.4e-200 }]);
    const [longest, next] = root.querySelectorAll('.records-axis-label');
    expect(longest?.textContent).toBe('-2.5e-200');
    expect(longest?.getAttribute('textLength')).toBe(String(Number(longest?.getAttribute('x')) - 4));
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

  it('shows the declared range on a time axis, and zero too under bars', async () => {
    const range = { y_axis: { min: 40, max: 64 } };
    const line = await draw({ ...TIME, ...range }, [{ series: 'a', x: '2026-12-01T00:00:00Z', y: 50 }]);
    expect(labels(line).slice(0, -1)).toEqual(['40', '45', '50', '55', '60']);
    const bars = await draw({ ...CATEGORY, ...range }, [{ series: 'a', x: 'one', y: 50 }]);
    expect(labels(bars).slice(0, 4)).toEqual(['0', '20', '40', '60']);
  });

  it('breaks a line where nothing came for a while, and draws a point alone as a dot', async () => {
    const at = (second: number) => ({ series: 'a', x: new Date(NOW + second * 1000).toISOString(), y: 1 });
    const root = await draw(TIME, [at(0), at(1), at(2), at(3), at(60)]);
    expect([...root.querySelectorAll('polyline')].map((line) => line.getAttribute('points')?.split(' ').length)).toEqual([4, 1]);
    expect(root.querySelectorAll('circle')).toHaveLength(1);
  });

  it('draws a leap second with the second before it', async () => {
    const root = await draw(TIME, [
      { series: 'a', x: '2016-12-31T23:59:58Z', y: 1 }, { series: 'a', x: '2016-12-31T23:59:60Z', y: 2 },
    ]);
    expect(root.querySelector('polyline')?.getAttribute('points')?.split(' ')).toHaveLength(2);
  });

  it('shows newer records where it stands, each series in its colour', async () => {
    const point = (series: string, y: number) => ({ series, x: '2026-12-01T00:00:00Z', y });
    const colours = (root: Element) => [...root.querySelectorAll('.records-legend-item')].map((item) =>
      [item.textContent, item.querySelector('.records-swatch')?.getAttribute('class')?.match(/series-(\d)/)?.[1]]);
    const root = await draw(TIME, [point('a', 1), point('b', 2)]);
    const chart = root.querySelector('.records-chart');
    const next = await draw(TIME, [point('c', 3), point('b', 2)]);
    expect(adoptInPlace(root, next)).toBe(true);
    expect(root.querySelector('.records-chart')).toBe(chart);
    expect(colours(root)).toEqual([['c', '0'], ['b', '1']]);
    adoptInPlace(root, await draw(TIME, []));
    expect(root.textContent).toBe('No data');
    adoptInPlace(root, await draw(TIME, [point('d', 3)]));
    expect(colours(root)).toEqual([['d', '0']]);
  });

  it('keeps its legend, and a name selected in it, until a name changes', async () => {
    const at = (second: number, series = 'cpu') => ({ series, x: `2026-12-01T00:00:0${second}Z`, y: second });
    const root = await draw(TIME, [at(1)]);
    const name = root.querySelector('.records-legend-name') as Element;
    const moved = vi.fn();
    const observer = new MutationObserver(moved);
    getSelection()?.selectAllChildren(name);
    observer.observe(root.querySelector('.records-chart') as Element, { childList: true });
    adoptInPlace(root, await draw(TIME, [at(1), at(2)]));
    expect(root.querySelector('.records-legend-name')).toBe(name);
    expect(getSelection()?.toString()).toBe('cpu');
    expect(observer.takeRecords()).toEqual([]);
    observer.disconnect();
    adoptInPlace(root, await draw(TIME, [at(1), at(2, 'mem')]));
    expect([...root.querySelectorAll('.records-legend-name')].map((item) => item.textContent)).toEqual(['cpu', 'mem']);
  });

  describe('at the size of its tile', () => {
    const day = [
      { series: 'a', x: '2026-11-29T21:00:00Z', y: 48_200 }, { series: 'a', x: '2026-12-01T01:00:00Z', y: 10 },
    ];
    /** From where to where each label goes, by its line, as the chart measured it. */
    const spans = (root: Element) => [...root.querySelectorAll('.records-axis-label')].map((label) => {
      const wide = Number(label.getAttribute('textLength') ?? (label.childNodes[0]?.textContent ?? '').length * 11 * 0.55);
      const x = Number(label.getAttribute('x'));
      const from = { start: x, middle: x - wide / 2, end: x - wide }[label.getAttribute('text-anchor') ?? ''] ?? NaN;
      return { y: Number(label.getAttribute('y')), from, to: from + wide };
    });

    it.each([[160, 120], [250, 180], [640, 260], [1200, 480], [640, 120]])(
      'keeps every label in the drawing and off the others at %i × %i', async (width, height) => {
        resizeCharts(width, height);
        const names = Array.from({ length: 12 }, (_, i) => ({ series: 'a', x: `name ${i} ${'x'.repeat(i)}`, y: i * 9_000 }));
        for (const root of [await draw(TIME, day), await draw(CATEGORY, names)]) {
          expect(root.querySelector('svg')?.getAttribute('viewBox')).toBe(`0 0 ${width} ${height}`);
          const all = spans(root);
          for (const [i, one] of all.entries()) {
            expect(one.from).toBeGreaterThanOrEqual(0);
            expect(one.to).toBeLessThanOrEqual(width);
            expect(one.y).toBeLessThanOrEqual(height);
            for (const other of all.slice(i + 1)) {
              expect(Math.abs(one.y - other.y) >= 11 || one.to <= other.from || other.to <= one.from).toBe(true);
            }
          }
        }
      },
    );

    it('puts the two times on two lines where they don\'t fit side by side, and drops neither', async () => {
      resizeCharts(160, 180);
      const root = await draw(TIME, day);
      expect(labels(root).slice(-2)).toEqual(['2026-11-29 21:00', '2026-12-01 01:00']);
      const [first, last] = spans(root).slice(-2);
      expect(first?.y).toBeLessThan(last?.y ?? 0);
      resizeCharts(640, 180);
      await nextFrame();
      const [wideFirst, wideLast] = spans(root).slice(-2);
      expect(wideFirst?.y).toBe(wideLast?.y);
    });

    it('drops value labels in a low tile, the ends last, and keeps every line', async () => {
      resizeCharts(640, 90);
      const root = await draw(CATEGORY, [{ series: 'a', x: 'one', y: 100 }]);
      expect(root.querySelectorAll('.records-grid-line')).toHaveLength(6);
      const shown = labels(root).slice(0, -1);
      expect(shown.length).toBeLessThan(6);
      expect([shown[0], shown.at(-1)]).toEqual(['0', '100']);
    });

    it('drops the names that have no room, by the width each takes', async () => {
      resizeCharts(200, 180);
      const names = Array.from({ length: 10 }, (_, i) => ({ series: 'a', x: `process ${i}`, y: i }));
      const root = await draw(CATEGORY, names);
      const drawn = labels(root).filter((label) => label?.startsWith('process'));
      expect(drawn[0]).toBe('process 0');
      expect(drawn.length).toBeLessThan(5);
      expect(root.querySelectorAll('rect')).toHaveLength(10);
    });

    it('cuts a name of thousands of letters with a few measurements', async () => {
      const measureText = vi.fn((text: string) => ({ width: Array.from(text).length * 6 }));
      const context = { measureText, font: '' } as unknown as CanvasRenderingContext2D;
      const mocked = vi.spyOn(HTMLCanvasElement.prototype, 'getContext').mockImplementation((() => context) as never);
      try {
        resizeCharts(160, 180);
        const names = Array.from({ length: 15 }, (_, i) => ({ series: 'a', x: `${i} ${'x'.repeat(4_094)}`, y: i }));
        const root = await draw(CATEGORY, names);
        expect(measureText.mock.calls.length).toBeLessThan(60);
        const [name] = labels(root).slice(-1);
        // As much as has room: 152 px less the ellipsis, at 6 px a letter.
        expect(name).toMatch(/^0 x{22}…/u);
        expect(name).toHaveLength(25 + (names[0]?.x.length ?? 0));
      } finally {
        mocked.mockRestore();
      }
    });

    it('draws once for a new size and newer records that came in a hidden window, when it shows again', async () => {
      const point = (y: number) => ({ series: 'a', x: 'one', y });
      const root = await draw(CATEGORY, [point(1)]);
      const next = await draw(CATEGORY, [point(1), { ...point(2), x: 'two' }]);
      const drawings = vi.fn();
      const observer = new MutationObserver((all) => all.forEach(({ addedNodes }) => {
        for (const node of addedNodes) if (node instanceof SVGSVGElement) drawings(node.getAttribute('width'));
      }));
      observer.observe(root, { childList: true, subtree: true });
      const hidden = vi.spyOn(document, 'hidden', 'get').mockReturnValue(true);
      try {
        resizeCharts(250, 180);
        adoptInPlace(root, next);
        await new Promise((resolve) => { setTimeout(resolve, 40); });
        expect(drawings).not.toHaveBeenCalled();
        hidden.mockReturnValue(false);
        document.dispatchEvent(new Event('visibilitychange'));
        await nextFrame();
        await nextFrame();
        expect(drawings.mock.calls).toEqual([['250']]);
        expect(root.querySelectorAll('rect')).toHaveLength(2);
      } finally {
        hidden.mockRestore();
        observer.disconnect();
      }
    });

    it('draws once for sizes and records that come in one frame', async () => {
      const root = await draw(CATEGORY, [{ series: 'a', x: 'one', y: 1 }]);
      const next = await draw(CATEGORY, [{ series: 'a', x: 'one', y: 2 }, { series: 'b', x: 'one', y: 2 }]);
      const before = root.querySelector('svg');
      resizeCharts(300, 180);
      resizeCharts(250, 180);
      expect(root.querySelector('svg')).toBe(before);
      adoptInPlace(root, next);
      const drawn = root.querySelector('svg');
      expect(drawn?.getAttribute('width')).toBe('250');
      await nextFrame();
      await nextFrame();
      expect(root.querySelector('svg')).toBe(drawn);
    });

    it('draws nothing while it has no size', async () => {
      resizeCharts(0, 0);
      const root = await draw(TIME, day);
      expect(root.querySelector('svg')).toBeNull();
      resizeCharts(300, 200);
      expect(root.querySelector('svg')?.getAttribute('width')).toBe('300');
    });
  });

  it('says No data for an empty result and for points that fit no axis', async () => {
    expect((await draw(TIME, [])).textContent).toBe('No data');
    const bad = await draw(TIME, [{ series: 'a', x: 'never', y: 1 }]);
    expect(bad.textContent).toBe('No data');
    expect(bad.querySelector('svg')).toBeNull();
  });
});
