//! Single OxIR/native adapter feeding `calcvba_runtime::build_runtime_class_descriptor`.
//!
//! VM3, rt-abi/JIT, and the native AOT template all build their `RuntimeClassDescriptor`s through
//! this module and `calcvba_runtime::build_runtime_class_descriptor`, guaranteeing identical
//! DISPIDs, vtable slots, default interface IIDs, fields, and implemented interfaces across all
//! three executors (dc-yqq0.21).

use calcvba_bundle::{ArrayElementType, NumericCoerceTarget, ProjectMemberKind};
use calcvba_com::{
    TypeLibMemberInvokeKind, TypeLibMemberMetadata, TypeLibParamType, TypeLibWireType,
};
use calcvba_eval::arith;
use calcvba_ir::{CalcProgram, CalcTy, ComInterface, inst::CalcAsNew, program::CalcClassMethod};
use calcvba_runtime::{
    Guid, RuntimeClassActivationSpec, RuntimeClassAsNewFieldSpec, RuntimeClassDescriptor,
    RuntimeClassFieldSpec, RuntimeClassLifecycleDescriptor, RuntimeClassSpec,
    RuntimeDispatchPlanCache, RuntimeEventSpec, RuntimeImplementedInterfaceSpec,
    RuntimeMemberBacking, RuntimeMemberDescriptor, RuntimeMemberInvokeKind, RuntimeMemberSpec,
    RuntimeParamSpec, RuntimeProjectRecordSpec, RuntimeRecordMemberSpec, RuntimeValueType, VarType,
    Variant, default_class_interface_iid, default_error_message, default_record_type_guid,
};

const NATIVE_METADATA_MAGIC: [u8; 4] = *b"CVBD";
const NATIVE_METADATA_VERSION_V1: u32 = 1;
const NATIVE_METADATA_VERSION_V2: u32 = 2;
const NATIVE_METADATA_VERSION_V3_EVENTS: u32 = 3;
const NATIVE_METADATA_VERSION_V4: u32 = 4;
const NATIVE_METADATA_VERSION: u32 = 5;

/// Build a [`calcvba_runtime::VbaRecordLayout`] for `program.record_layouts[id.0]`, stamped with
/// its nominal `(name, Guid)` identity when `program.record_name(id)` is recorded.
pub fn vba_record_layout_for_program_record(
    program: &CalcProgram,
    id: calcvba_ir::RecordLayoutId,
) -> Result<std::sync::Arc<calcvba_runtime::VbaRecordLayout>, String> {
    let fields = program
        .record_layout(id)
        .ok_or_else(|| format!("missing record layout {:?}", id))?;
    let base = calcvba_bundle::vba_record_layout_for_fields(fields)?;
    if let Some(name) = program.record_name(id) {
        let guid = default_record_type_guid(&program.unit_name, name);
        Ok(std::sync::Arc::new(
            (*base).clone().with_identity(name, guid),
        ))
    } else {
        Ok(base)
    }
}

/// Convert a bundle [`ProjectMemberKind`] into [`RuntimeMemberInvokeKind`].
pub fn runtime_invoke_kind(kind: ProjectMemberKind) -> RuntimeMemberInvokeKind {
    match kind {
        ProjectMemberKind::Method => RuntimeMemberInvokeKind::Method,
        ProjectMemberKind::PropertyGet => RuntimeMemberInvokeKind::PropertyGet,
        ProjectMemberKind::PropertyLet => RuntimeMemberInvokeKind::PropertyLet,
        ProjectMemberKind::PropertySet => RuntimeMemberInvokeKind::PropertySet,
    }
}

/// Convert a typelib [`TypeLibMemberInvokeKind`] into [`RuntimeMemberInvokeKind`].
pub fn runtime_invoke_kind_from_typelib(kind: TypeLibMemberInvokeKind) -> RuntimeMemberInvokeKind {
    match kind {
        TypeLibMemberInvokeKind::Method => RuntimeMemberInvokeKind::Method,
        TypeLibMemberInvokeKind::PropertyGet => RuntimeMemberInvokeKind::PropertyGet,
        TypeLibMemberInvokeKind::PropertyPut => RuntimeMemberInvokeKind::PropertyLet,
        TypeLibMemberInvokeKind::PropertyPutRef => RuntimeMemberInvokeKind::PropertySet,
    }
}

/// Resolve a project-instance member call without scanning `OxClass::methods`:
///
/// - Early-bound calls (`early_member.is_some()`) dispatch by vtable slot or DISPID on the
///   matching class/implemented interface descriptor when its IID matches, falling back to
///   `RuntimeDispatchPlanCache` for imported COM interfaces implemented by a VBA class.
/// - Default-member calls (`name.is_empty()`) dispatch directly by DISPID `0`.
/// - Late-bound named calls resolve exclusively through `RuntimeDispatchPlanCache` and index
///   directly into the class descriptor's dual interface member table.
/// - A name `Interface.Member` is a call through a referenced project's interface: it reaches the
///   class's `Interface_Member`, which is normally private, or `Member` of the class itself.
pub fn resolve_project_member_for_call(
    cache: &mut RuntimeDispatchPlanCache,
    descriptor: &'static RuntimeClassDescriptor,
    early_member: Option<&TypeLibMemberMetadata>,
    name: &str,
    invoke_kind: RuntimeMemberInvokeKind,
    args_empty: bool,
    access: MemberAccess,
) -> Result<&'static RuntimeMemberDescriptor, crate::Fault> {
    let public_only = access != MemberAccess::Any;
    if early_member.is_none() && name.is_empty() {
        return crate::resolve_project_default_member(
            descriptor,
            invoke_kind,
            args_empty,
            public_only,
        );
    }
    let mut find = |name: &str, public_only: bool| {
        resolve_named_project_member(
            cache,
            descriptor,
            early_member,
            name,
            invoke_kind,
            args_empty,
            public_only,
        )
    };
    let interfaces = || {
        let names = descriptor.implements.iter();
        names.map(|name| name.rsplit('.').next().unwrap_or(name))
    };
    let member = if early_member.is_some() {
        find(name, public_only)
    } else if let Some((interface, member)) = name.split_once('.') {
        if interfaces().any(|name| name.eq_ignore_ascii_case(interface)) {
            find(&format!("{interface}_{member}"), false)
        } else {
            find(member, public_only)
        }
    } else if access == MemberAccess::Implemented {
        // The receiver is declared as a class of the calling project and the object belongs to
        // another one, so its class implements the declared class. The calling project knows the
        // name `Interface_Member` only if one of its own classes implements the interface too.
        let implements = |interface: &str| {
            (name.get(..interface.len())).is_some_and(|start| start.eq_ignore_ascii_case(interface))
                && name[interface.len()..].starts_with('_')
        };
        if interfaces().any(implements) {
            find(name, false)
        } else {
            interfaces()
                .find_map(|interface| find(&format!("{interface}_{name}"), false))
                .or_else(|| find(name, true))
        }
    } else {
        find(name, public_only)
    };
    member.ok_or_else(|| crate::Fault::standard(438))
}

/// Which members of an object a call may reach.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemberAccess {
    /// A typed call within the object's own project: private and `Friend` members too.
    Any,
    /// A typed call from another project: how the class implements an interface of the caller,
    /// and its public members.
    Implemented,
    /// A late-bound call.
    Public,
}

impl MemberAccess {
    pub fn of_call(typed: bool, same_project: bool) -> Self {
        match (typed, same_project) {
            (true, true) => Self::Any,
            (true, false) => Self::Implemented,
            (false, _) => Self::Public,
        }
    }
}

