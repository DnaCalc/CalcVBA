//! Currency arithmetic and conversions.
//!
//! A Currency is a 64-bit whole number of ten-thousandths. Sums need an overflow test only. The
//! product of two is a number of hundred-millionths, which is rounded back, halves to the even
//! neighbour. Where that product needs more than 64 bits, the helper multiplies with 128.

use super::*;
use calcvba_eval::typed::CURRENCY_SCALE;
use ir::condcodes::{FloatCC, IntCC};

const SCALE: i64 = CURRENCY_SCALE as i64;
/// Up to here a Double holds every whole number.
pub(crate) const EXACT: f64 = (1u64 << 53) as f64;

/// `value / 10,000` to the nearest whole number, halves to the even one.
fn unscaled(builder: &mut FunctionBuilder<'_>, value: Value) -> Value {
    let quotient = builder.ins().sdiv_imm(value, SCALE);
    let back = builder.ins().imul_imm(quotient, SCALE);
    let rest = builder.ins().isub(value, back);
    // Twice the rest, and one more beside an odd quotient, which a half moves away from.
    let size = builder.ins().iabs(rest);
    let twice = builder.ins().ishl_imm(size, 1);
    let odd = builder.ins().band_imm(quotient, 1);
    let weight = builder.ins().iadd(twice, odd);
    let moves = builder
        .ins()
        .icmp_imm(IntCC::SignedGreaterThan, weight, SCALE);
    let sign = builder.ins().sshr_imm(value, 63);
    let away = builder.ins().bor_imm(sign, 1);
    let moved = builder.ins().iadd(quotient, away);
    builder.ins().select(moves, moved, quotient)
}

/// A scaled Currency as a Double, and whether that is exact.
pub(crate) fn scaled_as_double(builder: &mut FunctionBuilder<'_>, value: Value) -> [Value; 2] {
    let value = builder.ins().fcvt_from_sint(types::F64, value);
    let size = builder.ins().fabs(value);
    let most = builder.ins().f64const(EXACT);
    let exact = builder.ins().fcmp(FloatCC::LessThan, size, most);
    [value, exact]
}

impl LowerFunc<'_> {
    /// `+`, `-` or `*` of two scaled Currencies. `general` calls the helper that stores the
    /// result in the slot of `dst`.
    pub(crate) fn emit_currency<M: Module>(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut M,
        dst: CalcPlace,
        op: ArithOp,
        (lhs, rhs): (Value, Value),
        general: impl FnOnce(&mut FunctionBuilder<'_>, &mut M) -> Result<(), JitError>,
    ) -> Result<(), JitError> {
        if self.inline.is_none() || self.is_reference(dst) {
            return general(builder, module);
        }
        let (value, overflow) = match op {
            ArithOp::Add => builder.ins().sadd_overflow(lhs, rhs),
            ArithOp::Sub => builder.ins().ssub_overflow(lhs, rhs),
            _ => {
                let (product, overflow) = builder.ins().smul_overflow(lhs, rhs);
                let value = unscaled(builder, product);
                let fits = builder.ins().icmp_imm(IntCC::Equal, overflow, 0);
                let lane = Lane::Currency;
                return self.emit_checked_or(builder, module, dst, lane, value, fits, general);
            }
        };
        self.fault_if(builder, overflow, InlineFault::Overflow);
        self.store_scalar(builder, module, dst, Lane::Currency, value)?;
        Ok(())
    }

    /// Whether an operand is a Currency variable, or a temporary that holds nothing else.
    fn is_currency(&self, operand: &CalcOperand) -> Result<bool, JitError> {
        let CalcOperand::Use(place) = operand else {
            return Ok(false);
        };
        let holds = !matches!(place, CalcPlace::Temp(_)) || self.in_register(*place);
        Ok(holds && self.place_lane(*place)? == Some(Lane::Currency))
    }

    /// The conversion of a Currency to a Double, Integer or Long. False for other operands.
    pub(crate) fn emit_from_currency<M: Module>(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut M,
        dst: CalcPlace,
        lane: Lane,
        src: &CalcOperand,
        general: impl FnOnce(&mut FunctionBuilder<'_>, &mut M) -> Result<(), JitError>,
    ) -> Result<bool, JitError> {
        if self.inline.is_none()
            || self.is_reference(dst)
            || self.place_lane(dst)? != Some(lane)
            || !self.is_currency(src)?
        {
            return Ok(false);
        }
        let value = self.lower_operand_currency_i64(builder, module, src)?;
        let (value, holds) = if lane == Lane::Double {
            let [value, exact] = scaled_as_double(builder, value);
            let scale = builder.ins().f64const(SCALE as f64);
            (builder.ins().fdiv(value, scale), exact)
        } else {
            let whole = unscaled(builder, value);
            let short = builder.ins().ireduce(types::I32, whole);
            let kept = if lane == Lane::Integer {
                let low = builder.ins().ireduce(types::I16, whole);
                builder.ins().sextend(types::I64, low)
            } else {
                builder.ins().sextend(types::I64, short)
            };
            (short, builder.ins().icmp(IntCC::Equal, kept, whole))
        };
        self.emit_checked_or(builder, module, dst, lane, value, holds, general)?;
        Ok(true)
    }
}
