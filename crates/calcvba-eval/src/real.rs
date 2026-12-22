//! Typed floating expressions: `+ - * /`, minus, Abs, Int, Fix and Sgn on declared numbers.
//!
//! Excel VBA keeps 64 significant bits between these operations and converts the result once, to
//! the type of the place it is stored in (conformance/excel-measurements/extended-precision).
//! VM3 and the JIT evaluate the same step list here: on x64 with the processor's 64-bit registers,
//! elsewhere with [`Extended`]. The two give the same bits.

use crate::arith::ArithError;
use calcvba_bundle::{NumericCoerceTarget, REAL_DEPTH, RealStep};
use calcvba_runtime::coerce::is_date_serial;
use calcvba_runtime::extended::{Extended, add_stored, div_stored, mul_stored};
use calcvba_runtime::{VarType, Variant};

#[cfg(all(target_arch = "x86_64", not(miri)))]
mod x87;

/// What a stored result is: the bits of a Double, Date or Single, an integer (a Boolean is 0 or
/// -1), or a scaled Currency.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stored {
    pub raw: u64,
    /// A Double past its range is stored as an infinity and raises Overflow after that.
    pub overflow: bool,
}

/// Evaluate `steps` over the operands' raw bits (an integer sign-extended) and convert the result
/// to `to`. A division by zero raises 11, or 6 for 0 / 0, once the whole expression has been
/// evaluated. `quiet` is a comparison's operand: past the range it is infinite, without an error.
pub fn evaluate(
    steps: &[RealStep],
    operands: &[u64],
    to: NumericCoerceTarget,
    quiet: bool,
) -> Result<Stored, ArithError> {
    if to == NumericCoerceTarget::Double
        && !quiet
        && let ([RealStep::LoadDouble, RealStep::LoadDouble, op], [a, b]) = (steps, operands)
    {
        return pair(*op, f64::from_bits(*a), f64::from_bits(*b));
    }
    // An infinity or NaN goes the long way, which knows where it came from.
    #[cfg(all(target_arch = "x86_64", not(miri)))]
    if to == NumericCoerceTarget::Double {
        if let Some(result) = x87::double(steps, operands).filter(|x| x.is_finite()) {
            return Ok(Stored {
                raw: result.to_bits(),
                overflow: false,
            });
        }
    } else if let Some(value) = x87::wide(steps, operands).filter(|x| x.is_finite()) {
        return store(value, to, quiet);
    }
    let value = value(steps, operands)?;
    // Minus, Abs, Int and Fix hand on an infinity or NaN held in a variable (atlas typed-shape).
    let handed_on = !value.is_finite()
        && matches!(
            to,
            NumericCoerceTarget::Double | NumericCoerceTarget::Single
        )
        && matches!(
            steps.last(),
            Some(RealStep::Neg | RealStep::Abs | RealStep::Int | RealStep::Fix)
        );
    store(value, to, quiet || handed_on)
}

impl Stored {
    /// The result as a value of the type it was converted `to`.
    pub fn into_variant(self, to: NumericCoerceTarget) -> Variant {
        let raw = self.raw;
        match to {
            NumericCoerceTarget::Byte => Variant::from_u8(raw as u8),
            NumericCoerceTarget::Integer => Variant::from_i16(raw as i16),
            NumericCoerceTarget::Long => Variant::from_i32(raw as i32),
            NumericCoerceTarget::LongLong => Variant::from_i64(raw as i64),
            NumericCoerceTarget::Single => Variant::from_f32(f32::from_bits(raw as u32)),
            NumericCoerceTarget::Double => Variant::from_f64(f64::from_bits(raw)),
            NumericCoerceTarget::Currency => Variant::from_currency_scaled_i64(raw as i64),
            NumericCoerceTarget::Boolean => Variant::from_bool(raw != 0),
            NumericCoerceTarget::Date => Variant::from_date_f64(f64::from_bits(raw)),
        }
    }
}

