//! Logical VBA frame costs shared by VM3 and JIT. The JIT also checks native stack headroom.
use calcvba_bundle::ArrayElementType;
use calcvba_ir::{ArrayShape, CalcConst, CalcFunc, CalcInst, CalcOperand, CalcPlace, CalcTy};

// Excel 16.0.20625 x64 was measured with one Sub invoking the recursive procedure.
// Normalize a plain Sub activation to one unit and use the measured depth ratios
// to estimate the other costs. These are relative costs, independent of how each
// backend represents a frame. The samples are in the engine's stack_depth_parity test.
const SUB_COST: u64 = 1 << 20;
const RECURSION_BUDGET: u64 = 2557 * SUB_COST;
pub const STACK_BUDGET: u64 = RECURSION_BUDGET + SUB_COST;
/// How many `GoSub`s of one procedure wait for their `Return` before error 28: far more than
/// VBA's 1 MB stack can hold, whose own limit is not measured.
pub const GOSUB_LIMIT: usize = 1 << 20;
const FUNCTION_COST: u64 = RECURSION_BUDGET / 2555;
// ww32 measured 1918 with 64 Doubles. wh1 saw 1919 for 16 through
// 256 Doubles. Keep the ww32 calibration independent of the bounds.
const FIXED_ARRAY_COST: u64 = RECURSION_BUDGET / 1918 - FUNCTION_COST;
const OWNING_LOCAL_COST: u64 = (RECURSION_BUDGET / 959 - FUNCTION_COST) / 4;

pub fn frame_cost(func: &CalcFunc) -> u64 {
    let mut cost = if func.return_local.is_some() {
        FUNCTION_COST
    } else {
        SUB_COST
    };
    let mut has_fixed_array = false;
    for (index, local) in func.locals.iter().enumerate().skip(func.param_count) {
        if func.return_local.is_some_and(|id| id.0 == index) {
            continue;
        }
        match &local.ty {
            CalcTy::Variant | CalcTy::Str => cost += OWNING_LOCAL_COST,
            CalcTy::Array(element, ArrayShape::Fixed { rank: 1 })
                if **element == CalcTy::Double =>
            {
                cost += FIXED_ARRAY_COST;
            }
            CalcTy::Array(_, ArrayShape::Fixed { .. }) => has_fixed_array = true,
            _ => {}
        }
    }
    if has_fixed_array {
        let bytes = func
            .blocks
            .iter()
            .flat_map(|block| &block.instrs)
            .filter_map(fixed_numeric_array_bytes)
            .fold(0, u64::saturating_add);
        cost = cost.saturating_add(bytes.saturating_mul(FIXED_ARRAY_COST) / 512);
    }
    cost
}

fn fixed_numeric_array_bytes(instruction: &CalcInst) -> Option<u64> {
    let CalcInst::ArrayRedim {
        dst: CalcPlace::Local(_),
        fixed: true,
        lower_bounds,
        upper_bounds,
        element,
        ..
    } = instruction
    else {
        return None;
    };
    let width: u64 = match element {
        // The local already carries the fixed one-dimensional Double cost.
        ArrayElementType::Double if lower_bounds.len() == 1 => return None,
        ArrayElementType::Byte => 1,
        ArrayElementType::Integer | ArrayElementType::Boolean => 2,
        ArrayElementType::Long | ArrayElementType::Single => 4,
        ArrayElementType::LongLong
        | ArrayElementType::Double
        | ArrayElementType::Currency
        | ArrayElementType::Date => 8,
        _ => return None,
    };
    lower_bounds
        .iter()
        .zip(upper_bounds)
        .try_fold(width, |bytes, (lower, upper)| {
            let count = u64::try_from(bound(upper)? - bound(lower)? + 1).ok()?;
            Some(bytes.saturating_mul(count))
        })
}

fn bound(value: &CalcOperand) -> Option<i64> {
    match value {
        CalcOperand::Const(CalcConst::I32(n)) => Some(i64::from(*n)),
        CalcOperand::Const(CalcConst::I16(n)) => Some(i64::from(*n)),
        _ => None,
    }
}
