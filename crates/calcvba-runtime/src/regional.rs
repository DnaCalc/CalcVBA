//! Host regional settings for VBA date and number text.

use crate::calendar::Calendar;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

use crate::vba_date::{days_from_civil, serial_day_and_seconds};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DateOrder {
    MonthDayYear,
    DayMonthYear,
    YearMonthDay,
}

/// What stands in a number between its parts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NumberMarks {
    pub decimal: char,
    /// The mark between thousands, if the region has one.
    pub group: Option<char>,
}

#[derive(Clone)]
pub struct RegionalSettings {
    pub date_order: DateOrder,
    pub short_date: String,
    pub long_date: String,
    pub long_time: String,
    pub medium_time: String,
    pub am: String,
    pub pm: String,
    pub months: [String; 12],
    pub abbreviated_months: [String; 12],
    pub weekdays: [String; 7],
    pub abbreviated_weekdays: [String; 7],
    pub decimal_separator: String,
    pub group_separator: String,
    pub currency_symbol: String,
    /// The last year of the hundred a two-digit year falls in. Windows' own setting is 2049
    /// (Excel 16.0.20625, P_TwoDigitYear, with no override in the Region dialog).
    pub two_digit_year_max: i64,
    /// Whether "1.30" is a time. In Thailand it is a number (Excel 16.0.20729, dc-jiaqa).
    pub points_in_times: bool,
}

impl RegionalSettings {
    pub fn en_us() -> Self {
        let months = [
            "January",
            "February",
            "March",
            "April",
            "May",
            "June",
            "July",
            "August",
            "September",
            "October",
            "November",
            "December",
        ];
        let weekdays = [
            "Sunday",
            "Monday",
            "Tuesday",
            "Wednesday",
            "Thursday",
            "Friday",
            "Saturday",
        ];
        Self {
            date_order: DateOrder::MonthDayYear,
            short_date: "M/d/yyyy".into(),
            long_date: "dddd, MMMM d, yyyy".into(),
            long_time: "h:mm:ss tt".into(),
            medium_time: "h:mm tt".into(),
            am: "AM".into(),
            pm: "PM".into(),
            months: months.map(str::to_owned),
            abbreviated_months: months.map(|name| name[..3].to_owned()),
            weekdays: weekdays.map(str::to_owned),
            abbreviated_weekdays: weekdays.map(|name| name[..3].to_owned()),
            decimal_separator: ".".into(),
            group_separator: ",".into(),
            currency_symbol: "$".into(),
            two_digit_year_max: 2049,
            points_in_times: true,
        }
    }

    pub fn en_za() -> Self {
        let mut settings = Self {
            date_order: DateOrder::YearMonthDay,
            short_date: "yyyy/MM/dd".into(),
            long_date: "d MMMM yyyy".into(),
            long_time: "HH:mm:ss".into(),
            medium_time: "hh:mm tt".into(),
            am: "am".into(),
            pm: "pm".into(),
            group_separator: "\u{a0}".into(),
            currency_symbol: "R".into(),
            ..Self::en_us()
        };
        settings.abbreviated_months[8] = "Sept".into();
        settings
    }

    fn by_name(name: &str) -> Option<Self> {
        let name = name.split(['.', '@']).next().unwrap_or(name);
        if name.eq_ignore_ascii_case("en-ZA") || name.eq_ignore_ascii_case("en_ZA") {
            Some(Self::en_za())
        } else if name.eq_ignore_ascii_case("en-US") || name.eq_ignore_ascii_case("en_US") {
            Some(Self::en_us())
        } else {
            None
        }
    }

    fn host() -> Self {
        if let Some(settings) = std::env::var("CALCVBA_LOCALE")
            .ok()
            .and_then(|name| Self::by_name(&name))
        {
            return settings;
        }
        #[cfg(windows)]
        {
            windows::settings()
        }
        #[cfg(not(windows))]
        {
            ["LC_ALL", "LC_TIME", "LANG"]
                .iter()
                .filter_map(|key| std::env::var(key).ok())
                .find(|name| !name.is_empty())
                .and_then(|name| Self::by_name(&name))
                .unwrap_or_else(Self::en_us)
        }
    }

    /// Whether a short date has nothing but points between its parts, as in 05.06.2026. Hungary
    /// writes "2026. 06. 05.", and there "1.2.3" is a time (Excel 16.0.20729, dc-jiaqa).
    pub fn dates_have_points(&self) -> bool {
        let mut pattern = self.short_date.chars();
        pattern.any(|c| c == '.') && pattern.next().is_some_and(|c| c.is_ascii_alphabetic())
    }

    /// The month, 1 to 12, that the region calls by this name, long or short, in any case.
    pub fn month_of_name(&self, name: &str) -> Option<i64> {
        let plain = |name: &str| name.trim_end_matches('.').to_lowercase();
        let name = plain(name);
        if name.is_empty() || name.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let same = |own: &String| plain(own) == name;
        (self.months.iter().position(same))
            .or_else(|| self.abbreviated_months.iter().position(same))
            .map(|month| month as i64 + 1)
    }

