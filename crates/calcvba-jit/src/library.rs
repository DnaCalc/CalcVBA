//! Shared lowering of library arguments. Storage and helper placement are
//! provided by the frame backend or the native-cell backend.
use super::*;

pub(crate) fn lower_arguments<T>(
    builder: &mut FunctionBuilder<'_>,
    args: &[CalcArg],
    mut operand: impl FnMut(&mut FunctionBuilder<'_>, &CalcOperand) -> Result<T, JitError>,
) -> Result<Vec<T>, JitError> {
    args.iter()
        .map(|argument| match argument {
            CalcArg::ByVal(value) => operand(builder, value),
            CalcArg::ByRef(place) => operand(builder, &CalcOperand::Use(*place)),
            // Library optionals use Empty, matching the existing JIT library ABI.
            CalcArg::Omitted => operand(builder, &CalcOperand::Const(CalcConst::Empty)),
        })
        .collect()
}
