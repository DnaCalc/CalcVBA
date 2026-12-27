//! VBA `Format(expr, format)` engine.
//!
//! Covers the documented surface:
//! - **Named numeric:** General Number, Currency, Fixed, Standard, Percent,
//!   Scientific; **Boolean:** Yes/No, True/False, On/Off.
//! - **Named date:** General/Long/Medium/Short Date and Long/Medium/Short Time.
//! - **Custom numeric masks:** `0` `#` `.` `,` `%`, `E+`/`E-` exponential, and
//!   `;`-separated positive;negative;zero sections.
//! - **Custom date/time masks:** `y`/`m`/`d`/`h`/`n`/`s` tokens (1, 2, and named
//!   widths), `AM/PM`, with the VBA rule that `m`/`mm` after an hour token means
//!   minutes.
//!
//! Numeric masks and fixed formats use regional separators and round decimal
//! digits half up. String masks, quoted literals and regional grouping layouts
//! have partial coverage.

use calcvba_runtime::coerce::{coerce_to, parse_vba_numeric_string};
use calcvba_runtime::regional;
use calcvba_runtime::variant::VarType;
use calcvba_runtime::{Decimal96, Variant, variant_to_vba_string};

use crate::pure::{day_of_week, format_week_of_year, serial_to_ymd};
use calcvba_runtime::calendar::{self, Calendar};

#[cfg(test)]
fn apply(value: &Variant, mask: &str) -> String {
    apply_with(value, mask, 1, 1, Calendar::Gregorian)
}

/// `Format(value, mask, firstdayofweek, firstweekofyear)`: the two week arguments steer the `w`
/// and `ww` date tokens (`vbSunday`/`vbFirstJan1` by default).
pub fn apply_with(
    value: &Variant,
    mask: &str,
    first_day: i32,
    first_week: i32,
    calendar: Calendar,
) -> String {
    let weeks = Weeks {
        first_day,
        first_week,
    };
    // Only an all-blank mask is no mask: VBA keeps a mask's own spaces (" Fixed" is a date mask
    // with a literal space, not the named format).
    let trimmed = mask.trim();
    // Empty, and Null under a string mask, show the mask's empty-text section (Excel:
    // Format(Null, "@;""empty""") is "empty").
    if value.vtype() == VarType::Empty
        || (value.vtype() == VarType::Null && has_string_mask_chars(split_sections(mask)[0]))
    {
        let sections = split_sections(mask);
        if has_string_mask_chars(sections[0]) {
            return if sections.len() > 1 {
                format_string("", mask)
            } else {
                String::new()
            };
        }
        return sections.get(3).map(|s| literal_text(s)).unwrap_or_default();
    }
    if trimmed.is_empty() {
        return no_mask_text(value).unwrap_or_else(|| general_string(value));
    }
    // A Null formats as nothing, or as the mask's fourth section.
    if value.vtype() == VarType::Null {
        return split_sections(mask)
            .get(3)
            .map(|section| literal_text(section))
            .unwrap_or_default();
    }
    if is_named(mask) {
        // A named format reads text as a number, else as a date (its serial); other text comes
        // back unchanged (Excel: Format("abc", "Fixed") is "abc", Format("2020/01/02",
        // "General Number") is "43832").
        if value.vtype() == VarType::String {
            let text = value.as_bstr().map(|b| b.as_str()).unwrap_or_default();
            if parse_vba_numeric_string(&text).is_none() {
                return match crate::pure::date_time_text_serial_in(&text, calendar) {
                    Ok(serial) => named(&Variant::from_date_f64(serial), mask, calendar),
                    Err(_) => None,
                }
                .unwrap_or(text);
            }
        }
        if let Some(out) = named(value, mask, calendar) {
            return out;
        }
    }
    if has_string_mask_chars(mask) {
        return format_string(&general_string(value), mask);
    }
    // A number or date mask formats numeric text as its number and date or time text as its
    // serial, and returns other text unchanged (Excel: Format("13:30", "q") is "4",
    // Format("13:30", "aaaa") is "aaaa").
    if value.vtype() == VarType::String && !is_date_or_number_text(value, calendar) {
        return general_string(value);
    }
    if is_date_mask(mask) {
        format_date(value, split_sections(mask)[0], weeks, calendar)
    } else {
        format_numeric(value, mask)
    }
}

/// Format with no mask where it is not the value's own text (Excel: Format(#100/01/01#) is
/// "0100/01/01", CStr gives "100/01/01"; Format("1.50") is "1.5").
fn no_mask_text(value: &Variant) -> Option<String> {
    match value.vtype() {
        VarType::Date => value
            .as_date_f64()
            .map(|serial| regional::current().format_general_date_with(serial, true)),
        VarType::String => value
            .as_bstr()
            .and_then(|b| parse_vba_numeric_string(&b.as_str()))
            .map(|n| general_string(&Variant::from_f64(n))),
        _ => None,
    }
}

/// The named formats Format knows ("General Number" ... "Short Time"), matched by the whole mask
/// without regard to case.
const NAMED: [&str; 16] = [
    "general number",
    "currency",
    "fixed",
    "standard",
    "percent",
    "scientific",
    "yes/no",
    "true/false",
    "on/off",
    "general date",
    "long date",
    "medium date",
    "short date",
    "long time",
    "medium time",
    "short time",
];

fn is_named(mask: &str) -> bool {
    NAMED.iter().any(|name| mask.eq_ignore_ascii_case(name))
}

/// True when Format of `value` under `mask` raises 6: a date mask (a named date or time format
/// or a custom date mask) given a serial outside the Date range (Excel: Format(1E15, "Short
/// Date"), Format(1E15, " Fixed")). Text and other masks never do here.
pub fn date_overflows(value: &Variant, mask: &str, calendar: Calendar) -> bool {
    if mask.trim().is_empty() || matches!(value.vtype(), VarType::Empty | VarType::Null) {
        return false;
    }
    let date_mask = if is_named(mask) {
        NAMED[9..]
            .iter()
            .any(|name| mask.eq_ignore_ascii_case(name))
    } else {
        !has_string_mask_chars(mask) && is_date_mask(mask)
    };
    if !date_mask || value.vtype() == VarType::String {
        return false;
    }
    let serial = serial_of(value, calendar);
    // A NaN does not raise (Excel prints garbage digits for it).
    serial <= -657_435.0 || serial >= 2_958_466.0
}

/// [`apply_with`] as UTF-16 code units: where `Format` returns or rearranges the value's own
/// text (no mask, a string mask, text a number mask leaves alone) the text's units are kept,
/// unpaired surrogates included, as VBA keeps them.
pub fn apply_units(
    value: &Variant,
    mask: &str,
    first_day: i32,
    first_week: i32,
    calendar: Calendar,
) -> Vec<u16> {
    let trimmed = mask.trim();
    let own_text = || variant_to_vba_string(value).map(|text| text.payload_units().to_vec());
    if !matches!(value.vtype(), VarType::Empty | VarType::Null) {
        if trimmed.is_empty() {
            if let Some(text) = no_mask_text(value) {
                return text.encode_utf16().collect();
            }
            if let Ok(units) = own_text() {
                return units;
            }
        } else if !is_named(mask) && has_string_mask_chars(mask) {
            if let Ok(units) = own_text() {
                return format_string_units(&units, mask);
            }
        } else if value.vtype() == VarType::String
            && !is_date_or_number_text(value, calendar)
            && let Ok(units) = own_text()
        {
            return units;
        }
    }
    apply_with(value, mask, first_day, first_week, calendar)
        .encode_utf16()
        .collect()
}

