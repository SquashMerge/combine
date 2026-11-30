//! RFC 3339 times as Unix milliseconds, with no clock and no calendar crate.

const MS_PER_DAY: i64 = 86_400_000;

/// An RFC 3339 `date-time` as Unix milliseconds, plus what ordering it needs beyond them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rfc3339 {
    /// The time, its fraction cut to milliseconds. A leap second counts as written, so
    /// 23:59:60.5 is half a second into the next day.
    pub unix_ms: i64,
    /// Whether a nonzero digit follows the milliseconds, so the time is later than `unix_ms`.
    pub past_ms: bool,
    /// Whether the seconds are `60`.
    pub leap: bool,
}

impl Rfc3339 {
    /// Whether this time is later than `unix_ms`, counting the fraction past milliseconds. A
    /// leap second orders before the midnight that follows it, as the last millisecond of its
    /// day: Unix time has no place of its own for it.
    pub fn is_later_than(&self, unix_ms: u64) -> bool {
        let (at, past_ms) = if self.leap {
            let fraction = self.unix_ms.rem_euclid(1_000);
            (self.unix_ms - fraction - 1, false)
        } else {
            (self.unix_ms, self.past_ms)
        };
        let at = i128::from(at);
        let other = i128::from(unix_ms);
        at > other || (at == other && past_ms)
    }
}

/// Parses an RFC 3339 `date-time` to Unix milliseconds. Fractions beyond milliseconds are
/// dropped, and the offset is applied. A leap second (`:60`) is accepted only at 23:59:60 UTC on
/// the last day of a month, where RFC 3339 allows one: a structural check, not a list of the
/// leap seconds that were announced. It counts as written: 23:59:60 is the first instant of
/// the next day.
pub fn parse_rfc3339_ms(text: &str) -> Option<i64> {
    parse_rfc3339(text).map(|time| time.unix_ms)
}

/// Parses an RFC 3339 `date-time` as [`parse_rfc3339_ms`] does, keeping whether its fraction
/// goes on past milliseconds.
pub fn parse_rfc3339(text: &str) -> Option<Rfc3339> {
    let bytes = text.as_bytes();
    let digits = |from: usize, count: usize| -> Option<i64> {
        let part = bytes.get(from..from + count)?;
        if !part.iter().all(u8::is_ascii_digit) {
            return None;
        }
        Some(part.iter().fold(0, |sum, d| sum * 10 + i64::from(d - b'0')))
    };
    let at = |index: usize, wanted: &[u8]| bytes.get(index).is_some_and(|b| wanted.contains(b));

    let year = digits(0, 4)?;
    if !at(4, b"-") {
        return None;
    }
    let month = digits(5, 2)?;
    if !at(7, b"-") {
        return None;
    }
    let day = digits(8, 2)?;
    if !at(10, b"Tt") {
        return None;
    }
    let hour = digits(11, 2)?;
    if !at(13, b":") {
        return None;
    }
    let minute = digits(14, 2)?;
    if !at(16, b":") {
        return None;
    }
    let second = digits(17, 2)?;
    if !(1..=12).contains(&month)
        || day < 1
        || day > days_in_month(year, month)
        || hour > 23
        || minute > 59
        || second > 60
    {
        return None;
    }

    let mut end = 19;
    let mut millis = 0;
    let mut past_ms = false;
    if at(end, b".") {
        let start = end + 1;
        end = start;
        while bytes.get(end).is_some_and(u8::is_ascii_digit) {
            end += 1;
        }
        if end == start {
            return None;
        }
        for place in 0..3 {
            let digit = if start + place < end {
                i64::from(bytes[start + place] - b'0')
            } else {
                0
            };
            millis = millis * 10 + digit;
        }
        past_ms = bytes
            .get(start + 3..end)
            .is_some_and(|rest| rest.iter().any(|d| *d != b'0'));
    }

    let offset_ms = if at(end, b"Zz") {
        end += 1;
        0
    } else if at(end, b"+-") {
        let sign = if bytes[end] == b'-' { -1 } else { 1 };
        let hours = digits(end + 1, 2)?;
        if !at(end + 3, b":") {
            return None;
        }
        let minutes = digits(end + 4, 2)?;
        if hours > 23 || minutes > 59 {
            return None;
        }
        end += 6;
        sign * (hours * 60 + minutes) * 60_000
    } else {
        return None;
    };
    if end != bytes.len() {
        return None;
    }

    let minute_start =
        days_from_civil(year, month, day) * MS_PER_DAY + hour * 3_600_000 + minute * 60_000
            - offset_ms;
    if second == 60 {
        // In UTC the minute must be 23:59 on the last day of its month.
        let utc_day = minute_start.div_euclid(MS_PER_DAY);
        let (utc_year, utc_month, utc_date) = civil_from_days(utc_day);
        if minute_start.rem_euclid(MS_PER_DAY) != MS_PER_DAY - 60_000
            || utc_date != days_in_month(utc_year, utc_month)
        {
            return None;
        }
    }
    Some(Rfc3339 {
        unix_ms: minute_start + second * 1_000 + millis,
        past_ms,
        leap: second == 60,
    })
}

/// Writes Unix milliseconds as `YYYY-MM-DDTHH:MM:SS.mmmZ`.
pub fn format_rfc3339_ms(unix_ms: u64) -> String {
    let ms = i64::try_from(unix_ms).unwrap_or(i64::MAX);
    let days = ms.div_euclid(MS_PER_DAY);
    let rest = ms.rem_euclid(MS_PER_DAY);
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        rest / 3_600_000,
        rest / 60_000 % 60,
        rest / 1_000 % 60,
        rest % 1_000
    )
}

fn is_leap(year: i64) -> bool {
    year % 4 == 0 && (year % 100 != 0 || year % 400 == 0)
}

fn days_in_month(year: i64, month: i64) -> i64 {
    match month {
        2 if is_leap(year) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Days since 1970-01-01 of a proleptic Gregorian date (Howard Hinnant's algorithm).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year.rem_euclid(400);
    let shifted = (month + 9) % 12;
    let day_of_year = (153 * shifted + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let days = days + 719_468;
    let era = days.div_euclid(146_097);
    let day_of_era = days.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted + 2) / 5 + 1;
    let month = if shifted < 10 {
        shifted + 3
    } else {
        shifted - 9
    };
    let year = year_of_era + era * 400;
    (if month <= 2 { year + 1 } else { year }, month, day)
}
