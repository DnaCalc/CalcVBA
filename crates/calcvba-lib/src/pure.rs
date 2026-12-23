//! Pure (host-free) base-library bodies: strings, math, date/time arithmetic,
//! conversion, random, financial, information, and a first-cut Collection.
//!
//! The `Format` engine lives in [`crate::format`]. Keyed `Collection` access is
//! implemented (see `calcvba-runtime`/`calcvba-eval` `collection`); the remaining
//! `FIDELITY:` marker is `StrConv`'s CJK/encoding modes.

use crate::math::ln;
use crate::{
    LibContext, LibError, LibResult, alloc_count, as_f64, as_i16, as_i32, as_i64, as_str, as_usize,
    need, opt, vbool, vf64, vi32, vstr, vunit,
};
use calcvba_runtime::ObjectRefExt;
use calcvba_runtime::calendar::{self, Calendar};
use calcvba_runtime::coerce::RadixTarget;
use calcvba_runtime::date_text::{self, DateTextError};
use calcvba_runtime::pow::pow;
use calcvba_runtime::regional::TwoLetters;
use calcvba_runtime::{
    Decimal96, Variant, default_error_message,
    safe_array::{SafeArray, VT_BSTR_VALUE, VT_UI1_VALUE, VT_VARIANT_VALUE},
    variant::VarType,
    variant_to_vba_string,
};
// The VBA serial ↔ civil calendar math is canonical in `calcvba_runtime::vba_date`; re-export it
// at `crate::pure::*` so this module's date functions (and `format.rs`) keep their call sites.
pub(crate) use calcvba_runtime::{serial_to_hms, serial_to_ymd, ymd_to_serial};

const VBA_DATE_MIN_SERIAL: f64 = -657_434.0; // 0100-01-01
const VBA_DATE_MAX_EXCLUSIVE_SERIAL: f64 = 2_958_466.0; // 10000-01-01

// ── Strings ──────────────────────────────────────────────────────────────────

pub fn len(args: &[Variant]) -> LibResult<Variant> {
    let value = need(args, 0)?;
    if let Some(len) = value.vba_record_len() {
        return Ok(integer_or_long(len));
    }
    if value.vtype() == VarType::Error {
        return Err(LibError::type_mismatch("Len of an error value"));
    }
    // Count UTF-16 CODE UNITS (VBA's string length): borrow directly off a String
    // Variant's BSTR so a lone/paired surrogate half counts as one unit each with zero
    // copies or allocations. Non-strings coerce.
    let units = match value.borrowed_string_units() {
        Some(units) => units.len(),
        None => as_str(value)?.encode_utf16().count(),
    };
    Ok(vi32(units as i32))
}

/// Optional trailing compare-mode argument: 0 = binary (default), 1 = text. The
/// front-end supplies that mode as a trailing argument here, resolved from the
/// source's `Option Compare` (the binder injects `1` for `Option Compare Text`
/// when the call omits an explicit compare).
fn text_compare(args: &[Variant], index: usize) -> LibResult<bool> {
    match arg_present(args, index) {
        Some(v) => Ok(as_i32(v)? == 1),
        None => Ok(false),
    }
}

/// The compare argument of `Replace` and `Split`, which take what `InStrRev` does, and `Filter`,
/// which takes what `InStr` does (P_CompareLcid.49 to .62, P_SearchLcid.56 to .66).
fn compare_matching(args: &[Variant], index: usize, rev: bool) -> LibResult<Matching> {
    match arg_present(args, index) {
        Some(v) => search_matching(as_i32(v)?, rev),
        None => Ok(Matching::Binary),
    }
}

/// True for the `Missing` optional-argument sentinel the VM passes for an omitted
/// optional (`CoreArg::Omitted` → vbError `DISP_E_PARAMNOTFOUND`).
fn missing_sentinel(v: &Variant) -> bool {
    const MISSING_ARG: i32 = 0x8002_0004u32 as i32;
    v.vtype() == VarType::Error && v.as_error_code() == Some(MISSING_ARG)
}

/// An optional argument that is actually present — not past the end, not `Empty`,
/// and not the `Missing` sentinel. This lets the binder pad an omitted
/// *intermediate* optional (so a synthesized trailing `compare` lands at the right
/// index) without the lib mistaking the pad for a real value: an omitted optional
/// in such a padded slot arrives as `Empty`/Missing and must read as absent.
fn arg_present(args: &[Variant], index: usize) -> Option<&Variant> {
    opt(args, index).filter(|v| !matches!(v.vtype(), VarType::Empty) && !missing_sentinel(v))
}

/// The operand's UTF-16 code units for comparison: a String reads its BSTR units VERBATIM
/// (lone surrogate halves preserved); a non-string coerces through its VBA string form
/// (which carries no surrogates). Mirrors the VM operator path (`arith::cmp_order`) so
/// `StrComp` distinguishes distinct lone surrogate halves instead of folding both to U+FFFD
/// via a lossy `as_str` round-trip — VBA strings are binary UTF-16 code-unit sequences.
fn compare_units(value: &Variant) -> LibResult<std::borrow::Cow<'_, [u16]>> {
    match value.borrowed_string_units() {
        Some(units) => Ok(std::borrow::Cow::Borrowed(units)),
        None => Ok(std::borrow::Cow::Owned(
            as_str(value)?.encode_utf16().collect(),
        )),
    }
}

fn borrowed_string_units(value: &Variant) -> LibResult<std::borrow::Cow<'_, [u16]>> {
    match value.borrowed_string_units() {
        Some(units) => Ok(std::borrow::Cow::Borrowed(units)),
        None => Ok(std::borrow::Cow::Owned(
            as_str(value)?.encode_utf16().collect(),
        )),
    }
}

fn string_units(value: &Variant) -> LibResult<Vec<u16>> {
    match value.borrowed_string_units() {
        Some(units) => Ok(units.to_vec()),
        None => Ok(as_str(value)?.encode_utf16().collect()),
    }
}

fn string_bytes(value: &Variant) -> LibResult<Vec<u8>> {
    // A Byte array reads as the String whose storage is those bytes, as its Let conversion does
    // (Excel 16.0.20625, ww33 win32.bas: `MidB(tz, 5, 64)` over `Dim tz(0 To 171) As Byte`).
    if let Some(text) = calcvba_runtime::coerce::byte_array_string(value) {
        return Ok(Variant::from_string(text?)
            .borrowed_string_bytes()
            .unwrap_or_default()
            .to_vec());
    }
    match value.borrowed_string_bytes() {
        Some(bytes) => Ok(bytes.to_vec()),
        None => Ok(as_str(value)?
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect()),
    }
}

fn string_slice_length(value: &Variant) -> LibResult<usize> {
    let n = as_i32(value)?;
    // VBA rejects the maximum Long length in Left and Right (P_Left.17 and P_Right.14).
    if n == i32::MAX {
        return Err(LibError::invalid_call(default_error_message(5)));
    }
    usize::try_from(n).map_err(|_| LibError::invalid_call("expected a non-negative count"))
}

pub fn left(args: &[Variant]) -> LibResult<Variant> {
    let units = borrowed_string_units(need(args, 0)?)?;
    let n = string_slice_length(need(args, 1)?)?;
    Ok(Variant::from_utf16_units(&units[..n.min(units.len())]))
}

/// A byte count declared I4 (Long) in VBE7's type library (LeftB and RightB `Length`): past the
/// Long range it overflows (6) as it is coerced; a negative count is an invalid call (5).
fn long_byte_count(value: &Variant) -> LibResult<usize> {
    usize::try_from(as_i32(value)?)
        .map_err(|_| LibError::invalid_call("expected a non-negative count"))
}

pub fn left_b(args: &[Variant]) -> LibResult<Variant> {
    let bytes = string_bytes(need(args, 0)?)?;
    let n = long_byte_count(need(args, 1)?)?;
    Ok(Variant::from_bstr_bytes(&bytes[..n.min(bytes.len())]))
}

/// `AscB(s)` — the first BYTE of the string's UTF-16LE storage, as a `Byte`.
pub fn asc_b(args: &[Variant]) -> LibResult<Variant> {
    let bytes = string_bytes(need(args, 0)?)?;
    let first = bytes
        .first()
        .copied()
        .ok_or_else(|| LibError::invalid_call("AscB of empty string"))?;
    Ok(Variant::from_u8(first))
}

/// `ChrB(code)` — a one-BYTE string (`LenB` 1, `Len` 0); `code` is `0..=255`.
pub fn chr_b(args: &[Variant]) -> LibResult<Variant> {
    let code = as_i32(need(args, 0)?)?;
    let byte = u8::try_from(code)
        .map_err(|_| LibError::overflow("character code does not fit in Byte"))?;
    Ok(Variant::from_bstr_bytes(&[byte]))
}

/// `MidB(s, start, [length])` — `start` and `length` count BYTES.
pub fn mid_b(args: &[Variant]) -> LibResult<Variant> {
    let bytes = string_bytes(need(args, 0)?)?;
    let start = mid_function_start(need(args, 1)?)?;
    let from = (start - 1).min(bytes.len());
    let take = match arg_present(args, 2) {
        Some(v) => as_usize(v)?,
        None => bytes.len() - from,
    };
    let to = from.saturating_add(take).min(bytes.len());
    Ok(Variant::from_bstr_bytes(&bytes[from..to]))
}

/// `InStrB([start], s1, s2, [compare])` — the 1-based BYTE position of `s2` in `s1`.
pub fn instr_b(args: &[Variant]) -> LibResult<Variant> {
    let has_start = args.len() >= 3;
    let base = usize::from(has_start);
    let start = if has_start {
        as_i32(need(args, 0)?)?
    } else {
        1
    };
    if start < 1 {
        return Err(LibError::invalid_call("InStrB start must be >= 1"));
    }
    // InStrB validates the Compare argument and searches the original bytes.
    let _ = arg_present(args, base + 2).map(as_i32).transpose()?;
    let hay = string_bytes(need(args, base)?)?;
    let needle = string_bytes(need(args, base + 1)?)?;
    let from = start as usize - 1;
    if from >= hay.len() || needle.len() > hay.len() - from {
        return Ok(vi32(0));
    }
    if needle.is_empty() {
        return Ok(vi32(start));
    }
    let found = hay[from..].windows(needle.len()).position(|w| w == needle);
    Ok(vi32(found.map_or(0, |at| (from + at + 1) as i32)))
}

pub fn right(args: &[Variant]) -> LibResult<Variant> {
    let units = borrowed_string_units(need(args, 0)?)?;
    let n = string_slice_length(need(args, 1)?)?.min(units.len());
    Ok(Variant::from_utf16_units(&units[units.len() - n..]))
}

pub fn right_b(args: &[Variant]) -> LibResult<Variant> {
    let bytes = string_bytes(need(args, 0)?)?;
    let n = long_byte_count(need(args, 1)?)?.min(bytes.len());
    Ok(Variant::from_bstr_bytes(&bytes[bytes.len() - n..]))
}

pub fn mid_units(units: &[u16], start: i32, take: Option<i32>) -> LibResult<Variant> {
    if start < 1 {
        return Err(LibError::invalid_call(
            "Mid start must be greater than or equal to 1",
        ));
    }
    // VBA rejects the maximum Long start before checking the string length (P_Mid.23).
    if start == i32::MAX {
        return Err(LibError::invalid_call(default_error_message(5)));
    }
    let from = ((start as usize) - 1).min(units.len());
    let len = match take {
        Some(n) if n < 0 => {
            return Err(LibError::invalid_call("expected a non-negative count"));
        }
        Some(n) => n as usize,
        None => units.len() - from,
    };
    let to = from.saturating_add(len).min(units.len());
    Ok(Variant::from_utf16_units(&units[from..to]))
}

pub fn mid(args: &[Variant]) -> LibResult<Variant> {
    let units = borrowed_string_units(need(args, 0)?)?;
    let start = mid_function_start(need(args, 1)?)?;
    // VBA rejects the maximum Long start before checking the string length (P_Mid.23).
    if start == i32::MAX as usize {
        return Err(LibError::invalid_call(default_error_message(5)));
    }
    let from = (start - 1).min(units.len());
    let take = match opt(args, 2) {
        Some(v) => as_usize(v)?,
        None => units.len() - from,
    };
    let to = from.saturating_add(take).min(units.len());
    Ok(Variant::from_utf16_units(&units[from..to]))
}

pub fn mid_stmt(args: &[Variant]) -> LibResult<Variant> {
    let mut units = string_units(need(args, 0)?)?;
    let start = one_based_mid_start(need(args, 1)?)? - 1;
    // A start past the end of the target string is an error, not a no-op.
    if start >= units.len() {
        return Err(LibError::invalid_call(
            "Mid start is past the end of the string",
        ));
    }
    // args = [target, start, value] or [target, start, count, value]
    let (count, value) = if args.len() >= 4 {
        (
            Some(as_usize(need(args, 2)?)?),
            string_units(need(args, 3)?)?,
        )
    } else {
        (None, string_units(need(args, 2)?)?)
    };
    let limit = count.unwrap_or(value.len()).min(value.len());
    for (i, unit) in value.into_iter().take(limit).enumerate() {
        if let Some(index) = start.checked_add(i)
            && index < units.len()
        {
            units[index] = unit;
        }
    }
    Ok(Variant::from_utf16_units(&units))
}

/// `MidB(s, start, [count]) = value` — as [`mid_stmt`], with `start` and `count` in bytes.
pub fn mid_b_stmt(args: &[Variant]) -> LibResult<Variant> {
    let mut bytes = string_bytes(need(args, 0)?)?;
    let start = one_based_mid_start(need(args, 1)?)? - 1;
    if start >= bytes.len() {
        return Err(LibError::invalid_call(
            "MidB start is past the end of the string",
        ));
    }
    let (count, value) = if args.len() >= 4 {
        (
            Some(as_usize(need(args, 2)?)?),
            string_bytes(need(args, 3)?)?,
        )
    } else {
        (None, string_bytes(need(args, 2)?)?)
    };
    let limit = count.unwrap_or(value.len()).min(value.len());
    for (i, byte) in value.into_iter().take(limit).enumerate() {
        if let Some(slot) = bytes.get_mut(start + i) {
            *slot = byte;
        }
    }
    Ok(Variant::from_bstr_bytes(&bytes))
}

pub fn lset_stmt(args: &[Variant]) -> LibResult<Variant> {
    align_stmt(args, false)
}

pub fn rset_stmt(args: &[Variant]) -> LibResult<Variant> {
    align_stmt(args, true)
}

/// `LSet s = value` / `RSet s = value` for string targets. The first argument is the
/// target's current value; its UTF-16 length is the alignment width for variable
/// strings, while fixed-length strings naturally carry their declared width.
fn align_stmt(args: &[Variant], right_align: bool) -> LibResult<Variant> {
    let width = string_units(need(args, 0)?)?.len();
    let mut value = string_units(need(args, 1)?)?;
    if value.len() > width {
        value.truncate(width);
    }
    let pad = width.saturating_sub(value.len());
    let mut out = Vec::with_capacity(width);
    if right_align {
        out.extend(std::iter::repeat_n(0x20, pad));
        out.extend(value);
    } else {
        out.extend(value);
        out.extend(std::iter::repeat_n(0x20, pad));
    }
    Ok(Variant::from_utf16_units(&out))
}

/// Start of the Mid and MidB functions, declared I4 (Long) in VBE7's type library: past the Long
/// range it overflows (6) as it is coerced.
fn mid_function_start(value: &Variant) -> LibResult<usize> {
    as_i32(value)?;
    one_based_mid_start(value)
}

fn one_based_mid_start(value: &Variant) -> LibResult<usize> {
    let start = as_i64(value)?;
    if start < 1 {
        return Err(LibError::invalid_call(
            "Mid start must be greater than or equal to 1",
        ));
    }
    usize::try_from(start).map_err(|_| LibError::overflow("Mid start overflow"))
}

pub fn instr_binary_units(start: i32, hay: &[u16], needle: &[u16]) -> LibResult<i32> {
    if hay.is_empty() {
        return Ok(0);
    }
    if needle.is_empty() {
        return Ok(start);
    }
    if !(1..=i32::MAX / 2 + 1).contains(&start) {
        return Err(LibError::invalid_call("invalid InStr start position"));
    }
    let from = start as usize - 1;
    Ok(find_units(hay, needle, from).map_or(0, |at| at as i32 + 1))
}

/// `InStr([start], string1, string2, [compare])` and
/// `InStrRev(string1, string2, [start], [compare])`.
pub fn instr(args: &[Variant], rev: bool) -> LibResult<Variant> {
    if rev {
        return instr_rev(args);
    }
    // `InStr([start], string1, string2, [compare])`. Per VBA `start` is detected by ARITY,
    // not by type: 2 args = `(string1, string2)`; 3–4 args = `(start, string1, string2,
    // [compare])` — `compare` is legal only when `start` is present. (The old code treated a
    // numeric first arg as `start`, mis-binding e.g. `InStr(numericVar, s)`.)
    let has_start = args.len() >= 3;
    let base = usize::from(has_start);
    let start = if has_start {
        as_i32(need(args, 0)?)?
    } else {
        1
    };
    let mode = instr_compare_mode(args, base + 2)?;
    let hay = units_arg(need(args, base)?)?;
    let needle = units_arg(need(args, base + 1)?)?;
    // Excel handles empty strings before validating the start and compare values.
    if hay.is_empty() {
        return Ok(vi32(0));
    }
    if needle.is_empty() {
        return Ok(vi32(start));
    }
    let matching = search_matching(mode, false)?;
    // A nonempty search uses a signed byte offset into the UTF-16 string.
    if !(1..=i32::MAX / 2 + 1).contains(&start) {
        return Err(LibError::invalid_call("invalid InStr start position"));
    }
    let from = start as usize - 1;
    if let Matching::Letters(letters) = matching {
        return Ok(vi32(
            find_units_letters(&hay, &needle, from, false, letters).map_or(0, |at| at as i32 + 1),
        ));
    }
    let hay = compare_fold_units(&hay, matching.text());
    let needle = compare_fold_units(&needle, matching.text());
    Ok(vi32(
        find_units(&hay, &needle, from).map_or(0, |at| at as i32 + 1),
    ))
}

/// How a search (`InStr`, `InStrRev`, `Replace`, `Split`, `Filter`) compares characters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Matching {
    Binary,
    /// Case-insensitive, character by character.
    Text,
    /// Case-insensitive, with the characters an LCID's search finds as two letters.
    Letters(TwoLetters),
}

impl Matching {
    /// The compare argument of a search: 0 is binary, an LCID may name two-letter characters,
    /// and every other value is text.
    fn of(mode: i32) -> Self {
        match mode {
            ..=0 => Self::Binary,
            1..=4 => Self::Text,
            lcid => match calcvba_runtime::regional::two_letter_characters(lcid as u32) {
                Some(letters) => Self::Letters(letters),
                None => Self::Text,
            },
        }
    }

    fn text(self) -> bool {
        self != Self::Binary
    }
}

/// The case-folded units of a search under an LCID, its two-letter characters as two, and for
/// each the index of its character. Capital sharp s stays itself (P_CompareLcid.28 to .30).
fn letter_units(units: &[u16], letters: TwoLetters) -> (Vec<u16>, Vec<usize>) {
    let folded = compare_fold_units(units, true);
    let mut out = Vec::with_capacity(folded.len());
    let mut origin = Vec::with_capacity(folded.len());
    for (i, &unit) in folded.iter().enumerate() {
        match letters.pair(unit) {
            Some(pair) => {
                out.extend(pair.encode_utf16());
                origin.extend([i, i]);
            }
            None => {
                out.push(unit);
                origin.push(i);
            }
        }
    }
    (out, origin)
}

/// A search under an LCID. A match may start or end inside a sharp s and is placed at the
/// haystack character it starts in: Excel 16.0.20625 (P_InStr57) finds `"as"` in
/// `"a" & ChrW(223)` at 1, `"sa"` in `ChrW(223) & "a"` at 1 and `"sss"` in two sharp s at 1.
/// The match starts at or after the haystack character `from`; `rev` takes the last match.
fn find_units_letters(
    hay: &[u16],
    needle: &[u16],
    from: usize,
    rev: bool,
    letters: TwoLetters,
) -> Option<usize> {
    let (hay, origin) = letter_units(hay, letters);
    let (needle, _) = letter_units(needle, letters);
    if needle.is_empty() || needle.len() > hay.len() {
        return None;
    }
    let found = |&i: &usize| origin[i] >= from && hay[i..i + needle.len()] == *needle;
    let mut starts = 0..=hay.len() - needle.len();
    let at = if rev {
        starts.rev().find(found)
    } else {
        starts.find(found)
    };
    at.map(|i| origin[i])
}

/// The first `limit` whole-character matches of `needle`, which is not empty, in `hay` from left
/// to right, each after the last: the parts `Replace` and `Split` cut out. Under an LCID a match
/// that would start or end inside a sharp s is none (P_CompareLcid.52 and .59), unlike `InStr`'s.
fn matches_of(
    hay: &[u16],
    needle: &[u16],
    matching: Matching,
    limit: usize,
) -> Vec<std::ops::Range<usize>> {
    let mut found = Vec::new();
    let Matching::Letters(letters) = matching else {
        let hay = compare_fold_units(hay, matching.text());
        let needle = compare_fold_units(needle, matching.text());
        let mut from = 0;
        while found.len() < limit
            && let Some(at) = find_units(&hay, &needle, from)
        {
            from = at + needle.len();
            found.push(at..from);
        }
        return found;
    };
    let length = hay.len();
    let (hay, origin) = letter_units(hay, letters);
    let (needle, _) = letter_units(needle, letters);
    let edge = |i: usize| i == 0 || i == hay.len() || origin[i] != origin[i - 1];
    let mut from = 0;
    while found.len() < limit
        && let Some(at) = find_units(&hay, &needle, from)
    {
        let end = at + needle.len();
        if edge(at) && edge(end) {
            found.push(origin[at]..origin.get(end).copied().unwrap_or(length));
            from = end;
        } else {
            from = at + 1;
        }
    }
    found
}

fn instr_compare_mode(args: &[Variant], index: usize) -> LibResult<i32> {
    Ok(arg_present(args, index)
        .map(as_i32)
        .transpose()?
        .unwrap_or_default())
}

/// The compare argument of a search; 2 (`vbDatabaseCompare`) is refused unless `rev`.
fn search_matching(mode: i32, rev: bool) -> LibResult<Matching> {
    match mode {
        2 if !rev => Err(LibError::invalid_call("invalid string search comparison")),
        0..=4 => Ok(Matching::of(mode)),
        locale if calcvba_runtime::regional::locale_id_supported(locale) => {
            Ok(Matching::of(locale))
        }
        _ => Err(LibError::invalid_call("invalid string search comparison")),
    }
}

/// `InStrRev(stringcheck, stringmatch, [start = -1], [compare])` — the position (1-based, from
/// the START of the string) of the LAST occurrence of `stringmatch` whose match lies at or
/// before `start`; `-1` searches from the end. NOTE the arg layout differs from `InStr`:
/// `start` is the 3rd arg and `compare` the 4th (the old code ignored `start` and misread
/// arg 2 as the compare mode).
fn instr_rev(args: &[Variant]) -> LibResult<Variant> {
    let mode = instr_compare_mode(args, 3)?;
    let matching = search_matching(mode, true)?;
    let hay_raw = units_arg(need(args, 0)?)?;
    let needle_raw = units_arg(need(args, 1)?)?;
    let hay = compare_fold_units(&hay_raw, matching.text());
    let needle = compare_fold_units(&needle_raw, matching.text());
    let start = match arg_present(args, 2) {
        Some(v) => as_i32(v)?,
        None => -1,
    };
    if start == 0 || start < -1 {
        return Err(LibError::invalid_call("InStrRev start must be -1 or >= 1"));
    }
    if start != -1 && start as usize > hay.len() {
        return Ok(vi32(0));
    }
    // Search the first `start` code units (the match must end at or before `start`).
    let region = if start == -1 {
        hay.len()
    } else {
        (start as usize).min(hay.len())
    };
    if needle.is_empty() {
        return Ok(vi32(region as i32));
    }
    if let Matching::Letters(letters) = matching {
        return Ok(vi32(
            find_units_letters(&hay_raw[..region], &needle_raw, 0, true, letters)
                .map_or(0, |at| at as i32 + 1),
        ));
    }
    if needle.len() > region {
        return Ok(vi32(0));
    }
    Ok(vi32(
        (0..=region - needle.len())
            .rev()
            .find(|&i| hay[i..i + needle.len()] == *needle)
            .map_or(0, |at| at as i32 + 1),
    ))
}

/// A string argument as its UTF-16 code units, unpaired surrogates included (VBA strings are
/// code-unit sequences; a Rust `String` would replace a lone surrogate with U+FFFD).
/// Borrows directly from a String Variant's BSTR with zero allocations.
fn units_arg(value: &Variant) -> LibResult<std::borrow::Cow<'_, [u16]>> {
    if value.vtype() == VarType::Null {
        return Err(LibError::invalid_use_of_null());
    }
    if let Some(units) = value.borrowed_string_units() {
        return Ok(std::borrow::Cow::Borrowed(units));
    }
    Ok(std::borrow::Cow::Owned(
        variant_to_vba_string(value)?.payload_units().to_vec(),
    ))
}

fn vunits(units: &[u16]) -> Variant {
    Variant::from_utf16_units(units)
}

/// Map each character's case on its own, keeping the string's length in code units as
/// VBA's `UCase`/`LCase` do (`ß` stays `ß`); an unpaired surrogate is kept as it is.
fn map_case_units(units: &[u16], map: impl Fn(char) -> char) -> Vec<u16> {
    case_units(units, |c| {
        let mapped = map(c);
        if mapped.len_utf16() == c.len_utf16() {
            mapped
        } else {
            c
        }
    })
}

/// The units a text comparison matches on: each code unit case-folded on its own, where its
/// lower case has it as upper case. Capital sharp s is not sharp s (P_CompareLcid.31), nor the
/// ohm sign omega (P_SearchLcid.43).
fn compare_fold_units(units: &[u16], text: bool) -> std::borrow::Cow<'_, [u16]> {
    if text {
        std::borrow::Cow::Owned(map_case_units(units, |c| {
            let lower = simple_case(c, c.to_lowercase());
            if c.is_ascii() || simple_case(lower, lower.to_uppercase()) == c {
                lower
            } else {
                c
            }
        }))
    } else {
        std::borrow::Cow::Borrowed(units)
    }
}

fn find_units(hay: &[u16], needle: &[u16], from: usize) -> Option<usize> {
    if needle.is_empty() || from > hay.len() || needle.len() > hay.len() - from {
        return None;
    }
    if needle.len() == 1 {
        let target = needle[0];
        return hay[from..]
            .iter()
            .position(|&u| u == target)
            .map(|p| from + p);
    }
    (from..=hay.len() - needle.len()).find(|&i| hay[i..i + needle.len()] == *needle)
}

pub fn lcase(args: &[Variant]) -> LibResult<Variant> {
    let units = units_arg(need(args, 0)?)?;
    if units.iter().all(|&u| u < 0x80) {
        if units.len() <= 64 {
            let mut buf = [0u16; 64];
            for (dst, &u) in buf.iter_mut().zip(units.iter()) {
                *dst = if (b'A' as u16..=b'Z' as u16).contains(&u) {
                    u + 32
                } else {
                    u
                };
            }
            return Ok(vunits(&buf[..units.len()]));
        }
        let mapped: Vec<u16> = units
            .iter()
            .map(|&u| {
                if (b'A' as u16..=b'Z' as u16).contains(&u) {
                    u + 32
                } else {
                    u
                }
            })
            .collect();
        return Ok(vunits(&mapped));
    }
    Ok(vunits(&map_case_units(&units, lower_char)))
}

/// A character's lower case in LCase and StrConv. Excel preserves capital sharp s and the ohm
/// sign (P_LCase.9/.12).
fn lower_char(c: char) -> char {
    match c {
        '\u{1e9e}' | '\u{2126}' => c,
        _ => simple_case(c, c.to_lowercase()),
    }
}

/// A character's upper case in UCase and StrConv. Excel preserves dotless i, Greek final sigma
/// (P_UCase.10/.12) and long s (ww33 env2).
fn upper_char(c: char) -> char {
    match c {
        '\u{0131}' | '\u{03c2}' | '\u{017f}' => c,
        _ => simple_case(c, c.to_uppercase()),
    }
}

pub fn ucase_units(units: &[u16]) -> Variant {
    if units.iter().all(|&u| u < 0x80) {
        if units.len() <= 64 {
            let mut buf = [0u16; 64];
            for (dst, &u) in buf.iter_mut().zip(units.iter()) {
                *dst = if (b'a' as u16..=b'z' as u16).contains(&u) {
                    u - 32
                } else {
                    u
                };
            }
            return vunits(&buf[..units.len()]);
        }
        let mapped: Vec<u16> = units
            .iter()
            .map(|&u| {
                if (b'a' as u16..=b'z' as u16).contains(&u) {
                    u - 32
                } else {
                    u
                }
            })
            .collect();
        return vunits(&mapped);
    }
    vunits(&map_case_units(units, upper_char))
}

pub fn ucase(args: &[Variant]) -> LibResult<Variant> {
    let units = units_arg(need(args, 0)?)?;
    Ok(ucase_units(&units))
}

pub fn split(args: &[Variant]) -> LibResult<Variant> {
    let s = units_arg(need(args, 0)?)?;
    let delim = match opt(args, 1) {
        Some(v) => units_arg(v)?,
        None => std::borrow::Cow::Borrowed(&[u16::from(b' ')][..]),
    };
    let limit = match arg_present(args, 2) {
        Some(v) => as_i32(v)?,
        None => -1,
    };
    if limit < -1 {
        return Err(LibError::invalid_call("Split limit must be -1 or greater"));
    }
    let matching = compare_matching(args, 3, true)?;
    let parts: Vec<Variant> = if s.is_empty() || limit == 0 {
        // An empty string, or a zero limit, gives an empty (`LBound 0, UBound -1`) array.
        Vec::new()
    } else if delim.is_empty() {
        // An empty delimiter never splits — the whole string is the single element.
        vec![vunits(&s)]
    } else {
        split_with_limit(&s, &delim, limit, matching)
    };
    string_array(parts)
}

/// A `String()` array (the element type `Split` and `Filter` return, not `Variant()`).
fn string_array(parts: Vec<Variant>) -> LibResult<Variant> {
    SafeArray::from_typed_variants(VT_BSTR_VALUE, parts)
        .map(Variant::from_safearray)
        .map_err(LibError::type_mismatch)
}

/// Split `s` on `delim` into at most `limit` parts (negative = unlimited). Substrings are taken
/// from the original code units.
fn split_with_limit(s: &[u16], delim: &[u16], limit: i32, matching: Matching) -> Vec<Variant> {
    // The last part holds the whole remainder.
    let cuts = usize::try_from(limit).map_or(usize::MAX, |limit| limit.saturating_sub(1));
    let mut parts: Vec<Variant> = Vec::new();
    let mut cursor = 0usize;
    for delimiter in matches_of(s, delim, matching, cuts) {
        parts.push(vunits(&s[cursor..delimiter.start]));
        cursor = delimiter.end;
    }
    parts.push(vunits(&s[cursor..]));
    parts
}