/// The raw bits `step` loads from `value`, a number of the type it names.
pub fn operand(step: RealStep, value: &Variant) -> Result<u64, ArithError> {
    let whole = |value: &Variant| match value.vtype() {
        VarType::Byte => value.as_u8().map(i64::from),
        VarType::Integer => value.as_i16().map(i64::from),
        VarType::Long => value.as_i32().map(i64::from),
        VarType::LongLong => value.as_i64(),
        VarType::Boolean => value.as_bool().map(|b| -i64::from(b)),
        VarType::Empty => Some(0),
        _ => None,
    };
    let raw = match step {
        RealStep::LoadDouble => match value.vtype() {
            VarType::Date => value.as_date_f64(),
            _ => value.as_f64(),
        }
        .map(f64::to_bits),
        RealStep::LoadSingle => value.as_f32().map(|x| x.to_bits().into()),
        RealStep::LoadCurrency => value.as_currency_scaled_i64().map(|x| x as u64),
        _ => whole(value).map(|x| x as u64),
    };
    if let Some(raw) = raw {
        return Ok(raw);
    }
    let to = match step {
        RealStep::LoadDouble => NumericCoerceTarget::Double,
        RealStep::LoadSingle => NumericCoerceTarget::Single,
        RealStep::LoadCurrency => NumericCoerceTarget::Currency,
        _ => NumericCoerceTarget::LongLong,
    };
    let value = crate::arith::coerce_numeric(value, to)?;
    Ok(match to {
        NumericCoerceTarget::Double => value.as_f64().unwrap_or(0.0).to_bits(),
        NumericCoerceTarget::Single => value.as_f32().unwrap_or(0.0).to_bits().into(),
        NumericCoerceTarget::Currency => value.as_currency_scaled_i64().unwrap_or(0) as u64,
        _ => value.as_i64().unwrap_or(0) as u64,
    })
}

/// [`evaluate`] over values, the result as a value. The flag tells an overflow, raised after
/// the result has been stored.
pub fn evaluate_values(
    steps: &[RealStep],
    values: impl IntoIterator<Item = Result<u64, ArithError>>,
    to: NumericCoerceTarget,
    quiet: bool,
) -> Result<(Variant, bool), ArithError> {
    let operands = values.into_iter().collect::<Result<Vec<u64>, _>>()?;
    let stored = evaluate(steps, &operands, to, quiet)?;
    Ok((stored.into_variant(to), stored.overflow))
}

/// The steps that load operands, in the operands' order.
pub fn loads(steps: &[RealStep]) -> impl Iterator<Item = RealStep> + '_ {
    steps.iter().copied().filter(|step| step.is_load())
}

/// One operation on two Doubles, stored in a Double.
#[inline]
pub fn pair(op: RealStep, a: f64, b: f64) -> Result<Stored, ArithError> {
    let result = match op {
        RealStep::Add => add_stored(a, b),
        RealStep::Sub => add_stored(a, -b),
        RealStep::Mul => on_registers(op, a, b).unwrap_or_else(|| mul_stored(a, b)),
        _ if b != 0.0 => on_registers(op, a, b).unwrap_or_else(|| div_stored(a, b)),
        _ if a == 0.0 => return Err(ArithError::overflow()),
        _ => return Err(ArithError::div_by_zero()),
    };
    Ok(Stored {
        raw: result.to_bits(),
        overflow: !result.is_finite(),
    })
}

/// The operation on the processor's 64-bit registers, where it has them.
#[inline]
fn on_registers(op: RealStep, a: f64, b: f64) -> Option<f64> {
    #[cfg(all(target_arch = "x86_64", not(miri)))]
    {
        let steps = [RealStep::LoadDouble, RealStep::LoadDouble, op];
        x87::double(&steps, &[a.to_bits(), b.to_bits()])
    }
    #[cfg(not(all(target_arch = "x86_64", not(miri))))]
    {
        let _ = (op, a, b);
        None
    }
}

