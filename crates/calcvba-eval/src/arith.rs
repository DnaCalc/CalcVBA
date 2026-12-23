//! Variant arithmetic / comparison / boolean / coercion for the primitive
//! operator opcodes. The contract (§6.2) keeps these as opcodes rather than
//! library calls because `Variant` boxing dominates the hot path.
//!
//! **Typed arithmetic.** `Add`/`Sub`/`Mul`/`Neg`/`IntDiv`/`Mod` carry a
//! [`NumericMode`] from the binder: `Checked(ty)` computes in the operands' promoted
//! fixed type and raises Overflow (error 6) when the result leaves its range;
//! `Widening` is the VBA Variant regime (Integer→Long→Double promotion, never errors).
//! Integer arithmetic is exact (computed in `i64`); only the genuinely floating result
//! types go through `f64`. Errors carry their VBA code structurally ([`ArithError`]),
//! so `Err.Number` / uncaught codes are right without string matching.

use crate::typed::{self, CheckedIntBinOp};
use calcvba_bundle::{NumericCoerceTarget, NumericMode, StringCompareMode};
use calcvba_runtime::ObjectRefExt;
use calcvba_runtime::arithmetic::DecimalOp;
use calcvba_runtime::decimal::Decimal96;
use calcvba_runtime::decimal::DecimalError;
use calcvba_runtime::variant::VarType;
use calcvba_runtime::{
    Variant, arithmetic as rt,
    coerce::{RadixTarget, coerce_to, is_date_serial, parse_vba_integer_text, parse_vba_number},
    variant_to_vba_string,
};

/// An arithmetic/coercion error carrying its VBA run-time error code.
#[derive(Debug, Clone)]
pub struct ArithError {
    pub code: i32,
    pub message: String,
}

impl ArithError {
    pub fn overflow() -> Self {
        Self {
            code: 6,
            message: "Overflow".into(),
        }
    }
    pub fn div_by_zero() -> Self {
        Self {
            code: 11,
            message: "Division by zero".into(),
        }
    }
    pub fn type_mismatch() -> Self {
        Self {
            code: 13,
            message: "Type mismatch".into(),
        }
    }
    pub fn invalid_call() -> Self {
        Self {
            code: 5,
            message: "Invalid procedure call or argument".into(),
        }
    }
    pub fn null_use() -> Self {
        Self {
            code: 94,
            message: "Invalid use of Null".into(),
        }
    }
    pub fn object_not_set() -> Self {
        Self {
            code: 91,
            message: "Object variable or With block variable not set".into(),
        }
    }
}

/// A bare message (e.g. from the runtime coercion layer) is Type mismatch (13) unless
/// re-classified explicitly by the caller.
impl From<String> for ArithError {
    fn from(message: String) -> Self {
        Self { code: 13, message }
    }
}
impl From<&str> for ArithError {
    fn from(message: &str) -> Self {
        Self {
            code: 13,
            message: message.to_string(),
        }
    }
}

impl From<DecimalError> for ArithError {
    fn from(error: DecimalError) -> Self {
        match error {
            DecimalError::Overflow => Self::overflow(),
            DecimalError::DivideByZero => Self::div_by_zero(),
            DecimalError::TypeMismatch => Self::type_mismatch(),
        }
    }
}

type R = Result<Variant, ArithError>;

/// `l op r` as a Decimal when either operand is a `Decimal` (VBA's Decimal lane).
fn decimal_lane(l: &Variant, r: &Variant, op: DecimalOp) -> Result<Option<Variant>, ArithError> {
    rt::decimal_binop(l, r, op).map_err(ArithError::from)
}

#[derive(Debug, Clone, Copy)]
pub enum CmpOp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

pub fn is_null(v: &Variant) -> bool {
    matches!(v.vtype(), VarType::Null)
}

fn is_object_nothing(v: &Variant) -> bool {
    if v.vtype() != VarType::Object {
        return false;
    }
    // An object the runtime did not make has no identity number and is still an object.
    v.as_object_ref()
        .is_none_or(|object| object.is_nothing_placeholder())
}

fn reject_object_nothing(l: &Variant, r: &Variant) -> Result<(), ArithError> {
    if is_object_nothing(l) || is_object_nothing(r) {
        return Err(ArithError::object_not_set());
    }
    Ok(())
}

pub fn as_string(v: &Variant) -> String {
    variant_to_vba_string(v)
        .map(|b| b.as_str())
        .unwrap_or_default()
}

/// Read any numeric Variant as `f64` (the robust path: read `Double`/`Single`/
/// `LongLong`/`Currency` directly, route the rest through `Double`).
fn read_f64(v: &Variant) -> Result<f64, ArithError> {
    if let Some(x) = v.as_f64() {
        return Ok(x);
    }
    if let Some(x) = v.as_f32() {
        return Ok(f64::from(x));
    }
    if let Some(x) = v.as_i64() {
        return Ok(x as f64);
    }
    if let Some(x) = v.as_currency_scaled_i64() {
        return Ok(x as f64 / 10_000.0);
    }
    if let Some(x) = v.as_proc_ref() {
        return Ok(x as f64);
    }
    coerce_to(v, VarType::Double)?
        .as_f64()
        .ok_or_else(ArithError::type_mismatch)
}

/// Decode a short ASCII String Variant into a stack buffer with zero heap allocations,
/// falling back to `as_string` for non-ASCII or >64-unit strings.
#[inline]
fn with_string_text<R>(v: &Variant, f: impl FnOnce(&str) -> R) -> R {
    if let Some(units) = v.borrowed_string_units()
        && units.len() <= 64
    {
        let mut buf = [0u8; 64];
        let mut ascii = true;
        for (dst, &u) in buf.iter_mut().zip(units.iter()) {
            if u < 0x80 {
                *dst = u as u8;
            } else {
                ascii = false;
                break;
            }
        }
        if ascii {
            // SAFETY: every byte in `buf[..units.len()]` is `< 0x80`, hence valid UTF-8.
            let text = unsafe { std::str::from_utf8_unchecked(&buf[..units.len()]) };
            return f(text);
        }
    }
    let owned = as_string(v);
    f(&owned)
}

/// Numeric value for arithmetic: `Empty`→0, `Boolean`→0/-1, numeric strings
/// parsed. `Null` is the caller's responsibility.
pub fn num(v: &Variant) -> Result<f64, ArithError> {
    match v.vtype() {
        VarType::Empty => Ok(0.0),
        VarType::Null => Err(ArithError::null_use()),
        VarType::Object if is_object_nothing(v) => Err(ArithError::object_not_set()),
        VarType::Boolean => Ok(if v.as_bool().unwrap_or(false) {
            -1.0
        } else {
            0.0
        }),
        VarType::String => with_string_text(v, parse_vba_number).map_err(|e| {
            if e.code() == 6 {
                ArithError::overflow()
            } else {
                ArithError::type_mismatch()
            }
        }),
        _ => read_f64(v),
    }
}

/// Hex or octal text as a conversion to `target` reads it; `None` for any other value (see
/// [`calcvba_runtime::coerce::radix_text`]).
fn radix_of(v: &Variant, target: RadixTarget) -> Result<Option<i64>, ArithError> {
    if v.vtype() != VarType::String {
        return Ok(None);
    }
    with_string_text(v, |text| calcvba_runtime::coerce::radix_text(text, target))
        .transpose()
        .map_err(|e| {
            if e.code() == 6 {
                ArithError::overflow()
            } else {
                ArithError::type_mismatch()
            }
        })
}

/// [`int`], with hex and octal text read as a conversion to `target` reads it.
fn int_of(v: &Variant, target: RadixTarget) -> Result<i64, ArithError> {
    match radix_of(v, target)? {
        Some(n) => Ok(n),
        None => int(v),
    }
}

/// Integer value with VBA banker's rounding.
pub fn int(v: &Variant) -> Result<i64, ArithError> {
    if let Some(x) = v.as_i64() {
        return Ok(x);
    }
    if let Some(x) = v.as_i32() {
        return Ok(i64::from(x));
    }
    if let Some(x) = v.as_proc_ref() {
        return i64::try_from(x).map_err(|_| ArithError::overflow());
    }
    // A Decimal rounds exactly (half to even); a digit string keeps digits beyond 2^53.
    if let Some(d) = v.as_decimal96() {
        return d
            .round_scaled_i128(0)
            .and_then(|n| i64::try_from(n).ok())
            .ok_or_else(ArithError::overflow);
    }
    if v.vtype() == VarType::String
        && let Some(n) = with_string_text(v, parse_vba_integer_text)
    {
        return Ok(n);
    }
    let d = num(v)?;
    if !d.is_finite() || d.abs() >= 9.223_372_036_854_775e18 {
        return Err(ArithError::overflow());
    }
    Ok(d.round_ties_even() as i64)
}

/// VBA condition truthiness: `Null`/`Empty`/0/`False` are false.
pub fn is_truthy(v: &Variant) -> Result<bool, ArithError> {
    match v.vtype() {
        VarType::Null | VarType::Empty => Ok(false),
        VarType::Boolean => Ok(v.as_bool().unwrap_or(false)),
        _ => Ok(num(v)? != 0.0),
    }
}

fn long_or_double(value: i64) -> Variant {
    if value >= i64::from(i32::MIN) && value <= i64::from(i32::MAX) {
        Variant::from_i32(value as i32)
    } else {
        Variant::from_f64(value as f64)
    }
}

// ── Typed arithmetic (mode-driven) ────────────────────────────────────────────

/// Is `ty` an integer type computed exactly in `i64`? (vs. a floating result type
/// that goes through `f64`).
fn is_integer_target(ty: NumericCoerceTarget) -> bool {
    matches!(
        ty,
        NumericCoerceTarget::Byte
            | NumericCoerceTarget::Integer
            | NumericCoerceTarget::Long
            | NumericCoerceTarget::LongLong
    )
}

/// A `Checked(ty)` binary op: integer types compute exactly in `i64` (a `None` from the
/// checked op = `i64` overflow → Overflow); floating types compute in `f64`. The raw
/// result is then narrowed to `ty` (range-checked + tagged) via [`coerce_numeric`].
fn checked_binop(
    l: &Variant,
    r: &Variant,
    ty: NumericCoerceTarget,
    int_op: CheckedIntBinOp,
    float_op: impl Fn(f64, f64) -> f64,
) -> R {
    if is_null(l) || is_null(r) {
        return Ok(Variant::null());
    }
    let raw = if is_integer_target(ty) {
        Variant::from_i64(typed::checked_i64_binop(int_op, int(l)?, int(r)?)?)
    } else {
        Variant::from_f64(float_op(num(l)?, num(r)?))
    };
    coerce_numeric(&raw, ty)
}

pub fn add(l: &Variant, r: &Variant, mode: NumericMode) -> R {
    match mode {
        NumericMode::Checked(NumericCoerceTarget::Currency) => currency_add(l, r),
        NumericMode::Checked(ty) => checked_binop(l, r, ty, CheckedIntBinOp::Add, typed::f64_add),
        NumericMode::Widening => widening_add(l, r),
    }
}

pub fn sub(l: &Variant, r: &Variant, mode: NumericMode) -> R {
    match mode {
        NumericMode::Checked(NumericCoerceTarget::Currency) => currency_sub(l, r),
        NumericMode::Checked(ty) => checked_binop(l, r, ty, CheckedIntBinOp::Sub, typed::f64_sub),
        NumericMode::Widening => widening_sub(l, r),
    }
}