/// Each unpaired surrogate stands in as a supplementary private-use character, so text that
/// holds one can go through `str`-based code; [`restore_unpaired`] puts them back.
const STAND_IN: u32 = 0xF_0000;

/// The units as text, an unpaired surrogate as its stand-in.
pub fn with_stand_ins(units: &[u16]) -> String {
    char::decode_utf16(units.iter().copied())
        .map(|item| match item {
            Ok(c) => c,
            Err(unpaired) => char::from_u32(STAND_IN + u32::from(unpaired.unpaired_surrogate()))
                .expect("supplementary private-use character"),
        })
        .collect()
}

/// The units with each stand-in back as its unpaired surrogate (units already unpaired are kept).
pub fn restore_unpaired(units: &[u16]) -> Vec<u16> {
    let mut out = Vec::with_capacity(units.len());
    for item in char::decode_utf16(units.iter().copied()) {
        match item {
            Ok(c) if (STAND_IN + 0xD800..STAND_IN + 0xE000).contains(&u32::from(c)) => {
                out.push((u32::from(c) - STAND_IN) as u16);
            }
            Ok(c) => {
                let mut buf = [0u16; 2];
                out.extend_from_slice(c.encode_utf16(&mut buf));
            }
            Err(unpaired) => out.push(unpaired.unpaired_surrogate()),
        }
    }
    out
}

/// The week-numbering settings of a `Format` call.
#[derive(Clone, Copy)]
struct Weeks {
    first_day: i32,
    first_week: i32,
}

impl Weeks {
    const DEFAULT: Weeks = Weeks {
        first_day: 1,
        first_week: 1,
    };
}

/// `Format` of a number under one of the plain masks `0`, `0.00` and `#,##0.00` (any number of
/// decimal places): the same digits as [`format_numeric`] gives, without taking the mask apart.
/// `None` for any other value or mask.
pub fn plain_number(value: &Variant, mask: &[u16]) -> Option<Vec<u16>> {
    /// The digits of a Double in the notation of `{:e}`.
    struct Digits {
        text: [u8; 32],
        length: usize,
    }
    impl core::fmt::Write for Digits {
        fn write_str(&mut self, s: &str) -> core::fmt::Result {
            let end = self.length + s.len();
            let place = self.text.get_mut(self.length..end);
            place.ok_or(core::fmt::Error)?.copy_from_slice(s.as_bytes());
            self.length = end;
            Ok(())
        }
    }
    const UNIT_0: u16 = b'0' as u16;
    const GROUPED: [u16; 5] = [b'#' as u16, b',' as u16, b'#' as u16, b'#' as u16, UNIT_0];

    let (grouping, places) = match mask {
        [UNIT_0, places @ ..] => (false, places),
        _ => (true, mask.strip_prefix(&GROUPED)?),
    };
    let places = match places {
        [] => 0,
        [dot, zeros @ ..]
            if *dot == u16::from(b'.')
                && (1..=15).contains(&zeros.len())
                && zeros.iter().all(|unit| *unit == UNIT_0) =>
        {
            zeros.len()
        }
        _ => return None,
    };
    let (number, significant) = match value.vtype() {
        VarType::Double => (value.as_f64()?, 15),
        VarType::Single => (f64::from(value.as_f32()?), 7),
        VarType::Integer => (f64::from(value.as_i16()?), 15),
        VarType::Long => (f64::from(value.as_i32()?), 15),
        _ => return None,
    };
    if number.is_nan() || number.abs() >= 1e15 {
        return None;
    }
    // The digits before the point and `places` after it, with one in front for a carry.
    let mut digits = [0u8; 40];
    let mut whole = 1;
    if number != 0.0 {
        let mut shown = Digits {
            text: [0; 32],
            length: 0,
        };
        core::fmt::Write::write_fmt(
            &mut shown,
            format_args!("{:.*e}", significant - 1, number.abs()),
        )
        .ok()?;
        let shown = core::str::from_utf8(&shown.text[..shown.length]).ok()?;
        let (mantissa, exponent) = shown.split_once('e')?;
        let exponent: i32 = exponent.parse().ok()?;
        whole = usize::try_from(exponent + 1).unwrap_or(0).max(1);
        let keep = i32::try_from(whole + places).ok()?;
        // Where the first digit goes, counted from the first one kept.
        let first = i32::try_from(whole).ok()? - 1 - exponent;
        let mut up = false;
        let mantissa = mantissa.bytes().filter(u8::is_ascii_digit);
        for (at, digit) in (first..).zip(mantissa) {
            if at < keep {
                digits[1 + usize::try_from(at).ok()?] = digit - b'0';
            } else {
                up = at == keep && digit >= b'5';
                break;
            }
        }
        for digit in digits[..=whole + places].iter_mut().rev() {
            if !up {
                break;
            }
            up = *digit == 9;
            *digit = if up { 0 } else { *digit + 1 };
        }
    }
    let (integer, fraction) = digits[..=whole + places].split_at(whole + 1);
    // One zero stays before the point.
    let integer = match integer.iter().position(|digit| *digit != 0) {
        Some(first) => &integer[first..],
        None => &integer[whole..],
    };
    let unit = |digit: &u8| UNIT_0 + u16::from(*digit);
    let region = regional::current();
    let mut out = Vec::with_capacity(32);
    if number < 0.0 && digits.iter().any(|digit| *digit != 0) {
        out.push(u16::from(b'-'));
    }
    for (at, digit) in integer.iter().enumerate() {
        if grouping && at > 0 && (integer.len() - at).is_multiple_of(3) {
            out.extend(region.group_separator.encode_utf16());
        }
        out.push(unit(digit));
    }
    if places > 0 {
        out.extend(region.decimal_separator.encode_utf16());
        out.extend(fraction.iter().map(unit));
    }
    Some(out)
}

/// `Format` of a date under a mask of numeric fields and separators, such as `yyyy-mm-dd` or
/// `dd/mm/yyyy hh:nn:ss`: the same text as [`format_date`] gives, without taking the mask apart.
/// `None` for any other value or mask, and for a date out of range.
pub fn plain_date(value: &Variant, mask: &[u16], calendar: Calendar) -> Option<Vec<u16>> {
    const LONGEST: usize = 32;
    if value.vtype() != VarType::Date || calendar != Calendar::Gregorian || mask.len() > LONGEST {
        return None;
    }
    let serial = value.as_date_f64()?;
    if !(serial > -657_435.0 && serial < 2_958_466.0) {
        return None;
    }
    // Spaces around a mask, or nothing but separators, have rules of their own.
    let letter = |unit: Option<&u16>| {
        let byte = u8::try_from(*unit?).ok()?.to_ascii_lowercase();
        matches!(byte, b'y' | b'm' | b'd' | b'h' | b'n' | b's').then_some(byte)
    };
    letter(mask.first())?;
    letter(mask.last())?;
    let (year, month, day) = serial_to_ymd(serial);
    let (hour, minute, second) = calcvba_runtime::vba_date::serial_to_hms(serial);
    let mut out = Vec::with_capacity(LONGEST);
    let digits = |out: &mut Vec<u16>, value: i64, width: usize| {
        let mut value = u32::try_from(value).ok()?;
        let mut text = [0u16; 4];
        let mut at = text.len();
        while at > text.len() - width || value > 0 {
            at = at.checked_sub(1)?;
            text[at] = u16::from(b'0') + (value % 10) as u16;
            value /= 10;
        }
        out.extend_from_slice(&text[at..]);
        Some(())
    };
    // `m` and `mm` are minutes after an hour, across separators.
    let mut after_hour = false;
    let mut rest = mask;
    while let Some(unit) = rest.first() {
        let Some(field) = letter(Some(unit)) else {
            if !matches!(u8::try_from(*unit).ok()?, b'-' | b'/' | b':' | b' ') {
                return None;
            }
            out.push(*unit);
            rest = &rest[1..];
            continue;
        };
        let end = rest
            .iter()
            .position(|unit| letter(Some(unit)) != Some(field));
        let (run, after) = rest.split_at(end.unwrap_or(rest.len()));
        let (value, width) = match (field, run.len()) {
            (b'y', 4) => (year, 4),
            (b'y', 2) => (year % 100, 2),
            (b'm', width @ 1..=2) => (if after_hour { minute } else { month }, width),
            (b'd', width @ 1..=2) => (day, width),
            (b'h', width @ 1..=2) => (hour, width),
            (b'n', width @ 1..=2) => (minute, width),
            (b's', width @ 1..=2) => (second, width),
            _ => return None,
        };
        digits(&mut out, value, width)?;
        after_hour = field == b'h';
        rest = after;
    }
    Some(out)
}

