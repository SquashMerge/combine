import { offsetText, wall, type ZoneAt } from './localZone';

/** The most steps between the lowest and the highest value; rounding both ends out can add two. */
const STEPS = 5;
/** Below this a range is no range: its steps would be too small for a number to hold. */
const SMALLEST_RANGE = 1e-300;
/** What rounding may leave of a value that is a multiple of the step, in steps. */
const SLACK = 1e-9;
const SHORT_FORMS = [[12, 'T'], [9, 'B'], [6, 'M']] as const;

export interface Tick {
  value: number;
  label: string;
}

export interface ValueAxis {
  low: number;
  high: number;
  /** From low to high, both ends included. */
  ticks: Tick[];
}

/** A step of 1, 2 or 5 times a power of ten. */
interface Step {
  digit: number;
  exponent: number;
}

/** `count` steps, as the nearest number to it: 3 steps of 0.1 are 0.3. */
function times({ digit, exponent }: Step, count: number): number {
  const value = exponent < 0 ? (count * digit) / 10 ** -exponent : count * digit * 10 ** exponent;
  // No minus before a zero, and no end past the largest number.
  return value === 0 ? 0 : Math.max(-Number.MAX_VALUE, Math.min(Number.MAX_VALUE, value));
}

function stepOf(least: number): Step {
  const exponent = Math.floor(Math.log10(least));
  for (const digit of [1, 2, 5]) {
    if (times({ digit, exponent }, 1) >= least * (1 - SLACK)) return { digit, exponent };
  }
  return { digit: 1, exponent: exponent + 1 };
}

function tickLabel(value: number, { exponent }: Step, largest: number): string {
  if (value === 0) return '0';
  // A multiple of the step has at most two digits, so one decimal is all of it.
  if (exponent < -4 || largest >= 1e15) return value.toExponential(1).replace('.0e', 'e').replace('+', '');
  const [power, letter] = SHORT_FORMS.find(([tens]) => largest >= 10 ** tens) ?? [0, ''];
  const digits = Math.max(0, power - exponent);
  return `${(value / 10 ** power).toLocaleString('en-US', { minimumFractionDigits: digits, maximumFractionDigits: digits })}${letter}`;
}

/** Where a value is between the ends: 0 at low, 1 at high. In halves, as the whole range can be past the largest number. */
export function shareOf(value: number, { low, high }: Pick<ValueAxis, 'low' | 'high'>): number {
  return (value / 2 - low / 2) / (high / 2 - low / 2);
}

/**
 * The value axis of `values`. Its lines are at round numbers, and it holds every value and either
 * zero or the `declared` range, which is the least it shows. With `bars` it holds zero too, as bars
 * start there. An end that no value passes is where it was declared; any other is a round number.
 */
export function valueAxis(values: readonly number[], declared?: { min: number; max: number }, bars = false): ValueAxis {
  const least = declared === undefined ? 0 : bars ? Math.min(0, declared.min) : declared.min;
  const most = declared === undefined ? 0 : bars ? Math.max(0, declared.max) : declared.max;
  let low = least;
  let high = most;
  for (const value of values) {
    low = Math.min(low, value);
    high = Math.max(high, value);
  }
  if (high / 2 - low / 2 < SMALLEST_RANGE) {
    high = high > 0 || low === 0 ? 1 : 0;
    low = low < 0 ? -1 : 0;
  }
  const step = stepOf(high / STEPS - low / STEPS);
  const size = times(step, 1);
  const lowStands = declared !== undefined && low === least;
  const highStands = declared !== undefined && high === most;
  const from = lowStands ? Math.ceil(low / size - SLACK) : Math.floor(low / size + SLACK);
  const to = highStands ? Math.floor(high / size + SLACK) : Math.ceil(high / size - SLACK);
  const largest = Math.max(Math.abs(times(step, from)), Math.abs(times(step, to)));
  const ticks: Tick[] = [];
  for (let count = from; count <= to; count += 1) {
    const value = times(step, count);
    ticks.push({ value, label: tickLabel(value, step, largest) });
  }
  return { low: lowStands ? low : times(step, from), high: highStands ? high : times(step, to), ticks };
}

const MINUTE_MS = 60_000;
/** A time axis shorter than this shows seconds. */
const SECONDS_UNDER_MS = 2 * MINUTE_MS;
const MIDNIGHT = /^(\d{4}-\d\d-\d\d)[Tt]00:00:00(?:\.0+)?([Zz]|[+-]\d\d:\d\d)$/u;

export interface TimePoint {
  /** The time as the loader gave it. */
  x: string;
  t: number;
}

export interface TimeLabel {
  text: string;
  /** The whole time in the reader's zone, and the time as given. */
  title: string;
}

/** Whether every point is at midnight in one and the same offset. In several, a later day can come first. */
function standForDays(points: readonly TimePoint[]): boolean {
  const offsets = new Set(points.map(({ x }) => MIDNIGHT.exec(x)?.[2]?.replace(/^(?:[Zz]|-00:00)$/u, '+00:00')));
  return offsets.size === 1 && !offsets.has(undefined);
}

/**
 * The labels of a time axis' two ends, or its one, in the reader's zone. A day that is the reader's
 * today needs no date, and one day has its date once. Where the clocks went back between the ends,
 * so that the later one reads the same or earlier, both have their offset. Points that stand for
 * days show the date as given: in another zone it would be the day before or after.
 */
export function timeLabels(points: readonly TimePoint[], nowMs: number, zone: ZoneAt): TimeLabel[] {
  let first = points[0];
  let last = points[0];
  if (first === undefined || last === undefined) return [];
  for (const point of points) {
    if (point.t < first.t) first = point;
    if (point.t > last.t) last = point;
  }
  const ends = first.t === last.t ? [first] : [first, last];
  const title = ({ x, t }: TimePoint): string => `${wall(t, zone).slice(0, 19)} ${offsetText(zone(t))}, given as ${x}`;
  if (standForDays(points)) {
    return ends.map((point) => ({ text: point.x.slice(0, 10), title: title(point) }));
  }
  const day = (ms: number): string => wall(ms, zone).slice(0, 10);
  const oneDay = day(first.t) === day(last.t);
  const span = last.t - first.t;
  const until = span >= SECONDS_UNDER_MS ? 16 : span >= 1_000 || span === 0 ? 19 : 23;
  const read = (ms: number): string => wall(ms, zone).slice(0, until);
  const unclear = span > 0 && read(last.t) <= read(first.t);
  return ends.map((point, index) => {
    const dated = !oneDay || (index === 0 && day(first.t) !== day(nowMs));
    const text = read(point.t).slice(dated ? 0 : 11);
    return { text: unclear ? `${text} ${offsetText(zone(point.t))}` : text, title: title(point) };
  });
}