/// `Filter(source, match, [include=True], [compare=binary])` — the subset of a
/// string array whose elements contain (or, when `include` is False, omit) the
/// `match` substring, returned as a fresh 0-based array.
pub fn filter(args: &[Variant]) -> LibResult<Variant> {
    let source = need(args, 0)?;
    if !matches!(
        source.array_element_vartype(),
        Some(VT_BSTR_VALUE | VT_VARIANT_VALUE)
    ) {
        return Err(LibError::type_mismatch(
            "Filter expects a String or Variant array",
        ));
    }
    let needle = string_units(need(args, 1)?)?;
    let include = match opt(args, 2).filter(|v| !missing_sentinel(v)) {
        Some(v) => as_f64(&cbool(std::slice::from_ref(v))?)? != 0.0,
        None => true,
    };
    let matching = compare_matching(args, 3, false)?;
    let Some(array) = source.as_safearray() else {
        return Ok(Variant::unallocated_array(VT_BSTR_VALUE));
    };
    if array.dimensions() != 1 {
        return Err(LibError::type_mismatch(
            "Filter expects a one-dimensional array",
        ));
    }
    let elements = array.variant_elements().unwrap_or_default();
    if elements.is_empty() {
        return Ok(Variant::unallocated_array(VT_BSTR_VALUE));
    }
    let needle_cmp = compare_fold_units(&needle, matching.text());
    let mut out: Vec<Variant> = Vec::new();
    for element in elements {
        if element.vtype() == VarType::Error {
            return Err(LibError::type_mismatch(
                "Filter cannot convert an Error element to String",
            ));
        }
        let units = string_units(&element)?;
        let contains = needle.is_empty()
            || match matching {
                Matching::Letters(letters) => {
                    find_units_letters(&units, &needle, 0, false, letters).is_some()
                }
                _ => find_units(&compare_fold_units(&units, matching.text()), &needle_cmp, 0)
                    .is_some(),
            };
        if contains == include {
            out.push(Variant::from_utf16_units(&units));
        }
    }
    string_array(out)
}

pub fn join(args: &[Variant]) -> LibResult<Variant> {
    let source = need(args, 0)?;
    let element_type = source
        .array_element_vartype()
        .ok_or_else(|| LibError::type_mismatch("Join expects an array"))?;
    if !matches!(element_type, VT_BSTR_VALUE | VT_VARIANT_VALUE) {
        return Err(LibError::invalid_call(
            "Join requires a String or Variant array",
        ));
    }
    let delimiter = match opt(args, 1).filter(|value| !missing_sentinel(value)) {
        Some(value) => string_units(value)?,
        None => vec![u16::from(b' ')],
    };
    let Some(array) = source.borrow_array() else {
        return Ok(vstr(""));
    };
    if array.dimensions() != 1 {
        return Err(LibError::invalid_call(
            "Join requires a one-dimensional array",
        ));
    }
    let mut result = Vec::new();
    for index in 0..array.len() {
        if index != 0 {
            result.extend_from_slice(&delimiter);
        }
        if let Some(text) = array.element_text(index) {
            result.extend_from_slice(text);
            continue;
        }
        let element = array
            .variant_element(index)
            .map_err(LibError::type_mismatch)?;
        if element.vtype() == VarType::Error {
            return Err(LibError::type_mismatch(
                "Join cannot convert an Error element to String",
            ));
        }
        result.extend(string_units(&element)?);
    }
    Ok(Variant::from_utf16_units(&result))
}

/// `Replace(expr, find, replace, [start], [count], [compare])`. Per VBA the
/// result is the substring of `expr` FROM `start` (1-based; the prefix before
/// `start` is dropped), with up to `count` replacements (default -1 = all) of
/// `find` by `replace`, matched binary or text per `compare` (default binary).
pub fn replace(args: &[Variant]) -> LibResult<Variant> {
    let s = units_arg(need(args, 0)?)?;
    let find = units_arg(need(args, 1)?)?;
    let with = units_arg(need(args, 2)?)?;
    let start = match numeric_arg(args, 3) {
        Some(v) => as_i32(v)?,
        None => 1,
    };
    let count = match numeric_arg(args, 4) {
        Some(v) => as_i32(v)?,
        None => -1,
    };
    let matching = compare_matching(args, 5, true)?;
    if matching == Matching::Binary {
        return replace_binary_units(&s, &find, &with, start, count);
    }
    if start < 1 || count < -1 {
        // VBA "Invalid procedure call or argument" (error 5).
        return Err(LibError::invalid_call("Replace start/count out of range"));
    }

    // The result begins at `start` (1-based, in code units); a start past the end yields "".
    let from = (start - 1) as usize;
    if from >= s.len() {
        return Ok(vstr(String::new()));
    }
    let hay = &s[from..];
    if find.is_empty() || count == 0 {
        return Ok(vunits(hay));
    }
    let limit = usize::try_from(count).unwrap_or(usize::MAX);
    let mut out = Vec::with_capacity(hay.len());
    let mut cursor = 0;
    for part in matches_of(hay, &find, matching, limit) {
        out.extend_from_slice(&hay[cursor..part.start]);
        out.extend_from_slice(&with);
        cursor = part.end;
    }
    out.extend_from_slice(&hay[cursor..]);
    Ok(vunits(&out))
}

pub fn replace_binary_units(
    s: &[u16],
    find: &[u16],
    with: &[u16],
    start: i32,
    count: i32,
) -> LibResult<Variant> {
    if start < 1 || count < -1 {
        return Err(LibError::invalid_call("Replace start/count out of range"));
    }
    let from = (start - 1) as usize;
    if from >= s.len() {
        return Ok(vunits(&[]));
    }
    let hay = &s[from..];
    if find.is_empty() || count == 0 {
        return Ok(vunits(hay));
    }
    let limit = if count < 0 {
        usize::MAX
    } else {
        count as usize
    };
    if find.len() == 1 {
        let target = find[0];
        if !hay.contains(&target) {
            return Ok(vunits(hay));
        }
        let max_len = hay.len().saturating_mul(with.len().max(1));
        if max_len <= 64 {
            let mut buf = [0u16; 64];
            let mut out_len = 0usize;
            let mut done = 0usize;
            for &unit in hay {
                if done < limit && unit == target {
                    buf[out_len..out_len + with.len()].copy_from_slice(with);
                    out_len += with.len();
                    done += 1;
                } else {
                    buf[out_len] = unit;
                    out_len += 1;
                }
            }
            return Ok(vunits(&buf[..out_len]));
        }
    }
    let mut out = Vec::with_capacity(hay.len());
    let mut i = 0usize;
    let mut done = 0usize;
    while i < hay.len() {
        if done < limit && hay[i..].starts_with(find) {
            out.extend_from_slice(with);
            i += find.len();
            done += 1;
        } else {
            out.push(hay[i]);
            i += 1;
        }
    }
    Ok(vunits(&out))
}

pub fn trim_units(s: &[u16], left: bool, right: bool) -> Variant {
    // Excel trims ASCII and ideographic spaces (P_Trim.10–.13).
    let is_space = |unit| matches!(unit, 0x0020 | 0x3000);
    let mut from = 0;
    let mut to = s.len();
    if left {
        while from < to && is_space(s[from]) {
            from += 1;
        }
    }
    if right {
        while to > from && is_space(s[to - 1]) {
            to -= 1;
        }
    }
    vunits(&s[from..to])
}

pub fn trim(args: &[Variant], left: bool, right: bool) -> LibResult<Variant> {
    let s = units_arg(need(args, 0)?)?;
    Ok(trim_units(&s, left, right))
}

/// `StrComp(s1, s2, [compare])` — optional trailing compare mode (0=binary, 1=text).
///
/// Excel's `StrComp` returns an Integer. The mode is not a plain 0/1 switch: -1 and 2
/// (`vbDatabaseCompare`) are error 5, 0 is binary and any other value compares as text
/// (probe P_StrComp.6-.8: mode 3 compares "a" and "A" equal).
pub fn str_comp(args: &[Variant]) -> LibResult<Variant> {
    let text = match arg_present(args, 2) {
        Some(v) => match as_i32(v)? {
            -1 | 2 => return Err(LibError::invalid_call("StrComp compare mode")),
            0 => false,
            _ => true,
        },
        None => false,
    };
    let a = compare_units(need(args, 0)?)?;
    let b = compare_units(need(args, 1)?)?;
    Ok(Variant::from_i16(
        match calcvba_runtime::string_compare::compare_utf16(&a, &b, text) {
            std::cmp::Ordering::Less => -1,
            std::cmp::Ordering::Equal => 0,
            std::cmp::Ordering::Greater => 1,
        },
    ))
}

/// `Like` — supports `?`, `*`, `#`, `[charlist]` (with `!` negation and `a-z`
/// ranges), and an optional trailing compare mode (0=binary, 1=text).
pub fn like(args: &[Variant]) -> LibResult<Variant> {
    let text = text_compare(args, 2)?;
    if let (Some(subject), Some(pattern)) = (
        need(args, 0)?.borrowed_string_units(),
        need(args, 1)?.borrowed_string_units(),
    ) && !pattern.contains(&u16::from(b'['))
    {
        return Ok(vbool(if text {
            matches_wildcards(subject, pattern, fold_unit)
        } else {
            matches_wildcards(subject, pattern, |unit| unit)
        }));
    }
    let subject = string_units(need(args, 0)?)?;
    let pattern = string_units(need(args, 1)?)?;
    let tokens = like_tokens(&pattern, text)?;
    let subject: Vec<u16> = if text {
        subject.into_iter().map(fold_unit).collect()
    } else {
        subject
    };
    Ok(vbool(like_match(&subject, &tokens)))
}

/// `Like` for a pattern without a list of characters. Only the last `*` met can still grow: a
/// shorter match for an earlier one leaves at least as much text for the rest.
fn matches_wildcards(subject: &[u16], pattern: &[u16], fold: impl Fn(u16) -> u16) -> bool {
    const ANY: u16 = b'*' as u16;
    const ONE: u16 = b'?' as u16;
    const DIGIT: u16 = b'#' as u16;
    let (mut s, mut p) = (0, 0);
    // After the last `*`: where the pattern goes on, and what it was tried on.
    let mut star = None;
    while let Some(&unit) = subject.get(s) {
        let matches = match pattern.get(p) {
            Some(&ANY) => {
                p += 1;
                star = Some((p, s));
                continue;
            }
            Some(&ONE) => true,
            Some(&DIGIT) => (0x30..=0x39).contains(&unit),
            Some(&wanted) => wanted == unit || fold(wanted) == fold(unit),
            None => false,
        };
        if matches {
            s += 1;
            p += 1;
        } else if let Some((after, from)) = star {
            star = Some((after, from + 1));
            (s, p) = (from + 1, after);
        } else {
            return false;
        }
    }
    pattern[p..].iter().all(|unit| *unit == ANY)
}

/// One element of a compiled `Like` pattern. A `Like` runs over UTF-16 code units, so `?` is one
/// unit and a surrogate pair is two.
enum LikeToken {
    Any,
    One,
    Digit,
    Unit(u16),
    Set {
        negate: bool,
        ranges: Vec<(u16, u16)>,
    },
}

/// Case fold of one code unit for text comparison (Unicode lower case when it stays one unit).
fn fold_unit(unit: u16) -> u16 {
    let Some(c) = char::from_u32(u32::from(unit)) else {
        return unit;
    };
    let mut lower = c.to_lowercase();
    match (lower.next(), lower.next()) {
        (Some(l), None) if (l as u32) <= 0xFFFF => l as u32 as u16,
        _ => unit,
    }
}

fn invalid_pattern() -> LibError {
    LibError::new(93, "Invalid pattern string")
}

/// Compile a pattern (folded when `text`). An unclosed `[` or a reversed range is
/// "Invalid pattern string" (93); an empty `[]` matches the empty string.
fn like_tokens(pattern: &[u16], text: bool) -> LibResult<Vec<LikeToken>> {
    let fold = |u: u16| if text { fold_unit(u) } else { u };
    let mut tokens = Vec::new();
    let mut i = 0;
    while i < pattern.len() {
        let unit = pattern[i];
        i += 1;
        match unit {
            0x2A => tokens.push(LikeToken::Any),
            0x3F => tokens.push(LikeToken::One),
            0x23 => tokens.push(LikeToken::Digit),
            0x5B => {
                let close = pattern[i..]
                    .iter()
                    .position(|u| *u == 0x5D)
                    .map(|p| p + i)
                    .ok_or_else(invalid_pattern)?;
                let mut body = &pattern[i..close];
                i = close + 1;
                let negate = body.first() == Some(&0x21) && body.len() > 1;
                if negate {
                    body = &body[1..];
                }
                if body.is_empty() {
                    continue;
                }
                let mut ranges = Vec::new();
                let mut k = 0;
                while k < body.len() {
                    if k + 2 < body.len() && body[k + 1] == 0x2D {
                        let (lo, hi) = (fold(body[k]), fold(body[k + 2]));
                        if lo > hi {
                            return Err(invalid_pattern());
                        }
                        ranges.push((lo, hi));
                        k += 3;
                    } else {
                        ranges.push((fold(body[k]), fold(body[k])));
                        k += 1;
                    }
                }
                tokens.push(LikeToken::Set { negate, ranges });
            }
            other => tokens.push(LikeToken::Unit(fold(other))),
        }
    }
    Ok(tokens)
}

/// Matches `s` against the pattern by simulating every pattern position at once, so
/// repeated `*` cost O(len(s) * len(p)) rather than backtracking exponentially.
fn like_match(s: &[u16], p: &[LikeToken]) -> bool {
    fn close(states: &mut [bool], p: &[LikeToken]) {
        for i in 0..p.len() {
            if states[i] && matches!(p[i], LikeToken::Any) {
                states[i + 1] = true;
            }
        }
    }
    let mut current = vec![false; p.len() + 1];
    current[0] = true;
    close(&mut current, p);
    for &unit in s {
        let mut next = vec![false; p.len() + 1];
        for (i, token) in p.iter().enumerate() {
            if !current[i] {
                continue;
            }
            match token {
                LikeToken::Any => next[i] = true,
                LikeToken::One => next[i + 1] = true,
                LikeToken::Digit => next[i + 1] |= (0x30..=0x39).contains(&unit),
                LikeToken::Unit(u) => next[i + 1] |= unit == *u,
                LikeToken::Set { negate, ranges } => {
                    next[i + 1] |=
                        ranges.iter().any(|(lo, hi)| (*lo..=*hi).contains(&unit)) != *negate
                }
            }
        }
        close(&mut next, p);
        current = next;
        if !current.iter().any(|state| *state) {
            return false;
        }
    }
    current[p.len()]
}

/// `ChrW(code)` — genuine WIDE: the single UTF-16 CODE UNIT whose value is the
/// argument's low 16 bits (negatives wrap). Any `0..=65535` is valid — INCLUDING a
/// lone surrogate half `0xD800..=0xDFFF` — because a VBA string is a UTF-16 code-unit
/// sequence, not Unicode scalar values. Building the string directly from the unit
/// (not via `char`) is what lets `ChrW(&HD83D) & ChrW(&HDE00)` form a real astral pair.
pub fn chr_w(args: &[Variant]) -> LibResult<Variant> {
    let code = as_i32(need(args, 0)?)?;
    if !(-32768..=65535).contains(&code) {
        return Err(LibError::invalid_call("invalid character code"));
    }
    Ok(Variant::from_utf16_units(&[code as u16]))
}

/// `Chr(code)` decodes an ANSI character code in the active code page.
pub fn chr(args: &[Variant]) -> LibResult<Variant> {
    let code = as_i32(need(args, 0)?)?;
    let unit = calcvba_runtime::ansi::ansi_decode_character(code)
        .ok_or_else(|| LibError::invalid_call("invalid character code"))?;
    Ok(Variant::from_utf16_units(&[unit]))
}

/// `AscW(s)` — genuine WIDE: the first char's Unicode code point, returned as a VBA
/// `Integer` (i16) so code points > 32767 come back negative (matching VBA AscW).
pub fn asc_w(args: &[Variant]) -> LibResult<Variant> {
    let value = need(args, 0)?;
    // Read the first UTF-16 CODE UNIT directly (so `AscW(ChrW(n))` round-trips ANY
    // 0..=65535, including a lone surrogate half a `char`-based read could not carry).
    // The i16 wrap matches VBA: code points > 32767 come back negative.
    let unit = match value.borrowed_string_units() {
        Some(units) => units.first().copied(),
        None => as_str(value)?.encode_utf16().next(),
    }
    .ok_or_else(|| LibError::invalid_call("AscW of empty string"))?;
    Ok(Variant::from_i16(unit as i16))
}

/// `Asc(s)` — genuine ANSI: the first char's byte in the live system ANSI code page
/// (`CP_ACP` on Windows, the CP-1252 fallback off-Windows). For the common
/// Western/CP-1252 SBCS case this is the 0..=255 ANSI code; a char the host ACP
/// cannot represent yields 63 (`"?"`, VBA's unmappable best-fit). (DBCS lead-byte /
/// 2-byte `Asc` on a multibyte ACP is an accepted documented edge: we return the
/// first byte only.)
pub fn asc(args: &[Variant]) -> LibResult<Variant> {
    let arg = need(args, 0)?;
    if let Some(units) = arg.borrowed_string_units() {
        let Some(&first) = units.first() else {
            return Err(LibError::invalid_call("Asc of empty string"));
        };
        if first < 0x80 {
            return Ok(Variant::from_i16(first as i16));
        }
    }
    let s = as_str(arg)?;
    let ch = s
        .chars()
        .next()
        .ok_or_else(|| LibError::invalid_call("Asc of empty string"))?;
    let encoded = calcvba_runtime::ansi::ansi_encode(&ch.to_string());
    let code = match encoded.as_slice() {
        [hi, lo, ..] if calcvba_runtime::ansi::is_dbcs_lead_byte(*hi) => {
            u16::from_be_bytes([*hi, *lo]) as i16
        }
        [byte, ..] => i16::from(*byte),
        [] => i16::from(b'?'),
    };
    Ok(Variant::from_i16(code))
}

pub fn space(args: &[Variant]) -> LibResult<Variant> {
    Ok(vstr(" ".repeat(alloc_count(need(args, 0)?)?)))
}

pub fn string_repeat(args: &[Variant]) -> LibResult<Variant> {
    let arg = need(args, 1)?;
    if arg.vtype() == VarType::Null {
        return Ok(Variant::null());
    }
    let count = alloc_count(need(args, 0)?)?;
    let ch = if arg.vtype() == VarType::String {
        // A string supplies its own first character.
        let units = string_units(arg)?;
        *units
            .first()
            .ok_or_else(|| LibError::invalid_call("String character is empty"))?
    } else {
        // VBA coerces the character code to Integer before taking its low byte.
        let byte = as_i16(arg)? as u8;
        calcvba_runtime::ansi::ansi_decode(&[byte])
            .encode_utf16()
            .next()
            .unwrap_or(u16::from(byte))
    };
    Ok(Variant::from_utf16_units(&vec![ch; count]))
}

pub fn str_reverse(args: &[Variant]) -> LibResult<Variant> {
    // VBA reverses UTF-16 code units, including the two halves of a surrogate pair.
    let mut units = units_arg(need(args, 0)?)?.into_owned();
    units.reverse();
    Ok(vunits(&units))
}

/// FIDELITY: handles case modes, deterministic ANSI byte conversions, and East Asian
/// width/kana modes when an East Asian locale is active or supplied via `LocaleID`.
pub fn str_conv(args: &[Variant]) -> LibResult<Variant> {
    let mode = as_i32(need(args, 1)?)?;
    let input = need(args, 0)?;
    if input.vtype() == VarType::Null {
        return Ok(Variant::null());
    }
    const VB_UPPER_CASE: i32 = 1;
    const VB_LOWER_CASE: i32 = 2;
    const VB_PROPER_CASE: i32 = 3;
    const VB_WIDE: i32 = 4;
    const VB_NARROW: i32 = 8;
    const VB_KATAKANA: i32 = 16;
    const VB_HIRAGANA: i32 = 32;
    const VB_UNICODE: i32 = 64;
    const VB_FROM_UNICODE: i32 = 128;
    const VB_EAST_ASIAN: i32 = VB_WIDE | VB_NARROW | VB_KATAKANA | VB_HIRAGANA;

    // Internal mode of the binder's `Byte() = String` store: the UTF-16LE bytes of the text.
    if mode == calcvba_bundle::STRCONV_UTF16_BYTES
        && args.len() < calcvba_bundle::native::STRCONV_LIBRARY_ARGUMENTS
    {
        // A Byte() Variant passes through to the typed store.
        if input.vtype() != VarType::String {
            return Ok(input.clone());
        }
        let bytes = string_bytes(input)?
            .into_iter()
            .map(Variant::from_u8)
            .collect();
        let array =
            SafeArray::from_typed_variants(VT_UI1_VALUE, bytes).map_err(LibError::type_mismatch)?;
        return Ok(Variant::from_safearray(array));
    }

    if !(0..=255).contains(&mode)
        || (mode & (VB_UNICODE | VB_FROM_UNICODE) != 0
            && !matches!(mode, VB_UNICODE | VB_FROM_UNICODE))
        || (mode & VB_WIDE != 0 && mode & VB_NARROW != 0)
        || (mode & VB_KATAKANA != 0 && mode & VB_HIRAGANA != 0)
    {
        return Err(LibError::invalid_call("invalid StrConv conversion flags"));
    }

    let raw_lcid = match opt(args, 2) {
        Some(locale) => as_i32(locale)?,
        None => 0,
    };
    let Some(effective_lcid) = calcvba_runtime::regional::effective_lcid(raw_lcid) else {
        return Err(LibError::invalid_call("invalid StrConv locale ID"));
    };

    if mode & (VB_WIDE | VB_NARROW) != 0
        && !calcvba_runtime::regional::is_east_asian_lcid(effective_lcid)
    {
        return Err(LibError::invalid_call(
            "StrConv wide/narrow modes need an East Asian locale",
        ));
    }
    if mode & (VB_KATAKANA | VB_HIRAGANA) != 0
        && !calcvba_runtime::regional::is_japanese_lcid(effective_lcid)
    {
        return Err(LibError::invalid_call(
            "StrConv kana modes need a Japanese locale",
        ));
    }

    // A LocaleID "different than the system LocaleID" converts with that locale's ANSI code
    // page; a locale without one, like no LocaleID, uses the active page. A language without a
    // country has its language's page (Excel: 25, Russian alone, gives 1251's bytes and 17,
    // Japanese alone, 932's), except 1, Arabic alone, with which Excel changes case through
    // 1252 (text-edges.2121-2126).
    let _locale_page = (!matches!(raw_lcid, 0 | 1 | 0x0400 | 0x0800))
        .then(|| calcvba_runtime::regional::ansi_codepage_for_lcid(effective_lcid))
        .flatten()
        .filter(|&page| calcvba_runtime::ansi::is_supported_codepage(page))
        .map(|page| calcvba_runtime::ansi::enter_codepage(Some(page)));

    let units = if mode & VB_UNICODE != 0 {
        // The string's own bytes are read as ANSI text, one wide character per byte.
        if let Some(array) = input.as_safearray() {
            calcvba_runtime::ansi::ansi_decode_units(&array_bytes(&array)?)
        } else {
            calcvba_runtime::ansi::ansi_decode_units(&string_bytes(input)?)
        }
    } else if let Some(array) = input.as_safearray() {
        // A Byte() used as a String supplies UTF16LE bytes. vbUnicode above
        // instead decodes each source byte using the ANSI code page.
        units_arg(&Variant::from_bstr_bytes(&array_bytes(&array)?))?.into_owned()
    } else {
        units_arg(input)?.into_owned()
    };

    let casing = mode & VB_PROPER_CASE;
    // In Excel, best-fit conversion through the code page precedes casing and word breaks.
    let units = if casing == 0 || mode & VB_EAST_ASIAN != 0 {
        units
    } else {
        use calcvba_runtime::ansi::{ansi_decode_units, ansi_encode_units};
        ansi_decode_units(&ansi_encode_units(&units))
    };
    let units = match casing {
        VB_UPPER_CASE => case_units(&units, upper_char),
        VB_LOWER_CASE => case_units(&units, lower_char),
        VB_PROPER_CASE => proper_case_units(&units),
        _ => units,
    };
    let units = if mode & VB_EAST_ASIAN != 0 {
        calcvba_runtime::regional::map_east_asian_units(
            &units,
            effective_lcid,
            mode & VB_WIDE != 0,
            mode & VB_NARROW != 0,
            mode & VB_KATAKANA != 0,
            mode & VB_HIRAGANA != 0,
        )
    } else {
        units
    };

    if mode & VB_FROM_UNICODE != 0 {
        // The ANSI bytes, packed into a String (so `LenB` counts bytes). Storing it in a
        // `Byte()` copies those bytes.
        return Ok(Variant::from_bstr_bytes(
            &calcvba_runtime::ansi::ansi_encode_units(&units),
        ));
    }

    Ok(vunits(&units))
}

/// Maps each character of `units` with `map`, keeping unpaired surrogates as they are.
fn case_units(units: &[u16], mut map: impl FnMut(char) -> char) -> Vec<u16> {
    let mut out = Vec::with_capacity(units.len());
    for item in char::decode_utf16(units.iter().copied()) {
        match item {
            Ok(c) => {
                let mut buf = [0u16; 2];
                out.extend_from_slice(map(c).encode_utf16(&mut buf));
            }
            Err(unpaired) => out.push(unpaired.unpaired_surrogate()),
        }
    }
    out
}

/// `vbProperCase`: the first character of each word upper case, the rest lower case; words
/// are separated by NUL, tab, line feed, vertical tab, form feed, carriage return or space.
fn proper_case_units(units: &[u16]) -> Vec<u16> {
    let mut word_start = true;
    case_units(units, |c| {
        if matches!(c, '\0' | '\t' | '\n' | '\x0b' | '\x0c' | '\r' | ' ') {
            word_start = true;
            c
        } else if word_start {
            word_start = false;
            upper_char(c)
        } else {
            lower_char(c)
        }
    })
}

// StrConv case mapping preserves a character rather than expanding it (captured sharp-s).
fn simple_case(original: char, mut mapped: impl Iterator<Item = char>) -> char {
    let first = mapped.next().unwrap_or(original);
    if mapped.next().is_some() {
        original
    } else {
        first
    }
}

fn array_bytes(array: &SafeArray) -> LibResult<Vec<u8>> {
    array
        .variant_elements()
        .ok_or_else(|| LibError::type_mismatch("expected Byte array"))?
        .into_iter()
        .map(|value| {
            value
                .as_u8()
                .ok_or_else(|| LibError::type_mismatch("expected Byte array"))
        })
        .collect()
}

/// `Format(expr, [mask])` — delegates to the [`crate::format`] engine (named
/// formats, custom numeric masks, custom date/time masks). With no mask, use
/// general text; Null and Empty format as empty text.
pub fn format(args: &[Variant], calendar: Calendar) -> LibResult<Variant> {
    let value = need(args, 0)?;
    if let [_, mask] = args
        && let Some(units) = mask.borrowed_string_units()
        && let Some(text) = crate::format::plain_number(value, units)
    {
        return Ok(vunits(&text));
    }
    // An unpaired surrogate in the mask is literal text: it goes through as a stand-in and
    // comes back as itself.
    let mask = match opt(args, 1) {
        Some(v) if !matches!(v.vtype(), VarType::Empty) && !missing_sentinel(v) => {
            crate::format::with_stand_ins(&units_arg(v)?)
        }
        _ => String::new(),
    };
    let first_day = first_day_of_week(args, 2)?;
    let first_week = first_week_of_year(args, 3)?;
    if matches!(value.vtype(), VarType::ArrayVariant | VarType::Error) {
        return Err(LibError::type_mismatch("Format expects a scalar value"));
    }
    if crate::format::date_overflows(value, &mask, calendar) {
        return Err(LibError::overflow("Format date out of range"));
    }
    let units = crate::format::apply_units(value, &mask, first_day, first_week, calendar);
    Ok(vunits(&crate::format::restore_unpaired(&units)))
}

pub fn format_number(args: &[Variant]) -> LibResult<Variant> {
    let value = need(args, 0)?;
    let early = fixed_format_guard(value)?;
    let options = fixed_format_options(args, i32::MAX)?;
    let value = match early {
        Ok(value) => value,
        Err(early) => return Ok(early),
    };
    Ok(vstr(crate::format::format_number(
        &value,
        options.decimals,
        options.include_leading_digit,
        options.parens_for_negative,
        options.group_digits,
    )))
}

pub fn format_currency(args: &[Variant]) -> LibResult<Variant> {
    let value = need(args, 0)?;
    let early = fixed_format_guard(value)?;
    let options = fixed_format_options(args, 255)?;
    let value = match early {
        Ok(value) => value,
        Err(early) => return Ok(early),
    };
    Ok(vstr(crate::format::format_currency(
        &value,
        options.decimals,
        options.include_leading_digit,
        options.parens_for_negative,
        options.group_digits,
    )))
}

pub fn format_percent(args: &[Variant]) -> LibResult<Variant> {
    let value = need(args, 0)?;
    let early = fixed_format_guard(value)?;
    let options = fixed_format_options(args, i32::MAX)?;
    let value = match early {
        Ok(value) => value,
        Err(early) => return Ok(early),
    };
    Ok(vstr(crate::format::format_percent(
        &value,
        options.decimals,
        options.include_leading_digit,
        options.parens_for_negative,
        options.group_digits,
    )))
}

pub fn format_date_time(args: &[Variant]) -> LibResult<Variant> {
    let value = need(args, 0)?;
    let named_format = match opt(args, 1) {
        Some(value) if !matches!(value.vtype(), VarType::Empty) => as_i32(value)?,
        _ => 0,
    };
    // The NamedFormat is checked first: FormatDateTime(Null, 5) raises 5 (Excel).
    if !(0..=4).contains(&named_format) {
        return Err(LibError::invalid_call(
            "FormatDateTime named format must be 0 to 4",
        ));
    }
    if value.vtype() == VarType::Null {
        return Ok(vstr(String::new()));
    }
    if value.vtype() == VarType::String
        && !crate::format::is_date_or_number_text(value, Calendar::Gregorian)
    {
        return Err(LibError::type_mismatch("FormatDateTime needs a date"));
    }
    crate::format::format_date_time(value, named_format)
        .map(vstr)
        .ok_or_else(|| LibError::invalid_call("FormatDateTime named format must be 0 to 4"))
}

struct FixedFormatOptions {
    decimals: usize,
    include_leading_digit: bool,
    parens_for_negative: bool,
    group_digits: bool,
}

/// The fixed formats return an empty string for Null and Empty. Text formats as its number, or
/// as its serial when it reads as a date (Excel: FormatNumber("2020/01/02") is "43 832.00");
/// other text is a type mismatch. `Err(early)` is the answer; `Ok(value)` the value to format.
fn fixed_format_guard(value: &Variant) -> LibResult<Result<Variant, Variant>> {
    match value.vtype() {
        VarType::Null | VarType::Empty => Ok(Err(vstr(""))),
        VarType::String => {
            let text = as_str(value)?;
            if calcvba_runtime::coerce::parse_vba_numeric_string(&text).is_some() {
                return Ok(Ok(value.clone()));
            }
            date_time_text_serial_in(&text, calendar::current())
                .map(|serial| Ok(Variant::from_f64(serial)))
                .map_err(|_| LibError::type_mismatch("expected a numeric value"))
        }
        _ => Ok(Ok(value.clone())),
    }
}

