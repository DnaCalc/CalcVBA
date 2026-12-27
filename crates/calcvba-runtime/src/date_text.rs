//! Date and time text as VBA reads it. CDate, CVDate, IsDate, DateValue, TimeValue, Format and
//! Let to a Date variable all read text this way: a time of day alone, a date with an optional
//! trailing time, month names, and numeric dates in the regional date order.

use crate::calendar::Calendar;

/// Why text is not a Date.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DateTextError {
    /// The text is not a date or a time.
    NotADate,
    /// The text is a date outside 1 January 100 to 31 December 9999.
    OutOfRange,
}

/// The serial of date or time text in `calendar`. A bare number is not date text (CDate's
/// numeric fallback is the caller's).
pub fn date_time_text_serial(s: &str, calendar: Calendar) -> Result<f64, DateTextError> {
    let s = s.trim();
    // Where the region writes 05.06.2026 a point stands in dates; elsewhere "1.2.3" is a time.
    if s.contains('.')
        && crate::regional::current().dates_have_points()
        && let Some((y, m, d)) = parse_date(s, calendar)
    {
        return in_date_range(calendar.serial(y, m, d));
    }
    if let Some(time) = parse_time_only(s) {
        return Ok(time);
    }
    if let Some((date_part, time_part)) = split_trailing_time(s).or_else(|| split_leading_time(s)) {
        let (y, m, d) = parse_date(date_part.trim(), calendar).ok_or(DateTextError::NotADate)?;
        let time = time_value_text(&time_part).ok_or(DateTextError::NotADate)?;
        let day = calendar.serial(y, m, d);
        return in_date_range(if day < 0.0 { day - time } else { day + time });
    }
    let (y, m, d) = parse_date(s, calendar).ok_or(DateTextError::NotADate)?;
    in_date_range(calendar.serial(y, m, d))
}

fn in_date_range(serial: f64) -> Result<f64, DateTextError> {
    if serial.is_finite() && (-657_434.0..2_958_466.0).contains(&serial.trunc()) {
        Ok(serial)
    } else {
        Err(DateTextError::OutOfRange)
    }
}

/// Validate a parsed date without applying DateSerial's month and day rollover. Day 30 of any
/// Hijri month is valid, and of a month of 29 is the first of the next (Excel, P_HijriMonths.51).
pub fn ymd_is_valid(y: i64, m: i64, d: i64, calendar: Calendar) -> bool {
    let days = match calendar {
        Calendar::Gregorian => calendar.month_days(y, m),
        Calendar::Hijri => 30,
    };
    (1..=12).contains(&m) && (1..=days).contains(&d)
}

/// The year, month and day of date text in `calendar` (no time of day), each in range.
pub fn parse_date(s: &str, calendar: Calendar) -> Option<(i64, i64, i64)> {
    let (y, m, d) = parse_date_raw(s, calendar)?;
    ymd_is_valid(y, m, d, calendar).then_some((y, m, d))
}

/// TimeValue's reading of text: a time alone, the time of a date and time, or 0 for a date.
pub fn time_value_text(s: &str) -> Option<f64> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    if let Some((date_part, time_part)) = split_trailing_time(s) {
        parse_date(date_part.trim(), crate::calendar::current())?;
        return parse_time_only(&time_part);
    }
    if let Some(time) = parse_time_only(s) {
        let date = s.contains('.')
            && crate::regional::current().dates_have_points()
            && parse_date(s, crate::calendar::current()).is_some();
        return Some(if date { 0.0 } else { time });
    }
    if let Some((date_part, time_part)) = split_leading_time(s) {
        parse_date(date_part, Calendar::Gregorian)?;
        return parse_time_only(&time_part);
    }
    // A date with no time of day has the time 0.
    parse_date(s, crate::calendar::current()).map(|_| 0.0)
}

/// Date text and its trailing time ("2020/01/02 13:30", "Jan 5 3 PM"), split.
pub fn split_trailing_time(s: &str) -> Option<(&str, String)> {
    let (before, last) = s.trim().rsplit_once(' ')?;
    if is_designator(last) {
        let (date_part, time_part) = before.trim_end().rsplit_once(' ')?;
        if time_part.contains([':', '.']) || time_part.bytes().all(|b| b.is_ascii_digit()) {
            return Some((date_part.trim(), format!("{time_part} {last}")));
        }
    } else if last.contains(':') {
        return Some((before.trim(), last.trim().to_string()));
    }
    None
}