/// True when the mask has an unquoted, unescaped string-format character.
fn has_string_mask_chars(mask: &str) -> bool {
    let mut quoted = false;
    let mut chars = mask.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => quoted = !quoted,
            '\\' if !quoted => {
                chars.next();
            }
            '@' | '&' | '<' | '>' if !quoted => return true,
            _ => {}
        }
    }
    false
}

/// A mask section's literal text: quotes dropped, a backslash taking the next character as is.
fn literal_text(section: &str) -> String {
    let mut out = String::new();
    let mut chars = section.chars();
    let mut quoted = false;
    while let Some(c) = chars.next() {
        match c {
            '"' => quoted = !quoted,
            '\\' if !quoted => out.extend(chars.next()),
            _ => out.push(c),
        }
    }
    out
}

fn format_string(text: &str, mask: &str) -> String {
    let units: Vec<u16> = text.encode_utf16().collect();
    String::from_utf16_lossy(&format_string_units(&units, mask))
}

/// Each placeholder consumes one UTF-16 unit. `@` adds a space for a missing unit
/// and `&` emits nothing. `!` aligns the input to the left. The second mask section
/// applies to empty text.
fn format_string_units(units: &[u16], mask: &str) -> Vec<u16> {
    let sections = split_sections(mask);
    let section = if units.is_empty() && sections.len() >= 2 {
        sections[1]
    } else {
        sections[0]
    };
    let mut upper = false;
    let mut lower = false;
    let mut left = false;
    // Pattern items: Some(true) = `@`, Some(false) = `&`, None carries a literal.
    let mut items: Vec<(Option<bool>, char)> = Vec::new();
    let mut chars = section.chars();
    let mut quoted = false;
    while let Some(c) = chars.next() {
        match c {
            '"' => quoted = !quoted,
            _ if quoted => items.push((None, c)),
            '\\' => {
                if let Some(next) = chars.next() {
                    items.push((None, next));
                }
            }
            '@' => items.push((Some(true), ' ')),
            '&' => items.push((Some(false), ' ')),
            '!' => left = true,
            '>' => upper = true,
            '<' => lower = true,
            other => items.push((None, other)),
        }
    }
    let placeholders = items.iter().filter(|(kind, _)| kind.is_some()).count();
    // Filled from the left, text longer than the placeholders keeps its last characters (Excel:
    // Format(123456789.5, "!@@@@@@") is "6789.5").
    let units = if left {
        &units[units.len().saturating_sub(placeholders)..]
    } else {
        units
    };
    let mut source = units.iter().copied();
    let mut padding = if left {
        0
    } else {
        placeholders.saturating_sub(units.len())
    };
    let mut out = Vec::new();
    for (kind, literal) in items {
        match kind {
            None => out.extend_from_slice(literal.encode_utf16(&mut [0; 2])),
            Some(pad_space) => {
                if padding > 0 {
                    padding -= 1;
                    if pad_space {
                        out.push(u16::from(b' '));
                    }
                } else if let Some(unit) = source.next() {
                    out.push(unit);
                } else if pad_space {
                    out.push(u16::from(b' '));
                }
            }
        }
    }
    out.extend(source);
    if upper {
        return with_stand_ins(&out).to_uppercase().encode_utf16().collect();
    }
    if lower {
        return with_stand_ins(&out).to_lowercase().encode_utf16().collect();
    }
    out
}

fn general_string(value: &Variant) -> String {
    variant_to_vba_string(value)
        .map(|b| b.as_str())
        .unwrap_or_default()
}

fn num(value: &Variant) -> f64 {
    // A String operand parses per VBA's lenient numeric rules ("123.5" -> 123.5), else as a date
    // or time (its serial), before defaulting to 0 — coerce_to(String, Double) has no arm.
    if value.vtype() == VarType::String {
        let text = value.as_bstr().map(|b| b.as_str()).unwrap_or_default();
        return parse_vba_numeric_string(&text)
            .or_else(|| crate::pure::date_time_text_serial_in(&text, calendar::current()).ok())
            .unwrap_or(0.0);
    }
    coerce_to(value, VarType::Double)
        .ok()
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0)
}

/// True when text parses as a number or a date.
pub fn is_date_or_number_text(value: &Variant, calendar: Calendar) -> bool {
    value.as_bstr().is_some_and(|b| {
        let t = b.as_str();
        parse_vba_numeric_string(&t).is_some()
            || crate::pure::date_time_text_serial_in(&t, calendar).is_ok()
    })
}

fn serial_of(value: &Variant, calendar: Calendar) -> f64 {
    if let Some(serial) = value.as_date_f64() {
        return serial;
    }
    // A date-like String under a date mask (Format("2020-05-01", "yyyy")) parses
    // to a serial; a numeric string falls through to `num`.
    if let Some(text) = value.as_bstr()
        && let Ok(serial) = crate::pure::date_time_text_serial_in(&text.as_str(), calendar)
    {
        return serial;
    }
    num(value)
}

// ── Named formats ─────────────────────────────────────────────────────────────

fn named(value: &Variant, mask: &str, calendar: Calendar) -> Option<String> {
    match mask.to_ascii_lowercase().as_str() {
        "general number" => Some(calcvba_runtime::coerce::in_region(general_number(num(
            value,
        )))),
        "currency" => {
            let region = regional::current();
            let symbol = &region.currency_symbol;
            let number = format_numeric(value, "#,##0.00");
            Some(match number.strip_prefix('-') {
                Some(magnitude) => format!("-{symbol}{magnitude}"),
                None => format!("{symbol}{number}"),
            })
        }
        "fixed" => Some(format_numeric(value, "0.00")),
        "standard" => Some(format_numeric(value, "#,##0.00")),
        "percent" => Some(format_numeric(value, "0.00%")),
        "scientific" => Some(format_numeric(value, "0.00E+00")),
        "yes/no" => Some(bool_word(value, "Yes", "No")),
        "true/false" => Some(bool_word(value, "True", "False")),
        "on/off" => Some(bool_word(value, "On", "Off")),
        // Format pads the year as with no mask (Excel: a NaN shows "0000/01/01 ...").
        "general date" => Some(
            regional::current()
                .format_general_date_with(serial_of(value, calendar::current()), true),
        ),
        "long date" => format_date_time(value, 1),
        "medium date" => Some(format_date(value, "dd-mmm-yy", Weeks::DEFAULT, calendar)),
        "short date" => format_date_time(value, 2),
        "long time" => format_date_time(value, 3),
        "medium time" => {
            let region = regional::current();
            Some(region.format_date_pattern(serial_of(value, calendar), &region.medium_time, true))
        }
        "short time" => format_date_time(value, 4),
        _ => None,
    }
}