pub fn mul(l: &Variant, r: &Variant, mode: NumericMode) -> R {
    match mode {
        NumericMode::Checked(NumericCoerceTarget::Currency) => currency_mul(l, r),
        NumericMode::Checked(ty) => checked_binop(l, r, ty, CheckedIntBinOp::Mul, typed::f64_mul),
        NumericMode::Widening => widening_mul(l, r),
    }
}

/// The binary operators [`number_pair`] answers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NumberOp {
    Add,
    Sub,
    Mul,
    Div,
}

/// The value of a String that is a short plain integer (`"-42"`); `None` for any other text,
/// which the general conversion reads.
#[inline]
pub fn small_integer_text(units: &[u16]) -> Option<f64> {
    if units.is_empty() || units.len() > 16 {
        return None;
    }
    let (neg, digits) = match units[0] {
        0x002D => (true, &units[1..]),
        0x002B => (false, &units[1..]),
        _ => (false, units),
    };
    if digits.is_empty() || digits.len() > 15 {
        return None;
    }
    let mut acc: i64 = 0;
    for &u in digits {
        if !(0x0030..=0x0039).contains(&u) {
            return None;
        }
        acc = acc * 10 + i64::from(u - 0x0030);
    }
    // Negate as a Double, as the general path does: "-0" is -0, not +0.
    let magnitude = acc as f64;
    Some(if neg { -magnitude } else { magnitude })
}

/// The common pairs of numbers, without the general promotion rules: Long with Long, Integer or
/// Empty; Double with those; and a Double operator's operands. The answer is the one [`add`],
/// [`sub`], [`mul`] and [`div`] give. `None`, for every other pair and for a result that
/// overflows, means to ask them. Double arithmetic here is binary64, as theirs is.
#[inline]
pub fn number_pair(op: NumberOp, l: &Variant, r: &Variant, mode: NumericMode) -> Option<Variant> {
    const EMPTY: u16 = VarType::Empty as u16;
    const INTEGER: u16 = VarType::Integer as u16;
    const LONG: u16 = VarType::Long as u16;
    const DOUBLE: u16 = VarType::Double as u16;
    const STRING: u16 = VarType::String as u16;
    fn double(value: &Variant) -> Option<f64> {
        match value.raw_vt() {
            DOUBLE => value.as_f64(),
            LONG => value.as_i32().map(f64::from),
            INTEGER => value.as_i16().map(f64::from),
            EMPTY => Some(0.0),
            _ => None,
        }
    }
    fn long(value: &Variant) -> Option<i32> {
        match value.raw_vt() {
            LONG => value.as_i32(),
            INTEGER => value.as_i16().map(i32::from),
            EMPTY => Some(0),
            _ => None,
        }
    }
    let doubles = |a: f64, b: f64| {
        let value = match op {
            NumberOp::Add => a + b,
            NumberOp::Sub => a - b,
            NumberOp::Mul => a * b,
            NumberOp::Div if b != 0.0 => a / b,
            NumberOp::Div => return None,
        };
        value.is_finite().then(|| Variant::from_f64(value))
    };
    if op == NumberOp::Div || mode == NumericMode::Checked(NumericCoerceTarget::Double) {
        return doubles(double(l)?, double(r)?);
    }
    if mode != NumericMode::Widening {
        return None;
    }
    let (left, right) = (l.raw_vt(), r.raw_vt());
    let text = left == STRING || right == STRING;
    if !text && (left == DOUBLE || right == DOUBLE) {
        return doubles(double(l)?, double(r)?);
    }
    if !text && (left == LONG || right == LONG) {
        let (a, b) = (long(l)?, long(r)?);
        let value = match op {
            NumberOp::Add => a.checked_add(b),
            NumberOp::Sub => a.checked_sub(b),
            _ => a.checked_mul(b),
        };
        return value.map(Variant::from_i32);
    }
    let number = |value: &Variant| match value.raw_vt() {
        STRING => value.borrowed_string_units().and_then(small_integer_text),
        EMPTY => None,
        _ => double(value),
    };
    if (left == STRING) != (right == STRING) {
        return doubles(number(l)?, number(r)?);
    }
    None
}

pub fn neg(v: &Variant, mode: NumericMode) -> R {
    if is_null(v) {
        return Ok(Variant::null());
    }
    match mode {
        NumericMode::Checked(ty) if is_integer_target(ty) => {
            coerce_numeric(&Variant::from_i64(typed::checked_i64_neg(int(v)?)?), ty)
        }
        // Exact scaled negation: going through f64 loses the last Currency digit near the limits.
        NumericMode::Checked(NumericCoerceTarget::Currency) => {
            checked_currency(-currency_operand(v)?)
        }
        NumericMode::Checked(ty) => coerce_numeric(&Variant::from_f64(-num(v)?), ty),
        NumericMode::Widening if is_object_nothing(v) => Err(ArithError::object_not_set()),
        NumericMode::Widening if v.vtype() == VarType::Currency => {
            checked_currency(-currency_operand(v)?)
        }
        NumericMode::Widening => rt::neg(v).map_err(ArithError::from),
    }
}

/// The result tag for `\` / `Mod`. The binder emits `Checked(ty)` for typed operands; in the
/// Variant regime the result takes the wider integer subtype of the operands (`Byte` < `Integer`
/// < `Long` < `LongLong`, `Empty` and `Boolean` counting as `Integer` and any non-integer subtype
/// as `Long`).
fn int_result_type(mode: NumericMode, l: &Variant, r: &Variant) -> NumericCoerceTarget {
    match mode {
        NumericMode::Checked(ty) => ty,
        NumericMode::Widening => {
            let rank = |v: &Variant| match v.vtype() {
                VarType::Byte => 0,
                VarType::Integer | VarType::Boolean | VarType::Empty => 1,
                VarType::LongLong => 3,
                // The texts "True" and "False" are Booleans here too (conv-edges.5158).
                VarType::String if logic_text_bool(v).is_some() => 1,
                _ => 2,
            };
            match rank(l).max(rank(r)) {
                0 => NumericCoerceTarget::Byte,
                1 => NumericCoerceTarget::Integer,
                2 => NumericCoerceTarget::Long,
                _ => NumericCoerceTarget::LongLong,
            }
        }
    }
}

/// An operand of `\` or `Mod`, rounded to an integer and range-checked for the operation's
/// integer width: `Long` unless the operation is `LongLong`. An operand outside that range is
/// Overflow (error 6) before any division by zero is considered.
fn int_div_operand(v: &Variant, mode: NumericMode) -> Result<i64, ArithError> {
    let value = int(v)?;
    let wide = matches!(mode, NumericMode::Checked(NumericCoerceTarget::LongLong));
    if !wide && (value < i64::from(i32::MIN) || value > i64::from(i32::MAX)) {
        return Err(ArithError::overflow());
    }
    Ok(value)
}

pub fn int_div(l: &Variant, r: &Variant, mode: NumericMode) -> R {
    if is_null(l) || is_null(r) {
        return Ok(Variant::null());
    }
    let a = int_div_operand(l, mode)?;
    let b = int_div_operand(r, mode)?;
    if b == 0 {
        return Err(ArithError::div_by_zero());
    }
    let q = typed::checked_i64_binop(CheckedIntBinOp::Div, a, b)?;
    let ty = int_result_type(mode, l, r);
    // Variants: -32768 \ -1 does not fit an Integer and is the Long 32768 (Excel, maths-edges).
    if mode == NumericMode::Widening
        && ty == NumericCoerceTarget::Integer
        && i16::try_from(q).is_err()
    {
        return coerce_numeric(&Variant::from_i64(q), NumericCoerceTarget::Long);
    }
    coerce_numeric(&Variant::from_i64(q), ty)
}

pub fn modulo(l: &Variant, r: &Variant, mode: NumericMode) -> R {
    if is_null(l) || is_null(r) {
        return Ok(Variant::null());
    }
    let a = int_div_operand(l, mode)?;
    let b = int_div_operand(r, mode)?;
    if b == 0 {
        return Err(ArithError::div_by_zero());
    }
    // A typed Long or Integer minimum Mod -1 overflows; a Variant one is 0.
    let m = match mode {
        NumericMode::Checked(NumericCoerceTarget::Integer) => {
            typed::checked_rem_at_width(a, b, i16::MIN.into())?
        }
        NumericMode::Checked(NumericCoerceTarget::Long) => {
            typed::checked_rem_at_width(a, b, i32::MIN.into())?
        }
        _ => typed::checked_i64_binop(CheckedIntBinOp::Rem, a, b)?,
    };
    coerce_numeric(&Variant::from_i64(m), int_result_type(mode, l, r))
}

// ── Widening (Variant regime) arithmetic ──────────────────────────────────────

/// Null-aware wrapper over a runtime integer-preserving operator.
fn widen(l: &Variant, r: &Variant, f: impl Fn(&Variant, &Variant) -> Result<Variant, String>) -> R {
    if is_null(l) || is_null(r) {
        return Ok(Variant::null());
    }
    reject_object_nothing(l, r)?;
    f(l, r).map_err(ArithError::from)
}

fn checked_currency(scaled: i128) -> R {
    typed::currency_checked_scaled_i128(scaled).map(Variant::from_currency_scaled_i64)
}

fn scale_integer_to_currency(value: i128) -> Result<i128, ArithError> {
    typed::currency_scale_integer_to_scaled(value)
}

fn exact_currency_operand(v: &Variant) -> Option<Result<i128, ArithError>> {
    let scaled = match v.vtype() {
        VarType::Empty => 0,
        VarType::Boolean => {
            if v.as_bool().unwrap_or(false) {
                -typed::CURRENCY_SCALE
            } else {
                0
            }
        }
        VarType::SignedByte => {
            return Some(scale_integer_to_currency(i128::from(
                v.as_i8().unwrap_or(0),
            )));
        }
        VarType::Byte => {
            return Some(scale_integer_to_currency(i128::from(
                v.as_u8().unwrap_or(0),
            )));
        }
        VarType::Integer => {
            return Some(scale_integer_to_currency(i128::from(
                v.as_i16().unwrap_or(0),
            )));
        }
        VarType::UnsignedInteger => {
            return Some(scale_integer_to_currency(i128::from(
                v.as_u16().unwrap_or(0),
            )));
        }
        VarType::Long | VarType::Int => {
            return Some(scale_integer_to_currency(i128::from(
                v.as_i32().unwrap_or(0),
            )));
        }
        VarType::UnsignedLong | VarType::UnsignedInt => {
            return Some(scale_integer_to_currency(i128::from(
                v.as_u32().unwrap_or(0),
            )));
        }
        VarType::LongLong => {
            return Some(scale_integer_to_currency(i128::from(
                v.as_i64().unwrap_or(0),
            )));
        }
        VarType::UnsignedLongLong => {
            return Some(scale_integer_to_currency(i128::from(
                v.as_u64().unwrap_or(0),
            )));
        }
        VarType::Currency => i128::from(v.as_currency_scaled_i64().unwrap_or(0)),
        // A Decimal keeps its digits: rounded half to even at Currency's four places.
        VarType::Decimal => {
            return Some(
                v.as_decimal96()
                    .and_then(|d| d.round_scaled_i128(4))
                    .ok_or_else(ArithError::overflow),
            );
        }
        _ => return None,
    };
    Some(Ok(scaled))
}

