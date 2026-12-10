//! Win32 `SYSTEMTIME` and `TIME_ZONE_INFORMATION` for the emulated kernel32 time entries.
//!
//! The host zone is the POSIX rule libc applies: the `TZ` string itself, or the footer of the TZif
//! file `TZ` names (`/etc/localtime` when it is unset; RFC 8536). It maps onto the documented
//! structure: `Bias` is the standard offset (`UTC = local + bias`), `DaylightBias` the daylight
//! saving delta, and `Mm.w.d/time` is the relative date form (`wYear` 0, `wDay` the occurrence,
//! 5 the last). A rule time outside one day moves the weekday and keeps the occurrence; a Julian
//! day becomes an absolute date in the year asked for. When the host identifies its IANA zone,
//! the portable structure uses the matching Windows standard and daylight names from the
//! en-US UI capture (dc-8svfs.7).
//!
//! The conversions apply a structure's rule in the year of the time converted: daylight time
//! runs from `DaylightDate` (in standard local time) to `StandardDate` (in daylight local time),
//! across the year end when it starts later in the year than it ends.

use std::path::{Path, PathBuf};

const MS_PER_DAY: i64 = 86_400_000;

/// A `SYSTEMTIME`, field by field.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) struct SystemTime {
    pub year: u16,
    pub month: u16,
    pub day_of_week: u16,
    pub day: u16,
    pub hour: u16,
    pub minute: u16,
    pub second: u16,
    pub milliseconds: u16,
}

impl SystemTime {
    fn from_bytes(bytes: &[u8]) -> Self {
        let word = |index: usize| u16::from_le_bytes([bytes[index * 2], bytes[index * 2 + 1]]);
        Self {
            year: word(0),
            month: word(1),
            day_of_week: word(2),
            day: word(3),
            hour: word(4),
            minute: word(5),
            second: word(6),
            milliseconds: word(7),
        }
    }

    fn to_bytes(self) -> [u8; 16] {
        let words = [
            self.year,
            self.month,
            self.day_of_week,
            self.day,
            self.hour,
            self.minute,
            self.second,
            self.milliseconds,
        ];
        let mut bytes = [0; 16];
        for (chunk, word) in bytes.chunks_exact_mut(2).zip(words) {
            chunk.copy_from_slice(&word.to_le_bytes());
        }
        bytes
    }

    /// Reads a `SYSTEMTIME` from caller storage.
    ///
    /// # Safety
    /// `pointer` addresses 16 readable bytes.
    pub unsafe fn read(pointer: *const u8) -> Self {
        // SAFETY: guaranteed by the caller.
        Self::from_bytes(&unsafe { pointer.cast::<[u8; 16]>().read_unaligned() })
    }

    /// Writes this `SYSTEMTIME` into caller storage.
    ///
    /// # Safety
    /// `pointer` addresses 16 writable bytes.
    pub unsafe fn write(self, pointer: *mut u8) {
        // SAFETY: guaranteed by the caller.
        unsafe { pointer.cast::<[u8; 16]>().write_unaligned(self.to_bytes()) };
    }

    /// The time at `ms` milliseconds after 1970-01-01T00:00, with its weekday, in the years a
    /// SYSTEMTIME converts from (1601 to 30827).
    pub fn from_unix_ms(ms: i64) -> Option<Self> {
        Self::at_unix_ms(ms).filter(|time| time.year <= 30827)
    }

    /// The time at `ms` milliseconds after 1970-01-01T00:00, with its weekday, from 1601 to the
    /// last FILETIME (in year 30828).
    pub fn at_unix_ms(ms: i64) -> Option<Self> {
        let days = ms.div_euclid(MS_PER_DAY);
        let rest = ms.rem_euclid(MS_PER_DAY);
        let (year, month, day) = civil_from_days(days);
        if !(1601..=30828).contains(&year) {
            return None;
        }
        Some(Self {
            year: year as u16,
            month: month as u16,
            day_of_week: weekday(days) as u16,
            day: day as u16,
            hour: (rest / 3_600_000) as u16,
            minute: (rest / 60_000 % 60) as u16,
            second: (rest / 1000 % 60) as u16,
            milliseconds: (rest % 1000) as u16,
        })
    }