fn fixed_format_options(args: &[Variant], max_decimals: i32) -> LibResult<FixedFormatOptions> {
    Ok(FixedFormatOptions {
        decimals: fixed_decimals(args, max_decimals)?,
        include_leading_digit: tri_state_arg(args, 2, true)?,
        parens_for_negative: tri_state_arg(args, 3, false)?,
        group_digits: tri_state_arg(args, 4, true)?,
    })
}

fn fixed_decimals(args: &[Variant], max_decimals: i32) -> LibResult<usize> {
    let value = match opt(args, 1) {
        Some(value) if !matches!(value.vtype(), VarType::Empty) => as_i32(value)?,
        _ => -1,
    };
    match value {
        -1 => Ok(2),
        value if (0..=max_decimals).contains(&value) => Ok(value as usize),
        _ => Err(LibError::invalid_call(format!(
            "NumDigitsAfterDecimal must be -1 or 0 to {max_decimals}",
        ))),
    }
}

fn tri_state_arg(args: &[Variant], index: usize, default: bool) -> LibResult<bool> {
    let value = match opt(args, index) {
        Some(value) if !matches!(value.vtype(), VarType::Empty) => as_i32(value)?,
        _ => -2,
    };
    match value {
        -2 => Ok(default),
        -1 => Ok(true),
        0 => Ok(false),
        _ => Err(LibError::invalid_call(
            "TriState argument must be -2, -1, or 0",
        )),
    }
}

// ── Math ──────────────────────────────────────────────────────────────────────

pub fn math1(args: &[Variant], f: impl Fn(f64) -> f64) -> LibResult<Variant> {
    Ok(vf64(f(as_f64(need(args, 0)?)?)))
}

/// Excel rejects either sign at and above this measured argument magnitude.
/// The adjacent accepted/refused Doubles are 43DFFFFFFDDAD22F / 43DFFFFFFDDAD230.
pub fn trig(args: &[Variant], f: impl Fn(f64) -> f64) -> LibResult<Variant> {
    let value = as_f64(need(args, 0)?)?;
    if value.abs() >= 9.223_372e18 {
        return Err(LibError::invalid_call(
            "trigonometric argument out of range",
        ));
    }
    Ok(vf64(f(value)))
}

pub fn sqr(args: &[Variant]) -> LibResult<Variant> {
    Ok(vf64(sqr_f64(as_f64(need(args, 0)?)?)?))
}
pub fn sqr_f64(x: f64) -> LibResult<f64> {
    if x < 0.0 {
        return Err(LibError::invalid_call("Sqr argument must be non-negative"));
    }
    Ok(x.sqrt())
}

pub fn log(args: &[Variant]) -> LibResult<Variant> {
    let x = as_f64(need(args, 0)?)?;
    if x <= 0.0 {
        return Err(LibError::invalid_call("Log argument must be positive"));
    }
    Ok(vf64(ln(x)))
}

pub fn exp(args: &[Variant]) -> LibResult<Variant> {
    let value = crate::math::exp(as_f64(need(args, 0)?)?);
    if !value.is_finite() {
        return Err(LibError::overflow("Exp overflow"));
    }
    Ok(vf64(value))
}

/// `Abs` / `Int` / `Fix` preserve the argument's numeric subtype. Abs promotes
/// overflowing Variant integers; the binder keeps a typed integer operand's
/// result type, so its minimum raises error 6. Empty -> Integer 0, Null -> Null,
/// Boolean -> Integer, and a numeric String -> Double.
#[derive(Clone, Copy)]
enum Math1Op {
    Abs,
    Int,
    Fix,
}

pub fn abs(args: &[Variant]) -> LibResult<Variant> {
    math1_typed(need(args, 0)?, Math1Op::Abs)
}
pub fn int_floor(args: &[Variant]) -> LibResult<Variant> {
    math1_typed(need(args, 0)?, Math1Op::Int)
}
pub fn fix_trunc(args: &[Variant]) -> LibResult<Variant> {
    math1_typed(need(args, 0)?, Math1Op::Fix)
}

/// `Sgn` — the sign of the argument as an `Integer` (-1, 0, 1), regardless of
/// the input type. `Null` raises error 94 (the result is `Integer`, which
/// cannot hold `Null`); `Empty` is 0.
pub fn sgn(args: &[Variant]) -> LibResult<Variant> {
    let v = need(args, 0)?;
    if v.vtype() == VarType::Null {
        return Err(LibError::new(94, "invalid use of Null"));
    }
    let x = conv_f64(v)?;
    if x.is_nan() {
        return Err(LibError::overflow("Sgn"));
    }
    let s: i16 = if x > 0.0 {
        1
    } else if x < 0.0 {
        -1
    } else {
        0
    };
    Ok(Variant::from_i16(s))
}

fn float_op(op: Math1Op, x: f64) -> f64 {
    match op {
        Math1Op::Abs => abs_f64(x),
        // C runtimes disagree on a signalling NaN (Windows quiets it, Linux's may not): quiet it
        // here so every host answers the same bits.
        Math1Op::Int | Math1Op::Fix if x.is_nan() => {
            f64::from_bits(x.to_bits() | 0x0008_0000_0000_0000)
        }
        Math1Op::Int => x.floor(),
        Math1Op::Fix => x.trunc(),
    }
}
pub fn abs_f64(x: f64) -> f64 {
    x.abs()
}

/// `Abs` of a signed integer, promoting to the next wider type when the
/// magnitude overflows the source type (VBA never wraps or errors here):
/// SignedByte→Integer, Integer→Long, Long→Double, LongLong→Double.
fn abs_signed_promote(x: i64, kind: VarType) -> Variant {
    let mag = x.unsigned_abs();
    match kind {
        VarType::SignedByte if mag <= i8::MAX as u64 => Variant::from_i8(mag as i8),
        VarType::SignedByte => Variant::from_i16(mag as i16),
        VarType::Integer if mag <= i16::MAX as u64 => Variant::from_i16(mag as i16),
        VarType::Integer => Variant::from_i32(mag as i32),
        VarType::Long if mag <= i32::MAX as u64 => Variant::from_i32(mag as i32),
        VarType::Long => Variant::from_f64(mag as f64),
        VarType::LongLong if mag <= i64::MAX as u64 => Variant::from_i64(mag as i64),
        VarType::LongLong => Variant::from_f64(mag as f64),
        _ => Variant::from_f64(mag as f64),
    }
}

/// `Abs`/`Int`/`Fix` of a `Currency` (a fixed 4-dp scaled `i64`), keeping the
/// `Currency` type. `Int` floors toward −∞, `Fix` truncates toward zero.
fn currency_op(op: Math1Op, scaled: i64) -> LibResult<Variant> {
    let result = match op {
        Math1Op::Abs => scaled
            .checked_abs()
            .ok_or_else(|| LibError::overflow("Abs overflows Currency"))?,
        Math1Op::Fix => (scaled / 10_000) * 10_000,
        Math1Op::Int => {
            let q = scaled / 10_000;
            let rem = scaled % 10_000;
            let q = if rem != 0 && scaled < 0 { q - 1 } else { q };
            q.checked_mul(10_000)
                .ok_or_else(|| LibError::overflow("Int overflows Currency"))?
        }
    };
    Ok(Variant::from_currency_scaled_i64(result))
}

/// `Abs`/`Int`/`Fix` of a `Decimal`, keeping the `Decimal` type. `Abs` clears
/// the sign; `Int`/`Fix` drop the fractional digits (scale → 0), with `Int`
/// flooring toward −∞ (a negative with a fraction rounds away from zero).
fn decimal_op(op: Math1Op, d: calcvba_runtime::Decimal96) -> Variant {
    use calcvba_runtime::Decimal96;
    match op {
        Math1Op::Abs => {
            Variant::from_decimal96(Decimal96::from_parts(d.lo, d.mid, d.hi, d.scale(), false))
        }
        Math1Op::Int | Math1Op::Fix => {
            let scale = u32::from(d.scale());
            if scale == 0 {
                return Variant::from_decimal96(d);
            }
            let magnitude = d.magnitude_u128();
            let divisor = 10u128.pow(scale.min(38));
            let mut whole = magnitude / divisor;
            let remainder = magnitude % divisor;
            if matches!(op, Math1Op::Int) && d.is_negative() && remainder != 0 {
                whole += 1; // floor of a negative rounds away from zero
            }
            let lo = (whole & 0xFFFF_FFFF) as u32;
            let mid = ((whole >> 32) & 0xFFFF_FFFF) as u32;
            let hi = ((whole >> 64) & 0xFFFF_FFFF) as u32;
            Variant::from_decimal96(Decimal96::from_parts(lo, mid, hi, 0, d.is_negative()))
        }
    }
}

fn math1_typed(v: &Variant, op: Math1Op) -> LibResult<Variant> {
    match v.vtype() {
        VarType::Null => Ok(Variant::null()),
        VarType::Empty => Ok(Variant::from_i16(0)),
        VarType::Boolean => {
            let n: i16 = if v.as_bool().unwrap_or(false) { -1 } else { 0 };
            Ok(Variant::from_i16(match op {
                Math1Op::Abs => n.abs(),
                Math1Op::Int | Math1Op::Fix => n,
            }))
        }
        // Signed integers: Int/Fix are identity; Abs may promote.
        kind @ (VarType::SignedByte | VarType::Integer | VarType::Long | VarType::LongLong) => {
            match op {
                Math1Op::Int | Math1Op::Fix => Ok(v.clone()),
                Math1Op::Abs => {
                    let x = match kind {
                        VarType::SignedByte => i64::from(v.as_i8().unwrap_or(0)),
                        VarType::Integer => i64::from(v.as_i16().unwrap_or(0)),
                        VarType::Long => i64::from(v.as_i32().unwrap_or(0)),
                        _ => v.as_i64().unwrap_or(0),
                    };
                    Ok(abs_signed_promote(x, kind))
                }
            }
        }
        // Unsigned integers are non-negative whole numbers: Abs/Int/Fix all identity.
        VarType::Byte
        | VarType::UnsignedInteger
        | VarType::UnsignedLong
        | VarType::UnsignedInt
        | VarType::UnsignedLongLong => Ok(v.clone()),
        VarType::Single => Ok(Variant::from_f32(
            float_op(op, f64::from(v.as_f32().unwrap_or(0.0))) as f32,
        )),
        VarType::Double => Ok(Variant::from_f64(float_op(op, v.as_f64().unwrap_or(0.0)))),
        VarType::Date => Ok(Variant::from_date_f64(float_op(
            op,
            v.as_date_f64().unwrap_or(0.0),
        ))),
        VarType::Currency => currency_op(op, v.as_currency_scaled_i64().unwrap_or(0)),
        VarType::Decimal => Ok(decimal_op(op, v.as_decimal96().unwrap_or_default())),
        // A numeric String coerces to Double; everything else (Object/Error/…) is a Type mismatch.
        VarType::String => Ok(vf64(float_op(op, conv_f64(v)?))),
        _ => Err(LibError::type_mismatch("Abs/Int/Fix expects a number")),
    }
}

pub fn round(args: &[Variant]) -> LibResult<Variant> {
    let value = need(args, 0)?;
    let digits = match arg_present(args, 1) {
        Some(v) => as_i32(v)?,
        None => 0,
    };
    if digits < 0 {
        return Err(LibError::invalid_call(
            "Round numdecimalplaces must be non-negative",
        ));
    }
    let digits = digits as u32;
    // The result keeps the argument's type; only a fractional part can change.
    match value.vtype() {
        VarType::Byte | VarType::Integer | VarType::Long | VarType::LongLong => {
            return Ok(value.clone());
        }
        VarType::Boolean => {
            return Ok(Variant::from_i16(if value.as_bool().unwrap_or(false) {
                -1
            } else {
                0
            }));
        }
        VarType::Empty => return Ok(Variant::from_i16(0)),
        VarType::Currency => {
            let scaled = value.as_currency_scaled_i64().unwrap_or(0);
            if digits >= 4 {
                return Ok(value.clone());
            }
            let drop = 4 - digits;
            let magnitude =
                round_half_even_div(u128::from(scaled.unsigned_abs()), drop) * 10u128.pow(drop);
            let magnitude = i64::try_from(magnitude)
                .map_err(|_| LibError::overflow("Round overflows Currency"))?;
            return Ok(Variant::from_currency_scaled_i64(if scaled < 0 {
                -magnitude
            } else {
                magnitude
            }));
        }
        VarType::Decimal => {
            let d = value.as_decimal96().unwrap_or_default();
            let scale = u32::from(d.scale());
            if digits >= scale {
                return Ok(value.clone());
            }
            let magnitude = round_half_even_div(d.magnitude_u128(), scale - digits);
            return Ok(Variant::from_decimal96(decimal96_from_magnitude(
                magnitude,
                digits as u8,
                d.is_negative(),
            )));
        }
        VarType::Single => {
            if digits > 22 {
                return Err(LibError::invalid_call("Round digits must not exceed 22"));
            }
            let x = f64::from(value.as_f32().unwrap_or(0.0));
            return Ok(Variant::from_f32(round_float(x, digits) as f32));
        }
        _ => {}
    }
    if digits > 22 {
        return Err(LibError::invalid_call("Round digits must not exceed 22"));
    }
    let x = as_f64(value)?;
    let rounded = round_float(x, digits);
    if value.vtype() == VarType::Date {
        Ok(Variant::from_date_f64(rounded))
    } else {
        Ok(vf64(rounded))
    }
}

pub fn round_f64_digits(x: f64, digits: i32) -> LibResult<f64> {
    if !(0..=22).contains(&digits) {
        return Err(LibError::invalid_call(
            "Round numdecimalplaces must be between 0 and 22",
        ));
    }
    Ok(round_float(x, digits as u32))
}

/// `Round`'s scaling runs in plain Double precision, and a value from 2^53 up comes back unchanged:
/// both fit all 1,617 Double rows Excel has answered (64-bit intermediates would miss 154).
fn round_float(x: f64, digits: u32) -> f64 {
    if x.abs() >= 9_007_199_254_740_992.0 {
        return x;
    }
    let factor = 10f64.powi(digits as i32);
    let scaled = x * factor;
    let rounded = scaled.round_ties_even();
    // Excel preserves negative zero at an exact negative half tie, but clears
    // the sign when an ordinary negative value rounds to zero (P_RoundEdges).
    if rounded == 0.0 && scaled != -0.5 {
        0.0
    } else {
        rounded / factor
    }
}

/// `magnitude / 10^drop`, rounded half to even.
fn round_half_even_div(magnitude: u128, drop: u32) -> u128 {
    let divisor = 10u128.pow(drop.min(38));
    let quotient = magnitude / divisor;
    let remainder = magnitude % divisor;
    let half = divisor / 2;
    if remainder > half || (remainder == half && quotient % 2 == 1) {
        quotient + 1
    } else {
        quotient
    }
}

// ── Date / time (serial: days since 1899-12-30) ────────────────────────────────
// Proleptic Gregorian, matching VBA's OLE-Automation `Date`. (The Excel
// worksheet 1900 leap-year quirk is not part of VBA `Date` semantics.) The serial
// ↔ civil math lives in `calcvba_runtime::vba_date` (the single source of truth, so
// the runtime's `Date` display formatters share it); imported above.

/// Sakamoto's algorithm (ported from the legacy VM): 0 = Sunday … 6 = Saturday.
pub(crate) fn day_of_week(year: i32, month: u32, day: u32) -> i32 {
    let table = [0, 3, 2, 5, 0, 3, 5, 1, 4, 6, 2, 4];
    let m = month as i64;
    let y = i64::from(year) - i64::from(m < 3);
    (y + y / 4 - y / 100 + y / 400 + table[(m - 1) as usize] + i64::from(day)).rem_euclid(7) as i32
}

fn validate_vba_date_serial(serial: f64) -> LibResult<f64> {
    if serial.is_finite()
        && (VBA_DATE_MIN_SERIAL..VBA_DATE_MAX_EXCLUSIVE_SERIAL).contains(&serial.trunc())
    {
        Ok(serial)
    } else {
        Err(LibError::invalid_call("date out of range"))
    }
}

fn validate_dateserial_arg(value: i64) -> LibResult<i64> {
    if (-32_768..=32_767).contains(&value) {
        Ok(value)
    } else {
        // The arguments are `Integer`: a value outside its range is an Overflow.
        Err(LibError::overflow("DateSerial argument out of range"))
    }
}

fn day_index_weekday(day: i64) -> i32 {
    let (y, m, d) = serial_to_ymd(day as f64);
    day_of_week(y as i32, m as u32, d as u32)
}

fn count_weekday_boundaries_forward(start_day: i64, end_day: i64, target_dow: i32) -> i64 {
    if end_day <= start_day {
        return 0;
    }
    let first_candidate = start_day + 1;
    let offset = (target_dow - day_index_weekday(first_candidate)).rem_euclid(7) as i64;
    let first_hit = first_candidate + offset;
    if first_hit > end_day {
        0
    } else {
        1 + (end_day - first_hit) / 7
    }
}

fn count_weekday_boundaries(start_day: i64, end_day: i64, target_dow: i32) -> i64 {
    if end_day >= start_day {
        count_weekday_boundaries_forward(start_day, end_day, target_dow)
    } else {
        -count_weekday_boundaries_forward(end_day, start_day, target_dow)
    }
}

pub fn date_serial(args: &[Variant], calendar: Calendar) -> LibResult<Variant> {
    let y = validate_dateserial_arg(as_i64(need(args, 0)?)?)?;
    let m = validate_dateserial_arg(as_i64(need(args, 1)?)?)?;
    let d = validate_dateserial_arg(as_i64(need(args, 2)?)?)?;
    // The months carry into the year before the year is read: DateSerial(49, 13, 1) is in 1950
    // and DateSerial(100, 0, 1) in 1999 (P_TwoDigitYear.15, atlas date-edges.19 to .44). The month
    // less one is an Integer that wraps, so month -32768 is 32768 (date-edges.217 to .228).
    let months = i64::from((m as i16).wrapping_sub(1));
    let y = y + months.div_euclid(12);
    let m = months.rem_euclid(12) + 1;
    // Negative years are relative to 2000 (Excel: -1 -> 1999, -100 -> 1900), and two-digit years
    // fall in the host's window.
    let y = match (calendar, y) {
        (Calendar::Hijri, 0..=99) => y + 1400,
        (Calendar::Hijri, 100..=9666) => y,
        (Calendar::Gregorian, ..=-1) => y + 2000,
        (Calendar::Gregorian, 0..=99) => calcvba_runtime::regional::current().expand_year(y),
        (Calendar::Gregorian, 100..=9999) => y,
        _ => return Err(LibError::invalid_call("DateSerial year out of range")),
    };
    Ok(Variant::from_date_f64(validate_vba_date_serial(
        calendar.serial(y, m, d),
    )?))
}

pub fn time_serial(args: &[Variant]) -> LibResult<Variant> {
    let h = validate_dateserial_arg(as_i64(need(args, 0)?)?)? as f64;
    let m = validate_dateserial_arg(as_i64(need(args, 1)?)?)? as f64;
    let s = validate_dateserial_arg(as_i64(need(args, 2)?)?)? as f64;
    Ok(Variant::from_date_f64(
        (h * 3600.0 + m * 60.0 + s) / 86400.0,
    ))
}

pub fn date_value(args: &[Variant], calendar: Calendar) -> LibResult<Variant> {
    let value = need(args, 0)?;
    let serial = if let Some(date) = value
        .as_date_f64()
        .filter(|_| value.vtype() == VarType::Date)
    {
        // Date-to-text coercion rounds seconds, including carry into the next day.
        let (year, month, day) = serial_to_ymd(date);
        validate_vba_date_serial(ymd_to_serial(year, month, day))
            .map_err(|_| LibError::type_mismatch("date out of range"))?
    } else {
        let text = as_str(value)?;
        date_time_text_serial_in(&text, calendar)
            .map_err(|_| LibError::type_mismatch(format!("cannot parse date `{text}`")))?
    };
    Ok(Variant::from_date_f64(serial.trunc()))
}

/// A date argument: a `Date` or numeric serial, or a string read as `CDate` reads it.
fn date_arg(v: &Variant, calendar: Calendar) -> LibResult<f64> {
    let serial = match v.vtype() {
        VarType::Date => Ok(v.as_date_f64().unwrap_or(0.0)),
        // Date text parses as `CDate` parses it; a numeric string is its serial.
        VarType::String if calendar == Calendar::Hijri => {
            date_time_text_serial_in(&as_str(v)?, calendar)
                .or_else(|error| as_f64(v).map_err(|_| error))
        }
        VarType::String => match cdate_from_string(&as_str(v)?) {
            Ok(date) => Ok(date.as_date_f64().unwrap_or(0.0)),
            Err(error) => as_f64(v).map_err(|_| error),
        },
        _ => as_f64(v),
    }?;
    if !calcvba_runtime::coerce::is_date_serial(serial) {
        return Err(LibError::type_mismatch("date argument out of range"));
    }
    Ok(serial)
}

/// `TimeValue` takes a String argument. Date coercion rounds to display seconds;
/// numeric arguments are parsed as text rather than treated as date serials.
pub fn time_value(args: &[Variant]) -> LibResult<Variant> {
    let text = as_str(need(args, 0)?)?;
    Ok(Variant::from_date_f64(parse_time_value_string(&text)?))
}

/// TimeValue's reading of text: a time, the time of a date and time, or 0 for a date.
fn parse_time_value_string(s: &str) -> LibResult<f64> {
    date_text::time_value_text(s)
        .ok_or_else(|| LibError::type_mismatch(format!("cannot parse time `{}`", s.trim())))
}

pub fn date_add_gregorian_units(
    interval_units: &[u16],
    number_raw: f64,
    serial: f64,
) -> LibResult<f64> {
    let mut stack_buf = [0u8; 4];
    if interval_units.len() > 4 || !interval_units.iter().all(|&u| u < 0x80) {
        return Err(LibError::invalid_call("unknown DateAdd interval"));
    }
    for (dst, &u) in stack_buf.iter_mut().zip(interval_units.iter()) {
        *dst = (u as u8).to_ascii_lowercase();
    }
    // SAFETY: every byte in `stack_buf[..interval_units.len()]` is ASCII (`< 0x80`).
    let interval = unsafe { std::str::from_utf8_unchecked(&stack_buf[..interval_units.len()]) };
    let number = number_raw.trunc();
    if !number.is_finite() || number.abs() > f64::from(i32::MAX) {
        return Err(LibError::overflow("DateAdd number out of range"));
    }
    let calendar = Calendar::Gregorian;
    let result = match interval {
        "yyyy" | "m" | "q" => {
            let (y, m, d) = calendar.parts(serial);
            let months = m - 1
                + match interval {
                    "yyyy" => number as i64 * 12,
                    "q" => number as i64 * 3,
                    _ => number as i64,
                };
            let ny = y + months.div_euclid(12);
            let nm = months.rem_euclid(12) + 1;
            let clamped_day = d.min(calendar.month_days(ny, nm));
            let (h, mi, s) = serial_to_hms(serial);
            let time_frac = (h * 3600 + mi * 60 + s) as f64 / 86_400.0;
            let date_serial = calendar.serial(ny, nm, clamped_day);
            if date_serial < 0.0 {
                date_serial - time_frac
            } else {
                date_serial + time_frac
            }
        }
        "d" | "y" | "w" => real_to_serial(serial_to_real(serial) + number),
        "ww" => real_to_serial(serial_to_real(serial) + number * 7.0),
        "h" => real_to_serial(serial_to_real(serial) + number / 24.0),
        "n" => real_to_serial(serial_to_real(serial) + number / 1440.0),
        "s" => real_to_serial(serial_to_real(serial) + number / 86400.0),
        _ => {
            return Err(LibError::invalid_call(format!(
                "unknown DateAdd interval `{interval}`"
            )));
        }
    };
    validate_vba_date_serial(result)
}

pub fn date_add(args: &[Variant], calendar: Calendar) -> LibResult<Variant> {
    let interval_arg_val = need(args, 0)?;
    let mut stack_buf = [0u8; 4];
    let owned_interval: String;
    let interval: &str = if let Some(units) = interval_arg_val.borrowed_string_units()
        && units.len() <= 4
        && units.iter().all(|&u| u < 0x80)
    {
        for (dst, &u) in stack_buf.iter_mut().zip(units.iter()) {
            *dst = (u as u8).to_ascii_lowercase();
        }
        // SAFETY: every byte in `stack_buf[..units.len()]` is ASCII (`< 0x80`).
        unsafe { std::str::from_utf8_unchecked(&stack_buf[..units.len()]) }
    } else {
        owned_interval = as_str(interval_arg_val)?.to_ascii_lowercase();
        owned_interval.as_str()
    };
    // The count is a `Long`; Excel drops its fraction (`DateAdd("d", 1.5, ...)` adds one day).
    let number = as_f64(need(args, 1)?)?.trunc();
    if !number.is_finite() || number.abs() > f64::from(i32::MAX) {
        return Err(LibError::overflow("DateAdd number out of range"));
    }
    let serial = date_arg(need(args, 2)?, calendar)?;
    let result = match interval {
        "yyyy" | "m" | "q" => {
            let (y, m, d) = calendar.parts(serial);
            let months = m - 1
                + match interval {
                    "yyyy" => number as i64 * 12,
                    "q" => number as i64 * 3,
                    _ => number as i64,
                };
            let ny = y + months.div_euclid(12);
            let nm = months.rem_euclid(12) + 1;
            // Clamp the day to the target month (DateAdd("m",1,#1/31#) -> end of Feb,
            // not a roll into March), and re-attach the source time of day. A VBA
            // serial carries the time as the fraction |serial - trunc|, applied away
            // from zero, so negative-date serials subtract it.
            // A Hijri date keeps day 30 in a month of 29, the first of the next (Excel,
            // P_CalendarHijri.25).
            let clamped_day = match calendar {
                Calendar::Gregorian => d.min(calendar.month_days(ny, nm)),
                // As DateSerial's, the year is from 100 (P_HijriMonths.41 and .42).
                Calendar::Hijri if ny < 100 => {
                    return Err(LibError::invalid_call("DateAdd year out of range"));
                }
                Calendar::Hijri => d,
            };
            let (h, mi, s) = serial_to_hms(serial);
            let time_frac = (h * 3600 + mi * 60 + s) as f64 / 86_400.0;
            let date_serial = calendar.serial(ny, nm, clamped_day);
            if date_serial < 0.0 {
                date_serial - time_frac
            } else {
                date_serial + time_frac
            }
        }
        // Before 1899-12-30 the time of day counts away from zero, so the arithmetic runs on
        // the continuous time line and maps back.
        "d" | "y" | "w" => real_to_serial(serial_to_real(serial) + number),
        "ww" => real_to_serial(serial_to_real(serial) + number * 7.0),
        "h" => real_to_serial(serial_to_real(serial) + number / 24.0),
        "n" => real_to_serial(serial_to_real(serial) + number / 1440.0),
        "s" => real_to_serial(serial_to_real(serial) + number / 86400.0),
        _ => {
            return Err(LibError::invalid_call(format!(
                "unknown DateAdd interval `{interval}`"
            )));
        }
    };
    Ok(Variant::from_date_f64(validate_vba_date_serial(result)?))
}

fn interval_arg(value: &Variant) -> LibResult<String> {
    Ok(as_str(value)?.trim().to_ascii_lowercase())
}

/// The continuous time (days) of a serial: before 1899-12-30 the time of day counts away from
/// zero (`-1.25` is 06:00 on day -1), so it adds to the day instead of subtracting.
fn serial_to_real(serial: f64) -> f64 {
    if serial < 0.0 {
        serial.trunc() + (serial - serial.trunc()).abs()
    } else {
        serial
    }
}

fn real_to_serial(real: f64) -> f64 {
    if real >= 0.0 {
        real
    } else {
        let day = real.floor();
        day - (real - day)
    }
}

pub fn date_diff(args: &[Variant], calendar: Calendar) -> LibResult<Variant> {
    let interval = interval_arg(need(args, 0)?)?;
    let a = date_arg(need(args, 1)?, calendar)?;
    let b = date_arg(need(args, 2)?, calendar)?;
    // VBA coerces the optional Long enums even when the interval ignores them.
    let first_day = arg_present(args, 3).map_or(Ok(1), as_i32)?;
    if let Some(first_week) = arg_present(args, 4) {
        as_i32(first_week)?;
    }
    let (ra, rb) = (serial_to_real(a), serial_to_real(b));
    let (a_day, b_day) = (ra.floor() as i64, rb.floor() as i64);
    // Whole seconds on the continuous time line, so an hour or minute boundary is exact.
    let (a_sec, b_sec) = (
        (ra * 86_400.0).round() as i64,
        (rb * 86_400.0).round() as i64,
    );
    let (ya, ma, _) = calendar.parts(a);
    let (yb, mb, _) = calendar.parts(b);
    let result = match interval.as_str() {
        "yyyy" => yb - ya,
        "q" => (yb * 4 + (mb - 1) / 3) - (ya * 4 + (ma - 1) / 3),
        "m" => (yb - ya) * 12 + (mb - ma),
        "d" | "y" => b_day - a_day,
        "w" => (b_day - a_day) / 7,
        "ww" => {
            let first = normalize_first_day_of_week(first_day)?;
            count_weekday_boundaries(a_day, b_day, first - 1)
        }
        "h" => b_sec.div_euclid(3600) - a_sec.div_euclid(3600),
        "n" => b_sec.div_euclid(60) - a_sec.div_euclid(60),
        "s" => b_sec - a_sec,
        _ => {
            return Err(LibError::invalid_call(format!(
                "unknown DateDiff interval `{interval}`"
            )));
        }
    };
    // The count is a `Long`; one that does not fit (seconds across a century) comes back as a
    // `Double`, as Excel's does.
    Ok(match i32::try_from(result) {
        Ok(count) => vi32(count),
        Err(_) => vf64(result as f64),
    })
}

#[derive(Clone, Copy)]
pub enum DatePart {
    Year,
    Month,
    Day,
    Weekday,
    Hour,
    Minute,
    Second,
}

pub fn date_part(args: &[Variant], part: DatePart, calendar: Calendar) -> LibResult<Variant> {
    let serial = date_arg(need(args, 0)?, calendar)?;
    let value = match part {
        DatePart::Year | DatePart::Month | DatePart::Day | DatePart::Weekday => {
            let (y, m, d) = calendar.parts(serial);
            match part {
                DatePart::Year => y as i32,
                DatePart::Month => m as i32,
                DatePart::Day => d as i32,
                DatePart::Weekday => {
                    let first = first_day_of_week(args, 1)?;
                    weekday_number(y as i32, m as u32, d as u32, first)
                }
                _ => unreachable!(),
            }
        }
        DatePart::Hour | DatePart::Minute | DatePart::Second => {
            let (h, mi, s) = serial_to_hms(serial);
            match part {
                DatePart::Hour => h as i32,
                DatePart::Minute => mi as i32,
                DatePart::Second => s as i32,
                _ => unreachable!(),
            }
        }
    };
    Ok(Variant::from_i16(value as i16))
}

fn first_day_of_week(args: &[Variant], index: usize) -> LibResult<i32> {
    normalize_first_day_of_week(arg_present(args, index).map_or(Ok(1), as_i32)?)
}

fn normalize_first_day_of_week(first: i32) -> LibResult<i32> {
    let first = if first == 0 { 1 } else { first };
    if !(1..=7).contains(&first) {
        return Err(LibError::invalid_call("firstdayofweek out of range"));
    }
    Ok(first)
}

