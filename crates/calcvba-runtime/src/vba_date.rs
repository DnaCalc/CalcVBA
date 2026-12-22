//! VBA `Date` serial ↔ civil-calendar decomposition and display formatting.
//!
//! A VBA `Date` is an OLE-Automation serial: the integer part is days since 1899-12-30 and the
//! fractional part is the time of day. The calendar is proleptic Gregorian (no Excel 1900
//! leap-year quirk). This is the single source of truth for the serial math — `calcvba-lib`'s
//! date functions re-import it, and the value-display formatters here (`variant_to_vba_string`
//! / `print_display_text` / `write_display_text`) use it so a `Date` renders as a formatted
//! date string, not its raw serial number.

/// Days from the Unix epoch (1970-01-01) back to the VBA epoch (1899-12-30).
pub const VBA_EPOCH_DAYS_FROM_UNIX: i64 = -25569;

/// Days since 1970-01-01 for a proleptic-Gregorian `(y, m, d)` (Howard Hinnant's algorithm).
/// Counts outside the i64 day carrier saturate; VBA-facing callers check Date bounds.
pub fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    days_from_civil_wide(y, m, d).clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64
}

/// Dates near enough for the day count to fit 64 bits need no 128-bit division.
const NEAR: std::ops::RangeInclusive<i64> = -(1 << 40)..=1 << 40;

macro_rules! days_from_civil_in {
    ($int:ty, $y:expr, $m:expr, $d:expr) => {{
        let (y, m, d) = (<$int>::from($y), <$int>::from($m), <$int>::from($d));
        // A month outside 1-12 carries into the year (`DateSerial(2000, 15, 1)` is March 2001).
        let y = y + (m - 1).div_euclid(12);
        let m = (m - 1).rem_euclid(12) + 1;
        let y = if m <= 2 { y - 1 } else { y };
        let era = if y >= 0 { y } else { y - 399 } / 400;
        let yoe = y - era * 400;
        let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        era * 146097 + doe - 719468
    }};
}

macro_rules! civil_from_days_in {
    ($int:ty, $z:expr) => {{
        let z = <$int>::from($z) + 719468;
        let era = if z >= 0 { z } else { z - 146096 } / 146097;
        let doe = z - era * 146097;
        let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
        let y = yoe + era * 400;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let d = doy - (153 * mp + 2) / 5 + 1;
        let m = if mp < 10 { mp + 3 } else { mp - 9 };
        // An i64 day count plus the epoch offset has a year well inside i64.
        ((if m <= 2 { y + 1 } else { y }) as i64, m as i64, d as i64)
    }};
}

fn days_from_civil_wide(y: i64, m: i64, d: i64) -> i128 {
    if [y, m, d].iter().all(|part| NEAR.contains(part)) {
        i128::from(days_from_civil_in!(i64, y, m, d))
    } else {
        days_from_civil_in!(i128, y, m, d)
    }
}

/// Proleptic-Gregorian `(y, m, d)` for a days-since-1970-01-01 count (inverse of
/// [`days_from_civil`]).
pub fn civil_from_days(z: i64) -> (i64, i64, i64) {
    if NEAR.contains(&z) {
        civil_from_days_in!(i64, z)
    } else {
        civil_from_days_in!(i128, z)
    }
}

/// The VBA `Date` serial for a `(y, m, d)`.
pub fn ymd_to_serial(y: i64, m: i64, d: i64) -> f64 {
    let days = days_from_civil_wide(y, m, d) - i128::from(VBA_EPOCH_DAYS_FROM_UNIX);
    match i64::try_from(days) {
        Ok(days) => days as f64,
        Err(_) => days as f64,
    }
}

/// Proleptic-Gregorian leap year (divisible by 4, except centuries not divisible by 400).
pub fn is_leap_year(y: i64) -> bool {
    (y % 4 == 0 && y % 100 != 0) || y % 400 == 0
}

/// The number of days in month `m` (1-12) of proleptic-Gregorian year `y`.
pub fn days_in_month(y: i64, m: i64) -> i64 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap_year(y) => 29,
        2 => 28,
        _ => 30,
    }
}