/// Date text and the time before it, split (Excel reads "1:30 a 2020/01/02" as 2 January 2020
/// at 1:30 AM, and "1.30 2020/01/02" and "1 a 2020/01/02"; wfx1's conv-text-edges and
/// numtext-shape).
fn split_leading_time(s: &str) -> Option<(&str, String)> {
    let (time, rest) = s.trim().split_once(' ')?;
    let rest = rest.trim_start();
    let (date, time) = match rest.split_once(' ') {
        Some((designator, date)) if is_designator(designator) => {
            (date.trim(), format!("{time} {designator}"))
        }
        _ => (rest, time.to_string()),
    };
    parse_time_only(&time).map(|_| (date, time))
}

/// Digits that can be a part of a date or time: Excel takes 31, zeros in front and all, and
/// reads text with 32 as a number if it is one (wfx1's numtext-shape).
fn is_number(s: &str) -> bool {
    s.len() < 32 && s.bytes().all(|b| b.is_ascii_digit())
}

fn is_designator(s: &str) -> bool {
    ["am", "pm", "a", "p"]
        .iter()
        .any(|designator| s.eq_ignore_ascii_case(designator))
}

/// A time of day alone ("13:30", "1.2.3", "3 PM", "1:30 a") as a fraction of a day.
pub fn parse_time_only(s: &str) -> Option<f64> {
    let mut text = s.trim();
    if text.contains('.') && !crate::regional::current().points_in_times {
        return None;
    }
    let mut meridian = None;
    let lower = text.to_ascii_lowercase();
    if lower.ends_with("am") || lower.ends_with("pm") {
        meridian = Some(&lower[lower.len() - 2..]);
        text = text[..text.len() - 2].trim_end();
    } else if lower.ends_with('a') || lower.ends_with('p') {
        // The one-letter designators, as in a date literal (Excel reads "1:30 a" as 1:30 AM).
        meridian = Some(if lower.ends_with('a') { "am" } else { "pm" });
        text = text[..text.len() - 1].trim_end();
    }

    let parts: Vec<&str> = text.split([':', '.']).collect();
    // `3 PM` is a time; a bare number is not.
    let one_part_with_meridian = parts.len() == 1 && meridian.is_some();
    if !(2..=3).contains(&parts.len()) && !one_part_with_meridian {
        return None;
    }
    if parts.iter().any(|part| {
        let part = part.trim();
        part.is_empty() || !is_number(part)
    }) {
        return None;
    }
    let mut h = parts[0].trim().parse::<i64>().ok()?;
    let m = match parts.get(1) {
        Some(value) => value.trim().parse::<i64>().ok()?,
        None => 0,
    };
    let sec = match parts.get(2) {
        Some(value) => value.trim().parse::<i64>().ok()?,
        None => 0,
    };
    if !(0..=59).contains(&m) || !(0..=59).contains(&sec) {
        return None;
    }
    match meridian {
        Some("am") => {
            if !(0..=23).contains(&h) {
                return None;
            }
            if h == 12 {
                h = 0;
            }
        }
        Some("pm") => {
            if !(0..=23).contains(&h) {
                return None;
            }
            if h < 12 {
                h += 12;
            }
        }
        _ if !(0..=23).contains(&h) => return None,
        _ => {}
    }
    Some((h as f64 * 3600.0 + m as f64 * 60.0 + sec as f64) / 86400.0)
}