fn first_week_of_year(args: &[Variant], index: usize) -> LibResult<i32> {
    let first = match arg_present(args, index) {
        Some(v) => as_i32(v)?,
        None => 1,
    };
    let first = if first == 0 { 1 } else { first };
    if !(1..=3).contains(&first) {
        return Err(LibError::invalid_call("firstweekofyear out of range"));
    }
    Ok(first)
}

/// The week of the year (`DatePart "ww"`, `Format "ww"`). `first_day` is `vbSunday..vbSaturday`
/// (1-7); `first_week` is `vbFirstJan1` (1: week 1 holds Jan 1), `vbFirstFourDays` (2: week 1
/// is the first week with four days in the year) or `vbFirstFullWeek` (3). A date before week 1
/// belongs to the last week of the previous year, and (except under `vbFirstJan1`) one on or
/// after week 1 of the next year is week 1.
pub(crate) fn week_of_year(
    y: i64,
    m: i64,
    d: i64,
    first_day: i32,
    first_week: i32,
    calendar: Calendar,
) -> i64 {
    let day = i128::from(calendar.days(y, m, d));
    let week_one_start = |year: i64| -> i128 {
        let jan1 = i128::from(calendar.days(year, 1, 1));
        // Days from the start of the week to Jan 1 (1970-01-01 was a Thursday).
        let before = (jan1 + 4 - (i128::from(first_day) - 1)).rem_euclid(7);
        let week_start = jan1 - before;
        match first_week {
            2 if 7 - before < 4 => week_start + 7,
            3 if before != 0 => week_start + 7,
            _ => week_start,
        }
    };
    // Under vbFirstJan1 the days of the last week stay in this year (Dec 31 can be week 53);
    // under the other two rules they belong to week 1 once it has started.
    if first_week != 1 && day >= week_one_start(y.saturating_add(1)) {
        return 1;
    }
    let start = if day >= week_one_start(y) {
        week_one_start(y)
    } else {
        week_one_start(y.saturating_sub(1))
    };
    ((day - start) / 7 + 1).clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64
}

/// [`week_of_year`] as `Format "ww"` gives it. Under `vbFirstFourDays` a year's last week, when
/// it starts on 29-31 December and the next year is a leap year, is week 53 and not 1 as
/// `DatePart` has it (Excel: 2019-12-30 by Mondays is 53; wfx1's week-shape, 2009-2029).
pub(crate) fn format_week_of_year(
    y: i64,
    m: i64,
    d: i64,
    first_day: i32,
    first_week: i32,
    calendar: Calendar,
) -> i64 {
    if calendar == Calendar::Gregorian && first_week == 2 && m == 12 && d >= 29 {
        let weekday = (i128::from(calendar.days(y, m, d)) + 4).rem_euclid(7) as i32 + 1;
        if weekday == first_day && calcvba_runtime::vba_date::is_leap_year(y.saturating_add(1)) {
            return 53;
        }
    }
    week_of_year(y, m, d, first_day, first_week, calendar)
}

fn weekday_number(year: i32, month: u32, day: u32, first: i32) -> i32 {
    let dow0 = day_of_week(year, month, day);
    (dow0 - (first - 1)).rem_euclid(7) + 1
}

pub fn month_name(args: &[Variant]) -> LibResult<Variant> {
    // Month is INT (32-bit) in VBE7's type library: past the Long range it overflows (6).
    let n = i64::from(as_i32(need(args, 0)?)?);
    let abbreviate = abbreviate_name(args)?;
    let region = calcvba_runtime::regional::current();
    region
        .month_name(n, abbreviate, calendar::current())
        .map(vstr)
        .ok_or_else(|| LibError::invalid_call("MonthName index out of range"))
}

/// `WeekdayName(weekday, [abbreviate], [firstdayofweek])` — the weekday is
/// relative to `firstdayofweek` (default vbSunday = 1), 1-based.
pub fn weekday_name(args: &[Variant]) -> LibResult<Variant> {
    let region = calcvba_runtime::regional::current();
    let weekday = as_i32(need(args, 0)?)?;
    let abbreviate = abbreviate_name(args)?;
    // firstdayofweek: 0 = vbUseSystemDayOfWeek (treat as Sunday), default vbSunday.
    let first = match opt(args, 2) {
        Some(v) => as_i32(v)?,
        None => 1,
    };
    if !(1..=7).contains(&weekday) {
        return Err(LibError::invalid_call("WeekdayName weekday out of range"));
    }
    let first = if first == 0 { 1 } else { first };
    if !(1..=7).contains(&first) {
        return Err(LibError::invalid_call(
            "WeekdayName firstdayofweek out of range",
        ));
    }
    let idx = ((weekday - 1) + (first - 1)).rem_euclid(7) as usize;
    let name = if abbreviate {
        &region.abbreviated_weekdays[idx]
    } else {
        &region.weekdays[idx]
    };
    Ok(vstr(name))
}

/// `LenB(value)` — byte count. A String is its UTF-16 payload bytes; any other Variant is
/// measured as its text (a Variant holding a Long 5 is 2 bytes, as in Excel). A variable
/// declared with a fixed-size type reports its storage size; the binder folds that case.
pub fn len_b(args: &[Variant]) -> LibResult<Variant> {
    let value = need(args, 0)?;
    if let Some(bytes) = value.vba_record_memory_len() {
        return Ok(integer_or_long(bytes));
    }
    let bytes = match value.vtype() {
        VarType::String => match value.string_byte_len() {
            Some(bytes) => bytes as usize,
            None => as_str(value)?.encode_utf16().count() * 2,
        },
        VarType::Empty | VarType::Null => 0,
        VarType::Error => return Err(LibError::type_mismatch("LenB of an error value")),
        _ => string_bytes(value)?.len(),
    };
    Ok(vi32(bytes as i32))
}

/// A UDT's `Len`/`LenB` is an Integer in Excel (a Long only when it would not fit).
fn integer_or_long(size: usize) -> Variant {
    match i16::try_from(size) {
        Ok(n) => Variant::from_i16(n),
        Err(_) => vi32(size as i32),
    }
}

pub fn vba_datepart(args: &[Variant], calendar: Calendar) -> LibResult<Variant> {
    let interval = interval_arg(need(args, 0)?)?;
    let serial = date_arg(need(args, 1)?, calendar)?;
    let (y, m, d) = calendar.parts(serial);
    let (h, mi, s) = serial_to_hms(serial);
    let value = match interval.as_str() {
        "yyyy" => y as i32,
        "q" => (((m - 1) / 3) + 1) as i32,
        "m" => m as i32,
        "d" => d as i32,
        "w" => {
            let first = first_day_of_week(args, 2)?;
            let (year, month, day) = serial_to_ymd(serial);
            weekday_number(year as i32, month as u32, day as u32, first)
        }
        "y" => {
            // Day of the year: this date's ordinal minus Jan 1's.
            (calendar.days(y, m, d) - calendar.days(y, 1, 1) + 1) as i32
        }
        "ww" => {
            let first_day = first_day_of_week(args, 2)?;
            let first_week = first_week_of_year(args, 3)?;
            week_of_year(y, m, d, first_day, first_week, calendar) as i32
        }
        "h" => h as i32,
        "n" => mi as i32,
        "s" => s as i32,
        other => {
            return Err(LibError::invalid_call(format!(
                "unknown DatePart interval `{other}`"
            )));
        }
    };
    Ok(Variant::from_i16(value as i16))
}

/// `IsMissing(arg)` — True only for an omitted optional `Variant` argument,
/// which the VM materializes as vbError `&H80020004` (DISP_E_PARAMNOTFOUND).
pub fn is_missing(args: &[Variant]) -> LibResult<Variant> {
    const MISSING_ARG: i32 = 0x8002_0004u32 as i32;
    let v = need(args, 0)?;
    let missing = v.vtype() == VarType::Error && v.as_error_code() == Some(MISSING_ARG);
    Ok(vbool(missing))
}

pub fn error_text(args: &[Variant]) -> LibResult<Variant> {
    let Some(value) = arg_present(args, 0) else {
        return Ok(vstr(""));
    };
    let code = as_i32(value)?;
    if code == 0 {
        return Ok(vstr(""));
    }
    // The number is an unsigned 16-bit value; a negative one has no message of its own.
    if code > 65_535 {
        return Err(LibError::overflow("Error number out of range"));
    }
    if code < 0 {
        return Ok(vstr(calcvba_runtime::default_error_message(0)));
    }
    Ok(vstr(calcvba_runtime::default_error_message(code)))
}

fn abbreviate_name(args: &[Variant]) -> LibResult<bool> {
    let Some(value) = opt(args, 1) else {
        return Ok(false);
    };
    if value.vtype() == VarType::String {
        return Ok(cbool(std::slice::from_ref(value))?
            .as_bool()
            .unwrap_or_default());
    }
    Ok(as_f64(value)? != 0.0)
}

// ── Conversion ─────────────────────────────────────────────────────────────────

fn radix_digits(n: u64, radix: u32) -> String {
    match radix {
        16 => format!("{n:X}"),
        8 => format!("{n:o}"),
        _ => unreachable!("unsupported radix"),
    }
}

fn integer_width_radix(value: &Variant, radix: u32) -> LibResult<String> {
    let digits = match value.vtype() {
        VarType::Boolean => {
            let n: u16 = if value.as_bool().unwrap_or(false) {
                u16::MAX
            } else {
                0
            };
            radix_digits(u64::from(n), radix)
        }
        VarType::SignedByte => radix_digits(value.as_i8().unwrap_or(0) as u8 as u64, radix),
        VarType::Byte => radix_digits(u64::from(value.as_u8().unwrap_or(0)), radix),
        VarType::Integer => radix_digits(value.as_i16().unwrap_or(0) as u16 as u64, radix),
        VarType::UnsignedInteger => radix_digits(u64::from(value.as_u16().unwrap_or(0)), radix),
        VarType::Long => radix_digits(value.as_i32().unwrap_or(0) as u32 as u64, radix),
        VarType::UnsignedLong | VarType::UnsignedInt => {
            radix_digits(u64::from(value.as_u32().unwrap_or(0)), radix)
        }
        VarType::LongLong => radix_digits(value.as_i64().unwrap_or(0) as u64, radix),
        VarType::UnsignedLongLong => radix_digits(value.as_u64().unwrap_or(0), radix),
        _ => radix_digits(as_i64(value)? as u64, radix),
    };
    Ok(digits)
}

pub fn hex(args: &[Variant]) -> LibResult<Variant> {
    Ok(vstr(integer_width_radix(need(args, 0)?, 16)?))
}
pub fn oct(args: &[Variant]) -> LibResult<Variant> {
    Ok(vstr(integer_width_radix(need(args, 0)?, 8)?))
}
pub fn cstr(args: &[Variant]) -> LibResult<Variant> {
    let value = need(args, 0)?;
    if value.vtype() == VarType::Null || value.borrowed_string_units().is_some() {
        return Ok(vunits(&units_arg(value)?));
    }
    Ok(Variant::from_string(variant_to_vba_string(value)?))
}
pub fn str_fn(args: &[Variant]) -> LibResult<Variant> {
    let value = need(args, 0)?;
    if matches!(value.vtype(), VarType::Boolean | VarType::Date) {
        return as_str(value).map(vstr);
    }
    // A numeric string is converted to its number first; `Empty` is 0.
    let number = match value.vtype() {
        VarType::String => vf64(as_f64(value)?),
        VarType::Empty => vi32(0),
        _ => value.clone(),
    };
    let n = as_f64(&number)?;
    let body = as_str(&number)?;
    let body = if let Some(rest) = body.strip_prefix("0.") {
        format!(".{rest}")
    } else if let Some(rest) = body.strip_prefix("-0.") {
        format!("-.{rest}")
    } else {
        body
    };
    Ok(vstr(if n.is_sign_negative() {
        body
    } else {
        format!(" {body}")
    }))
}
/// FIDELITY: parses a leading numeric prefix.
pub fn val(args: &[Variant]) -> LibResult<Variant> {
    let arg = need(args, 0)?;
    if arg.vtype() == VarType::Error {
        return Err(LibError::type_mismatch(default_error_message(13)));
    }
    if let Some(units) = arg.borrowed_string_units()
        && let Some(number) = calcvba_runtime::coerce::plain_number_text(units)
    {
        return Ok(vf64(number));
    }
    let s = as_str(arg)?;
    let compact: String = s
        .chars()
        .filter(|ch| !matches!(ch, ' ' | '\t' | '\n' | '\r' | '\u{3000}'))
        .collect();
    let text = compact.as_str();
    if let Some(value) = val_radix_prefix(text)? {
        return Ok(vf64(value));
    }
    let (value, rest) = val_decimal_prefix(text).unwrap_or((0.0, ""));
    if !value.is_finite() {
        return Err(LibError::overflow(default_error_message(6)));
    }
    if rest.starts_with('%') {
        if value.fract() != 0.0 {
            return Err(LibError::type_mismatch(default_error_message(13)));
        }
        if !(i16::MIN as f64..=i16::MAX as f64).contains(&value) {
            return Err(LibError::overflow(default_error_message(6)));
        }
    }
    Ok(vf64(value))
}

/// Unlike source literals and conversion functions, Val truncates unsuffixed
/// radix text to 32 bits. A leading sign prevents radix recognition altogether.
fn val_radix_prefix(text: &str) -> LibResult<Option<f64>> {
    let Some(rest) = text.strip_prefix('&') else {
        return Ok(None);
    };
    let (radix, digits) = match rest.as_bytes().first() {
        Some(b'H' | b'h') => (16, &rest[1..]),
        Some(b'O' | b'o') => (8, &rest[1..]),
        _ => (8, rest),
    };
    let end = digits
        .bytes()
        .position(|b| !char::from(b).is_digit(radix))
        .unwrap_or(digits.len());
    if end == 0 {
        return Ok(Some(0.0));
    }
    let magnitude = u64::from_str_radix(&digits[..end], radix)
        .map_err(|_| LibError::overflow(default_error_message(6)))?;
    let suffix = digits.as_bytes().get(end).copied();
    let wide = matches!(suffix, Some(b'^' | b'!' | b'#' | b'@'));
    let magnitude = if wide {
        magnitude
    } else {
        magnitude as u32 as u64
    };
    let width_suffix = match suffix {
        Some(b'^' | b'&') => suffix,
        _ => None,
    };
    let width = calcvba_runtime::vba_radix_width(magnitude, width_suffix)
        .ok_or_else(|| LibError::overflow(default_error_message(6)))?;
    let value = calcvba_runtime::vba_radix_signed_value(magnitude, width);
    if suffix == Some(b'%') && i16::try_from(value).is_err() {
        return Err(LibError::overflow(default_error_message(6)));
    }
    Ok(Some(value as f64))
}

fn val_decimal_prefix(text: &str) -> Option<(f64, &str)> {
    let bytes = text.as_bytes();
    let mut pos = 0usize;
    if matches!(bytes.get(pos), Some(b'+' | b'-')) {
        pos += 1;
    }

    let mut saw_digit = false;
    while matches!(bytes.get(pos), Some(b'0'..=b'9')) {
        saw_digit = true;
        pos += 1;
    }
    if matches!(bytes.get(pos), Some(b'.')) {
        pos += 1;
        while matches!(bytes.get(pos), Some(b'0'..=b'9')) {
            saw_digit = true;
            pos += 1;
        }
    }
    if !saw_digit {
        return None;
    }

    let mantissa_end = pos;
    if matches!(bytes.get(pos), Some(b'e' | b'E' | b'd' | b'D')) {
        pos += 1;
        if matches!(bytes.get(pos), Some(b'+' | b'-')) {
            pos += 1;
        }
        let exp_digits_start = pos;
        while matches!(bytes.get(pos), Some(b'0'..=b'9')) {
            pos += 1;
        }
        if exp_digits_start == pos {
            pos = mantissa_end;
        }
    }

    let signed = text.starts_with(['+', '-']);
    let exponent = if pos > mantissa_end {
        &text[mantissa_end + 1..pos]
    } else {
        "0"
    };
    let mantissa = &text[usize::from(signed)..mantissa_end];
    let value = calcvba_runtime::coerce::decimal_text_value(mantissa, exponent, 30)?;
    let value = if text.starts_with('-') { -value } else { value };
    Some((value, &text[pos..]))
}
pub fn cdate(args: &[Variant]) -> LibResult<Variant> {
    let v = need(args, 0)?;
    match v.vtype() {
        VarType::Date => Ok(v.clone()),
        VarType::String => cdate_from_string(&as_str(v)?),
        VarType::Error => Err(LibError::type_mismatch("cannot convert Error to Date")),
        _ => {
            // A number outside the Date range is a type mismatch and a NaN a NaN Date, as for
            // any Variant converted to a Date (Excel: CDate of a Variant holding -657435 or
            // 2958466 raises 13, of a NaN is the NaN; vra1's date-edges.3340-3345). The binder
            // converts a typed number argument to a Date first, where the range is Overflow.
            let serial = conv_f64(v)?;
            if serial.is_nan() {
                return Ok(Variant::from_date_f64(serial));
            }
            if !calcvba_runtime::coerce::is_date_serial(serial) {
                return Err(LibError::type_mismatch("value does not fit in Date"));
            }
            Ok(Variant::from_date_f64(validate_vba_date_serial(serial)?))
        }
    }
}

pub fn cvdate(args: &[Variant]) -> LibResult<Variant> {
    if need(args, 0)?.vtype() == VarType::Null {
        return Ok(Variant::null());
    }
    cdate(args).map_err(|error| {
        if error.code == 6 {
            LibError::type_mismatch("value does not fit in Date")
        } else {
            error
        }
    })
}

/// CDate/CVDate read time text before numeric text: "0.5" is 00:05,
/// while "43831.5" is a numeric date serial because 43831 is not an hour.
fn cdate_from_string(s: &str) -> LibResult<Variant> {
    let s = s.trim();
    if let Ok(serial) = date_time_text_serial(s) {
        return Ok(Variant::from_date_f64(serial));
    }
    // A number too large for a Double is Overflow; one outside the Date range a type mismatch
    // (Excel: CDate("1e309") raises 6, CDate("1e308") 13).
    match conv_f64(&vstr(s)) {
        Ok(serial) if calcvba_runtime::coerce::is_date_serial(serial) => {
            Ok(Variant::from_date_f64(serial))
        }
        Err(error) if error.code == 6 => Err(error),
        _ => Err(LibError::type_mismatch(format!("cannot parse date `{s}`"))),
    }
}

/// Date/time recognition does not include CDate's numeric-string fallback (IsDate).
pub(crate) fn date_time_text_serial(s: &str) -> LibResult<f64> {
    date_time_text_serial_in(s, calendar::current())
}

pub(crate) fn date_time_text_serial_in(s: &str, calendar: Calendar) -> LibResult<f64> {
    date_text::date_time_text_serial(s, calendar).map_err(|error| match error {
        DateTextError::NotADate => LibError::type_mismatch(format!("cannot parse date `{s}`")),
        DateTextError::OutOfRange => LibError::invalid_call("date out of range"),
    })
}
pub fn cverr(args: &[Variant]) -> LibResult<Variant> {
    let value = need(args, 0)?;
    if value.vtype() == VarType::Error {
        return Ok(value.clone());
    }
    let code = as_i32(value)?;
    if !(0..=0xFFFF).contains(&code) {
        return Err(LibError::invalid_call(default_error_message(5)));
    }
    Ok(Variant::from_error_code(code))
}

// VBA numeric / type conversions. Each coerces its single argument to the named
// type with VBA banker's rounding and raises Overflow (6) when the rounded value is
// out of the target's range — matching `CLng`/`CInt`/etc.

/// Read a conversion argument as `f64`, parsing a numeric string (VBA `CDbl("3.5")`,
/// `CInt("&H20")`, etc.). `as_f64` alone does not parse strings — only numeric
/// Variants.
fn conv_f64(value: &Variant) -> LibResult<f64> {
    // A conversion function reads an error value as its number (`CLng(CVErr(5))` is 5).
    if let Some(code) = value
        .as_error_code()
        .filter(|_| value.vtype() == VarType::Error)
    {
        return Ok(f64::from(code));
    }
    if value.vtype() == VarType::String {
        if let Some(units) = value.borrowed_string_units()
            && let Some(number) = calcvba_runtime::coerce::plain_number_text(units)
        {
            return Ok(number);
        }
        return conv_number_text(&as_str(value)?);
    }
    as_f64(value)
}

fn conv_number_text(text: &str) -> LibResult<f64> {
    calcvba_runtime::coerce::parse_vba_number(text)
        .map_err(|error| LibError::new(error.code(), default_error_message(error.code())))
}
/// Read a conversion argument as `i64` with VBA banker's rounding, parsing a numeric
/// string first. A non-string numeric keeps its exact value via `as_i64`.
fn conv_i64(value: &Variant) -> LibResult<i64> {
    if value.vtype() == VarType::String || value.vtype() == VarType::Error {
        let d = conv_f64(value)?;
        if !d.is_finite() || d.abs() >= 9.223_372_036_854_775e18 {
            return Err(LibError::overflow("integer overflow"));
        }
        return Ok(d.round_ties_even() as i64);
    }
    as_i64(value)
}

/// A hex or octal text argument as a conversion to `target` reads it; `None` for any other
/// value (see [`calcvba_runtime::coerce::radix_text`]).
fn conv_radix(value: &Variant, target: RadixTarget) -> LibResult<Option<i64>> {
    if value.vtype() != VarType::String {
        return Ok(None);
    }
    calcvba_runtime::coerce::radix_text(&as_str(value)?, target)
        .transpose()
        .map_err(|error| LibError::new(error.code(), default_error_message(error.code())))
}

fn conv_i64_as(value: &Variant, target: RadixTarget) -> LibResult<i64> {
    match conv_radix(value, target)? {
        Some(n) => Ok(n),
        None => conv_i64(value),
    }
}

const DECIMAL96_MAX_MAGNITUDE: u128 = (1u128 << 96) - 1;

fn decimal96_from_magnitude(magnitude: u128, scale: u8, negative: bool) -> Decimal96 {
    Decimal96::from_parts(
        magnitude as u32,
        (magnitude >> 32) as u32,
        (magnitude >> 64) as u32,
        scale,
        negative && magnitude != 0,
    )
}

fn decimal96_zero() -> Decimal96 {
    Decimal96::from_parts(0, 0, 0, 0, false)
}

fn decimal96_from_i64(value: i64) -> Decimal96 {
    decimal96_from_magnitude(u128::from(value.unsigned_abs()), 0, value < 0)
}

fn decimal96_from_currency_scaled(scaled: i64) -> Decimal96 {
    decimal96_from_magnitude(u128::from(scaled.unsigned_abs()), 4, scaled < 0)
}

fn round_decimal_digits(digits: &mut Vec<u8>, discard: usize) {
    if discard == 0 {
        return;
    }
    if discard > digits.len() {
        // Every digit lies below the first dropped position (which is a zero): the value is
        // under half a unit in the last kept place, so it rounds to zero.
        digits.clear();
        return;
    }
    let keep_len = digits.len() - discard;
    let first_dropped = digits.get(keep_len).copied().unwrap_or(0);
    let rest_nonzero = digits.iter().skip(keep_len + 1).any(|d| *d != 0);
    digits.truncate(keep_len);

    let kept_last_odd = digits.last().is_some_and(|d| d % 2 == 1);
    let round_up = first_dropped > 5 || (first_dropped == 5 && (rest_nonzero || kept_last_odd));
    if !round_up {
        return;
    }

    if digits.is_empty() {
        digits.push(1);
        return;
    }
    for digit in digits.iter_mut().rev() {
        if *digit < 9 {
            *digit += 1;
            return;
        }
        *digit = 0;
    }
    digits.insert(0, 1);
}

fn decimal96_from_digits(
    mut digits: Vec<u8>,
    mut scale: usize,
    negative: bool,
) -> Option<Decimal96> {
    while digits.first() == Some(&0) {
        digits.remove(0);
    }
    if digits.is_empty() {
        return Some(decimal96_zero());
    }

    if scale > 28 {
        round_decimal_digits(&mut digits, scale - 28);
        scale = 28;
        while digits.first() == Some(&0) {
            digits.remove(0);
        }
        if digits.is_empty() {
            return Some(decimal96_zero());
        }
    }

    while scale > 0 && digits.last() == Some(&0) {
        digits.pop();
        scale -= 1;
    }

    let mut magnitude = 0u128;
    for digit in digits {
        magnitude = magnitude.checked_mul(10)?.checked_add(u128::from(digit))?;
        if magnitude > DECIMAL96_MAX_MAGNITUDE {
            return None;
        }
    }
    Some(decimal96_from_magnitude(magnitude, scale as u8, negative))
}

/// Rewrites the numeric spellings VBA's string conversions accept and the exact decimal parser
/// does not (`1D5`, `(5)`, `5-`, `- 5`) into plain `[-]digits[.digits][E[+-]digits]`.
fn canonical_decimal_text(t: &str) -> Option<String> {
    let (negative, body) =
        if let Some(inner) = t.strip_prefix('(').and_then(|r| r.strip_suffix(')')) {
            (true, inner.trim())
        } else if let Some(rest) = t.strip_suffix('-') {
            (true, rest.trim())
        } else if let Some(rest) = t.strip_suffix('+') {
            (false, rest.trim())
        } else if let Some(rest) = t.strip_prefix('-') {
            (true, rest.trim())
        } else if let Some(rest) = t.strip_prefix('+') {
            (false, rest.trim())
        } else {
            (false, t)
        };
    let body = body.replace(['d', 'D'], "E");
    let text = format!("{}{body}", if negative { "-" } else { "" });
    (text != t).then_some(text)
}

fn parse_decimal96_text(text: &str) -> Option<Decimal96> {
    let t = text.trim();
    if t.is_empty() {
        return None;
    }
    parse_decimal96_plain(t).or_else(|| {
        // Only strings the other conversions accept are rewritten.
        parse_vba_numeric_string(t)?;
        parse_decimal96_plain(&canonical_decimal_text(t)?)
    })
}

fn parse_decimal96_plain(text: &str) -> Option<Decimal96> {
    let t = text.trim();
    if t.is_empty() {
        return None;
    }
    if let Some(value) = parse_vba_prefixed_integer(t) {
        return Some(decimal96_from_i64(value));
    }

    let bytes = t.as_bytes();
    let mut pos = 0;
    let negative = match bytes.get(pos).copied() {
        Some(b'-') => {
            pos += 1;
            true
        }
        Some(b'+') => {
            pos += 1;
            false
        }
        _ => false,
    };

    let mut digits = Vec::new();
    let mut fractional_digits = 0usize;
    let mut saw_digit = false;
    let mut saw_dot = false;
    while let Some(byte) = bytes.get(pos).copied() {
        match byte {
            b'0'..=b'9' => {
                saw_digit = true;
                digits.push(byte - b'0');
                if saw_dot {
                    fractional_digits += 1;
                }
                pos += 1;
            }
            b'.' if !saw_dot => {
                saw_dot = true;
                pos += 1;
            }
            _ => break,
        }
    }
    if !saw_digit {
        return None;
    }

    let mut exponent = 0i32;
    if matches!(bytes.get(pos), Some(b'e' | b'E')) {
        pos += 1;
        let exp_negative = match bytes.get(pos).copied() {
            Some(b'-') => {
                pos += 1;
                true
            }
            Some(b'+') => {
                pos += 1;
                false
            }
            _ => false,
        };
        let exp_start = pos;
        let mut value = 0i32;
        while let Some(byte @ b'0'..=b'9') = bytes.get(pos).copied() {
            value = value.checked_mul(10)?.checked_add(i32::from(byte - b'0'))?;
            pos += 1;
        }
        if pos == exp_start {
            return None;
        }
        exponent = if exp_negative { -value } else { value };
    }
    if pos != bytes.len() {
        return None;
    }

    let scale = i64::try_from(fractional_digits).ok()? - i64::from(exponent);
    if scale < 0 {
        let zero_count = usize::try_from(-scale).ok()?;
        if zero_count > 60 {
            return None;
        }
        digits.extend(std::iter::repeat_n(0, zero_count));
        decimal96_from_digits(digits, 0, negative)
    } else {
        decimal96_from_digits(digits, usize::try_from(scale).ok()?, negative)
    }
}

fn decimal96_from_float(value: f64, significant_digits: usize) -> LibResult<Decimal96> {
    if !value.is_finite() {
        return Err(LibError::overflow("value does not fit in Decimal"));
    }
    if value == 0.0 {
        return Ok(decimal96_zero());
    }
    let precision = significant_digits - 1;
    let scientific = format!("{:.*e}", precision, value.abs());
    let (mantissa, exponent) = scientific.split_once('e').unwrap_or((&scientific, "0"));
    let exponent: i32 = exponent.parse().unwrap_or(0);
    let digits = mantissa.replace('.', "");
    let point = exponent + 1; // digits before the decimal point
    let mut text = String::new();
    if value < 0.0 {
        text.push('-');
    }
    if point <= 0 {
        text.push_str("0.");
        text.push_str(&"0".repeat((-point) as usize));
        text.push_str(&digits);
    } else if point as usize >= digits.len() {
        text.push_str(&digits);
        text.push_str(&"0".repeat(point as usize - digits.len()));
    } else {
        text.push_str(&digits[..point as usize]);
        text.push('.');
        text.push_str(&digits[point as usize..]);
    }
    if text.contains('.') {
        text.truncate(text.trim_end_matches('0').len());
    }
    parse_decimal96_text(&text).ok_or_else(|| LibError::overflow("value does not fit in Decimal"))
}

fn decimal96_from_variant(value: &Variant) -> LibResult<Decimal96> {
    match value.vtype() {
        VarType::Decimal => value
            .as_decimal96()
            .ok_or_else(|| LibError::type_mismatch("invalid Decimal variant payload")),
        VarType::String => {
            let text = as_str(value)?;
            match parse_decimal96_text(&text) {
                Some(value) => Ok(value),
                None if parse_vba_numeric_string(&text).is_some() => {
                    Err(LibError::overflow("value does not fit in Decimal"))
                }
                None => Err(LibError::type_mismatch("expected a numeric value")),
            }
        }
        VarType::Currency => Ok(decimal96_from_currency_scaled(
            value.as_currency_scaled_i64().unwrap_or(0),
        )),
        VarType::LongLong => Ok(decimal96_from_i64(value.as_i64().unwrap_or(0))),
        // CDec rounds according to the source subtype before building the Decimal.
        VarType::Single => decimal96_from_float(as_f64(value)?, 7),
        _ => decimal96_from_float(as_f64(value)?, 15),
    }
}