pub(crate) fn serial_day_and_seconds(serial: f64) -> (i64, i64) {
    let mut day = serial.trunc() as i64;
    let frac = (serial - serial.trunc()).abs();
    let mut total = (frac * 86_400.0).round() as i64;
    if total >= 86_400 {
        day = day.saturating_add(1);
        total -= 86_400;
    }
    (day, total)
}

/// The `(year, month, day)` of a VBA `Date` serial.
pub fn serial_to_ymd(serial: f64) -> (i64, i64, i64) {
    let (day, _) = serial_day_and_seconds(serial);
    match day.checked_add(VBA_EPOCH_DAYS_FROM_UNIX) {
        Some(day) => civil_from_days(day),
        None => civil_from_days_in!(i128, i128::from(day) + i128::from(VBA_EPOCH_DAYS_FROM_UNIX)),
    }
}

/// The `(hour, minute, second)` of a VBA `Date` serial's time-of-day fraction.
pub fn serial_to_hms(serial: f64) -> (i64, i64, i64) {
    let (_, total) = serial_day_and_seconds(serial);
    (total / 3600, (total % 3600) / 60, total % 60)
}

/// The date Excel VBA formats a NaN with (vra1's conv-edges Format rows): 0000/01/01.
pub const NAN_DATE_YMD: (i64, i64, i64) = (0, 1, 1);

/// The time of day Excel VBA formats a NaN with: the seconds -2147483648 split by truncating
/// division into 16-bit hour, minute and second fields, 58837:65522:65528 (Format(NaN, "Long
/// Time") is "\u{172B}7:\u{19C8}2:\u{19C8}8").
pub const NAN_DATE_HMS: (i64, i64, i64) = (58837, 65522, 65528);

/// The `(year, month, day)` and `(hour, minute, second)` Format and CStr show for `serial`.
pub fn display_parts(serial: f64) -> ((i64, i64, i64), (i64, i64, i64)) {
    if serial.is_nan() {
        (NAN_DATE_YMD, NAN_DATE_HMS)
    } else {
        (serial_to_ymd(serial), serial_to_hms(serial))
    }
}

/// The 12-hour clock's hour: 12 for 0, `hour - 12` past 12 (a NaN date's 58837 shows as 58825).
pub fn hour_of_12(hour: i64) -> i64 {
    match hour {
        0 => 12,
        13.. => hour - 12,
        _ => hour,
    }
}

/// Write a date field of `width` digits (a one-digit field grows to two). Past 99 a two-digit
/// field is '0' + v / 10 then '0' + v % 10, as Excel VBA writes a NaN date's 58837 hours
/// (U+172B, '7').
pub fn push_date_field(out: &mut String, value: i64, width: usize) {
    use std::fmt::Write as _;
    if width > 2 || (0..100).contains(&value) || value < 0 {
        let _ = write!(out, "{value:0width$}");
        return;
    }
    for digit in [value / 10, value % 10] {
        let unit = u32::try_from(0x30 + digit).ok().and_then(char::from_u32);
        out.push(unit.unwrap_or('?'));
    }
}

/// VBA's General Date text uses the host's short date and long time formats.
pub fn format_general_date(serial: f64) -> String {
    crate::regional::current().format_general_date(serial)
}