    /// Milliseconds after 1970-01-01T00:00 for a valid date and time (the weekday is not read).
    pub fn to_unix_ms(self) -> Option<i64> {
        let valid = (1601..=30827).contains(&self.year)
            && (1..=12).contains(&self.month)
            && (1..=days_in_month(i64::from(self.year), u32::from(self.month)))
                .contains(&u32::from(self.day))
            && self.hour < 24
            && self.minute < 60
            && self.second < 60
            && self.milliseconds < 1000;
        valid.then(|| {
            days_from_civil(
                i64::from(self.year),
                u32::from(self.month),
                u32::from(self.day),
            ) * MS_PER_DAY
                + self.time_of_day_ms()
        })
    }

    fn time_of_day_ms(self) -> i64 {
        i64::from(self.hour) * 3_600_000
            + i64::from(self.minute) * 60_000
            + i64::from(self.second) * 1000
            + i64::from(self.milliseconds)
    }
}

/// A `TIME_ZONE_INFORMATION`.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(super) struct ZoneInformation {
    pub bias: i32,
    pub standard_name: [u16; 32],
    pub standard_date: SystemTime,
    pub standard_bias: i32,
    pub daylight_name: [u16; 32],
    pub daylight_date: SystemTime,
    pub daylight_bias: i32,
}

impl ZoneInformation {
    const BYTES: usize = calcvba_runtime::win32_declare::TIME_ZONE_INFORMATION_BYTES;

    /// Reads a `TIME_ZONE_INFORMATION` from caller storage.
    ///
    /// # Safety
    /// `pointer` addresses 172 readable bytes.
    pub unsafe fn read(pointer: *const u8) -> Self {
        // SAFETY: guaranteed by the caller.
        let bytes = unsafe { pointer.cast::<[u8; Self::BYTES]>().read_unaligned() };
        let long = |at: usize| i32::from_le_bytes(bytes[at..at + 4].try_into().expect("4 bytes"));
        let name = |at: usize| {
            let mut name = [0u16; 32];
            for (index, unit) in name.iter_mut().enumerate() {
                *unit = u16::from_le_bytes([bytes[at + index * 2], bytes[at + index * 2 + 1]]);
            }
            name
        };
        Self {
            bias: long(0),
            standard_name: name(4),
            standard_date: SystemTime::from_bytes(&bytes[68..84]),
            standard_bias: long(84),
            daylight_name: name(88),
            daylight_date: SystemTime::from_bytes(&bytes[152..168]),
            daylight_bias: long(168),
        }
    }

    /// Writes this structure into caller storage.
    ///
    /// # Safety
    /// `pointer` addresses 172 writable bytes.
    pub unsafe fn write(&self, pointer: *mut u8) {
        let mut bytes = [0u8; Self::BYTES];
        let mut name = |at: usize, name: &[u16; 32]| {
            for (index, unit) in name.iter().enumerate() {
                bytes[at + index * 2..at + index * 2 + 2].copy_from_slice(&unit.to_le_bytes());
            }
        };
        name(4, &self.standard_name);
        name(88, &self.daylight_name);
        bytes[0..4].copy_from_slice(&self.bias.to_le_bytes());
        bytes[68..84].copy_from_slice(&self.standard_date.to_bytes());
        bytes[84..88].copy_from_slice(&self.standard_bias.to_le_bytes());
        bytes[152..168].copy_from_slice(&self.daylight_date.to_bytes());
        bytes[168..172].copy_from_slice(&self.daylight_bias.to_le_bytes());
        // SAFETY: guaranteed by the caller.
        unsafe { pointer.cast::<[u8; Self::BYTES]>().write_unaligned(bytes) };
    }

