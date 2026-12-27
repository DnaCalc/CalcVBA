use crate::decimal::{Decimal96, DecimalError};
use crate::{Variant, coerce::coerce_to, variant::VarType};

/// A `Decimal` arithmetic operator (VarDecAdd/Sub/Mul/Div).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecimalOp {
    Add,
    Sub,
    Mul,
    Div,
}

/// An operand of a Decimal operation as a Decimal: integers, Boolean, Empty and Currency
/// exactly, Single/Double/Date to their significant digits, a String by its numeric text.
pub fn to_decimal(v: &Variant) -> Result<Decimal96, DecimalError> {
    let exact = |n: i64| Ok(Decimal96::from_i64(n));
    match v.vtype() {
        VarType::Decimal => v.as_decimal96().ok_or(DecimalError::TypeMismatch),
        VarType::Empty => exact(0),
        VarType::Boolean => exact(if v.as_bool().unwrap_or(false) { -1 } else { 0 }),
        VarType::Byte => exact(i64::from(v.as_u8().unwrap_or(0))),
        VarType::SignedByte => exact(i64::from(v.as_i8().unwrap_or(0))),
        VarType::Integer => exact(i64::from(v.as_i16().unwrap_or(0))),
        VarType::UnsignedInteger => exact(i64::from(v.as_u16().unwrap_or(0))),
        VarType::Long => exact(i64::from(v.as_i32().unwrap_or(0))),
        VarType::UnsignedLong | VarType::UnsignedInt => exact(i64::from(v.as_u32().unwrap_or(0))),
        VarType::LongLong => exact(v.as_i64().unwrap_or(0)),
        VarType::UnsignedLongLong => Ok(Decimal96::from_u96(
            u128::from(v.as_u64().unwrap_or(0)),
            0,
            false,
        )),
        VarType::Currency => {
            let scaled = v.as_currency_scaled_i64().unwrap_or(0);
            Ok(Decimal96::from_u96(u128::from(scaled.unsigned_abs()), 4, scaled < 0).trimmed())
        }
        VarType::Single => Decimal96::from_f32(v.as_f32().unwrap_or(0.0)),
        VarType::Double => Decimal96::from_f64(v.as_f64().unwrap_or(0.0)),
        VarType::Date => Decimal96::from_f64(v.as_date_f64().unwrap_or(0.0)),
        VarType::String => {
            let text = v.as_bstr().map(|b| b.as_str()).unwrap_or_default();
            let text = crate::coerce::number_text_body(&text);
            match Decimal96::parse_text(&text) {
                Some(result) => result,
                None => crate::coerce::parse_plain_number(&text)
                    .map_err(|e| e.decimal_error())
                    .and_then(Decimal96::from_f64),
            }
        }
        VarType::ByRef => to_decimal(&v.try_clone().map_err(|_| DecimalError::TypeMismatch)?),
        _ => Err(DecimalError::TypeMismatch),
    }
}

/// `l op r` in the Decimal type when either operand is a `Decimal` (VBA gives the Decimal
/// result then); `Ok(None)` when neither is.
pub fn decimal_binop(
    l: &Variant,
    r: &Variant,
    op: DecimalOp,
) -> Result<Option<Variant>, DecimalError> {
    if l.vtype() != VarType::Decimal && r.vtype() != VarType::Decimal {
        return Ok(None);
    }
    let (a, b) = (to_decimal(l)?, to_decimal(r)?);
    let value = match op {
        DecimalOp::Add => a.checked_add(b),
        DecimalOp::Sub => a.checked_sub(b),
        DecimalOp::Mul => a.checked_mul(b),
        DecimalOp::Div => a.checked_div(b),
    }?;
    Ok(Some(Variant::from_decimal96(value)))
}

fn decimal_lane(l: &Variant, r: &Variant, op: DecimalOp) -> Result<Option<Variant>, String> {
    decimal_binop(l, r, op).map_err(|e| match e {
        DecimalError::Overflow => "runtime error: 6 (Overflow)".to_string(),
        DecimalError::DivideByZero => "runtime error: 11 (Division by zero)".to_string(),
        DecimalError::TypeMismatch => "runtime error: 13 (Type mismatch)".to_string(),
    })
}