fn value(steps: &[RealStep], operands: &[u64]) -> Result<Extended, ArithError> {
    let mut stack = [Extended::ZERO; REAL_DEPTH];
    let mut held = 0;
    let mut operands = operands.iter();
    let (mut zero_divide, mut invalid) = (false, false);
    for &step in steps {
        if step == RealStep::TooComplex {
            return Err(ArithError {
                code: 16,
                message: calcvba_runtime::default_error_message(16).to_string(),
            });
        }
        if step.is_load() {
            let raw = *operands.next().expect("an operand per load");
            stack[held] = match step {
                RealStep::LoadDouble => Extended::from_f64(f64::from_bits(raw)),
                RealStep::LoadSingle => Extended::from_f32(f32::from_bits(raw as u32)),
                RealStep::LoadLong => Extended::from_i64(raw as i64),
                RealStep::LoadLongLong => Extended::from_f64(raw as i64 as f64),
                _ => Extended::from_currency(raw as i64),
            };
            held += 1;
            continue;
        }
        let right = if step.arity() == 2 {
            held -= 1;
            stack[held]
        } else {
            Extended::ZERO
        };
        let left = &mut stack[held - 1];
        *left = match step {
            RealStep::Add => *left + right,
            RealStep::Sub => *left - right,
            RealStep::Mul => *left * right,
            RealStep::Div => {
                if right.is_zero() {
                    if left.is_zero() {
                        invalid = true;
                    } else {
                        zero_divide = true;
                    }
                }
                *left / right
            }
            RealStep::Neg => -*left,
            RealStep::Abs => left.abs(),
            RealStep::Int => left.floor(),
            RealStep::Fix => left.trunc(),
            _ if left.is_zero() || left.is_nan() => *left,
            _ => Extended::from_i64(if left.is_negative() { -1 } else { 1 }),
        };
    }
    if zero_divide {
        Err(ArithError::div_by_zero())
    } else if invalid {
        Err(ArithError::overflow())
    } else {
        Ok(stack[0])
    }
}