fn currency_operand(v: &Variant) -> Result<i128, ArithError> {
    match exact_currency_operand(v) {
        Some(result) => result,
        None => coerce_numeric(v, NumericCoerceTarget::Currency)?
            .as_currency_scaled_i64()
            .map(i128::from)
            .ok_or_else(ArithError::type_mismatch),
    }
}

fn has_currency_exact_lane(l: &Variant, r: &Variant) -> bool {
    exact_currency_operand(l).is_some() && exact_currency_operand(r).is_some()
}

fn currency_add(l: &Variant, r: &Variant) -> R {
    if is_null(l) || is_null(r) {
        return Ok(Variant::null());
    }
    typed::currency_add_scaled_i128(currency_operand(l)?, currency_operand(r)?)
        .map(Variant::from_currency_scaled_i64)
}

fn currency_sub(l: &Variant, r: &Variant) -> R {
    if is_null(l) || is_null(r) {
        return Ok(Variant::null());
    }
    typed::currency_sub_scaled_i128(currency_operand(l)?, currency_operand(r)?)
        .map(Variant::from_currency_scaled_i64)
}

fn currency_mul(l: &Variant, r: &Variant) -> R {
    if is_null(l) || is_null(r) {
        return Ok(Variant::null());
    }
    typed::currency_mul_scaled_i128(currency_operand(l)?, currency_operand(r)?)
        .map(Variant::from_currency_scaled_i64)
}

/// Is this operand a `Date`? `Date` arithmetic re-tags its (otherwise `Double`) result
/// back to `Date` per live VBA (see date-arith-loses-date-type): `Date + <anything>`
/// — including `Date + Date` — is a `Date`; in a `-`, a *single* `Date` operand keeps
/// the result a `Date` (`Date - n`, `n - Date`), but `Date - Date` is the elapsed time
/// as a plain `Double`. `*`, `/`, `\`, `Mod` are never `Date`.
fn is_date(v: &Variant) -> bool {
    v.vtype() == VarType::Date
}

/// Re-tag a numeric result as `Date` (keeping the serial value; the carrier is always a
/// `Double` from `widen_double`/`from_f64`, so `as_f64` is `Some`).
fn as_date(v: Variant) -> Variant {
    match v.as_f64() {
        // A result outside the Date range stays a Double (Excel: `#12/31/9999# + 1` in a
        // Variant is the Double 2958466).
        Some(serial) if is_date_serial(serial) => Variant::from_date_f64(serial),
        _ => v,
    }
}

/// A numeric zero carrying the subtype of `other`, for an `Empty` operand: Office adds, subtracts
/// and multiplies `Empty` as a zero of the other operand's type (`Empty + CByte(3)` is a `Byte`).
fn typed_zero_like(other: &Variant) -> Option<Variant> {
    Some(match other.vtype() {
        VarType::Byte => Variant::from_u8(0),
        VarType::Integer => Variant::from_i16(0),
        VarType::Long => Variant::from_i32(0),
        VarType::LongLong => Variant::from_i64(0),
        VarType::Single => Variant::from_f32(0.0),
        VarType::Double => Variant::from_f64(0.0),
        VarType::Currency => Variant::from_currency_scaled_i64(0),
        // `Empty + True` is the Integer -1, and `Empty + Empty` the Integer 0.
        VarType::Boolean | VarType::Empty => Variant::from_i16(0),
        VarType::Decimal => Variant::from_decimal96(Default::default()),
        _ => return None,
    })
}

/// The operands with an `Empty` replaced by a typed zero of the other operand, when that
/// replaces anything (`None` otherwise).
fn resolved_empty(l: &Variant, r: &Variant) -> Option<(Variant, Variant)> {
    let replaces = |empty: &Variant, other: &Variant| {
        empty.vtype() == VarType::Empty && typed_zero_like(other).is_some()
    };
    (replaces(l, r) || replaces(r, l)).then(|| resolve_empty(l, r))
}

/// Replace an `Empty` operand by a typed zero of the other operand, when the other is numeric.
fn resolve_empty(l: &Variant, r: &Variant) -> (Variant, Variant) {
    let l2 = if l.vtype() == VarType::Empty {
        typed_zero_like(r).unwrap_or_else(|| l.clone())
    } else {
        l.clone()
    };
    let r2 = if r.vtype() == VarType::Empty {
        typed_zero_like(l).unwrap_or_else(|| r.clone())
    } else {
        r.clone()
    };
    (l2, r2)
}

/// Does exactly one side carry a numeric `String`? Office converts it to `Double`.
fn has_string_operand(l: &Variant, r: &Variant) -> bool {
    (l.vtype() == VarType::String) != (r.vtype() == VarType::String)
}

fn currency_pair_with_float_or_text(l: &Variant, r: &Variant) -> bool {
    let currency = |v: &Variant| v.vtype() == VarType::Currency;
    let convertible = |v: &Variant| {
        exact_currency_operand(v).is_some()
            || matches!(
                v.vtype(),
                VarType::Single | VarType::Double | VarType::String
            )
    };
    (currency(l) || currency(r)) && convertible(l) && convertible(r)
}

/// VBA `+`: string operands concatenate; otherwise numeric (integer-preserving). A
/// `Date` operand makes the result a `Date`.
fn widening_add(l: &Variant, r: &Variant) -> R {
    if is_null(l) || is_null(r) {
        return Ok(Variant::null());
    }
    reject_object_nothing(l, r)?;
    if l.vtype() == VarType::String && r.vtype() == VarType::String {
        // Code-unit concatenation (see `concat_units`) so a `+` over two strings
        // preserves surrogate halves exactly, matching `&`.
        let lu = concat_units(l);
        let ru = concat_units(r);
        return Ok(Variant::from_utf16_concat(&lu, &ru));
    }
    if l.vtype() == VarType::Empty || r.vtype() == VarType::Empty {
        // `Empty + "5"` is the String "5" (and `Empty + "a"` the String "a").
        if l.vtype() == VarType::String {
            return Ok(l.clone());
        }
        if r.vtype() == VarType::String {
            return Ok(r.clone());
        }
        if let Some((l2, r2)) = resolved_empty(l, r) {
            return widening_add(&l2, &r2);
        }
        let raw = Variant::from_f64(num(l)? + num(r)?);
        return Ok(if is_date(l) || is_date(r) {
            as_date(raw)
        } else {
            raw
        });
    }
    // Text added to a Date reads as a date, as Let to a Date reads it (Excel: "2.5" + #0:00# is
    // 02:05, "2147483648" + a Date is 13).
    match (l.vtype(), r.vtype()) {
        (VarType::String, VarType::Date) => {
            let text = coerce_numeric(l, NumericCoerceTarget::Date)?;
            return widening_add(&text, r);
        }
        (VarType::Date, VarType::String) => {
            let text = coerce_numeric(r, NumericCoerceTarget::Date)?;
            return widening_add(l, &text);
        }
        _ => {}
    }
    if let Some(value) = decimal_lane(l, r, DecimalOp::Add)? {
        return Ok(value);
    }
    let raw = if currency_pair_with_float_or_text(l, r) {
        currency_add(l, r)?
    } else if l.vtype() == VarType::String || r.vtype() == VarType::String {
        Variant::from_f64(num(l)? + num(r)?)
    } else {
        rt::add(l, r).map_err(ArithError::from)?
    };
    Ok(if is_date(l) || is_date(r) {
        as_date(raw)
    } else {
        raw
    })
}

/// VBA `-` in the Variant regime. A single `Date` operand keeps the result a `Date`;
/// two `Date`s yield the elapsed time as a plain `Double` (so the `Date` tag is dropped).
fn widening_sub(l: &Variant, r: &Variant) -> R {
    if is_null(l) || is_null(r) {
        return Ok(Variant::null());
    }
    reject_object_nothing(l, r)?;
    if let Some((l2, r2)) = resolved_empty(l, r) {
        return widening_sub(&l2, &r2);
    }
    if let Some(value) = decimal_lane(l, r, DecimalOp::Sub)? {
        return Ok(value);
    }
    let raw = if currency_pair_with_float_or_text(l, r) {
        currency_sub(l, r)?
    } else if has_string_operand(l, r) {
        Variant::from_f64(num(l)? - num(r)?)
    } else {
        rt::sub(l, r).map_err(ArithError::from)?
    };
    Ok(if is_date(l) != is_date(r) {
        as_date(raw)
    } else {
        raw
    })
}

fn widening_mul(l: &Variant, r: &Variant) -> R {
    if is_null(l) || is_null(r) {
        return Ok(Variant::null());
    }
    if let Some((l2, r2)) = resolved_empty(l, r) {
        return widening_mul(&l2, &r2);
    }
    if let Some(value) = decimal_lane(l, r, DecimalOp::Mul)? {
        return Ok(value);
    }
    if has_currency_exact_lane(l, r)
        && (l.vtype() == VarType::Currency || r.vtype() == VarType::Currency)
    {
        return currency_mul(l, r);
    }
    if has_string_operand(l, r) {
        reject_object_nothing(l, r)?;
        return Ok(Variant::from_f64(num(l)? * num(r)?));
    }
    widen(l, r, rt::mul)
}

// ── Float-only operators ──────────────────────────────────────────────────────

fn numeric(l: &Variant, r: &Variant, f: impl Fn(f64, f64) -> R) -> R {
    if is_null(l) || is_null(r) {
        return Ok(Variant::null());
    }
    f(num(l)?, num(r)?)
}

pub fn div(l: &Variant, r: &Variant) -> R {
    if !is_null(l) && !is_null(r) {
        if let Some(value) = decimal_lane(l, r, DecimalOp::Div)? {
            return Ok(value);
        }
        // A Double divided by `Empty` is Division by zero, even `0# / Empty` (Excel); a narrower
        // zero over Empty stays the Overflow of 0 / 0 (`CByte(0) / Empty` raises 6).
        if r.vtype() == VarType::Empty && l.vtype() == VarType::Double {
            return Err(ArithError::div_by_zero());
        }
    }
    numeric(l, r, |a, b| {
        if b == 0.0 {
            // 0 / 0 is Overflow (error 6) in Office; any other division by zero is error 11.
            if a == 0.0 {
                Err(ArithError::overflow())
            } else {
                Err(ArithError::div_by_zero())
            }
        } else if divides_to_single(l, r) {
            let q = (a / b) as f32;
            if q.is_finite() || !(a.is_finite() && b.is_finite()) {
                Ok(Variant::from_f32(q))
            } else {
                Err(ArithError::overflow())
            }
        } else {
            Ok(Variant::from_f64(a / b))
        }
    })
}

/// Whether `l / r` is a Single: one operand is, and the other is a Single, Byte, Integer, Boolean
/// or Empty (Excel's numeric-mode matrix, `bin.*.div.*` and `var.*.div.*`).
fn divides_to_single(l: &Variant, r: &Variant) -> bool {
    let narrow = |v: &Variant| {
        matches!(
            v.vtype(),
            VarType::Single | VarType::Byte | VarType::Integer | VarType::Boolean | VarType::Empty
        )
    };
    narrow(l) && narrow(r) && (l.vtype() == VarType::Single || r.vtype() == VarType::Single)
}

