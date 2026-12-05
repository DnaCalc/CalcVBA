//! Argument shaping shared by early-bound Automation calls on Windows and Linux.

use crate::call::{ComArg as Arg, ComFault as Fault};
use crate::typelib::{
    OptionalParamDefault, TypeLibMemberInvokeKind, TypeLibMemberMetadata, TypeLibParamType,
    TypeLibWireType,
};
use calcvba_runtime::{VarType, Variant};

pub(crate) const LOCALE_USER_DEFAULT: u32 = 0x0400;
pub(crate) const VT_I2: u16 = 0x0002;
pub(crate) const VT_I4: u16 = 0x0003;
pub(crate) const VT_R4: u16 = 0x0004;
pub(crate) const VT_R8: u16 = 0x0005;
pub(crate) const VT_CY: u16 = 0x0006;
pub(crate) const VT_DATE: u16 = 0x0007;
pub(crate) const VT_BSTR: u16 = 0x0008;
pub(crate) const VT_DISPATCH: u16 = 0x0009;
pub(crate) const VT_BOOL: u16 = 0x000B;
pub(crate) const VT_VARIANT: u16 = 0x000C;
pub(crate) const VT_DECIMAL: u16 = 0x000E;
pub(crate) const VT_UI1: u16 = 0x0011;
pub(crate) const VT_I8: u16 = 0x0014;
pub(crate) const VT_RECORD: u16 = 0x0024;
pub(crate) const VT_ARRAY: u16 = 0x2000;
pub(crate) const DISP_E_PARAMNOTFOUND: i32 = 0x8002_0004u32 as i32;

/// VBA's argument coercion of a value to a parameter's `VARTYPE` (scalar and String types), with
/// its errors (13 Type mismatch, 6 Overflow, 94 Invalid use of Null). The language layer supplies
/// it, so this module keeps no conversion rules of its own.
pub type Coerce<'a> = &'a dyn Fn(&Variant, u16) -> Result<Variant, Fault>;

/// The optional rule of each `FUNCDESC` parameter, `None` for metadata without the rules.
pub(crate) fn rules(
    member: &TypeLibMemberMetadata,
) -> impl Iterator<Item = Option<&OptionalParamDefault>> {
    let complete = member.parameter_optional_defaults.len() == member.parameter_types.len();
    (0..member.parameter_types.len()).map(move |i| {
        complete
            .then(|| member.parameter_optional_defaults.get(i))
            .flatten()
    })
}

/// The arguments by `FUNCDESC` parameter (the hidden `[lcid]` gets none), then any ParamArray
/// extras. Named arguments go to the parameter of that name, as VBA's compiler places them.
pub(crate) fn arrange<'a>(
    member: &TypeLibMemberMetadata,
    args: &[Arg<'a>],
) -> Result<Vec<Option<Arg<'a>>>, Fault> {
    let visible: Vec<usize> = rules(member)
        .enumerate()
        .filter(|(_, rule)| !matches!(rule, Some(OptionalParamDefault::Lcid)))
        .map(|(i, _)| i)
        .collect();
    let param_array = matches!(
        member.parameter_optional_defaults.last(),
        Some(OptionalParamDefault::ParamArray)
    ) && member.parameter_optional_defaults.len() == member.parameter_types.len();
    let mut arranged: Vec<Option<Arg<'a>>> = vec![None; member.parameter_types.len()];
    let mut extras = Vec::new();
    let mut next = 0;
    // A property assignment's value is the last parameter; the rest are its indexes.
    let put = matches!(
        member.invoke_kind,
        TypeLibMemberInvokeKind::PropertyPut | TypeLibMemberInvokeKind::PropertyPutRef
    );
    let mut visible = visible;
    let args = if put {
        let (Some((value, indexes)), Some(last)) = (args.split_last(), visible.pop()) else {
            return Err(Fault::number(450));
        };
        if value.name.is_some() {
            return Err(Fault::number(448));
        }
        arranged[last] = Some(*value);
        indexes
    } else {
        args
    };
    for arg in args {
        if let Some(name) = arg.name {
            let index = member
                .parameter_names
                .iter()
                .position(|param| param.eq_ignore_ascii_case(name))
                .filter(|index| visible.contains(index))
                .ok_or_else(|| Fault::number(448))?;
            if arranged[index].is_some() {
                return Err(Fault::number(448));
            }
            arranged[index] = Some(Arg { name: None, ..*arg });
            continue;
        }
        match visible.get(next) {
            Some(&index) if !(param_array && index + 1 == member.parameter_types.len()) => {
                arranged[index] = Some(*arg);
                next += 1;
            }
            _ if param_array => extras.push(Some(*arg)),
            // "Wrong number of arguments or invalid property assignment".
            _ => return Err(Fault::number(450)),
        }
    }
    arranged.extend(extras);
    Ok(arranged)
}

/// A parameter's wire shape; metadata without wire shapes has plain Automation types.
pub(crate) fn wire_type(member: &TypeLibMemberMetadata, index: usize) -> TypeLibWireType {
    member
        .parameter_wire_types
        .get(index)
        .cloned()
        .unwrap_or(TypeLibWireType::Automation(member.parameter_types[index]))
}