fn parse_date_raw(s: &str, calendar: Calendar) -> Option<(i64, i64, i64)> {
    use crate::regional::DateOrder;
    let region = crate::regional::current();
    let window = |year| match (calendar, year) {
        (Calendar::Hijri, 0..=99) => year + 1400,
        (Calendar::Hijri, _) => year,
        (Calendar::Gregorian, _) => region.expand_year(year),
    };
    let named = match calendar {
        Calendar::Gregorian => None,
        Calendar::Hijri => crate::calendar::hijri_month_in(s),
    };
    let (mut month, s) = match &named {
        Some((month, rest)) => (Some(*month), rest.trim()),
        None => (None, s.trim()),
    };
    let mut nums: Vec<i64> = Vec::new();
    let mut first_token_len = 0;
    let mut last_token_len = 0;
    // Where dates have points the months have the region's names alone: "13. March 2026" is a
    // type mismatch in de-DE, cs-CZ, pl-PL and tr-TR. Thailand, whose times have no points, reads
    // it (Excel 16.0.20729, dc-jiaqa).
    let points = region.dates_have_points();
    let day_point = !region.points_in_times;
    for tok in s
        .split(|c| matches!(c, ' ' | ',' | '\t' | '/' | '-') || points && c == '.')
        .filter(|t| !t.is_empty())
    {
        if calendar == Calendar::Gregorian
            && let Some(m) = region
                .month_of_name(tok)
                .or_else(|| (!points).then(|| month_from_name(tok)).flatten())
        {
            if month.replace(m).is_some() {
                return None;
            }
        } else if let tok = tok.strip_suffix('.').filter(|_| day_point).unwrap_or(tok)
            && is_number(tok)
        {
            if nums.is_empty() && month.is_none() {
                first_token_len = tok.len();
            }
            last_token_len = tok.len();
            nums.push(tok.parse::<i64>().ok()?);
        } else {
            return None;
        }
    }
    match (month, nums.as_slice()) {
        // Month name, day and year in either order: `31-Jan-95`, `Jan 5, 2000`, `5 January 2000`.
        (Some(m), [a, b]) => {
            let (day, year) = if *a > 31 { (*b, *a) } else { (*a, *b) };
            Some((window(year), m, day))
        }
        // Month name and one number: a day of this year (`Dec 30`) or a year (`Jan 2000`).
        (Some(m), [n]) if *n > 31 => Some((window(*n), m, 1)),
        (Some(m), [n]) => Some((current_year(calendar), m, *n)),
        // A full year at the front establishes the ISO order independently of locale.
        (None, [a, b, c]) => {
            if first_token_len >= 3 || (*a > 31 && region.date_order != DateOrder::YearMonthDay) {
                return Some((*a, *b, *c));
            }
            if region.date_order == DateOrder::YearMonthDay && last_token_len <= 2 {
                let year = window(*a);
                if ymd_is_valid(year, *b, *c, calendar) {
                    return Some((year, *b, *c));
                }
            }
            let year = window(*c);
            let (month, day) = match region.date_order {
                DateOrder::DayMonthYear => (*b, *a),
                _ => (*a, *b),
            };
            // The region's order comes first, and the other one where that gives no date: "13/1/2020"
            // is 13 January also where the month is written first.
            if ymd_is_valid(year, month, day, calendar) {
                Some((year, month, day))
            } else {
                Some((year, day, month))
            }
        }
        // A numeric month and day without a year use this calendar year; two numbers that are
        // not a day of this year are a month and a year (Excel: "1,000" and "1 00" are
        // 1 January 2000).
        (None, [a, b]) => {
            let year = current_year(calendar);
            let (month, day) = match region.date_order {
                DateOrder::DayMonthYear => (*b, *a),
                _ => (*a, *b),
            };
            // "1.30" is 30 January also where the day is written first (Excel 16.0.20729 in de-DE).
            if ymd_is_valid(year, month, day, calendar) {
                Some((year, month, day))
            } else if ymd_is_valid(year, day, month, calendar) {
                Some((year, day, month))
            } else {
                Some((window(*b), *a, 1))
            }
        }
        _ => None,
    }
}

/// The current year in the selected calendar.
pub fn current_year(calendar: Calendar) -> i64 {
    calendar.parts(crate::date::current_date_serial()).0
}

/// The 1-based month number for a month name or its 3-letter prefix (`Jan`,
/// `January`, `jan.`, …). Each English month's 3-letter prefix is unique.
fn month_from_name(tok: &str) -> Option<i64> {
    const ABBR: [&str; 12] = [
        "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
    ];
    let t = tok.trim().trim_end_matches('.').to_ascii_lowercase();
    if t.len() < 3 {
        return None;
    }
    ABBR.iter()
        .position(|a| t.starts_with(a))
        .map(|i| i as i64 + 1)
}

#[cfg(test)]
mod tests {
    use super::{Calendar, DateTextError, date_time_text_serial};
    use crate::regional::{DateOrder, RegionalSettings, with_settings};