pub fn pow(l: &Variant, r: &Variant) -> R {
    numeric(l, r, |a, b| {
        // Zero raised to a negative power is an invalid procedure call in Office (error 5).
        if a == 0.0 && b < 0.0 {
            return Err(ArithError::invalid_call());
        }
        let value = calcvba_runtime::pow::pow(a, b);
        if !value.is_nan() {
            Ok(Variant::from_f64(value))
        } else if a.is_nan() || b.is_nan() {
            // (0 / 0) ^ 2 raises the Overflow of 0 / 0 (Excel's Last.pow.invalid).
            Err(ArithError::overflow())
        } else {
            Err(ArithError::invalid_call())
        }
    })
}

/// The operand's UTF-16 code units for concatenation: a String Variant's units are
/// borrowed VERBATIM off its BSTR (preserving lone/paired surrogate halves) with zero copies,
/// while a non-string coerces through its VBA string form (which carries no surrogates).
/// Concatenating at the code-unit level is what lets `ChrW(&HD83D) & ChrW(&HDE00)`
/// form a real astral pair — a Rust-`String` round-trip would fold each half to U+FFFD.
fn concat_units(v: &Variant) -> std::borrow::Cow<'_, [u16]> {
    if is_null(v) {
        return std::borrow::Cow::Borrowed(&[]);
    }
    if let Some(units) = v.borrowed_string_units() {
        std::borrow::Cow::Borrowed(units)
    } else {
        std::borrow::Cow::Owned(as_string(v).encode_utf16().collect())
    }
}

/// Append the decimal digits of a Long directly to a UTF-16 prefix. Both
/// engines can build a numbered key with just the result BSTR allocation.
#[inline]
pub fn concat_long(prefix: &[u16], n: i32) -> Variant {
    Variant::from_utf16_concat(prefix, long_digits(n, &mut [0; 11]))
}

/// The decimal digits of a Long, written into `buf`.
fn long_digits(n: i32, buf: &mut [u16; 11]) -> &[u16] {
    let neg = n < 0;
    let mut mag = n.unsigned_abs();
    let mut pos = buf.len();
    loop {
        pos -= 1;
        buf[pos] = u16::from(b'0' + (mag % 10) as u8);
        mag /= 10;
        if mag == 0 {
            break;
        }
    }
    if neg {
        pos -= 1;
        buf[pos] = u16::from(b'-');
    }
    &buf[pos..]
}

/// Pass the code units `value` adds to a string with `&` to `add`; `None` where [`concat`] has
/// an error or joins by bytes.
pub fn with_joined_units<T>(value: &Variant, add: impl FnOnce(&[u16]) -> T) -> Option<T> {
    if value.raw_vt() == VarType::Long as u16
        && let Some(n) = value.as_i32()
    {
        return Some(add(long_digits(n, &mut [0; 11])));
    }
    let whole = value.string_byte_len().is_none_or(|bytes| bytes % 2 == 0);
    let has_text = !matches!(value.vtype(), VarType::ArrayVariant | VarType::Error);
    (whole && has_text).then(|| add(&concat_units(value)))
}

/// VBA `&`: `Null & Null` is `Null`; otherwise `Null` acts as `""`.
pub fn concat(l: &Variant, r: &Variant) -> R {
    if r.raw_vt() == VarType::Long as u16
        && let Some(left) = l.borrowed_string_units()
        && l.string_byte_len().is_some_and(|bytes| bytes % 2 == 0)
        && let Some(n) = r.as_i32()
    {
        return Ok(concat_long(left, n));
    }
    // Two Strings of whole code units join without a copy of either.
    if let (Some(left), Some(right)) = (l.borrowed_string_units(), r.borrowed_string_units())
        && [l, r]
            .iter()
            .all(|value| value.string_byte_len().is_none_or(|bytes| bytes % 2 == 0))
    {
        return Ok(Variant::from_utf16_concat(left, right));
    }
    if is_null(l) && is_null(r) {
        return Ok(Variant::null());
    }
    // An array or an error value has no string form for `&` (Type mismatch).
    let no_text = |v: &Variant| matches!(v.vtype(), VarType::ArrayVariant | VarType::Error);
    if no_text(l) || no_text(r) {
        return Err(ArithError::type_mismatch());
    }
    // A `ChrB` byte string has an odd byte length that code units cannot carry; join those
    // by bytes so `ChrB(65) & ChrB(66)` stays a two-byte string.
    let odd = |v: &Variant| v.string_byte_len().is_some_and(|n| n % 2 == 1);
    if odd(l) || odd(r) {
        fn bytes_of(v: &Variant) -> std::borrow::Cow<'_, [u8]> {
            if is_null(v) {
                std::borrow::Cow::Borrowed(&[])
            } else if let Some(bytes) = v.borrowed_string_bytes() {
                std::borrow::Cow::Borrowed(bytes)
            } else {
                std::borrow::Cow::Owned(
                    as_string(v)
                        .encode_utf16()
                        .flat_map(u16::to_le_bytes)
                        .collect(),
                )
            }
        }
        let lb = bytes_of(l);
        let rb = bytes_of(r);
        let mut bytes = Vec::with_capacity(lb.len() + rb.len());
        bytes.extend_from_slice(&lb);
        bytes.extend_from_slice(&rb);
        return Ok(Variant::from_bstr_bytes(&bytes));
    }
    let lu = concat_units(l);
    let ru = concat_units(r);
    Ok(Variant::from_utf16_concat(&lu, &ru))
}

// ── Comparison ────────────────────────────────────────────────────────────────

/// A `String`-subtype operand (the only kind compared lexically).
fn cmp_is_string(v: &Variant) -> bool {
    v.vtype() == VarType::String
}

/// A numeric-subtype operand (`Boolean`/`Date`/`Currency`/`Decimal` are numeric in VBA). An
/// `Empty` operand is intentionally NOT numeric here — it adapts to the other side (0 or "").
fn cmp_is_numeric(v: &Variant) -> bool {
    matches!(
        v.vtype(),
        VarType::Boolean
            | VarType::SignedByte
            | VarType::Byte
            | VarType::Integer
            | VarType::UnsignedInteger
            | VarType::Long
            | VarType::Int
            | VarType::UnsignedLong
            | VarType::UnsignedInt
            | VarType::LongLong
            | VarType::UnsignedLongLong
            | VarType::Single
            | VarType::Double
            | VarType::Currency
            | VarType::Decimal
            | VarType::Date
    )
}

fn cmp_order(
    l: &Variant,
    r: &Variant,
    mode: StringCompareMode,
) -> Result<std::cmp::Ordering, ArithError> {
    // A `String` compared with a numeric is a Type mismatch in VBA — even when the string is
    // numeric-looking (`"5" = 5` raises 13). Only same-kind operands compare; `Empty`/`Null`
    // are exempt (`Null` is handled by the caller; `Empty` adapts to the other operand).
    if (cmp_is_string(l) && cmp_is_numeric(r)) || (cmp_is_numeric(l) && cmp_is_string(r)) {
        return Err(ArithError::type_mismatch());
    }
    // Error values compare by their codes, and with nothing else (Excel: `CVErr(10) < CVErr(9)`
    // is False, `CVErr(2042) = 1` raises 13).
    match (l.vtype() == VarType::Error, r.vtype() == VarType::Error) {
        (true, true) => return Ok(l.as_error_code().cmp(&r.as_error_code())),
        (true, false) | (false, true) => return Err(ArithError::type_mismatch()),
        (false, false) => {}
    }
    // A Single against a Double compares as Single (Excel: `sg = 0.1: sg = 0.1` is True).
    let single_double =
        |a: &Variant, b: &Variant| a.vtype() == VarType::Single && b.vtype() == VarType::Double;
    if single_double(l, r) || single_double(r, l) {
        let as_single = |v: &Variant| {
            v.as_f32()
                .or_else(|| v.as_f64().map(|x| x as f32))
                .unwrap_or(0.0)
        };
        return as_single(l)
            .partial_cmp(&as_single(r))
            .ok_or_else(ArithError::overflow);
    }
    let both_string = l.vtype() == VarType::String && r.vtype() == VarType::String;
    if both_string {
        // Compare at the UTF-16 code-unit level (faithful to lone surrogate halves)
        // directly from the borrowed BSTR payloads (zero clones, zero allocations).
        let lu = l.borrowed_string_units().unwrap_or(&[]);
        let ru = r.borrowed_string_units().unwrap_or(&[]);
        return Ok(calcvba_runtime::string_compare::compare_utf16(
            lu,
            ru,
            mode == StringCompareMode::Text,
        ));
    }
    // Exact comparison for the wide integer / fixed-point carriers, before the
    // lossy f64 path below. LongLong/Currency/Decimal hold values that exceed
    // f64's 53-bit mantissa, and their add/sub/mul are already exact (i128), so
    // `=`/`<`/`>` must be exact too — otherwise `CLngLng(2^53+1) = CLngLng(2^53)`
    // wrongly returns True and comparison disagrees with arithmetic.
    if let Some(ord) = exact_numeric_cmp(l, r) {
        return Ok(ord);
    }
    let left_num = num(l);
    let right_num = num(r);
    if left_num.as_ref().is_err_and(|e| e.code == 91) {
        return left_num.map(|_| std::cmp::Ordering::Equal);
    }
    if right_num.as_ref().is_err_and(|e| e.code == 91) {
        return right_num.map(|_| std::cmp::Ordering::Equal);
    }
    match (left_num, right_num) {
        (Ok(a), Ok(b)) => a.partial_cmp(&b).ok_or_else(ArithError::overflow),
        // An array has no order (MS-VBAL 5.6.9.5), but for a Byte array, which is its text.
        _ if holds_other_array(l) || holds_other_array(r) => Err(ArithError::type_mismatch()),
        // A non-numeric operand falls back to a string comparison.
        _ => Ok(calcvba_runtime::string_compare::compare_utf16(
            &as_string(l).encode_utf16().collect::<Vec<_>>(),
            &as_string(r).encode_utf16().collect::<Vec<_>>(),
            mode == StringCompareMode::Text,
        )),
    }
}

/// An array of any element type but Byte.
fn holds_other_array(v: &Variant) -> bool {
    v.as_safearray()
        .is_some_and(|array| array.element_vartype() != calcvba_runtime::safe_array::VT_UI1_VALUE)
}

/// An exact ordering for the numeric carriers that lose precision through f64.
/// Returns `None` for pairs that are already exact via f64 (small ints, Single,
/// Double) or that mix a float with an exact carrier — those keep the f64 path.
fn exact_numeric_cmp(l: &Variant, r: &Variant) -> Option<std::cmp::Ordering> {
    // Decimal vs Decimal: compare the 96-bit value exactly.
    if l.vtype() == VarType::Decimal && r.vtype() == VarType::Decimal {
        return decimal_cmp(l.as_decimal96()?, r.as_decimal96()?);
    }
    // Any integer/Currency pair (incl. LongLong and mixed widths) compares
    // exactly in i128 at the Currency 4-dp scale. Only engage when at least one
    // side genuinely needs it (Currency or a >2^53 integer); an all-small-int
    // pair is already exact via f64, so leaving it there avoids changing hot-path
    // behavior for the common case.
    if (needs_exact_integer(l) || needs_exact_integer(r))
        && let (Some(a), Some(b)) = (scaled_4dp_i128(l), scaled_4dp_i128(r))
    {
        return Some(a.cmp(&b));
    }
    None
}

/// Whether `v` is a numeric carrier whose value can exceed f64's exact integer
/// range (`Currency`, `LongLong`, `UnsignedLongLong`) — the ones a same-carrier
/// f64 comparison would round.
fn needs_exact_integer(v: &Variant) -> bool {
    matches!(
        v.vtype(),
        VarType::Currency | VarType::LongLong | VarType::UnsignedLongLong
    )
}

