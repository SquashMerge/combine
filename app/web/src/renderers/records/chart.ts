import { chartData } from '../../model/records';
import type { JsonObject, Series, XAxis } from '../../model/records';
import { el, svgEl } from './dom';

const MAX_SERIES = 6;
const TICKS = 4;
const WIDTH = 640;
const HEIGHT = 260;
const PAD = { left: 56, right: 16, top: 12, bottom: 32 };
const MAX_LABELS = 10;

function tickLabel(value: number): string {
  return String(Number(value.toPrecision(4)));
}

function timeLabel(ms: number): string {
  return new Date(ms).toISOString().slice(0, 16).replace('T', ' ');
}

function seriesLabel(series: Series): string {
  const name = series.name === '' ? 'Series' : series.name;
  return series.unit === '' ? name : `${name} (${series.unit})`;
}

/** A line chart for a `time` axis and a grouped bar chart for a `category` axis. */
export function drawChart(xAxis: XAxis | null, records: readonly JsonObject[]): HTMLElement {
  const root = el('div', 'records-chart');
  root.dataset.scrollId = 'chart';
  const data = chartData(xAxis, records);
  if (data.series.length === 0) {
    root.append(el('p', 'records-empty', 'No data'));
    return root;
  }
  const shown = data.series.slice(0, MAX_SERIES);
  if (data.series.length > MAX_SERIES) {
    root.append(el('p', 'records-note', `Showing ${MAX_SERIES} of ${data.series.length} series`));
  }

  const ys = shown.flatMap((series) => series.points.map((point) => point.y));
  const lo = Math.min(0, ...ys);
  const hi = Math.max(...ys) > lo ? Math.max(...ys) : lo + 1;
  const plotW = WIDTH - PAD.left - PAD.right;
  const plotH = HEIGHT - PAD.top - PAD.bottom;
  const yAt = (value: number): number => PAD.top + plotH - ((value - lo) / (hi - lo)) * plotH;

  const svg = svgEl('svg', {
    class: 'records-chart-svg',
    viewBox: `0 0 ${WIDTH} ${HEIGHT}`,
    role: 'img',
    'aria-label': `Chart of ${shown.length} series`,
  });
  for (let i = 0; i < TICKS; i += 1) {
    const value = lo + ((hi - lo) * i) / (TICKS - 1);
    const y = yAt(value);
    svg.append(
      svgEl('line', { class: 'records-grid-line', x1: PAD.left, x2: WIDTH - PAD.right, y1: y, y2: y }),
      svgEl('text', { class: 'records-axis-label', x: PAD.left - 6, y: y + 4, 'text-anchor': 'end' }, tickLabel(value)),
    );
  }

  if (xAxis === 'time') {
    const times = shown.flatMap((series) => series.points.map((point) => point.t));
    const first = Math.min(...times);
    const last = Math.max(...times);
    const xAt = (ms: number): number =>
      PAD.left + (last === first ? plotW / 2 : ((ms - first) / (last - first)) * plotW);
    shown.forEach((series, index) => {
      const points = [...series.points].sort((a, b) => a.t - b.t);
      svg.append(
        svgEl('polyline', {
          class: `records-line records-series-${index}`,
          fill: 'none',
          points: points.map((p) => `${xAt(p.t)},${yAt(p.y)}`).join(' '),
        }),
      );
      if (points.length === 1) {
        svg.append(svgEl('circle', { class: `records-dot records-series-${index}`, cx: xAt(points[0]!.t), cy: yAt(points[0]!.y), r: 3 }));
      }
    });
    const base = HEIGHT - PAD.bottom + 18;
    svg.append(svgEl('text', { class: 'records-axis-label', x: PAD.left, y: base, 'text-anchor': 'start' }, timeLabel(first)));
    if (last !== first) {
      svg.append(svgEl('text', { class: 'records-axis-label', x: WIDTH - PAD.right, y: base, 'text-anchor': 'end' }, timeLabel(last)));
    }
  } else {
    const groupW = plotW / data.categories.length;
    const barW = (groupW * 0.8) / shown.length;
    const zero = yAt(0);
    const every = Math.ceil(data.categories.length / MAX_LABELS);
    data.categories.forEach((category, c) => {
      const left = PAD.left + c * groupW + groupW * 0.1;
      shown.forEach((series, s) => {
        const point = series.points.find((p) => p.x === category);
        if (point === undefined) return;
        const top = Math.min(yAt(point.y), zero);
        svg.append(
          svgEl('rect', {
            class: `records-bar records-series-${s}`,
            x: left + s * barW,
            y: top,
            width: barW,
            height: Math.abs(yAt(point.y) - zero),
          }),
        );
      });
      if (c % every === 0) {
        svg.append(
          svgEl('text', { class: 'records-axis-label', x: PAD.left + c * groupW + groupW / 2, y: HEIGHT - PAD.bottom + 18, 'text-anchor': 'middle' }, category),
        );
      }
    });
  }
  root.append(svg);

  const legend = el('ul', 'records-legend');
  shown.forEach((series, index) => {
    const item = el('li', 'records-legend-item');
    item.append(el('span', `records-swatch records-series-${index}`), el('span', 'records-legend-name', seriesLabel(series)));
    legend.append(item);
  });
  root.append(legend);
  return root;
}
