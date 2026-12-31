import { shareOf, timeLabels, valueAxis, type Tick, type TimeLabel } from '../../model/chartAxis';
import { seriesColours, unbroken } from '../../model/liveSeries';
import { chartData } from '../../model/records';
import type { ChartData, JsonObject, Series, ValueRange, XAxis } from '../../model/records';
import { registerInPlace } from '../inPlace';
import { textMeasurer } from './columns';
import { el, svgEl } from './dom';

/** What a chart is drawn at while its tile has no size. */
const UNMEASURED = { width: 640, height: 260 };
const FONT = 11;
/** Between two labels side by side. */
const APART = 8;
/** From one line of labels to the next. */
const LINE = 14;
/** Between a label and the edge of the drawing. */
const EDGE = 4;
const TOP = 12;
const RIGHT = 16;
/** Under the plot, with one line of labels, whose text stands this far from the edge. */
const BELOW = 24;
const BASELINE = 6;
/** Between a value label and the plot. */
const TO_PLOT = 6;
/** The most of the width that the value labels may take. */
const LABELS_SHARE = 0.4;

interface Size {
  width: number;
  height: number;
}

interface Drawing {
  xAxis: XAxis | null;
  records: readonly JsonObject[];
  /** The least the value axis shows. */
  range: ValueRange | undefined;
  nowMs: number;
  /** The reader's zone: minutes east of UTC at an instant. */
  zone: (ms: number) => number;
}

type Measure = (text: string) => number;

interface Coloured {
  series: Series;
  colour: number;
}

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

function axisLabel(text: string, x: number, y: number, anchor: 'start' | 'middle' | 'end'): SVGTextElement {
  return svgEl('text', { class: 'records-axis-label', x, y, 'text-anchor': anchor }, text);
}

/** Squeezes a label that is wider than its room: cut off, it could read as another value. */
function squeezed(label: SVGTextElement, width: number, room: number): SVGTextElement {
  if (width > room) {
    label.setAttribute('textLength', String(room));
    label.setAttribute('lengthAdjust', 'spacingAndGlyphs');
  }
  return label;
}

/** Which ticks have a label where the lines are `spacing` apart: both ends, and those that have room between them. */
function labelled(count: number, spacing: number): boolean[] {
  const last = count - 1;
  const every = Math.max(1, Math.ceil(LINE / spacing));
  return Array.from({ length: count }, (_, index) =>
    index === 0 || index === last || (index % every === 0 && (last - index) * spacing >= LINE));
}

/** `text`, or as much of its start as has room, with `…`. */
function fitted(text: string, room: number, measure: Measure): string {
  if (measure(text) <= room) return text;
  const chars = Array.from(text);
  while (chars.length > 1 && measure(`${chars.join('')}…`) > room) chars.pop();
  return `${chars.join('')}…`;
}

interface Placed {
  text: string;
  /** The whole name when `text` is cut. */
  title: string | null;
  x: number;
}

/** The names under a category axis: every one, else every second, third and so on until none touch. */
function placedNames(names: readonly string[], centre: (index: number) => number, width: number, measure: Measure): Placed[] {
  const room = width - 2 * EDGE;
  const all = names.map((name, index) => {
    const text = fitted(name, room, measure);
    const half = measure(text) / 2;
    const x = Math.min(Math.max(centre(index), EDGE + half), width - EDGE - half);
    return { text, title: text === name ? null : name, x, half };
  });
  for (let every = 1; every < all.length; every += 1) {
    const some = all.filter((_, index) => index % every === 0);
    if (some.every((name, index) => {
      const before = some[index - 1];
      return before === undefined || name.x - name.half - (before.x + before.half) >= APART;
    })) return some;
  }
  return all.slice(0, 1);
}

/** The value labels, and the lines at their height. */
function drawValueAxis(svg: SVGElement, ticks: readonly Tick[], left: number, size: Size, yAt: (value: number) => number, measure: Measure): void {
  const spacing = ticks.length < 2 ? size.height : Math.abs(yAt((ticks[0] as Tick).value) - yAt((ticks[1] as Tick).value));
  const shown = labelled(ticks.length, spacing);
  ticks.forEach(({ value, label }, index) => {
    const y = yAt(value);
    svg.append(svgEl('line', { class: 'records-grid-line', x1: left, x2: size.width - RIGHT, y1: y, y2: y }));
    if (!shown[index]) return;
    const room = left - TO_PLOT;
    svg.append(squeezed(axisLabel(label, room, y + 4, 'end'), measure(label), room - EDGE));
  });
}

/** The first and last time: side by side, or one under the other where the two would touch. */
function drawTimes(svg: SVGElement, ends: readonly TimeLabel[], stacked: boolean, left: number, { width, height }: Size, measure: Measure): void {
  const room = width - 2 * EDGE;
  ends.forEach(({ text, title }, index) => {
    const wide = Math.min(measure(text), room);
    const first = index === 0;
    const x = first ? Math.max(EDGE, Math.min(left, width - EDGE - wide)) : Math.min(width - EDGE, Math.max(width - RIGHT, EDGE + wide));
    const y = height - BASELINE - (stacked && first ? LINE : 0);
    const end = svgEl('g', {});
    end.append(svgEl('title', {}, title), squeezed(axisLabel(text, x, y, first ? 'start' : 'end'), wide === room ? measure(text) : 0, room));
    svg.append(end);
  });
}