    /// Whether the structure has daylight saving time (both transition dates are given).
    pub fn has_daylight(&self) -> bool {
        self.standard_date.month != 0 && self.daylight_date.month != 0
    }

    /// The local milliseconds of a transition in `year`, in the clock in force before it;
    /// `None` when an absolute date names another year. `Err` for an invalid date.
    fn transition(date: SystemTime, year: i64) -> Result<Option<i64>, ()> {
        let time_valid = date.hour < 24
            && date.minute < 60
            && date.second < 60
            && date.milliseconds < 1000
            && (1..=12).contains(&date.month);
        if !time_valid {
            return Err(());
        }
        let month = u32::from(date.month);
        if date.year != 0 {
            let day = u32::from(date.day);
            if !(1..=days_in_month(i64::from(date.year), month)).contains(&day) {
                return Err(());
            }
            if i64::from(date.year) != year {
                return Ok(None);
            }
            return Ok(Some(
                days_from_civil(year, month, day) * MS_PER_DAY + date.time_of_day_ms(),
            ));
        }
        // Excel 16.0.20625 (vbe2, tz1 badDow): a rule whose wDayOfWeek is 7 converts (a July time
        // under the US rule is daylight time as before), where a wDay of 6, a month of 13 or an
        // hour of 24 fail with 87. The weekday is taken modulo seven here.
        if !(1..=5).contains(&date.day) {
            return Err(());
        }
        let first = days_from_civil(year, month, 1);
        let mut day = 1
            + (i64::from(date.day_of_week) - weekday(first)).rem_euclid(7)
            + (i64::from(date.day) - 1) * 7;
        if day > i64::from(days_in_month(year, month)) {
            day -= 7;
        }
        Ok(Some((first + day - 1) * MS_PER_DAY + date.time_of_day_ms()))
    }

    /// Daylight time's start and end in `year`, both in local milliseconds; `None` when the
    /// year has no daylight saving time.
    fn daylight_span(&self, year: i64) -> Result<Option<(i64, i64)>, ()> {
        if !self.has_daylight() {
            return Ok(None);
        }
        let start = Self::transition(self.daylight_date, year)?;
        let end = Self::transition(self.standard_date, year)?;
        Ok(start.zip(end))
    }

    fn standard_offset_ms(&self) -> i64 {
        let bias = if self.has_daylight() {
            self.bias + self.standard_bias
        } else {
            self.bias
        };
        i64::from(bias) * 60_000
    }

    fn daylight_offset_ms(&self) -> i64 {
        i64::from(self.bias + self.daylight_bias) * 60_000
    }

    /// Whether daylight time is in force at `utc_ms`.
    pub fn daylight_at_utc(&self, utc_ms: i64) -> Result<bool, ()> {
        let (year, _, _) = civil_from_days(utc_ms.div_euclid(MS_PER_DAY));
        let Some((start, end)) = self.daylight_span(year)? else {
            return Ok(false);
        };
        let start = start + self.standard_offset_ms();
        let end = end + self.daylight_offset_ms();
        Ok(in_span(utc_ms, start, end))
    }

    /// `SystemTimeToTzSpecificLocalTime`.
    pub fn to_local(&self, utc: SystemTime) -> Option<SystemTime> {
        let utc = SystemTime::to_unix_ms(utc)?;
        let offset = if self.daylight_at_utc(utc).ok()? {
            self.daylight_offset_ms()
        } else {
            self.standard_offset_ms()
        };
        SystemTime::from_unix_ms(utc - offset)
    }

    /// `TzSpecificLocalTimeToSystemTime`: a local time from the daylight start (standard clock)
    /// up to the daylight end (daylight clock) is daylight time.
    pub fn to_utc(&self, local: SystemTime) -> Option<SystemTime> {
        let year = i64::from(local.year);
        let local = SystemTime::to_unix_ms(local)?;
        let daylight = self
            .daylight_span(year)
            .ok()?
            .is_some_and(|(start, end)| in_span(local, start, end));
        let offset = if daylight {
            self.daylight_offset_ms()
        } else {
            self.standard_offset_ms()
        };
        SystemTime::from_unix_ms(local + offset)
    }
}