pub(crate) fn param_vt(ty: TypeLibParamType, wire: &TypeLibWireType) -> (u16, bool) {
    match wire {
        TypeLibWireType::SafeArray { element_vt, .. } => return (VT_ARRAY | element_vt, false),
        TypeLibWireType::SafeArrayVariant => return (VT_ARRAY | VT_VARIANT, false),
        TypeLibWireType::ByRefSafeArray { element_vt, .. } => return (VT_ARRAY | element_vt, true),
        TypeLibWireType::ByRefSafeArrayVariant => return (VT_ARRAY | VT_VARIANT, true),
        TypeLibWireType::ByRefRecord { .. } => return (VT_RECORD, true),
        _ => {}
    }
    use TypeLibParamType as T;
    let long_ptr = if cfg!(target_pointer_width = "64") {
        VT_I8
    } else {
        VT_I4
    };
    match ty {
        T::Variant => (VT_VARIANT, false),
        T::Long => (VT_I4, false),
        T::Integer => (VT_I2, false),
        T::String => (VT_BSTR, false),
        T::Boolean => (VT_BOOL, false),
        T::Double => (VT_R8, false),
        T::Single => (VT_R4, false),
        T::Currency => (VT_CY, false),
        T::Date => (VT_DATE, false),
        T::Decimal => (VT_DECIMAL, false),
        T::Object => (VT_DISPATCH, false),
        T::Byte => (VT_UI1, false),
        T::LongLong => (VT_I8, false),
        T::LongPtr => (long_ptr, false),
        T::Record => (VT_RECORD, false),
        T::ByRefVariant => (VT_VARIANT, true),
        T::ByRefLong => (VT_I4, true),
        T::ByRefInteger => (VT_I2, true),
        T::ByRefString => (VT_BSTR, true),
        T::ByRefDouble => (VT_R8, true),
        T::ByRefSingle => (VT_R4, true),
        T::ByRefCurrency => (VT_CY, true),
        T::ByRefDate => (VT_DATE, true),
        T::ByRefDecimal => (VT_DECIMAL, true),
        T::ByRefObject => (VT_DISPATCH, true),
        T::ByRefByte => (VT_UI1, true),
        T::ByRefBoolean => (VT_BOOL, true),
        T::ByRefLongLong => (VT_I8, true),
        T::ByRefLongPtr => (long_ptr, true),
        T::ByRefRecord => (VT_RECORD, true),
    }
}

/// The raw `vt` of a cell.
pub(crate) fn raw_vt(cell: &Variant) -> u16 {
    cell.raw_vt()
}

/// The cell a temporary of `vt` holds for an argument value (VBA's argument coercion; error 13
/// when it does not convert, 94 for Null to a typed parameter).
pub(crate) fn coerce_argument(
    value: &Variant,
    vt: u16,
    coerce: Coerce<'_>,
) -> Result<Variant, Fault> {
    if vt == VT_VARIANT {
        return Ok(value.clone());
    }
    if vt == VT_RECORD {
        return if value.vtype() == VarType::Record {
            Ok(value.clone())
        } else {
            Err(Fault::number(13))
        };
    }
    if vt & VT_ARRAY != 0 {
        return if value.holds_array() {
            Ok(value.clone())
        } else {
            Err(Fault::number(13))
        };
    }
    if value.vtype() == VarType::Null {
        return Err(Fault::number(94));
    }
    if raw_vt(value) == vt {
        return Ok(value.clone());
    }
    coerce(value, vt)
}

/// The cell an omitted parameter gets: the typelib default, `VT_ERROR` / `DISP_E_PARAMNOTFOUND`
/// for an optional `VARIANT`, an empty ParamArray, the locale for `[lcid]`; VBA error 449 for a
/// required one.
pub(crate) fn omitted_argument(
    rule: Option<&OptionalParamDefault>,
    vt: u16,
    coerce: Coerce<'_>,
) -> Result<Variant, Fault> {
    let value = match rule {
        Some(OptionalParamDefault::HasDefault(default)) => default.to_variant(),
        Some(OptionalParamDefault::OptionalVariant) => Variant::from_scode(DISP_E_PARAMNOTFOUND),
        Some(OptionalParamDefault::ParamArray) => Variant::from_safearray(
            calcvba_runtime::safe_array::SafeArray::from_variants(Vec::new()),
        ),
        Some(OptionalParamDefault::Lcid) => Variant::from_i32(LOCALE_USER_DEFAULT as i32),
        Some(OptionalParamDefault::OptionalNoDefault) if vt == VT_VARIANT => {
            Variant::from_scode(DISP_E_PARAMNOTFOUND)
        }
        Some(OptionalParamDefault::OptionalNoDefault) => Variant::empty(),
        // "Argument not optional".
        Some(OptionalParamDefault::Required) | None => return Err(Fault::number(449)),
    };
    if vt == VT_VARIANT || vt & VT_ARRAY != 0 {
        return Ok(value);
    }
    coerce_argument(&value, vt, coerce)
}

/// Stores what the callee left in a ByRef temporary through the caller's reference, with VBA's
/// assignment coercion (error 13 when it does not convert).
pub(crate) fn write_back(
    reference: &Variant,
    temp: &Variant,
    coerce: Coerce<'_>,
) -> Result<(), Fault> {
    let Some((target, _)) = reference.byref_target() else {
        return Ok(());
    };
    let value = if target == VT_VARIANT || target & VT_ARRAY != 0 || raw_vt(temp) == target {
        temp.clone()
    } else {
        coerce(temp, target)?
    };
    // SAFETY: the reference was built for this call over live storage of its type.
    unsafe { reference.write_through(value) }.map_err(|_| Fault::number(13))
}