function drawSvg(data: ChartData, shown: readonly Coloured[], { xAxis, range, nowMs, zone }: Drawing, size: Size, measure: Measure): SVGSVGElement {
  const points = shown.flatMap(({ series }) => series.points);
  const values = points.map((point) => point.y);
  const time = xAxis === 'time';
  const axis = valueAxis(values, range, !time);
  const ends = time ? timeLabels(points, nowMs, zone) : [];
  const widest = Math.max(...axis.ticks.map(({ label }) => measure(label)));
  const left = Math.min(widest + TO_PLOT + EDGE, size.width * LABELS_SHARE);
  const plotW = Math.max(1, size.width - left - RIGHT);
  const stacked = ends.length === 2 && ends.reduce((sum, { text }) => sum + measure(text), APART) > plotW;
  const bottom = BELOW + (stacked ? LINE : 0);
  const plotH = Math.max(1, size.height - TOP - bottom);
  const yAt = (value: number): number => TOP + plotH - shareOf(value, axis) * plotH;

  const svg = svgEl('svg', {
    class: 'records-chart-svg',
    width: size.width,
    height: size.height,
    viewBox: `0 0 ${size.width} ${size.height}`,
    role: 'img',
    'aria-label': chartName(shown.length, ends.map(({ text }) => text), values),
  });
  drawValueAxis(svg, axis.ticks, left, size, yAt, measure);

  if (time) {
    const times = points.map((point) => point.t);
    const first = Math.min(...times);
    const last = Math.max(...times);
    const xAt = (ms: number): number => left + (last === first ? plotW / 2 : ((ms - first) / (last - first)) * plotW);
    for (const { series, colour } of shown) {
      for (const run of unbroken([...series.points].sort((a, b) => a.t - b.t))) {
        svg.append(svgEl('polyline', {
          class: `records-line records-series-${colour}`,
          fill: 'none',
          points: run.map((p) => `${xAt(p.t)},${yAt(p.y)}`).join(' '),
        }));
        const [only, second] = run;
        if (only !== undefined && second === undefined) {
          svg.append(svgEl('circle', { class: `records-dot records-series-${colour}`, cx: xAt(only.t), cy: yAt(only.y), r: 3 }));
        }
      }
    }
    drawTimes(svg, ends, stacked, left, size, measure);
    return svg;
  }

  const groupW = plotW / data.categories.length;
  const barW = (groupW * 0.8) / shown.length;
  const zero = yAt(0);
  const byName = shown.map(({ series }) => new Map([...series.points].reverse().map((point) => [point.x, point])));
  data.categories.forEach((category, c) => {
    shown.forEach(({ colour }, s) => {
      const point = byName[s]?.get(category);
      if (point === undefined) return;
      svg.append(svgEl('rect', {
        class: `records-bar records-series-${colour}`,
        x: left + c * groupW + groupW * 0.1 + s * barW,
        y: Math.min(yAt(point.y), zero),
        width: barW,
        height: Math.abs(yAt(point.y) - zero),
      }));
    });
  });
  for (const { text, title, x } of placedNames(data.categories, (c) => left + (c + 0.5) * groupW, size.width, measure)) {
    const label = axisLabel(text, x, size.height - BASELINE, 'middle');
    if (title !== null) label.append(svgEl('title', {}, title));
    svg.append(label);
  }
  return svg;
}

/**
 * A line chart for a `time` axis and a grouped bar chart for a `category` axis, drawn at the size
 * of its tile, so its text is as large in a small tile as in a wide one. A newer result is drawn
 * where this one stands, and a series keeps its colour.
 */
export function drawChart(drawing: Drawing): HTMLElement {
  const root = el('div', 'records-chart');
  root.dataset.scrollId = 'chart';
  const note = el('p', 'records-note');
  const plot = el('div', 'records-chart-plot');
  const legend = el('ul', 'records-legend');
  const empty = el('p', 'records-empty', 'No data');
  let now = drawing;
  let colours: ReadonlyMap<string, number> = new Map();
  let size: Size | null = null;

  function draw(): void {
    const data = chartData(now.xAxis, now.records);
    colours = seriesColours(colours, data.series.map(({ name }) => name));
    if (data.series.length === 0) {
      plot.replaceChildren(empty);
      note.remove();
      legend.remove();
      return;
    }
    const shown = data.series.flatMap((series): Coloured[] => {
      const colour = colours.get(series.name);
      return colour === undefined ? [] : [{ series, colour }];
    });
    if (shown.length < data.series.length) {
      note.textContent = `Showing ${shown.length} of ${data.series.length} series`;
      plot.before(note);
    } else note.remove();
    plot.replaceChildren(drawSvg(data, shown, now, size ?? UNMEASURED, textMeasurer(root, FONT)));
    legend.replaceChildren(...shown.map(({ series, colour }) => {
      const item = el('li', 'records-legend-item');
      item.append(el('span', `records-swatch records-series-${colour}`), el('span', 'records-legend-name', seriesLabel(series)));
      return item;
    }));
    plot.after(legend);
  }

  /** Draws at the size there is. Twice at most: a legend that comes or grows takes some of the height. */
  function fit(changed: boolean): void {
    for (let pass = 0; pass < 2; pass += 1) {
      const { width, height } = plot.getBoundingClientRect();
      if (width <= 0 || height <= 0) {
        size = null;
        return;
      }
      if (size?.width === width && size.height === height && !(changed && pass === 0)) return;
      size = { width, height };
      draw();
    }
  }

  root.append(plot);
  // The first size comes before the first paint, and nothing is drawn while there is none.
  const observer = typeof ResizeObserver === 'undefined' ? null : new ResizeObserver(() => fit(false));
  observer?.observe(root);
  if (observer === null) draw();
  registerInPlace<Drawing>(root, 'chart', drawing, (next) => {
    now = next;
    if (observer === null) draw();
    else fit(true);
  }, () => observer?.disconnect());
  return root;
}
