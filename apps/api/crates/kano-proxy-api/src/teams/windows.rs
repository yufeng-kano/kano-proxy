//! Limit windows (docs/teams.md § Limits).
//!
//! Windows are stored in UTC and recur on a fixed offset from the member's chosen reset time,
//! so a monthly window keeps its local date without drifting when a month is short. Rows that
//! never got a custom schedule keep plain UTC boundaries.

use crate::time_utils::{days_in_month, utc_ms, utc_parts, DAY_MS};

use super::limits::LimitInterval;

/// The plain UTC start of the current `interval` window — the same boundaries the core's
/// per-key spend limits use.
pub fn window_start(interval: LimitInterval, now: i64) -> i64 {
    if interval == LimitInterval::Total {
        return 0;
    }
    let p = utc_parts(now);
    let day = p.day - if interval == LimitInterval::Weekly { (p.weekday + 6) % 7 } else { 0 };
    utc_ms(p.year, p.month0, if interval == LimitInterval::Monthly { 1 } else { day }, 0, 0, 0, 0)
}

/// The anchor moved `months` whole months, keeping its local time of day and clamping the day
/// to the length of the target month (31 January + 1 month is 28/29 February, and the month
/// after that is still the 31st-clamped date, not a drifted one).
fn month_at(anchor: i64, offset_minutes: i32, months: i32) -> i64 {
    let local = utc_parts(anchor + offset_minutes as i64 * 60_000);
    let month = local.month0 + months;
    let last = days_in_month(local.year, month);
    utc_ms(local.year, month, local.day.min(last), local.hour, local.minute, local.second, local.milli) - offset_minutes as i64 * 60_000
}

/// What [`limit_window`] needs of a row, so the schedule maths can be exercised without one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowSpec {
    pub interval: LimitInterval,
    pub reset_anchor: Option<i64>,
    pub utc_offset_minutes: i32,
    pub period_start: Option<i64>,
    pub reset_at: Option<i64>,
}

impl WindowSpec {
    pub fn of(interval: LimitInterval) -> Self {
        Self { interval, reset_anchor: None, utc_offset_minutes: 0, period_start: None, reset_at: None }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Window {
    pub start: i64,
    /// `None` for a `total` interval, which never rolls over.
    pub end: Option<i64>,
}

pub fn limit_window(row: WindowSpec, now: i64) -> Window {
    let anchor = row.reset_anchor;
    let (start, end) = match (row.interval, anchor) {
        (LimitInterval::Total, _) => (row.period_start.unwrap_or(0), None),
        (interval, None) => {
            let start = window_start(interval, now);
            let end = if interval == LimitInterval::Monthly {
                month_at(start, 0, 1)
            } else {
                start + (if interval == LimitInterval::Weekly { 7 } else { 1 }) * DAY_MS
            };
            (start, Some(end))
        }
        (interval, Some(anchor)) if now < anchor => (row.period_start.unwrap_or_else(|| window_start(interval, now)), Some(anchor)),
        (LimitInterval::Monthly, Some(anchor)) => {
            let offset = row.utc_offset_minutes;
            let a = utc_parts(anchor + offset as i64 * 60_000);
            let n = utc_parts(now + offset as i64 * 60_000);
            let mut months = (n.year - a.year) * 12 + n.month0 - a.month0;
            if month_at(anchor, offset, months) > now {
                months -= 1;
            }
            (month_at(anchor, offset, months), Some(month_at(anchor, offset, months + 1)))
        }
        (interval, Some(anchor)) => {
            let period = (if interval == LimitInterval::Weekly { 7 } else { 1 }) * DAY_MS;
            let start = anchor + (now - anchor).div_euclid(period) * period;
            (start, Some(start + period))
        }
    };
    // A manual reset moves the window's start forward without touching its recurrence.
    Window { start: start.max(row.reset_at.unwrap_or(0)), end }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 2026-09-13T12:00:00Z, a Sunday.
    fn now_ms() -> i64 {
        utc_ms(2026, 8, 13, 12, 0, 0, 0)
    }

    #[test]
    fn computes_the_same_utc_window_starts_as_the_core() {
        assert_eq!(window_start(LimitInterval::Daily, now_ms()), utc_ms(2026, 8, 13, 0, 0, 0, 0));
        // The Monday of the ISO week, not the Sunday the request falls on.
        assert_eq!(window_start(LimitInterval::Weekly, now_ms()), utc_ms(2026, 8, 7, 0, 0, 0, 0));
        assert_eq!(window_start(LimitInterval::Monthly, now_ms()), utc_ms(2026, 8, 1, 0, 0, 0, 0));
        assert_eq!(window_start(LimitInterval::Total, now_ms()), 0);
    }

    #[test]
    fn clamps_monthly_local_dates_without_drifting_the_following_month() {
        let row = WindowSpec {
            interval: LimitInterval::Monthly,
            reset_anchor: Some(utc_ms(2026, 0, 30, 16, 0, 0, 0)),
            utc_offset_minutes: 480,
            period_start: Some(0),
            reset_at: None,
        };
        let window = limit_window(row, utc_ms(2026, 1, 27, 16, 0, 0, 0));
        assert_eq!(window, Window { start: utc_ms(2026, 1, 27, 16, 0, 0, 0), end: Some(utc_ms(2026, 2, 30, 16, 0, 0, 0)) });
        let window = limit_window(row, utc_ms(2026, 2, 30, 16, 0, 0, 0));
        assert_eq!(window, Window { start: utc_ms(2026, 2, 30, 16, 0, 0, 0), end: Some(utc_ms(2026, 3, 29, 16, 0, 0, 0)) });
        let leap = WindowSpec { reset_anchor: Some(utc_ms(2028, 0, 30, 16, 0, 0, 0)), ..row };
        assert_eq!(limit_window(leap, utc_ms(2028, 1, 28, 16, 0, 0, 0)).start, utc_ms(2028, 1, 28, 16, 0, 0, 0));
    }

    #[test]
    fn a_pending_anchor_ends_the_current_window_and_a_reset_moves_its_start() {
        let row = WindowSpec {
            interval: LimitInterval::Weekly,
            reset_anchor: Some(now_ms() + DAY_MS),
            utc_offset_minutes: 0,
            period_start: Some(now_ms() - DAY_MS),
            reset_at: None,
        };
        assert_eq!(limit_window(row, now_ms()), Window { start: now_ms() - DAY_MS, end: Some(now_ms() + DAY_MS) });
        assert_eq!(limit_window(WindowSpec { reset_at: Some(now_ms()), ..row }, now_ms()).start, now_ms());
        // Past the anchor the window recurs on the anchor's own rhythm.
        assert_eq!(limit_window(row, now_ms() + DAY_MS).start, now_ms() + DAY_MS);
        assert_eq!(limit_window(row, now_ms() + 8 * DAY_MS).start, now_ms() + 8 * DAY_MS);
        // `total` never ends.
        let total = WindowSpec { interval: LimitInterval::Total, period_start: Some(5), ..row };
        assert_eq!(limit_window(total, now_ms()), Window { start: 5, end: None });
    }
}