    pub fn expand_year(&self, year: i64) -> i64 {
        if !(0..=99).contains(&year) {
            return year;
        }
        let century = self.two_digit_year_max.div_euclid(100) * 100;
        let candidate = century + year;
        if candidate > self.two_digit_year_max {
            candidate - 100
        } else {
            candidate
        }
    }

    /// The name of a calendar's month, 1 to 12.
    pub fn month_name(&self, month: i64, abbreviated: bool, calendar: Calendar) -> Option<&str> {
        if calendar == Calendar::Hijri {
            return crate::calendar::hijri_month_name(month);
        }
        let names = if abbreviated {
            &self.abbreviated_months
        } else {
            &self.months
        };
        let index = usize::try_from(month).ok()?.checked_sub(1)?;
        names.get(index).map(String::as_str)
    }

    pub fn designator(&self, hour: i64) -> &str {
        if hour < 12 { &self.am } else { &self.pm }
    }

    pub fn format_general_date(&self, serial: f64) -> String {
        self.format_general_date_with(serial, false)
    }

    /// The general date form, the short date's year in four digits when `pad_year` (Format with
    /// no mask shows 100/01/01 as 0100/01/01; CStr does not).
    pub fn format_general_date_with(&self, serial: f64, pad_year: bool) -> String {
        let (day, seconds) = serial_day_and_seconds(serial);
        let date = || self.format_date_pattern(serial, &self.short_date, pad_year);
        let time = || self.format_date_pattern(serial, &self.long_time, true);
        // A NaN shows both its date and its time (Excel: "0000/01/01 \u{172B}7:...").
        match (day != 0 || serial.is_nan(), seconds != 0 || serial.is_nan()) {
            (true, true) => format!("{} {}", date(), time()),
            (true, false) => date(),
            (false, _) => time(),
        }
    }

    /// Render a Windows regional date or time pattern.
    pub fn format_date_pattern(&self, serial: f64, pattern: &str, pad_year: bool) -> String {
        let ((y, m, d), (h, minute, s)) = crate::vba_date::display_parts(serial);
        let day = (days_from_civil(y, m, d).rem_euclid(7) + 4) % 7;
        let day = day as usize;
        let calendar = crate::calendar::current();
        let (y, m, d) = match calendar {
            Calendar::Gregorian => (y, m, d),
            Calendar::Hijri => calendar.parts(crate::ymd_to_serial(y, m, d)),
        };
        let hour12 = crate::vba_date::hour_of_12(h);
        let mut chars = pattern.chars().peekable();
        let mut output = String::new();
        while let Some(token) = chars.next() {
            if token == '\'' {
                output.extend(chars.by_ref().take_while(|&ch| ch != '\''));
                continue;
            }
            let mut width = 1;
            while chars.next_if_eq(&token).is_some() {
                width += 1;
            }
            let name = match (token, width) {
                ('M', 3) => self.month_name(m, true, calendar),
                ('M', 4..) => self.month_name(m, false, calendar),
                ('d', 3) => Some(self.abbreviated_weekdays[day].as_str()),
                ('d', 4..) => Some(self.weekdays[day].as_str()),
                ('t', 2..) => Some(self.designator(h)),
                _ => None,
            };
            if let Some(name) = name {
                output.push_str(name);
                continue;
            }
            let number = match token {
                'M' => m,
                'd' => d,
                'y' if width <= 2 => y.rem_euclid(100),
                'y' => y,
                'H' => h,
                'h' => hour12,
                'm' => minute,
                's' => s,
                't' => {
                    output.extend(self.designator(h).chars().take(1));
                    continue;
                }
                other => {
                    output.extend(std::iter::repeat_n(other, width));
                    continue;
                }
            };
            if token == 'y' && width >= 3 && !pad_year {
                width = 1;
            }
            if token == 'y' {
                use std::fmt::Write as _;
                let _ = write!(output, "{number:0width$}");
            } else {
                crate::vba_date::push_date_field(&mut output, number, width);
            }
        }
        output
    }
}

thread_local! {
    static SETTINGS: RefCell<Rc<RegionalSettings>> =
        RefCell::new(Rc::new(RegionalSettings::host()));
    /// The marks of the settings in force, once asked for.
    static MARKS: Cell<Option<NumberMarks>> = const { Cell::new(None) };
}

pub fn current() -> Rc<RegionalSettings> {
    SETTINGS.with_borrow(Rc::clone)
}

/// The marks of numbers in the settings in force.
pub fn number_marks() -> NumberMarks {
    MARKS.get().unwrap_or_else(|| {
        let marks = SETTINGS.with_borrow(|settings| NumberMarks {
            decimal: settings.decimal_separator.chars().next().unwrap_or('.'),
            group: settings.group_separator.chars().next(),
        });
        MARKS.set(Some(marks));
        marks
    })
}

