//! Admission facts for descriptor-planned native members.
use super::*;

pub const MAX_NATIVE_PARAMETERS: usize = 32;

/// A dispinterface has only the seven IDispatch entries. Its typed table index
/// is a compiler metadata index, never an invented native vtable slot.
pub fn is_dispatch(member: &TypeLibMemberMetadata) -> bool {
    member.source_typekind == Some(SourceTypeKind::Dispatch)
        && !member.is_dual
        && member.vtable_slot.is_none()
        && member.vtable_slot_bound == Some(7)
}

pub fn table_slot(
    member: &TypeLibMemberMetadata,
    interface: &[TypeLibMemberMetadata],
) -> Option<usize> {
    if is_dispatch(member) {
        interface
            .iter()
            .position(|candidate| candidate == member)
            .filter(|i| *i < 4096)
    } else {
        member
            .vtable_slot
            .zip(member.vtable_slot_bound)
            .filter(|(slot, bound)| slot < bound)
            .map(|(slot, _)| usize::from(slot))
    }
}

pub fn carrier(ty: P) -> Option<T> {
    Some(match ty {
        P::Long | P::ByRefLong => T::Long,
        P::Double | P::ByRefDouble => T::Double,
        P::Boolean | P::ByRefBoolean => T::Boolean,
        P::String | P::ByRefString => T::String,
        P::Variant | P::ByRefVariant => T::Variant,
        P::Object | P::ByRefObject => T::HostObject,
        _ => return None,
    })
}
fn wire_supported(ty: P, wire: &W, result: bool) -> bool {
    match wire {
        W::Automation(w) => *w == ty && carrier(ty).is_some(),
        W::InterfacePointer { .. } => ty == P::Object,
        W::SafeArray {
            element_vt,
            record_info: None,
        } => {
            ty == P::Variant
                && calcvba_runtime::safe_array::SafeArray::supports_intrinsic_element_vartype(
                    *element_vt,
                )
        }
        W::SafeArrayVariant => ty == P::Variant,
        W::ByRefSafeArray {
            element_vt,
            record_info: None,
        } => {
            !result
                && ty == P::Variant
                && calcvba_runtime::safe_array::SafeArray::supports_intrinsic_element_vartype(
                    *element_vt,
                )
        }
        W::ByRefSafeArrayVariant => !result && ty == P::Variant,
        _ => false,
    }
}
pub fn validate(member: &TypeLibMemberMetadata) -> bool {
    let count = member.parameter_types.len();
    member.callconv_is_stdcall
        && member.interface_iid.is_some_and(|iid| !iid.is_null())
        && (is_dispatch(member)
            || (member.is_dual
                && member.source_typekind == Some(SourceTypeKind::Interface)
                && member
                    .vtable_slot
                    .zip(member.vtable_slot_bound)
                    .is_some_and(|(slot, bound)| slot >= 7 && slot < bound && bound <= 4096)))
        && count <= MAX_NATIVE_PARAMETERS
        && member.parameter_wire_types.len() == count
        && member.parameter_optional.len() == count
        && member.parameter_optional_defaults.len() == count
        && member
            .parameter_types
            .iter()
            .zip(&member.parameter_wire_types)
            .enumerate()
            .all(|(i, (&ty, wire))| {
                wire_supported(ty, wire, false)
                    && (member.parameter_optional_defaults[i] != D::Lcid || ty == P::Long)
            })
        && match (member.return_type, &member.return_wire_type) {
            (None, None) => true,
            (Some(ty), Some(wire)) => !ty.is_by_ref() && wire_supported(ty, wire, true),
            _ => false,
        }
}
pub fn visible_indices(member: &TypeLibMemberMetadata) -> Vec<usize> {
    (0..member.parameter_types.len())
        .filter(|&i| member.parameter_optional_defaults.get(i) != Some(&D::Lcid))
        .collect()
}
pub fn is_by_ref(member: &TypeLibMemberMetadata, native_index: usize) -> bool {
    member.parameter_types[native_index].is_by_ref()
        || matches!(
            member.parameter_wire_types[native_index],
            W::ByRefSafeArray { .. } | W::ByRefSafeArrayVariant
        )
}
pub fn default_value(
    member: &TypeLibMemberMetadata,
    native_index: usize,
) -> Option<calcvba_runtime::Variant> {
    Some(
        match member.parameter_optional_defaults.get(native_index)? {
            D::HasDefault(value) => value.to_variant(),
            D::OptionalVariant => calcvba_runtime::Variant::from_error_code(0x8002_0004u32 as i32),
            D::Lcid => calcvba_runtime::Variant::from_i32(0),
            _ => return None,
        },
    )
}
/// Native parameters may include many omitted trailing optionals. The supplied
/// source arguments retain the ordinary typed entry bound; native defaults do not
/// inflate the procedure frame or introduce a Variant execution frame.
pub fn visible_signature(member: &TypeLibMemberMetadata, supplied: usize) -> Option<(Vec<T>, T)> {
    if !validate(member) || supplied > calcvba_host_api::MAX_TYPED_ARGS {
        return None;
    }
    let indices = visible_indices(member);
    if supplied > indices.len()
        || indices[supplied..]
            .iter()
            .any(|&i| default_value(member, i).is_none())
    {
        return None;
    }
    let parameters = indices[..supplied]
        .iter()
        .map(|&i| carrier(member.parameter_types[i]))
        .collect::<Option<Vec<_>>>()?;
    let result = member.return_type.map(carrier).unwrap_or(Some(T::Void))?;
    Some((parameters, result))
}