fn resolve_named_project_member(
    cache: &mut RuntimeDispatchPlanCache,
    descriptor: &'static RuntimeClassDescriptor,
    early_member: Option<&TypeLibMemberMetadata>,
    name: &str,
    invoke_kind: RuntimeMemberInvokeKind,
    args_empty: bool,
    public_only: bool,
) -> Option<&'static RuntimeMemberDescriptor> {
    if let Some(meta) = early_member {
        if let Some(iid) = meta.interface_iid {
            let guid = Guid::new(iid.data1, iid.data2, iid.data3, iid.data4);
            if descriptor.default_interface_iid == Some(guid) {
                if let Some(slot) = meta.vtable_slot
                    && let Some(member) = descriptor.member_by_vtable_slot(slot)
                    && (!public_only || member.externally_visible)
                {
                    return Some(member);
                }
                if let Some(member) = descriptor.resolve_member_by_dispid(
                    meta.token,
                    invoke_kind,
                    args_empty,
                    public_only,
                ) {
                    return Some(member);
                }
            }
            if let Some(iface) = descriptor
                .interfaces
                .iter()
                .find(|iface| iface.identity.guid == guid)
            {
                if let Some(slot) = meta.vtable_slot
                    && let Some(member) = iface.member_by_vtable_slot(slot)
                    && (!public_only || member.externally_visible)
                {
                    return Some(member);
                }
                if let Some(member) =
                    iface.resolve_member_by_dispid(meta.token, invoke_kind, args_empty, public_only)
                {
                    return Some(member);
                }
            }
        }
        let dispatch = descriptor.dispatch_interface()?;
        let lookup_name = if name.is_empty() {
            meta.name.as_str()
        } else {
            name
        };
        let plan = cache.resolve_project_member(
            dispatch,
            lookup_name,
            invoke_kind,
            args_empty,
            public_only,
        )?;
        return dispatch.member_at(plan.member_index);
    }

    let dispatch = descriptor.dispatch_interface()?;
    let plan =
        cache.resolve_project_member(dispatch, name, invoke_kind, args_empty, public_only)?;
    dispatch.member_at(plan.member_index)
}

/// Coerce `value` to a class field's runtime value type (used for late-bound / COM access to
/// `Public` class fields backed by `RuntimeMemberBacking::Field`).
pub fn coerce_value_for_runtime_type(
    value: &Variant,
    ty: RuntimeValueType,
) -> Result<Variant, crate::Fault> {
    let numeric = match ty {
        RuntimeValueType::Byte => Some(NumericCoerceTarget::Byte),
        RuntimeValueType::Integer => Some(NumericCoerceTarget::Integer),
        RuntimeValueType::Long => Some(NumericCoerceTarget::Long),
        RuntimeValueType::LongLong => Some(NumericCoerceTarget::LongLong),
        RuntimeValueType::LongPtr => {
            #[cfg(target_pointer_width = "64")]
            {
                Some(NumericCoerceTarget::LongLong)
            }
            #[cfg(not(target_pointer_width = "64"))]
            {
                Some(NumericCoerceTarget::Long)
            }
        }
        RuntimeValueType::Single => Some(NumericCoerceTarget::Single),
        RuntimeValueType::Double => Some(NumericCoerceTarget::Double),
        RuntimeValueType::Currency => Some(NumericCoerceTarget::Currency),
        RuntimeValueType::Date => Some(NumericCoerceTarget::Date),
        RuntimeValueType::Boolean => Some(NumericCoerceTarget::Boolean),
        _ => None,
    };
    if let Some(target) = numeric {
        return arith::coerce_numeric(value, target).map_err(crate::Fault::from_arith);
    }
    match ty {
        RuntimeValueType::String => arith::coerce_string(value).map_err(crate::Fault::from_arith),
        RuntimeValueType::Object => {
            if value.vtype() == VarType::Object {
                Ok(value.clone())
            } else {
                Err(crate::Fault::new(424, default_error_message(424)))
            }
        }
        RuntimeValueType::Variant
        | RuntimeValueType::Decimal
        | RuntimeValueType::Record
        | RuntimeValueType::Array => Ok(value.clone()),
        RuntimeValueType::Byte
        | RuntimeValueType::Integer
        | RuntimeValueType::Long
        | RuntimeValueType::LongLong
        | RuntimeValueType::LongPtr
        | RuntimeValueType::Single
        | RuntimeValueType::Double
        | RuntimeValueType::Currency
        | RuntimeValueType::Date
        | RuntimeValueType::Boolean => unreachable!("handled above"),
    }
}

/// Build (or return cached) `'static RuntimeClassDescriptor`s for every class in `program`.
pub fn runtime_class_descriptors_for_program(
    program: &CalcProgram,
) -> Vec<&'static RuntimeClassDescriptor> {
    // All classes of a unit expose the same project records. Qualified classes
    // may name different units, which give the same record different GUIDs.
    let mut records = std::collections::HashMap::new();
    (0..program.classes.len())
        .map(|index| {
            class_spec(program, index, |unit| {
                records
                    .entry(unit)
                    .or_insert_with(|| project_records(program, unit))
                    .clone()
            })
            .into_descriptor()
        })
        .collect()
}

/// Convert `program.classes[class_index]` into the shared [`RuntimeClassSpec`].
pub fn runtime_class_spec_for_program(
    program: &CalcProgram,
    class_index: usize,
) -> RuntimeClassSpec {
    class_spec(program, class_index, |unit| project_records(program, unit))
}

fn class_spec<'a>(
    program: &'a CalcProgram,
    class_index: usize,
    records: impl FnOnce(&'a str) -> Vec<RuntimeProjectRecordSpec>,
) -> RuntimeClassSpec {
    let class = &program.classes[class_index];
    let (unit, display_name) = match class.name.rsplit_once('.') {
        Some((unit, display)) if !unit.is_empty() => (unit, display),
        _ => (program.unit_name.as_str(), class.name.as_str()),
    };
    let unit_name = unit.to_owned();

    let fields = class
        .fields
        .iter()
        .map(|field| RuntimeClassFieldSpec {
            name: field.name.clone(),
            token: field.token,
            value_type: runtime_value_type(&field.ty),
            array_element_type: match &field.ty {
                // The declared element type of an array of UDTs is not in `array_element`.
                CalcTy::Array(element, _) if matches!(**element, CalcTy::Record(_)) => {
                    Some(RuntimeValueType::Record)
                }
                _ => field.array_element.as_ref().map(runtime_array_element_type),
            },
            externally_visible: field.externally_visible,
            dispatch_id: field.dispid,
            get_vtable_slot: field.get_vtable_slot,
            put_vtable_slot: field.put_vtable_slot,
            putref_vtable_slot: field.putref_vtable_slot,
        })
        .collect();

    let as_new_fields = class
        .as_new_fields
        .iter()
        .map(|field| RuntimeClassAsNewFieldSpec {
            field_token: field.field,
            activation: match &field.binding {
                CalcAsNew::ProjectClass { class } => RuntimeClassActivationSpec::ProjectClass {
                    class_index: class.0,
                },
                CalcAsNew::ExternClass { import } => RuntimeClassActivationSpec::ExternClass {
                    import_index: import.0,
                },
                CalcAsNew::ComClass { prog_id } => RuntimeClassActivationSpec::ComClass {
                    prog_id: prog_id.clone(),
                },
            },
        })
        .collect();

    let methods = class
        .methods
        .iter()
        .map(|method| {
            member_spec(
                program,
                method,
                &method.name,
                method.dispid,
                method.vtable_slot,
                method.is_default_member,
                method.is_enumerator_member,
                method.externally_visible,
            )
        })
        .collect();

    let implemented_interfaces = class
        .implements
        .iter()
        .filter_map(|interface| implemented_interface_spec(program, &unit_name, class, interface))
        .collect();

    let events = class
        .events
        .iter()
        .map(|event| RuntimeEventSpec {
            name: event.name.clone(),
            event_id: event.event_id,
            dispid: event.event_id,
            callback_arity: event.callback_arity,
            externally_visible: event.externally_visible,
        })
        .collect();

    let mut record_members = Vec::new();
    for method in &class.methods {
        let Some(func) = program.funcs.get(method.proc.0) else {
            continue;
        };
        let parameters = func
            .locals
            .iter()
            .take(func.param_count)
            .skip(hidden_me_receiver_param_count(func))
            .enumerate()
            .map(|(index, local)| (Some(index), &local.ty));
        let result = func
            .return_local
            .and_then(|local| func.locals.get(local.0))
            .map(|local| (None, &local.ty));
        for (parameter, ty) in parameters.chain(result) {
            let (record_id, is_array) = match ty {
                CalcTy::Record(id) => (Some(*id), false),
                CalcTy::Array(element, _) => match element.as_ref() {
                    CalcTy::Record(id) => (Some(*id), true),
                    _ => (None, false),
                },
                _ => (None, false),
            };
            if let Some(id) = record_id
                && let Some(fields) = program.record_layout(id)
                && let Ok(layout) = calcvba_bundle::vba_record_layout_for_fields(fields)
            {
                let name = program.record_name(id).unwrap_or("").to_string();
                let guid = (!name.is_empty()).then(|| default_record_type_guid(&unit_name, &name));
                record_members.push(RuntimeRecordMemberSpec {
                    procedure: method.proc.0,
                    parameter,
                    is_array,
                    name,
                    guid,
                    schema: layout.boundary_schema()[1..].to_vec(),
                });
            }
        }
    }

    let hidden_vtable_slots = [class.initialize, class.terminate]
        .into_iter()
        .flatten()
        .filter_map(|id| program.funcs.get(id.0))
        // An empty procedure has only the entry jump and the return epilogue.
        .filter(|func| func.blocks.len() > 2 || func.blocks.iter().any(|b| !b.instrs.is_empty()))
        .count() as u8;
    RuntimeClassSpec {
        unit_name,
        class_index,
        name: display_name.to_owned(),
        runtime_type_name: class.runtime_type_name.clone(),
        default_interface_iid: None,
        source_interface_iid: None,
        predeclared: class.predeclared,
        lifecycle: RuntimeClassLifecycleDescriptor {
            has_initialize: class.initialize.is_some(),
            has_terminate: class.terminate.is_some(),
            hidden_vtable_slots,
        },
        record_members,
        project_records: records(unit),
        fields,
        as_new_fields,
        implements: class.implements.clone(),
        methods,
        implemented_interfaces,
        events,
    }
}