/// The value of an integer or `Currency` carrier as an i128 scaled by 10_000 (the
/// Currency scale), so integers and Currency compare on one exact axis. `None`
/// for non-integer/non-Currency carriers (Decimal, Single, Double, String, …).
fn scaled_4dp_i128(v: &Variant) -> Option<i128> {
    if v.vtype() == VarType::Currency {
        return v.as_currency_scaled_i64().map(i128::from);
    }
    exact_integer_i128(v).map(|n| n * 10_000)
}

/// The exact i128 value of any VBA integer carrier (`None` otherwise).
fn exact_integer_i128(v: &Variant) -> Option<i128> {
    Some(match v.vtype() {
        VarType::Byte => i128::from(v.as_u8()?),
        VarType::SignedByte => i128::from(v.as_i8()?),
        VarType::Integer => i128::from(v.as_i16()?),
        VarType::UnsignedInteger => i128::from(v.as_u16()?),
        VarType::Long | VarType::Int => i128::from(v.as_i32()?),
        VarType::UnsignedLong | VarType::UnsignedInt => i128::from(v.as_u32()?),
        VarType::LongLong => i128::from(v.as_i64()?),
        VarType::UnsignedLongLong => i128::from(v.as_u64()?),
        _ => return None,
    })
}

/// Exact ordering of two `Decimal96` values (sign, then scale-aligned magnitude).
/// Returns `None` only when aligning the scales would overflow u128 (a value near
/// 2^96 with a large scale difference), leaving that rare case to the f64 path.
fn decimal_cmp(a: Decimal96, b: Decimal96) -> Option<std::cmp::Ordering> {
    use std::cmp::Ordering;
    let (ma, mb) = (a.magnitude_u128(), b.magnitude_u128());
    let a_zero = ma == 0;
    let b_zero = mb == 0;
    if a_zero && b_zero {
        return Some(Ordering::Equal);
    }
    let a_neg = a.is_negative() && !a_zero;
    let b_neg = b.is_negative() && !b_zero;
    match (a_neg, b_neg) {
        (true, false) => return Some(Ordering::Less),
        (false, true) => return Some(Ordering::Greater),
        _ => {}
    }
    // Same sign: bring the lower-scale magnitude up to the higher scale, then
    // compare. Scaling only one side by the scale *difference* keeps the u128
    // product in range for all but pathologically large magnitudes.
    let (sa, sb) = (u32::from(a.scale()), u32::from(b.scale()));
    let pow = 10u128.checked_pow(sb.abs_diff(sa))?;
    let (la, lb) = if sa <= sb {
        (ma.checked_mul(pow)?, mb)
    } else {
        (ma, mb.checked_mul(pow)?)
    };
    let ord = la.cmp(&lb);
    Some(if a_neg { ord.reverse() } else { ord })
}

pub fn compare(l: &Variant, r: &Variant, mode: StringCompareMode, op: CmpOp) -> R {
    if is_null(l) || is_null(r) {
        return Ok(Variant::null());
    }
    use std::cmp::Ordering::*;
    let ord = cmp_order(l, r, mode)?;
    let result = match op {
        CmpOp::Eq => ord == Equal,
        CmpOp::Ne => ord != Equal,
        CmpOp::Lt => ord == Less,
        CmpOp::Le => ord != Greater,
        CmpOp::Gt => ord == Greater,
        CmpOp::Ge => ord != Less,
    };
    Ok(Variant::from_bool(result))
}
/// Compare using compiler-retained declaration rules (MS-VBAL 5.6.9.4).
pub fn compare_declared(
    l: &Variant,
    r: &Variant,
    mode: StringCompareMode,
    op: CmpOp,
    coercion: calcvba_bundle::ComparisonCoercion,
) -> R {
    use calcvba_bundle::ComparisonCoercion as C;
    if is_null(l) || is_null(r) {
        return Ok(Variant::null());
    }
    match coercion {
        C::Strict => compare(l, r, mode, op),
        // Excel 20625 (dc-nr1p6): a String and a string-valued Variant
        // compare directly. Two Variants leave the effect of a string copy.
        C::String if cmp_is_string(l) && cmp_is_string(r) => compare(l, r, mode, op),
        C::Variant if cmp_is_string(l) && cmp_is_string(r) => {
            calcvba_runtime::bstr::record_string_build();
            compare(l, r, mode, op)
        }
        C::String => compare(&coerce_string(l)?, &coerce_string(r)?, mode, op),
        C::Numeric => {
            let numeric = |value: &Variant| {
                if cmp_is_string(value) {
                    num(value).map(Variant::from_f64)
                } else {
                    Ok(value.clone())
                }
            };
            match (numeric(l), numeric(r)) {
                (Ok(left), Ok(right)) => compare(&left, &right, mode, op),
                // Observed VBA keeps subtype ordering when a String Variant
                // cannot be read as a number; assignment coercion stays strict.
                (Err(error), _) | (_, Err(error)) if error.code == 13 => {
                    compare_declared(l, r, mode, op, C::Variant)
                }
                (Err(error), _) | (_, Err(error)) => Err(error),
            }
        }
        C::Variant => {
            // Two Variants that both hold a NaN are equal (Excel: `a = b` is True, `a < b` and
            // `a > b` False; vra1's conv-edges 3461-3611). Two typed Doubles raise Overflow.
            if holds_nan(l) && holds_nan(r) {
                let equal = Variant::from_i32(0);
                return compare(&equal, &equal, mode, op);
            }
            if cmp_is_numeric(l) && cmp_is_string(r) {
                return compare(&Variant::from_i32(0), &Variant::from_i32(1), mode, op);
            }
            if cmp_is_string(l) && cmp_is_numeric(r) {
                return compare(&Variant::from_i32(1), &Variant::from_i32(0), mode, op);
            }
            if l.vtype() == VarType::Empty && cmp_is_string(r) {
                return compare(&Variant::from_string(""), r, mode, op);
            }
            if r.vtype() == VarType::Empty && cmp_is_string(l) {
                return compare(l, &Variant::from_string(""), mode, op);
            }
            compare(l, r, mode, op)
        }
    }
}

/// A Double, Single or Date holding a NaN.
fn holds_nan(v: &Variant) -> bool {
    v.as_f64()
        .or_else(|| v.as_f32().map(f64::from))
        .or_else(|| v.as_date_f64())
        .is_some_and(f64::is_nan)
}

// ── Boolean / bitwise ─────────────────────────────────────────────────────────

/// A logical operator reads the text "True" or "False" as that Boolean, which then types the
/// result as a Boolean operand would (Excel: `"True" And "True"` is True, `Empty Xor "True"`
/// the Integer -1, `2.5 And "True"` the Long 2, `Not "False"` True; vra1's logic-edges).
fn logic_text_bool(v: &Variant) -> Option<Variant> {
    if v.vtype() != VarType::String {
        return None;
    }
    calcvba_runtime::coerce::parse_bool_text(&as_string(v)).map(Variant::from_bool)
}

pub fn not(v: &Variant) -> R {
    if is_null(v) {
        return Ok(Variant::null());
    }
    if let Some(b) = logic_text_bool(v) {
        return not(&b);
    }
    if v.vtype() == VarType::Boolean {
        return Ok(Variant::from_bool(!v.as_bool().unwrap_or(false)));
    }
    // `Not <array>` — the VBA `(Not Not arr)` allocation-probe idiom. Real VBA
    // applies `Not` to the array's underlying `SAFEARRAY*` pointer: an
    // unallocated dynamic array (`Dim a()`, never `ReDim`-ed) is a null
    // descriptor, so `Not Not a` is 0; an allocated one yields a stable non-zero.
    // Here an unallocated array is an `Empty` slot (handled by the numeric path
    // below: `!0 = -1`, then the outer `Not(-1) = 0`), so only an *allocated*
    // array Variant reaches this arm — model it as a non-zero descriptor handle
    // so the double-`Not` round-trips to that non-zero (≠ 0). The handle's exact
    // value is irrelevant; only its non-zeroness (which survives `!!handle`) is.
    if v.vtype() == VarType::ArrayVariant {
        let allocated = v.as_safearray().is_some_and(|a| a.bounds().is_some());
        let handle: i64 = if allocated { 1 } else { 0 };
        return Ok(long_or_double(!handle));
    }
    let (width, value) = logic_operand(v)?;
    Ok(logic_value(width, !value))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LogicOp {
    And,
    Or,
    Xor,
    Eqv,
    Imp,
}

impl LogicOp {
    fn bits(self, a: i64, b: i64) -> i64 {
        match self {
            Self::And => a & b,
            Self::Or => a | b,
            Self::Xor => a ^ b,
            Self::Eqv => !(a ^ b),
            Self::Imp => !a | b,
        }
    }
}

/// A logical operand as an integer, with the width it works in. A value outside that width's
/// range is Overflow (Excel: `Not 3000000000#` and `CCur(1E12) Xor 1` raise 6).
fn logic_operand(v: &Variant) -> Result<(LogicWidth, i64), ArithError> {
    logic_operand_in(v, logic_width(v))
}

/// The same for an operation whose wider operand works in `working`: beside a LongLong, a Double
/// past the Long range is a LongLong (Excel: `4294967296^ Or 2147483647.5` is 6442450944).
fn logic_operand_in(v: &Variant, working: LogicWidth) -> Result<(LogicWidth, i64), ArithError> {
    let width = logic_width(v);
    let value = int(v)?;
    if width.max(working) == LogicWidth::Long && i32::try_from(value).is_err() {
        return Err(ArithError::overflow());
    }
    Ok((width, value))
}

/// The result of a logical operator in `known`'s type (Boolean stays Boolean).
fn logic_typed(known: &Variant, width: LogicWidth, value: i64) -> Variant {
    if known.vtype() == VarType::Boolean {
        Variant::from_bool(value != 0)
    } else {
        logic_value(width, value)
    }
}

fn bitlogic(l: &Variant, r: &Variant, op: LogicOp) -> R {
    if logic_text_bool(l).is_some() || logic_text_bool(r).is_some() {
        let l = logic_text_bool(l).unwrap_or_else(|| l.clone());
        let r = logic_text_bool(r).unwrap_or_else(|| r.clone());
        return bitlogic(&l, &r, op);
    }
    let l_null = is_null(l);
    let r_null = is_null(r);
    if l_null && r_null {
        return Ok(Variant::null());
    }
    if l_null || r_null {
        // OLE's rules with one `Null` operand (VarAnd/VarOr/VarImp): `0 And Null` is the zero
        // of the other operand's type, `x Or Null` is `x` when x is non-zero, `Null Imp x` is
        // `Null Or x` and `x Imp Null` is `(Not x) Or Null`; anything else, and every `Xor` and
        // `Eqv`, is `Null`. (Excel: `CByte(0) And Null` is the Byte 0, `5 Or Null` the
        // Integer 5, `5 Imp Null` the Integer -6, `Null Imp 5` the Integer 5.)
        let known = if l_null { r } else { l };
        let (width, value) = logic_operand(known)?;
        let not = |n: i64| {
            if width == LogicWidth::Byte {
                n ^ 0xFF
            } else {
                !n
            }
        };
        let result = match op {
            LogicOp::And => (value == 0).then_some(0),
            LogicOp::Or => (value != 0).then_some(value),
            LogicOp::Imp if l_null => (value != 0).then_some(value),
            LogicOp::Imp => (not(value) != 0).then(|| not(value)),
            LogicOp::Xor | LogicOp::Eqv => None,
        };
        return Ok(match result {
            Some(value) => logic_typed(known, width, value),
            None => Variant::null(),
        });
    }
    if l.vtype() == VarType::Boolean && r.vtype() == VarType::Boolean {
        let (a, b) = (l.as_bool().unwrap_or(false), r.as_bool().unwrap_or(false));
        return Ok(Variant::from_bool(
            op.bits(-i64::from(a), -i64::from(b)) != 0,
        ));
    }
    let working = logic_width(l).max(logic_width(r));
    // The left side of Imp is negated in its own width first (Excel: `2147483647.5 Imp 4294967296^`
    // raises 6, the other way round does not; logic-edges.1773 and 1849).
    let left_width = if op == LogicOp::Imp {
        logic_width(l)
    } else {
        working
    };
    let (lw, a) = logic_operand_in(l, left_width)?;
    let (rw, b) = logic_operand_in(r, working)?;
    Ok(logic_value(lw.max(rw), op.bits(a, b)))
}

/// The integer type a logical operator (`And`, `Or`, `Xor`, `Eqv`, `Imp`, `Not`) works and
/// answers in, from its operands' subtypes: Byte, Integer (also Boolean and Empty), Long
/// (also every non-integer type) or LongLong; the wider operand decides. Measured in Excel
/// (probe temp/variant-layout-probe/ops13/LogProbe.bas): `CByte(1) And CByte(3)` is Byte,
/// `True And CByte(3)` and `Empty And Empty` are Integer, `1.5 And CInt(3)` is Long,
/// `CByte(1) Imp CByte(3)` is the Byte 255.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum LogicWidth {
    Byte,
    Integer,
    Long,
    LongLong,
}