fn bool_word(value: &Variant, yes: &str, no: &str) -> String {
    if num(value) != 0.0 { yes } else { no }.to_string()
}

/// Format a number with the current regional separators and the supplied options.
pub fn format_number(
    value: &Variant,
    decimals: usize,
    include_leading_digit: bool,
    parens_for_negative: bool,
    group_digits: bool,
) -> String {
    format_signed_fixed(
        num(value),
        0,
        decimals,
        include_leading_digit,
        parens_for_negative,
        group_digits,
        ("", ""),
    )
}

/// Deterministic `FormatCurrency` helper using the same `$`/`,`/`.` convention
/// already used by the named `Format(..., "Currency")` path.
pub fn format_currency(
    value: &Variant,
    decimals: usize,
    include_leading_digit: bool,
    parens_for_negative: bool,
    group_digits: bool,
) -> String {
    format_signed_fixed(
        num(value),
        0,
        decimals,
        include_leading_digit,
        parens_for_negative,
        group_digits,
        (&regional::current().currency_symbol, ""),
    )
}

/// Deterministic `FormatPercent` helper: multiply by 100, append `%`.
pub fn format_percent(
    value: &Variant,
    decimals: usize,
    include_leading_digit: bool,
    parens_for_negative: bool,
    group_digits: bool,
) -> String {
    format_signed_fixed(
        num(value),
        2,
        decimals,
        include_leading_digit,
        parens_for_negative,
        group_digits,
        ("", "%"),
    )
}

/// Deterministic `FormatDateTime` helper. `named_format` is one of the
/// `vbGeneralDate`/`vbLongDate`/`vbShortDate`/`vbLongTime`/`vbShortTime`
/// constants; regional settings are bounded to this module's existing masks.
pub fn format_date_time(value: &Variant, named_format: i32) -> Option<String> {
    let region = regional::current();
    let serial = serial_of(value, calendar::current());
    let pattern = |mask| region.format_date_pattern(serial, mask, true);
    Some(match named_format {
        0 => region.format_general_date(serial),
        1 => pattern(&region.long_date),
        2 => pattern(&region.short_date),
        3 => pattern(&region.long_time),
        4 => pattern("HH:mm"),
        _ => return None,
    })
}

/// `value` times 10^`shift` between `affixes` (FormatPercent's 2 moves the decimal digits, so
/// Infinity shows as "inf00.00%" as in Excel).
fn format_signed_fixed(
    value: f64,
    shift: i32,
    decimals: usize,
    include_leading_digit: bool,
    parens_for_negative: bool,
    group_digits: bool,
    (prefix, suffix): (&str, &str),
) -> String {
    let mut dec = Dec::from_f64(value);
    if dec.digits.iter().any(|d| *d != 0) {
        dec.exp10 += shift;
    }
    let number = format_fixed_abs(&dec, decimals, include_leading_digit, group_digits);
    // A value that rounds to zero shows no sign (Excel: FormatNumber(-0.125, 0) is "0").
    let negative = value < 0.0 && number.chars().any(|c| c.is_alphanumeric() && c != '0');
    let body = format!("{prefix}{number}{suffix}");
    if negative {
        if parens_for_negative {
            format!("({body})")
        } else {
            format!("-{body}")
        }
    } else {
        body
    }
}

fn format_fixed_abs(
    dec: &Dec,
    decimals: usize,
    include_leading_digit: bool,
    group_digits: bool,
) -> String {
    // FormatNumber and FormatPercent keep the decimal separator for any positive
    // precision while wrapping the rendered fractional digit count modulo 256.
    let fractional_digits = decimals & 0xFF;
    let (integer, fraction) = dec.to_fixed(fractional_digits);
    let mut int_s = if integer.is_empty() {
        "0".to_string()
    } else {
        integer.into_iter().map(digit_char).collect()
    };
    if !include_leading_digit && decimals > 0 && int_s == "0" {
        int_s.clear();
    } else if group_digits {
        int_s = group_thousands(&int_s);
    }
    if decimals > 0 {
        int_s.push_str(&regional::current().decimal_separator);
        int_s.extend(fraction.into_iter().map(digit_char));
    }
    int_s
}

/// VBA "General Number": up to 15 significant digits, no grouping, trailing zeros trimmed,
/// `E+nn` form for very large or small magnitudes.
fn general_number(n: f64) -> String {
    if n == 0.0 {
        // Excel: Format(-0#, "General Number") is "-0".
        return if n.is_sign_negative() { "-0" } else { "0" }.to_string();
    }
    let dec = Dec::from_f64(n);
    let mut digits = dec.digits.clone();
    while digits.len() > 1 && digits.last() == Some(&0) {
        digits.pop();
    }
    let e = dec.exp10;
    let sign = if n < 0.0 { "-" } else { "" };
    let text = |r: std::ops::Range<usize>| -> String {
        digits[r].iter().map(|d| digit_char(*d)).collect()
    };
    if !(-6..15).contains(&e) {
        let mut out = format!("{sign}{}", text(0..1));
        if digits.len() > 1 {
            out.push('.');
            out.push_str(&text(1..digits.len()));
        }
        let esign = if e < 0 { '-' } else { '+' };
        return format!("{out}E{esign}{:02}", e.abs());
    }
    if e >= 0 {
        let int_len = e as usize + 1;
        let mut all = digits.clone();
        if all.len() < int_len {
            all.resize(int_len, 0);
        }
        let int: String = all[..int_len].iter().map(|d| digit_char(*d)).collect();
        if all.len() > int_len {
            let frac: String = all[int_len..].iter().map(|d| digit_char(*d)).collect();
            format!("{sign}{int}.{frac}")
        } else {
            format!("{sign}{int}")
        }
    } else {
        let zeros = "0".repeat((-e - 1) as usize);
        format!("{sign}0.{zeros}{}", text(0..digits.len()))
    }
}

// ── Numeric masks ───────────────────────────────────────────────────────────