/// Whether `at` falls in `[start, end)`, or outside `[end, start)` when the span wraps the year.
fn in_span(at: i64, start: i64, end: i64) -> bool {
    if start < end {
        (start..end).contains(&at)
    } else if start > end {
        !(end..start).contains(&at)
    } else {
        false
    }
}

/// A POSIX `TZ` date.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum RuleDate {
    /// `Mm.w.d`: the `w`th (5: last) weekday `d` of month `m`.
    MonthWeekDay { month: u16, week: u16, weekday: u16 },
    /// `Jn`: day 1-365, February 29 never counted.
    Julian(u16),
    /// `n`: day 0-365, February 29 counted.
    ZeroBased(u16),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct DaylightRule {
    /// Seconds west of UTC, as POSIX writes offsets.
    offset: i32,
    start: (RuleDate, i32),
    end: (RuleDate, i32),
}

/// A POSIX `TZ` rule: the standard offset and an optional daylight rule.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct PosixZone {
    /// Seconds west of UTC.
    offset: i32,
    daylight: Option<DaylightRule>,
}

impl PosixZone {
    pub fn parse(text: &str) -> Option<Self> {
        let mut parser = Parser {
            text: text.as_bytes(),
            at: 0,
        };
        parser.name()?;
        let offset = parser.offset(24)?;
        if parser.done() {
            return Some(Self {
                offset,
                daylight: None,
            });
        }
        parser.name()?;
        let daylight_offset = if parser.done() || parser.peek() == Some(b',') {
            offset - 3600
        } else {
            parser.offset(24)?
        };
        let (start, end) = if parser.eat(b',') {
            let start = parser.date_time()?;
            if !parser.eat(b',') {
                return None;
            }
            (start, parser.date_time()?)
        } else {
            // POSIX leaves a missing rule to the implementation; glibc uses the US rule.
            (
                (
                    RuleDate::MonthWeekDay {
                        month: 3,
                        week: 2,
                        weekday: 0,
                    },
                    7200,
                ),
                (
                    RuleDate::MonthWeekDay {
                        month: 11,
                        week: 1,
                        weekday: 0,
                    },
                    7200,
                ),
            )
        };
        if !parser.done() {
            return None;
        }
        Some(Self {
            offset,
            daylight: Some(DaylightRule {
                offset: daylight_offset,
                start,
                end,
            }),
        })
    }

    /// A zone at a fixed offset, `east` seconds ahead of UTC.
    pub fn fixed(east: i32) -> Self {
        Self {
            offset: -east,
            daylight: None,
        }
    }

    /// The structure `GetTimeZoneInformation` fills for this zone in `year`.
    pub fn information(&self, year: i64) -> ZoneInformation {
        let mut information = ZoneInformation {
            bias: self.offset / 60,
            ..ZoneInformation::default()
        };
        let Some(daylight) = self.daylight else {
            // Excel 16.0.20625 on South Africa Standard Time (vbe2, tz1 host): no transition
            // dates and DaylightBias -60 all the same.
            information.daylight_bias = -60;
            return information;
        };
        // RFC 8536 3.3.1: daylight time all year is a start on January 1 at 00:00 and an end
        // on December 31 at 24:00 plus the daylight delta.
        let delta = self.offset - daylight.offset;
        let all_year = matches!(
            daylight.start,
            (RuleDate::ZeroBased(0) | RuleDate::Julian(1), 0)
        ) && daylight.end == (RuleDate::Julian(365), 86_400 + delta);
        if all_year {
            information.bias = daylight.offset / 60;
            return information;
        }
        information.daylight_bias = -delta / 60;
        information.daylight_date = rule_system_time(daylight.start, year);
        information.standard_date = rule_system_time(daylight.end, year);
        information
    }
}

