//! Dates and instants with the source API's semantics: UTC timestamps at PostgreSQL's microsecond precision,
//! written like System.Text.Json writes a UTC `DateTime` (fraction trimmed of trailing zeros, `Z` suffix), and
//! month arithmetic that clamps to the end of the month like `DateOnly.AddMonths`.

use chrono::{DateTime, Months, NaiveDate, SubsecRound, Utc};
use serde::Serializer;

use crate::error::{AppError, AppResult};

/// Now, truncated to microseconds so the value equals what a `timestamp` column stores.
pub fn now_micros() -> DateTime<Utc> {
    Utc::now().trunc_subsecs(6)
}

pub fn today() -> NaiveDate {
    Utc::now().date_naive()
}

pub fn add_months(date: NaiveDate, months: u32) -> AppResult<NaiveDate> {
    date.checked_add_months(Months::new(months))
        .ok_or_else(|| AppError::internal(format!("{date} + {months} months is out of range")))
}

/// `2026-12-02T10:11:12.1234567Z`, with the 100 ns fraction trimmed of trailing zeros (and dropped if zero).
pub fn format_utc(value: &DateTime<Utc>) -> String {
    let ticks = value.timestamp_subsec_nanos() / 100;
    let mut text = value.format("%Y-%m-%dT%H:%M:%S").to_string();
    if ticks != 0 {
        let fraction = format!("{ticks:07}");
        text.push('.');
        text.push_str(fraction.trim_end_matches('0'));
    }
    text.push('Z');
    text
}

/// `serde(serialize_with)` helpers for UTC instants.
pub mod utc {
    use super::*;

    pub fn serialize<S: Serializer>(value: &DateTime<Utc>, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&format_utc(value))
    }

    pub mod option {
        use super::*;

        pub fn serialize<S: Serializer>(value: &Option<DateTime<Utc>>, s: S) -> Result<S::Ok, S::Error> {
            match value {
                Some(v) => s.serialize_str(&format_utc(v)),
                None => s.serialize_none(),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn utc_instants_are_written_like_system_text_json() {
        let at =
            |nanos| Utc.with_ymd_and_hms(2026, 9, 5, 7, 8, 9).unwrap() + chrono::Duration::nanoseconds(nanos);
        assert_eq!(format_utc(&at(0)), "2026-09-05T07:08:09Z");
        assert_eq!(format_utc(&at(120_000_000)), "2026-09-05T07:08:09.12Z");
        assert_eq!(format_utc(&at(123_456_789)), "2026-09-05T07:08:09.1234567Z");
        assert_eq!(format_utc(&at(1_000)), "2026-09-05T07:08:09.000001Z");
        assert_eq!(format_utc(&at(10_000)), "2026-09-05T07:08:09.00001Z");
    }

    #[test]
    fn months_clamp_to_the_end_of_the_month() {
        let d = |y, m, day| NaiveDate::from_ymd_opt(y, m, day).unwrap();
        assert_eq!(add_months(d(2026, 1, 31), 1).unwrap(), d(2026, 2, 28));
        assert_eq!(add_months(d(2028, 1, 31), 1).unwrap(), d(2028, 2, 29));
        assert_eq!(add_months(d(2026, 12, 15), 1).unwrap(), d(2027, 1, 15));
    }

    #[test]
    fn now_has_microsecond_precision() {
        assert_eq!(now_micros().timestamp_subsec_nanos() % 1_000, 0);
    }
}