fn project_records(program: &CalcProgram, unit_name: &str) -> Vec<RuntimeProjectRecordSpec> {
    let mut project_records = Vec::new();
    for (index, fields) in program.record_layouts.iter().enumerate() {
        let id = calcvba_ir::RecordLayoutId(index);
        if let Some(name) = program.record_name(id)
            && let Ok(layout) = calcvba_bundle::vba_record_layout_for_fields(fields)
        {
            project_records.push(RuntimeProjectRecordSpec {
                name: name.to_string(),
                guid: Some(default_record_type_guid(unit_name, name)),
                schema: layout.boundary_schema()[1..].to_vec(),
            });
        }
    }
    project_records
}

#[allow(clippy::too_many_arguments)]
fn member_spec(
    program: &CalcProgram,
    method: &CalcClassMethod,
    display_name: &str,
    dispatch_id: Option<i32>,
    vtable_slot: Option<u16>,
    is_default_member: bool,
    is_enumerator_member: bool,
    externally_visible: bool,
) -> RuntimeMemberSpec {
    let proc = program.funcs.get(method.proc.0);
    RuntimeMemberSpec {
        name: display_name.to_string(),
        dispatch_id,
        vtable_slot,
        invoke_kind: runtime_member_invoke_kind(method.kind),
        params: proc.map(runtime_member_params).unwrap_or_default(),
        return_type: proc.and_then(runtime_return_type),
        is_default_member,
        is_enumerator_member,
        externally_visible,
        func_flags: 0,
        backing: RuntimeMemberBacking::Proc(method.proc.0),
    }
}

fn implemented_interface_spec(
    program: &CalcProgram,
    unit_name: &str,
    class: &calcvba_ir::CalcClass,
    interface_name: &str,
) -> Option<RuntimeImplementedInterfaceSpec> {
    let bare_interface = interface_name.rsplit('.').next().unwrap_or(interface_name);
    if let Some(interface_class) = program.classes.iter().find(|candidate| {
        let candidate_bare = candidate.name.rsplit('.').next().unwrap_or(&candidate.name);
        candidate_bare.eq_ignore_ascii_case(bare_interface)
    }) {
        let (iface_unit, iface_display) = match interface_class.name.rsplit_once('.') {
            Some((u, d)) if !u.is_empty() => (u, d),
            _ => (unit_name, interface_class.name.as_str()),
        };
        let mut members = Vec::new();
        for interface_field in interface_class
            .fields
            .iter()
            .filter(|f| f.externally_visible)
        {
            let mangled = format!("{bare_interface}_{}", interface_field.name);
            for (kind, slot) in [
                (
                    ProjectMemberKind::PropertyGet,
                    interface_field.get_vtable_slot,
                ),
                (
                    ProjectMemberKind::PropertyLet,
                    interface_field.put_vtable_slot,
                ),
                (
                    ProjectMemberKind::PropertySet,
                    interface_field.putref_vtable_slot,
                ),
            ] {
                if let Some(implementation_method) = class.methods.iter().find(|method| {
                    method.kind == kind && method.name.eq_ignore_ascii_case(&mangled)
                }) {
                    members.push(member_spec(
                        program,
                        implementation_method,
                        &interface_field.name,
                        interface_field.dispid.or(implementation_method.dispid),
                        slot.or(implementation_method.vtable_slot),
                        false,
                        false,
                        true,
                    ));
                }
            }
        }
        for interface_method in &interface_class.methods {
            let mangled = format!("{bare_interface}_{}", interface_method.name);
            let Some(implementation_method) = class.methods.iter().find(|method| {
                method.kind == interface_method.kind && method.name.eq_ignore_ascii_case(&mangled)
            }) else {
                continue;
            };
            members.push(member_spec(
                program,
                implementation_method,
                &interface_method.name,
                interface_method.dispid.or(implementation_method.dispid),
                interface_method
                    .vtable_slot
                    .or(implementation_method.vtable_slot),
                interface_method.is_default_member || implementation_method.is_default_member,
                interface_method.is_enumerator_member || implementation_method.is_enumerator_member,
                true,
            ));
        }
        let qualified_name = if iface_unit.is_empty() {
            iface_display.to_string()
        } else {
            format!("{iface_unit}.{iface_display}")
        };
        return Some(RuntimeImplementedInterfaceSpec {
            name: bare_interface.to_string(),
            qualified_name,
            guid: Some(default_class_interface_iid(iface_unit, iface_display)),
            members,
        });
    }

    // Imported COM/typelib interface (e.g. `Implements AddInDesignerObjects.IDTExtensibility2` or
    // `Implements Excel.IRtdServer`): resolve from `program.com_interfaces` so QI and vtable
    // slots carry the exact canonical typelib IID, DISPIDs, slots, and wire signatures.
    let com_meta = program.com_interfaces.iter().find_map(|iface| {
        let ComInterface::Com(meta) = iface else {
            return None;
        };
        let meta_bare = meta.name.rsplit('.').next().unwrap_or(&meta.name);
        let stripped = meta_bare.strip_prefix('_').unwrap_or(meta_bare);
        (meta.name.eq_ignore_ascii_case(interface_name)
            || meta_bare.eq_ignore_ascii_case(bare_interface)
            || stripped.eq_ignore_ascii_case(bare_interface))
        .then_some(meta)
    })?;
    let iid = com_meta.iid?;
    let guid = Guid::new(iid.data1, iid.data2, iid.data3, iid.data4);
    let mut members = Vec::new();
    for com_member in &com_meta.members {
        if !typelib_member_is_user_contract(com_member) {
            continue;
        }
        let mangled = format!("{bare_interface}_{}", com_member.name);
        let expected_kind = project_member_kind_from_typelib(com_member.invoke_kind);
        let Some(implementation_method) = class
            .methods
            .iter()
            .find(|method| {
                method.kind == expected_kind && method.name.eq_ignore_ascii_case(&mangled)
            })
            .or_else(|| {
                class
                    .methods
                    .iter()
                    .find(|method| method.name.eq_ignore_ascii_case(&mangled))
            })
        else {
            continue;
        };
        members.push(imported_interface_member_spec(
            com_member,
            implementation_method.proc.0,
        ));
    }
    Some(RuntimeImplementedInterfaceSpec {
        name: bare_interface.to_string(),
        qualified_name: interface_name.to_string(),
        guid: Some(guid),
        members,
    })
}

fn typelib_member_is_user_contract(member: &TypeLibMemberMetadata) -> bool {
    if let Some(slot) = member.vtable_slot {
        return slot >= 7;
    }
    !matches!(
        member.name.as_str(),
        "QueryInterface"
            | "AddRef"
            | "Release"
            | "GetTypeInfoCount"
            | "GetTypeInfo"
            | "GetIDsOfNames"
            | "Invoke"
    )
}

fn project_member_kind_from_typelib(kind: TypeLibMemberInvokeKind) -> ProjectMemberKind {
    match kind {
        TypeLibMemberInvokeKind::Method => ProjectMemberKind::Method,
        TypeLibMemberInvokeKind::PropertyGet => ProjectMemberKind::PropertyGet,
        TypeLibMemberInvokeKind::PropertyPut => ProjectMemberKind::PropertyLet,
        TypeLibMemberInvokeKind::PropertyPutRef => ProjectMemberKind::PropertySet,
    }
}