/// A rule date and time as a `SYSTEMTIME` transition date.
fn rule_system_time((date, time): (RuleDate, i32), year: i64) -> SystemTime {
    let shift = i64::from(time).div_euclid(86_400);
    let seconds = i64::from(time).rem_euclid(86_400);
    let mut system = SystemTime {
        hour: (seconds / 3600) as u16,
        minute: (seconds / 60 % 60) as u16,
        second: (seconds % 60) as u16,
        ..SystemTime::default()
    };
    let day_of_year = match date {
        RuleDate::MonthWeekDay {
            month,
            week,
            weekday,
        } => {
            system.month = month;
            system.day = week;
            system.day_of_week = (i64::from(weekday) + shift).rem_euclid(7) as u16;
            return system;
        }
        RuleDate::Julian(day) => {
            let leap = days_in_month(year, 2) == 29;
            i64::from(day) - 1 + i64::from(leap && day >= 60)
        }
        RuleDate::ZeroBased(day) => i64::from(day),
    };
    let days = days_from_civil(year, 1, 1) + day_of_year + shift;
    let (year, month, day) = civil_from_days(days);
    system.year = year.clamp(0, i64::from(u16::MAX)) as u16;
    system.month = month as u16;
    system.day = day as u16;
    system.day_of_week = weekday(days) as u16;
    system
}

struct Parser<'a> {
    text: &'a [u8],
    at: usize,
}

impl Parser<'_> {
    fn peek(&self) -> Option<u8> {
        self.text.get(self.at).copied()
    }

    fn done(&self) -> bool {
        self.at == self.text.len()
    }

    fn eat(&mut self, byte: u8) -> bool {
        let eaten = self.peek() == Some(byte);
        self.at += usize::from(eaten);
        eaten
    }

    /// A zone abbreviation: three or more letters, or `<...>`.
    fn name(&mut self) -> Option<()> {
        let start = self.at;
        if self.eat(b'<') {
            while self
                .peek()
                .is_some_and(|byte| byte.is_ascii_alphanumeric() || byte == b'+' || byte == b'-')
            {
                self.at += 1;
            }
            let len = self.at - start - 1;
            return (self.eat(b'>') && len >= 3).then_some(());
        }
        while self.peek().is_some_and(|byte| byte.is_ascii_alphabetic()) {
            self.at += 1;
        }
        (self.at - start >= 3).then_some(())
    }

    fn number(&mut self, max_digits: usize) -> Option<i32> {
        let start = self.at;
        while self.at - start < max_digits && self.peek().is_some_and(|byte| byte.is_ascii_digit())
        {
            self.at += 1;
        }
        std::str::from_utf8(&self.text[start..self.at])
            .ok()?
            .parse()
            .ok()
    }

    /// `[+-]hh[:mm[:ss]]` in seconds, hours at most `max_hours`.
    fn offset(&mut self, max_hours: i32) -> Option<i32> {
        let sign = if self.eat(b'-') {
            -1
        } else {
            self.eat(b'+');
            1
        };
        let hours = self.number(3)?;
        let mut seconds = hours * 3600;
        if self.eat(b':') {
            let minutes = self.number(2).filter(|minutes| *minutes < 60)?;
            seconds += minutes * 60;
            if self.eat(b':') {
                seconds += self.number(2).filter(|seconds| *seconds < 60)?;
            }
        }
        (hours <= max_hours).then_some(sign * seconds)
    }

    fn date_time(&mut self) -> Option<(RuleDate, i32)> {
        let date = if self.eat(b'M') {
            let month = self.number(2).filter(|month| (1..=12).contains(month))?;
            let week = self
                .eat(b'.')
                .then(|| self.number(1))
                .flatten()
                .filter(|week| (1..=5).contains(week))?;
            let weekday = self
                .eat(b'.')
                .then(|| self.number(1))
                .flatten()
                .filter(|weekday| (0..=6).contains(weekday))?;
            RuleDate::MonthWeekDay {
                month: month as u16,
                week: week as u16,
                weekday: weekday as u16,
            }
        } else if self.eat(b'J') {
            RuleDate::Julian(self.number(3).filter(|day| (1..=365).contains(day))? as u16)
        } else {
            RuleDate::ZeroBased(self.number(3).filter(|day| (0..=365).contains(day))? as u16)
        };
        // RFC 8536 3.3.1 extends a rule time to -167..167 hours.
        let time = if self.eat(b'/') {
            self.offset(167)?
        } else {
            7200
        };
        Some((date, time))
    }
}

