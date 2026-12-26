import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { POSTPONE_CHOICES, fieldTime, isPostponed, typedUntil, untilText } from '../../src/model/postpone';
import { item } from '../support/trackerItems';

const zone = process.env['TZ'];
beforeAll(() => { process.env['TZ'] = 'America/New_York'; });
afterAll(() => { process.env['TZ'] = zone; });

const at = (text: string) => new Date(text).getTime();
const choice = (label: string, now: string) =>
  fieldTime(POSTPONE_CHOICES.find((each) => each.label === label)!.until(at(now)));

describe('the times offered', () => {
  it('are an hour on, and 9:00 tomorrow and on the next Monday, on the user\'s clock', () => {
    expect(choice('1 hour', '2026-03-03T10:15')).toBe('2026-03-03T11:15');
    expect(choice('Tomorrow 9:00', '2026-03-03T23:59')).toBe('2026-03-04T09:00');
    expect(choice('Monday 9:00', '2026-03-03T10:00')).toBe('2026-03-09T09:00');
    expect(choice('Monday 9:00', '2026-03-08T10:00')).toBe('2026-03-09T09:00');
    expect(choice('Monday 9:00', '2026-03-09T08:00')).toBe('2026-03-16T09:00');
  });

  it('keep 9:00 across a change of the clocks, and an hour stays an hour', () => {
    // Clocks go forward at 2:00 on March 8.
    expect(choice('Tomorrow 9:00', '2026-03-07T12:00')).toBe('2026-03-08T09:00');
    expect(choice('1 hour', '2026-03-08T01:30')).toBe('2026-03-08T03:30');
  });

  it('take a typed time still to come, up to a year on', () => {
    const now = at('2026-03-03T10:00');
    expect(typedUntil('2026-03-03T10:01', now)).toEqual({ until: at('2026-03-03T10:01') });
    expect(typedUntil('2027-03-03T10:00', now)).toEqual({ until: at('2027-03-03T10:00') });
    expect(typedUntil('2027-03-03T10:01', now)).toEqual({ refused: 'Choose a time within a year.' });
    expect(typedUntil('2026-03-03T10:00', now)).toEqual({ refused: 'That time has passed.' });
    for (const none of ['', 'soon']) expect(typedUntil(none, now)).toEqual({ refused: 'Enter a date and a time.' });
  });

  it('say a two-digit year has passed, not that the clocks skip it', () => {
    expect(typedUntil('0026-03-08T12:00', at('2026-03-01T10:00'))).toEqual({ refused: 'That time has passed.' });
  });

  it('refuse a time the clocks skip', () => {
    const before = at('2026-03-01T10:00');
    expect(typedUntil('2026-03-08T02:30', before)).toEqual({ refused: 'The clocks skip that time. Choose another.' });
    expect(typedUntil('2026-03-08T03:30', before)).toEqual({ until: at('2026-03-08T03:30') });
  });

  it('say until when, as near as it is', () => {
    const now = at('2026-03-03T10:00');
    const said = (to: string) => untilText(at(to), now);
    const clock = (to: string, more: Intl.DateTimeFormatOptions = {}) =>
      `until ${new Date(to).toLocaleString(undefined, { ...more, hour: 'numeric', minute: '2-digit' })}`;
    expect(said('2026-03-03T14:30')).toBe(clock('2026-03-03T14:30'));
    expect(said('2026-03-09T09:00')).toBe(clock('2026-03-09T09:00', { weekday: 'short' }));
    expect(said('2026-03-10T09:00')).toBe(clock('2026-03-10T09:00', { month: 'short', day: 'numeric' }));
    expect(said('2027-01-10T09:00')).toBe(clock('2027-01-10T09:00', { month: 'short', day: 'numeric', year: 'numeric' }));
  });

  it('put off an open item until its time, never a finished one', () => {
    const put = item(1, { postponedUntilMs: 500 });
    expect([499, 500].map((now) => isPostponed(put, now))).toEqual([true, false]);
    expect(isPostponed({ ...put, status: 'done' }, 0)).toBe(false);
    expect(isPostponed(item(1), 0)).toBe(false);
  });
});
