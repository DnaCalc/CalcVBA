use crate::{Fault, coerce_declared_value, hidden_me_receiver_param_count};
use calcvba_bundle::ProcedureKind;
use calcvba_eval::arith::{self, ArithError};
use calcvba_ir::{CalcFunc, CalcLocal, CalcTy};
use calcvba_runtime::{VarType, Variant};

/// Bind late-bound actuals by name or position while preserving the engine's argument modes.
/// Empty slots become omitted arguments at the engine's call boundary. `omitted` tells an
/// actual that the call itself left empty: a required Variant parameter then receives Missing.
/// Excel's error numbers for a wrong count (16.0.20625, dc-jp0gj): 450 for more arguments than
/// parameters ([`crate::indexes_result`] is the exception), and 449 for a required parameter
/// without its argument, which a COM server answers with 450 (`com_class`: the engine's own
/// implementation of one).
/// The value of a Property Let or Set comes last in the call and goes to the last parameter, also
/// where the call leaves out optional parameters before it.
pub fn order_project_arguments<'a, A>(
    callee: &CalcFunc,
    com_class: bool,
    actuals: impl IntoIterator<Item = (A, Option<&'a str>)>,
    omitted: impl Fn(&A) -> bool,
) -> Result<Vec<Option<A>>, Fault> {
    let mut ordered = Vec::new();
    let mut next_positional = 0;
    let mut actuals = actuals.into_iter().collect::<Vec<_>>();
    let value = matches!(
        callee.kind,
        ProcedureKind::PropertyLet | ProcedureKind::PropertySet
    )
    .then(|| actuals.pop_if(|(_, name)| name.is_none()))
    .flatten()
    .map(|(value, _)| value);
    for (arg, name) in actuals {
        let index = match name {
            Some(name) => callee
                .locals
                .iter()
                .take(callee.param_count)
                .skip(hidden_me_receiver_param_count(callee))
                .position(|param| param.name.eq_ignore_ascii_case(name))
                .ok_or_else(|| Fault::standard(448))?,
            None => {
                while ordered.get(next_positional).is_some_and(Option::is_some) {
                    next_positional += 1;
                }
                next_positional
            }
        };
        if ordered.len() <= index {
            ordered.resize_with(index + 1, || None);
        }
        if ordered[index].is_some() {
            return Err(Fault::standard(448));
        }
        ordered[index] = Some(arg);
    }
    let parameters = &callee.locals[hidden_me_receiver_param_count(callee)..callee.param_count];
    if let Some(value) = value {
        ordered.resize_with(
            ordered.len().max(parameters.len().saturating_sub(1)),
            || None,
        );
        ordered.push(Some(value));
    }
    let info = |local: &CalcLocal| {
        local
            .param
            .as_ref()
            .map_or((false, false), |param| (param.optional, param.variadic))
    };
    if ordered.len() > parameters.len() && !parameters.iter().any(|local| info(local).1) {
        return Err(Fault::standard(450));
    }
    for (index, parameter) in parameters.iter().enumerate() {
        let (optional, variadic) = info(parameter);
        let given = ordered
            .get(index)
            .and_then(Option::as_ref)
            .is_some_and(|arg| !omitted(arg) || parameter.ty == CalcTy::Variant);
        if !given && !optional && !variadic {
            return Err(Fault::standard(if com_class { 450 } else { 449 }));
        }
    }
    Ok(ordered)
}

/// A late-bound call hands a variable, an element or a field over as its own storage, so one
/// whose declared type is not the ByRef parameter's is error 13 (Excel 16.0.20625, dc-titv0:
/// every pair of number types, Date, Boolean, String, object and Variant, by position, by name
/// and through `CallByName`). A Variant parameter takes them all, and one object type goes for
/// another. Fixed-length strings, arrays and records are not measured and pass. An early-bound
/// call with such a variable does not compile.
pub fn require_byref_type(formal: &CalcLocal, declared: &CalcTy) -> Result<(), ArithError> {
    let measured = |ty: &CalcTy| {
        crate::declared_numeric_target(ty).is_some()
            || matches!(ty, CalcTy::Str | CalcTy::Object(_) | CalcTy::Variant)
    };
    let same = match (&formal.ty, declared) {
        (CalcTy::Variant, _) | (CalcTy::Object(_), CalcTy::Object(_)) => true,
        (formal, declared) => formal == declared,
    };
    let by_ref = formal.param.as_ref().is_some_and(|param| param.by_ref);
    if by_ref && !same && measured(&formal.ty) && measured(declared) {
        return Err(ArithError::type_mismatch());
    }
    Ok(())
}