/// True when the mask holds a date/time token outside quotes, escapes and `[...]`.
fn is_date_mask(mask: &str) -> bool {
    if mask.eq_ignore_ascii_case("c") || mask.eq_ignore_ascii_case("ttttt") {
        return true;
    }
    let mut chars = mask.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                chars.find(|c| *c == '"');
            }
            '\\' => {
                chars.next();
            }
            '[' => {
                chars.find(|c| *c == ']');
            }
            'y' | 'm' | 'd' | 'h' | 'n' | 's' | 'w' | 'q' => return true,
            'Y' | 'M' | 'D' | 'H' | 'N' | 'S' | 'W' | 'Q' => return true,
            'a' | 'A' => {
                let rest = chars.as_str().as_bytes();
                let starts = |token: &[u8]| {
                    rest.get(..token.len())
                        .is_some_and(|start| start.eq_ignore_ascii_case(token))
                };
                if starts(b"/p") || starts(b"m/pm") || starts(b"mpm") {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}

/// Splits a mask at `;` outside quotes and escapes.
fn split_sections(mask: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut quoted = false;
    let mut escaped = false;
    for (i, c) in mask.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match c {
            '\\' if !quoted => escaped = true,
            '"' => quoted = !quoted,
            ';' if !quoted => {
                out.push(&mask[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(&mask[start..]);
    out
}

/// A number as up to 15 significant decimal digits (what Excel works from), `d.ddd × 10^exp10`.
#[derive(Clone)]
struct Dec {
    digits: Vec<u8>,
    exp10: i32,
}

impl Dec {
    fn from_decimal(value: Decimal96) -> Self {
        let magnitude = value.magnitude_u128();
        let digits: Vec<_> = magnitude
            .to_string()
            .bytes()
            .map(|digit| digit - b'0')
            .collect();
        let exp10 = if magnitude == 0 {
            0
        } else {
            digits.len() as i32 - 1 - i32::from(value.scale())
        };
        Self { digits, exp10 }
    }

    fn from_f64(v: f64) -> Dec {
        Self::from_f64_digits(v, 15)
    }

    /// `v` to `significant` digits. Infinity and NaN are the "digits" `inf` and `nan` with three
    /// integer places, as Excel VBA lays them out (Format(1/0, "Fixed") is "inf.00",
    /// Format(1/0, "Scientific") "i.nfE+02").
    fn from_f64_digits(v: f64, significant: usize) -> Dec {
        if !v.is_finite() {
            let word = if v.is_nan() { "nan" } else { "inf" };
            return Dec {
                digits: word.bytes().map(|b| b.wrapping_sub(b'0')).collect(),
                exp10: 2,
            };
        }
        if v == 0.0 {
            return Dec {
                digits: vec![0],
                exp10: 0,
            };
        }
        let s = format!("{:.*e}", significant - 1, v.abs());
        let (mant, exp) = s.split_once('e').unwrap_or((&s, "0"));
        Dec {
            digits: mant
                .bytes()
                .filter(u8::is_ascii_digit)
                .map(|b| b - b'0')
                .collect(),
            exp10: exp.parse().unwrap_or(0),
        }
    }

    /// Integer digits (no leading zeros) and exactly `frac` fraction digits, rounded half up.
    fn to_fixed(&self, frac: usize) -> (Vec<u8>, Vec<u8>) {
        let mut all = self.digits.clone();
        let mut ipos = self.exp10 + 1;
        if ipos <= 0 {
            let mut z = vec![0u8; (-ipos) as usize];
            z.extend(all);
            all = z;
            ipos = 0;
        } else if ipos as usize > all.len() {
            all.resize(ipos as usize, 0);
        }
        let mut ipos = ipos as usize;
        let keep = ipos + frac;
        if all.len() > keep {
            let up = all[keep] >= 5;
            all.truncate(keep);
            if up {
                let mut i = keep;
                loop {
                    if i == 0 {
                        all.insert(0, 1);
                        ipos += 1;
                        break;
                    }
                    i -= 1;
                    if all[i] == 9 {
                        all[i] = 0;
                    } else {
                        all[i] += 1;
                        break;
                    }
                }
            }
        } else {
            all.resize(keep, 0);
        }
        let frac_digits = all[ipos..].to_vec();
        let int_digits: Vec<u8> = all[..ipos]
            .iter()
            .copied()
            .skip_while(|d| *d == 0)
            .collect();
        (int_digits, frac_digits)
    }
}

#[derive(Clone, Debug)]
enum Tok {
    Digit(char),
    Dot,
    Comma,
    Percent,
    Exp { ch: char, plus: bool, digits: usize },
    Lit(String),
}

fn tokenize(section: &str) -> Vec<Tok> {
    let chars: Vec<char> = section.chars().collect();
    let mut toks = Vec::new();
    let mut seen_digit = false;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        match c {
            '"' => {
                let mut s = String::new();
                i += 1;
                while i < chars.len() && chars[i] != '"' {
                    s.push(chars[i]);
                    i += 1;
                }
                toks.push(Tok::Lit(s));
            }
            '\\' => {
                i += 1;
                if let Some(n) = chars.get(i) {
                    toks.push(Tok::Lit(n.to_string()));
                }
            }
            '0' | '#' => {
                seen_digit = true;
                toks.push(Tok::Digit(c));
            }
            '.' => toks.push(Tok::Dot),
            ',' => toks.push(Tok::Comma),
            '%' => toks.push(Tok::Percent),
            'e' | 'E' if seen_digit && matches!(chars.get(i + 1), Some('+') | Some('-')) => {
                let plus = chars[i + 1] == '+';
                let mut digits = 0;
                let mut j = i + 2;
                while j < chars.len() && matches!(chars[j], '0' | '#') {
                    digits += 1;
                    j += 1;
                }
                toks.push(Tok::Exp {
                    ch: c,
                    plus,
                    digits,
                });
                i = j - 1;
            }
            other => toks.push(Tok::Lit(other.to_string())),
        }
        i += 1;
    }
    toks
}

fn tok_text(tok: &Tok) -> String {
    match tok {
        Tok::Lit(s) => s.clone(),
        Tok::Percent => "%".to_string(),
        Tok::Dot => ".".to_string(),
        Tok::Comma => ",".to_string(),
        Tok::Digit(c) => c.to_string(),
        Tok::Exp { .. } => String::new(),
    }
}

struct Rendered {
    text: String,
    zero: bool,
}

fn format_numeric(value: &Variant, mask: &str) -> String {
    let (decimal, negative, zero) = if let Some(value) = value.as_decimal96()
        && value.scale() <= 28
    {
        let decimal = Dec::from_decimal(value);
        let zero = decimal.digits == [0];
        (decimal, value.is_negative() && !zero, zero)
    } else {
        let n = num(value);
        // A Single shows its own 7 significant digits (Excel: Format(CSng(0.1),
        // "0.0000000000") is "0.1000000000").
        let significant = if value.vtype() == VarType::Single {
            7
        } else {
            15
        };
        (Dec::from_f64_digits(n, significant), n < 0.0, n == 0.0)
    };
    let sections = split_sections(mask);
    // An empty section is a missing one, printed with the positive section (the Format page).
    let zero_section = sections.get(2).copied().filter(|s| !s.is_empty());
    if zero && let Some(section) = zero_section {
        return render_section(section, decimal).text;
    }
    // The negative section carries its own sign.
    let negative_section = sections
        .get(1)
        .copied()
        .filter(|s| negative && !s.is_empty());
    let r = render_section(negative_section.unwrap_or(sections[0]), decimal.clone());
    if r.zero {
        // A value that rounds to zero is shown as zero: the zero section, else the positive
        // section, unsigned (Excel: Format(0.3, "0;-0;""zero""") is "zero",
        // Format(-0.0025@, "$#,##0.00;($#,##0.00)") is "$0.00"). The section it falls back to
        // shows that zero, whatever its own precision.
        let rounded = Dec::from_f64(0.0);
        return match (zero_section, negative_section) {
            (Some(section), _) => render_section(section, rounded).text,
            (None, Some(_)) => render_section(sections[0], rounded).text,
            (None, None) => r.text,
        };
    }
    if negative && negative_section.is_none() {
        format!("-{}", r.text)
    } else {
        r.text
    }
}

fn digit_char(d: u8) -> char {
    // wrapping: Infinity's and NaN's "digits" are letters
    b'0'.wrapping_add(d) as char
}

/// Lays the integer digits `d` over the placeholder tokens (right to left, the leftmost
/// placeholder taking any surplus) and the fraction digits `f` over the fraction placeholders.
fn layout_number(
    before: &[Tok],
    after: &[Tok],
    d: &[u8],
    f: &[u8],
    has_dot: bool,
    grouping: bool,
) -> String {
    let region = regional::current();
    let leftmost = before.iter().position(|t| matches!(t, Tok::Digit(_)));
    let mut rev: Vec<String> = Vec::new();
    let mut pos = 0usize;
    let push_digit = |rev: &mut Vec<String>, ch: char, pos: usize| {
        if grouping && pos > 0 && pos.is_multiple_of(3) {
            rev.push(region.group_separator.clone());
        }
        rev.push(ch.to_string());
    };
    for (idx, tok) in before.iter().enumerate().rev() {
        match tok {
            Tok::Digit(c) => {
                if Some(idx) == leftmost {
                    if pos < d.len() {
                        while pos < d.len() {
                            push_digit(&mut rev, digit_char(d[d.len() - 1 - pos]), pos);
                            pos += 1;
                        }
                    } else {
                        if *c == '0' {
                            push_digit(&mut rev, '0', pos);
                        }
                        pos += 1;
                    }
                } else if pos < d.len() {
                    push_digit(&mut rev, digit_char(d[d.len() - 1 - pos]), pos);
                    pos += 1;
                } else {
                    if *c == '0' {
                        push_digit(&mut rev, '0', pos);
                    }
                    pos += 1;
                }
            }
            other => rev.push(tok_text(other)),
        }
    }
    let mut out: String = rev.into_iter().rev().collect();
    if leftmost.is_none() && !d.is_empty() {
        out = d.iter().map(|x| digit_char(*x)).collect::<String>() + &out;
    }
    if has_dot {
        out.push_str(&region.decimal_separator);
    }
    let slots: Vec<usize> = after
        .iter()
        .enumerate()
        .filter(|(_, t)| matches!(t, Tok::Digit(_)))
        .map(|(i, _)| i)
        .collect();
    let mut keep = slots.len();
    while keep > 0 {
        let i = slots[keep - 1];
        if matches!(after[i], Tok::Digit('#')) && f.get(keep - 1).copied().unwrap_or(0) == 0 {
            keep -= 1;
        } else {
            break;
        }
    }
    let mut k = 0;
    for tok in after {
        match tok {
            Tok::Digit(_) => {
                if k < keep {
                    out.push(digit_char(f.get(k).copied().unwrap_or(0)));
                }
                k += 1;
            }
            other => out.push_str(&tok_text(other)),
        }
    }
    out
}

fn main_bounds(toks: &[Tok]) -> (Option<usize>, usize, Option<usize>) {
    let exp_at = toks.iter().position(|t| matches!(t, Tok::Exp { .. }));
    let main_end = exp_at.unwrap_or(toks.len());
    let dot_at = toks[..main_end].iter().position(|t| matches!(t, Tok::Dot));
    (exp_at, main_end, dot_at)
}

fn render_section(section: &str, mut dec: Dec) -> Rendered {
    let mut toks = tokenize(section);
    let Some(first_digit) = toks.iter().position(|t| matches!(t, Tok::Digit(_))) else {
        // No placeholders: still signed unless the value rounds to zero (Excel: Format(-1.25,
        // "aaaa") is "-aaaa").
        return Rendered {
            text: literal_text(section),
            zero: dec.to_fixed(0).0.is_empty(),
        };
    };
    let (_, main_end, dot_at) = main_bounds(&toks);
    let before_end = dot_at.unwrap_or(main_end);

    // Percent signs after the first placeholder scale by 100; commas become grouping (between
    // placeholders), scaling by 1000 (trailing the integer part) or nothing (after the point).
    let mut shift = 0i32;
    let mut grouping = false;
    for (i, t) in toks.iter().enumerate() {
        if matches!(t, Tok::Percent) && i > first_digit {
            shift += 2;
        }
        if matches!(t, Tok::Comma) && i < before_end && i > first_digit {
            if toks[i + 1..before_end]
                .iter()
                .any(|x| matches!(x, Tok::Digit(_)))
            {
                grouping = true;
            } else {
                shift -= 3;
            }
        }
    }
    toks.retain(|t| !matches!(t, Tok::Comma));
    let (exp_at, main_end, dot_at) = main_bounds(&toks);
    let before = &toks[..dot_at.unwrap_or(main_end)];
    let after: &[Tok] = match dot_at {
        Some(d) => &toks[d + 1..main_end],
        None => &[],
    };
    let frac_places = after.iter().filter(|t| matches!(t, Tok::Digit(_))).count();

    let is_zero_value = dec.digits.iter().all(|d| *d == 0);
    if !is_zero_value {
        dec.exp10 += shift;
    }

    if let Some(e) = exp_at {
        let Tok::Exp { ch, plus, digits } = toks[e].clone() else {
            unreachable!()
        };
        let int_places = before
            .iter()
            .filter(|t| matches!(t, Tok::Digit(_)))
            .count()
            .max(1);
        let m = Dec {
            digits: dec.digits.clone(),
            exp10: int_places as i32 - 1,
        };
        let mut exp = if is_zero_value {
            0
        } else {
            dec.exp10 - (int_places as i32 - 1)
        };
        let (mut d, f) = m.to_fixed(frac_places);
        if is_zero_value {
            // Excel: Format(0, "##0.0E+0") is "000.0E+0".
            d = vec![0; int_places];
        }
        if d.len() > int_places {
            d.truncate(int_places);
            exp += 1;
        }
        let mut text = layout_number(before, after, &d, &f, dot_at.is_some(), false);
        text.push(ch);
        if exp < 0 {
            text.push('-');
        } else if plus {
            text.push('+');
        }
        text.push_str(&format!("{:0>w$}", exp.abs(), w = digits.max(1)));
        for t in &toks[e + 1..] {
            text.push_str(&tok_text(t));
        }
        return Rendered {
            text,
            zero: is_zero_value,
        };
    }

    let (d, f) = dec.to_fixed(frac_places);
    let zero = d.is_empty() && f.iter().all(|x| *x == 0);
    let mut text = layout_number(before, after, &d, &f, dot_at.is_some(), grouping);
    for t in &toks[main_end..] {
        text.push_str(&tok_text(t));
    }
    Rendered { text, zero }
}

/// The separator between digit groups.
fn group_thousands(digits: &str) -> String {
    let region = regional::current();
    let n = digits.len();
    let mut out = String::with_capacity(n + n / 3);
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (n - i).is_multiple_of(3) {
            out.push_str(&region.group_separator);
        }
        out.push(ch);
    }
    out
}

// ── Date / time masks ─────────────────────────────────────────────────────────

struct DateParts {
    year: i64,
    month: i64,
    day: i64,
    hour: i64,
    minute: i64,
    second: i64,
    dow: usize, // 0 = Sunday … 6 = Saturday
}

fn decompose(serial: f64, calendar: Calendar) -> DateParts {
    let (year, month, day) = if serial.is_nan() {
        calcvba_runtime::vba_date::NAN_DATE_YMD
    } else {
        serial_to_ymd(serial)
    };
    // The time of day of a negative serial is that of its magnitude's fraction, as Excel formats it
    // (16.0.20625.20142, 2026-12-01): Format(-1.25, "hh:nn") is 06:00 and Format(-0.75, "hh:nn:ss")
    // is 18:00:00, the time CStr and Hour give, where floor() made them 18:00 and 06:00:00.
    let (_, (hour, minute, second)) = calcvba_runtime::vba_date::display_parts(serial);
    let dow = day_of_week(year as i32, month as u32, day as u32).rem_euclid(7) as usize;
    let (year, month, day) = if calendar == Calendar::Hijri {
        calendar.parts(serial)
    } else {
        (year, month, day)
    };
    DateParts {
        year,
        month,
        day,
        hour,
        minute,
        second,
        dow,
    }
}

fn format_date(value: &Variant, mask: &str, weeks: Weeks, calendar: Calendar) -> String {
    let serial = serial_of(value, calendar);
    let p = decompose(serial, calendar);
    let region = regional::current();
    let month_name = |abbreviated| {
        let name = region.month_name(p.month, abbreviated, calendar);
        name.unwrap_or_default().to_owned()
    };
    let lower = mask.to_ascii_lowercase();
    let use_12h = lower.contains("am/pm") || lower.contains("ampm") || lower.contains("a/p");
    let chars: Vec<char> = mask.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    // VBA: `m`/`mm` mean minutes when they follow an hour token (across literal
    // separators), month otherwise.
    let mut after_hour = false;
    while i < chars.len() {
        let rest = &chars[i..];
        match chars[i] {
            '"' => {
                i += 1;
                while i < chars.len() && chars[i] != '"' {
                    out.push(chars[i]);
                    i += 1;
                }
                i += 1;
                continue;
            }
            '\\' => {
                if let Some(c) = chars.get(i + 1) {
                    out.push(*c);
                }
                i += 2;
                continue;
            }
            '[' => {
                while i < chars.len() && chars[i] != ']' {
                    i += 1;
                }
                i += 1;
                continue;
            }
            _ => {}
        }
        // Every token starts with a letter.
        if !chars[i].is_ascii_alphabetic() {
            out.push(chars[i]);
            i += 1;
            continue;
        }
        let lower_case = chars[i].is_lowercase();
        let (text, advance, hour_token, calendar_token) = if starts_ci(rest, "yyyy") {
            (format!("{:04}", p.year), 4, false, true)
        } else if starts_ci(rest, "yy") {
            (format!("{:02}", p.year.rem_euclid(100)), 2, false, true)
        } else if starts_ci(rest, "y") {
            let day_of_year =
                calendar.days(p.year, p.month, p.day) - calendar.days(p.year, 1, 1) + 1;
            (day_of_year.to_string(), 1, false, true)
        } else if starts_ci(rest, "ww") {
            let week = format_week_of_year(
                p.year,
                p.month,
                p.day,
                weeks.first_day,
                weeks.first_week,
                calendar,
            );
            (week.to_string(), 2, false, true)
        } else if starts_ci(rest, "w") {
            let weekday = (p.dow as i32 - (weeks.first_day - 1)).rem_euclid(7) + 1;
            (weekday.to_string(), 1, false, true)
        } else if starts_ci(rest, "q") {
            (((p.month - 1) / 3 + 1).to_string(), 1, false, true)
        } else if starts_ci(rest, "mmmm") {
            (month_name(false), 4, false, true)
        } else if starts_ci(rest, "mmm") {
            (month_name(true), 3, false, true)
        } else if starts_ci(rest, "mm") {
            let v = if after_hour { p.minute } else { p.month };
            (field(v, 2), 2, false, true)
        } else if starts_ci(rest, "m") {
            let v = if after_hour { p.minute } else { p.month };
            (field(v, 1), 1, false, true)
        } else if starts_ci(rest, "dddddd") {
            (
                region.format_date_pattern(serial, &region.long_date, true),
                6,
                false,
                true,
            )
        } else if starts_ci(rest, "ddddd") {
            (
                region.format_date_pattern(serial, &region.short_date, true),
                5,
                false,
                true,
            )
        } else if starts_ci(rest, "dddd") {
            (region.weekdays[p.dow].clone(), 4, false, true)
        } else if starts_ci(rest, "ddd") {
            (region.abbreviated_weekdays[p.dow].clone(), 3, false, true)
        } else if starts_ci(rest, "dd") {
            (field(p.day, 2), 2, false, true)
        } else if starts_ci(rest, "d") {
            (field(p.day, 1), 1, false, true)
        } else if starts_ci(rest, "hh") {
            (field(hour_display(p.hour, use_12h), 2), 2, true, true)
        } else if starts_ci(rest, "h") {
            (field(hour_display(p.hour, use_12h), 1), 1, true, true)
        } else if starts_ci(rest, "nn") {
            (field(p.minute, 2), 2, false, true)
        } else if starts_ci(rest, "n") {
            (field(p.minute, 1), 1, false, true)
        } else if starts_ci(rest, "ss") {
            (field(p.second, 2), 2, false, true)
        } else if starts_ci(rest, "s") {
            (field(p.second, 1), 1, false, true)
        } else if starts_ci(rest, "am/pm") {
            (
                if p.hour < 12 { "AM" } else { "PM" }.to_string(),
                5,
                false,
                true,
            )
        } else if starts_ci(rest, "ampm") {
            (region.designator(p.hour).to_owned(), 4, false, true)
        } else if starts_ci(rest, "a/p") {
            (
                if p.hour < 12 { "A" } else { "P" }.to_string(),
                3,
                false,
                true,
            )
        } else if starts_ci(rest, "ttttt") {
            (
                region.format_date_pattern(serial, &region.long_time, true),
                5,
                false,
                true,
            )
        } else if starts_ci(rest, "c") {
            (
                region.format_general_date_with(serial, true),
                1,
                false,
                true,
            )
        } else {
            (chars[i].to_string(), 1, false, false)
        };
        if lower_case && (text == "AM" || text == "PM" || text == "A" || text == "P") {
            out.push_str(&text.to_lowercase());
        } else {
            out.push_str(&text);
        }
        i += advance;
        if calendar_token {
            after_hour = hour_token;
        }
        // literal separators leave `after_hour` unchanged so "hh:mm" reads mm as
        // minutes.
    }
    out
}

fn hour_display(hour24: i64, use_12h: bool) -> i64 {
    if use_12h {
        calcvba_runtime::vba_date::hour_of_12(hour24)
    } else {
        hour24
    }
}

/// A day, month, hour, minute or second field of `width` digits (see
/// [`calcvba_runtime::vba_date::push_date_field`]).
fn field(value: i64, width: usize) -> String {
    let mut out = String::new();
    calcvba_runtime::vba_date::push_date_field(&mut out, value, width);
    out
}

fn starts_ci(rest: &[char], token: &str) -> bool {
    let mut rest = rest.iter();
    token
        .chars()
        .all(|t| rest.next().is_some_and(|c| c.eq_ignore_ascii_case(&t)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fmt(n: f64, mask: &str) -> String {
        apply(&Variant::from_f64(n), mask)
    }
    fn fmt_date(serial: f64, mask: &str) -> String {
        apply(&Variant::from_date_f64(serial), mask)
    }

    #[test]
    fn numeric_masks() {
        regional::with_settings(regional::RegionalSettings::en_us(), || {
            assert_eq!(fmt(1234.5, "#,##0.00"), "1,234.50");
            assert_eq!(fmt(-1234.5, "#,##0.00"), "-1,234.50");
            assert_eq!(fmt(1234.567, "0.00"), "1234.57");
            assert_eq!(fmt(5.0, "00000"), "00005");
            assert_eq!(fmt(0.5, "0%"), "50%");
            assert_eq!(fmt(0.5, "0.0%"), "50.0%");
            assert_eq!(fmt(12345.0, "0.00E+00"), "1.23E+04");
        });
    }

    #[test]
    fn plain_masks_agree_with_the_general_way() {
        let mut state = 0x9E37_79B9_7F4A_7C15u64;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        let masks = [
            "0",
            "0.0",
            "0.00",
            "0.0000000",
            "#,##0",
            "#,##0.00",
            "0.000000000000000",
        ];
        let mut taken = 0;
        let cases = std::env::var("CALCVBA_FORMAT_CASES")
            .ok()
            .and_then(|text| text.parse().ok())
            .unwrap_or(20_000);
        for case in 0..cases {
            let bits = next();
            let number = match case % 6 {
                0 => f64::from_bits(bits),
                1 => (bits % 2_000_001) as f64 / 100.0 - 10_000.0,
                2 => (bits % 20_001) as f64 / 1000.0 - 10.0,
                3 => bits as f64 / 2f64.powi((next() % 90) as i32),
                4 => 10f64.powi((bits % 34) as i32 - 17) * if bits & 64 == 0 { 1.0 } else { -1.0 },
                _ => (10f64.powi((bits % 16) as i32) - 0.5) / 10f64.powi((bits >> 8) as i32 & 15),
            };
            let value = match case % 4 {
                0 => Variant::from_f32(number as f32),
                1 => Variant::from_i32(bits as i32 >> (bits >> 40 & 31)),
                _ => Variant::from_f64(number),
            };
            for mask in masks {
                let units: Vec<u16> = mask.encode_utf16().collect();
                if let Some(text) = plain_number(&value, &units) {
                    taken += 1;
                    assert_eq!(
                        String::from_utf16_lossy(&text),
                        apply(&value, mask),
                        "{value:?} {mask}"
                    );
                }
            }
        }
        assert!(taken > cases * 4);
    }

    #[test]
    fn plain_date_masks_agree_with_the_general_way() {
        let masks = [
            ("yyyy-mm-dd", true),
            ("dd/mm/yyyy", true),
            ("D/M/YY", true),
            ("yyyy-mm-dd hh:nn:ss", true),
            ("yyyymmddhhnnss", true),
            ("hh:mm", true),
            ("h:m:s", true),
            ("hh mm mm", true),
            ("m/d h-m", true),
            ("ss", true),
            ("mmm yyyy", false),
            ("yyy", false),
            ("yyyyy", false),
            ("ddddd", false),
            ("hh:nn AM/PM", false),
            (" yyyy", false),
            ("yyyy ", false),
            ("yyyy;mm", false),
            ("dd.mm.yyyy", false),
            ("ww", false),
            ("", false),
        ];
        let mut state = 0x9E37_79B9_7F4A_7C15u64;
        let edges = [
            0.0,
            -0.75,
            -1.25,
            0.999_999,
            1.0,
            60.5,
            2_958_465.999_999,
            -657_434.0,
            -657_434.999_99,
            45_000.999_994_3,
            45_000.5,
            -657_435.0,
            2_958_466.0,
            f64::NAN,
        ];
        for case in 0..20_000 {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            let serial = edges.get(case).copied().unwrap_or_else(|| {
                (state % 3_615_899) as f64 - 657_434.0 + (state >> 40) as f64 / 16_777_216.0
            });
            let value = Variant::from_date_f64(serial);
            for (mask, plain) in masks {
                let units: Vec<u16> = mask.encode_utf16().collect();
                let text = plain_date(&value, &units, Calendar::Gregorian);
                let in_range = serial > -657_435.0 && serial < 2_958_466.0;
                // The last second rounds up to the year 10000, which has a digit too many.
                if serial < 2_958_465.999_99 || !in_range {
                    assert_eq!(text.is_some(), plain && in_range, "{serial} {mask}");
                }
                if let Some(text) = text {
                    let text = String::from_utf16_lossy(&text);
                    assert_eq!(text, apply(&value, mask), "{serial} {mask}");
                }
            }
        }
    }

    #[test]
    fn numeric_mask_preserves_decimal96_digits() {
        // Excel's Format3.37 capture uses nonbreaking spaces for grouping.
        // Use the current format profile's separator to check the same digits.
        let value = Variant::from_decimal96(calcvba_runtime::Decimal96::from_parts(
            u32::MAX,
            u32::MAX,
            u32::MAX,
            0,
            false,
        ));
        let expected =
            "79\u{a0}228\u{a0}162\u{a0}514\u{a0}264\u{a0}337\u{a0}593\u{a0}543\u{a0}950\u{a0}335"
                .replace('\u{a0}', &regional::current().group_separator);
        assert_eq!(apply(&value, "#,##0"), expected);
    }

    #[test]
    fn named_formats() {
        regional::with_settings(regional::RegionalSettings::en_us(), || {
            assert_eq!(fmt(1234.5, "Currency"), "$1,234.50");
            assert_eq!(fmt(1234.5, "Standard"), "1,234.50");
            assert_eq!(fmt(0.5, "Percent"), "50.00%");
            assert_eq!(fmt(0.0, "Yes/No"), "No");
            assert_eq!(fmt(1.0, "True/False"), "True");
            assert_eq!(fmt(42.0, "General Number"), "42");
        });
    }

    /// Format of a NaN as a date (Excel VBA, vra1's conv-edges 2301-2749, South African
    /// settings): the date is 0000/01/01 and the time 58837:65522:65528, as the seconds
    /// -2147483648 split into 16-bit hour, minute and second fields would be; a two-digit field
    /// past 99 shows '0' + v / 10 and '0' + v % 10 (58837 is U+172B then '7').
    #[test]
    fn a_nan_formats_as_a_date_as_excel_vba() {
        let nan = Variant::from_f64(f64::NAN);
        regional::with_settings(regional::RegionalSettings::en_za(), || {
            for (mask, want) in [
                ("General Date", "0000/01/01 \u{172B}7:\u{19C8}2:\u{19C8}8"),
                ("Long Date", "1 January 0000"),
                ("Medium Date", "01-Jan-00"),
                ("Short Date", "0000/01/01"),
                ("Long Time", "\u{172B}7:\u{19C8}2:\u{19C8}8"),
                ("Medium Time", "\u{172A}5:\u{19C8}2 pm"),
                ("Short Time", "\u{172B}7:\u{19C8}2"),
                (" Fixed", " Fixe1"),
                ("Standard ", "\u{19C8}8ta\u{19C8}21ar1 "),
                ("c", "0000/01/01 \u{172B}7:\u{19C8}2:\u{19C8}8"),
                ("ttttt", "\u{172B}7:\u{19C8}2:\u{19C8}8"),
                ("ddddd", "0000/01/01"),
                ("dddddd", "1 January 0000"),
            ] {
                assert_eq!(apply(&nan, mask), want, "{mask}");
            }
        });
    }

    #[test]
    fn date_masks() {
        // Serial 0 = 1899-12-30 (the VBA Date epoch).
        assert_eq!(fmt_date(0.0, "yyyy-mm-dd"), "1899-12-30");
        // Half a day = noon.
        assert_eq!(fmt_date(0.5, "hh:nn:ss"), "12:00:00");
        assert_eq!(fmt_date(0.5, "h:nn AM/PM"), "12:00 PM");
        // `mm` after an hour token means minutes, across the `:` separator.
        assert_eq!(fmt_date(0.5, "hh:mm"), "12:00");
    }
}