/// Run with explicit regional settings on the current VBA thread.
pub fn with_settings<T>(settings: RegionalSettings, run: impl FnOnce() -> T) -> T {
    with_shared_settings(Rc::new(settings), run)
}

/// [`with_settings`] for a host that keeps the settings from one call to the next.
pub fn with_shared_settings<T>(settings: Rc<RegionalSettings>, run: impl FnOnce() -> T) -> T {
    struct Restore(Rc<RegionalSettings>);
    impl Drop for Restore {
        fn drop(&mut self) {
            SETTINGS.with_borrow_mut(|current| *current = Rc::clone(&self.0));
            MARKS.set(None);
        }
    }
    let _restore = Restore(SETTINGS.replace(settings));
    MARKS.set(None);
    run()
}

/// Check an explicit VBA locale ID.
pub fn locale_id_supported(id: i32) -> bool {
    let Ok(id) = u32::try_from(id) else {
        return false;
    };
    if id == 0 {
        return true;
    }
    #[cfg(windows)]
    {
        windows::locale_id_supported(id)
    }
    #[cfg(not(windows))]
    {
        matches!(id, 0x0400 | 0x0800) || WINDOWS_LCIDS.binary_search(&id).is_ok()
    }
}

/// Resolve an explicit or default (`0`, `0x0400`, `0x0800`) VBA locale ID to an effective LCID.
pub fn effective_lcid(id: i32) -> Option<u32> {
    if !locale_id_supported(id) {
        return None;
    }
    let id = id as u32;
    #[cfg(windows)]
    {
        Some(windows::effective_lcid(id))
    }
    #[cfg(not(windows))]
    {
        Some(match id {
            0 | 0x0400 | 0x0800 => 0x0409,
            other => other,
        })
    }
}

/// The ANSI code page of a locale (Windows' `LOCALE_IDEFAULTANSICODEPAGE`), which VBA converts
/// with when a library function is given that LocaleID. `None` for a locale without one:
/// Windows answers 0 there, which is the system's own code page.
pub fn ansi_codepage_for_lcid(lcid: u32) -> Option<u16> {
    #[cfg(windows)]
    {
        windows::ansi_codepage_for_lcid(lcid)
    }
    #[cfg(not(windows))]
    {
        portable_ansi_codepage_for_lcid(lcid)
    }
}

/// Windows' table of each locale's ANSI code page, by primary language and, where a language
/// is written in two scripts, sublanguage (National Language Support reference). The
/// Windows-only test `portable_locale_code_pages_equal_get_locale_info` compares it with
/// the host.
#[cfg(any(not(windows), test))]
fn portable_ansi_codepage_for_lcid(lcid: u32) -> Option<u16> {
    // Locales Windows 11 (10.0.26300) answers apart from their language's page: what that test
    // printed there (lane vbe2, 2026-12-09). Kazakh, Sindhi in Devanagari, Tamazight in
    // Tifinagh, English (United Arab Emirates) and the unspecified custom locale have no ANSI
    // page; then the Inuktitut neutral, Tamazight and Punjabi in Arabic script, and the three
    // pseudo-locales.
    match lcid {
        0x003F | 0x043F | 0x0459 | 0x105F | 0x785F | 0x1000 | 0x4C09 => return None,
        0x005D => return Some(1252),
        0x045F | 0x0846 | 0x7C46 | 0x09FF => return Some(1256),
        0x0501 => return Some(1250),
        0x05FE => return Some(932),
        _ => {}
    }
    let page = match lcid & 0x03FF {
        // Arabic, Urdu, Persian, Sindhi, Uyghur, Dari, Central Kurdish.
        0x01 | 0x20 | 0x29 | 0x59 | 0x80 | 0x8C | 0x92 => 1256,
        // Bulgarian, Russian, Ukrainian, Belarusian, Tajik, Macedonian, Kazakh, Kyrgyz, Tatar,
        // Bashkir, Sakha.
        0x02 | 0x19 | 0x22 | 0x23 | 0x28 | 0x2F | 0x3F | 0x40 | 0x44 | 0x6D | 0x85 => 1251,
        // Chinese: Taiwan, Hong Kong, Macao and the traditional neutral are 950.
        0x04 => match lcid {
            0x0404 | 0x0C04 | 0x1404 | 0x7C04 => 950,
            _ => 936,
        },
        // Czech, Hungarian, Polish, Romanian, Slovak, Albanian, Slovenian, Turkmen.
        0x05 | 0x0E | 0x15 | 0x18 | 0x1B | 0x1C | 0x24 | 0x42 => 1250,
        0x08 => 1253,
        0x0D => 1255,
        0x11 => 932,
        0x12 => 949,
        // Croatian, Bosnian and Serbian: the Cyrillic sublanguages are 1251.
        0x1A => match lcid {
            0x0C1A | 0x1C1A | 0x201A | 0x281A | 0x301A | 0x641A | 0x6C1A => 1251,
            _ => 1250,
        },
        0x1E => 874,
        // Turkish; Azerbaijani and Uzbek in Latin script (their Cyrillic sublanguages are 1251).
        0x1F => 1254,
        0x2C => match lcid {
            0x082C | 0x742C => 1251,
            _ => 1254,
        },
        0x43 => match lcid {
            0x0843 | 0x7843 => 1251,
            _ => 1254,
        },
        // Estonian, Latvian, Lithuanian.
        0x25..=0x27 => 1257,
        0x2A => 1258,
        // Mongolian in Cyrillic script; the traditional script has no ANSI code page.
        0x50 => match lcid {
            0x0850 | 0x0C50 | 0x7C50 => return None,
            _ => 1251,
        },
        // Inuktitut in Latin script; the syllabics have no ANSI code page.
        0x5D => match lcid {
            0x085D | 0x7C5D => 1252,
            _ => return None,
        },
        // Unicode-only locales: Armenian, Georgian, Hindi, Maltese, Bengali, Punjabi, Gujarati,
        // Odia, Tamil, Telugu, Kannada, Malayalam, Assamese, Marathi, Sanskrit, Tibetan, Khmer,
        // Lao, Konkani, Syriac, Sinhala, Amharic, Nepali, Pashto, Divehi, Yi, Maori; and, as
        // Windows 11 answered, Sesotho, Tsonga, Venda, Yiddish, Burmese, Manipuri, Cherokee,
        // Kashmiri, Oromo, Tigrinya, Somali.
        0x2B
        | 0x30
        | 0x31
        | 0x33
        | 0x37
        | 0x39
        | 0x3A
        | 0x3D
        | 0x45..=0x4F
        | 0x51
        | 0x53
        | 0x54
        | 0x55
        | 0x57
        | 0x58
        | 0x5A
        | 0x5B
        | 0x5C
        | 0x5E
        | 0x60
        | 0x61
        | 0x63
        | 0x65
        | 0x72
        | 0x73
        | 0x77
        | 0x78
        | 0x81 => return None,
        // The Western European page for the rest.
        _ => 1252,
    };
    Some(page)
}