/// Carrier for service-backed early calls (`HostObjectServices::invoke_early`),
/// which pass Variant arguments and can handle any Automation scalar type.
pub fn service_carrier(ty: P) -> Option<T> {
    carrier(ty).or(match ty {
        P::Byte
        | P::ByRefByte
        | P::Integer
        | P::ByRefInteger
        | P::LongLong
        | P::ByRefLongLong
        | P::LongPtr
        | P::ByRefLongPtr
        | P::Single
        | P::ByRefSingle
        | P::Currency
        | P::ByRefCurrency
        | P::Date
        | P::ByRefDate
        | P::Decimal
        | P::ByRefDecimal => Some(T::Variant),
        _ => None,
    })
}

fn service_wire_supported(ty: P, wire: &W, result: bool) -> bool {
    match wire {
        W::Automation(w) => *w == ty && service_carrier(ty).is_some(),
        _ => wire_supported(ty, wire, result),
    }
}

pub fn service_validate(member: &TypeLibMemberMetadata) -> bool {
    let count = member.parameter_types.len();
    member.callconv_is_stdcall
        && member.interface_iid.is_some_and(|iid| !iid.is_null())
        && (is_dispatch(member)
            || (member.is_dual
                && member.source_typekind == Some(SourceTypeKind::Interface)
                && member
                    .vtable_slot
                    .zip(member.vtable_slot_bound)
                    .is_some_and(|(slot, bound)| slot >= 7 && slot < bound && bound <= 4096)))
        && count <= MAX_NATIVE_PARAMETERS
        && member.parameter_wire_types.len() == count
        && member.parameter_optional.len() == count
        && member.parameter_optional_defaults.len() == count
        && member
            .parameter_types
            .iter()
            .zip(&member.parameter_wire_types)
            .enumerate()
            .all(|(i, (&ty, wire))| {
                service_wire_supported(ty, wire, false)
                    && (member.parameter_optional_defaults[i] != D::Lcid || ty == P::Long)
            })
        && match (member.return_type, &member.return_wire_type) {
            (None, None) => true,
            (Some(ty), Some(wire)) => !ty.is_by_ref() && service_wire_supported(ty, wire, true),
            _ => false,
        }
}

fn is_put(member: &TypeLibMemberMetadata) -> bool {
    matches!(
        member.invoke_kind,
        crate::TypeLibMemberInvokeKind::PropertyPut
            | crate::TypeLibMemberInvokeKind::PropertyPutRef
    )
}