/// `CDbl` — to `Double` (no overflow; the full f64 range).
pub fn cdbl(args: &[Variant]) -> LibResult<Variant> {
    let arg = need(args, 0)?;
    if let Some(scaled) = arg.as_currency_scaled_i64() {
        return Ok(vf64(calcvba_runtime::coerce::currency_to_f64(scaled)));
    }
    Ok(vf64(conv_f64(arg)?))
}
/// `CSng` — to `Single`; a value outside the `Single` range overflows.
pub fn csng(args: &[Variant]) -> LibResult<Variant> {
    let arg = need(args, 0)?;
    let value = match conv_radix(arg, RadixTarget::Single)? {
        Some(n) => n as f64,
        None => conv_f64(arg)?,
    };
    let narrowed = value as f32;
    // Values just above MAX can still round to MAX. Check after rounding.
    if value.is_finite() && !narrowed.is_finite() {
        return Err(LibError::overflow("value does not fit in Single"));
    }
    Ok(Variant::from_f32(narrowed))
}
/// `CInt` — to `Integer` (banker's rounding, range −32768..32767).
pub fn cint(args: &[Variant]) -> LibResult<Variant> {
    let value = conv_i64_as(need(args, 0)?, RadixTarget::Integer)?;
    let narrowed =
        i16::try_from(value).map_err(|_| LibError::overflow("value does not fit in Integer"))?;
    Ok(Variant::from_i16(narrowed))
}
/// `CLng` — to `Long` (banker's rounding, range −2^31..2^31−1).
pub fn clng(args: &[Variant]) -> LibResult<Variant> {
    let value = conv_i64_as(need(args, 0)?, RadixTarget::Long)?;
    let narrowed =
        i32::try_from(value).map_err(|_| LibError::overflow("value does not fit in Long"))?;
    Ok(vi32(narrowed))
}
/// `CLngLng` / `CLngPtr` (on the 64-bit runtime) — to `LongLong` (banker's rounding).
pub fn clnglng(args: &[Variant]) -> LibResult<Variant> {
    let arg = need(args, 0)?;
    let overflow = || LibError::overflow("value does not fit in LongLong");
    if let Some(value) = arg.as_i64() {
        return Ok(Variant::from_i64(value));
    }
    if let Some(value) = conv_radix(arg, RadixTarget::LongLong)? {
        return Ok(Variant::from_i64(value));
    }
    let decimal = if arg.vtype() == VarType::String {
        let text = as_str(arg)?;
        let text = text.trim();
        parse_decimal96_text(text)
    } else {
        arg.as_decimal96().or_else(|| {
            arg.as_currency_scaled_i64()
                .map(decimal96_from_currency_scaled)
        })
    };
    if let Some(decimal) = decimal {
        let value = decimal
            .round_scaled_i128(0)
            .and_then(|value| i64::try_from(value).ok())
            .ok_or_else(overflow)?;
        return Ok(Variant::from_i64(value));
    }
    let rounded = conv_f64(arg)?.round_ties_even();
    // -2^63 is representable, whereas +2^63 (also i64::MAX as Double) overflows.
    if !rounded.is_finite()
        || !(-9_223_372_036_854_775_808.0..9_223_372_036_854_775_808.0).contains(&rounded)
    {
        return Err(overflow());
    }
    Ok(Variant::from_i64(rounded as i64))
}
/// `CByte` — to `Byte` (banker's rounding, range 0..255).
pub fn cbyte(args: &[Variant]) -> LibResult<Variant> {
    let arg = need(args, 0)?;
    // `CByte(True)` is 255 (True's low byte).
    if arg.vtype() == VarType::Boolean {
        return Ok(Variant::from_u8(if arg.as_bool().unwrap_or(false) {
            255
        } else {
            0
        }));
    }
    let value = conv_i64_as(arg, RadixTarget::Integer)?;
    let narrowed =
        u8::try_from(value).map_err(|_| LibError::overflow("value does not fit in Byte"))?;
    Ok(Variant::from_u8(narrowed))
}
/// `CBool` — to `Boolean` (0 → False, any non-zero → True; `"True"`/`"False"` too).
pub fn cbool(args: &[Variant]) -> LibResult<Variant> {
    let value = need(args, 0)?;
    if value.vtype() == VarType::String {
        // The `"True"`/`"False"` literals share one recognizer with the implicit Boolean
        // Let-coercion (`arith::coerce_numeric`) so explicit `CBool` and implicit assignment
        // agree; any other string falls through to the numeric path (non-zero → True).
        if let Some(b) = calcvba_runtime::coerce::parse_bool_text(&as_str(value)?) {
            return Ok(vbool(b));
        }
        // Excel: CBool(vbNullString) is 5; CBool("") and CBool(" ") are 13.
        if value.raw_bstr_ptr().is_null() {
            return Err(LibError::invalid_call(default_error_message(5)));
        }
    }
    let x = conv_f64(value)?;
    // Excel: a NaN is Overflow (typed-shape.7551).
    if x.is_nan() {
        return Err(LibError::overflow("CBool"));
    }
    Ok(vbool(x != 0.0))
}
/// `CCur` — to `Currency` (a fixed 4-decimal scaled i64); out of range overflows.
pub fn ccur(args: &[Variant]) -> LibResult<Variant> {
    let arg = need(args, 0)?;
    let overflow = || LibError::overflow("value does not fit in Currency");
    // Exact sources keep every digit; a Double converts from its exact binary value.
    let scaled = match arg.vtype() {
        VarType::Currency => arg.as_currency_scaled_i64(),
        VarType::String => Some(
            calcvba_runtime::coerce::currency_scaled_from_text(&as_str(arg)?).map_err(|error| {
                LibError::new(error.code(), default_error_message(error.code()))
            })?,
        ),
        VarType::Decimal => arg
            .as_decimal96()
            .and_then(|d| d.round_scaled_i128(4))
            .and_then(|n| i64::try_from(n).ok()),
        // A LongLong scales in 64 bits and wraps (Excel: CCur(2^63-1) is -1@).
        VarType::LongLong => arg
            .as_i64()
            .map(|n| n.wrapping_mul(calcvba_runtime::CurrencyValue::SCALE)),
        _ => calcvba_runtime::coerce::currency_scaled_from_f64(conv_f64(arg)?),
    };
    Ok(Variant::from_currency_scaled_i64(
        scaled.ok_or_else(overflow)?,
    ))
}
/// `CDec` — to a Variant carrying the Decimal subtype.
pub fn cdec(args: &[Variant]) -> LibResult<Variant> {
    let value = decimal96_from_variant(need(args, 0)?)?;
    Ok(Variant::from_decimal96(value))
}
/// `CVar` — to `Variant`: the value unchanged (everything is already a Variant).
pub fn cvar(args: &[Variant]) -> LibResult<Variant> {
    Ok(need(args, 0)?.clone())
}

// ── Random ───────────────────────────────────────────────────────────────────
//
// VBA's `Rnd` is the VB6/VBA 24-bit linear-congruential generator:
//   x = (x * 0x43FD43FD + 0xC39EC3) mod 2^24,  result = x / 2^24  (as Single).
// `Rnd(0)` repeats the last number; `Rnd(n<0)` reseeds deterministically from
// the Single bit-pattern of `n`; `Randomize [n]` reseeds the high word from the
// Double bit-pattern. State is the 24-bit value in `LibContext::rng_state`.

const RND_MULT: u64 = 0x43FD_43FD;
const RND_INC: u64 = 0x00C3_9EC3;
const RND_MASK: u64 = 0x00FF_FFFF; // 2^24 - 1
const RND_SCALE: f64 = 16_777_216.0; // 2^24

fn rng_step(ctx: &mut LibContext) -> f64 {
    ctx.rng_state = ctx.rng_state.wrapping_mul(RND_MULT).wrapping_add(RND_INC) & RND_MASK;
    ctx.rng_state as f64 / RND_SCALE
}

fn rnd_negative_seed(value: f64) -> u64 {
    let bits = u64::from((value as f32).to_bits());
    ((bits & RND_MASK) + ((bits >> 24) & 0xFF)) & RND_MASK
}

/// `Randomize` XORs the two 16-bit halves of the Double's high 32-bit word.
/// They replace the middle two bytes of the 24-bit state.
fn randomize_seed_word(value: f64) -> u64 {
    let bits = value.to_bits();
    ((bits >> 32) ^ (bits >> 48)) & 0xFFFF
}

/// An optional numeric argument, treating an `Empty` placeholder as omitted.
fn numeric_arg(args: &[Variant], index: usize) -> Option<&Variant> {
    opt(args, index).filter(|v| !matches!(v.vtype(), VarType::Empty) && !missing_sentinel(v))
}

/// `Rnd()`: the next number of the sequence.
pub fn next_random(ctx: &mut LibContext) -> f32 {
    rng_step(ctx) as f32
}

pub fn rnd(args: &[Variant], ctx: &mut LibContext) -> LibResult<Variant> {
    let value = match opt(args, 0) {
        Some(v) => as_f64(v)?,
        None => 1.0, // omitted ⇒ next in sequence
    };
    // The argument is a Single: a Double past its range is Overflow (maths-edges.1655).
    if value.is_finite() && (value as f32).is_infinite() {
        return Err(LibError::overflow("Rnd"));
    }
    let result = if value == 0.0 {
        // Rnd(0): return the most recently generated number, unchanged.
        ctx.rng_state as f64 / RND_SCALE
    } else if value < 0.0 {
        // Rnd(n<0): deterministic reseed from the Single bit pattern of n.
        ctx.rng_state = rnd_negative_seed(value);
        rng_step(ctx)
    } else {
        rng_step(ctx)
    };
    Ok(Variant::from_f32(result as f32))
}

pub fn randomize(args: &[Variant], ctx: &mut LibContext) -> LibResult<Variant> {
    // The caller supplies the host timer when the source argument is omitted, before
    // borrowing the contextual state. Explicit Empty coerces to zero.
    let seed = randomize_seed_word(as_f64(need(args, 0)?)?);
    // VBA replaces the high 16 bits of the 24-bit state, preserving the low byte.
    ctx.rng_state = ((ctx.rng_state & 0xFF) | ((seed & 0xFFFF) << 8)) & RND_MASK;
    Ok(vunit())
}

// ── Financial ──────────────────────────────────────────────────────────────────

fn opt_f64(args: &[Variant], index: usize, default: f64) -> LibResult<f64> {
    match arg_present(args, index) {
        Some(v) => as_f64(v),
        None => Ok(default),
    }
}

/// The `due` / `type` argument: any non-zero value means payments at the start of the period.
fn due_flag(args: &[Variant], index: usize) -> LibResult<f64> {
    Ok(if opt_f64(args, index, 0.0)? != 0.0 {
        1.0
    } else {
        0.0
    })
}

/// A financial result; a value that is not a finite number is "Invalid procedure call".
fn finite_result(x: f64) -> LibResult<Variant> {
    if x.is_finite() {
        Ok(vf64(x))
    } else {
        Err(LibError::invalid_call("financial result is not a number"))
    }
}

fn cashflows(v: &Variant) -> LibResult<Vec<f64>> {
    match v.as_safearray() {
        Some(arr) => arr
            .variant_elements()
            .unwrap_or_default()
            .iter()
            .map(as_f64)
            .collect(),
        None => Err(LibError::type_mismatch("expected cash-flow array")),
    }
}

/// The shape of Excel's annuity formulas, fitted to every measured FV/PV/Pmt/IPmt/PPmt case
/// (P_FV, P_PV, P_Pmt, P_IPmt, P_PPmt): `g = (1 + i)^n` is VBA's `^`; the begin/end factor
/// `1 + i*t` is rounded to a Double; everything else is evaluated in x87 extended precision and
/// rounded to Double once, at the end. `IPmt`/`PPmt` call the Double-valued payment and balance
/// functions and combine them. An exact-zero extended result takes the plain Double evaluation,
/// because [`X80`] has no signed zero (Excel's `FV` of nper 0 is +0, `PV`'s is -0).
fn annuity_terms(i: f64, n: f64, t: f64) -> (f64, f64) {
    (pow(1.0 + i, n), 1.0 + i * t)
}

fn ext_result(value: X80) -> Option<f64> {
    if value.mant == 0 {
        None
    } else {
        value.to_f64()
    }
}

impl X80 {
    fn negated(self) -> X80 {
        X80 {
            neg: !self.neg && self.mant != 0,
            ..self
        }
    }
}

/// Future value of `pv` plus `nper` payments `pmt` at periodic rate `i`
/// (`t` = 0 ordinary / end-of-period, 1 annuity-due / begin-of-period). Shared by
/// `FV` and the `IPmt`/`PPmt` balance computation.
fn fv_value(i: f64, n: f64, pmt: f64, pv: f64, t: f64) -> f64 {
    if i == 0.0 {
        return -(pv + pmt * n);
    }
    let (g, f) = annuity_terms(i, n, t);
    if [i, n, pmt, pv, g, f].iter().all(|v| v.is_finite()) {
        let x = X80::of;
        let growth = x(g);
        let balance = x(pv).mul(growth);
        let payments = x(pmt).mul(x(f)).mul(growth.sub(x(1.0))).div(x(i));
        if let Some(v) = ext_result(balance.negated().sub(payments)) {
            return v;
        }
    }
    -(pv * g) - pmt * f * (g - 1.0) / i
}

/// Periodic payment for present value `pv` reaching future value `fv` over `nper`
/// periods at rate `i` (`t` as in [`fv_value`]). Shared by `Pmt` and `IPmt`/`PPmt`.
fn pmt_value(i: f64, n: f64, pv: f64, fv: f64, t: f64) -> f64 {
    if i == 0.0 {
        return -(pv + fv) / n;
    }
    let (g, f) = annuity_terms(i, n, t);
    if [i, n, pv, fv, g, f].iter().all(|v| v.is_finite()) && g != 1.0 {
        let x = X80::of;
        let growth = x(g);
        let numerator = x(fv).add(x(pv).mul(growth));
        let divisor = x(f).mul(growth.sub(x(1.0))).div(x(i));
        if divisor.mant != 0
            && let Some(v) = ext_result(numerator.negated().div(divisor))
        {
            return v;
        }
    }
    -(fv + pv * g) / ((1.0 + i * t) * (g - 1.0) / i)
}

/// The interest portion of the `per`-th payment (the basis for `IPmt`/`PPmt`). The
/// interest is the balance carried into the period times the rate; for an annuity
/// due (`t = 1`) the first period carries no interest and later periods discount by
/// one period — the numpy-financial/Excel convention, live-verified against VBA
/// (`IPmt(0.1/12, 2, 36, 10000, 0, 1) = -80.6667`).
fn ipmt_value(rate: f64, per: f64, nper: f64, pv: f64, fv: f64, t: f64) -> f64 {
    let pmt = pmt_value(rate, nper, pv, fv, t);
    let balance = fv_value(rate, per - 1.0, pmt, pv, t);
    let mut interest = balance * rate;
    if t == 1.0 && per == 1.0 {
        return 0.0;
    }
    if balance.is_finite() && rate.is_finite() {
        let x = X80::of;
        let mut ext = x(balance).mul(x(rate));
        if t == 1.0 && (1.0 + rate) != 0.0 {
            ext = ext.div(x(1.0).add(x(rate)));
        }
        if let Some(v) = ext_result(ext) {
            return v;
        }
    }
    if t == 1.0 {
        interest /= 1.0 + rate;
    }
    interest
}

pub fn fv(args: &[Variant]) -> LibResult<Variant> {
    let (i, n, pmt) = (
        as_f64(need(args, 0)?)?,
        as_f64(need(args, 1)?)?,
        as_f64(need(args, 2)?)?,
    );
    let pv = opt_f64(args, 3, 0.0)?;
    let t = due_flag(args, 4)?;
    finite_result(fv_value(i, n, pmt, pv, t))
}

pub fn pv(args: &[Variant]) -> LibResult<Variant> {
    let (i, n, pmt) = (
        as_f64(need(args, 0)?)?,
        as_f64(need(args, 1)?)?,
        as_f64(need(args, 2)?)?,
    );
    let fv = opt_f64(args, 3, 0.0)?;
    let t = due_flag(args, 4)?;
    if i == 0.0 {
        return finite_result(-(fv + pmt * n));
    }
    let (g, f) = annuity_terms(i, n, t);
    if g == 0.0 {
        return Err(LibError::new(11, "Division by zero"));
    }
    if [i, n, pmt, fv, g, f].iter().all(|v| v.is_finite()) {
        let x = X80::of;
        let growth = x(g);
        let payments = x(pmt).mul(x(f)).mul(growth.sub(x(1.0))).div(x(i));
        if let Some(v) = ext_result(x(fv).add(payments).negated().div(growth)) {
            return finite_result(v);
        }
    }
    finite_result(-(fv + pmt * f * (g - 1.0) / i) / g)
}

pub fn pmt(args: &[Variant]) -> LibResult<Variant> {
    let (i, n, pv) = (
        as_f64(need(args, 0)?)?,
        as_f64(need(args, 1)?)?,
        as_f64(need(args, 2)?)?,
    );
    let fv = opt_f64(args, 3, 0.0)?;
    let t = due_flag(args, 4)?;
    if n == 0.0 {
        return Err(LibError::invalid_call("Pmt requires nper <> 0"));
    }
    finite_result(pmt_value(i, n, pv, fv, t))
}

pub fn ipmt(args: &[Variant]) -> LibResult<Variant> {
    let rate = as_f64(need(args, 0)?)?;
    let per = as_f64(need(args, 1)?)?;
    let nper = as_f64(need(args, 2)?)?;
    let pv = as_f64(need(args, 3)?)?;
    let fv = opt_f64(args, 4, 0.0)?;
    let t = due_flag(args, 5)?;
    if nper <= 0.0 || per < 1.0 || per > nper {
        return Err(LibError::invalid_call("IPmt period out of range"));
    }
    finite_result(ipmt_value(rate, per, nper, pv, fv, t))
}

pub fn ppmt(args: &[Variant]) -> LibResult<Variant> {
    let rate = as_f64(need(args, 0)?)?;
    let per = as_f64(need(args, 1)?)?;
    let nper = as_f64(need(args, 2)?)?;
    let pv = as_f64(need(args, 3)?)?;
    let fv = opt_f64(args, 4, 0.0)?;
    let t = due_flag(args, 5)?;
    if nper <= 0.0 || per < 1.0 || per > nper {
        return Err(LibError::invalid_call("PPmt period out of range"));
    }
    let payment = pmt_value(rate, nper, pv, fv, t);
    finite_result(payment - ipmt_value(rate, per, nper, pv, fv, t))
}

pub fn sln(args: &[Variant]) -> LibResult<Variant> {
    let cost = as_f64(need(args, 0)?)?;
    let salvage = as_f64(need(args, 1)?)?;
    let life = as_f64(need(args, 2)?)?;
    if life == 0.0 {
        return Err(LibError::invalid_call("SLN requires life <> 0"));
    }
    let depreciation = (cost - salvage) / life;
    if depreciation.is_infinite() {
        return Err(LibError::overflow("SLN"));
    }
    finite_result(depreciation)
}

pub fn syd(args: &[Variant]) -> LibResult<Variant> {
    let cost = as_f64(need(args, 0)?)?;
    let salvage = as_f64(need(args, 1)?)?;
    let life = as_f64(need(args, 2)?)?;
    let period = as_f64(need(args, 3)?)?;
    if salvage < 0.0 {
        return Err(LibError::invalid_call("SYD salvage must be non-negative"));
    }
    if life <= 0.0 || period <= 0.0 || period > life {
        return Err(LibError::invalid_call("SYD period out of range"));
    }
    finite_result((cost - salvage) * (life - period + 1.0) * 2.0 / (life * (life + 1.0)))
}

/// `DDB(cost, salvage, life, period, [factor = 2])` → double-declining-balance
/// depreciation for `period`. Compute the period's payment and subtract any
/// excess depreciation beyond salvage, in the order measured by `P_DDB`.
pub fn ddb(args: &[Variant]) -> LibResult<Variant> {
    let cost = as_f64(need(args, 0)?)?;
    let salvage = as_f64(need(args, 1)?)?;
    let life = as_f64(need(args, 2)?)?;
    let period = as_f64(need(args, 3)?)?;
    let factor = opt_f64(args, 4, 2.0)?;
    if salvage < 0.0 || period <= 0.0 || period > life || factor <= 0.0 {
        return Err(LibError::invalid_call("DDB argument out of range"));
    }
    if cost <= 0.0 {
        return Ok(vf64(0.0));
    }
    if life < 2.0 || (life == 2.0 && period <= 1.0) {
        return Ok(vf64(cost - salvage));
    }
    if life == 2.0 {
        return Ok(vf64(0.0));
    }
    if period <= 1.0 {
        return Ok(vf64((cost * factor / life).min(cost - salvage)));
    }
    let rate = (life - factor) / life;
    // Excel rounds the powers to Double, then evaluates each payment/total
    // expression in extended precision before storing it as a Double.
    let x = X80::of;
    let growth = pow(rate, period - 1.0);
    let end = pow(rate, period);
    if !growth.is_finite() || !end.is_finite() {
        return Err(LibError::overflow("DDB power is not finite"));
    }
    let payment = x(factor)
        .mul(x(cost))
        .div(x(life))
        .mul(x(growth))
        .to_f64()
        .ok_or_else(|| LibError::overflow("DDB"))?;
    let total = x(cost)
        .mul(x(1.0).sub(x(end)))
        .to_f64()
        .ok_or_else(|| LibError::overflow("DDB"))?;
    let excess = total - cost + salvage;
    let depreciation = payment - excess.max(0.0);
    finite_result(depreciation.max(0.0))
}

pub fn nper(args: &[Variant]) -> LibResult<Variant> {
    let (i, pmt, pv) = (
        as_f64(need(args, 0)?)?,
        as_f64(need(args, 1)?)?,
        as_f64(need(args, 2)?)?,
    );
    let fv = opt_f64(args, 3, 0.0)?;
    let t = due_flag(args, 4)?;
    if i <= -1.0 || (i == 0.0 && pmt == 0.0) {
        return Err(LibError::invalid_call("NPer argument out of range"));
    }
    if i == 0.0 {
        return finite_result(-(pv + fv) / pmt);
    }
    let payment = if t != 0.0 {
        pmt * (1.0 + i) / i
    } else {
        pmt / i
    };
    let (mut future, mut present) = (-fv + payment, pv + payment);
    if future < 0.0 && present < 0.0 {
        future = -future;
        present = -present;
    } else if future <= 0.0 || present <= 0.0 {
        return Err(LibError::invalid_call("NPer logarithm out of range"));
    }
    // Separate logarithms preserve Excel's rounding, including its cancellation
    // at tiny rates (P_NPer.13). ln(future/present) gives a different answer.
    finite_result((ln(future) - ln(present)) / ln(1.0 + i))
}

pub fn npv(args: &[Variant]) -> LibResult<Variant> {
    let rate = as_f64(need(args, 0)?)?;
    if rate == -1.0 {
        return Err(LibError::invalid_call("NPV requires rate <> -1"));
    }
    let array = need(args, 1)?;
    if array.vtype() == VarType::ArrayVariant && array.as_safearray().is_none() {
        return Err(LibError::invalid_call("NPV requires an allocated array"));
    }
    let flows = cashflows(array)?;
    let x = X80::of;
    let rate = x(rate);
    let (mut denominator, mut acc) = (x(1.0), x(0.0));
    // Excel retains the denominator and sum in extended precision. Its ordered
    // denominator update also differs from multiplication by (1 + rate) near -1.
    for cf in flows {
        denominator = denominator.add(denominator.mul(rate));
        acc = acc.add(x(cf).div(denominator));
    }
    acc.to_f64()
        .map(vf64)
        .ok_or_else(|| LibError::overflow("NPV total"))
}

pub fn irr(args: &[Variant]) -> LibResult<Variant> {
    let no_root = || LibError::invalid_call("IRR failed to converge");
    let array = need(args, 0)?;
    if array.vtype() == VarType::ArrayVariant && array.as_safearray().is_none() {
        return Err(no_root());
    }
    let flows = cashflows(array)?;
    // A rate exists only when the flows change sign.
    if !flows.iter().any(|c| *c > 0.0) || !flows.iter().any(|c| *c < 0.0) {
        return Err(LibError::invalid_call(
            "IRR requires positive and negative flows",
        ));
    }
    // Evaluate each discounted payment in order. The polynomial has the same
    // roots, but Newton's method on it chooses different roots and accepts
    // cases for which Excel reports error 5 (P_IRR.3/.10/.13/.14/.21).
    let npv = |rate: f64| -> LibResult<f64> {
        if rate <= -1.0 || !rate.is_finite() {
            return Err(no_root());
        }
        // VBA keeps the running discount factor and sum in x87 extended precision.
        // Rounding each payment to Double loses the captured IRR.1/.11/.15/.19 bits.
        let x = X80::of;
        let (mut denominator, mut total) = (x(1.0), x(0.0));
        for flow in &flows {
            denominator = denominator.add(denominator.mul(x(rate)));
            total = total.add(x(*flow).div(denominator));
        }
        total.to_f64().ok_or_else(no_root)
    };
    let tolerance = flows.iter().map(|v| v.abs()).fold(0.0, f64::max) * 1e-9;
    let mut rate0 = opt_f64(args, 1, 0.1)?;
    let mut value0 = npv(rate0)?;
    if value0.abs() < tolerance {
        return Ok(vf64(rate0));
    }
    let mut rate1 = rate0 + if value0 > 0.0 { 1e-5 } else { -1e-5 };
    let mut value1 = npv(rate1)?;
    for _ in 0..40 {
        if value0 == value1 {
            rate0 += if rate1 > rate0 { -1e-5 } else { 1e-5 };
            value0 = npv(rate0)?;
            if value0 == value1 {
                return Err(no_root());
            }
        }
        rate0 = rate1 - (rate1 - rate0) * value1 / (value1 - value0);
        value0 = npv(rate0)?;
        if value0.abs() < tolerance && (rate0 - rate1).abs() < 1e-7 {
            return Ok(vf64(rate0));
        }
        std::mem::swap(&mut rate0, &mut rate1);
        std::mem::swap(&mut value0, &mut value1);
    }
    Err(no_root())
}

pub fn mirr(args: &[Variant]) -> LibResult<Variant> {
    let invalid = || LibError::invalid_call("MIRR argument out of range");
    let array = need(args, 0)?;
    if array.vtype() == VarType::ArrayVariant && array.as_safearray().is_none() {
        return Err(invalid());
    }
    let flows = cashflows(array)?;
    let finance = as_f64(need(args, 1)?)?;
    let reinvest = as_f64(need(args, 2)?)?;
    let n = flows.len() as f64;
    if finance == -1.0 || reinvest == -1.0 || n <= 1.0 {
        return Err(invalid());
    }
    let present_value = |rate: f64, positive: bool| {
        let (mut denominator, mut total) = (1.0, 0.0);
        for flow in &flows {
            denominator += denominator * rate;
            if if positive { *flow > 0.0 } else { *flow < 0.0 } {
                total += flow / denominator;
            }
        }
        total
    };
    let negative = present_value(finance, false);
    if negative == 0.0 {
        return Err(LibError::new(11, "MIRR has no negative cash flow"));
    }
    let positive = present_value(reinvest, true);
    let growth = -positive * pow(reinvest + 1.0, n) / (negative * (finance + 1.0));
    if growth < 0.0 {
        return Err(invalid());
    }
    finite_result(pow(growth, 1.0 / (n - 1.0)) - 1.0)
}

/// An x87 80-bit extended value: a 64-bit significand rounded to nearest-even after every
/// operation, `mant * 2^exp` with bit 63 of `mant` set (or `mant == 0` for zero). VBA's `Rate`
/// evaluates its function and its secant step in this precision and rounds to Double only where
/// it stores a variable; Double-only or exact arithmetic each leave one-ulp differences in
/// RateShape (`lin_fv1.5`, `lin_fv2`, `far_n1_12`, `a360_g*`, ...). Finite values only; the
/// exponent is unbounded here, and range is checked when a value is stored as a Double.
#[derive(Clone, Copy)]
struct X80 {
    neg: bool,
    mant: u64,
    exp: i32,
}

impl X80 {
    /// Round `mant * 2^exp` to 64 significant bits (nearest, ties to even). Callers keep at
    /// least two bits below the last one and fold what they discard into the last bit (sticky).
    /// A value but zero has its top bit set.
    fn new(neg: bool, mant: u128, exp: i32) -> X80 {
        if mant == 0 {
            return X80 {
                neg: false,
                mant: 0,
                exp: 0,
            };
        }
        let zeros = mant.leading_zeros();
        let mant = mant << zeros;
        let (high, low) = ((mant >> 64) as u64, mant as u64);
        Self::rounded(neg, high, low, exp + 64 - zeros as i32)
    }

    /// `(high + low * 2^-64) * 2^exp` rounded; `high` has its top bit set.
    fn rounded(neg: bool, high: u64, low: u64, exp: i32) -> X80 {
        let up = low > 1 << 63 || (low == 1 << 63 && high & 1 == 1);
        let (mant, over) = high.overflowing_add(u64::from(up));
        X80 {
            neg,
            mant: if over { 1 << 63 } else { mant },
            exp: exp + i32::from(over),
        }
    }

    /// A finite Double, exactly.
    fn of(x: f64) -> X80 {
        let bits = x.to_bits();
        let neg = bits >> 63 != 0;
        let biased = ((bits >> 52) & 0x7ff) as i32;
        let frac = bits & ((1u64 << 52) - 1);
        let (m, e) = if biased == 0 {
            (frac, -1074)
        } else {
            (frac | (1u64 << 52), biased - 1075)
        };
        X80::new(neg, u128::from(m), e)
    }

    fn mul(self, o: X80) -> X80 {
        X80::new(
            self.neg != o.neg,
            u128::from(self.mant) * u128::from(o.mant),
            self.exp + o.exp,
        )
    }

    /// `o` must be non-zero.
    fn div(self, o: X80) -> X80 {
        if self.mant == 0 {
            return self;
        }
        // Both have their top bit set, so this quotient has 64 bits, the top one set.
        let shift = 63 + u32::from(self.mant < o.mant);
        let n = u128::from(self.mant) << shift;
        let q = (n / u128::from(o.mant)) as u64;
        let r = (n as u64).wrapping_sub(q.wrapping_mul(o.mant));
        // The fraction the remainder leaves, to below, at or above a half.
        let low = match (o.mant - r).cmp(&r) {
            std::cmp::Ordering::Greater => 0,
            std::cmp::Ordering::Equal => 1 << 63,
            std::cmp::Ordering::Less => u64::MAX,
        };
        Self::rounded(self.neg != o.neg, q, low, self.exp - o.exp - shift as i32)
    }

    fn add(self, o: X80) -> X80 {
        if o.mant == 0 {
            return self;
        }
        if self.mant == 0 {
            return o;
        }
        let (big, small) = if (self.exp, self.mant) >= (o.exp, o.mant) {
            (self, o)
        } else {
            (o, self)
        };
        // 62 guard bits, with the bits shifted out of the smaller operand kept as a sticky bit.
        let a = u128::from(big.mant) << 62;
        let b = u128::from(small.mant) << 62;
        let d = (big.exp - small.exp) as u32;
        let b = if d >= 126 {
            1
        } else {
            (b >> d) | u128::from(b & ((1u128 << d) - 1) != 0)
        };
        let m = if big.neg == small.neg { a + b } else { a - b };
        X80::new(big.neg, m, big.exp - 62)
    }

    fn sub(self, o: X80) -> X80 {
        self.add(X80 { neg: !o.neg, ..o })
    }