/// True when the LCID's primary language is Chinese, Japanese, or Korean.
pub fn is_east_asian_lcid(lcid: u32) -> bool {
    matches!(lcid & 0x03FF, 0x04 | 0x11 | 0x12)
}

/// True when the LCID's primary language is Japanese.
pub fn is_japanese_lcid(lcid: u32) -> bool {
    (lcid & 0x03FF) == 0x11
}

/// The characters a search that names a locale ID finds as two letters, besides sharp s.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TwoLetters {
    ae: bool,
    oe: bool,
    thorn: bool,
}

impl TwoLetters {
    /// The two letters of a lower-case character.
    pub fn pair(self, unit: u16) -> Option<&'static str> {
        match unit {
            0xDF => Some("ss"),
            0xE6 if self.ae => Some("ae"),
            0x153 if self.oe => Some("oe"),
            0xFE if self.thorn => Some("th"),
            _ => None,
        }
    }
}

/// The two-letter characters of a search (`InStr`, `Replace`, `Split`, `Filter`) whose compare
/// argument is `lcid`; none where it searches as `vbTextCompare` does.
///
/// Excel 16.0.20625 (P_InStr57, P_CompareLcid, P_SearchLcid) finds sharp s as `ss` with a fixed
/// list of locales: English (US) but not English (South Africa), German (Switzerland) but not
/// German (Austria). Of those listed here 0x080A, 0x080C, 0x0810, 0x0813, 0x0814, 0x0816,
/// 0x040A, 0x041B, 0x0C0C, 0x100C and 0x1809 are inferred (P_LcidSweep asks). The other letters
/// are the ones the locale's ANSI code page has and its alphabet does not.
pub fn two_letter_characters(lcid: u32) -> Option<TwoLetters> {
    let letters = |ae, oe, thorn| Some(TwoLetters { ae, oe, thorn });
    match lcid {
        // Danish and Norwegian have ae, Icelandic ae and thorn.
        0x0406 | 0x0414 | 0x0814 => letters(false, true, true),
        0x040F => letters(false, true, false),
        // Dutch, English, Finnish, French, German, Italian, Portuguese, Spanish and Swedish.
        0x0407 | 0x0807 | 0x0409 | 0x0809 | 0x0C09 | 0x1009 | 0x1409 | 0x1809 | 0x040A | 0x080A
        | 0x0C0A | 0x040B | 0x040C | 0x080C | 0x0C0C | 0x100C | 0x0410 | 0x0810 | 0x0413
        | 0x0813 | 0x0416 | 0x0816 | 0x041D => letters(true, true, true),
        // Turkish (code page 1254).
        0x041F => letters(true, true, false),
        // Czech, Hungarian, Polish and Slovak (code page 1250).
        0x0405 | 0x040E | 0x0415 | 0x041B => letters(false, false, false),
        _ => None,
    }
}