/// VBA **Variant** integer-arithmetic promotion: compute integral operands exactly
/// and return the smallest carrier at least as wide as the operands that can hold
/// the result (`Byte` -> `Integer` -> `Long` -> `Double`, with `Boolean` joining
/// the `Integer` lane). `LongLong` operands stay in the `LongLong` lane unless
/// they overflow, where VBA widens to `Double`. Used by the widening regime
/// ([`calcvba_bundle::NumericMode::Widening`]); the *fixed* regime is handled in
/// the VM with an Overflow error instead of widening.
fn widen_double(
    lhs: &Variant,
    rhs: &Variant,
    f: impl Fn(f64, f64) -> f64,
) -> Result<Variant, String> {
    // A `Single` combined with `Byte`, `Integer`, `Boolean` or another `Single` stays `Single` in
    // Office (it becomes `Double` when the result no longer fits, and for `Long`/`LongLong`).
    let single_lane = |v: &Variant| {
        matches!(
            v.vtype(),
            VarType::Single | VarType::Byte | VarType::Integer | VarType::Boolean
        )
    };
    let single_result = single_lane(lhs)
        && single_lane(rhs)
        && (lhs.vtype() == VarType::Single || rhs.vtype() == VarType::Single);
    let l = coerce_to(lhs, VarType::Double)?;
    let r = coerce_to(rhs, VarType::Double)?;
    let value = f(l.as_f64().unwrap_or(0.0), r.as_f64().unwrap_or(0.0));
    if single_result && value.is_finite() && value.abs() <= f64::from(f32::MAX) {
        return Ok(Variant::from_f32(value as f32));
    }
    Ok(Variant::from_f64(value))
}

