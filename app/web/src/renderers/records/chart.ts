import { shareOf, timeLabels, valueAxis } from '../../model/chartAxis';
import { chartData } from '../../model/records';
import type { JsonObject, Series, XAxis } from '../../model/records';
import { el, svgEl } from './dom';

const MAX_SERIES = 6;
const WIDTH = 640;
const HEIGHT = 260;
const PAD = { left: 56, right: 16, top: 12, bottom: 32 };
const MAX_LABELS = 10;
/** The space left of the axis for its labels, and how many characters fit there. */
const GUTTER = PAD.left - 6;
const GUTTER_CHARS = 8;

function seriesLabel(series: Series): string {
  const name = series.name === '' ? 'Series' : series.name;
  return series.unit === '' ? name : `${name} (${series.unit})`;
}

/** What the drawing shows, for a reader who can't see it. The legend has the names and units. */
function chartName(series: number, times: readonly string[], values: readonly number[]): string {
  const [first, last] = times;
  const when = first === undefined ? '' : last === undefined ? `, at ${first}` : `, from ${first} to ${last}`;
  const low = Math.min(...values);
  const high = Math.max(...values);
  return `Chart of ${series} series${when}, ${low === high ? `value ${low}` : `values from ${low} to ${high}`}`;
}

interface ChartOptions {
  nowMs: number;
  /** The reader's zone: minutes east of UTC at an instant. */
  zone: (ms: number) => number;
}

/** A line chart for a `time` axis and a grouped bar chart for a `category` axis. */
export function drawChart(xAxis: XAxis | null, records: readonly JsonObject[], { nowMs, zone }: ChartOptions): HTMLElement {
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

  const values = shown.flatMap((series) => series.points.map((point) => point.y));
  const axis = valueAxis(values);
  const ends = xAxis === 'time' ? timeLabels(shown.flatMap((series) => series.points), nowMs, zone) : [];
  const plotW = WIDTH - PAD.left - PAD.right;
  const plotH = HEIGHT - PAD.top - PAD.bottom;
  const yAt = (value: number): number => PAD.top + plotH - shareOf(value, axis) * plotH;

  const svg = svgEl('svg', {
    class: 'records-chart-svg',
    viewBox: `0 0 ${WIDTH} ${HEIGHT}`,
    role: 'img',
    'aria-label': chartName(shown.length, ends.map(({ text }) => text), values),
  });
  for (const { value, label } of axis.ticks) {
    const y = yAt(value);
    const text = svgEl('text', { class: 'records-axis-label', x: GUTTER, y: y + 4, 'text-anchor': 'end' }, label);
    if (label.length > GUTTER_CHARS) {
      text.setAttribute('textLength', String(GUTTER));
      text.setAttribute('lengthAdjust', 'spacingAndGlyphs');
    }
    svg.append(svgEl('line', { class: 'records-grid-line', x1: PAD.left, x2: WIDTH - PAD.right, y1: y, y2: y }), text);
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
    ends.forEach(({ text, title }, index) => {
      const end = svgEl('g', {});
      end.append(
        svgEl('title', {}, title),
        svgEl('text', {
          class: 'records-axis-label',
          x: index === 0 ? PAD.left : WIDTH - PAD.right,
          y: base,
          'text-anchor': index === 0 ? 'start' : 'end',
        }, text),
      );
      svg.append(end);
    });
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