/// Apply `StrConv` East Asian width (`vbWide`/`vbNarrow`) and kana (`vbKatakana`/`vbHiragana`)
/// transformations for a validated East Asian `lcid`.
pub fn map_east_asian_units(
    units: &[u16],
    lcid: u32,
    wide: bool,
    narrow: bool,
    katakana: bool,
    hiragana: bool,
) -> Vec<u16> {
    if units.is_empty() || !(wide || narrow || katakana || hiragana) {
        return units.to_vec();
    }
    #[cfg(windows)]
    {
        windows::map_east_asian_units(units, lcid, wide, narrow, katakana, hiragana)
    }
    #[cfg(not(windows))]
    {
        let _ = lcid;
        portable_east_asian::map_units(units, wide, narrow, katakana, hiragana)
    }
}

#[cfg(not(windows))]
mod portable_east_asian {
    pub(super) fn map_units(
        units: &[u16],
        wide: bool,
        narrow: bool,
        katakana: bool,
        hiragana: bool,
    ) -> Vec<u16> {
        let mut out: Vec<u16> = if katakana || hiragana {
            units
                .iter()
                .copied()
                .map(|u| {
                    if katakana && (0x3041..=0x3096).contains(&u) {
                        u + 0x60
                    } else if hiragana && (0x30A1..=0x30F6).contains(&u) {
                        u - 0x60
                    } else {
                        u
                    }
                })
                .collect()
        } else {
            units.to_vec()
        };
        if wide {
            out = to_fullwidth(&out);
        } else if narrow {
            out = to_halfwidth(&out);
        }
        out
    }

    fn to_fullwidth(units: &[u16]) -> Vec<u16> {
        let mut out = Vec::with_capacity(units.len());
        for &u in units {
            let mapped = match u {
                0x0020 => 0x3000,
                0x0021..=0x007E => u - 0x0021 + 0xFF01,
                other => other,
            };
            out.push(mapped);
        }
        out
    }

    fn to_halfwidth(units: &[u16]) -> Vec<u16> {
        let mut out = Vec::with_capacity(units.len());
        for &u in units {
            let mapped = match u {
                0x3000 => 0x0020,
                0xFF01..=0xFF5E => u - 0xFF01 + 0x0021,
                other => other,
            };
            out.push(mapped);
        }
        out
    }
}