fn runtime_value_type_from_typelib_param(param: TypeLibParamType) -> (RuntimeValueType, bool) {
    match param {
        TypeLibParamType::Variant => (RuntimeValueType::Variant, false),
        TypeLibParamType::Long => (RuntimeValueType::Long, false),
        TypeLibParamType::Integer => (RuntimeValueType::Integer, false),
        TypeLibParamType::String => (RuntimeValueType::String, false),
        TypeLibParamType::Boolean => (RuntimeValueType::Boolean, false),
        TypeLibParamType::Double => (RuntimeValueType::Double, false),
        TypeLibParamType::Single => (RuntimeValueType::Single, false),
        TypeLibParamType::Currency => (RuntimeValueType::Currency, false),
        TypeLibParamType::Date => (RuntimeValueType::Date, false),
        TypeLibParamType::Decimal => (RuntimeValueType::Decimal, false),
        TypeLibParamType::Object => (RuntimeValueType::Object, false),
        TypeLibParamType::Byte => (RuntimeValueType::Byte, false),
        TypeLibParamType::LongLong => (RuntimeValueType::LongLong, false),
        TypeLibParamType::LongPtr => (RuntimeValueType::LongPtr, false),
        TypeLibParamType::Record => (RuntimeValueType::Record, false),
        TypeLibParamType::ByRefVariant => (RuntimeValueType::Variant, true),
        TypeLibParamType::ByRefLong => (RuntimeValueType::Long, true),
        TypeLibParamType::ByRefInteger => (RuntimeValueType::Integer, true),
        TypeLibParamType::ByRefString => (RuntimeValueType::String, true),
        TypeLibParamType::ByRefDouble => (RuntimeValueType::Double, true),
        TypeLibParamType::ByRefSingle => (RuntimeValueType::Single, true),
        TypeLibParamType::ByRefCurrency => (RuntimeValueType::Currency, true),
        TypeLibParamType::ByRefDate => (RuntimeValueType::Date, true),
        TypeLibParamType::ByRefDecimal => (RuntimeValueType::Decimal, true),
        TypeLibParamType::ByRefObject => (RuntimeValueType::Object, true),
        TypeLibParamType::ByRefByte => (RuntimeValueType::Byte, true),
        TypeLibParamType::ByRefBoolean => (RuntimeValueType::Boolean, true),
        TypeLibParamType::ByRefLongLong => (RuntimeValueType::LongLong, true),
        TypeLibParamType::ByRefLongPtr => (RuntimeValueType::LongPtr, true),
        TypeLibParamType::ByRefRecord => (RuntimeValueType::Record, true),
    }
}

fn runtime_value_type_from_wire(wire: &TypeLibWireType) -> (RuntimeValueType, bool) {
    match wire {
        TypeLibWireType::Automation(param) => runtime_value_type_from_typelib_param(*param),
        TypeLibWireType::InterfacePointer { .. } => (RuntimeValueType::Object, false),
        TypeLibWireType::SafeArray { .. } | TypeLibWireType::SafeArrayVariant => {
            (RuntimeValueType::Array, false)
        }
        TypeLibWireType::ByRefSafeArray { .. } | TypeLibWireType::ByRefSafeArrayVariant => {
            (RuntimeValueType::Array, true)
        }
        TypeLibWireType::Record { .. } => (RuntimeValueType::Record, false),
        TypeLibWireType::ByRefRecord { .. } => (RuntimeValueType::Record, true),
    }
}

fn imported_interface_member_spec(
    member: &TypeLibMemberMetadata,
    proc_index: usize,
) -> RuntimeMemberSpec {
    let param_count = member
        .parameter_wire_types
        .len()
        .max(member.parameter_types.len());
    let params = (0..param_count)
        .map(|index| {
            let (value_type, by_ref) = if let Some(wire) = member.parameter_wire_types.get(index) {
                runtime_value_type_from_wire(wire)
            } else if let Some(param) = member.parameter_types.get(index) {
                runtime_value_type_from_typelib_param(*param)
            } else {
                (RuntimeValueType::Variant, false)
            };
            let name = member
                .parameter_names
                .get(index)
                .cloned()
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| format!("arg{index}"));
            let optional = member
                .parameter_optional
                .get(index)
                .copied()
                .unwrap_or(false);
            RuntimeParamSpec {
                name,
                value_type,
                by_ref,
                optional,
                param_array: false,
            }
        })
        .collect();
    let return_type = member
        .return_wire_type
        .as_ref()
        .map(|wire| runtime_value_type_from_wire(wire).0)
        .or_else(|| {
            member
                .return_type
                .map(|ty| runtime_value_type_from_typelib_param(ty).0)
        });
    RuntimeMemberSpec {
        name: member.name.clone(),
        dispatch_id: Some(member.token),
        vtable_slot: member.vtable_slot,
        invoke_kind: runtime_invoke_kind_from_typelib(member.invoke_kind),
        params,
        return_type,
        is_default_member: member.is_default_member,
        is_enumerator_member: member.token == -4,
        externally_visible: true,
        func_flags: 0,
        backing: RuntimeMemberBacking::Proc(proc_index),
    }
}

fn runtime_member_invoke_kind(kind: ProjectMemberKind) -> RuntimeMemberInvokeKind {
    match kind {
        ProjectMemberKind::Method => RuntimeMemberInvokeKind::Method,
        ProjectMemberKind::PropertyGet => RuntimeMemberInvokeKind::PropertyGet,
        ProjectMemberKind::PropertyLet => RuntimeMemberInvokeKind::PropertyLet,
        ProjectMemberKind::PropertySet => RuntimeMemberInvokeKind::PropertySet,
    }
}

pub fn hidden_me_receiver_param_count(func: &calcvba_ir::CalcFunc) -> usize {
    usize::from(
        func.param_count > 0
            && func.locals.first().is_some_and(|local| {
                local.param.is_some() && local.name.eq_ignore_ascii_case("Me")
            }),
    )
}

pub fn runtime_member_params(func: &calcvba_ir::CalcFunc) -> Vec<RuntimeParamSpec> {
    func.locals
        .iter()
        .take(func.param_count)
        .skip(hidden_me_receiver_param_count(func))
        .map(|local| {
            let param = local.param.as_ref();
            RuntimeParamSpec {
                name: local.name.clone(),
                value_type: runtime_value_type(&local.ty),
                by_ref: param.map(|p| p.by_ref).unwrap_or(false),
                optional: param.map(|p| p.optional).unwrap_or(false),
                param_array: param.map(|p| p.variadic).unwrap_or(false),
            }
        })
        .collect()
}

fn runtime_return_type(func: &calcvba_ir::CalcFunc) -> Option<RuntimeValueType> {
    func.return_local
        .and_then(|local| func.locals.get(local.0))
        .map(|local| runtime_value_type(&local.ty))
}

/// The runtime value type carried by a class member with this declared type.
pub fn runtime_value_type(ty: &CalcTy) -> RuntimeValueType {
    match ty {
        CalcTy::Bool => RuntimeValueType::Boolean,
        CalcTy::Byte => RuntimeValueType::Byte,
        CalcTy::Integer => RuntimeValueType::Integer,
        CalcTy::Long => RuntimeValueType::Long,
        CalcTy::LongLong => RuntimeValueType::LongLong,
        CalcTy::Currency => RuntimeValueType::Currency,
        CalcTy::Single => RuntimeValueType::Single,
        CalcTy::Double => RuntimeValueType::Double,
        CalcTy::Date => RuntimeValueType::Date,
        CalcTy::Decimal => RuntimeValueType::Decimal,
        CalcTy::Str | CalcTy::FixedStr(_) => RuntimeValueType::String,
        CalcTy::Object(_) => RuntimeValueType::Object,
        CalcTy::Record(_) => RuntimeValueType::Record,
        CalcTy::Array(_, _) => RuntimeValueType::Array,
        CalcTy::Variant | CalcTy::ProcRef => RuntimeValueType::Variant,
    }
}

fn runtime_array_element_type(element: &ArrayElementType) -> RuntimeValueType {
    match element {
        ArrayElementType::Variant => RuntimeValueType::Variant,
        ArrayElementType::Integer => RuntimeValueType::Integer,
        ArrayElementType::Long => RuntimeValueType::Long,
        ArrayElementType::LongLong => RuntimeValueType::LongLong,
        ArrayElementType::Byte => RuntimeValueType::Byte,
        ArrayElementType::Single => RuntimeValueType::Single,
        ArrayElementType::Double => RuntimeValueType::Double,
        ArrayElementType::Currency => RuntimeValueType::Currency,
        ArrayElementType::Date => RuntimeValueType::Date,
        ArrayElementType::String | ArrayElementType::FixedString(_) => RuntimeValueType::String,
        ArrayElementType::Boolean => RuntimeValueType::Boolean,
        ArrayElementType::Record(_) => RuntimeValueType::Record,
        ArrayElementType::FixedArray { .. } | ArrayElementType::DynamicArray(_) => {
            RuntimeValueType::Array
        }
        ArrayElementType::Object | ArrayElementType::Interface(_) => RuntimeValueType::Object,
    }
}