/// VBA `Write #` date literal: `#YYYY-MM-DD HH:MM:SS#` (or `#YYYY-MM-DD#` at midnight) — the
/// locale-independent, machine-readable form `Write` emits (distinct from "General Date").
pub fn format_write_date(serial: f64) -> String {
    let (y, m, d) = serial_to_ymd(serial);
    let (h, mi, s) = serial_to_hms(serial);
    if (h, mi, s) == (0, 0, 0) {
        format!("#{y:04}-{m:02}-{d:02}#")
    } else {
        format!("#{y:04}-{m:02}-{d:02} {h:02}:{mi:02}:{s:02}#")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn near_and_far_days_count_alike() {
        for z in (-3_000_000..3_000_000).step_by(7) {
            assert_eq!(civil_from_days_in!(i64, z), civil_from_days_in!(i128, z));
            let (y, m, d) = civil_from_days(z);
            assert_eq!(days_from_civil(y, m, d), z);
            assert_eq!(
                i128::from(days_from_civil_in!(i64, y, m - 40, d + 9)),
                days_from_civil_in!(i128, y, m - 40, d + 9)
            );
        }
        for z in [*NEAR.start(), NEAR.start() - 1, *NEAR.end(), NEAR.end() + 1] {
            let (y, m, d) = civil_from_days(z);
            assert_eq!(days_from_civil(y, m, d), z);
        }
    }
    use crate::regional::{RegionalSettings, with_settings};

    fn format_us_date(serial: f64) -> String {
        with_settings(RegionalSettings::en_us(), || format_general_date(serial))
    }

    #[test]
    fn civil_calendar_round_trips_extreme_day_counts() {
        for day in [
            i64::MIN,
            i64::MIN + 1,
            -719_469,
            -1,
            0,
            i64::MAX - 1,
            i64::MAX,
        ] {
            let (year, month, date) = civil_from_days(day);
            assert!((1..=12).contains(&month));
            assert!((1..=days_in_month(year, month)).contains(&date));
            assert_eq!(days_from_civil(year, month, date), day);
        }
        assert_eq!(days_from_civil(i64::MAX, i64::MAX, i64::MAX), i64::MAX);
        assert_eq!(days_from_civil(i64::MIN, i64::MIN, i64::MIN), i64::MIN);
    }

    #[test]
    fn invalid_serial_display_cannot_overflow_calendar_math() {
        for serial in [
            f64::MIN,
            -1e30,
            1e30,
            f64::MAX,
            f64::NEG_INFINITY,
            f64::INFINITY,
            f64::NAN,
        ] {
            let (_, month, date) = serial_to_ymd(serial);
            assert!((1..=12).contains(&month));
            assert!((1..=31).contains(&date));
            let _ = format_general_date(serial);
            let _ = format_write_date(serial);
        }
        assert!(ymd_to_serial(i64::MAX, i64::MAX, i64::MAX).is_finite());
        assert!(ymd_to_serial(i64::MIN, i64::MIN, i64::MIN).is_finite());
    }

    #[test]
    fn general_date_date_only() {
        // 2020-01-15 (no time).
        let serial = ymd_to_serial(2020, 1, 15);
        assert_eq!(format_us_date(serial), "1/15/2020");
    }

    #[test]
    fn general_date_with_time() {
        // 2020-01-15 13:30:00 → 1:30:00 PM.
        let serial = ymd_to_serial(2020, 1, 15) + (13.0 * 3600.0 + 30.0 * 60.0) / 86_400.0;
        assert_eq!(format_us_date(serial), "1/15/2020 1:30:00 PM");
    }

    #[test]
    fn general_date_time_only_and_midnight() {
        // Epoch-date noon → time only.
        assert_eq!(format_us_date(0.5), "12:00:00 PM");
        // Exactly 0 (epoch midnight) → time only, 12:00:00 AM.
        assert_eq!(format_us_date(0.0), "12:00:00 AM");
    }

    #[test]
    fn negative_serial_uses_whole_number_date_part() {
        assert_eq!(format_us_date(-1.25), "12/29/1899 6:00:00 AM");
    }

    #[test]
    fn rounded_time_can_carry_to_next_date() {
        let almost_next_day = ymd_to_serial(2020, 1, 15) + 86_399.6 / 86_400.0;
        assert_eq!(format_us_date(almost_next_day), "1/16/2020");
    }

    #[test]
    fn write_date_form() {
        assert_eq!(
            format_write_date(ymd_to_serial(2020, 1, 15)),
            "#2020-01-15#"
        );
        let serial = ymd_to_serial(2020, 1, 15) + 0.5;
        assert_eq!(format_write_date(serial), "#2020-01-15 12:00:00#");
    }
}
