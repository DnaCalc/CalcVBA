//! Shared lowering of library arguments. Storage and helper placement are
//! provided by the frame backend or the native-cell backend.
use super::*;

pub(crate) enum Argument<'a> {
    Value(&'a CalcOperand),
    Place(CalcPlace),
}

pub(crate) fn arguments(args: &[CalcArg]) -> impl Iterator<Item = Argument<'_>> {
    args.iter().map(|argument| match argument {
        CalcArg::ByVal(value) => Argument::Value(value),
        CalcArg::ByRef(place) => Argument::Place(*place),
        // Library optionals use Empty, matching the existing JIT library ABI.
        CalcArg::Omitted => Argument::Value(&CalcOperand::Const(CalcConst::Empty)),
    })
}