/// The host's zone rule, as libc reads it: `TZ` names a TZif file (relative to `TZDIR`, or
/// `/usr/share/zoneinfo`) or is a POSIX rule itself; unset means `/etc/localtime`. A rule this
/// cannot read is the current offset libc reports, with no daylight time.
pub(super) fn host_zone() -> PosixZone {
    host_rule_text()
        .and_then(|text| PosixZone::parse(&text))
        .unwrap_or_else(|| PosixZone::fixed(libc_offset_now()))
}

/// The host zone's rule and Windows names. A POSIX rule alone identifies offsets and
/// transitions. A configured IANA zone also identifies the label pair.
pub(super) fn host_zone_information(year: i64) -> ZoneInformation {
    let mut information = host_zone().information(year);
    if let Some(name) = host_iana_zone()
        && let Some((standard, daylight)) = zone_labels(&name)
    {
        for (unit, value) in information
            .standard_name
            .iter_mut()
            .zip(standard.encode_utf16())
        {
            *unit = value;
        }
        for (unit, value) in information
            .daylight_name
            .iter_mut()
            .zip(daylight.encode_utf16())
        {
            *unit = value;
        }
    }
    information
}

fn host_iana_zone() -> Option<String> {
    let configured = std::env::var("TZ").unwrap_or_else(|_| "/etc/localtime".to_owned());
    let name = configured.strip_prefix(':').unwrap_or(&configured);
    if matches!(name, "" | "UTC0") {
        return Some("Etc/UTC".into());
    }
    let path = Path::new(name);
    let resolved;
    let path = if path.is_absolute() {
        resolved = path.canonicalize().ok()?;
        let zoneinfo = std::env::var_os("TZDIR")
            .map_or_else(|| PathBuf::from("/usr/share/zoneinfo"), PathBuf::from);
        resolved
            .strip_prefix(zoneinfo)
            .or_else(|_| resolved.strip_prefix("/var/db/timezone/zoneinfo"))
            .ok()?
    } else {
        path
    };
    let name = path.to_str()?;
    Some(
        name.strip_prefix("posix/")
            .or_else(|| name.strip_prefix("right/"))
            .unwrap_or(name)
            .into(),
    )
}

fn zone_labels(name: &str) -> Option<(&'static str, &'static str)> {
    include_str!("windows_zone_labels.tsv")
        .lines()
        .find_map(|line| {
            let (standard, rest) = line.split_once('\t')?;
            let (daylight, names) = rest.split_once('\t')?;
            names
                .split_ascii_whitespace()
                .any(|zone| zone == name)
                .then_some((standard, daylight))
        })
}

fn host_rule_text() -> Option<String> {
    let Some(tz) = std::env::var_os("TZ") else {
        return tzif_footer(Path::new("/etc/localtime"));
    };
    let tz = tz.to_string_lossy();
    if tz.is_empty() {
        return Some("UTC0".to_string());
    }
    let (name, file_only) = match tz.strip_prefix(':') {
        Some(name) => (name, true),
        None => (tz.as_ref(), false),
    };
    let path = if name.starts_with('/') {
        PathBuf::from(name)
    } else {
        std::env::var_os("TZDIR")
            .map_or_else(|| PathBuf::from("/usr/share/zoneinfo"), PathBuf::from)
            .join(name)
    };
    tzif_footer(&path).or_else(|| (!file_only).then(|| name.to_string()))
}