fn i64_or_double(v: Option<i64>, lossy: impl Fn() -> f64) -> Variant {
    match v {
        Some(n) => Variant::from_i64(n),
        None => Variant::from_f64(lossy()),
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum IntFloor {
    Byte,
    Integer,
    Long,
    LongLong,
}

enum IntLane {
    Integral { value: i64, floor: IntFloor },
}

fn int_lane(v: &Variant) -> Option<IntLane> {
    let (value, floor) = match v.vtype() {
        VarType::Byte => (i64::from(v.as_u8().unwrap_or(0)), IntFloor::Byte),
        VarType::Boolean => (
            if v.as_bool().unwrap_or(false) { -1 } else { 0 },
            IntFloor::Integer,
        ),
        VarType::Integer => (i64::from(v.as_i16().unwrap_or(0)), IntFloor::Integer),
        VarType::Long => (i64::from(v.as_i32().unwrap_or(0)), IntFloor::Long),
        VarType::LongLong => (v.as_i64().unwrap_or(0), IntFloor::LongLong),
        _ => return None,
    };
    Some(IntLane::Integral { value, floor })
}

fn integer_or_wider(value: i64, floor: IntFloor) -> Variant {
    if floor <= IntFloor::Byte && (0..=i64::from(u8::MAX)).contains(&value) {
        Variant::from_u8(value as u8)
    } else if floor <= IntFloor::Integer
        && (i64::from(i16::MIN)..=i64::from(i16::MAX)).contains(&value)
    {
        Variant::from_i16(value as i16)
    } else if floor <= IntFloor::Long
        && (i64::from(i32::MIN)..=i64::from(i32::MAX)).contains(&value)
    {
        Variant::from_i32(value as i32)
    } else {
        Variant::from_f64(value as f64)
    }
}

fn int_binop(
    lhs: IntLane,
    rhs: IntLane,
    checked: impl Fn(i64, i64) -> Option<i64>,
    lossy: impl Fn(i64, i64) -> f64,
) -> Variant {
    let (
        IntLane::Integral {
            value: a,
            floor: af,
        },
        IntLane::Integral {
            value: b,
            floor: bf,
        },
    ) = (lhs, rhs);
    let floor = af.max(bf);
    if floor == IntFloor::LongLong {
        i64_or_double(checked(a, b), || lossy(a, b))
    } else if let Some(value) = checked(a, b) {
        integer_or_wider(value, floor)
    } else {
        Variant::from_f64(lossy(a, b))
    }
}

pub fn add(lhs: &Variant, rhs: &Variant) -> Result<Variant, String> {
    if let Some(value) = decimal_lane(lhs, rhs, DecimalOp::Add)? {
        return Ok(value);
    }
    if let (Some(l), Some(r)) = (int_lane(lhs), int_lane(rhs)) {
        return Ok(int_binop(
            l,
            r,
            |a, b| a.checked_add(b),
            |a, b| a as f64 + b as f64,
        ));
    }
    widen_double(lhs, rhs, |a, b| a + b)
}

pub fn sub(lhs: &Variant, rhs: &Variant) -> Result<Variant, String> {
    if let Some(value) = decimal_lane(lhs, rhs, DecimalOp::Sub)? {
        return Ok(value);
    }
    if let (Some(l), Some(r)) = (int_lane(lhs), int_lane(rhs)) {
        return Ok(int_binop(
            l,
            r,
            |a, b| a.checked_sub(b),
            |a, b| a as f64 - b as f64,
        ));
    }
    widen_double(lhs, rhs, |a, b| a - b)
}

pub fn mul(lhs: &Variant, rhs: &Variant) -> Result<Variant, String> {
    if let Some(value) = decimal_lane(lhs, rhs, DecimalOp::Mul)? {
        return Ok(value);
    }
    if let (Some(l), Some(r)) = (int_lane(lhs), int_lane(rhs)) {
        return Ok(int_binop(
            l,
            r,
            |a, b| a.checked_mul(b),
            |a, b| a as f64 * b as f64,
        ));
    }
    widen_double(lhs, rhs, |a, b| a * b)
}

pub fn neg(v: &Variant) -> Result<Variant, String> {
    if let Some(IntLane::Integral { value, floor }) = int_lane(v) {
        return Ok(if floor == IntFloor::LongLong {
            i64_or_double(value.checked_neg(), || -(value as f64))
        } else {
            integer_or_wider(-value, floor)
        });
    }
    // Unary minus keeps the operand's type: Single, Currency, Date and Decimal stay themselves.
    match v.vtype() {
        VarType::Empty => return Ok(Variant::from_i16(0)),
        VarType::Single => return Ok(Variant::from_f32(-v.as_f32().unwrap_or(0.0))),
        VarType::Date => return Ok(Variant::from_date_f64(-v.as_date_f64().unwrap_or(0.0))),
        VarType::Decimal => {
            if let Some(d) = v.as_decimal96() {
                return Ok(Variant::from_decimal96(d.negated()));
            }
        }
        VarType::Currency => {
            let scaled = v.as_currency_scaled_i64().unwrap_or(0);
            return scaled
                .checked_neg()
                .map(Variant::from_currency_scaled_i64)
                .ok_or_else(|| "runtime error: 6 (Overflow)".to_string());
        }
        _ => {}
    }
    let d = coerce_to(v, VarType::Double)?;
    Ok(Variant::from_f64(-d.as_f64().unwrap_or(0.0)))
}

#[cfg(test)]
mod tests {
    use super::add;
    use crate::Variant;

    #[test]
    fn integer_add_keeps_integer_when_in_range() {
        let lhs = Variant::from_i16(10);
        let rhs = Variant::from_i16(12);
        let out = add(&lhs, &rhs).expect("add should succeed");
        assert_eq!(out.as_i16(), Some(22));
    }

    #[test]
    fn integer_add_promotes_to_long_at_boundary() {
        let lhs = Variant::from_i16(i16::MAX);
        let rhs = Variant::from_i16(1);
        let out = add(&lhs, &rhs).expect("add should succeed");
        assert_eq!(out.as_i32(), Some(32768));
    }

    #[test]
    fn mixed_add_uses_double() {
        let lhs = Variant::from_i32(10);
        let rhs = Variant::from_f64(0.5);
        let out = add(&lhs, &rhs).expect("add should succeed");
        assert_eq!(out.as_f64(), Some(10.5));
    }

    #[test]
    fn mixed_integer_long_stays_in_integer_lane() {
        // Oracle rule 1: numeric_join(Integer, Long) = Long — never Double.
        let out = add(&Variant::from_i32(1), &Variant::from_i16(-2)).expect("add");
        assert_eq!(out.as_i32(), Some(-1), "Long + Integer must yield Long");
        let out = super::sub(&Variant::from_i16(3), &Variant::from_i32(5)).expect("sub");
        assert_eq!(out.as_i32(), Some(-2), "Integer - Long must yield Long");
        let out = super::mul(&Variant::from_i16(7), &Variant::from_i32(6)).expect("mul");
        assert_eq!(out.as_i32(), Some(42), "Integer * Long must yield Long");
    }

    #[test]
    fn byte_and_boolean_compute_as_integers() {
        // Byte stays Byte when the result fits and then widens through Integer;
        // Boolean computes as Integer with True = -1.
        let out = add(&Variant::from_u8(1), &Variant::from_u8(2)).expect("add");
        assert_eq!(out.as_u8(), Some(3), "Byte + Byte stays Byte in range");
        let out = add(&Variant::from_u8(200), &Variant::from_u8(100)).expect("add");
        assert_eq!(out.as_i16(), Some(300), "Byte + Byte widens to Integer");
        let out = add(&Variant::from_bool(true), &Variant::from_i16(1)).expect("add");
        assert_eq!(out.as_i16(), Some(0), "True + 1 = 0");
    }

    #[test]
    fn mixed_longlong_joins_longlong_lane() {
        let out = add(&Variant::from_i64(5_000_000_000), &Variant::from_i16(1)).expect("add");
        assert_eq!(out.as_i64(), Some(5_000_000_001));
    }

    #[test]
    fn neg_byte_and_boolean_stay_integral() {
        let out = super::neg(&Variant::from_u8(5)).expect("neg");
        assert_eq!(out.as_i16(), Some(-5), "-Byte(5) must widen to Integer");
        let out = super::neg(&Variant::from_bool(true)).expect("neg");
        assert_eq!(out.as_i16(), Some(1), "-True = 1");
    }
}

#[cfg(test)]
mod proptests {
    use super::add;
    use crate::Variant;
    use crate::variant::VarType;
    use proptest::prelude::*;

    proptest! {
        /// Integer+Integer must keep Integer in range and promote when necessary.
        #[test]
        fn prop_integer_add_uses_excel_variant_ladder(a: i16, b: i16) {
            let lhs = Variant::from_i16(a);
            let rhs = Variant::from_i16(b);
            let result = add(&lhs, &rhs).expect("Integer+Integer should succeed");
            let sum = a as i32 + b as i32;
            if (i32::from(i16::MIN)..=i32::from(i16::MAX)).contains(&sum) {
                prop_assert_eq!(result.vtype(), VarType::Integer);
                prop_assert_eq!(result.as_i16(), Some(sum as i16));
            } else {
                prop_assert_eq!(result.vtype(), VarType::Long);
                prop_assert_eq!(result.as_i32(), Some(sum));
            }
        }

        /// Long+Long must produce Long when the sum fits, or Double on overflow.
        #[test]
        fn prop_long_add_overflow_promotes_to_double(a: i32, b: i32) {
            let lhs = Variant::from_i32(a);
            let rhs = Variant::from_i32(b);
            let result = add(&lhs, &rhs).expect("Long+Long should succeed");
            let sum = a as i64 + b as i64;
            if sum > i32::MAX as i64 || sum < i32::MIN as i64 {
                prop_assert_eq!(result.vtype(), VarType::Double,
                    "overflow sum {} should promote to Double", sum);
                prop_assert_eq!(result.as_f64(), Some(sum as f64));
            } else {
                prop_assert_eq!(result.vtype(), VarType::Long,
                    "non-overflow sum {} should stay Long", sum);
                prop_assert_eq!(result.as_i32(), Some(sum as i32));
            }
        }

        /// Integer addition must be commutative.
        #[test]
        fn prop_integer_add_commutative(a: i16, b: i16) {
            let result_ab = add(&Variant::from_i16(a), &Variant::from_i16(b))
                .expect("add should succeed");
            let result_ba = add(&Variant::from_i16(b), &Variant::from_i16(a))
                .expect("add should succeed");
            prop_assert_eq!(result_ab.as_i32(), result_ba.as_i32(),
                "commutativity failed for {} + {}", a, b);
        }

        /// Long addition must be commutative.
        #[test]
        fn prop_long_add_commutative(a: i32, b: i32) {
            let result_ab = add(&Variant::from_i32(a), &Variant::from_i32(b))
                .expect("add should succeed");
            let result_ba = add(&Variant::from_i32(b), &Variant::from_i32(a))
                .expect("add should succeed");
            // Compare data bytes since result could be Long or Double
            prop_assert_eq!(result_ab.vtype(), result_ba.vtype());
            match result_ab.vtype() {
                VarType::Long => prop_assert_eq!(result_ab.as_i32(), result_ba.as_i32()),
                VarType::Double => prop_assert_eq!(result_ab.as_f64(), result_ba.as_f64()),
                _ => prop_assert!(false, "unexpected result type {:?}", result_ab.vtype()),
            }
        }
    }
}
