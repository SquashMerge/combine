import { describe, expect, it } from 'vitest';
import { localTime } from '../../src/model/localZone';

/** New York around the end of its summer time on 2026-11-01, at 06:00 UTC, and its start on 2026-03-08, at 07:00 UTC. */
const NEW_YORK = (ms: number): number => (ms >= Date.parse('2026-03-08T07:00:00Z') && ms < Date.parse('2026-11-01T06:00:00Z') ? -240 : -300);
/** Lord Howe Island, whose clocks go back by half an hour. */
const LORD_HOWE = (ms: number): number => (ms < Date.parse('2026-04-04T15:00:00Z') ? 660 : 630);
const time = (at: string, zone = NEW_YORK): string => localTime(at, zone).time;

describe('localTime', () => {
  it('is the clock in the zone, with the fraction and the time as given in the whole time', () => {
    expect(localTime('2026-12-31T02:05:07.123456Z', NEW_YORK)).toEqual({
      day: '2026-12-30', time: '21:05:07', title: '2026-12-30 21:05:07.123456 UTC-05:00, given as 2026-12-31T02:05:07.123456Z',
    });
    expect(localTime('2026-12-30T22:00:00-05:00', () => 330)).toMatchObject({ day: '2026-12-31', time: '08:30:00' });
  });

  it('reads every form a record may have, a leap second too', () => {
    expect(time('2026-07-01t16:00:01z')).toBe('12:00:01');
    expect(time('2026-07-01 16:00:01Z')).toBe('12:00:01');
    expect(localTime('2016-12-31T23:59:60.5Z', () => -300)).toMatchObject({ day: '2016-12-31', time: '18:59:60' });
  });

  it('has the offset in both hours that read the same, and only there', () => {
    expect(['04:59:59', '05:00:00', '05:59:59', '06:00:00', '06:59:59', '07:00:00'].map((at) => time(`2026-11-01T${at}Z`))).toEqual([
      '00:59:59', '01:00:00 UTC-04:00', '01:59:59 UTC-04:00', '01:00:00 UTC-05:00', '01:59:59 UTC-05:00', '02:00:00',
    ]);
    expect(['14:29:59', '14:30:00', '15:00:00', '15:29:59', '15:30:00'].map((at) => time(`2026-04-04T${at}Z`, LORD_HOWE))).toEqual([
      '01:29:59', '01:30:00 UTC+11:00', '01:30:00 UTC+10:30', '01:59:59 UTC+10:30', '02:00:00',
    ]);
  });

  it('has the offset where a zone went over the date line, and lived a day twice', () => {
    const kwajalein = (ms: number): number => (ms < Date.parse('1969-09-30T13:00:00Z') ? 660 : -720);
    expect(['1969-09-30T01:00:00Z', '1969-10-01T00:00:00Z'].map((at) => time(at, kwajalein))).toEqual(['12:00:00 UTC+11:00', '12:00:00 UTC-12:00']);
    expect(['1969-09-29T12:00:00Z', '1969-10-01T13:00:00Z'].map((at) => time(at, kwajalein))).toEqual(['23:00:00', '01:00:00']);
  });

  it('has none where an hour is left out in spring', () => {
    expect(['06:59:59', '07:00:00'].map((at) => time(`2026-03-08T${at}Z`))).toEqual(['01:59:59', '03:00:00']);
  });

  it('leaves what it cannot read as given', () => {
    for (const at of ['yesterday', '', '2026-13-01T00:00:00Z', '2026-12-01T09:00:00', '2026-02-30T09:00:00Z', '2026-12-01T08:28:99Z', '2026-12-01T08:28:60Z', '2026-12-01T23:59:60Z', '2026-12-01T24:00:00Z', '2026-12-01T09:00:00+24:00', '0000-01-01T00:00:00Z']) {
      expect(localTime(at, NEW_YORK)).toEqual({ day: null, time: at, title: at });
    }
  });
});