/// The POSIX rule at the end of a version 2 or later TZif file (RFC 8536 3.3).
fn tzif_footer(path: &Path) -> Option<String> {
    let data = std::fs::read(path).ok()?;
    if !data.starts_with(b"TZif") || data.get(4).is_none_or(|version| *version < b'2') {
        return None;
    }
    let body = data.strip_suffix(b"\n")?;
    let start = body.iter().rposition(|byte| *byte == b'\n')? + 1;
    String::from_utf8(body[start..].to_vec()).ok()
}

/// libc's current offset east of UTC, in seconds.
fn libc_offset_now() -> i32 {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs() as libc::time_t);
    let mut local = std::mem::MaybeUninit::<libc::tm>::uninit();
    // SAFETY: both pointers are live for the call; a non-null result initialized `local`.
    unsafe {
        if libc::localtime_r(&now, local.as_mut_ptr()).is_null() {
            return 0;
        }
        local.assume_init().tm_gmtoff as i32
    }
}

/// Now, in milliseconds after 1970-01-01T00:00 UTC.
pub(super) fn now_unix_ms() -> i64 {
    match std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
        Ok(duration) => duration.as_millis() as i64,
        Err(error) => -(error.duration().as_millis() as i64),
    }
}

/// Now in libc's local time (the clock `Now` reads), with milliseconds.
pub(super) fn local_now() -> SystemTime {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let seconds = now.as_secs() as libc::time_t;
    let mut local = std::mem::MaybeUninit::<libc::tm>::uninit();
    // SAFETY: both pointers are live for the call; a non-null result initialized `local`.
    let offset = unsafe {
        if libc::localtime_r(&seconds, local.as_mut_ptr()).is_null() {
            0
        } else {
            i64::from(local.assume_init().tm_gmtoff as i32)
        }
    };
    let ms = now.as_millis() as i64 + offset * 1000;
    SystemTime::from_unix_ms(ms).unwrap_or_default()
}

pub(super) fn year_of(ms: i64) -> i64 {
    civil_from_days(ms.div_euclid(MS_PER_DAY)).0
}

fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Days after 1970-01-01 of a proleptic Gregorian date.
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let month_from_march = i64::from((month + 9) % 12);
    let day_of_year = (153 * month_from_march + 2) / 5 + i64::from(day) - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let days = days + 719_468;
    let era = days.div_euclid(146_097);
    let day_of_era = days - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_from_march = (5 * day_of_year + 2) / 153;
    let day = (day_of_year - (153 * month_from_march + 2) / 5 + 1) as u32;
    let month = if month_from_march < 10 {
        month_from_march + 3
    } else {
        month_from_march - 9
    } as u32;
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