fn logic_width(v: &Variant) -> LogicWidth {
    match v.vtype() {
        VarType::Byte => LogicWidth::Byte,
        VarType::Integer | VarType::Boolean | VarType::Empty => LogicWidth::Integer,
        VarType::LongLong => LogicWidth::LongLong,
        _ => LogicWidth::Long,
    }
}

fn logic_value(width: LogicWidth, value: i64) -> Variant {
    match width {
        LogicWidth::Byte => Variant::from_u8(value as u8),
        LogicWidth::Integer => Variant::from_i16(value as i16),
        LogicWidth::Long => long_or_double(value),
        LogicWidth::LongLong => Variant::from_i64(value),
    }
}

pub fn and(l: &Variant, r: &Variant) -> R {
    bitlogic(l, r, LogicOp::And)
}
pub fn or(l: &Variant, r: &Variant) -> R {
    bitlogic(l, r, LogicOp::Or)
}
pub fn xor(l: &Variant, r: &Variant) -> R {
    bitlogic(l, r, LogicOp::Xor)
}
pub fn eqv(l: &Variant, r: &Variant) -> R {
    // `a Eqv b` = `Not (a Xor b)`.
    bitlogic(l, r, LogicOp::Eqv)
}
pub fn imp(l: &Variant, r: &Variant) -> R {
    // `a Imp b` = `(Not a) Or b`.
    bitlogic(l, r, LogicOp::Imp)
}

// ── Coercion ──────────────────────────────────────────────────────────────────

pub fn coerce_numeric(v: &Variant, target: NumericCoerceTarget) -> R {
    if is_null(v) {
        return Err(ArithError::null_use());
    }
    match target {
        // `CBool`: any non-zero numeric is `True`, zero is `False`. A `Boolean` source
        // passes through; the string literals `"True"`/`"False"` are recognized (so the
        // implicit Let-coercion `Dim b As Boolean: b = "True"` agrees with explicit
        // `CBool` via the shared recognizer); any other non-numeric raises Type mismatch
        // via `num`.
        NumericCoerceTarget::Boolean => {
            if v.vtype() == VarType::Boolean {
                return Ok(v.clone());
            }
            let parsed_bool = if v.vtype() == VarType::String {
                calcvba_runtime::coerce::parse_bool_text(&as_string(v))
            } else {
                None
            };
            if let Some(b) = parsed_bool {
                return Ok(Variant::from_bool(b));
            }
            // Excel: a vbNullString raises 5, as CBool(vbNullString) does ("" and " " are 13;
            // vra1's conv-edges.6437 and library-tranche CBoolS.0).
            if v.vtype() == VarType::String && v.raw_bstr_ptr().is_null() {
                return Err(ArithError {
                    code: 5,
                    message: calcvba_runtime::default_error_message(5).to_string(),
                });
            }
            let x = num(v)?;
            if x.is_nan() {
                return Err(ArithError::overflow());
            }
            Ok(Variant::from_bool(x != 0.0))
        }
        NumericCoerceTarget::Byte => {
            // `True` converts to the Byte 255 (its low byte), implicitly and through CByte.
            if v.vtype() == VarType::Boolean {
                return Ok(Variant::from_u8(if v.as_bool().unwrap_or(false) {
                    255
                } else {
                    0
                }));
            }
            let n = int_of(v, RadixTarget::Integer)?;
            if (0..=255).contains(&n) {
                Ok(Variant::from_u8(n as u8))
            } else {
                Err(ArithError::overflow())
            }
        }
        NumericCoerceTarget::Integer => {
            let n = int_of(v, RadixTarget::Integer)?;
            if n >= i64::from(i16::MIN) && n <= i64::from(i16::MAX) {
                Ok(Variant::from_i16(n as i16))
            } else {
                Err(ArithError::overflow())
            }
        }
        NumericCoerceTarget::Long => {
            if let Some(value) = v.as_f64() {
                return typed::long_from_f64(value).map(Variant::from_i32);
            }
            let n = int_of(v, RadixTarget::Long)?;
            if n >= i64::from(i32::MIN) && n <= i64::from(i32::MAX) {
                Ok(Variant::from_i32(n as i32))
            } else {
                Err(ArithError::overflow())
            }
        }
        NumericCoerceTarget::LongLong => Ok(Variant::from_i64(int(v)?)),
        NumericCoerceTarget::Single => {
            let x = match radix_of(v, RadixTarget::Single)? {
                Some(n) => n as f64,
                None => num(v)?,
            };
            if x.is_nan() {
                // It keeps its sign and the first digits of its payload.
                let (sign, digits) = (x.to_bits() >> 32 & 1 << 31, x.to_bits() >> 29 & 0x3F_FFFF);
                let bits = sign as u32 | 0x7FC0_0000 | digits as u32;
                Ok(Variant::from_f32(f32::from_bits(bits)))
            } else if x.is_infinite() || x.abs() <= f64::from(f32::MAX) {
                // Excel converts an infinity without an error (vra1's maths-edges.259).
                Ok(Variant::from_f32(x as f32))
            } else {
                Err(ArithError::overflow())
            }
        }
        NumericCoerceTarget::Double => {
            let mut result = Variant::from_f64(match v.as_currency_scaled_i64() {
                Some(scaled) => calcvba_runtime::coerce::currency_to_f64(scaled),
                None => num(v)?,
            });
            if v.vtype() == VarType::Double
                && let Some(tag) = v.observation_tag()
            {
                result.set_observation_tag(tag);
            }
            Ok(result)
        }
        NumericCoerceTarget::Currency => {
            // A LongLong scales by 10,000 in 64 bits and wraps (Excel: 2^63-1 is -1@).
            if v.vtype() == VarType::LongLong {
                let scaled = v
                    .as_i64()
                    .unwrap_or(0)
                    .wrapping_mul(typed::CURRENCY_SCALE as i64);
                return Ok(Variant::from_currency_scaled_i64(scaled));
            }
            if let Some(scaled) = exact_currency_operand(v) {
                return checked_currency(scaled?);
            }
            if v.vtype() == VarType::String {
                return calcvba_runtime::coerce::currency_scaled_from_text(&as_string(v))
                    .map(Variant::from_currency_scaled_i64)
                    .map_err(|error| {
                        if error.code() == 6 {
                            ArithError::overflow()
                        } else {
                            ArithError::type_mismatch()
                        }
                    });
            }
            typed::currency_from_f64(num(v)?).map(Variant::from_currency_scaled_i64)
        }
        NumericCoerceTarget::Date => {
            if v.vtype() == VarType::String {
                // Text reads as CDate reads it: a date or time first ("1.5" is 01:05), then a
                // number; a number outside the Date range is a type mismatch, one too large for
                // a Double Overflow (Excel: `t = "1e308"` raises 13, `t = "1e309"` 6).
                let text = as_string(v);
                let calendar = calcvba_runtime::calendar::current();
                if let Ok(serial) =
                    calcvba_runtime::date_text::date_time_text_serial(&text, calendar)
                {
                    return Ok(Variant::from_date_f64(serial));
                }
                return match num(v) {
                    Ok(serial) if is_date_serial(serial) => Ok(Variant::from_date_f64(serial)),
                    Err(error) if error.code == 6 => Err(error),
                    _ => Err(ArithError::type_mismatch()),
                };
            }
            let serial = if v.vtype() == VarType::Date {
                v.as_date_f64().unwrap_or(0.0)
            } else {
                num(v)?
            };
            // A NaN Date (CDate of a Variant holding a NaN) stays one (Excel: a Date field takes
            // it; vra1's date-edges.3345). A number outside 1 January 100 .. 31 December 9999 is
            // Overflow.
            if v.vtype() == VarType::Date && serial.is_nan() {
                return Ok(v.clone());
            }
            if !is_date_serial(serial) {
                return Err(ArithError::overflow());
            }
            Ok(Variant::from_date_f64(serial))
        }
    }
}

pub fn coerce_string(v: &Variant) -> R {
    if is_null(v) {
        return Err(ArithError::null_use());
    }
    // An error value does not Let-convert to String (Excel: `s = CVErr(5)` raises 13).
    if v.vtype() == VarType::Error {
        return Err(ArithError::type_mismatch());
    }
    // A Byte array Let-converts to the String whose UTF-16LE storage is those bytes
    // (Excel: `bb = "AB": s = bb` gives "AB").
    if let Some(text) = calcvba_runtime::coerce::byte_array_string(v) {
        return text
            .map(Variant::from_string)
            .map_err(|_| ArithError::type_mismatch());
    }
    coerce_to(v, VarType::String).map_err(ArithError::from)
}

/// Coerce `v` for a store through a `VT_BYREF | vt` reference, as VBA's Let into the referenced
/// variable would: a Long target takes `"12"` as 12 and `2.5` as 2 (banker's rounding); `"abc"`
/// raises 13, `Null` 94 and `1E20` 6. A Variant target takes any value; an object target only an
/// object; an array target only an array of the same element type.
pub fn coerce_for_byref_target(v: &Variant, vt: u16) -> R {
    let numeric = |target| coerce_numeric(v, target);
    match vt {
        0x02 => numeric(NumericCoerceTarget::Integer),
        0x03 => numeric(NumericCoerceTarget::Long),
        0x04 => numeric(NumericCoerceTarget::Single),
        0x05 => numeric(NumericCoerceTarget::Double),
        0x06 => numeric(NumericCoerceTarget::Currency),
        0x07 => numeric(NumericCoerceTarget::Date),
        0x0B => numeric(NumericCoerceTarget::Boolean),
        0x11 => numeric(NumericCoerceTarget::Byte),
        0x14 => numeric(NumericCoerceTarget::LongLong),
        0x08 => coerce_string(v),
        0x0C => Ok(v.clone()),
        0x09 | 0x0D if v.vtype() == VarType::Object => Ok(v.clone()),
        vt if vt & 0x2000 != 0 && v.core().raw_vt() == vt => Ok(v.clone()),
        _ => Err(ArithError::type_mismatch()),
    }
}