fn store(value: Extended, to: NumericCoerceTarget, quiet: bool) -> Result<Stored, ArithError> {
    let whole = |low: i64, high: i64| {
        value
            .to_i64()
            .filter(|n| (low..=high).contains(n))
            .map(|n| n as u64)
    };
    let raw = match to {
        NumericCoerceTarget::Double => {
            let result = value.to_f64();
            return Ok(Stored {
                raw: result.to_bits(),
                overflow: !quiet && !result.is_finite(),
            });
        }
        NumericCoerceTarget::Single => Some(value.to_f32())
            .filter(|x| quiet || x.is_finite())
            .map(|x| u64::from(x.to_bits())),
        NumericCoerceTarget::Date => Some(value.to_f64())
            .filter(|x| quiet || is_date_serial(*x))
            .map(f64::to_bits),
        NumericCoerceTarget::Boolean => {
            (!value.is_nan()).then(|| if value.is_zero() { 0 } else { u64::MAX })
        }
        NumericCoerceTarget::Byte => whole(0, 255),
        NumericCoerceTarget::Integer => whole(i16::MIN.into(), i16::MAX.into()),
        NumericCoerceTarget::Long => whole(i32::MIN.into(), i32::MAX.into()),
        NumericCoerceTarget::LongLong => whole(i64::MIN, i64::MAX),
        NumericCoerceTarget::Currency => value.to_scaled_i64(10_000).map(|n| n as u64),
    };
    let raw = raw.ok_or_else(ArithError::overflow)?;
    Ok(Stored {
        raw,
        overflow: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use NumericCoerceTarget as To;
    use RealStep::*;

    fn run(steps: &[RealStep], operands: &[f64], to: To) -> Result<Stored, i32> {
        let raw: Vec<u64> = operands.iter().map(|x| x.to_bits()).collect();
        evaluate(steps, &raw, to, false).map_err(|e| e.code)
    }

    fn double(steps: &[RealStep], operands: &[f64]) -> f64 {
        f64::from_bits(run(steps, operands, To::Double).expect("a value").raw)
    }

    const PAIR: [RealStep; 3] = [LoadDouble, LoadDouble, Mul];

    #[test]
    fn a_product_keeps_64_bits_until_it_is_stored() {
        // a * b - CDbl(a * b), the bits of Excel's base.mul.
        let a = f64::from_bits(0x3FFD_2231_571A_0B95);
        let b = f64::from_bits(0x3FF9_B05B_FD7C_52AB);
        let stored = double(&PAIR, &[a, b]);
        let rest = double(
            &[LoadDouble, LoadDouble, Mul, LoadDouble, Sub],
            &[a, b, stored],
        );
        assert_eq!(rest.to_bits(), 0x3CA4_4000_0000_0000);
        // 1E300 * 1E300 / 1E300 stays in range.
        let wide = [LoadDouble, LoadDouble, Mul, LoadDouble, Div];
        assert_eq!(double(&wide, &[1e300, 1e300, 1e300]), 1e300);
    }

    #[test]
    fn the_result_is_converted_once() {
        // 0.5 + 2^-60 is 1 as a Long, though 0.5 as a Double.
        let sum = [LoadDouble, LoadDouble, Add];
        let bit = 2f64.powi(-60);
        for (to, want) in [
            (To::Long, 1),
            (To::LongLong, 1),
            (To::Integer, 1),
            (To::Byte, 1),
        ] {
            assert_eq!(
                run(&sum, &[0.5, bit], to).expect("a value").raw,
                want,
                "{to:?}"
            );
        }
        assert_eq!(
            run(&sum, &[0.5, bit], To::Currency).expect("a value").raw,
            5000
        );
        assert_eq!(
            run(&sum, &[1.0, -1.0], To::Boolean).expect("a value").raw,
            0
        );
        assert_eq!(
            run(&sum, &[1.0, bit], To::Boolean).expect("a value").raw,
            u64::MAX
        );
    }

    #[test]
    fn an_infinity_in_a_variable_passes_minus_abs_int_and_fix() {
        for step in [Neg, Abs, Int, Fix] {
            for x in [f64::INFINITY, f64::NEG_INFINITY, f64::NAN] {
                let stored = run(&[LoadDouble, step], &[x], To::Double).expect("a value");
                assert!(!stored.overflow, "{step:?} of {x}");
                assert_eq!(f64::from_bits(stored.raw).is_nan(), x.is_nan());
            }
        }
        // A finite value past the range still overflows.
        let steps = [LoadDouble, LoadDouble, Mul, Abs];
        assert!(run(&steps, &[1e300, -1e300], To::Double).unwrap().overflow);
    }

    #[test]
    fn eight_values_can_wait() {
        let mut steps = vec![LoadDouble; 8];
        steps.push(Neg);
        steps.extend([Add; 7]);
        assert_eq!(double(&steps, &[1.0; 8]), 6.0);
    }

    #[test]
    fn errors_are_raised_at_the_end() {
        assert_eq!(
            run(&[LoadDouble, LoadDouble, Div], &[1.0, 0.0], To::Double),
            Err(11)
        );
        assert_eq!(
            run(&[LoadDouble, LoadDouble, Div], &[0.0, 0.0], To::Double),
            Err(6)
        );
        // 1 / (1 / 0) is 0, and still a division by zero.
        let twice = [LoadDouble, LoadDouble, LoadDouble, Div, Div];
        assert_eq!(run(&twice, &[1.0, 1.0, 0.0], To::Double), Err(11));
        let over = run(&PAIR, &[1e300, 1e300], To::Double).expect("stored");
        assert_eq!(
            (f64::from_bits(over.raw), over.overflow),
            (f64::INFINITY, true)
        );
        assert_eq!(run(&PAIR, &[1e300, 1e300], To::Single), Err(6));
        assert_eq!(run(&PAIR, &[1e300, 1e300], To::Long), Err(6));
        let raw = [1e300f64.to_bits(), 1e300f64.to_bits()];
        let quiet = evaluate(&PAIR, &raw, To::Double, true).expect("no error");
        assert_eq!(
            (f64::from_bits(quiet.raw), quiet.overflow),
            (f64::INFINITY, false)
        );
    }

    #[test]
    fn operands_of_every_type() {
        let raw = [(-3i64) as u64, 1.5f32.to_bits().into(), 25_000, 7];
        let steps = [
            LoadLong,
            LoadSingle,
            Mul,
            LoadCurrency,
            Add,
            LoadLongLong,
            Sub,
            Neg,
            Abs,
        ];
        let sum = evaluate(&steps, &raw, To::Double, false).expect("a value");
        assert_eq!(f64::from_bits(sum.raw), 9.0);
        for (step, want) in [(Int, -2.0), (Fix, -1.0), (Sgn, -1.0), (Neg, 1.5)] {
            assert_eq!(double(&[LoadDouble, step], &[-1.5]), want, "{step:?}");
        }
    }
}