/// The weekday of a day after 1970-01-01 (a Thursday), Sunday 0.
fn weekday(days: i64) -> i64 {
    (days + 4).rem_euclid(7)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(month: u16, day_of_week: u16, day: u16, hour: u16) -> SystemTime {
        SystemTime {
            month,
            day_of_week,
            day,
            hour,
            ..SystemTime::default()
        }
    }

    fn at(year: u16, month: u16, day: u16, hour: u16, minute: u16) -> SystemTime {
        SystemTime {
            year,
            month,
            day,
            hour,
            minute,
            ..SystemTime::default()
        }
    }

    #[test]
    fn civil_days_round_trip_with_weekdays() {
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(days_from_civil(1601, 1, 1), -134_774);
        for days in [-134_774, -1, 0, 59, 10_956, 20_513, 2_932_896] {
            let (year, month, day) = civil_from_days(days);
            assert_eq!(days_from_civil(year, month, day), days);
        }
        // 2026-01-01 is a Thursday.
        assert_eq!(weekday(days_from_civil(2026, 1, 1)), 4);
    }

    #[test]
    fn posix_rules_become_relative_transition_dates() {
        let europe = PosixZone::parse("CET-1CEST,M3.5.0,M10.5.0/3").unwrap();
        let information = europe.information(2026);
        assert_eq!(information.bias, -60);
        assert_eq!(information.daylight_bias, -60);
        assert_eq!(information.daylight_date, rule(3, 0, 5, 2));
        assert_eq!(information.standard_date, rule(10, 0, 5, 3));

        let fixed = PosixZone::parse("<+0530>-5:30").unwrap().information(2026);
        assert_eq!((fixed.bias, fixed.has_daylight()), (-330, false));

        // A time past midnight moves the weekday and keeps the occurrence.
        let israel = PosixZone::parse("IST-2IDT,M3.4.4/26,M10.5.0").unwrap();
        let information = israel.information(2026);
        assert_eq!(information.daylight_date, rule(3, 5, 4, 2));

        // Daylight time all year is the daylight offset with no transitions.
        let all_year = PosixZone::parse("EST5EDT,0/0,J365/25").unwrap();
        let information = all_year.information(2026);
        assert_eq!((information.bias, information.has_daylight()), (240, false));

        // A Julian day is an absolute date in the year asked for.
        let julian = PosixZone::parse("AAA3BBB,J60/2,J300").unwrap();
        let information = julian.information(2024);
        assert_eq!(
            information.daylight_date,
            SystemTime {
                year: 2024,
                month: 3,
                day_of_week: 5,
                day: 1,
                hour: 2,
                ..SystemTime::default()
            }
        );

        for bad in [
            "",
            "C",
            "CET",
            "CET-1CEST,M3.5.0",
            "CET-1CEST,M13.5.0,M10.5.0",
            "UTC0x",
        ] {
            assert_eq!(PosixZone::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn conversions_follow_the_supplied_rule() {
        let us = ZoneInformation {
            bias: 300,
            daylight_bias: -60,
            daylight_date: rule(3, 0, 2, 2),
            standard_date: rule(11, 0, 1, 2),
            ..ZoneInformation::default()
        };
        let local = us.to_local(at(2026, 3, 8, 7, 0)).unwrap();
        assert_eq!((local.hour, local.day_of_week), (3, 0));
        assert_eq!(us.to_local(at(2026, 3, 8, 6, 59)).unwrap().hour, 1);
        assert_eq!(us.to_utc(at(2026, 7, 4, 12, 0)).unwrap().hour, 16);
        assert_eq!(us.to_local(at(2026, 2, 29, 0, 0)), None);

        let none = ZoneInformation {
            bias: -120,
            standard_bias: 30,
            ..ZoneInformation::default()
        };
        assert_eq!(none.to_local(at(2026, 6, 1, 22, 30)).unwrap(), {
            let mut expected = at(2026, 6, 2, 0, 30);
            expected.day_of_week = 2;
            expected
        });
    }

    #[test]
    fn structures_round_trip_through_caller_bytes() {
        let information = ZoneInformation {
            bias: -600,
            standard_name: [0x41; 32],
            standard_date: rule(4, 0, 1, 3),
            standard_bias: 0,
            daylight_name: [0x42; 32],
            daylight_date: rule(10, 0, 1, 2),
            daylight_bias: -60,
        };
        let mut bytes = [0u8; 173];
        // SAFETY: bytes 1..173 are writable and readable.
        let read = unsafe {
            information.write(bytes.as_mut_ptr().add(1));
            ZoneInformation::read(bytes.as_ptr().add(1))
        };
        assert_eq!(read, information);
        assert_eq!(&bytes[1..5], &(-600i32).to_le_bytes());
        assert_eq!(bytes[69..71], [0, 0]);
        assert_eq!(bytes[71..73], [4, 0]);
    }

    #[test]
    fn host_rule_reads_the_tzif_footer() {
        let path = Path::new("/usr/share/zoneinfo/Europe/Berlin");
        if path.exists() {
            assert_eq!(
                tzif_footer(path).as_deref(),
                Some("CET-1CEST,M3.5.0,M10.5.0/3")
            );
        }
    }
}