/// Let `value` into element `flat` of the array in `array`. The binder converts the value for a
/// declared array; a Variant or a ByRef argument can hold an array of any type, whose elements
/// then take the value as a variable of their type would.
pub fn set_array_element(
    array: &mut Variant,
    flat: usize,
    value: &Variant,
) -> Result<(), ArithError> {
    if array.set_safearray_element(flat, value).is_ok() {
        return Ok(());
    }
    let element = array
        .array_element_vartype()
        .ok_or_else(ArithError::type_mismatch)?;
    let value = coerce_for_byref_target(value, element)?;
    array
        .set_safearray_element(flat, &value)
        .map_err(|_| ArithError::type_mismatch())
}

/// Pad with trailing spaces or truncate to a fixed UTF-16 code-unit length.
pub fn coerce_fixed_string(v: &Variant, len: usize) -> R {
    let text = coerce_string(v)?;
    let mut units = text.string_units().ok_or_else(ArithError::type_mismatch)?;
    if units.len() > len {
        units.truncate(len);
    } else {
        while units.len() < len {
            units.push(0x20);
        }
    }
    Ok(Variant::from_utf16_units(&units))
}

#[cfg(test)]
mod tests {
    use super::*;
    use calcvba_runtime::safe_array::SafeArray;

    #[test]
    fn numbered_keys_keep_the_prefix_and_the_full_long_range() {
        for n in [i32::MIN, -1, 0, 42, i32::MAX] {
            let prefix = [0xd800, 0, 0x6b];
            let key = concat(&Variant::from_utf16_units(&prefix), &Variant::from_i32(n)).unwrap();
            let expected: Vec<_> = prefix
                .into_iter()
                .chain(n.to_string().encode_utf16())
                .collect();
            assert_eq!(key.borrowed_string_units(), Some(expected.as_slice()));
        }
        let odd = concat(&Variant::from_bstr_bytes(&[65]), &Variant::from_i32(9)).unwrap();
        assert_eq!(odd.borrowed_string_bytes(), Some([65, 57, 0].as_slice()));
    }

    /// Arithmetic on Nothing is "Object variable not set" (91). An object the runtime did not
    /// make has no identity number of the runtime's and is no Nothing: reaching arithmetic
    /// with its default member unread, it is a value that is no number (13).
    #[test]
    fn an_object_the_runtime_did_not_make_is_not_nothing_to_arithmetic() {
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
        let one = Variant::from_i32(1);
        let number = |value: &Variant| {
            add(value, &one, NumericMode::Widening)
                .map(|_| 0)
                .unwrap_or_else(|error| error.code)
        };
        assert_eq!(number(&Variant::nothing()), 91);
        assert_eq!(number(&Variant::from_object_ref(object)), 13);
    }

    fn cmp_bool(l: &Variant, r: &Variant, op: CmpOp) -> bool {
        compare(l, r, StringCompareMode::Binary, op)
            .unwrap()
            .as_bool()
            .unwrap()
    }

    #[test]
    fn wide_integer_comparison_is_exact_not_via_f64() {
        // 2^53 and 2^53+1 are distinct LongLongs but the same f64.
        let big = Variant::from_i64(9_007_199_254_740_993);
        let smaller = Variant::from_i64(9_007_199_254_740_992);
        assert!(!cmp_bool(&big, &smaller, CmpOp::Eq), "2^53+1 != 2^53");
        assert!(cmp_bool(&big, &smaller, CmpOp::Gt), "2^53+1 > 2^53");
        assert!(cmp_bool(&big, &smaller, CmpOp::Ne));
        assert!(!cmp_bool(&smaller, &big, CmpOp::Gt));
        // Comparison agrees with the exact (i128) subtraction: they differ by 1.
        let diff = sub(&big, &smaller, NumericMode::Widening).unwrap();
        assert_eq!(diff.as_i64(), Some(1));
    }

    #[test]
    fn currency_comparison_is_exact_beyond_f64_precision() {
        // Two Currency values one 4-dp unit apart at a magnitude where f64 rounds
        // both to the same value.
        let a = Variant::from_currency_scaled_i64(9_223_372_036_854_775_806);
        let b = Variant::from_currency_scaled_i64(9_223_372_036_854_775_807);
        assert!(!cmp_bool(&a, &b, CmpOp::Eq));
        assert!(cmp_bool(&a, &b, CmpOp::Lt));
        assert!(cmp_bool(&b, &a, CmpOp::Gt));
    }

    #[test]
    fn decimal_cmp_is_exact_and_scale_aware() {
        use std::cmp::Ordering;
        // Differ by 1 in the last of ~29 digits (indistinguishable as f64).
        let max = Decimal96::from_parts(0xFFFF_FFFF, 0xFFFF_FFFF, 0xFFFF_FFFF, 0, false);
        let max_minus = Decimal96::from_parts(0xFFFF_FFFE, 0xFFFF_FFFF, 0xFFFF_FFFF, 0, false);
        assert_eq!(decimal_cmp(max_minus, max), Some(Ordering::Less));
        assert_eq!(decimal_cmp(max, max), Some(Ordering::Equal));
        // Scale-aware: 1 (scale 0) == 1.00 (100 at scale 2).
        let one = Decimal96::from_parts(1, 0, 0, 0, false);
        let one_hundredths = Decimal96::from_parts(100, 0, 0, 2, false);
        assert_eq!(decimal_cmp(one, one_hundredths), Some(Ordering::Equal));
        // Sign and negative-magnitude ordering: -2 < -1 < 1.
        let neg_one = Decimal96::from_parts(1, 0, 0, 0, true);
        let neg_two = Decimal96::from_parts(2, 0, 0, 0, true);
        assert_eq!(decimal_cmp(neg_one, one), Some(Ordering::Less));
        assert_eq!(decimal_cmp(neg_two, neg_one), Some(Ordering::Less));
        // Signed zero compares equal to zero.
        let neg_zero = Decimal96::from_parts(0, 0, 0, 0, true);
        let pos_zero = Decimal96::from_parts(0, 0, 0, 0, false);
        assert_eq!(decimal_cmp(neg_zero, pos_zero), Some(Ordering::Equal));
    }

    #[test]
    fn small_integers_and_floats_are_unaffected() {
        // Regression: ordinary comparisons still work (exact path is a no-op or
        // agrees).
        assert!(cmp_bool(
            &Variant::from_i32(3),
            &Variant::from_i32(2),
            CmpOp::Gt
        ));
        assert!(cmp_bool(
            &Variant::from_f64(2.5),
            &Variant::from_f64(2.5),
            CmpOp::Eq
        ));
        assert!(cmp_bool(
            &Variant::from_i64(5),
            &Variant::from_f64(5.0),
            CmpOp::Eq
        ));
    }

    /// Widening `+`/`-` re-tag a `Date` result per live VBA: any `Date` operand in a
    /// `+` (incl. `Date + Date`) gives a `Date`; a single `Date` operand in a `-` gives
    /// a `Date`, but `Date - Date` is a plain `Double`. `*` is never a `Date`.
    #[test]
    fn date_arithmetic_preserves_or_drops_the_date_subtype() {
        let d = Variant::from_date_f64(36526.0); // #1/1/2000#
        let one = Variant::from_i32(1);
        let w = NumericMode::Widening;
        let ty = |r: R| r.unwrap().vtype();
        assert_eq!(ty(add(&d, &one, w)), VarType::Date);
        assert_eq!(ty(add(&one, &d, w)), VarType::Date);
        assert_eq!(ty(add(&d, &d, w)), VarType::Date);
        assert_eq!(ty(sub(&d, &one, w)), VarType::Date);
        assert_eq!(ty(sub(&one, &d, w)), VarType::Date);
        assert_eq!(ty(sub(&d, &d, w)), VarType::Double);
        assert_eq!(ty(mul(&d, &Variant::from_i32(2), w)), VarType::Double);
    }

    /// Let to a Date reads text as CDate does (Excel, vra1's conv-edges LetDate rows): a time
    /// first ("1.5" is 01:05, "1.2.3" 01:02:03), a date without a year in this year, and text
    /// outside the Date range is a type mismatch; a number outside it stays Overflow (Excel:
    /// `dt = 3000000` raises 6).
    #[test]
    fn let_to_a_date_reads_text_as_cdate() {
        let date = |text: &str| {
            coerce_numeric(&Variant::from_string(text), NumericCoerceTarget::Date)
                .map(|v| (v.vtype(), v.as_date_f64().unwrap_or(f64::NAN)))
                .map_err(|e| e.code)
        };
        let serial = |h: f64, m: f64, s: f64| (h * 3600.0 + m * 60.0 + s) / 86400.0;
        assert_eq!(date("1.5"), Ok((VarType::Date, serial(1.0, 5.0, 0.0))));
        assert_eq!(date("0.1"), Ok((VarType::Date, serial(0.0, 1.0, 0.0))));
        assert_eq!(date("1.2.3"), Ok((VarType::Date, serial(1.0, 2.0, 3.0))));
        assert_eq!(date("13:30"), Ok((VarType::Date, 0.5625)));
        assert_eq!(date("12:00 PM"), Ok((VarType::Date, 0.5)));
        assert_eq!(date("2020/01/02"), Ok((VarType::Date, 43832.0)));
        // Two numbers that are not a month and day of this year are a month and year
        // (Excel: "1,000" and "1,00" are 1 January 2000).
        assert_eq!(date("1,000"), Ok((VarType::Date, 36526.0)));
        assert_eq!(date("1,00"), Ok((VarType::Date, 36526.0)));
        let jan_2 = calcvba_runtime::date::with_date_clock(
            || 46_000.0, // 2025-12-09
            || date("1/2"),
        );
        assert_eq!(jan_2, Ok((VarType::Date, 45659.0)));
        for text in ["1e308", "2147483648", "&H7FFFFFFF", "x"] {
            assert_eq!(date(text), Err(13), "{text}");
        }
        for text in ["1e309", "-1e309", "1.7976931348623159e308"] {
            assert_eq!(date(text), Err(6), "{text}");
        }
        assert_eq!(
            coerce_numeric(&Variant::from_i32(3_000_000), NumericCoerceTarget::Date)
                .map_err(|e| e.code)
                .map(|_| ()),
            Err(6)
        );
    }

