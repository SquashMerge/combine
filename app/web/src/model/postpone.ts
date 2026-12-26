/**
 * Postponing a Tracker item (#503): the times offered, all in the user's own time zone, and the
 * words for one. The daemon only keeps the time; what is due is decided here by this clock.
 */
import type { TrackerItem } from './hosts';

const HOUR_MS = 60 * 60 * 1000;

/** Whether the item is put off at this time. A finished one never is. */
export const isPostponed = (item: TrackerItem, nowMs: number): boolean =>
  item.status !== 'done' && item.postponedUntilMs !== null && item.postponedUntilMs > nowMs;

/** 9:00 `days` after today. */
function morning(nowMs: number, days: number): number {
  const at = new Date(nowMs);
  at.setDate(at.getDate() + days);
  at.setHours(9, 0, 0, 0);
  return at.getTime();
}

/** The fixed choices. Each reads the clock when it is pressed, not when it is shown. */
export const POSTPONE_CHOICES: readonly { label: string; until: (nowMs: number) => number }[] = [
  { label: '1 hour', until: (nowMs) => nowMs + HOUR_MS },
  { label: 'Tomorrow 9:00', until: (nowMs) => morning(nowMs, 1) },
  // The Monday after today, also on a Monday.
  { label: 'Monday 9:00', until: (nowMs) => morning(nowMs, (8 - new Date(nowMs).getDay()) % 7 || 7) },
];

/** The same time a year on. */
function yearAfter(nowMs: number): number {
  const at = new Date(nowMs);
  at.setFullYear(at.getFullYear() + 1);
  return at.getTime();
}

const two = (value: number): string => String(value).padStart(2, '0');

/** A time as a `datetime-local` field has it. */
export function fieldTime(ms: number): string {
  const at = new Date(ms);
  return `${at.getFullYear()}-${two(at.getMonth() + 1)}-${two(at.getDate())}T${two(at.getHours())}:${two(at.getMinutes())}`;
}

export const fieldRange = (nowMs: number): { min: string; max: string } =>
  ({ min: fieldTime(nowMs), max: fieldTime(yearAfter(nowMs)) });

/** The time typed in the field, or why it can't be taken. */
export function typedUntil(value: string, nowMs: number): { until: number } | { refused: string } {
  // A date and time without a zone is read in the user's own.
  const until = value === '' ? Number.NaN : new Date(value).getTime();
  if (Number.isNaN(until)) return { refused: 'Enter a date and a time.' };
  // Before the next: a year of two digits, as one is typed, doesn't read back as written.
  if (until <= nowMs) return { refused: 'That time has passed.' };
  // The date object moves a time the clocks skip to one that exists.
  if (fieldTime(until) !== value.slice(0, 16)) return { refused: 'The clocks skip that time. Choose another.' };
  if (until > yearAfter(nowMs)) return { refused: 'Choose a time within a year.' };
  return { until };
}

/** `until 14:30`, `until Mon 9:00` or `until Jan 12, 9:00`, as far off as it is. */
export function untilText(untilMs: number, nowMs: number): string {
  const until = new Date(untilMs);
  const now = new Date(nowMs);
  const days = Math.round((new Date(untilMs).setHours(12, 0, 0, 0) - new Date(nowMs).setHours(12, 0, 0, 0)) / (24 * HOUR_MS));
  const day: Intl.DateTimeFormatOptions = days === 0 ? {}
    : days < 7 ? { weekday: 'short' }
      : { month: 'short', day: 'numeric', ...(until.getFullYear() === now.getFullYear() ? {} : { year: 'numeric' }) };
  return `until ${until.toLocaleString(undefined, { ...day, hour: 'numeric', minute: '2-digit' })}`;
}