// ── Native AOT class metadata encoding/decoding ──────────────────────────────
//
// Preserves the v1 prefix (`class_id`, `name_len`, `implements_count`, `field_count`, `name`,
// `implements`, `(token, kind)` pairs) so prebuilt v1 native templates keep working unchanged,
// and appends a `CVBD` v1 trailer carrying the full `RuntimeClassSpec` so rebuilt native
// templates build the exact same `RuntimeClassDescriptor` through the shared builder.

fn encode_u8(out: &mut Vec<u8>, v: u8) {
    out.push(v);
}

fn encode_u16(out: &mut Vec<u8>, v: u16) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn encode_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn encode_i32(out: &mut Vec<u8>, v: i32) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn encode_str(out: &mut Vec<u8>, s: &str) {
    encode_u32(out, s.len() as u32);
    out.extend_from_slice(s.as_bytes());
}

fn encode_opt_str(out: &mut Vec<u8>, s: Option<&str>) {
    match s {
        Some(value) => {
            encode_u8(out, 1);
            encode_str(out, value);
        }
        None => encode_u8(out, 0),
    }
}

fn encode_opt_i32(out: &mut Vec<u8>, value: Option<i32>) {
    match value {
        Some(v) => {
            encode_u8(out, 1);
            encode_i32(out, v);
        }
        None => encode_u8(out, 0),
    }
}

fn encode_opt_u16(out: &mut Vec<u8>, value: Option<u16>) {
    match value {
        Some(v) => {
            encode_u8(out, 1);
            encode_u16(out, v);
        }
        None => encode_u8(out, 0),
    }
}

fn value_type_tag(ty: RuntimeValueType) -> u8 {
    match ty {
        RuntimeValueType::Variant => 0,
        RuntimeValueType::Long => 1,
        RuntimeValueType::Integer => 2,
        RuntimeValueType::String => 3,
        RuntimeValueType::Boolean => 4,
        RuntimeValueType::Double => 5,
        RuntimeValueType::Single => 6,
        RuntimeValueType::Currency => 7,
        RuntimeValueType::Date => 8,
        RuntimeValueType::Decimal => 9,
        RuntimeValueType::Object => 10,
        RuntimeValueType::Byte => 11,
        RuntimeValueType::LongLong => 12,
        RuntimeValueType::LongPtr => 13,
        RuntimeValueType::Record => 14,
        RuntimeValueType::Array => 15,
    }
}

fn decode_value_type(tag: u8) -> RuntimeValueType {
    match tag {
        1 => RuntimeValueType::Long,
        2 => RuntimeValueType::Integer,
        3 => RuntimeValueType::String,
        4 => RuntimeValueType::Boolean,
        5 => RuntimeValueType::Double,
        6 => RuntimeValueType::Single,
        7 => RuntimeValueType::Currency,
        8 => RuntimeValueType::Date,
        9 => RuntimeValueType::Decimal,
        10 => RuntimeValueType::Object,
        11 => RuntimeValueType::Byte,
        12 => RuntimeValueType::LongLong,
        13 => RuntimeValueType::LongPtr,
        14 => RuntimeValueType::Record,
        15 => RuntimeValueType::Array,
        _ => RuntimeValueType::Variant,
    }
}

fn invoke_kind_tag(kind: RuntimeMemberInvokeKind) -> u8 {
    match kind {
        RuntimeMemberInvokeKind::Method => 0,
        RuntimeMemberInvokeKind::PropertyGet => 1,
        RuntimeMemberInvokeKind::PropertyLet => 2,
        RuntimeMemberInvokeKind::PropertySet => 3,
    }
}

fn decode_invoke_kind(tag: u8) -> RuntimeMemberInvokeKind {
    match tag {
        1 => RuntimeMemberInvokeKind::PropertyGet,
        2 => RuntimeMemberInvokeKind::PropertyLet,
        3 => RuntimeMemberInvokeKind::PropertySet,
        _ => RuntimeMemberInvokeKind::Method,
    }
}

fn encode_member_spec(out: &mut Vec<u8>, member: &RuntimeMemberSpec) {
    encode_str(out, &member.name);
    encode_opt_i32(out, member.dispatch_id);
    encode_opt_u16(out, member.vtable_slot);
    encode_u8(out, invoke_kind_tag(member.invoke_kind));
    let flags = u8::from(member.is_default_member)
        | (u8::from(member.is_enumerator_member) << 1)
        | (u8::from(member.externally_visible) << 2);
    encode_u8(out, flags);
    encode_u16(out, member.func_flags);
    match member.return_type {
        Some(ty) => {
            encode_u8(out, 1);
            encode_u8(out, value_type_tag(ty));
        }
        None => encode_u8(out, 0),
    }
    match member.backing {
        RuntimeMemberBacking::None => encode_u8(out, 0),
        RuntimeMemberBacking::Proc(proc_index) => {
            encode_u8(out, 1);
            encode_u32(out, proc_index as u32);
        }
        RuntimeMemberBacking::Field(token) => {
            encode_u8(out, 2);
            encode_i32(out, token);
        }
    }
    encode_u32(out, member.params.len() as u32);
    for param in &member.params {
        encode_str(out, &param.name);
        encode_u8(out, value_type_tag(param.value_type));
        let pflags = u8::from(param.by_ref)
            | (u8::from(param.optional) << 1)
            | (u8::from(param.param_array) << 2);
        encode_u8(out, pflags);
    }
}

