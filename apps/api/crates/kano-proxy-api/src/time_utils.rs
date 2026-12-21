//! UTC calendar arithmetic in epoch milliseconds, with JavaScript `Date.UTC` semantics.
//!
//! The team limit calendar rules (limit windows, fixed-offset recurrence) lean on its
//! rollover: month overflow (`Date.UTC(2026, 12, 1)` is January 2027)
//! and day overflow (`Date.UTC(y, m, 0)` is the last day of the previous month).

use time::{Date, Duration, Month, OffsetDateTime, Time};

pub const DAY_MS: i64 = 86_400_000;

fn from_ms(ms: i64) -> OffsetDateTime {
    OffsetDateTime::from_unix_timestamp_nanos(ms as i128 * 1_000_000).unwrap_or(OffsetDateTime::UNIX_EPOCH)
}

/// `Date.UTC(year, month0, day, hour, minute, second, milli)`: `month0` is zero-based and may
/// fall outside 0..=11, `day` may be 0 or past the end of the month; both roll over.
#[allow(clippy::too_many_arguments)]
pub fn utc_ms(year: i32, month0: i32, day: i32, hour: i32, minute: i32, second: i32, milli: i32) -> i64 {
    let months = year as i64 * 12 + month0 as i64;
    let y = months.div_euclid(12) as i32;
    let m = months.rem_euclid(12) as u8 + 1;
    let first = Date::from_calendar_date(y, Month::try_from(m).expect("1..=12"), 1).expect("valid year");
    let base = OffsetDateTime::new_utc(first, Time::MIDNIGHT)
        + Duration::days(day as i64 - 1)
        + Duration::hours(hour as i64)
        + Duration::minutes(minute as i64)
        + Duration::seconds(second as i64)
        + Duration::milliseconds(milli as i64);
    (base.unix_timestamp_nanos() / 1_000_000) as i64
}

/// The UTC calendar fields of an epoch-ms instant, in `Date.getUTC*` order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UtcParts {
    pub year: i32,
    /// Zero-based, like `getUTCMonth()`.
    pub month0: i32,
    pub day: i32,
    /// `getUTCDay()`: 0 = Sunday.
    pub weekday: i32,
    pub hour: i32,
    pub minute: i32,
    pub second: i32,
    pub milli: i32,
}

pub fn utc_parts(ms: i64) -> UtcParts {
    let t = from_ms(ms);
    UtcParts {
        year: t.year(),
        month0: t.month() as i32 - 1,
        day: t.day() as i32,
        weekday: t.weekday().number_days_from_sunday() as i32,
        hour: t.hour() as i32,
        minute: t.minute() as i32,
        second: t.second() as i32,
        milli: t.millisecond() as i32,
    }
}

/// `new Date(Date.UTC(year, month + 1, 0)).getUTCDate()` — the last day of that month.
pub fn days_in_month(year: i32, month0: i32) -> i32 {
    let start = utc_ms(year, month0, 1, 0, 0, 0, 0);
    let next = utc_ms(year, month0 + 1, 1, 0, 0, 0, 0);
    ((next - start) / DAY_MS) as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_javascript_date_utc() {
        assert_eq!(utc_ms(1970, 0, 1, 0, 0, 0, 0), 0);
        // Month overflow rolls into the next year, as Date.UTC does.
        assert_eq!(utc_ms(2026, 12, 1, 0, 0, 0, 0), utc_ms(2027, 0, 1, 0, 0, 0, 0));
        assert_eq!(utc_ms(2026, -1, 1, 0, 0, 0, 0), utc_ms(2025, 11, 1, 0, 0, 0, 0));
        // Day 0 is the last day of the previous month.
        assert_eq!(utc_ms(2026, 2, 0, 0, 0, 0, 0), utc_ms(2026, 1, 28, 0, 0, 0, 0));
        assert_eq!(days_in_month(2026, 1), 28);
        assert_eq!(days_in_month(2028, 1), 29);
        assert_eq!(days_in_month(2026, 0), 31);
    }

    #[test]
    fn reads_back_the_same_fields() {
        let ms = utc_ms(2026, 8, 13, 12, 34, 56, 789);
        let p = utc_parts(ms);
        assert_eq!((p.year, p.month0, p.day, p.hour, p.minute, p.second, p.milli), (2026, 8, 13, 12, 34, 56, 789));
        // 2026-09-13 is a Sunday.
        assert_eq!(p.weekday, 0);
    }
}