// MS-LCID §2.2 defines the permanent language IDs and alternate sorts.
// https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-lcid/63d3d639-7fd2-4afb-abbe-0d5b5551eef8
// The Windows path asks the host about identifiers specific to that installation.
#[cfg(not(windows))]
#[rustfmt::skip]
const WINDOWS_LCIDS: &[u32] = &[
    0x0001, 0x0002, 0x0003, 0x0004, 0x0005, 0x0006, 0x0007, 0x0008,
    0x0009, 0x000a, 0x000b, 0x000c, 0x000d, 0x000e, 0x000f, 0x0010,
    0x0011, 0x0012, 0x0013, 0x0014, 0x0015, 0x0016, 0x0017, 0x0018,
    0x0019, 0x001a, 0x001b, 0x001c, 0x001d, 0x001e, 0x001f, 0x0020,
    0x0021, 0x0022, 0x0023, 0x0024, 0x0025, 0x0026, 0x0027, 0x0028,
    0x0029, 0x002a, 0x002b, 0x002c, 0x002d, 0x002e, 0x002f, 0x0030,
    0x0031, 0x0032, 0x0033, 0x0034, 0x0035, 0x0036, 0x0037, 0x0038,
    0x0039, 0x003a, 0x003b, 0x003c, 0x003e, 0x003f, 0x0040, 0x0041,
    0x0042, 0x0043, 0x0044, 0x0045, 0x0046, 0x0047, 0x0048, 0x0049,
    0x004a, 0x004b, 0x004c, 0x004d, 0x004e, 0x004f, 0x0050, 0x0051,
    0x0052, 0x0053, 0x0054, 0x0055, 0x0056, 0x0057, 0x0059, 0x005a,
    0x005b, 0x005c, 0x005d, 0x005e, 0x005f, 0x0060, 0x0061, 0x0062,
    0x0063, 0x0064, 0x0065, 0x0067, 0x0068, 0x006a, 0x006b, 0x006c,
    0x006d, 0x006e, 0x006f, 0x0070, 0x0072, 0x0073, 0x0074, 0x0075,
    0x0078, 0x007a, 0x007c, 0x007e, 0x007f, 0x0080, 0x0081, 0x0082,
    0x0083, 0x0084, 0x0085, 0x0086, 0x0087, 0x0088, 0x008c, 0x0091,
    0x0092, 0x0401, 0x0402, 0x0403, 0x0404, 0x0405, 0x0406, 0x0407,
    0x0408, 0x0409, 0x040a, 0x040b, 0x040c, 0x040d, 0x040e, 0x040f,
    0x0410, 0x0411, 0x0412, 0x0413, 0x0414, 0x0415, 0x0416, 0x0417,
    0x0418, 0x0419, 0x041a, 0x041b, 0x041c, 0x041d, 0x041e, 0x041f,
    0x0420, 0x0421, 0x0422, 0x0423, 0x0424, 0x0425, 0x0426, 0x0427,
    0x0428, 0x0429, 0x042a, 0x042b, 0x042c, 0x042d, 0x042e, 0x042f,
    0x0430, 0x0431, 0x0432, 0x0433, 0x0434, 0x0435, 0x0436, 0x0437,
    0x0438, 0x0439, 0x043a, 0x043b, 0x043d, 0x043e, 0x043f, 0x0440,
    0x0441, 0x0442, 0x0443, 0x0444, 0x0445, 0x0446, 0x0447, 0x0448,
    0x0449, 0x044a, 0x044b, 0x044c, 0x044d, 0x044e, 0x044f, 0x0450,
    0x0451, 0x0452, 0x0453, 0x0454, 0x0455, 0x0456, 0x0457, 0x045a,
    0x045b, 0x045c, 0x045d, 0x045e, 0x045f, 0x0460, 0x0461, 0x0462,
    0x0463, 0x0464, 0x0465, 0x0467, 0x0468, 0x046a, 0x046b, 0x046c,
    0x046d, 0x046e, 0x046f, 0x0470, 0x0471, 0x0472, 0x0473, 0x0474,
    0x0475, 0x0476, 0x0477, 0x0478, 0x047a, 0x047c, 0x047e, 0x0480,
    0x0481, 0x0482, 0x0483, 0x0484, 0x0485, 0x0487, 0x0488, 0x048c,
    0x0491, 0x0492, 0x0501, 0x05fe, 0x0801, 0x0803, 0x0804, 0x0807,
    0x0809, 0x080a, 0x080c, 0x0810, 0x0813, 0x0814, 0x0816, 0x0818,
    0x0819, 0x081a, 0x081d, 0x0820, 0x082e, 0x0832, 0x083b, 0x083c,
    0x083e, 0x0845, 0x0846, 0x0849, 0x0859, 0x085d, 0x085f, 0x0860,
    0x0861, 0x0867, 0x086b, 0x0873, 0x09ff, 0x0c00, 0x0c01, 0x0c04,
    0x0c07, 0x0c09, 0x0c0a, 0x0c0c, 0x0c1a, 0x0c3b, 0x0c50, 0x0c51,
    0x0c6b, 0x1000, 0x1001, 0x1004, 0x1007, 0x1009, 0x100a, 0x100c,
    0x101a, 0x103b, 0x105f, 0x1401, 0x1404, 0x1407, 0x1409, 0x140a,
    0x140c, 0x141a, 0x143b, 0x1801, 0x1809, 0x180a, 0x180c, 0x181a,
    0x183b, 0x1c01, 0x1c09, 0x1c0a, 0x1c0c, 0x1c1a, 0x1c3b, 0x2000,
    0x2001, 0x2009, 0x200a, 0x200c, 0x201a, 0x203b, 0x2400, 0x2401,
    0x240a, 0x240c, 0x241a, 0x243b, 0x2800, 0x2801, 0x2809, 0x280a,
    0x280c, 0x281a, 0x2c00, 0x2c01, 0x2c09, 0x2c0a, 0x2c0c, 0x2c1a,
    0x3000, 0x3001, 0x3009, 0x300a, 0x300c, 0x301a, 0x3400, 0x3401,
    0x3409, 0x340a, 0x340c, 0x3800, 0x3801, 0x380a, 0x380c, 0x3c00,
    0x3c01, 0x3c09, 0x3c0a, 0x3c0c, 0x4000, 0x4001, 0x4009, 0x400a,
    0x4400, 0x4409, 0x440a, 0x4800, 0x4809, 0x480a, 0x4c00, 0x4c09,
    0x4c0a, 0x500a, 0x540a, 0x5c0a, 0x641a, 0x681a, 0x6c1a, 0x701a,
    0x703b, 0x742c, 0x743b, 0x7804, 0x7814, 0x781a, 0x782c, 0x783b,
    0x7843, 0x7850, 0x785d, 0x785f, 0x7c04, 0x7c14, 0x7c1a, 0x7c28,
    0x7c2e, 0x7c3b, 0x7c43, 0x7c46, 0x7c50, 0x7c59, 0x7c5c, 0x7c5d,
    0x7c5f, 0x7c67, 0x7c68, 0x7c92, 0x0001_007f, 0x0001_0407, 0x0001_040e, 0x0001_0437,
    0x0002_0804, 0x0002_1004, 0x0002_1404, 0x0003_0404, 0x0004_0404, 0x0004_0411, 0x0004_0c04, 0x0004_1404,
    0x0005_0804, 0x0005_1004,
];