/// Encode class metadata for AOT (`cvb_class_new` / `cvb_as_new`).
pub fn encode_native_class_metadata(
    program: &CalcProgram,
    class_index: usize,
    field_kinds: &[u32],
) -> Vec<u8> {
    let schema = &program.classes[class_index];
    let spec = runtime_class_spec_for_program(program, class_index);
    let mut bytes = Vec::new();
    // v1 backward-compatible prefix:
    for value in [
        class_index as u32,
        schema.name.len() as u32,
        schema.implements.len() as u32,
        schema.fields.len() as u32,
    ] {
        encode_u32(&mut bytes, value);
    }
    bytes.extend_from_slice(schema.name.as_bytes());
    for name in &schema.implements {
        encode_str(&mut bytes, name);
    }
    for (field, &kind) in schema.fields.iter().zip(field_kinds.iter()) {
        encode_i32(&mut bytes, field.token);
        encode_u32(&mut bytes, kind);
    }

    // Extended shared-descriptor trailer: keep v4 wire format when no record metadata is present
    // so prebuilt v4 native templates stay directly usable for non-UDT projects, and emit v5 when
    // nominal UDT member/project metadata is present.
    let version = if spec.record_members.is_empty() && spec.project_records.is_empty() {
        NATIVE_METADATA_VERSION_V4
    } else {
        NATIVE_METADATA_VERSION
    };
    bytes.extend_from_slice(&NATIVE_METADATA_MAGIC);
    encode_u32(&mut bytes, version);
    encode_str(&mut bytes, &spec.unit_name);
    encode_str(&mut bytes, &spec.name);
    encode_opt_str(&mut bytes, spec.runtime_type_name.as_deref());
    encode_u8(&mut bytes, u8::from(spec.predeclared));
    encode_u32(&mut bytes, spec.fields.len() as u32);
    for field in &spec.fields {
        encode_str(&mut bytes, &field.name);
        encode_i32(&mut bytes, field.token);
        encode_u8(&mut bytes, value_type_tag(field.value_type));
        match field.array_element_type {
            Some(elem) => {
                encode_u8(&mut bytes, 1);
                encode_u8(&mut bytes, value_type_tag(elem));
            }
            None => encode_u8(&mut bytes, 0),
        }
        encode_u8(&mut bytes, u8::from(field.externally_visible));
        encode_opt_i32(&mut bytes, field.dispatch_id);
        encode_opt_u16(&mut bytes, field.get_vtable_slot);
        encode_opt_u16(&mut bytes, field.put_vtable_slot);
        encode_opt_u16(&mut bytes, field.putref_vtable_slot);
    }
    encode_u32(&mut bytes, spec.as_new_fields.len() as u32);
    for field in &spec.as_new_fields {
        encode_i32(&mut bytes, field.field_token);
        match &field.activation {
            RuntimeClassActivationSpec::ProjectClass { class_index } => {
                encode_u8(&mut bytes, 0);
                encode_u32(&mut bytes, *class_index as u32);
            }
            RuntimeClassActivationSpec::ExternClass { import_index } => {
                encode_u8(&mut bytes, 1);
                encode_u32(&mut bytes, *import_index as u32);
            }
            RuntimeClassActivationSpec::ComClass { prog_id } => {
                encode_u8(&mut bytes, 2);
                encode_str(&mut bytes, prog_id);
            }
        }
    }
    encode_u32(&mut bytes, spec.methods.len() as u32);
    for method in &spec.methods {
        encode_member_spec(&mut bytes, method);
    }
    encode_u32(&mut bytes, spec.implemented_interfaces.len() as u32);
    for iface in &spec.implemented_interfaces {
        encode_str(&mut bytes, &iface.name);
        encode_str(&mut bytes, &iface.qualified_name);
        match iface.guid {
            Some(guid) => {
                encode_u8(&mut bytes, 1);
                bytes.extend_from_slice(&guid.to_le_bytes());
            }
            None => encode_u8(&mut bytes, 0),
        }
        encode_u32(&mut bytes, iface.members.len() as u32);
        for member in &iface.members {
            encode_member_spec(&mut bytes, member);
        }
    }
    encode_u32(&mut bytes, spec.events.len() as u32);
    for event in &spec.events {
        encode_str(&mut bytes, &event.name);
        encode_i32(&mut bytes, event.event_id);
        encode_i32(&mut bytes, event.dispid);
        encode_u8(&mut bytes, event.callback_arity);
        encode_u8(&mut bytes, u8::from(event.externally_visible));
    }
    encode_u32(&mut bytes, spec.record_members.len() as u32);
    for record in &spec.record_members {
        encode_u32(&mut bytes, record.procedure as u32);
        encode_u32(
            &mut bytes,
            record.parameter.map_or(u32::MAX, |index| index as u32),
        );
        if version >= NATIVE_METADATA_VERSION {
            encode_u8(&mut bytes, u8::from(record.is_array));
            encode_str(&mut bytes, &record.name);
            match record.guid {
                Some(guid) => {
                    encode_u8(&mut bytes, 1);
                    bytes.extend_from_slice(&guid.to_le_bytes());
                }
                None => encode_u8(&mut bytes, 0),
            }
        }
        encode_u32(&mut bytes, record.schema.len() as u32);
        for &word in &record.schema {
            encode_u32(&mut bytes, word);
        }
    }
    if version >= NATIVE_METADATA_VERSION {
        encode_u32(&mut bytes, spec.project_records.len() as u32);
        for record in &spec.project_records {
            encode_str(&mut bytes, &record.name);
            match record.guid {
                Some(guid) => {
                    encode_u8(&mut bytes, 1);
                    bytes.extend_from_slice(&guid.to_le_bytes());
                }
                None => encode_u8(&mut bytes, 0),
            }
            encode_u32(&mut bytes, record.schema.len() as u32);
            for &word in &record.schema {
                encode_u32(&mut bytes, word);
            }
        }
    }
    encode_u8(&mut bytes, spec.lifecycle.hidden_vtable_slots);
    bytes
}

struct Cursor {
    at: *const u8,
}

impl Cursor {
    unsafe fn u8(&mut self) -> u8 {
        // SAFETY: caller guarantees `self.at` points within the encoded immutable schema.
        unsafe {
            let v = self.at.read();
            self.at = self.at.add(1);
            v
        }
    }

    unsafe fn u16(&mut self) -> u16 {
        // SAFETY: caller guarantees `self.at` points within the encoded immutable schema.
        unsafe {
            let v = self.at.cast::<u16>().read_unaligned();
            self.at = self.at.add(2);
            u16::from_le(v)
        }
    }

    unsafe fn u32(&mut self) -> u32 {
        // SAFETY: caller guarantees `self.at` points within the encoded immutable schema.
        unsafe {
            let v = self.at.cast::<u32>().read_unaligned();
            self.at = self.at.add(4);
            u32::from_le(v)
        }
    }

    unsafe fn i32(&mut self) -> i32 {
        // SAFETY: caller guarantees `self.at` points within the encoded immutable schema.
        unsafe { self.u32() as i32 }
    }

    unsafe fn bytes(&mut self, len: usize) -> Vec<u8> {
        // SAFETY: caller guarantees `len` bytes are readable from `self.at`.
        unsafe {
            let slice = std::slice::from_raw_parts(self.at, len);
            self.at = self.at.add(len);
            slice.to_vec()
        }
    }

    unsafe fn str(&mut self) -> String {
        // SAFETY: strings were encoded as valid UTF-8 with a u32 byte length.
        unsafe {
            let len = self.u32() as usize;
            let bytes = self.bytes(len);
            String::from_utf8(bytes).unwrap_or_default()
        }
    }

    unsafe fn opt_str(&mut self) -> Option<String> {
        // SAFETY: forwarded from caller.
        unsafe { (self.u8() != 0).then(|| self.str()) }
    }

    unsafe fn opt_i32(&mut self) -> Option<i32> {
        // SAFETY: forwarded from caller.
        unsafe { (self.u8() != 0).then(|| self.i32()) }
    }

    unsafe fn opt_u16(&mut self) -> Option<u16> {
        // SAFETY: forwarded from caller.
        unsafe { (self.u8() != 0).then(|| self.u16()) }
    }

    unsafe fn member_spec(&mut self, version: u32) -> RuntimeMemberSpec {
        // SAFETY: forwarded from caller.
        unsafe {
            let name = self.str();
            let dispatch_id = self.opt_i32();
            let vtable_slot = self.opt_u16();
            let invoke_kind = decode_invoke_kind(self.u8());
            let flags = self.u8();
            let func_flags = if version >= NATIVE_METADATA_VERSION_V2 {
                self.u16()
            } else {
                0
            };
            let return_type = (self.u8() != 0).then(|| decode_value_type(self.u8()));
            let backing = match self.u8() {
                1 => RuntimeMemberBacking::Proc(self.u32() as usize),
                2 => RuntimeMemberBacking::Field(self.i32()),
                _ => RuntimeMemberBacking::None,
            };
            let param_count = self.u32() as usize;
            let mut params = Vec::with_capacity(param_count);
            for _ in 0..param_count {
                let pname = self.str();
                let value_type = decode_value_type(self.u8());
                let pflags = self.u8();
                params.push(RuntimeParamSpec {
                    name: pname,
                    value_type,
                    by_ref: pflags & 1 != 0,
                    optional: pflags & 2 != 0,
                    param_array: pflags & 4 != 0,
                });
            }
            RuntimeMemberSpec {
                name,
                dispatch_id,
                vtable_slot,
                invoke_kind,
                params,
                return_type,
                is_default_member: flags & 1 != 0,
                is_enumerator_member: flags & 2 != 0,
                externally_visible: flags & 4 != 0,
                func_flags,
                backing,
            }
        }
    }
}