    /// The value stored as a Double; `None` when it overflows the Double range.
    fn to_f64(self) -> Option<f64> {
        let sign = u64::from(self.neg) << 63;
        if self.mant == 0 {
            return Some(f64::from_bits(sign));
        }
        if self.exp + 63 >= -1022 {
            let (mut m, mut top) = (self.mant >> 11, self.exp + 63);
            let rest = self.mant & 0x7ff;
            if rest > 0x400 || (rest == 0x400 && m & 1 == 1) {
                m += 1;
                if m == 1 << 53 {
                    m >>= 1;
                    top += 1;
                }
            }
            if top > 1023 {
                return None;
            }
            let biased = (top + 1023) as u64;
            Some(f64::from_bits(
                sign | (biased << 52) | (m & ((1u64 << 52) - 1)),
            ))
        } else {
            // Subnormal: round to a multiple of 2^-1074.
            let s = (-(self.exp + 1074)) as u32;
            if s >= 66 {
                return Some(f64::from_bits(sign));
            }
            let mant = u128::from(self.mant);
            let mut m = mant >> s;
            let rem = mant & ((1u128 << s) - 1);
            let half = 1u128 << (s - 1);
            if rem > half || (rem == half && m & 1 == 1) {
                m += 1;
            }
            Some(f64::from_bits(sign | m as u64))
        }
    }
}

/// A double-double value `hi + lo`, for a `pow` accurate well past Double precision.
#[derive(Clone, Copy)]
struct Dd(f64, f64);

fn quick_two_sum(a: f64, b: f64) -> Dd {
    let s = a + b;
    Dd(s, b - (s - a))
}

fn two_sum(a: f64, b: f64) -> Dd {
    let s = a + b;
    let bb = s - a;
    Dd(s, (a - (s - bb)) + (b - bb))
}

impl Dd {
    fn add(self, o: Dd) -> Dd {
        let Dd(s, e) = two_sum(self.0, o.0);
        let Dd(t, f) = two_sum(self.1, o.1);
        let Dd(s, e) = quick_two_sum(s, e + t);
        quick_two_sum(s, e + f)
    }

    fn mul(self, o: Dd) -> Dd {
        let p = self.0 * o.0;
        let e = self.0.mul_add(o.0, -p);
        quick_two_sum(p, e + (self.0 * o.1 + self.1 * o.0))
    }

    fn div_f64(self, d: f64) -> Dd {
        let q = self.0 / d;
        let p = q * d;
        let e = q.mul_add(d, -p);
        quick_two_sum(q, (self.0 - p - e + self.1) / d)
    }

    fn scale(self, k: i32) -> Dd {
        // 2^k in two factors so neither overflows on the way to a representable result.
        let a = 2f64.powi(k / 2);
        let b = 2f64.powi(k - k / 2);
        Dd(self.0 * a * b, self.1 * a * b)
    }
}

/// `exp(a)` in double-double: `a = k ln 2 + r`, `expm1(r / 2^10)` by Taylor series, doubled
/// back with `expm1(2x) = expm1(x) (expm1(x) + 2)`, then scaled by `2^k`.
fn exp_dd(a: Dd) -> Dd {
    const LN2: Dd = Dd(std::f64::consts::LN_2, 2.319_046_813_846_299_6e-17);
    if a.0 > 709.8 {
        return Dd(f64::INFINITY, 0.0);
    }
    if a.0 < -745.2 {
        return Dd(0.0, 0.0);
    }
    let k = (a.0 / LN2.0).round();
    let r = a.add(Dd(-k, 0.0).mul(LN2));
    let s = Dd(r.0 / 1024.0, r.1 / 1024.0);
    let (mut term, mut sum) = (s, s);
    for i in 2..=12 {
        term = term.mul(s).div_f64(f64::from(i));
        sum = sum.add(term);
    }
    for _ in 0..10 {
        sum = sum.mul(sum.add(Dd(2.0, 0.0)));
    }
    sum.add(Dd(1.0, 0.0)).scale(k as i32)
}

/// `ln(x)` for finite `x > 0` in double-double: two Newton steps `y += x e^-y - 1`.
fn ln_dd(x: f64) -> Dd {
    let mut y = Dd(x.ln(), 0.0);
    for _ in 0..2 {
        let t = exp_dd(Dd(-y.0, -y.1)).mul(Dd(x, 0.0));
        y = y.add(t.add(Dd(-1.0, 0.0)));
    }
    y
}

const ROUNDED_INTEGER_POWER_MAX: f64 = 1_048_576.0;

/// `base ^ n` rounded once to Double (RateShape `a3exact` needs the correctly rounded
/// `1.0968289920724807 ^ 3`, which a libm `pow` misses by one ulp). Whole `n` up to 2^20 by
/// binary powering, otherwise `exp(n ln base)`, both in double-double.
fn pow_rounded(base: f64, n: f64) -> f64 {
    if n == 0.0 || base == 1.0 {
        return 1.0;
    }
    if base == 0.0 {
        return if n > 0.0 { 0.0 } else { f64::INFINITY };
    }
    let whole = n.fract() == 0.0;
    if base < 0.0 && !whole {
        return f64::NAN;
    }
    let odd = whole && n.abs() < 9.007_199_254_740_992e15 && (n % 2.0).abs() == 1.0;
    let sign = if base < 0.0 && odd { -1.0 } else { 1.0 };
    let b = base.abs();
    let v = if whole && (1.0..=ROUNDED_INTEGER_POWER_MAX).contains(&n) {
        let mut k = n as u32;
        let mut x = Dd(b, 0.0);
        let mut acc = Dd(1.0, 0.0);
        loop {
            if k & 1 == 1 {
                acc = acc.mul(x);
            }
            k >>= 1;
            if k == 0 || !acc.0.is_finite() {
                break;
            }
            x = x.mul(x);
        }
        acc
    } else {
        let l = ln_dd(b);
        let p = Dd(n, 0.0).mul(l);
        exp_dd(p)
    };
    if !v.0.is_finite() {
        return f64::INFINITY * sign;
    }
    sign * (v.0 + v.1)
}

/// `Rate`'s function of the rate `r`, `pv (1+r)^n + pmt (1+r type) ((1+r)^n - 1) / r + fv`,
/// as VBA evaluates it: `1+r` and `(1+r)^n` stored as Doubles, the rest in x87 extended
/// precision, the result stored as a Double. `(1+r)^n` or the result overflowing is error 6
/// (RateShape `a360_far_g10`, `a360_far_g50`); a NaN (a negative base) is error 5.
fn rate_eval(r: f64, nper: f64, pmt: f64, pv: f64, fv: f64, due: bool) -> LibResult<f64> {
    let overflow = || LibError::overflow("Rate");
    let x = X80::of;
    if !r.is_finite() {
        return Err(overflow());
    }
    let v = if r == 0.0 {
        x(pv).add(x(pmt).mul(x(nper))).add(x(fv))
    } else {
        let base = x(r).add(x(1.0)).to_f64().ok_or_else(overflow)?;
        let growth = pow_rounded(base, nper);
        if growth.is_nan() {
            return Err(LibError::invalid_call("Rate failed to converge"));
        }
        if growth.is_infinite() {
            return Err(overflow());
        }
        let g = x(growth);
        let t2 = if due { x(base) } else { x(1.0) };
        let annuity = x(pmt).mul(t2).mul(g.sub(x(1.0))).div(x(r));
        x(pv).mul(g).add(annuity).add(x(fv))
    };
    v.to_f64().ok_or_else(overflow)
}

/// `Rate(nper, pmt, pv, [fv], [type], [guess])`, VBA's secant iteration, pinned bit for bit by
/// `conformance/excel-measurements/rate-shape` (dc-bjt7v):
/// - The second point is `guess / 2` when `f(guess) > 0`, else `guess * 2`. Plain Newton would
///   solve the linear `Rate(1, 0, -1, 20)` exactly; Excel's 18.9999999999997 from guess 0.1 is
///   this one secant step from (0.1, 0.05).
/// - Each step is `r1 - (r1 - r0) f1 / (f1 - f0)` in extended precision, stored as a Double.
/// - It stops when `|f| < 1e-7` (the `lin_fv*`, `far_n1_*` residuals; 1e-6 or 1e-8 miss lines).
/// - When the two latest `f` are equal (guess 0: both points are 0) the older point moves
///   by 1e-5 away from the newer one (`lin19_g0`; 1e-4 and 1e-6 miss); still equal is error 5.
/// - At most 40 steps (`a360_g0` takes 35; 100 would let `noroot`/`zero_rate` converge), then
///   error 5, which is also how an exact root of 0 ends (`zero_rate`, `a5mixed`).
pub fn rate(args: &[Variant]) -> LibResult<Variant> {
    const TOLERANCE: f64 = 1e-7;
    const NUDGE: f64 = 1e-5;
    const MAX_STEPS: usize = 40;
    let nper = as_f64(need(args, 0)?)?;
    let pmt = as_f64(need(args, 1)?)?;
    let pv = as_f64(need(args, 2)?)?;
    let fv = opt_f64(args, 3, 0.0)?;
    let due = due_flag(args, 4)? != 0.0;
    if nper <= 0.0 {
        return Err(LibError::invalid_call("Rate requires nper > 0"));
    }
    let no_root = || LibError::invalid_call("Rate failed to converge");
    let f = |r: f64| rate_eval(r, nper, pmt, pv, fv, due);
    let x = X80::of;
    let mut r0 = opt_f64(args, 5, 0.1)?;
    let mut y0 = f(r0)?;
    let mut r1 = if y0 > 0.0 { r0 / 2.0 } else { r0 * 2.0 };
    let mut y1 = f(r1)?;
    for _ in 0..MAX_STEPS {
        if y1 == y0 {
            let moved = if r1 > r0 {
                x(r0).sub(x(NUDGE))
            } else {
                x(r0).add(x(NUDGE))
            };
            r0 = moved.to_f64().ok_or_else(no_root)?;
            y0 = f(r0)?;
            if y1 == y0 {
                return Err(no_root());
            }
        }
        let step = x(r1).sub(x(r0)).mul(x(y1)).div(x(y1).sub(x(y0)));
        r0 = x(r1)
            .sub(step)
            .to_f64()
            .ok_or_else(|| LibError::overflow("Rate"))?;
        y0 = f(r0)?;
        if y0.abs() < TOLERANCE {
            return Ok(vf64(r0));
        }
        std::mem::swap(&mut r0, &mut r1);
        std::mem::swap(&mut y0, &mut y1);
    }
    Err(no_root())
}

// ── Colour ───────────────────────────────────────────────────────────────────────

pub fn rgb(args: &[Variant]) -> LibResult<Variant> {
    // A component above 255 clamps to 255; a negative one is invalid.
    let component = |index: usize| -> LibResult<i32> {
        let value = as_i16(need(args, index)?)?;
        if value < 0 {
            return Err(LibError::invalid_call("RGB component must not be negative"));
        }
        Ok(i32::from(value.min(255)))
    };
    let (red, green, blue) = (component(0)?, component(1)?, component(2)?);
    Ok(vi32(red + green * 256 + blue * 65_536))
}

/// `QBColor(colorIndex)` → the `Long` packed colour for one of the 16 legacy
/// QuickBasic console colours. The table is live-verified against VBA; an index
/// outside `0..=15` raises "Invalid procedure call or argument" (error 5).
pub fn qb_color(args: &[Variant]) -> LibResult<Variant> {
    // colour-index → packed RGB `Long`, exactly as VBA's `QBColor` returns
    // (live-probed: 0..15 → these values).
    const PALETTE: [i32; 16] = [
        0, 8_388_608, 32_768, 8_421_376, 128, 8_388_736, 32_896, 12_632_256, 8_421_504, 16_711_680,
        65_280, 16_776_960, 255, 16_711_935, 65_535, 16_777_215,
    ];
    let index = as_i16(need(args, 0)?)?;
    if !(0..=15).contains(&index) {
        return Err(LibError::invalid_call("QBColor index must be 0 to 15"));
    }
    Ok(vi32(PALETTE[index as usize]))
}

// ── Interaction ──────────────────────────────────────────────────────────────

/// `Partition(number, start, stop, interval)` identifies the range containing
/// `number`. Integer arguments use VBA banker's rounding; a `Null` argument
/// propagates to a `Null` result.
pub fn partition(args: &[Variant]) -> LibResult<Variant> {
    let number_arg = need(args, 0)?;
    let start_arg = need(args, 1)?;
    let stop_arg = need(args, 2)?;
    let interval_arg = need(args, 3)?;

    if [number_arg, start_arg, stop_arg, interval_arg]
        .iter()
        .any(|value| value.vtype() == VarType::Null)
    {
        return Ok(Variant::null());
    }
    let number = as_i64(number_arg)?;
    let start = as_i64(start_arg)?;
    let stop = as_i64(stop_arg)?;
    let interval = as_i64(interval_arg)?;

    if start < 0 {
        return Err(LibError::invalid_call(
            "Partition start must be greater than or equal to 0",
        ));
    }
    if stop <= start {
        return Err(LibError::invalid_call(
            "Partition stop must be greater than start",
        ));
    }
    if interval < 1 {
        return Err(LibError::invalid_call(
            "Partition interval must be greater than or equal to 1",
        ));
    }

    let after_stop = stop
        .checked_add(1)
        .ok_or_else(|| LibError::overflow("Partition stop overflow"))?;
    let width = after_stop.to_string().len();

    let (lower, upper) = if interval == 1 {
        (Some(number), Some(number))
    } else if number < start {
        (None, Some(start - 1))
    } else if number > stop {
        (Some(after_stop), None)
    } else {
        let offset = number - start;
        let lower = start + (offset / interval) * interval;
        let upper = lower
            .checked_add(interval - 1)
            .unwrap_or(i64::MAX)
            .min(stop);
        (Some(lower), Some(upper))
    };

    Ok(vstr(format!(
        "{}:{}",
        partition_bound(lower, width),
        partition_bound(upper, width)
    )))
}

fn partition_bound(value: Option<i64>, width: usize) -> String {
    match value {
        Some(value) => format!("{value:>width$}"),
        None => " ".repeat(width),
    }
}

// ── Information ──────────────────────────────────────────────────────────────────

pub fn is_vtype(args: &[Variant], pred: impl Fn(VarType) -> bool) -> LibResult<Variant> {
    Ok(vbool(pred(need(args, 0)?.vtype())))
}

pub fn var_type(args: &[Variant]) -> LibResult<Variant> {
    let value = need(args, 0)?;
    let code = match value.array_element_vartype() {
        Some(element_vartype) => 0x2000 | i32::from(element_vartype),
        None => value.vtype() as i32,
    };
    Ok(vi32(code))
}

pub fn type_name(args: &[Variant]) -> LibResult<Variant> {
    let value = need(args, 0)?;
    if let Some(element_vartype) = value.array_element_vartype() {
        return Ok(vstr(format!(
            "{}()",
            type_name_for_vartype(element_vartype)
        )));
    }
    let name = match value.vtype() {
        VarType::Empty => "Empty",
        VarType::Null => "Null",
        VarType::Integer => "Integer",
        VarType::Long => "Long",
        VarType::Single => "Single",
        VarType::Double => "Double",
        VarType::Currency => "Currency",
        VarType::Date => "Date",
        VarType::String => "String",
        // Nothing is no object, or the runtime's placeholder for it. An object the runtime did
        // not make has no identity number and is still an object.
        VarType::Object
            if value
                .as_object_ref()
                .is_none_or(|object| object.is_nothing_placeholder()) =>
        {
            "Nothing"
        }
        VarType::Object => "Object",
        VarType::Error => "Error",
        VarType::Boolean => "Boolean",
        VarType::Decimal => "Decimal",
        VarType::Byte => "Byte",
        VarType::LongLong => "LongLong",
        VarType::ArrayVariant => "Variant()",
        // Excel: a Char of .NET's (portable-host-cpa1 c8b).
        VarType::UnsignedInteger => return Err(LibError::new(458, "")),
        _ => "Variant",
    };
    Ok(vstr(name))
}

fn type_name_for_vartype(vartype: u16) -> &'static str {
    if vartype == VT_VARIANT_VALUE {
        return "Variant";
    }
    match VarType::from_u16(vartype) {
        Some(VarType::Empty) => "Empty",
        Some(VarType::Null) => "Null",
        Some(VarType::Integer) => "Integer",
        Some(VarType::Long) => "Long",
        Some(VarType::Single) => "Single",
        Some(VarType::Double) => "Double",
        Some(VarType::Currency) => "Currency",
        Some(VarType::Date) => "Date",
        Some(VarType::String) => "String",
        Some(VarType::Object) => "Object",
        Some(VarType::Error) => "Error",
        Some(VarType::Boolean) => "Boolean",
        Some(VarType::Decimal) => "Decimal",
        Some(VarType::Byte) => "Byte",
        Some(VarType::LongLong) => "LongLong",
        _ => "Variant",
    }
}

pub fn is_numeric(args: &[Variant]) -> LibResult<Variant> {
    let v = need(args, 0)?;
    // Strings use the complete VBA numeric conversion grammar. Other values
    // are tested by subtype, including Boolean and Empty (P_IsNumeric).
    let result = match v.vtype() {
        VarType::ByRef => {
            // Cloning a reference reads its target (VBA's `VariantCopyInd`).
            let target = v.clone();
            return is_numeric(std::slice::from_ref(&target));
        }
        VarType::String => conv_number_text(&as_str(v)?).is_ok(),
        VarType::Empty
        | VarType::Boolean
        | VarType::Integer
        | VarType::Long
        | VarType::Single
        | VarType::Double
        | VarType::Currency
        | VarType::Byte
        | VarType::SignedByte
        | VarType::Decimal
        | VarType::LongLong
        | VarType::UnsignedInteger
        | VarType::UnsignedLong
        | VarType::UnsignedLongLong
        | VarType::Int
        | VarType::UnsignedInt => true,
        VarType::Date
        | VarType::Null
        | VarType::Object
        | VarType::Error
        | VarType::ProcRef
        | VarType::Record
        | VarType::ArrayVariant => false,
    };
    Ok(vbool(result))
}

fn parse_vba_numeric_string(s: &str) -> Option<f64> {
    calcvba_runtime::coerce::parse_vba_numeric_string(s)
}

fn parse_vba_prefixed_integer(t: &str) -> Option<i64> {
    let (value, rest) = parse_vba_prefixed_integer_token(t, false, false)?;
    if rest.trim().is_empty() {
        Some(value)
    } else {
        None
    }
}

// `Val` reads a leading token and ignores spaces/tabs/newlines inside it; the
// conversion functions and `IsNumeric` require the whole string to be numeric.
fn parse_vba_prefixed_integer_token(
    t: &str,
    skip_embedded_space: bool,
    allow_suffix: bool,
) -> Option<(i64, &str)> {
    let bytes = t.as_bytes();
    let mut pos = 0;
    let (sign, rest) = if let Some(rest) = t.strip_prefix('-') {
        pos = 1;
        (-1_i64, rest)
    } else if let Some(rest) = t.strip_prefix('+') {
        pos = 1;
        (1_i64, rest)
    } else {
        (1_i64, t)
    };
    // VBA hex (`&H…`) / octal (`&O…` or bare `&` + octal digits) integer literals.
    rest.strip_prefix('&')?;
    pos += 1;
    let (radix, digit_start) = match bytes.get(pos) {
        Some(b'H' | b'h') => (16, pos + 1),
        Some(b'O' | b'o') => (8, pos + 1),
        // Bare `&` followed by octal digits (VBA's terse octal form).
        _ => (8, pos),
    };
    pos = digit_start;

    let mut digits = String::new();
    while let Some(&byte) = bytes.get(pos) {
        if skip_embedded_space && is_val_ignored_space(byte) {
            pos += 1;
            continue;
        }
        let is_digit = match radix {
            16 => byte.is_ascii_hexdigit(),
            8 => (b'0'..=b'7').contains(&byte),
            _ => false,
        };
        if !is_digit {
            break;
        }
        digits.push(char::from(byte));
        pos += 1;
    }
    if digits.is_empty() {
        return None;
    }

    if skip_embedded_space {
        while let Some(&byte) = bytes.get(pos) {
            if !is_val_ignored_space(byte) {
                break;
            }
            pos += 1;
        }
    }
    // `Val` applies the width-based two's-complement sign rule exactly as to a
    // literal and honours an optional `%`/`&`/`^` type character. Conversion
    // functions reject the suffix form (`CLng("&HFFFF&")` is type mismatch).
    let suffix = match bytes.get(pos) {
        Some(&b @ (b'%' | b'&' | b'^')) => Some(b),
        _ => None,
    };
    if suffix.is_some() {
        if !allow_suffix {
            return None;
        }
        pos += 1;
    }
    let magnitude = u64::from_str_radix(&digits, radix).ok()?;
    let width = calcvba_runtime::vba_radix_width(magnitude, suffix)?;
    let value = calcvba_runtime::vba_radix_signed_value(magnitude, width).checked_mul(sign)?;
    Some((value, &t[pos..]))
}

fn is_val_ignored_space(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\n' | b'\r')
}

pub fn is_date(args: &[Variant]) -> LibResult<Variant> {
    let v = need(args, 0)?;
    // VBA `IsDate` is True for a Date value or a STRING recognizable as a valid date/time
    // (using the same lenient parser as `CDate`); a raw numeric, Empty, Null, Boolean, or
    // object is NOT a date to `IsDate` (even though `CDate` would convert a number).
    let ok = match v.vtype() {
        VarType::Date => true,
        VarType::String => as_str(v)
            .ok()
            .is_some_and(|s| date_time_text_serial(&s).is_ok()),
        _ => false,
    };
    Ok(vbool(ok))
}

fn truthy(v: &Variant) -> LibResult<bool> {
    match v.vtype() {
        VarType::Null | VarType::Empty => Ok(false),
        // "True" / "False" read as the Booleans; any other string must be a number.
        VarType::String => {
            let text = as_str(v)?;
            match text.trim().to_ascii_lowercase().as_str() {
                "true" => Ok(true),
                "false" => Ok(false),
                _ => Ok(as_f64(v)? != 0.0),
            }
        }
        _ => Ok(as_f64(v)? != 0.0),
    }
}

/// `IIf(cond, truepart, falsepart)` — EAGER: both parts are already evaluated
/// by the caller; this just selects one.
pub fn iif(args: &[Variant]) -> LibResult<Variant> {
    if truthy(need(args, 0)?)? {
        Ok(need(args, 1)?.clone())
    } else {
        Ok(need(args, 2)?.clone())
    }
}

pub fn choose(args: &[Variant]) -> LibResult<Variant> {
    // The index is truncated toward zero (`Choose(1.5, ...)` picks the first choice).
    let index = as_f64(need(args, 0)?)?.trunc();
    if !(1.0..=f64::from(i32::MAX)).contains(&index) {
        return Ok(Variant::null());
    }
    Ok(args
        .get(index as usize)
        .cloned()
        .unwrap_or_else(Variant::null))
}

pub fn switch(args: &[Variant]) -> LibResult<Variant> {
    if !args.len().is_multiple_of(2) {
        return Err(LibError::invalid_call(
            "Switch needs expression/value pairs",
        ));
    }
    let mut i = 0;
    while i + 1 < args.len() {
        if truthy(&args[i])? {
            return Ok(args[i + 1].clone());
        }
        i += 2;
    }
    Ok(Variant::null())
}

/// Mac four-character codes are big-endian ANSI bytes, padded with spaces.
pub fn mac_id(args: &[Variant]) -> LibResult<Variant> {
    let value = as_str(need(args, 0)?)?;
    let mut bytes = [b' '; 4];
    for (slot, byte) in bytes.iter_mut().zip(
        calcvba_runtime::ansi::ansi_encode(&value)
            .into_iter()
            .take_while(|&b| b != 0),
    ) {
        *slot = byte;
    }
    Ok(vi32(i32::from_be_bytes(bytes)))
}

pub fn mac_script(args: &[Variant]) -> LibResult<Variant> {
    as_str(need(args, 0)?)?;
    Err(LibError::invalid_call("MacScript is unavailable"))
}

/// VBA for Mac's `AppleScriptTask`, which runs a script the user has installed for Excel: there
/// is none.
pub fn apple_script_task(args: &[Variant]) -> LibResult<Variant> {
    for index in 0..3 {
        as_str(need(args, index)?)?;
    }
    Err(LibError::invalid_call("AppleScriptTask is unavailable"))
}