/// Map each supplied argument position of a service-backed early call to its
/// declared index in `member.parameter_types`. For `PropertyPut`/`PropertyPutRef`,
/// the last supplied argument binds to the trailing value parameter (`RHS`), and
/// omitted index parameters before it must be optional or carry defaults.
pub fn service_param_indices(
    member: &TypeLibMemberMetadata,
    supplied: usize,
    has_named: bool,
) -> Option<Vec<usize>> {
    if !service_validate(member) || supplied > MAX_NATIVE_PARAMETERS {
        return None;
    }
    let indices = visible_indices(member);
    if supplied > indices.len() {
        return None;
    }
    if is_put(member) && !indices.is_empty() {
        if supplied == 0 {
            return None;
        }
        let index_count = supplied - 1;
        let rhs_slot = indices.len() - 1;
        if !has_named
            && indices[index_count..rhs_slot]
                .iter()
                .any(|&i| !member.parameter_optional[i] && default_value(member, i).is_none())
        {
            return None;
        }
        let mut mapped = Vec::with_capacity(supplied);
        mapped.extend_from_slice(&indices[..index_count]);
        mapped.push(indices[rhs_slot]);
        return Some(mapped);
    }
    if !has_named
        && indices[supplied..]
            .iter()
            .any(|&i| !member.parameter_optional[i] && default_value(member, i).is_none())
    {
        return None;
    }
    Some(indices[..supplied].to_vec())
}

/// Which declared parameter each argument of a service-backed early call fills.
pub struct ServiceParameters<'m> {
    member: &'m TypeLibMemberMetadata,
    visible: Vec<usize>,
    placed: Option<Vec<usize>>,
}
impl<'m> ServiceParameters<'m> {
    pub fn new(member: &'m TypeLibMemberMetadata, supplied: usize, has_named: bool) -> Self {
        // An argument fills the parameter at its own position, but the value of a property Let or
        // Set fills the last one. This runs at every call.
        let (visible, placed) = match supplied {
            0 => (Vec::new(), None),
            _ if is_put(member) => (
                visible_indices(member),
                service_param_indices(member, supplied, has_named),
            ),
            _ => (visible_indices(member), None),
        };
        Self {
            member,
            visible,
            placed,
        }
    }
    /// The index in `parameter_types` of the parameter that argument `argument` fills.
    pub fn index(&self, argument: usize, name: Option<&str>) -> Option<usize> {
        if let Some(name) = name {
            return self.visible.iter().copied().find(|&index| {
                self.member
                    .parameter_names
                    .get(index)
                    .is_some_and(|parameter| parameter.eq_ignore_ascii_case(name))
            });
        }
        let placed = self.placed.as_ref().and_then(|placed| placed.get(argument));
        placed.or_else(|| self.visible.get(argument)).copied()
    }
    pub fn is_by_ref(&self, index: Option<usize>) -> bool {
        index.is_some_and(|index| is_by_ref(self.member, index))
    }
    /// What the object receives for an argument the call leaves out.
    pub fn omitted(&self, index: Option<usize>) -> calcvba_runtime::Variant {
        index
            .and_then(|index| default_value(self.member, index))
            .unwrap_or_else(|| calcvba_runtime::Variant::from_error_code(0x8002_0004u32 as i32))
    }
    /// The declared carrier of a value argument, when it is not Variant.
    pub fn carrier(&self, index: Option<usize>) -> Option<T> {
        carrier(self.member.parameter_types[index?]).filter(|&carrier| carrier != T::Variant)
    }
}

/// Signature admission for service-backed early calls up to `MAX_NATIVE_PARAMETERS`.
pub fn service_signature(member: &TypeLibMemberMetadata, supplied: usize) -> Option<(Vec<T>, T)> {
    service_signature_args(member, supplied, false)
}

/// Signature admission for service-backed early calls, optionally with named arguments
/// whose required-parameter completeness was already checked by the binder.
pub fn service_signature_args(
    member: &TypeLibMemberMetadata,
    supplied: usize,
    has_named: bool,
) -> Option<(Vec<T>, T)> {
    let mapped = service_param_indices(member, supplied, has_named)?;
    let parameters = mapped
        .iter()
        .map(|&i| service_carrier(member.parameter_types[i]))
        .collect::<Option<Vec<_>>>()?;
    let result = member
        .return_type
        .map(service_carrier)
        .unwrap_or(Some(T::Void))?;
    Some((parameters, result))
}
