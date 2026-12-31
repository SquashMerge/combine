const MINUTE_MS = 60_000;
const RFC3339 = /^(\d{4}-\d\d-\d\d)[Tt ]((?:[01]\d|2[0-3]):[0-5]\d:)([0-5]\d|60)(\.\d+)?([Zz]|[+-](?:[01]\d|2[0-3]):[0-5]\d)$/u;
/** No zone's clocks went back by more than this. The most was 23 hours, over the date line. */
const NEAR_MS = 25 * 60 * MINUTE_MS;

/** Minutes east of UTC at an instant. */
export type ZoneAt = (ms: number) => number;

/** The reader's time zone at an instant, in minutes east of UTC. */
export const localZone: ZoneAt = (instantMs) => -new Date(instantMs).getTimezoneOffset();

/** `2026-12-30 14:05:07.250`, the clock on a wall in the zone. */
export function wall(ms: number, zone: ZoneAt): string {
  return new Date(ms + zone(ms) * MINUTE_MS).toISOString().slice(0, 23).replace('T', ' ');
}

export function offsetText(minutes: number): string {
  const size = Math.abs(Math.round(minutes));
  const two = (n: number): string => String(n).padStart(2, '0');
  return `UTC${minutes < 0 ? '-' : '+'}${two(Math.floor(size / 60))}:${two(size % 60)}`;
}

/** Whether the clock on the wall reads this instant's time twice, as in the hour that comes again in autumn. */
function comesTwice(ms: number, zone: ZoneAt): boolean {
  const here = zone(ms);
  return [ms - NEAR_MS, ms + NEAR_MS].some((near) => {
    const there = zone(near);
    return there !== here && zone(ms + (here - there) * MINUTE_MS) === there;
  });
}

export interface LocalTime {
  /** `2026-12-30`, the day in the zone; null when `at` can't be read as a time. */
  day: string | null;
  /** `14:05:07`, with the offset only where the clock reads the same twice. A time that can't be read is as given. */
  time: string;
  /** The whole time in the zone, with the fraction as given, and the time as given. */
  title: string;
}

/** An RFC 3339 time as the clock in the zone shows it. */
export function localTime(at: string, zone: ZoneAt): LocalTime {
  const asGiven = { day: null, time: at, title: at };
  const [, date, minute, second, fraction = '', offset] = RFC3339.exec(at) ?? [];
  if (date === undefined) return asGiven;
  // Offsets are whole minutes, so the seconds stay as given, a leap second too.
  const start = Date.parse(`${date}T${minute}00${offset!.toUpperCase()}`);
  // `Date.parse` takes February 30 for March 2.
  if (Number.isNaN(start) || !new Date(`${date}T00:00:00Z`).toISOString().startsWith(date)) return asGiven;
  // A leap second ends a month in UTC.
  if (second === '60' && !new Date(start + 60_000).toISOString().includes('-01T00:00:')) return asGiven;
  const ms = start + Math.min(Number(second), 59) * 1_000;
  const [day = '', clock = ''] = wall(ms, zone).split(' ');
  // Only at the very ends of the four-digit years.
  if (day.length !== 10) return asGiven;
  const time = `${clock.slice(0, 6)}${second}`;
  const zoned = offsetText(zone(ms));
  return {
    day,
    time: comesTwice(ms, zone) ? `${time} ${zoned}` : time,
    title: `${day} ${time}${fraction} ${zoned}, given as ${at}`,
  };
}
