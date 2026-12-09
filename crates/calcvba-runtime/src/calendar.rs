//! The calendars VBA reads and writes dates in: Gregorian, and Hijri (tabular, the `Calendar =
//! vbCalHijri` setting).

use crate::{days_from_civil, days_in_month, serial_to_ymd, ymd_to_serial};
use std::cell::Cell;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Calendar {
    Gregorian,
    Hijri,
}

/// The Hijri months' names, full and abbreviated alike, in Windows' Arabic, whatever the region
/// (Excel 16.0.20625 under en-ZA, P_HijriMonths.1 to .24).
const HIJRI_MONTHS: [&str; 12] = [
    "\u{645}\u{62d}\u{631}\u{645}",
    "\u{635}\u{641}\u{631}",
    "\u{631}\u{628}\u{64a}\u{639} \u{627}\u{644}\u{627}\u{648}\u{644}",
    "\u{631}\u{628}\u{64a}\u{639} \u{627}\u{644}\u{62b}\u{627}\u{646}\u{64a}",
    "\u{62c}\u{645}\u{627}\u{62f}\u{649} \u{627}\u{644}\u{627}\u{648}\u{644}\u{649}",
    "\u{62c}\u{645}\u{627}\u{62f}\u{649} \u{627}\u{644}\u{62b}\u{627}\u{646}\u{64a}\u{629}",
    "\u{631}\u{62c}\u{628}",
    "\u{634}\u{639}\u{628}\u{627}\u{646}",
    "\u{631}\u{645}\u{636}\u{627}\u{646}",
    "\u{634}\u{648}\u{627}\u{644}",
    "\u{630}\u{648} \u{627}\u{644}\u{642}\u{639}\u{62f}\u{629}",
    "\u{630}\u{648} \u{627}\u{644}\u{62d}\u{62c}\u{629}",
];

thread_local! {
    static CURRENT: Cell<Calendar> = const { Cell::new(Calendar::Gregorian) };
}

/// The calendar dates are read and shown in: the `Calendar` property of the project running on
/// this thread, whose [`crate::object_owner::RuntimeObjectOwner`] keeps it between calls.
pub fn current() -> Calendar {
    CURRENT.get()
}

/// Set the running project's calendar. Code run under no owner has the thread's own, which
/// [`reset_thread`] puts back.
pub fn set_current(calendar: Calendar) {
    crate::object_owner::RuntimeObjectOwner::current().set_calendar(calendar);
    CURRENT.set(calendar);
}

/// The thread's own calendar, which code under no owner set, is Gregorian again.
pub fn reset_thread() {
    if crate::object_owner::RuntimeObjectOwner::current().id() == 0 {
        CURRENT.set(Calendar::Gregorian);
    }
}

/// Run under another owner's calendar; the one before.
pub(crate) fn replace_current(calendar: Calendar) -> Calendar {
    CURRENT.replace(calendar)
}

impl Calendar {
    pub fn days(self, year: i64, month: i64, day: i64) -> i64 {
        if self == Self::Gregorian {
            return days_from_civil(year, month, day);
        }
        let month = i128::from(month) - 1;
        let year = i128::from(year) + month.div_euclid(12);
        let day = i128::from(day) - 1;
        (i128::from(days_from_civil(622, 7, 18))
            + hijri_year_start(year)
            + hijri_month_start(month.rem_euclid(12))
            + day)
            .clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64
    }

    pub fn serial(self, year: i64, month: i64, day: i64) -> f64 {
        match self {
            Self::Gregorian => ymd_to_serial(year, month, day),
            Self::Hijri => {
                let epoch = days_from_civil(1899, 12, 30);
                (i128::from(self.days(year, month, day)) - i128::from(epoch)) as f64
            }
        }
    }

    pub fn parts(self, serial: f64) -> (i64, i64, i64) {
        let (year, month, day) = serial_to_ymd(serial);
        if self == Self::Gregorian {
            return (year, month, day);
        }
        let days =
            i128::from(days_from_civil(year, month, day)) - i128::from(days_from_civil(622, 7, 18));
        // A date before the calendar's first is its first (Excel: the Year of #1/1/100# is 1).
        if days < hijri_year_start(1) {
            return (1, 1, 1);
        }
        // Invert the 10,631 days of a 30-year Hijri cycle.
        let year = (30 * days + 10_646).div_euclid(10_631);
        let day_of_year = days - hijri_year_start(year);
        let month = (2 * day_of_year).div_euclid(59).min(11);
        let day = day_of_year - hijri_month_start(month) + 1;
        (year as i64, month as i64 + 1, day as i64)
    }

    pub fn month_days(self, year: i64, month: i64) -> i64 {
        match self {
            Self::Gregorian => days_in_month(year, month),
            Self::Hijri => self.days(year, month + 1, 1) - self.days(year, month, 1),
        }
    }
}

/// The Hijri month named in date text, and the text without its name.
pub(crate) fn hijri_month_in(text: &str) -> Option<(i64, String)> {
    let index = HIJRI_MONTHS.iter().position(|name| text.contains(name))?;
    let rest = text.replacen(HIJRI_MONTHS[index], " ", 1);
    Some((index as i64 + 1, rest))
}

/// The name of a Hijri month, 1 to 12.
pub fn hijri_month_name(month: i64) -> Option<&'static str> {
    let index = usize::try_from(month).ok()?.checked_sub(1)?;
    HIJRI_MONTHS.get(index).copied()
}

// Eleven years in each 30-year cycle add a day to the last month.
fn hijri_year_start(year: i128) -> i128 {
    354 * (year - 1) + (3 + 11 * year).div_euclid(30)
}

// Hijri months alternate between 30 and 29 days. The offset is zero-based.
fn hijri_month_start(month: i128) -> i128 {
    (59 * month + 1).div_euclid(2)
}