/// Initialize a private argument cell for a ByVal formal or a ByRef expression.
pub fn coerce_project_argument(value: &Variant, formal: &CalcLocal) -> Result<Variant, ArithError> {
    validate_project_argument(value, formal)?;
    coerce_declared_value(value, &formal.ty)
}

/// A Null supplied to a late-bound ByVal scalar parameter raises type mismatch.
pub fn validate_project_argument(value: &Variant, formal: &CalcLocal) -> Result<(), ArithError> {
    if value.vtype() == VarType::Null
        && formal
            .param
            .as_ref()
            .is_some_and(|p| !p.by_ref && !p.variadic)
        && (crate::declared_numeric_target(&formal.ty).is_some()
            || matches!(formal.ty, CalcTy::Str | CalcTy::FixedStr(_)))
    {
        return Err(ArithError::type_mismatch());
    }
    if formal.param.as_ref().is_some_and(|p| !p.variadic) {
        require_object(value, &formal.ty)?;
    }
    Ok(())
}

/// A parameter declared as an object takes an object or `Nothing` (424 otherwise). An omitted
/// argument is not a value.
pub fn require_object(value: &Variant, declared: &CalcTy) -> Result<(), ArithError> {
    let missing =
        value.vtype() == VarType::Error && value.as_error_code() == Some(0x8002_0004_u32 as i32);
    if matches!(declared, CalcTy::Object(_))
        && value.vtype() != VarType::Object
        && value.byref_target().is_none()
        && !missing
    {
        return Err(ArithError {
            code: 424,
            message: crate::default_error_message(424),
        });
    }
    Ok(())
}

/// A slot already carrying a reference is forwarded through its existing engine alias.
/// For a typed slot, build a `VT_BYREF` view of its payload for a Variant formal.
///
/// # Safety
/// The caller must keep the cell's storage live and stable with its declared type
/// for the entire use of the returned reference.
pub unsafe fn byref_variant_payload(
    formal: &CalcTy,
    declared: &CalcTy,
    cell: &mut Variant,
) -> Option<Variant> {
    if *formal != CalcTy::Variant
        || !declared.is_byref_variant_reference()
        || cell.byref_target().is_some()
    {
        return None;
    }
    let vt = cell.core().raw_vt();
    // SAFETY: the caller preserves the typed cell's payload for the reference lifetime.
    Some(unsafe { Variant::by_ref(vt, Variant::payload_ptr(cell)) })
}

/// Prepare a ParamArray write before touching either the actual slot or the pack.
/// The pack sees a variable-length String even when the actual has a fixed width.
pub fn param_array_write_values(
    value: &Variant,
    actual_ty: &CalcTy,
) -> Result<(Variant, Variant), ArithError> {
    if let CalcTy::FixedStr(_) = actual_ty {
        let element = arith::coerce_string(value)?;
        let actual = coerce_declared_value(&element, actual_ty)?;
        return Ok((actual, element));
    }
    let actual = coerce_declared_value(value, actual_ty)?;
    Ok((actual.clone(), actual))
}

/// Every element that aliases the actual must observe the same write.
pub fn write_param_array_aliases<A: PartialEq>(
    array: &mut Variant,
    aliases: &[Option<A>],
    target: A,
    element: &Variant,
) -> Result<(), Fault> {
    for (index, alias) in aliases.iter().enumerate() {
        if alias.as_ref() == Some(&target) {
            array
                .set_safearray_element(index, element)
                .map_err(|message| Fault::new(13, message))?;
        }
    }
    Ok(())
}
