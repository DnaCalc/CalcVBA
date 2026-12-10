//! The native signature both runtime engines use for a synchronous AddressOf call.

use calcvba_ir::{CalcFunc, CalcTy};
use calcvba_runtime::{CallbackSignature, CallbackType};

fn integer_type(ty: &CalcTy) -> Option<CallbackType> {
    Some(match ty {
        CalcTy::Byte => CallbackType::Byte,
        CalcTy::Bool | CalcTy::Integer => CallbackType::Integer,
        CalcTy::Long => CallbackType::Long,
        CalcTy::LongLong => CallbackType::LongLong,
        _ => return None,
    })
}

/// Lower a callback's ByVal integer-based parameters and result to native ABI types.
pub fn signature(func: &CalcFunc) -> Option<CallbackSignature> {
    let arguments = func
        .locals
        .get(..func.param_count)?
        .iter()
        .map(|local| {
            let param = local.param.as_ref()?;
            if param.by_ref || param.variadic {
                return None;
            }
            integer_type(&local.ty)
        })
        .collect::<Option<_>>()?;
    let result = match func.return_local {
        Some(local) => Some(integer_type(&func.locals.get(local.0)?.ty)?),
        None => None,
    };
    Some(CallbackSignature { arguments, result })
}