#[cfg(windows)]
mod windows {
    use super::*;
    use windows_sys::Win32::Globalization::*;

    pub(super) fn locale_id_supported(id: u32) -> bool {
        // SAFETY: a null output and length zero request only the required buffer size.
        let length = unsafe { GetLocaleInfoW(id, LOCALE_SNAME, std::ptr::null_mut(), 0) };
        length > 0
    }

    pub(super) fn ansi_codepage_for_lcid(lcid: u32) -> Option<u16> {
        let mut page = 0u32;
        // SAFETY: with LOCALE_RETURN_NUMBER the buffer receives one DWORD, whose size in
        // WCHARs is two; `page` is live for the call.
        let written = unsafe {
            GetLocaleInfoW(
                lcid,
                LOCALE_IDEFAULTANSICODEPAGE | LOCALE_RETURN_NUMBER,
                (&raw mut page).cast(),
                2,
            )
        };
        u16::try_from(page)
            .ok()
            .filter(|&page| written > 0 && page != 0)
    }

    pub(super) fn effective_lcid(id: u32) -> u32 {
        match id {
            0 | 0x0400 => {
                // SAFETY: returns the calling user's default locale identifier.
                unsafe { GetUserDefaultLCID() }
            }
            0x0800 => {
                // SAFETY: returns the system's default locale identifier.
                unsafe { GetSystemDefaultLCID() }
            }
            other => other,
        }
    }

    pub(super) fn map_east_asian_units(
        units: &[u16],
        lcid: u32,
        wide: bool,
        narrow: bool,
        katakana: bool,
        hiragana: bool,
    ) -> Vec<u16> {
        let mut flags = 0u32;
        if wide {
            flags |= LCMAP_FULLWIDTH;
        }
        if narrow {
            flags |= LCMAP_HALFWIDTH;
        }
        if katakana {
            flags |= LCMAP_KATAKANA;
        }
        if hiragana {
            flags |= LCMAP_HIRAGANA;
        }
        let Ok(src_len) = i32::try_from(units.len()) else {
            return units.to_vec();
        };
        // SAFETY: `units` is valid for `src_len` UTF-16 code units; null output requests length.
        let needed = unsafe {
            LCMapStringW(
                lcid,
                flags,
                units.as_ptr(),
                src_len,
                std::ptr::null_mut(),
                0,
            )
        };
        if needed <= 0 {
            return units.to_vec();
        }
        let mut out = vec![0u16; needed as usize];
        // SAFETY: `units` and `out` are valid for `src_len` and `needed` UTF-16 code units.
        let written = unsafe {
            LCMapStringW(
                lcid,
                flags,
                units.as_ptr(),
                src_len,
                out.as_mut_ptr(),
                needed,
            )
        };
        if written <= 0 {
            return units.to_vec();
        }
        out.truncate(written as usize);
        out
    }

    fn read(kind: u32) -> Option<String> {
        // SAFETY: a null locale name selects the current user's settings and a
        // null output with length zero asks Windows for the buffer size.
        let len = unsafe { GetLocaleInfoEx(std::ptr::null(), kind, std::ptr::null_mut(), 0) };
        if len <= 0 {
            return None;
        }
        let mut buffer = vec![0u16; len as usize];
        // SAFETY: the buffer owns len initialized, writable UTF-16 units.
        let written = unsafe { GetLocaleInfoEx(std::ptr::null(), kind, buffer.as_mut_ptr(), len) };
        (written > 0).then(|| String::from_utf16_lossy(&buffer[..written as usize - 1]))
    }