    /// `+` with a String and a Date reads the String as Let to a Date does (Excel, vra1's
    /// typed-shape +:ST/+:TS rows: "2.5" + #0:00# is 02:05; "2147483648" and "True" are 13);
    /// `*` still reads it as a number.
    #[test]
    fn adding_text_to_a_date_reads_the_text_as_a_date() {
        let w = NumericMode::Widening;
        let text = |s: &str| Variant::from_string(s);
        let day = |x: f64| Variant::from_date_f64(x);
        let shown = |r: R| r.map(|v| (v.vtype(), v.as_date_f64())).map_err(|e| e.code);
        let five_past_two = 125.0 / 1440.0;
        assert_eq!(
            shown(add(&text("2.5"), &day(0.0), w)),
            Ok((VarType::Date, Some(five_past_two)))
        );
        assert_eq!(
            shown(add(&day(1.5), &text("2.5"), w)),
            Ok((VarType::Date, Some(1.5 + five_past_two)))
        );
        assert_eq!(
            shown(add(&text(" 3 "), &day(1.5), w)),
            Ok((VarType::Date, Some(4.5)))
        );
        for bad in ["2147483648", "True", "x"] {
            assert_eq!(shown(add(&text(bad), &day(0.0), w)), Err(13), "{bad}");
            assert_eq!(shown(add(&day(0.0), &text(bad), w)), Err(13), "{bad}");
        }
        let product = mul(&text("2.5"), &day(2.0), w).map(|v| v.as_f64());
        assert_eq!(product.map_err(|e| e.code), Ok(Some(5.0)));
    }

    /// Let reads number text as the conversion functions do (Excel, vra1's conv-edges rows, an
    /// en-ZA machine): spaces inside the number and a leading currency symbol are allowed, and
    /// vbNullString to a Boolean is 5 ("" is 13).
    #[test]
    fn let_reads_number_text_as_cdbl() {
        calcvba_runtime::regional::with_settings(
            calcvba_runtime::regional::RegionalSettings::en_za(),
            || {
                let coerce = |text: &str, target| {
                    coerce_numeric(&Variant::from_string(text), target)
                        .map(|v| coerce_to(&v, VarType::Double).ok().and_then(|d| d.as_f64()))
                        .map_err(|e| e.code)
                };
                assert_eq!(
                    coerce("1 000", NumericCoerceTarget::Double),
                    Ok(Some(1000.0))
                );
                assert_eq!(
                    coerce("1 000", NumericCoerceTarget::Integer),
                    Ok(Some(1000.0))
                );
                assert_eq!(coerce("1 000", NumericCoerceTarget::Byte), Err(6));
                assert_eq!(coerce("R5", NumericCoerceTarget::Currency), Ok(Some(5.0)));
                assert_eq!(coerce("R5", NumericCoerceTarget::Long), Ok(Some(5.0)));
                assert_eq!(coerce("$5", NumericCoerceTarget::Double), Err(13));
                let null_string =
                    coerce_numeric(&Variant::null_string(), NumericCoerceTarget::Boolean);
                assert_eq!(null_string.map_err(|e| e.code).map(|_| ()), Err(5));
                assert_eq!(coerce("", NumericCoerceTarget::Boolean), Err(13));
                assert_eq!(coerce(" ", NumericCoerceTarget::Boolean), Err(13));
                assert_eq!(coerce("", NumericCoerceTarget::Integer), Err(13));
                let bool_of = |text: &str| {
                    coerce_numeric(&Variant::from_string(text), NumericCoerceTarget::Boolean)
                        .map(|v| v.as_bool())
                        .map_err(|e| e.code)
                };
                assert_eq!(bool_of("R5"), Ok(Some(true)));
                assert_eq!(bool_of("1 000"), Ok(Some(true)));
            },
        );
    }

    /// A LongLong converts to Currency by scaling in 64 bits, wrapping (Excel, conv-edges.6262:
    /// Let of 2^63-1 to a Currency is -1@; conv-shape.974/.978 for CCur).
    #[test]
    fn longlong_to_currency_wraps_as_excel_vba() {
        let cy = |n: i64| {
            coerce_numeric(&Variant::from_i64(n), NumericCoerceTarget::Currency)
                .map(|v| v.as_currency_scaled_i64())
                .map_err(|e| e.code)
        };
        assert_eq!(cy(i64::MAX), Ok(Some(-10_000)));
        assert_eq!(cy(i64::MIN), Ok(Some(0)));
        assert_eq!(
            cy(9_007_199_254_740_993),
            Ok(Some(-2_161_727_821_137_828_080))
        );
        assert_eq!(cy(-2_147_483_649), Ok(Some(-21_474_836_490_000)));
    }

    #[test]
    fn currency_arithmetic_uses_exact_scaled_integer_math() {
        let c = |scaled| Variant::from_currency_scaled_i64(scaled);
        let checked = NumericMode::Checked(NumericCoerceTarget::Currency);
        let widening = NumericMode::Widening;

        let near = c(300_000_000_001);
        let product = mul(&near, &near, checked).expect("near-boundary product");
        assert_eq!(
            product.as_currency_scaled_i64(),
            Some(9_000_000_000_060_000_000)
        );

        let ordinary = mul(&c(12_345), &c(67_891), widening).expect("ordinary product");
        assert_eq!(ordinary.vtype(), VarType::Currency);
        assert_eq!(ordinary.as_currency_scaled_i64(), Some(83_811));

        let negative = mul(&c(-12_345), &c(67_891), widening).expect("negative product");
        assert_eq!(negative.as_currency_scaled_i64(), Some(-83_811));

        let sum = add(&c(9_223_372_036_854_770_000), &c(5_807), widening).expect("exact max add");
        assert_eq!(sum.as_currency_scaled_i64(), Some(i64::MAX));

        let diff = sub(&c(i64::MIN), &c(-1), checked).expect("exact min plus one");
        assert_eq!(diff.as_currency_scaled_i64(), Some(i64::MIN + 1));

        let recoerced =
            coerce_numeric(&c(9_000_000_000_060_000_000), NumericCoerceTarget::Currency)
                .expect("Currency-to-Currency coercion");
        assert_eq!(
            recoerced.as_currency_scaled_i64(),
            Some(9_000_000_000_060_000_000)
        );
    }

    #[test]
    fn currency_multiplication_rounds_ties_to_even_scaled_units() {
        let c = |scaled| Variant::from_currency_scaled_i64(scaled);
        let checked = NumericMode::Checked(NumericCoerceTarget::Currency);

        let down_to_even = mul(&c(1), &c(5_000), checked).expect("0.5 scaled-unit tie");
        assert_eq!(down_to_even.as_currency_scaled_i64(), Some(0));

        let up_to_even = mul(&c(3), &c(5_000), checked).expect("1.5 scaled-unit tie");
        assert_eq!(up_to_even.as_currency_scaled_i64(), Some(2));
    }

    #[test]
    fn currency_arithmetic_overflow_reports_overflow() {
        let c = |scaled| Variant::from_currency_scaled_i64(scaled);
        let checked = NumericMode::Checked(NumericCoerceTarget::Currency);

        assert_eq!(add(&c(i64::MAX), &c(1), checked).unwrap_err().code, 6);
        assert_eq!(sub(&c(i64::MIN), &c(1), checked).unwrap_err().code, 6);
        assert_eq!(mul(&c(i64::MAX), &c(20_000), checked).unwrap_err().code, 6);
    }

    /// Coercing a string to `Boolean` (the implicit `Dim b As Boolean: b = …` path)
    /// recognizes the `"True"`/`"False"` literals like `CBool`, converts numeric
    /// strings by non-zero-ness, and raises Type mismatch (13) on anything else.
    #[test]
    fn coerce_string_to_boolean_matches_cbool() {
        let b = |s: &str| coerce_numeric(&Variant::from_string(s), NumericCoerceTarget::Boolean);
        assert_eq!(b("True").unwrap().as_bool(), Some(true));
        assert_eq!(b("false").unwrap().as_bool(), Some(false));
        assert_eq!(b("tRuE").unwrap().as_bool(), Some(true));
        assert_eq!(b("5").unwrap().as_bool(), Some(true));
        assert_eq!(b("0").unwrap().as_bool(), Some(false));
        assert_eq!(b("-1").unwrap().as_bool(), Some(true));
        // Strict like live VBA: padded/non-numeric, non-literal strings are Type mismatch.
        assert_eq!(b("  False  ").unwrap_err().code, 13);
        assert_eq!(b("yes").unwrap_err().code, 13);
    }

    /// `(Not Not arr) = 0` for an unallocated dynamic array (an `Empty` slot),
    /// and `≠ 0` for an allocated one — the VBA allocation-probe idiom.
    #[test]
    fn not_not_array_probes_allocation() {
        // Unallocated `Dim a()` is an Empty slot: `!0 = -1`, then `!(-1) = 0`.
        let unallocated = Variant::empty();
        let inner = not(&unallocated).unwrap();
        let outer = not(&inner).unwrap();
        assert_eq!(int(&outer).unwrap(), 0, "unallocated array probes as 0");

        // An allocated array (a bounded SafeArray) double-Nots to a non-zero.
        let allocated = Variant::from_safearray(SafeArray::from_variants(vec![
            Variant::from_i32(1),
            Variant::from_i32(2),
        ]));
        let inner = not(&allocated).unwrap();
        let outer = not(&inner).unwrap();
        assert_ne!(
            int(&outer).unwrap(),
            0,
            "allocated array probes as non-zero"
        );
    }

    /// A single `Not <allocated array>` no longer faults type 13 — it returns a
    /// numeric value (the complement of the descriptor handle).
    #[test]
    fn not_of_allocated_array_is_numeric_not_a_fault() {
        let allocated =
            Variant::from_safearray(SafeArray::from_variants(vec![Variant::from_i32(7)]));
        let result = not(&allocated).expect("Not on an array must not fault");
        assert!(int(&result).is_ok());
    }

    /// FU#3 fidelity: string comparison distinguishes lone surrogate halves instead of
    /// folding them to U+FFFD. `ChrW(&HD800)` and `ChrW(&HDC00)` are distinct UTF-16 code
    /// units and must compare UNEQUAL — the pre-fix lossy `as_string` path folded both to
    /// U+FFFD and reported them equal. Also pins round-trip, ordering, and concat parity.
    #[test]
    fn lone_surrogate_strings_compare_by_code_unit() {
        let high = Variant::from_utf16_units(&[0xD800]);
        let low = Variant::from_utf16_units(&[0xDC00]);
        let replacement = Variant::from_utf16_units(&[0xFFFD]);
        let mode = StringCompareMode::Binary;

        // Each half survives verbatim (faithful round-trip).
        assert_eq!(high.string_units(), Some(vec![0xD800]));
        assert_eq!(low.string_units(), Some(vec![0xDC00]));

        // Distinct halves are NOT equal (the lossy path returned True here pre-fix), and a
        // lone high surrogate is not the replacement char either.
        let eq = compare(&high, &low, mode, CmpOp::Eq).unwrap();
        assert_eq!(
            int(&eq).unwrap(),
            0,
            "ChrW(&HD800) = ChrW(&HDC00) must be False"
        );
        let eq_repl = compare(&high, &replacement, mode, CmpOp::Eq).unwrap();
        assert_eq!(
            int(&eq_repl).unwrap(),
            0,
            "ChrW(&HD800) = ChrW(&HFFFD) must be False"
        );

        // A lone-surrogate string equals itself, and ordering is by code unit.
        let eq_self = compare(
            &high,
            &Variant::from_utf16_units(&[0xD800]),
            mode,
            CmpOp::Eq,
        )
        .unwrap();
        assert_ne!(
            int(&eq_self).unwrap(),
            0,
            "a lone-surrogate string equals itself"
        );
        let lt = compare(&high, &low, mode, CmpOp::Lt).unwrap();
        assert_ne!(int(&lt).unwrap(), 0, "0xD800 < 0xDC00 by code unit");

        // Concatenating the two halves yields the real surrogate PAIR verbatim.
        let pair = concat(&high, &low).unwrap();
        assert_eq!(pair.string_units(), Some(vec![0xD800, 0xDC00]));
    }
}