    #[test]
    fn times_dates_and_dates_with_times_read_as_serials() {
        with_settings(RegionalSettings::en_us(), || {
            let read = |s: &str| date_time_text_serial(s, Calendar::Gregorian);
            assert_eq!(read("13:30"), Ok(0.5625));
            assert_eq!(read("1.5"), Ok(65.0 / 1440.0));
            assert_eq!(read(" 2026-02-28 "), Ok(46_081.0));
            assert_eq!(read("February 28, 2026"), Ok(46_081.0));
            assert_eq!(read("2026-02-28 12:00"), Ok(46_081.5));
            assert_eq!(read("1:30 a 2020/01/02"), Ok(43_832.062_5));
            assert_eq!(read("1:30 a b"), Err(DateTextError::NotADate));
            // wfx1's numtext-shape.
            assert_eq!(read("1 p 2020/01/02"), Ok(43_832.0 + 13.0 / 24.0));
            assert_eq!(read("1.30 2020/01/02"), Ok(43_832.062_5));
            assert_eq!(read("1.30 p 2020/01/02"), Ok(43_832.562_5));
            assert_eq!(read("Jan. 5, 2020"), Ok(43_835.0));
            let digits = format!("1.{}1", "0".repeat(30));
            assert_eq!(read(&digits), Ok(61.0 / 1440.0));
            let digits = format!("1.{}1", "0".repeat(31));
            assert_eq!(read(&digits), Err(DateTextError::NotADate));
            for text in [
                "13/1/2020",
                "1/13/2020",
                "13-01-2020",
                "13-1-20",
                "13-01-2020 0:00",
            ] {
                assert_eq!(read(text), Ok(43_843.0), "{text}");
            }
            // Text that both orders can read keeps the region's: 6 May here.
            assert_eq!(read("05-06-2020"), Ok(43_957.0));
            assert_eq!(read("31/2/2020"), Err(DateTextError::NotADate));
            assert_eq!(read("2/30/2020"), Err(DateTextError::NotADate));
            assert_eq!(read("1.5e3"), Err(DateTextError::NotADate));
            // Another region's point and names are none here.
            assert_eq!(read("13.01.2020"), Err(DateTextError::NotADate));
            assert_eq!(read("13 März 2020"), Err(DateTextError::NotADate));
            assert_eq!(read("10000-01-01"), Err(DateTextError::OutOfRange));
        });
    }

    /// The year comes first in South Africa's dates, also a year of two digits. CDate read
    /// "1/1/29" and "13/1/2020" this way in Excel 16.0 (P_CDate.39 and .22), and DATEVALUE
    /// "13/02/01".
    #[test]
    fn a_two_digit_year_comes_first_where_the_region_writes_it_first() {
        with_settings(RegionalSettings::en_za(), || {
            let read = |s: &str| date_time_text_serial(s, Calendar::Gregorian);
            assert_eq!(read("1/1/29"), Ok(36_920.0));
            assert_eq!(read("13/02/01"), Ok(41_306.0));
            assert_eq!(read("13-1-20"), Ok(41_294.0));
            assert_eq!(read("13/1/2020"), Ok(43_843.0));
        });
    }

    #[test]
    fn dates_have_points_and_month_names_where_the_region_writes_them() {
        let mut germany = RegionalSettings {
            date_order: DateOrder::DayMonthYear,
            short_date: "dd.MM.yyyy".into(),
            decimal_separator: ",".into(),
            group_separator: ".".into(),
            ..RegionalSettings::en_us()
        };
        germany.months[2] = "März".into();
        germany.abbreviated_months[2] = "Mrz".into();
        with_settings(germany, || {
            let read = |s: &str| date_time_text_serial(s, Calendar::Gregorian);
            for text in [
                "13.03.2020",
                "13.3.20",
                "13. März 2020",
                "13-mrz-2020",
                "13/3/2020",
                "2020-03-13",
            ] {
                assert_eq!(read(text), Ok(43_903.0), "{text}");
            }
            assert_eq!(read("05.06.20"), Ok(43_987.0));
            assert_eq!(read("1.30"), read("30.1"));
            assert_eq!(read("13.03.2020 12:00"), Ok(43_903.5));
            assert_eq!(read("13:30"), Ok(0.5625));
            assert_eq!(super::time_value_text("05.06.20"), Some(0.0));
            assert_eq!(super::time_value_text("13.03.2020 12:00"), Some(0.5));
            assert_eq!(read("31.02.2020"), Err(DateTextError::NotADate));
            assert_eq!(read("13. March 2020"), Err(DateTextError::NotADate));
        });
        let hungary = RegionalSettings {
            date_order: DateOrder::YearMonthDay,
            short_date: "yyyy. MM. dd.".into(),
            ..RegionalSettings::en_us()
        };
        with_settings(hungary, || {
            let read = |s: &str| date_time_text_serial(s, Calendar::Gregorian);
            assert_eq!(read("5.6.2026"), Err(DateTextError::NotADate));
            assert_eq!(read("12.0"), Ok(0.5));
        });
        let thailand = RegionalSettings {
            date_order: DateOrder::DayMonthYear,
            short_date: "d/M/yyyy".into(),
            points_in_times: false,
            ..RegionalSettings::en_us()
        };
        with_settings(thailand, || {
            let read = |s: &str| date_time_text_serial(s, Calendar::Gregorian);
            assert_eq!(read("1.30"), Err(DateTextError::NotADate));
            assert_eq!(read("12:00"), Ok(0.5));
            assert_eq!(read("13. March 2020"), Ok(43_903.0));
        });
    }
}