/// VBA for Mac's `GrantAccessToMultipleFiles`, which asks the user to let sandboxed Excel use an
/// array of files: nothing here is sandboxed, so it is granted.
pub fn grant_access_to_multiple_files(args: &[Variant]) -> LibResult<Variant> {
    if need(args, 0)?.safearray_bounds_len().is_none() {
        return Err(LibError::type_mismatch("Type mismatch"));
    }
    Ok(Variant::from_bool(true))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Round `mant * 2^exp` to `bits` significant bits (nearest, ties to even). Callers keep at
    /// least two bits below the target and fold any discarded low bits into the last bit (sticky).
    fn round_significand(mant: u128, exp: i32, bits: u32) -> (u128, i32) {
        if mant == 0 {
            return (0, 0);
        }
        let width = 128 - mant.leading_zeros();
        if width <= bits {
            let s = bits - width;
            return (mant << s, exp - s as i32);
        }
        let shift = width - bits;
        let mut m = mant >> shift;
        let rem = mant & ((1u128 << shift) - 1);
        let half = 1u128 << (shift - 1);
        if rem > half || (rem == half && m & 1 == 1) {
            m += 1;
        }
        let mut e = exp + shift as i32;
        if m >> bits != 0 {
            m >>= 1;
            e += 1;
        }
        (m, e)
    }

    /// Extended arithmetic against wider integers rounded bit by bit.
    #[test]
    fn extended_arithmetic_is_rounded_exactly() {
        let mut state = 0x9E37_79B9_7F4A_7C15_u64;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        let wide = |neg: bool, mant: u128, exp: i32| {
            let (m, e) = round_significand(mant, exp, 64);
            (neg && m != 0, m as u64, e)
        };
        let parts = |x: X80| (x.neg, x.mant, x.exp);
        for round in 0..400_000 {
            let mut number = || {
                // Few bits at either end make ties and carries.
                let mant = match next() % 4 {
                    0 => next(),
                    1 => next() & !0 << (next() % 64),
                    2 => next() | u64::MAX >> (next() % 64),
                    _ => (1 << 63) | (next() % 5),
                } | 1 << 63;
                X80 {
                    neg: next() & 1 == 1,
                    mant,
                    exp: (next() % 140) as i32 - 70,
                }
            };
            let (a, b) = (number(), number());
            let product = u128::from(a.mant) * u128::from(b.mant);
            assert_eq!(
                parts(a.mul(b)),
                wide(a.neg != b.neg, product, a.exp + b.exp),
                "{round}"
            );
            let (n, d) = (u128::from(a.mant) << 64, u128::from(b.mant));
            let rest = (n % d) << 62;
            let quotient = ((n / d) << 62) | (rest / d) | u128::from(rest % d != 0);
            assert_eq!(
                parts(a.div(b)),
                wide(a.neg != b.neg, quotient, a.exp - b.exp - 126),
                "{round}"
            );
            let (m, e) = round_significand(u128::from(a.mant), a.exp, 53);
            let value = m as f64 * 2f64.powi(e);
            assert_eq!(a.to_f64(), Some(if a.neg { -value } else { value }));
            let double = f64::from_bits(next());
            if double.is_finite() {
                assert_eq!(
                    X80::of(double).to_f64().map(f64::to_bits),
                    Some(double.to_bits())
                );
            }
        }
    }

    /// `TypeName` documents "Nothing" for an "object variable that doesn't refer to an object".
    /// An object the runtime did not make is its interface pointer and has no identity number
    /// of the runtime's, and it is an object that is there.
    #[test]
    fn type_name_of_an_object_the_runtime_did_not_make_is_not_nothing() {
        use calcvba_runtime::com::{E_NOINTERFACE, Guid, HResult, IUnknownVtbl};
        use core::ffi::c_void;
        unsafe extern "system" fn query(
            _: *mut c_void,
            _: *const Guid,
            out: *mut *mut c_void,
        ) -> HResult {
            // SAFETY: the caller's out pointer.
            unsafe { out.write(core::ptr::null_mut()) };
            E_NOINTERFACE
        }
        unsafe extern "system" fn count(_: *mut c_void) -> u32 {
            1
        }
        static TABLE: IUnknownVtbl = IUnknownVtbl {
            query_interface: query,
            add_ref: count,
            release: count,
        };
        // The object: one pointer to its vtable.
        let stranger: *const IUnknownVtbl = &TABLE;
        // SAFETY: a live object whose reference counting does nothing.
        let object = unsafe {
            calcvba_runtime::ObjectRef::from_raw_iunknown_addref(
                core::ptr::from_ref(&stranger).cast_mut().cast(),
            )
        }
        .unwrap();
        let name = |value: Variant| {
            let name = type_name(&[value]).unwrap();
            name.as_bstr().unwrap().as_str().to_string()
        };
        assert_eq!(name(Variant::from_object_ref(object)), "Object");
        assert_eq!(name(Variant::nothing()), "Nothing");
    }

    /// Excel VBA's FormatNumber family (vra1's atlas run, conv-edges.2775 to .3431): a value that
    /// rounds to zero shows no sign, date text formats as its serial, and FormatDateTime checks
    /// its NamedFormat before it looks at a Null (dc-759hh.4).
    #[test]
    fn fixed_formats_and_format_date_time_as_excel_vba() {
        let shown = |result: LibResult<Variant>| {
            result
                .map(|v| v.as_bstr().map(|b| b.as_str()).unwrap_or_default())
                .map_err(|e| e.code)
        };
        let text = |s: &str| Variant::from_string(s.to_string());
        calcvba_runtime::regional::with_settings(
            calcvba_runtime::regional::RegionalSettings::en_za(),
            || {
                let tenth = Variant::from_f64(-0.125);
                let digits = Variant::from_i32(0);
                assert_eq!(
                    shown(format_number(&[tenth.clone(), digits.clone()])),
                    Ok("0".into())
                );
                assert_eq!(shown(format_currency(&[tenth, digits])), Ok("R0".into()));
                assert_eq!(
                    shown(format_number(&[Variant::from_currency_scaled_i64(-5)])),
                    Ok("0.00".into())
                );
                assert_eq!(
                    shown(format_number(&[text("2020/01/02")])),
                    Ok("43\u{a0}832.00".into())
                );
                assert_eq!(
                    shown(format_percent(&[text("2020/01/02")])),
                    Ok("4\u{a0}383\u{a0}200.00%".into())
                );
                for named in [-1, 5] {
                    assert_eq!(
                        shown(format_date_time(&[
                            Variant::null(),
                            Variant::from_i32(named)
                        ])),
                        Err(5)
                    );
                }
            },
        );
    }

    /// Excel VBA's Format (vra1's atlas run, conv-edges): a mask is a named format only as the
    /// name itself (" Fixed" and "Standard " are custom date masks: d is the day, s the second, n
    /// the minute); text a named format cannot read comes back unchanged and date text formats as
    /// its serial; a date mask raises 6 for a serial outside the Date range; General Number keeps
    /// the sign of -0 (dc-759hh.4).
    #[test]
    fn format_named_masks_text_and_date_range_as_excel_vba() {
        let text = |s: &str| Variant::from_string(s.to_string());
        let format_of = |value: Variant, mask: &str| {
            format(&[value, text(mask)], Calendar::Gregorian)
                .map(|v| v.as_bstr().map(|b| b.as_str()).unwrap_or_default())
                .map_err(|e| e.code)
        };
        let cases: [(Variant, &str, Result<&str, i32>); 12] = [
            (Variant::from_f64(1.0), " Fixed", Ok(" Fixe31")),
            (
                Variant::from_f64(1234.5678),
                "Standard ",
                Ok("38ta3718ar18 "),
            ),
            (text("abc"), "Fixed", Ok("abc")),
            (text("abc"), "Short Date", Ok("abc")),
            (text("abc"), " Fixed", Ok("abc")),
            (text("2020/01/02"), "General Number", Ok("43832")),
            (text("2020/01/02"), "Yes/No", Ok("Yes")),
            (Variant::from_f64(-0.0), "General Number", Ok("-0")),
            (Variant::from_f64(1e15), "Short Date", Err(6)),
            (Variant::from_f64(123_456_789.987_654), "Long Time", Err(6)),
            (Variant::from_f64(f64::INFINITY), "c", Err(6)),
            (Variant::from_f64(1e15), " Fixed", Err(6)),
        ];
        // With no mask, a Date shows its year in four digits (CStr does not) and numeric text
        // formats as its number (conv-edges.543, .564).
        calcvba_runtime::regional::with_settings(
            calcvba_runtime::regional::RegionalSettings::en_za(),
            || {
                assert_eq!(
                    format_of(Variant::from_date_f64(-657_434.0), ""),
                    Ok("0100/01/01".to_string())
                );
                assert_eq!(format_of(text("1.50"), ""), Ok("1.5".to_string()));
            },
        );
        for (value, mask, want) in cases {
            let shown = format!("{value:?} {mask:?}");
            assert_eq!(
                format_of(value, mask).as_deref().map_err(|e| *e),
                want,
                "{shown}"
            );
        }
    }

    /// Excel VBA's Format over custom masks (vra1's format-shape and conv-edges answers): a value
    /// that rounds to zero takes the zero section (or, with only two sections, the positive one);
    /// a mask with no digit placeholders still signs a negative value; `##0.0E+0` shows zero as
    /// 000.0E+0; a Single gives its 7 significant digits; `!` keeps the text's last characters;
    /// Null under a string mask is its empty section; date or time text formats as its serial
    /// under any number or date mask; Infinity and NaN lay out as the digits "inf" and "nan"
    /// (dc-759hh.4).
    #[test]
    fn format_sections_singles_strings_and_infinities_as_excel_vba() {
        let text = |s: &str| Variant::from_string(s.to_string());
        let format_of = |value: Variant, mask: &str| {
            format(&[value, text(mask)], Calendar::Gregorian)
                .map(|v| v.as_bstr().map(|b| b.as_str()).unwrap_or_default())
                .map_err(|e| e.code)
        };
        let shown = |result: LibResult<Variant>| {
            result
                .map(|v| v.as_bstr().map(|b| b.as_str()).unwrap_or_default())
                .map_err(|e| e.code)
        };
        let cy = Variant::from_currency_scaled_i64;
        let r8 = Variant::from_f64;
        let tenth = Variant::from_f32(0.1);
        calcvba_runtime::regional::with_settings(
            calcvba_runtime::regional::RegionalSettings::en_za(),
            || {
                let cases: Vec<(Variant, &str, &str)> = vec![
                    (r8(0.3), "0;-0;\"zero\"", "zero"),
                    (r8(5e-324), "0;-0;\"zero\"", "zero"),
                    (cy(-25), "0;-0;\"zero\"", "zero"),
                    (r8(0.5), "0;-0;\"zero\"", "1"),
                    (r8(1e-7), "0.00;;\"z\"", "z"),
                    (cy(-25), "0.00;;\"z\"", "z"),
                    (cy(-25), "$#,##0.00;($#,##0.00)", "$0.00"),
                    (cy(-25), "#,##0.00 ;(#,##0.00)", "0.00 "),
                    (cy(-25), "0.000", "-0.003"),
                    (Variant::from_date_f64(-1.25), "aaaa", "-aaaa"),
                    (r8(0.0), "##0.0E+0", "000.0E+0"),
                    (r8(-0.0), "##0.0E+0", "000.0E+0"),
                    (cy(-25), "##0.0E+0", "-250.0E-5"),
                    (tenth.clone(), "0.0000000000", "0.1000000000"),
                    (tenth.clone(), "#.####################", ".1"),
                    (tenth, "0;-0;\"zero\"", "zero"),
                    (r8(1.234_567_890_123_45e-12), "!@@@@@@", "45E-12"),
                    (r8(-1e300), "!@@@@@@", "1E+300"),
                    (Variant::from_date_f64(1.5), "!@@@@@@", ":00:00"),
                    (r8(2.675), "!@@@@@@", "2.675 "),
                    (r8(1e-7), "@@@@@@", "0.0000001"),
                    (Variant::null(), "@;\"empty\"", "empty"),
                    (Variant::null(), "@@@@@@", ""),
                    (text("13:30"), "yyyy-mm-dd", "1899-12-30"),
                    (text("13:30"), "h:nn:ss", "13:30:00"),
                    (text("13:30"), "q", "4"),
                    (text("13:30"), "aaaa", "aaaa"),
                    (text("abc"), "0.00", "abc"),
                    (r8(f64::INFINITY), "General Number", "inf"),
                    (r8(f64::NAN), "General Number", "nan"),
                    (r8(f64::INFINITY), "Currency", "Rinf.00"),
                    (r8(f64::NAN), "Fixed", "nan.00"),
                    (r8(f64::INFINITY), "Standard", "inf.00"),
                    (r8(f64::INFINITY), "Percent", "inf00.00%"),
                    (r8(f64::NAN), "Scientific", "n.anE+02"),
                ];
                for (value, mask, want) in cases {
                    let shown = format!("{value:?} {mask:?}");
                    assert_eq!(format_of(value, mask), Ok(want.to_string()), "{shown}");
                }
                let inf = [r8(f64::INFINITY)];
                let nan = [r8(f64::NAN)];
                assert_eq!(shown(format_number(&inf)), Ok("inf.00".into()));
                assert_eq!(shown(format_number(&nan)), Ok("nan.00".into()));
                assert_eq!(shown(format_currency(&inf)), Ok("Rinf.00".into()));
                assert_eq!(shown(format_percent(&inf)), Ok("in\u{a0}f00.00%".into()));
                assert_eq!(shown(format_percent(&nan)), Ok("na\u{a0}n00.00%".into()));
            },
        );
    }

    /// An empty zero section is a missing one: "If you include semicolons with nothing between
    /// them, the missing section is printed using the format of the positive value" (the Format
    /// function page, "Different formats for different numeric values"). A value that rounds to
    /// zero under its section shows a zero in the zero or positive section it falls back to,
    /// whatever that section's precision (cvr1 12:19 finding 12, dc-5450l).
    #[test]
    fn format_empty_zero_section_is_the_positive_one_and_a_rounded_zero_stays_zero() {
        let text = |s: &str| Variant::from_string(s.to_string());
        let format_of = |value: Variant, mask: &str| {
            format(&[value, text(mask)], Calendar::Gregorian)
                .map(|v| v.as_bstr().map(|b| b.as_str()).unwrap_or_default())
                .map_err(|e| e.code)
        };
        let r8 = Variant::from_f64;
        calcvba_runtime::regional::with_settings(
            calcvba_runtime::regional::RegionalSettings::en_za(),
            || {
                let cases: Vec<(Variant, &str, &str)> = vec![
                    (r8(0.03), "0.0;(0.0);;\"null\"", "0.0"),
                    (r8(-0.03), "0.0;(0.0);;\"null\"", "0.0"),
                    (r8(0.0), "0.0;(0.0);;\"null\"", "0.0"),
                    (r8(0.0), "0.0;(0.0);", "0.0"),
                    (r8(1.25), "0.0;(0.0);;\"null\"", "1.3"),
                    (r8(-1.25), "0.0;(0.0);;\"null\"", "(1.3)"),
                    (r8(0.03), "0.0;(0.0);0.00", "0.00"),
                    (r8(-0.03), "0.0;(0.0);0.00", "0.00"),
                    (r8(-0.03), "0.00;(0.0)", "0.00"),
                    (r8(0.0), "0.0;(0.0);0.00", "0.00"),
                ];
                for (value, mask, want) in cases {
                    let shown = format!("{value:?} {mask:?}");
                    assert_eq!(format_of(value, mask), Ok(want.to_string()), "{shown}");
                }
            },
        );
    }

    /// Conversions of number and date text on Excel's en-ZA machine (vra1's conv-edges rows):
    /// CDbl/CInt/CCur take a leading "R", CBool(vbNullString) is 5 (CBool("") 13, as in the
    /// library tranche), and CDate/IsDate read "1,000" as January 2000.
    #[test]
    fn conversions_of_currency_empty_and_month_year_text_as_excel_vba() {
        calcvba_runtime::regional::with_settings(
            calcvba_runtime::regional::RegionalSettings::en_za(),
            || {
                let text = |s: &str| [Variant::from_string(s)];
                let num = |r: LibResult<Variant>| {
                    r.map(|v| {
                        calcvba_runtime::coerce::coerce_to(&v, VarType::Double)
                            .ok()
                            .and_then(|d| d.as_f64())
                    })
                    .map_err(|e| e.code)
                };
                assert_eq!(num(cdbl(&text("R5"))), Ok(Some(5.0)));
                assert_eq!(num(cint(&text("R5"))), Ok(Some(5.0)));
                assert_eq!(num(ccur(&text("R5"))), Ok(Some(5.0)));
                assert_eq!(num(cdbl(&text("$5"))), Err(13));
                assert_eq!(num(cbool(&text("R5"))).map(|v| v.is_some()), Ok(true));
                let null_string = [Variant::null_string()];
                assert_eq!(cbool(&null_string).map_err(|e| e.code).map(|_| ()), Err(5));
                assert_eq!(cbool(&text("")).map_err(|e| e.code).map(|_| ()), Err(13));
                assert_eq!(cbool(&text(" ")).map_err(|e| e.code).map(|_| ()), Err(13));
                for s in ["1,000", "1,00", "1 000"] {
                    assert_eq!(
                        cdate(&text(s)).map(|v| v.as_date_f64()).map_err(|e| e.code),
                        Ok(Some(36526.0)),
                        "{s}"
                    );
                    assert_eq!(
                        is_date(&text(s)).map(|v| v.as_bool()).map_err(|e| e.code),
                        Ok(Some(true)),
                        "{s}"
                    );
                }
            },
        );
    }

    /// CCur of a LongLong scales in 64 bits and wraps (Excel, conv-shape.974/.975/.978).
    #[test]
    fn ccur_of_a_longlong_wraps_as_excel_vba() {
        let cy = |n: i64| {
            ccur(&[Variant::from_i64(n)])
                .map(|v| v.as_currency_scaled_i64())
                .map_err(|e| e.code)
        };
        assert_eq!(cy(i64::MIN), Ok(Some(0)));
        assert_eq!(cy(i64::MAX), Ok(Some(-10_000)));
        assert_eq!(
            cy(9_007_199_254_740_993),
            Ok(Some(-2_161_727_821_137_828_080))
        );
        assert_eq!(cy(-1), Ok(Some(-10_000)));
    }

    /// CDate of number text: too large for a Double is Overflow, outside the Date range a type
    /// mismatch (Excel, conv-edges.1562/.1563/.1573).
    #[test]
    fn cdate_of_number_text_overflows_only_past_a_double() {
        let code = |text: &str| {
            cdate(&[Variant::from_string(text)])
                .map_err(|e| e.code)
                .map(|_| ())
        };
        for text in ["1e309", "-1e309", "1.7976931348623159e308"] {
            assert_eq!(code(text), Err(6), "{text}");
        }
        for text in ["1e308", "1.7976931348623157e308", "9007199254740993"] {
            assert_eq!(code(text), Err(13), "{text}");
        }
    }

    /// Int and Fix of a NaN give the same bits on every host: the signalling NaN comes back quiet,
    /// as the Windows C runtime gives it (dc-759hh.4: Linux's `floor`/`trunc` passed
    /// 7ff0000000000001 through, so maths-edges.151/.167 differed between Windows and Linux).
    #[test]
    fn int_and_fix_of_a_nan_answer_the_same_quiet_nan_on_every_host() {
        for (input, quiet) in [
            (0x7ff0_0000_0000_0001_u64, 0x7ff8_0000_0000_0001_u64),
            (0xfff0_0000_0000_0001, 0xfff8_0000_0000_0001),
            (0x7ff8_0000_0000_0000, 0x7ff8_0000_0000_0000),
        ] {
            let arg = [Variant::from_f64(f64::from_bits(input))];
            for f in [int_floor, fix_trunc] {
                let bits = f(&arg).unwrap().as_f64().map(f64::to_bits);
                assert_eq!(bits, Some(quiet), "{input:016x}");
            }
        }
    }

    #[test]
    fn date_parts_reject_out_of_range_serials_before_calendar_conversion() {
        for serial in [
            -657_435.0,
            2_958_466.0,
            -1e30,
            1e30,
            f64::MIN,
            f64::MAX,
            f64::NAN,
            f64::INFINITY,
        ] {
            for part in [
                DatePart::Year,
                DatePart::Month,
                DatePart::Day,
                DatePart::Weekday,
                DatePart::Hour,
                DatePart::Minute,
                DatePart::Second,
            ] {
                assert_eq!(
                    date_part(&[Variant::from_f64(serial)], part, Calendar::Gregorian)
                        .unwrap_err()
                        .code,
                    13
                );
            }
            // Format uses the same calendar helpers through a separate path.
            let _ = crate::format::apply_with(
                &Variant::from_f64(serial),
                "ww y dddd",
                1,
                1,
                Calendar::Gregorian,
            );
        }
    }

    fn vs(s: &str) -> Variant {
        Variant::from_string(s.to_string())
    }
    #[test]
    fn wildcards_match_as_the_compiled_pattern_does() {
        let mut state = 0x2545_F491_4F6C_DD1Du64;
        let mut text = |alphabet: &[u8]| -> Vec<u16> {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (0..state >> 60)
                .map(|at| alphabet[(state >> (at * 3)) as usize % alphabet.len()].into())
                .collect()
        };
        let mut matched = 0;
        for case in 0..50_000 {
            let (subject, pattern) = (text(b"abA1"), text(b"ab*A?*#1"));
            let folds = case % 2 == 1;
            let fold = |unit| if folds { fold_unit(unit) } else { unit };
            let folded: Vec<u16> = subject.iter().map(|unit| fold(*unit)).collect();
            let expected = like_match(&folded, &like_tokens(&pattern, folds).unwrap());
            assert_eq!(matches_wildcards(&subject, &pattern, fold), expected);
            matched += usize::from(expected);
        }
        assert!(matched > 500, "{matched}");
    }

    #[test]
    fn like_with_many_stars_does_not_backtrack_exponentially() {
        // Review row 51: 35 'a's against nine `*a` groups and a failing tail.
        let text = "a".repeat(35);
        assert!(!like_(&text, "*a*a*a*a*a*a*a*a*a*b"));
        assert!(like_(&text, "*a*a*a*a*a*a*a*a*a*"));
    }

    #[test]
    fn weekday_name_follows_the_active_regional_settings() {
        let mut region = calcvba_runtime::regional::RegionalSettings::en_us();
        region.weekdays[0] = "Dimanche".into();
        region.abbreviated_weekdays[0] = "dim".into();
        calcvba_runtime::regional::with_settings(region, || {
            let name = weekday_name(&[Variant::from_i32(1)]).unwrap();
            assert_eq!(name.as_bstr().unwrap().as_str(), "Dimanche");
            let short = weekday_name(&[Variant::from_i32(1), Variant::from_bool(true)]).unwrap();
            assert_eq!(short.as_bstr().unwrap().as_str(), "dim");
        });
    }

    fn like_(s: &str, p: &str) -> bool {
        like(&[vs(s), vs(p)]).unwrap().as_bool().unwrap()
    }
    fn instr_(args: &[Variant], rev: bool) -> i32 {
        instr(args, rev).unwrap().as_i32().unwrap()
    }
    fn split_(args: &[Variant]) -> Vec<String> {
        split(args)
            .unwrap()
            .as_safearray()
            .unwrap()
            .variant_elements()
            .unwrap_or_default()
            .iter()
            .map(|v| v.as_bstr().map(|b| b.as_str()).unwrap_or_default())
            .collect()
    }
    fn val_(s: &str) -> f64 {
        val(&[vs(s)]).unwrap().as_f64().unwrap()
    }
    fn partition_(args: &[Variant]) -> String {
        partition(args).unwrap().as_bstr().unwrap().as_str()
    }
    fn bstr(result: LibResult<Variant>) -> String {
        result.unwrap().as_bstr().unwrap().as_str()
    }
    fn bstr_bytes(result: LibResult<Variant>) -> Vec<u8> {
        result.unwrap().as_bstr().unwrap().payload_bytes().to_vec()
    }
    fn bstr_units(result: LibResult<Variant>) -> Vec<u16> {
        result.unwrap().as_bstr().unwrap().payload_units().to_vec()
    }

    /// Excel VBA, wfx1's numtext-shape.
    #[test]
    fn val_reads_thirty_significant_digits() {
        assert_eq!(
            val_("1.00000000000000011102230246252E0"),
            1.000_000_000_000_000_2
        );
        assert_eq!(val_("1.000000000000000111022302462516E0"), 1.0);
        assert_eq!(
            val_("4.4501477170144033E-308").to_bits(),
            0x0020_0000_0000_0000
        );
    }

    /// Excel VBA under code page 1252 (the atlas's text-edges.2085-2126): the case conversions
    /// go through the code page of a LocaleID that names a country, East Asian ones too, and
    /// the active page for LocaleID 1; upper case keeps a dotless i.
    #[test]
    fn strconv_casing_converts_through_the_locales_code_page() {
        for (lcid, dotted, sharp) in [
            (0, ["IIII", "iiii", "Iiii"], ["\u{df}"; 3]),
            (1, ["IIII", "iiii", "Iiii"], ["\u{df}"; 3]),
            (
                1055,
                ["\u{131}I\u{130}I", "\u{131}i\u{130}i", "\u{131}i\u{130}i"],
                ["\u{df}"; 3],
            ),
            (1041, ["?I?I", "?i?i", "?i?i"], ["S", "s", "S"]),
            (2052, ["?I?I", "?i?i", "?i?i"], ["?"; 3]),
        ] {
            for mode in 1..=3 {
                let text = |text| bstr(str_conv(&[vs(text), vi32(mode), vi32(lcid)]));
                let index = mode as usize - 1;
                assert_eq!(text("\u{131}i\u{130}I"), dotted[index], "{lcid} {mode}");
                assert_eq!(text("\u{df}"), sharp[index], "{lcid} {mode}");
            }
        }
    }

    #[test]
    fn val_parses_vba_radix_prefixes() {
        assert_eq!(val_("&HFFFFFFFF"), -1.0);
        assert_eq!(val_("&HFFFF&"), 65_535.0);
        assert_eq!(val_("&O37777777777"), -1.0);
        assert_eq!(val_("+&H7F"), 0.0);
        assert_eq!(val_("-&O10"), 0.0);
        assert_eq!(val_("&H F F"), 255.0);
        assert_eq!(val_("&H10 trailing"), 16.0);
    }

    #[test]
    fn val_parses_longest_complete_decimal_prefix() {
        assert_eq!(val_("123abc"), 123.0);
        assert_eq!(val_("12-3"), 12.0);
        assert_eq!(val_("1.2.3"), 1.2);
        assert_eq!(val_("1e2"), 100.0);
        assert_eq!(val_("1e"), 1.0);
        assert_eq!(val_("1e+"), 1.0);
        assert_eq!(val_("1e-2"), 0.01);
        assert_eq!(val_("1D2"), 100.0);
        assert_eq!(val_("1 2"), 12.0);
        assert_eq!(val_("- .5"), -0.5);
        assert_eq!(val_("$1"), 0.0);
    }

    #[test]
    fn sgn_rejects_nan_double() {
        // Excel: Overflow (the atlas's maths-edges.133).
        assert_eq!(sgn(&[Variant::from_f64(f64::NAN)]).unwrap_err().code, 6);
    }

    #[test]
    fn mid_rejects_start_less_than_one() {
        assert_eq!(
            mid(&[vs("abcdef"), Variant::from_i32(0), Variant::from_i32(2)])
                .unwrap_err()
                .code,
            5
        );
        assert_eq!(
            mid_stmt(&[
                vs("abcdef"),
                Variant::from_i32(0),
                Variant::from_i32(2),
                vs("ZZ"),
            ])
            .unwrap_err()
            .code,
            5
        );
        assert_eq!(
            mid(&[vs("abcdef"), Variant::from_i32(1), Variant::from_i32(2)])
                .unwrap()
                .as_bstr()
                .unwrap()
                .as_str(),
            "ab"
        );
    }

    #[test]
    fn leftb_rightb_slice_raw_bstr_bytes() {
        let text = vs("ABC");

        assert_eq!(
            bstr_bytes(left_b(&[text.clone(), Variant::from_i32(0)])),
            Vec::<u8>::new()
        );
        assert_eq!(
            bstr_bytes(left_b(&[text.clone(), Variant::from_i32(1)])),
            vec![0x41]
        );
        assert_eq!(
            bstr_units(left_b(&[text.clone(), Variant::from_i32(3)])),
            vec![0x0041]
        );
        assert_eq!(
            bstr_bytes(left_b(&[text.clone(), Variant::from_i32(99)])),
            vec![0x41, 0x00, 0x42, 0x00, 0x43, 0x00]
        );

        assert_eq!(
            bstr_bytes(right_b(&[text.clone(), Variant::from_i32(1)])),
            vec![0x00]
        );
        assert_eq!(
            bstr_units(right_b(&[text.clone(), Variant::from_i32(3)])),
            vec![0x4300]
        );
        assert_eq!(
            bstr_bytes(right_b(&[text, Variant::from_i32(99)])),
            vec![0x41, 0x00, 0x42, 0x00, 0x43, 0x00]
        );
    }

    #[test]
    fn leftb_rightb_odd_byte_results_keep_lenb_payload() {
        let left = left_b(&[vs("ABC"), Variant::from_i32(1)]).unwrap();
        assert_eq!(
            len_b(std::slice::from_ref(&left)).unwrap().as_i32(),
            Some(1)
        );
        assert_eq!(left.string_units(), Some(vec![]));

        let right = right_b(&[vs("ABC"), Variant::from_i32(3)]).unwrap();
        assert_eq!(
            len_b(std::slice::from_ref(&right)).unwrap().as_i32(),
            Some(3)
        );
        assert_eq!(right.string_units(), Some(vec![0x4300]));
    }

    /// VBE7's type library declares `Length` of LeftB and RightB as I4 (Long), so a Length past
    /// the Long range overflows (6) while it is coerced, as for Left and Right (P_Left.18).
    #[test]
    fn leftb_rightb_overflow_a_length_past_long() {
        for length in [
            Variant::from_f64(2147483648.0),
            Variant::from_f64(-2147483649.0),
        ] {
            assert_eq!(left_b(&[vs("ABC"), length.clone()]).unwrap_err().code, 6);
            assert_eq!(right_b(&[vs("ABC"), length]).unwrap_err().code, 6);
        }
        assert_eq!(
            left_b(&[vs("ABC"), Variant::from_f64(2147483647.0)])
                .unwrap()
                .borrowed_string_bytes()
                .map(<[u8]>::len),
            Some(6)
        );
    }

    /// VBE7's type library declares MonthName's Month as INT (32-bit): past the Long range it
    /// overflows (6) as it is coerced; inside it, a month outside 1..12 is an invalid call (5).
    #[test]
    fn month_name_overflows_past_long_and_refuses_other_months() {
        for month in [2147483648.0, -2147483649.0] {
            assert_eq!(month_name(&[Variant::from_f64(month)]).unwrap_err().code, 6);
        }
        for month in [0.0, 13.0, -1.0, 32768.0, 2147483647.0, -2147483648.0] {
            assert_eq!(month_name(&[Variant::from_f64(month)]).unwrap_err().code, 5);
        }
    }

    /// VBE7's type library declares Start of Mid and MidB as I4 (Long): a Start past the Long
    /// range overflows (6) as it is coerced, before any test against the string's length.
    #[test]
    fn mid_and_midb_overflow_a_start_past_long() {
        for start in [2147483648.0, 2147483647.5, -2147483649.0] {
            let start = Variant::from_f64(start);
            assert_eq!(mid(&[vs("abc"), start.clone()]).unwrap_err().code, 6);
            assert_eq!(
                mid(&[vs("abc"), start.clone(), Variant::from_i32(1)])
                    .unwrap_err()
                    .code,
                6
            );
            assert_eq!(
                mid_b(&[vs("abc"), start, Variant::from_i32(1)])
                    .unwrap_err()
                    .code,
                6
            );
        }
        // Inside the Long range a Start past the end is still an empty result.
        assert_eq!(
            mid(&[vs("abc"), Variant::from_f64(2147483646.0)])
                .unwrap()
                .borrowed_string_units()
                .map(<[u16]>::len),
            Some(0)
        );
    }

    #[test]
    fn leftb_rightb_reject_negative_count() {
        assert_eq!(
            left_b(&[vs("ABC"), Variant::from_i32(-1)])
                .unwrap_err()
                .code,
            5
        );
        assert_eq!(
            right_b(&[vs("ABC"), Variant::from_i32(-1)])
                .unwrap_err()
                .code,
            5
        );
    }

    #[test]
    fn format_number_family_honours_defaults_and_tristates() {
        assert_eq!(
            bstr(format_number(&[Variant::from_f64(1234.567)])),
            "1,234.57"
        );
        assert_eq!(
            bstr(format_number(&[
                Variant::from_f64(1234.567),
                Variant::from_i32(0),
                Variant::from_i32(-2),
                Variant::from_i32(0),
                Variant::from_i32(0),
            ])),
            "1235"
        );
        assert_eq!(
            bstr(format_number(&[
                Variant::from_f64(0.5),
                Variant::from_i32(2),
                Variant::from_i32(0),
                Variant::from_i32(0),
                Variant::from_i32(0),
            ])),
            ".50"
        );
        assert_eq!(
            bstr(format_number(&[
                Variant::from_f64(-1234.5),
                Variant::from_i32(2),
                Variant::from_i32(-1),
                Variant::from_i32(-1),
                Variant::from_i32(-1),
            ])),
            "(1,234.50)"
        );
        assert_eq!(
            bstr(format_currency(&[
                Variant::from_f64(-1234.5),
                Variant::from_i32(2),
                Variant::from_i32(-1),
                Variant::from_i32(-1),
                Variant::from_i32(-1),
            ])),
            "($1,234.50)"
        );
        assert_eq!(
            bstr(format_percent(&[
                Variant::from_f64(0.1234),
                Variant::from_i32(1),
                Variant::from_i32(-1),
                Variant::from_i32(0),
                Variant::from_i32(0),
            ])),
            "12.3%"
        );
        assert_eq!(
            bstr(format_percent(&[
                Variant::from_f64(0.005),
                Variant::from_i32(2),
                Variant::from_i32(0),
                Variant::from_i32(0),
                Variant::from_i32(0),
            ])),
            ".50%"
        );
    }

    #[test]
    fn format_date_time_honours_named_formats() {
        let date = Variant::from_date_f64(ymd_to_serial(2020, 1, 15) + 13.5 / 24.0);
        assert_eq!(
            bstr(format_date_time(&[date.clone(), Variant::from_i32(0)])),
            "1/15/2020 1:30:00 PM"
        );
        assert_eq!(
            bstr(format_date_time(&[date.clone(), Variant::from_i32(1)])),
            "Wednesday, January 15, 2020"
        );
        assert_eq!(
            bstr(format_date_time(&[date.clone(), Variant::from_i32(2)])),
            "1/15/2020"
        );
        assert_eq!(
            bstr(format_date_time(&[date.clone(), Variant::from_i32(3)])),
            "1:30:00 PM"
        );
        assert_eq!(
            bstr(format_date_time(&[date, Variant::from_i32(4)])),
            "13:30"
        );
    }

    #[test]
    fn format_currency_accepts_one_hundred_fractional_digits() {
        let args = [Variant::from_i16(5), Variant::from_i16(100)];
        // FormatCurrency.29 uses the same precision with the en-ZA currency symbol.
        assert_eq!(
            bstr(format_currency(&args)),
            format!("$5.{}", "0".repeat(100))
        );
    }

    #[test]
    fn format_family_rejects_invalid_option_values() {
        assert_eq!(
            format_number(&[Variant::from_f64(1.2), Variant::from_i32(-2)])
                .unwrap_err()
                .code,
            5
        );
        assert_eq!(
            format_number(&[
                Variant::from_f64(1.2),
                Variant::from_i32(2),
                Variant::from_i32(1),
            ])
            .unwrap_err()
            .code,
            5
        );
        assert_eq!(
            format_date_time(&[Variant::from_f64(1.2), Variant::from_i32(5)])
                .unwrap_err()
                .code,
            5
        );
    }

    #[test]
    fn error_text_returns_default_messages_and_fallbacks() {
        assert_eq!(bstr(error_text(&[])), "");
        assert_eq!(bstr(error_text(&[Variant::from_i32(0)])), "");
        assert_eq!(
            bstr(error_text(&[Variant::from_i32(11)])),
            "Division by zero"
        );
        assert_eq!(
            bstr(error_text(&[Variant::from_i32(12345)])),
            "Application-defined or object-defined error"
        );
        // A negative number has no message of its own; one past 65535 overflows.
        assert_eq!(
            bstr(error_text(&[Variant::from_i32(-1)])),
            "Application-defined or object-defined error"
        );
        assert_eq!(
            error_text(&[Variant::from_i32(70_000)]).unwrap_err().code,
            6
        );
    }

    #[test]
    fn week_of_year_follows_first_day_and_first_week() {
        // 1/1/2005 is a Saturday.
        assert_eq!(week_of_year(2005, 1, 1, 1, 1, Calendar::Gregorian), 1);
        assert_eq!(week_of_year(2005, 1, 1, 1, 3, Calendar::Gregorian), 52);
        assert_eq!(week_of_year(2005, 1, 1, 2, 2, Calendar::Gregorian), 53);
        // 12/29/2003 (Monday) belongs to week 1 of 2004 under Monday / four-day weeks.
        assert_eq!(week_of_year(2003, 12, 29, 2, 2, Calendar::Gregorian), 1);
        // Format calls a last week that starts on 29-31 December 53 before a leap year (Excel,
        // wfx1's week-shape: 12/30/2019 is a Monday, 12/29/2014 a Monday).
        let format = |y, d, first_day, first_week| {
            format_week_of_year(y, 12, d, first_day, first_week, Calendar::Gregorian)
        };
        assert_eq!(week_of_year(2019, 12, 30, 2, 2, Calendar::Gregorian), 1);
        assert_eq!(format(2019, 30, 2, 2), 53);
        assert_eq!(format(2019, 31, 2, 2), 1);
        assert_eq!(format(2019, 30, 2, 3), 52);
        assert_eq!(format(2014, 29, 2, 2), 1);
    }

    #[test]
    fn like_reports_bad_patterns_and_matches_empty_brackets() {
        assert_eq!(like(&[vs("["), vs("[")]).unwrap_err().code, 93);
        assert_eq!(like(&[vs("b"), vs("[z-a]")]).unwrap_err().code, 93);
        assert!(like_("ab", "a[]b"));
        assert!(like_("ab", "a[b-c]"));
    }

    #[test]
    fn mid_statement_past_the_end_is_an_error() {
        let past = mid_stmt(&[vs("abc"), Variant::from_i32(5), vs("x")]);
        assert_eq!(past.unwrap_err().code, 5);
        assert_eq!(
            bstr(mid_stmt(&[vs("abc"), Variant::from_i32(2), vs("xyz")])),
            "axy"
        );
        // MidB counts bytes: byte 3 of "abc" (UTF-16LE) is the low byte of "b".
        let out = mid_b_stmt(&[vs("abc"), Variant::from_i32(3), vs("z")]).unwrap();
        assert_eq!(out.as_bstr().unwrap().payload_bytes(), b"a\0z\0c\0");
    }

    #[test]
    fn byte_functions_work_on_utf16_bytes() {
        assert_eq!(asc_b(&[vs("A")]).unwrap().as_u8(), Some(65));
        assert_eq!(
            chr_b(&[Variant::from_i32(65)])
                .unwrap()
                .as_bstr()
                .unwrap()
                .payload_bytes(),
            b"A"
        );
        assert_eq!(instr_b(&[vs("abc"), vs("b")]).unwrap().as_i32(), Some(3));
        assert_eq!(
            mid_b(&[vs("abc"), Variant::from_i32(3), Variant::from_i32(2)])
                .unwrap()
                .as_bstr()
                .unwrap()
                .payload_bytes(),
            b"b\0"
        );
    }

    #[test]
    fn financial_guards_and_rounding() {
        assert_eq!(
            pmt(&[vf64(0.1), vf64(0.0), vf64(1000.0)]).unwrap_err().code,
            5
        );
        assert_eq!(sln(&[vf64(1.0), vf64(0.0), vf64(0.0)]).unwrap_err().code, 5);
        let due = fv(&[vf64(0.1), vf64(10.0), vf64(-100.0), vf64(0.0), vf64(2.0)]).unwrap();
        assert!((due.as_f64().unwrap() - 1753.1167061).abs() < 1e-6);
        // Round keeps its argument type.
        let cur = round(&[Variant::from_currency_scaled_i64(25_000)]).unwrap();
        assert_eq!(cur.as_currency_scaled_i64(), Some(20_000));
        let single = round(&[Variant::from_f32(1.25), Variant::from_i32(1)]).unwrap();
        assert_eq!(single.as_f32(), Some(1.2));
    }

    #[test]
    fn round_excel_types_digit_limit_and_signed_zero() {
        let date = round(&[Variant::from_date_f64(2.5)]).unwrap();
        assert_eq!(date.vtype(), VarType::Date);
        assert_eq!(date.as_date_f64(), Some(2.0));
        assert_eq!(
            round(&[Variant::from_bool(true)]).unwrap(),
            Variant::from_i16(-1)
        );
        assert_eq!(round(&[Variant::empty()]).unwrap(), Variant::from_i16(0));
        for value in [
            vf64(2.5),
            Variant::from_f32(2.5),
            Variant::from_date_f64(2.5),
        ] {
            assert_eq!(round(&[value, vi32(23)]).unwrap_err().code, 5);
        }
        assert_eq!(
            round(&[Variant::from_u8(1), vi32(23)]).unwrap(),
            Variant::from_u8(1)
        );
        for (value, digits, bits) in [(-0.05, 1, 1u64 << 63), (-0.49, 0, 0), (-1e-300, 5, 0)] {
            assert_eq!(
                round(&[vf64(value), vi32(digits)])
                    .unwrap()
                    .as_f64()
                    .unwrap()
                    .to_bits(),
                bits
            );
        }
    }

    #[test]
    fn split_honours_limit_and_compare() {
        // No limit → all substrings.
        assert_eq!(split_(&[vs("a,b,c"), vs(",")]), ["a", "b", "c"]);
        // limit=2 → the last element holds the unsplit remainder.
        assert_eq!(
            split_(&[vs("a,b,c"), vs(","), Variant::from_i32(2)]),
            ["a", "b,c"]
        );
        // limit=1 → the whole string.
        assert_eq!(
            split_(&[vs("a,b,c"), vs(","), Variant::from_i32(1)]),
            ["a,b,c"]
        );
        // limit=0 → an empty array.
        assert!(split_(&[vs("a,b,c"), vs(","), Variant::from_i32(0)]).is_empty());
        // Text compare (mode 1): split on "x" case-insensitively, original case preserved.
        assert_eq!(
            split_(&[
                vs("aXbxC"),
                vs("x"),
                Variant::from_i32(-1),
                Variant::from_i32(1)
            ]),
            ["a", "b", "C"]
        );
        // Binary compare (default): only the lowercase "x" splits.
        assert_eq!(split_(&[vs("aXbxC"), vs("x")]), ["aXb", "C"]);
    }

    #[test]
    fn like_charlist() {
        assert!(like_("abc", "[a-c]bc"));
        assert!(like_("Abc", "[A-Z]*"));
        assert!(like_("x", "[!a-c]"));
        assert!(!like_("b", "[!a-c]"));
        assert!(like_("a]b", "a[]]b")); // literal ']' as first list member
        assert!(like_("3", "#"));
        assert!(!like_("z", "[0-9]"));
    }

    #[test]
    fn instr_start_and_compare() {
        assert_eq!(instr_(&[vs("hello world"), vs("o")], false), 5);
        // Leading numeric `start` = 6 → first 'o' at or after position 6.
        assert_eq!(
            instr_(&[Variant::from_i32(6), vs("hello world"), vs("o")], false),
            8
        );
        // InStrRev finds the last 'o'.
        assert_eq!(instr_(&[vs("hello world"), vs("o")], true), 8);
        // Text compare: per VBA `compare` requires `start`, so the 4-arg form
        // `InStr(1, "ABC", "b", 1)` is case-insensitive → 2.
        assert_eq!(
            instr_(
                &[
                    Variant::from_i32(1),
                    vs("ABC"),
                    vs("b"),
                    Variant::from_i32(1)
                ],
                false
            ),
            2
        );
        // Binary compare (default): no match for differing case.
        assert_eq!(instr_(&[vs("ABC"), vs("b")], false), 0);
    }

    #[test]
    fn instr_start_is_arity_not_type() {
        // 2 args is always `(string1, string2)` — even when `string1` is a numeric string,
        // it is NOT a leading `start`. `InStr("12", "2")` finds '2' at position 2.
        assert_eq!(instr_(&[vs("12"), vs("2")], false), 2);
    }

    #[test]
    fn instr_rev_honours_start_and_compare() {
        // Last 'a' overall is at 7; with start=4 the search is limited to "abca" → 4.
        assert_eq!(instr_(&[vs("abcabca"), vs("a")], true), 7);
        assert_eq!(
            instr_(&[vs("abcabca"), vs("a"), Variant::from_i32(4)], true),
            4
        );
        // compare is arg 4 (after start): text compare finds 'B' case-insensitively.
        assert_eq!(
            instr_(
                &[
                    vs("aBcaBc"),
                    vs("b"),
                    Variant::from_i32(-1),
                    Variant::from_i32(1)
                ],
                true
            ),
            5
        );
    }

    /// Excel 16.0.20625 (P_InStr57): with the LCIDs of a fixed list, sharp s searches as `ss` and
    /// a match may start or end inside it; Japanese and `vbTextCompare` keep sharp s as one
    /// character.
    #[test]
    fn instr_lcid_sharp_s_matches_inside_ss() {
        const COMPARE: [i32; 6] = [1031, 2055, 1033, 1041, 1055, 1];
        const FOUND: fn(i32) -> [i32; 6] = |at| [at, at, at, 0, at, 0];
        let rows: &[(&str, &str, [i32; 6], [i32; 6])] = &[
            ("Stra\u{DF}e", "SS", FOUND(5), FOUND(5)),
            ("Stra\u{DF}e", "s", [1; 6], [5, 5, 5, 1, 5, 1]),
            ("Stra\u{DF}e", "sse", FOUND(5), FOUND(5)),
            ("Stra\u{DF}e", "as", FOUND(4), FOUND(4)),
            ("strasse", "\u{DF}", FOUND(5), FOUND(5)),
            ("xssy", "\u{DF}y", FOUND(2), FOUND(2)),
            ("\u{DF}\u{DF}", "ssss", FOUND(1), FOUND(1)),
            ("\u{DF}\u{DF}", "sss", FOUND(1), FOUND(1)),
            ("a\u{DF}", "as", FOUND(1), FOUND(1)),
            ("\u{DF}a", "sa", FOUND(1), FOUND(1)),
            ("\u{DF}", "s", FOUND(1), FOUND(1)),
            ("\u{DF}", "ss", FOUND(1), FOUND(1)),
            ("s", "\u{DF}", [0; 6], [0; 6]),
        ];
        for &(hay, needle, forward, reverse) in rows {
            for (i, compare) in COMPARE.into_iter().map(Variant::from_i32).enumerate() {
                let one = Variant::from_i32(1);
                let args = [one, vs(hay), vs(needle), compare.clone()];
                assert_eq!(
                    instr_(&args, false),
                    forward[i],
                    "InStr {hay:?} {needle:?} {i}"
                );
                let args = [vs(hay), vs(needle), Variant::from_i32(-1), compare];
                assert_eq!(
                    instr_(&args, true),
                    reverse[i],
                    "InStrRev {hay:?} {needle:?} {i}"
                );
            }
        }
    }

    fn isnum(v: Variant) -> bool {
        is_numeric(&[v]).unwrap().as_bool().unwrap()
    }

    #[test]
    fn is_numeric_of_strings_and_values() {
        // Numeric strings (the bug fix): decimal / sign / dot / exponent / whitespace.
        assert!(isnum(vs("42")));
        assert!(isnum(vs("3.14")));
        assert!(isnum(vs("-1.5e3")));
        assert!(isnum(vs("  7  ")));
        assert!(isnum(vs("+1.5")));
        assert!(isnum(vs(".5")));
        // VBA hex/octal literals.
        assert!(isnum(vs("&HFF")));
        assert!(!isnum(vs("&H1F&"))); // conversion grammar rejects type suffixes
        assert!(isnum(vs("&O17")));
        assert!(isnum(vs("&777"))); // bare-& octal
        // Non-numeric strings.
        assert!(!isnum(vs("12a")));
        assert!(!isnum(vs("")));
        assert!(!isnum(vs("abc")));
        assert!(!isnum(vs("nan"))); // Rust spelling VBA rejects
        assert!(!isnum(vs("inf")));
        assert!(!isnum(vs("&HZZ"))); // bad hex digits
        assert!(!isnum(vs("&H"))); // empty hex body
        // Genuine numeric subtypes and Empty are numeric (the VarType check).
        assert!(isnum(Variant::from_i32(42)));
        assert!(isnum(Variant::from_f64(3.5)));
        assert!(isnum(Variant::empty()));
        // Boolean IS numeric (Excel: `IsNumeric(True)`); Date and Null are not.
        assert!(isnum(Variant::from_bool(true)));
        assert!(isnum(Variant::from_bool(false)));
        assert!(!isnum(Variant::from_date_f64(45000.0))); // a Date-typed Variant
        assert!(!isnum(Variant::null()));
    }

    #[test]
    fn cverr_accepts_unsigned_error_code_range_only() {
        assert_eq!(
            cverr(&[Variant::from_i32(0)]).unwrap().as_error_code(),
            Some(0)
        );
        assert_eq!(
            cverr(&[Variant::from_i32(0xFFFF)]).unwrap().as_error_code(),
            Some(0xFFFF)
        );
        let low = cverr(&[Variant::from_i32(-1)]).unwrap_err();
        assert_eq!(low.code, 5);
        assert_eq!(low.message, default_error_message(5));
        let high = cverr(&[Variant::from_i32(0x1_0000)]).unwrap_err();
        assert_eq!(high.code, 5);
        assert_eq!(high.message, default_error_message(5));
    }

    #[test]
    fn partition_formats_documented_ranges() {
        assert_eq!(
            partition_(&[
                Variant::from_i32(-1),
                Variant::from_i32(0),
                Variant::from_i32(99),
                Variant::from_i32(5),
            ]),
            "   : -1"
        );
        assert_eq!(
            partition_(&[
                Variant::from_i32(0),
                Variant::from_i32(0),
                Variant::from_i32(99),
                Variant::from_i32(5),
            ]),
            "  0:  4"
        );
        assert_eq!(
            partition_(&[
                Variant::from_i32(99),
                Variant::from_i32(0),
                Variant::from_i32(99),
                Variant::from_i32(5),
            ]),
            " 95: 99"
        );
        assert_eq!(
            partition_(&[
                Variant::from_i32(100),
                Variant::from_i32(0),
                Variant::from_i32(99),
                Variant::from_i32(5),
            ]),
            "100:   "
        );
        assert_eq!(
            partition_(&[
                Variant::from_i32(1000),
                Variant::from_i32(100),
                Variant::from_i32(1010),
                Variant::from_i32(20),
            ]),
            "1000:1010"
        );
        assert_eq!(
            partition_(&[
                Variant::from_i32(100),
                Variant::from_i32(0),
                Variant::from_i32(1000),
                Variant::from_i32(1),
            ]),
            " 100: 100"
        );
    }

    #[test]
    fn partition_rounds_nulls_and_rejects_invalid_ranges() {
        assert_eq!(
            partition(&[
                Variant::from_f64(2.5),
                Variant::from_i32(0),
                Variant::from_i32(10),
                Variant::from_i32(2),
            ])
            .unwrap()
            .as_bstr()
            .unwrap()
            .as_str(),
            " 2: 3"
        );
        assert_eq!(
            partition(&[
                Variant::from_f64(3.5),
                Variant::from_i32(0),
                Variant::from_i32(10),
                Variant::from_i32(2),
            ])
            .unwrap()
            .as_bstr()
            .unwrap()
            .as_str(),
            " 4: 5"
        );
        assert_eq!(
            partition(&[
                Variant::null(),
                Variant::from_i32(0),
                Variant::from_i32(10),
                Variant::from_i32(2),
            ])
            .unwrap()
            .vtype(),
            VarType::Null
        );
        assert_eq!(
            partition(&[
                Variant::from_i32(1),
                Variant::from_i32(-1),
                Variant::from_i32(10),
                Variant::from_i32(2),
            ])
            .unwrap_err()
            .code,
            5
        );
        assert_eq!(
            partition(&[
                Variant::from_i32(1),
                Variant::from_i32(0),
                Variant::from_i32(0),
                Variant::from_i32(2),
            ])
            .unwrap_err()
            .code,
            5
        );
        assert_eq!(
            partition(&[
                Variant::from_i32(1),
                Variant::from_i32(0),
                Variant::from_i32(10),
                Variant::from_i32(0),
            ])
            .unwrap_err()
            .code,
            5
        );
        assert_eq!(
            partition(&[Variant::null()]).unwrap_err().code,
            5,
            "missing arguments are not masked by an earlier Null"
        );
    }

    fn chr_(id_args: &[Variant], wide: bool) -> String {
        let r = if wide { chr_w(id_args) } else { chr(id_args) };
        as_str(&r.unwrap()).unwrap()
    }
    fn asc_(s: &str, wide: bool) -> i32 {
        let r = if wide { asc_w(&[vs(s)]) } else { asc(&[vs(s)]) };
        let value = r.unwrap();
        value
            .as_i32()
            .or_else(|| value.as_i16().map(i32::from))
            .unwrap()
    }

    #[test]
    fn chr_asc_ansi_vs_wide() {
        // ASCII (the common case) is identical for both variants.
        assert_eq!(chr_(&[Variant::from_i32(65)], false), "A");
        assert_eq!(chr_(&[Variant::from_i32(65)], true), "A");
        assert_eq!(asc_("A", false), 65);
        assert_eq!(asc_("A", true), 65);

        // 128..255: Chr decodes through the system ANSI codec — on the dev/CI host
        // (CP-1252 Windows ACP, or the off-Windows CP-1252 fallback) 150 → en-dash —
        // while ChrW is always the raw code point.
        assert_eq!(chr_(&[Variant::from_i32(150)], false), "\u{2013}"); // –
        assert_eq!(chr_(&[Variant::from_i32(150)], true), "\u{0096}"); // U+0096
        assert_ne!(
            chr_(&[Variant::from_i32(150)], false),
            chr_(&[Variant::from_i32(150)], true)
        );
        // Asc is the system-ANSI byte (150 on a CP-1252 host); AscW is the code point.
        assert_eq!(asc_("\u{2013}", false), 150); // en-dash → ANSI byte 150
        assert_eq!(asc_("\u{2013}", true), 8211); // en-dash → U+2013

        // ChrW accepts the Unicode code point directly.
        assert_eq!(chr_(&[Variant::from_i32(8364)], true), "\u{20AC}");
        // € round-trips: AscW is the code point, Asc is the CP-1252 byte 128.
        assert_eq!(asc_("\u{20AC}", true), 8364);
        assert_eq!(asc_("\u{20AC}", false), 128);

        // AscW returns an Integer (i16): code points > 32767 come back negative.
        assert_eq!(asc_("\u{8000}", true), (0x8000_u16 as i16) as i32);
        // Asc of an unmappable char is 63 ("?").
        assert_eq!(asc_("\u{4E2D}", false), 63);
    }

    #[test]
    fn str_comp_distinguishes_lone_surrogates() {
        // VBA strings are binary UTF-16 code-unit sequences; StrComp must NOT fold distinct
        // lone surrogate halves to U+FFFD (the lossy `as_str` path did, making them compare
        // equal). Binary mode (no third arg).
        let high = Variant::from_utf16_units(&[0xD800]);
        let low = Variant::from_utf16_units(&[0xDC00]);
        let same = Variant::from_utf16_units(&[0xD800]);
        // Distinct halves are unequal; 0xD800 < 0xDC00 by code unit, equal halves compare 0.
        assert_eq!(
            str_comp(&[high.clone(), low.clone()])
                .unwrap()
                .as_i16()
                .unwrap(),
            -1
        );
        assert_eq!(str_comp(&[low, high.clone()]).unwrap().as_i16().unwrap(), 1);
        assert_eq!(str_comp(&[high, same]).unwrap().as_i16().unwrap(), 0);
        // Text mode (compare = 1) still ASCII case-folds without disturbing surrogates.
        let upper = Variant::from_string("A".to_string());
        let lower = Variant::from_string("a".to_string());
        assert_eq!(
            str_comp(&[upper, lower, Variant::from_i32(1)])
                .unwrap()
                .as_i16()
                .unwrap(),
            0
        );
    }

    #[test]
    fn rnd_deterministic_bounded_and_repeatable() {
        let mut a = LibContext::default();
        let mut b = LibContext::default();
        // `Rnd` returns a Single; use the coercing helper to read it.
        let x = as_f64(&rnd(&[], &mut a).unwrap()).unwrap();
        let y = as_f64(&rnd(&[], &mut b).unwrap()).unwrap();
        assert_eq!(x, y, "default seed is deterministic");
        assert_eq!(a.rng_state, 0xB4_9E_C3);
        assert_eq!(x, 0.7055475115776062);
        assert!((0.0..1.0).contains(&x), "result in [0,1): {x}");
        let second = as_f64(&rnd(&[], &mut a).unwrap()).unwrap();
        assert_eq!(a.rng_state, 0x88_8E_7A);
        assert_eq!(second, 0.5334240198135376);
        // Rnd(0) repeats the most recent value without advancing.
        let again = as_f64(&rnd(&[Variant::from_i32(0)], &mut a).unwrap()).unwrap();
        assert_eq!(second, again);
    }

    #[test]
    fn rnd_negative_and_randomize_match_excel_seed_states() {
        let mut ctx = LibContext::default();
        let negative = as_f64(&rnd(&[Variant::from_i32(-1)], &mut ctx).unwrap()).unwrap();
        assert_eq!(ctx.rng_state, 0x39_58_86);
        assert_eq!(negative, 0.2240070104598999);
        let next = as_f64(&rnd(&[], &mut ctx).unwrap()).unwrap();
        assert_eq!(ctx.rng_state, 0x09_2D_31);
        assert_eq!(next, 0.035845816135406494);

        let mut repeatable = LibContext::default();
        let _ = rnd(&[Variant::from_i32(-1)], &mut repeatable).unwrap();
        randomize(&[Variant::from_i32(1)], &mut repeatable).unwrap();
        assert_eq!(repeatable.rng_state, 0x3F_F0_86);
        let first = as_f64(&rnd(&[], &mut repeatable).unwrap()).unwrap();
        assert_eq!(repeatable.rng_state, 0x55_65_31);
        assert_eq!(first, 0.3335753083229065);
        let second = as_f64(&rnd(&[], &mut repeatable).unwrap()).unwrap();
        assert_eq!(repeatable.rng_state, 0x11_73_30);
        assert_eq!(second, 0.06816387176513672);
    }

    #[test]
    fn rnd_matches_excel_full_period() {
        // P_Rnd.34: the next value after the 2^24-state cycle repeats the first.
        let mut ctx = LibContext::default();
        let first = rnd(&[Variant::from_i32(-1)], &mut ctx).unwrap();
        for _ in 1..16_777_216 {
            rng_step(&mut ctx);
        }
        let repeated = rnd(&[], &mut ctx).unwrap();
        assert_eq!(first.as_f32().unwrap().to_bits(), 0x3E65_6218);
        assert_eq!(first.as_f32(), repeated.as_f32());
    }

    #[test]
    fn financial_cashflow_functions_reject_scalar_values() {
        assert_eq!(
            npv(&[Variant::from_i32(0), Variant::from_i32(10)])
                .unwrap_err()
                .code,
            13
        );
        assert_eq!(irr(&[Variant::from_i32(50)]).unwrap_err().code, 13);
        assert_eq!(
            mirr(&[
                Variant::from_i32(70),
                Variant::from_i32(10),
                Variant::from_i32(12),
            ])
            .unwrap_err()
            .code,
            13
        );
    }

    #[test]
    fn nper_excel_logarithm_order_and_domain() {
        for (rate, payment, present, bits) in [
            (0.05 / 12.0, -200.0, 10000.0, 0x404C_1796_D6F4_A714),
            (1e-12, -100.0, 1000.0, 0x4024_01D1_9EB1_60F0),
        ] {
            assert_eq!(
                nper(&[vf64(rate), vf64(payment), vf64(present)])
                    .unwrap()
                    .as_f64()
                    .unwrap()
                    .to_bits(),
                bits
            );
        }
        assert_eq!(
            nper(&[vf64(-1.0), vf64(-100.0), vf64(1000.0)])
                .unwrap_err()
                .code,
            5
        );
        assert_eq!(
            nper(&[vf64(0.0), vf64(0.0), vf64(1000.0)])
                .unwrap_err()
                .code,
            5
        );
    }

    #[test]
    fn irr_excel_convergence_and_error_cases() {
        let flows = |values: &[f64]| {
            Variant::from_safearray(
                SafeArray::from_typed_variants(
                    calcvba_runtime::safe_array::VT_R8_VALUE,
                    values.iter().copied().map(vf64).collect(),
                )
                .unwrap(),
            )
        };
        let series = flows(&[-100.0, 30.0, 40.0, 50.0, 60.0]);
        for (guess, bits) in [(0.5, 0x3FCF_DB68_EA9C_0B5B), (-0.5, 0x3FCF_DB68_EA9C_0995)] {
            assert_eq!(
                irr(&[series.clone(), vf64(guess)])
                    .unwrap()
                    .as_f64()
                    .unwrap()
                    .to_bits(),
                bits
            );
        }
        assert_eq!(irr(&[series.clone(), vf64(100.0)]).unwrap_err().code, 5);
        assert_eq!(irr(&[series.clone(), vf64(-1.0)]).unwrap_err().code, 5);
        assert_eq!(irr(&[series, Variant::null()]).unwrap_err().code, 94);
        for values in [&[-1000.0, 1.0][..], &[-100.0, 0.0001], &[0.0, 0.0]] {
            assert_eq!(irr(&[flows(values)]).unwrap_err().code, 5);
        }
        assert_eq!(
            irr(&[Variant::unallocated_array(
                calcvba_runtime::safe_array::VT_R8_VALUE
            )])
            .unwrap_err()
            .code,
            5
        );
    }

    #[test]
    fn mirr_excel_ordered_cashflows_and_errors() {
        let flows = |values: &[f64]| {
            Variant::from_safearray(SafeArray::from_variants(
                values.iter().copied().map(vf64).collect(),
            ))
        };
        for (values, finance, reinvest, bits) in [
            (
                &[-120000.0, 39000.0, 30000.0, 21000.0, 37000.0, 46000.0][..],
                0.1,
                0.12,
                0x3FC0_23DA_3B11_CED0,
            ),
            (
                &[-100.0, 300.0, -300.0, 150.0],
                0.1,
                0.12,
                0x3FC2_EF92_009E_4178,
            ),
        ] {
            assert_eq!(
                mirr(&[flows(values), vf64(finance), vf64(reinvest)])
                    .unwrap()
                    .as_f64()
                    .unwrap()
                    .to_bits(),
                bits
            );
        }
        let mixed = flows(&[-100.0, 50.0, 60.0]);
        for (finance, reinvest) in [(-1.0, 0.12), (0.1, -1.0)] {
            assert_eq!(
                mirr(&[mixed.clone(), vf64(finance), vf64(reinvest)])
                    .unwrap_err()
                    .code,
                5
            );
        }
        for values in [&[10.0, 20.0, 30.0][..], &[0.0, 0.0, 0.0]] {
            assert_eq!(
                mirr(&[flows(values), vf64(0.1), vf64(0.12)])
                    .unwrap_err()
                    .code,
                11
            );
        }
        assert_eq!(
            mirr(&[
                Variant::unallocated_array(calcvba_runtime::safe_array::VT_R8_VALUE),
                vf64(0.1),
                vf64(0.1)
            ])
            .unwrap_err()
            .code,
            5
        );
    }

    /// Every line of `conformance/excel-measurements/rate-shape/RateShape.excel.txt` (dc-bjt7v):
    /// `Rate` over the probe's grid, by IEEE bits or error number.
    #[test]
    fn rate_matches_excel_rate_shape() {
        const EXCEL: &str =
            include_str!("../../../conformance/excel-measurements/rate-shape/RateShape.excel.txt");
        // (key, nper, pmt, pv, fv, type, guess) as RateShape.bas builds them.
        type Case = (String, f64, f64, f64, f64, f64, Option<f64>);
        let mut cases: Vec<Case> = Vec::new();
        let guesses: [(&str, Option<f64>); 15] = [
            ("", None),
            ("0.1", Some(0.1)),
            ("0", Some(0.0)),
            ("0.5", Some(0.5)),
            ("1", Some(1.0)),
            ("5", Some(5.0)),
            ("10", Some(10.0)),
            ("18", Some(18.0)),
            ("18.9", Some(18.9)),
            ("19", Some(19.0)),
            ("19.1", Some(19.1)),
            ("20", Some(20.0)),
            ("25", Some(25.0)),
            ("-0.5", Some(-0.5)),
            ("100", Some(100.0)),
        ];
        for (k, g) in guesses {
            cases.push((format!("lin19_g{k}"), 1.0, 0.0, -1.0, 20.0, 0.0, g));
        }
        for (k, f) in [
            ("1.1", 1.1),
            ("1.5", 1.5),
            ("2", 2.0),
            ("3", 3.0),
            ("5", 5.0),
            ("11", 11.0),
            ("21", 21.0),
            ("50", 50.0),
            ("100", 100.0),
            ("1000", 1000.0),
            ("10000", 10000.0),
            ("1000000", 1000000.0),
        ] {
            cases.push((format!("lin_fv{k}"), 1.0, 0.0, -1.0, f, 0.0, None));
        }
        for (k, f) in [("1.21", 1.21), ("4", 4.0), ("9", 9.0), ("100", 100.0)] {
            cases.push((format!("n2_fv{k}"), 2.0, 0.0, -1.0, f, 0.0, None));
        }
        cases.push(("n3_fv8".into(), 3.0, 0.0, -1.0, 8.0, 0.0, None));
        cases.push(("n10_fv2".into(), 10.0, 0.0, -1.0, 2.0, 0.0, None));
        for (k, g) in [
            ("", None),
            ("0", Some(0.0)),
            ("-0.004", Some(-0.004)),
            ("-0.0049", Some(-0.0049)),
            ("-0.005", Some(-0.005)),
            ("0.01", Some(0.01)),
            ("0.5", Some(0.5)),
        ] {
            cases.push((format!("a360_g{k}"), 360.0, -1.0, 1000.0, 0.0, 0.0, g));
        }
        for (k, n, pmt, pv, fv, t, g) in [
            ("a10", 10.0, -100.0, 500.0, 0.0, 0.0, None),
            ("a10due", 10.0, -100.0, 500.0, 0.0, 1.0, None),
            ("a12g05", 12.0, -10.0, 100.0, 0.0, 0.0, Some(0.5)),
            ("a48", 48.0, -250.0, 10000.0, 0.0, 0.0, None),
            ("a48fv", 48.0, -250.0, 10000.0, -1000.0, 0.0, None),
            ("a5mixed", 5.0, -100.0, 300.0, 200.0, 0.0, None),
            ("a360due", 360.0, -6.0, 1000.0, 0.0, 1.0, None),
            ("a3exact", 3.0, -40.0, 100.0, 0.0, 0.0, None),
        ] {
            cases.push((k.into(), n, pmt, pv, fv, t, g));
        }
        for i in 1..=12 {
            let fv = 2f64.powi(i);
            cases.push((format!("far_n1_{i}"), 1.0, 0.0, -1.0, fv, 0.0, None));
        }
        for g in [1.0, 2.0, 5.0, 10.0, 50.0] {
            cases.push((
                format!("a360_far_g{g}"),
                360.0,
                -1.0,
                1000.0,
                0.0,
                0.0,
                Some(g),
            ));
        }
        cases.push(("noroot".into(), 10.0, 100.0, 100.0, 100.0, 0.0, None));
        cases.push(("zero_rate".into(), 10.0, -10.0, 100.0, 0.0, 0.0, None));

        let expected: Vec<(&str, &str)> = EXCEL
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(|l| {
                let (k, v) = l.trim_end().split_once('=').unwrap();
                (k, v.split('|').next().unwrap())
            })
            .collect();
        assert_eq!(expected.len(), cases.len());
        let mut wrong = Vec::new();
        for ((key, n, pmt, pv, fv, t, g), (want_key, want)) in cases.iter().zip(&expected) {
            assert_eq!(key, want_key);
            let mut args = vec![
                Variant::from_f64(*n),
                Variant::from_f64(*pmt),
                Variant::from_f64(*pv),
                Variant::from_f64(*fv),
                Variant::from_f64(*t),
            ];
            if let Some(g) = g {
                args.push(Variant::from_f64(*g));
            }
            let got = match rate(&args) {
                Ok(v) => format!("{:016X}", v.as_f64().unwrap().to_bits()),
                Err(e) => format!("ERR{}", e.code),
            };
            if got != *want {
                wrong.push(format!("{key}: Excel {want}, CalcVBA {got}"));
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }
}

#[cfg(test)]
mod byte_array_tests {
    use super::*;

    #[test]
    fn midb_reads_a_byte_array_as_the_string_of_its_bytes() {
        // Excel 16.0.20625 (ww33 win32.bas): MidB over a Byte array.
        let bytes: Vec<Variant> = [0x88u8, 0xFF, 0xFF, 0xFF, b'S', 0, b'o', 0]
            .into_iter()
            .map(Variant::from_u8)
            .collect();
        let array = Variant::from_safearray(
            SafeArray::from_typed_variants(VT_UI1_VALUE, bytes).expect("byte array"),
        );
        let text = mid_b(&[array, Variant::from_i32(5), Variant::from_i32(4)]).expect("MidB");
        assert_eq!(text.borrowed_string_bytes(), Some(&b"S\0o\0"[..]));
    }
}