    pub(super) fn settings() -> RegionalSettings {
        let name = read(LOCALE_SNAME).unwrap_or_default();
        let mut settings = RegionalSettings::by_name(&name).unwrap_or_else(RegionalSettings::en_us);
        settings.points_in_times = !name.starts_with("th");
        for (kind, field) in [
            (LOCALE_SSHORTDATE, &mut settings.short_date),
            (LOCALE_SLONGDATE, &mut settings.long_date),
            (LOCALE_STIMEFORMAT, &mut settings.long_time),
            (LOCALE_S1159, &mut settings.am),
            (LOCALE_S2359, &mut settings.pm),
            (LOCALE_SDECIMAL, &mut settings.decimal_separator),
            (LOCALE_STHOUSAND, &mut settings.group_separator),
            (LOCALE_SCURRENCY, &mut settings.currency_symbol),
        ] {
            if let Some(value) = read(kind) {
                *field = value;
            }
        }
        settings.date_order = match read(LOCALE_IDATE).as_deref() {
            Some("0") => DateOrder::MonthDayYear,
            Some("1") => DateOrder::DayMonthYear,
            Some("2") => DateOrder::YearMonthDay,
            _ => settings.date_order,
        };
        for (first, names) in [
            (LOCALE_SMONTHNAME1, &mut settings.months),
            (LOCALE_SABBREVMONTHNAME1, &mut settings.abbreviated_months),
        ] {
            for (index, name) in names.iter_mut().enumerate() {
                if let Some(value) = read(first + index as u32) {
                    *name = value;
                }
            }
        }
        for (first, names) in [
            (LOCALE_SDAYNAME1, &mut settings.weekdays),
            (LOCALE_SABBREVDAYNAME1, &mut settings.abbreviated_weekdays),
        ] {
            for (index, name) in names.iter_mut().enumerate() {
                let monday_based = (index + 6) % 7;
                if let Some(value) = read(first + monday_based as u32) {
                    *name = value;
                }
            }
        }
        let mut max = 0;
        // SAFETY: requested numeric output is a uniquely writable DWORD.
        let count = unsafe {
            GetCalendarInfoEx(
                std::ptr::null(),
                CAL_GREGORIAN,
                std::ptr::null(),
                CAL_ITWODIGITYEARMAX | CAL_RETURN_NUMBER,
                std::ptr::null_mut(),
                0,
                &mut max,
            )
        };
        if count > 0 {
            settings.two_digit_year_max = i64::from(max);
        }
        settings
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The locales whose ANSI code page VBA programs name most (National Language Support
    /// reference): StrConv with their LocaleID converts with these pages.
    #[test]
    fn portable_locale_code_pages_follow_the_windows_reference() {
        for (lcid, page) in [
            (1033, Some(1252)),   // English (United States)
            (1031, Some(1252)),   // German
            (1049, Some(1251)),   // Russian
            (1058, Some(1251)),   // Ukrainian
            (1045, Some(1250)),   // Polish
            (1029, Some(1250)),   // Czech
            (1032, Some(1253)),   // Greek
            (1055, Some(1254)),   // Turkish
            (1037, Some(1255)),   // Hebrew
            (1025, Some(1256)),   // Arabic (Saudi Arabia)
            (1062, Some(1257)),   // Latvian
            (1066, Some(1258)),   // Vietnamese
            (1054, Some(874)),    // Thai
            (1041, Some(932)),    // Japanese
            (2052, Some(936)),    // Chinese (PRC)
            (1042, Some(949)),    // Korean
            (1028, Some(950)),    // Chinese (Taiwan)
            (3076, Some(950)),    // Chinese (Hong Kong)
            (0x081A, Some(1250)), // Serbian (Latin)
            (0x0C1A, Some(1251)), // Serbian (Cyrillic)
            (1081, None),         // Hindi: no ANSI code page
            // What GetLocaleInfoW answered on Windows 11 10.0.26300 where the table had another
            // page: all 42 rows the Windows-only test below printed (lane vbe2, 2026-12-09).
            (0x0030, None),
            (0x0031, None),
            (0x0033, None),
            (0x003D, None),
            (0x003F, None),
            (0x0055, None),
            (0x0058, None),
            (0x0059, Some(1256)),
            (0x005C, None),
            (0x005D, Some(1252)),
            (0x0060, None),
            (0x0072, None),
            (0x0073, None),
            (0x0077, None),
            (0x0430, None),
            (0x0431, None),
            (0x0433, None),
            (0x043D, None),
            (0x043F, None),
            (0x0455, None),
            (0x0458, None),
            (0x0459, None),
            (0x045C, None),
            (0x045F, Some(1256)),
            (0x0460, None),
            (0x0472, None),
            (0x0473, None),
            (0x0477, None),
            (0x0501, Some(1250)),
            (0x05FE, Some(932)),
            (0x0846, Some(1256)),
            (0x0859, Some(1256)),
            (0x0860, None),
            (0x0873, None),
            (0x09FF, Some(1256)),
            (0x1000, None),
            (0x105F, None),
            (0x4C09, None),
            (0x785F, None),
            (0x7C46, Some(1256)),
            (0x7C59, Some(1256)),
            (0x7C5C, None),
        ] {
            assert_eq!(portable_ansi_codepage_for_lcid(lcid), page, "{lcid}");
        }
    }

    /// The portable table against the host for every locale identifier the PC knows
    /// (dc-8svfs.5). Prints each locale whose ANSI code page differs.
    #[cfg(windows)]
    #[test]
    fn portable_locale_code_pages_equal_get_locale_info() {
        let differences: Vec<String> = (1..=0xFFFFu32)
            .filter(|&lcid| windows::locale_id_supported(lcid))
            .filter_map(|lcid| {
                let host = windows::ansi_codepage_for_lcid(lcid);
                let portable = portable_ansi_codepage_for_lcid(lcid);
                (host != portable)
                    .then(|| format!("0x{lcid:04X}: host {host:?} portable {portable:?}"))
            })
            .collect();
        assert!(
            differences.is_empty(),
            "{} locales differ:\n{}",
            differences.len(),
            differences.join("\n")
        );
    }
}