/// Decode compiler-emitted native class metadata (from [`encode_native_class_metadata`]) into the
/// native field `(token, kind)` list and the shared [`RuntimeClassSpec`].
///
/// # Safety
/// `metadata` must point to an immutable byte buffer emitted by [`encode_native_class_metadata`].
pub unsafe fn decode_native_class_metadata(
    metadata: *const u8,
    has_initialize: bool,
    has_terminate: bool,
) -> (Vec<(i32, u32)>, RuntimeClassSpec) {
    // SAFETY: `metadata` was emitted by `encode_native_class_metadata`.
    unsafe {
        let mut cursor = Cursor { at: metadata };
        let class_index = cursor.u32() as usize;
        let name_len = cursor.u32() as usize;
        let implements_count = cursor.u32() as usize;
        let field_count = cursor.u32() as usize;
        let raw_name = String::from_utf8(cursor.bytes(name_len)).unwrap_or_default();
        let mut implements = Vec::with_capacity(implements_count);
        for _ in 0..implements_count {
            implements.push(cursor.str());
        }
        let mut field_kinds = Vec::with_capacity(field_count);
        for _ in 0..field_count {
            let token = cursor.i32();
            let kind = cursor.u32();
            field_kinds.push((token, kind));
        }

        let magic = cursor.bytes(4);
        let version = if magic == NATIVE_METADATA_MAGIC {
            cursor.u32()
        } else {
            0
        };
        if !(NATIVE_METADATA_VERSION_V1..=NATIVE_METADATA_VERSION).contains(&version) {
            let (unit, display) = raw_name.rsplit_once('.').unwrap_or(("", &raw_name));
            return (
                field_kinds,
                RuntimeClassSpec {
                    unit_name: unit.to_string(),
                    class_index,
                    name: display.to_string(),
                    runtime_type_name: None,
                    default_interface_iid: None,
                    source_interface_iid: None,
                    predeclared: false,
                    lifecycle: RuntimeClassLifecycleDescriptor {
                        has_initialize,
                        has_terminate,
                        hidden_vtable_slots: 0,
                    },
                    record_members: Vec::new(),
                    project_records: Vec::new(),
                    fields: Vec::new(),
                    as_new_fields: Vec::new(),
                    implements,
                    methods: Vec::new(),
                    implemented_interfaces: Vec::new(),
                    events: Vec::new(),
                },
            );
        }

        let unit_name = cursor.str();
        let name = cursor.str();
        let runtime_type_name = cursor.opt_str();
        let predeclared = cursor.u8() != 0;

        let spec_field_count = cursor.u32() as usize;
        let mut fields = Vec::with_capacity(spec_field_count);
        for _ in 0..spec_field_count {
            let fname = cursor.str();
            let token = cursor.i32();
            let value_type = decode_value_type(cursor.u8());
            let array_element_type = (cursor.u8() != 0).then(|| decode_value_type(cursor.u8()));
            let externally_visible = cursor.u8() != 0;
            let dispatch_id = cursor.opt_i32();
            let get_vtable_slot = cursor.opt_u16();
            let put_vtable_slot = cursor.opt_u16();
            let putref_vtable_slot = if version >= NATIVE_METADATA_VERSION_V2 {
                cursor.opt_u16()
            } else {
                None
            };
            fields.push(RuntimeClassFieldSpec {
                name: fname,
                token,
                value_type,
                array_element_type,
                externally_visible,
                dispatch_id,
                get_vtable_slot,
                put_vtable_slot,
                putref_vtable_slot,
            });
        }

        let as_new_count = cursor.u32() as usize;
        let mut as_new_fields = Vec::with_capacity(as_new_count);
        for _ in 0..as_new_count {
            let field_token = cursor.i32();
            let activation = match cursor.u8() {
                0 => RuntimeClassActivationSpec::ProjectClass {
                    class_index: cursor.u32() as usize,
                },
                1 => RuntimeClassActivationSpec::ExternClass {
                    import_index: cursor.u32() as usize,
                },
                _ => RuntimeClassActivationSpec::ComClass {
                    prog_id: cursor.str(),
                },
            };
            as_new_fields.push(RuntimeClassAsNewFieldSpec {
                field_token,
                activation,
            });
        }

        let method_count = cursor.u32() as usize;
        let mut methods = Vec::with_capacity(method_count);
        for _ in 0..method_count {
            methods.push(cursor.member_spec(version));
        }

        let iface_count = cursor.u32() as usize;
        let mut implemented_interfaces = Vec::with_capacity(iface_count);
        for _ in 0..iface_count {
            let iname = cursor.str();
            let qualified_name = cursor.str();
            let guid = if cursor.u8() != 0 {
                let raw = cursor.bytes(16);
                let mut arr = [0u8; 16];
                arr.copy_from_slice(&raw);
                Some(Guid::from_le_bytes(arr))
            } else {
                None
            };
            let imember_count = cursor.u32() as usize;
            let mut imembers = Vec::with_capacity(imember_count);
            for _ in 0..imember_count {
                imembers.push(cursor.member_spec(version));
            }
            implemented_interfaces.push(RuntimeImplementedInterfaceSpec {
                name: iname,
                qualified_name,
                guid,
                members: imembers,
            });
        }

        let events = if version >= NATIVE_METADATA_VERSION_V3_EVENTS {
            let event_count = cursor.u32() as usize;
            let mut events = Vec::with_capacity(event_count);
            for _ in 0..event_count {
                let ename = cursor.str();
                let event_id = cursor.i32();
                let dispid = cursor.i32();
                let callback_arity = cursor.u8();
                let externally_visible = cursor.u8() != 0;
                events.push(RuntimeEventSpec {
                    name: ename,
                    event_id,
                    dispid,
                    callback_arity,
                    externally_visible,
                });
            }
            events
        } else {
            Vec::new()
        };
        let mut record_members = Vec::new();
        let mut project_records = Vec::new();
        if version >= NATIVE_METADATA_VERSION_V4 {
            let count = cursor.u32();
            for _ in 0..count {
                let procedure = cursor.u32() as usize;
                let parameter = cursor.u32();
                let (is_array, name, guid) = if version >= NATIVE_METADATA_VERSION {
                    let is_array = cursor.u8() != 0;
                    let name = cursor.str();
                    let guid = if cursor.u8() != 0 {
                        let raw = cursor.bytes(16);
                        let mut arr = [0u8; 16];
                        arr.copy_from_slice(&raw);
                        Some(Guid::from_le_bytes(arr))
                    } else {
                        None
                    };
                    (is_array, name, guid)
                } else {
                    (false, String::new(), None)
                };
                let words = cursor.u32();
                record_members.push(RuntimeRecordMemberSpec {
                    procedure,
                    parameter: (parameter != u32::MAX).then_some(parameter as usize),
                    is_array,
                    name,
                    guid,
                    schema: (0..words).map(|_| cursor.u32()).collect(),
                });
            }
        }
        if version >= NATIVE_METADATA_VERSION {
            let count = cursor.u32();
            for _ in 0..count {
                let name = cursor.str();
                let guid = if cursor.u8() != 0 {
                    let raw = cursor.bytes(16);
                    let mut arr = [0u8; 16];
                    arr.copy_from_slice(&raw);
                    Some(Guid::from_le_bytes(arr))
                } else {
                    None
                };
                let words = cursor.u32();
                project_records.push(RuntimeProjectRecordSpec {
                    name,
                    guid,
                    schema: (0..words).map(|_| cursor.u32()).collect(),
                });
            }
        }
        let hidden_vtable_slots = if version >= NATIVE_METADATA_VERSION_V4 {
            cursor.u8()
        } else {
            0
        };

        (
            field_kinds,
            RuntimeClassSpec {
                unit_name,
                class_index,
                name,
                runtime_type_name,
                default_interface_iid: None,
                source_interface_iid: None,
                predeclared,
                lifecycle: RuntimeClassLifecycleDescriptor {
                    has_initialize,
                    has_terminate,
                    hidden_vtable_slots,
                },
                record_members,
                project_records,
                fields,
                as_new_fields,
                implements,
                methods,
                implemented_interfaces,
                events,
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use calcvba_bundle::ProcedureKind;
    use calcvba_ir::{
        BlockId, CalcBlock, CalcClass, CalcClassField, CalcFunc, CalcLocal, CalcParamInfo,
        CalcTerminator, FuncId, LocalId,
    };
    use calcvba_runtime::build_runtime_class_descriptor;

    #[test]
    fn project_records_keep_the_declaring_unit_of_each_class() {
        let class = |name: &str| CalcClass {
            name: name.into(),
            runtime_type_name: None,
            predeclared: false,
            initialize: None,
            terminate: None,
            fields: vec![],
            methods: vec![],
            events: vec![],
            as_new_fields: vec![],
            implements: vec![],
        };
        let program = CalcProgram {
            unit_name: "Home".into(),
            classes: vec![class("First"), class("Other.Second"), class("Home.Third")],
            record_layouts: vec![vec![ArrayElementType::Long]],
            record_names: vec!["Point".into()],
            ..CalcProgram::empty()
        };
        let descriptors = runtime_class_descriptors_for_program(&program);
        for (i, unit) in ["Home", "Other", "Home"].into_iter().enumerate() {
            let spec = runtime_class_spec_for_program(&program, i);
            assert!(std::ptr::eq(
                descriptors[i],
                build_runtime_class_descriptor(&spec)
            ));
            assert_eq!(
                descriptors[i].project_records[0].type_guid(),
                Some(default_record_type_guid(unit, "Point"))
            );
        }
    }

    #[test]
    fn native_class_metadata_roundtrip_builds_identical_descriptor_as_vm3_and_jit() {
        let twice = CalcFunc {
            lines: Default::default(),
            name: "Twice".into(),
            kind: ProcedureKind::Function,
            locals: vec![
                CalcLocal {
                    name: "Me".into(),
                    ty: CalcTy::Variant,
                    array_element: None,
                    param: Some(CalcParamInfo {
                        optional: false,
                        by_ref: false,
                        variadic: false,
                        default: None,
                    }),
                    escaped: false,
                },
                CalcLocal {
                    name: "Twice".into(),
                    ty: CalcTy::Long,
                    array_element: None,
                    param: None,
                    escaped: false,
                },
            ],
            temps: Vec::new(),
            param_count: 1,
            return_local: Some(LocalId(1)),
            blocks: vec![CalcBlock::new(BlockId(0), CalcTerminator::Return)],
            entry: BlockId(0),
        };
        let terminate = CalcFunc {
            lines: Default::default(),
            name: "Class_Terminate".into(),
            kind: ProcedureKind::Sub,
            locals: vec![CalcLocal {
                name: "Me".into(),
                ty: CalcTy::Variant,
                array_element: None,
                param: Some(CalcParamInfo {
                    optional: false,
                    by_ref: false,
                    variadic: false,
                    default: None,
                }),
                escaped: false,
            }],
            temps: Vec::new(),
            param_count: 1,
            return_local: None,
            blocks: vec![CalcBlock::new(BlockId(0), CalcTerminator::Return)],
            entry: BlockId(0),
        };
        let program = CalcProgram {
            unit_name: "ProbeProj".into(),
            funcs: vec![twice, terminate],
            classes: vec![CalcClass {
                name: "Widget".into(),
                runtime_type_name: None,
                predeclared: false,
                initialize: None,
                terminate: Some(FuncId(1)),
                fields: vec![CalcClassField {
                    externally_visible: true,
                    name: "Value".into(),
                    token: 0,
                    ty: CalcTy::Long,
                    array_element: None,
                    dispid: Some(0x4003_0000),
                    get_vtable_slot: Some(7),
                    put_vtable_slot: Some(8),
                    putref_vtable_slot: None,
                }],
                methods: vec![CalcClassMethod {
                    externally_visible: true,
                    name: "Twice".into(),
                    kind: ProjectMemberKind::Method,
                    proc: FuncId(0),
                    dispid: Some(0x6003_0000),
                    vtable_slot: Some(9),
                    is_default_member: false,
                    is_enumerator_member: false,
                }],
                events: Vec::new(),
                as_new_fields: Vec::new(),
                implements: Vec::new(),
            }],
            ..CalcProgram::empty()
        };

        let vm_jit_descriptors = runtime_class_descriptors_for_program(&program);
        assert_eq!(vm_jit_descriptors.len(), 1);
        let vm_jit = vm_jit_descriptors[0];

        let encoded = encode_native_class_metadata(&program, 0, &[3]);
        // SAFETY: `encoded` was just produced by `encode_native_class_metadata`.
        let (field_kinds, decoded_spec) =
            unsafe { decode_native_class_metadata(encoded.as_ptr(), false, true) };
        assert_eq!(field_kinds, vec![(0, 3)]);
        let native = build_runtime_class_descriptor(&decoded_spec);

        assert!(
            core::ptr::eq(vm_jit, native),
            "VM3, rt-abi/JIT and native template must share the exact same built-once descriptor"
        );
        assert_eq!(native.validate_com_export_shape(), Ok(()));
        assert_eq!(
            native.default_interface_iid,
            Some(Guid::deterministic("ProbeProj", "IWidget"))
        );
        let dispatch = native.dispatch_interface().unwrap();
        assert_eq!(dispatch.members.len(), 3);
        assert_eq!(dispatch.members[0].name, "Value");
        assert_eq!(dispatch.members[0].dispatch_id, 0x4003_0000);
        assert_eq!(dispatch.members[0].vtable_slot, Some(7));
        assert_eq!(dispatch.members[1].name, "Value");
        assert_eq!(dispatch.members[1].dispatch_id, 0x4003_0000);
        assert_eq!(dispatch.members[1].vtable_slot, Some(8));
        assert_eq!(dispatch.members[2].name, "Twice");
        assert_eq!(dispatch.members[2].dispatch_id, 0x6003_0000);
        assert_eq!(dispatch.members[2].vtable_slot, Some(9));
        // Non-UDT classes continue to emit CVBD v4 so checked-in v4 native templates stay valid.
        assert_eq!(
            encoded
                .windows(8)
                .find(|w| &w[..4] == b"CVBD")
                .map(|w| u32::from_le_bytes([w[4], w[5], w[6], w[7]])),
            Some(4)
        );
    }

    #[test]
    fn native_class_metadata_v5_preserves_nominal_udt_array_members_and_project_records() {
        use calcvba_bundle::ArrayElementType;
        use calcvba_ir::{ArrayShape, RecordLayoutId};

        let mut_proc = CalcFunc {
            lines: Default::default(),
            name: "PairHost::Mutate".into(),
            kind: ProcedureKind::Sub,
            locals: vec![
                CalcLocal {
                    name: "Me".into(),
                    ty: CalcTy::Variant,
                    array_element: None,
                    param: Some(CalcParamInfo {
                        optional: false,
                        by_ref: false,
                        variadic: false,
                        default: None,
                    }),
                    escaped: false,
                },
                CalcLocal {
                    name: "items".into(),
                    ty: CalcTy::Array(
                        Box::new(CalcTy::Record(RecordLayoutId(0))),
                        ArrayShape::Dynamic,
                    ),
                    array_element: None,
                    param: Some(CalcParamInfo {
                        optional: false,
                        by_ref: true,
                        variadic: false,
                        default: None,
                    }),
                    escaped: false,
                },
            ],
            temps: Vec::new(),
            param_count: 2,
            return_local: None,
            blocks: vec![CalcBlock::new(BlockId(0), CalcTerminator::Return)],
            entry: BlockId(0),
        };
        let program = CalcProgram {
            unit_name: "UdtMetaProj".into(),
            funcs: vec![mut_proc],
            classes: vec![CalcClass {
                name: "PairHost".into(),
                runtime_type_name: None,
                predeclared: false,
                initialize: None,
                terminate: None,
                fields: Vec::new(),
                methods: vec![CalcClassMethod {
                    externally_visible: true,
                    name: "Mutate".into(),
                    kind: ProjectMemberKind::Method,
                    proc: FuncId(0),
                    dispid: Some(0x6003_0000),
                    vtable_slot: Some(7),
                    is_default_member: false,
                    is_enumerator_member: false,
                }],
                events: Vec::new(),
                as_new_fields: Vec::new(),
                implements: Vec::new(),
            }],
            record_layouts: vec![
                vec![ArrayElementType::Long, ArrayElementType::String],
                vec![ArrayElementType::Long, ArrayElementType::String],
            ],
            record_names: vec!["SlotPair".into(), "OtherPair".into()],
            ..CalcProgram::empty()
        };

        let vm_jit = runtime_class_descriptors_for_program(&program)[0];
        let encoded = encode_native_class_metadata(&program, 0, &[]);
        assert_eq!(
            encoded
                .windows(8)
                .find(|w| &w[..4] == b"CVBD")
                .map(|w| u32::from_le_bytes([w[4], w[5], w[6], w[7]])),
            Some(5)
        );
        // SAFETY: `encoded` was just produced by `encode_native_class_metadata`.
        let (_, decoded_spec) =
            unsafe { decode_native_class_metadata(encoded.as_ptr(), false, false) };
        let native = build_runtime_class_descriptor(&decoded_spec);

        assert!(
            core::ptr::eq(vm_jit, native),
            "UDT array metadata must decode to the exact same interned descriptor"
        );
        let member_layout = native
            .record_member_layout(0, Some(0), true)
            .expect("ByRef SlotPair() parameter must carry nominal record metadata");
        assert_eq!(member_layout.type_name(), Some("SlotPair"));
        assert_eq!(
            member_layout.type_guid(),
            Some(calcvba_runtime::default_record_type_guid(
                "UdtMetaProj",
                "SlotPair"
            ))
        );
        assert_eq!(native.project_records.len(), 2);
        let other_guid = calcvba_runtime::default_record_type_guid("UdtMetaProj", "OtherPair");
        let resolved_other = native
            .resolve_project_record(&other_guid, member_layout.size() as u32)
            .expect("project_records must resolve OtherPair by nominal GUID");
        assert_eq!(resolved_other.type_name(), Some("OtherPair"));
    }
}
