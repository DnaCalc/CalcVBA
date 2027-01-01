#![cfg_attr(not(target_os = "windows"), allow(dead_code, unused_variables))]

#[cfg(target_os = "windows")]
use crate::model::ComInvocationStrategy;
#[cfg(target_os = "windows")]
use crate::{Capability, capability::authorize_host_operation};
use crate::{
    error::{HalError, HalResult},
    model::{CapabilityId, HalProfileId},
    traits::{
        ComHal, TypeLibCacheScope, TypeLibMetadataBlob, TypeLibResolveRequest,
        TypeLibResolvedIdentity,
    },
};
#[cfg(target_os = "windows")]
use calcvba_com::RawIDispatch;
#[cfg(target_os = "windows")]
use calcvba_com::WindowsComBridgeDispatchError;
use calcvba_com::{
    ComCallbackPayload, ComCallbackToken, ComInvokeRequest, ComMemberToken, ComObjectDescriptor,
    ComObjectTransportKind, ComSubscriptionToken, DynamicCallRequest, DynamicMemberSelector,
    known_typelib_identity_for_prog_id_name,
    legacy_runtime_arg_values as com_legacy_runtime_arg_values,
    platform::portable::{PortableDispatch, PortableObjectResult, PortableTypedCallResult},
};
#[cfg(not(target_os = "windows"))]
use calcvba_com::{
    build_typelib_metadata, member_token_and_spec_from_typelib_metadata_name,
    resolve_typelib_identity_for_prog_id_name,
};
use calcvba_runtime::ObjectRefExt;
use calcvba_runtime::{ObjectRef, VarType, Variant, variant_to_vba_string};
use std::sync::Arc;

use super::{StandardHostServices, data_object};

use calcvba_com::route::{Route, note_route};

const DYNAMIC_NAME_UNRESOLVED_LABEL: &str = "COM-E-DYNAMIC-NAME-UNRESOLVED";

fn dynamic_member_name_unresolved(profile: HalProfileId, name: &str) -> HalError {
    HalError::adapter_fault(
        profile,
        CapabilityId::ComActivationDispatch,
        "dispatch_invoke",
        format!(
            "{DYNAMIC_NAME_UNRESOLVED_LABEL}: dynamic member name `{name}` requires authoritative metadata resolution before COM lowering"
        ),
    )
}

/// A `GetObject` argument as an optional non-empty class/ProgID string. An
/// `Empty`/`Null`/`Error` (omitted) variant or an empty string yields `None`.
fn com_optional_string(value: &Variant) -> Option<String> {
    match value.vtype() {
        VarType::Empty | VarType::Null | VarType::Error => None,
        _ => variant_to_vba_string(value)
            .ok()
            .map(|text| text.as_str().to_string())
            .filter(|text| !text.is_empty()),
    }
}

fn is_dispatch_fixture_prog_id_name(prog_id_name: &str) -> bool {
    known_typelib_identity_for_prog_id_name(prog_id_name).is_some_and(|identity| {
        identity
            .importlib
            .to_ascii_lowercase()
            .starts_with("calcvba_testdispatch")
    })
}

fn allocate_projection_object_ref(
    host: &StandardHostServices,
    prog_id_name: &str,
    portable_object: Option<Box<dyn PortableDispatch>>,
) -> HalResult<ObjectRef> {
    allocate_projection_object_ref_inner(host, prog_id_name, portable_object, true)
}

fn allocate_projection_object_instance_ref(
    host: &StandardHostServices,
    prog_id_name: &str,
    portable_object: Option<Box<dyn PortableDispatch>>,
) -> HalResult<ObjectRef> {
    allocate_projection_object_ref_inner(host, prog_id_name, portable_object, false)
}

fn allocate_projection_object_ref_inner(
    host: &StandardHostServices,
    prog_id_name: &str,
    portable_object: Option<Box<dyn PortableDispatch>>,
    reuse_by_prog_id: bool,
) -> HalResult<ObjectRef> {
    let capability = CapabilityId::ComActivationDispatch;
    let mut state = host.borrow_projection(capability, "create_object")?;
    if reuse_by_prog_id && let Some(handle) = state.handles_by_prog_id.get(prog_id_name).copied() {
        return Ok(ObjectRef::from_compat_identity(handle));
    }
    let object = ObjectRef::from_compat_identity(state.allocate_handle());
    if reuse_by_prog_id {
        state
            .handles_by_prog_id
            .insert(prog_id_name.to_string(), object.raw());
    }
    state
        .prog_ids_by_handle
        .insert(object.raw(), prog_id_name.to_string());
    if let Some(portable_object) = portable_object {
        portable_object.on_registered(object.raw());
        state
            .portable_objects_by_handle
            .insert(object.raw(), Arc::from(portable_object));
    }
    Ok(object)
}

fn release_projection_object_ref(
    host: &StandardHostServices,
    object: &ObjectRef,
) -> HalResult<bool> {
    let capability = CapabilityId::ComActivationDispatch;
    let mut state = host.borrow_projection(capability, "release_object")?;
    if let Some(prog_id_name) = state.prog_ids_by_handle.remove(&object.raw()) {
        if state
            .handles_by_prog_id
            .get(&prog_id_name)
            .is_some_and(|handle| *handle == object.raw())
        {
            state.handles_by_prog_id.remove(&prog_id_name);
        }
        state.portable_objects_by_handle.remove(&object.raw());
        return Ok(true);
    }
    Ok(false)
}

fn projection_prog_id_name(
    host: &StandardHostServices,
    object: &ObjectRef,
) -> HalResult<Option<String>> {
    let capability = CapabilityId::ComActivationDispatch;
    let state = host.borrow_projection(capability, "describe_object")?;
    Ok(state.prog_ids_by_handle.get(&object.raw()).cloned())
}

fn portable_dispatch_for_object(
    host: &StandardHostServices,
    object: &ObjectRef,
) -> HalResult<Option<Arc<dyn PortableDispatch>>> {
    let capability = CapabilityId::ComActivationDispatch;
    let state = host.borrow_projection(capability, "dispatch_invoke")?;
    Ok(state.portable_objects_by_handle.get(&object.raw()).cloned())
}

#[cfg(not(target_os = "windows"))]
fn projection_member_token_by_name(
    host: &StandardHostServices,
    object: &ObjectRef,
    member_name: &str,
) -> HalResult<Option<ComMemberToken>> {
    let Some(prog_id_name) = projection_prog_id_name(host, object)? else {
        return Ok(None);
    };
    let Some(identity) = resolve_typelib_identity_for_prog_id_name(&prog_id_name) else {
        return Ok(None);
    };
    let metadata = build_typelib_metadata(&identity);
    Ok(
        member_token_and_spec_from_typelib_metadata_name(&metadata, member_name)
            .map(|(token, _)| token),
    )
}

fn invoke_portable_dispatch(
    host: &StandardHostServices,
    request: &DynamicCallRequest,
) -> HalResult<Option<calcvba_runtime::RuntimeCallResult>> {
    #[cfg(not(windows))]
    if super::builtin_com::BuiltinObject::type_name(&request.object).is_some() {
        note_route(Route::PortableClass);
    }
    #[cfg(not(windows))]
    if let Some(value) = super::builtin_com::BuiltinObject::invoke(host, request)? {
        return Ok(Some(value));
    }
    let Some(dispatch) = portable_dispatch_for_object(host, &request.object)? else {
        return Ok(None);
    };
    note_route(Route::PortableClass);
    let capability = CapabilityId::ComActivationDispatch;
    let member_name = match &request.member {
        DynamicMemberSelector::Name(name) => name.as_str(),
        DynamicMemberSelector::TokenNamed { name, .. } => name.as_str(),
        DynamicMemberSelector::DefaultMember => "Item",
        DynamicMemberSelector::Token(token) => {
            return Err(HalError::adapter_fault(
                host.profile,
                capability,
                "dispatch_invoke",
                format!(
                    "COM-E-PORTABLE-MEMBER-NAME-MISSING: portable dispatch for token {token} requires member-name metadata"
                ),
            ));
        }
    };
    let result = dispatch
        .invoke_dynamic(member_name, request.call_kind_hint, &request.args)
        .map_err(|message| portable_dispatch_failure(host, message))?;
    match result {
        PortableTypedCallResult::Value(result) => Ok(Some(result)),
        PortableTypedCallResult::Object(object) => portable_object_result_variant(host, object)
            .map(calcvba_runtime::RuntimeCallResult::value)
            .map(Some),
    }
}

fn portable_dispatch_failure(host: &StandardHostServices, message: String) -> HalError {
    HalError::adapter_fault(
        host.profile,
        CapabilityId::ComActivationDispatch,
        "dispatch_invoke",
        format!("COM-E-PORTABLE-DISPATCH-FAILED: {message}"),
    )
}

fn portable_object_result_variant(
    host: &StandardHostServices,
    object_result: PortableObjectResult,
) -> HalResult<Variant> {
    let object = allocate_projection_object_instance_ref(
        host,
        object_result.prog_id.as_str(),
        Some(object_result.object),
    )?;
    #[cfg(target_os = "windows")]
    try_bind_projection_object_metadata(host, object.clone(), object_result.prog_id.as_str())?;
    Ok(Variant::from_object_ref(object))
}

#[cfg(target_os = "windows")]
fn try_bind_projection_object_metadata(
    host: &StandardHostServices,
    object: ObjectRef,
    prog_id_name: &str,
) -> HalResult<()> {
    host.com_bridge
        .bind_projection_object(object, prog_id_name)
        .map(|_| ())
        .map_err(|message| {
            HalError::adapter_fault(
                host.profile(),
                CapabilityId::ComActivationDispatch,
                "create_object",
                message,
            )
        })
}

/// VBA's coercion of an early-bound argument to its parameter's type, and of a ByRef value back
/// to the caller's variable.
#[cfg(target_os = "windows")]
fn argument_coercion(value: &Variant, vt: u16) -> Result<Variant, calcvba_com::call::ComFault> {
    calcvba_eval::arith::coerce_for_byref_target(value, vt).map_err(|error| {
        calcvba_com::call::ComFault {
            description: Some(error.message.into()),
            ..calcvba_com::call::ComFault::number(error.code)
        }
    })
}

/// A request-shaped call on a foreign object (its interface pointer), made through the one
/// Automation path ([`ComHal::invoke_object`]): each ByRef argument is a `VT_BYREF | VT_VARIANT`
/// reference to a cell holding its value, and that cell's value after the call is its write-back.
#[cfg(target_os = "windows")]
fn invoke_foreign_request<'a>(
    host: &StandardHostServices,
    object: &ObjectRef,
    member: calcvba_com::call::ComMember<'_>,
    kind: calcvba_com::call::ComCallKind,
    args: impl Iterator<Item = (Option<&'a Variant>, Option<&'a str>, Option<u32>)>,
) -> HalResult<(Variant, Vec<Option<Variant>>)> {
    use calcvba_com::call::{ComArg, ComArgValue};
    let args: Vec<_> = args.collect();
    // Arguments passed ByRef from one caller variable (the same slot) share one cell, so the callee
    // sees one storage location, as it does through COM (`Swap x, x`). `owner[i]` is the index of the
    // first argument with the same slot, or `i` itself.
    let owner: Vec<usize> = (0..args.len())
        .map(|index| {
            args[index].2.map_or(index, |slot| {
                args.iter()
                    .position(|(value, _, other)| value.is_some() && *other == Some(slot))
                    .filter(|first| args[index].0.is_some() && *first <= index)
                    .unwrap_or(index)
            })
        })
        .collect();
    let mut cells: Vec<Variant> = args
        .iter()
        .map(|(value, _, _)| value.map_or_else(Variant::empty, Variant::clone))
        .collect();
    // Every access to a cell until the call has returned goes through this pointer: the callee
    // writes to some of them.
    let base = cells.as_mut_ptr();
    let references: Vec<Option<Variant>> = args
        .iter()
        .enumerate()
        .map(|(index, (value, _, by_ref))| {
            (by_ref.is_some() && value.is_some()).then(|| {
                // SAFETY: the cell outlives the call and is not otherwise borrowed during it.
                unsafe { Variant::by_ref(0x0C, base.add(owner[index]).cast()) }
            })
        })
        .collect();
    let call_args: Vec<ComArg<'_>> = args
        .iter()
        .enumerate()
        .map(|(index, (value, name, _))| ComArg {
            value: match (value, &references[index]) {
                (None, _) => ComArgValue::Missing,
                (Some(_), Some(reference)) => ComArgValue::Reference(reference),
                // SAFETY: one of the cells, which no reference refers to.
                (Some(_), None) => ComArgValue::Value(unsafe { &*base.add(index) }),
            },
            name: *name,
        })
        .collect();
    let value = host.invoke_object(object, member, kind, &call_args)?;
    drop(call_args);
    let writebacks = references
        .iter()
        .enumerate()
        .map(|(index, reference)| reference.as_ref().map(|_| cells[owner[index]].clone()))
        .collect();
    Ok((value, writebacks))
}

#[cfg(target_os = "windows")]
fn dynamic_call_kind(kind: Option<calcvba_com::DynamicCallKind>) -> calcvba_com::call::ComCallKind {
    use calcvba_com::call::ComCallKind;
    match kind {
        None | Some(calcvba_com::DynamicCallKind::Method) => ComCallKind::Method,
        Some(calcvba_com::DynamicCallKind::PropertyGet) => ComCallKind::Get,
        Some(calcvba_com::DynamicCallKind::PropertyLet) => ComCallKind::Let,
        Some(calcvba_com::DynamicCallKind::PropertySet) => ComCallKind::Set,
    }
}

/// A dynamic request on a foreign object, through the one Automation path.
#[cfg(target_os = "windows")]
fn invoke_foreign_dynamic(
    host: &StandardHostServices,
    request: &DynamicCallRequest,
) -> HalResult<(Variant, Vec<Option<Variant>>)> {
    use calcvba_com::call::ComMember;
    let member = match &request.member {
        DynamicMemberSelector::Name(name) => ComMember::Name(name),
        DynamicMemberSelector::TokenNamed { name, .. } => ComMember::Name(name),
        DynamicMemberSelector::Token(token) => ComMember::Id(*token),
        DynamicMemberSelector::DefaultMember => ComMember::Id(0),
    };
    invoke_foreign_request(
        host,
        &request.object,
        member,
        dynamic_call_kind(request.call_kind_hint),
        request.args.iter().map(|arg| {
            (
                arg.value.as_ref().map(|value| value.variant()),
                arg.name.as_deref(),
                arg.by_ref.map(|slot| slot.id),
            )
        }),
    )
}

/// One reference to a COM object that a caller handed over: released unless something takes it,
/// so that a refusal costs the caller no object.
struct GivenDispatch(*mut core::ffi::c_void);

impl GivenDispatch {
    #[cfg(target_os = "windows")]
    fn take(self) -> *mut core::ffi::c_void {
        std::mem::ManuallyDrop::new(self).0
    }
}

impl Drop for GivenDispatch {
    fn drop(&mut self) {
        // Only Windows hands this host objects of others.
        #[cfg(target_os = "windows")]
        // SAFETY: the methods that make this take over one reference, which nobody took.
        unsafe {
            calcvba_com::release_dispatch(self.0.cast());
        }
        #[cfg(not(target_os = "windows"))]
        let _ = self.0;
    }
}

impl ComHal for StandardHostServices {
    fn invoke_object(
        &self,
        object: &ObjectRef,
        member: calcvba_com::call::ComMember<'_>,
        kind: calcvba_com::call::ComCallKind,
        args: &[calcvba_com::call::ComArg<'_>],
    ) -> HalResult<Variant> {
        // A foreign object that is its interface pointer: the one Automation path.
        #[cfg(target_os = "windows")]
        if !object.is_compat_object() {
            let capability = CapabilityId::ComActivationDispatch;
            if !self.policy.allow_com_activation {
                return Err(self.denied(capability, "invoke_object"));
            }
            let detail = match member {
                calcvba_com::call::ComMember::Name(name) => name,
                calcvba_com::call::ComMember::Id(_) => "DISPID",
            };
            authorize_host_operation(Capability::ComActivate, "com.dispatch", detail)?;
            let dispatch = calcvba_com::automation::Dispatch::of(object)
                .map_err(|fault| self.com_call_fault("invoke_object", fault))?;
            // SAFETY: the VM builds each reference for this call over live storage it does not
            // borrow across the call.
            let value = unsafe { dispatch.invoke(member, kind, args) }
                .map_err(|fault| self.com_call_fault("invoke_object", fault))?;
            // Counted like every successful IDispatch call (the transport counters).
            self.com_bridge.record_typed_dispatch_call();
            return Ok(value);
        }
        crate::traits::invoke_object_by_request(self, object, member, kind, args)
    }

    fn invoke_early_bound_object(
        &self,
        object: &ObjectRef,
        member: &calcvba_com::TypeLibMemberMetadata,
        args: &[calcvba_com::call::ComArg<'_>],
    ) -> HalResult<Variant> {
        // A foreign object: the compiler-bound member through its interface (design doc, 8b).
        #[cfg(target_os = "windows")]
        if !object.is_compat_object() {
            if !self.policy.allow_com_activation {
                return Err(self.denied(CapabilityId::ComActivationDispatch, "invoke_object"));
            }
            authorize_host_operation(Capability::ComActivate, "com.invoke", &member.name)?;
            // SAFETY: the VM builds each reference for this call over live storage it does not
            // borrow across the call.
            let (value, transport) = unsafe {
                calcvba_com::automation::early::invoke(object, member, args, &argument_coercion)
            }
            .map_err(|fault| self.com_call_fault("invoke_object", fault))?;
            match transport {
                calcvba_com::automation::early::EarlyTransport::Vtable => {
                    self.com_bridge.record_typed_vtable_call()
                }
                calcvba_com::automation::early::EarlyTransport::Dispatch => {
                    self.com_bridge.record_typed_dispatch_call()
                }
            }
            return Ok(value);
        }
        crate::traits::invoke_early_bound_object_by_request(self, object, member, args)
    }

    fn advise_events(
        &self,
        source: &ObjectRef,
        interface: &str,
        key: u64,
    ) -> HalResult<Box<dyn calcvba_com::call::ComEventConnection>> {
        #[cfg(target_os = "windows")]
        if !source.is_compat_object() {
            authorize_host_operation(Capability::ComActivate, "com.subscribe", interface)?;
            let connection = calcvba_com::automation::advise_events(source, interface, key)
                .map_err(|fault| self.com_call_fault("advise_events", fault))?;
            return Ok(Box::new(connection));
        }
        let _ = (interface, key);
        Err(self.com_call_fault("advise_events", calcvba_com::call::ComFault::number(459)))
    }

    fn object_enumerator(
        &self,
        object: &ObjectRef,
    ) -> HalResult<Box<dyn calcvba_com::call::ComEnumerator>> {
        #[cfg(target_os = "windows")]
        if !object.is_compat_object() {
            authorize_host_operation(Capability::ComActivate, "com.enumerate", "For Each")?;
            let enumerator = calcvba_com::automation::Enumerator::of(object)
                .map_err(|fault| self.com_call_fault("object_enumerator", fault))?;
            return Ok(Box::new(enumerator));
        }
        Ok(Box::new(SnapshotItems(
            self.enumerate_object(object.clone())?.into_iter(),
        )))
    }

    fn create_object_variant(&self, prog_id: Variant) -> HalResult<Variant> {
        let capability = CapabilityId::ComActivationDispatch;
        if !self.policy.allow_com_activation {
            return Err(self.denied(capability, "create_object"));
        }
        let prog_id_value = variant_to_vba_string(&prog_id).map_err(|detail| {
            HalError::adapter_fault(self.profile, capability, "create_object", detail)
        })?;
        let prog_id_text = prog_id_value.as_str();
        let prog_id_name = prog_id_text.as_str();
        let absent = || {
            HalError::adapter_fault(
                self.profile,
                capability,
                "create_object",
                "ActiveX component can't create object",
            )
            .with_host_error_code(429)
        };
        if self.policy.mac_dialect || prog_id_name.is_empty() || prog_id_name.trim() != prog_id_name
        {
            return Err(absent());
        }
        if let Some(projection) = &self.portable_objects
            && let Some(dispatch) = projection.create_object(prog_id_name)
        {
            note_route(Route::PortableClass);
            // Portable registry matched: return a synthetic object handle.
            // The handle base mirrors the existing fallback convention.
            let object = allocate_projection_object_ref(self, prog_id_name, Some(dispatch))?;
            #[cfg(target_os = "windows")]
            try_bind_projection_object_metadata(self, object.clone(), prog_id_name)?;
            return Ok(Variant::from_object_ref(object));
        }
        #[cfg(not(windows))]
        if let Some(value) = super::builtin_com::BuiltinObject::create(self, prog_id_name)? {
            note_route(Route::PortableClass);
            return Ok(value);
        }
        #[cfg(not(windows))]
        if self.policy.windows_faithful {
            return Err(absent());
        }
        if !self.supports(capability) {
            // A platform with no COM has no such class: VBA's error for that.
            return Err(self
                .unsupported(capability, "create_object")
                .with_host_error_code(429));
        }
        #[cfg(target_os = "windows")]
        if self.native_com_enabled() {
            note_route(Route::SystemCom);
            // An object the host supplied for this ProgID (a test fixture, a projected class).
            if let Some(object) = self
                .com_bridge
                .host_object_for_prog_id(prog_id_name)
                .map_err(|message| self.com_createobject_adapter_fault(message))?
            {
                return Ok(Variant::from_object_ref(object));
            }
            match self.activate_variant_object_for_prog_id_name(prog_id_name) {
                Ok(value) => {
                    return Ok(value);
                }
                Err(_err) if is_dispatch_fixture_prog_id_name(prog_id_name) => {
                    let object = allocate_projection_object_ref(self, prog_id_name, None)?;
                    try_bind_projection_object_metadata(self, object.clone(), prog_id_name)?;
                    return Ok(Variant::from_object_ref(object));
                }
                // Office installs MSForms, so a PC without it has no such class.
                Err(_err) if data_object::is_class(prog_id_name) => {}
                Err(err) => return Err(err),
            }
        }
        #[cfg(target_os = "windows")]
        if data_object::is_class(prog_id_name) {
            note_route(Route::PortableClass);
            return Ok(data_object::create(self.data_clipboard()));
        }
        if known_typelib_identity_for_prog_id_name(prog_id_name).is_none() {
            return Err(absent());
        }
        let object = allocate_projection_object_ref(self, prog_id_name, None)?;
        #[cfg(target_os = "windows")]
        try_bind_projection_object_metadata(self, object.clone(), prog_id_name)?;
        Ok(Variant::from_object_ref(object))
    }

    fn app_object_variant(&self, class: Variant) -> HalResult<Variant> {
        let capability = CapabilityId::ComActivationDispatch;
        let class = variant_to_vba_string(&class)
            .map_err(|detail| {
                HalError::adapter_fault(self.profile, capability, "app_object", detail)
            })?
            .as_str();
        // A portable host projects its objects by ProgID: the application object is the one
        // it makes for that class, once per session.
        if let Some(projection) = &self.portable_objects {
            let key = class.trim().to_ascii_uppercase();
            if let Some(existing) = self
                .projection_state
                .borrow()
                .portable_app_objects
                .get(&key)
            {
                return Ok(existing.clone());
            }
            if let Some(dispatch) = projection.create_object(class.trim()) {
                note_route(Route::PortableClass);
                let object = allocate_projection_object_ref(self, class.trim(), Some(dispatch))?;
                #[cfg(target_os = "windows")]
                try_bind_projection_object_metadata(self, object.clone(), class.trim())?;
                let value = Variant::from_object_ref(object);
                self.projection_state
                    .borrow_mut()
                    .portable_app_objects
                    .insert(key, value.clone());
                return Ok(value);
            }
        }
        #[cfg(target_os = "windows")]
        if self.native_com_enabled() {
            note_route(Route::SystemCom);
            self.ensure_thread_com_apartment("app_object")?;
            // A registered instance needs no permission; creating one is an activation.
            let create = self.policy.allow_com_activation
                && crate::traits::HostServices::permits_com_activation(self);
            return match self.com_bridge.app_object(&class, create) {
                Ok(Some(object)) => Ok(Variant::from_object_ref(object)),
                Ok(None) => Err(HalError::adapter_fault(
                    self.profile,
                    capability,
                    "app_object",
                    format!(
                        "com-createobject-not-found no instance of application object `{class}`"
                    ),
                )
                .with_host_error_code(429)),
                Err(message) => Err(self.com_createobject_adapter_fault(message)),
            };
        }
        Err(self.unsupported(capability, "app_object"))
    }

    unsafe fn register_app_object(
        &self,
        class: &str,
        dispatch: *mut core::ffi::c_void,
    ) -> HalResult<()> {
        let capability = CapabilityId::ComActivationDispatch;
        #[cfg(target_os = "windows")]
        if self.native_com_enabled() {
            self.ensure_thread_com_apartment("register_app_object")?;
            // SAFETY: forwarded: one retained IDispatch reference, taken over.
            return unsafe {
                self.com_bridge
                    .register_app_object(class, dispatch.cast::<RawIDispatch>())
            }
            .map_err(|message| {
                HalError::adapter_fault(self.profile, capability, "register_app_object", message)
            });
        }
        let _ = (class, dispatch);
        Err(self.unsupported(capability, "register_app_object"))
    }

    fn document_object_variant(&self, module: &str) -> HalResult<Option<Variant>> {
        #[cfg(target_os = "windows")]
        if self.native_com_enabled() {
            return self
                .com_bridge
                .document_object(module)
                .map(|object| object.map(Variant::from_object_ref))
                .map_err(|message| {
                    HalError::adapter_fault(
                        self.profile,
                        CapabilityId::ComActivationDispatch,
                        "document_object",
                        message,
                    )
                });
        }
        let Some(dispatch) = self
            .portable_objects
            .as_ref()
            .and_then(|projection| projection.create_document(module))
        else {
            return Ok(None);
        };
        let object = allocate_projection_object_instance_ref(self, module, Some(dispatch))?;
        Ok(Some(Variant::from_object_ref(object)))
    }

    unsafe fn register_document_object(
        &self,
        module: &str,
        dispatch: *mut core::ffi::c_void,
    ) -> HalResult<()> {
        let capability = CapabilityId::ComActivationDispatch;
        #[cfg(target_os = "windows")]
        if self.native_com_enabled() {
            self.ensure_thread_com_apartment("register_document_object")?;
            // SAFETY: forwarded: one retained IDispatch reference, taken over.
            return unsafe {
                self.com_bridge
                    .register_document_object(module, dispatch.cast::<RawIDispatch>())
            }
            .map_err(|message| {
                HalError::adapter_fault(
                    self.profile,
                    capability,
                    "register_document_object",
                    message,
                )
            });
        }
        let _ = (module, dispatch);
        Err(self.unsupported(capability, "register_document_object"))
    }

    fn get_object_variant(&self, pathname: Variant, class: Variant) -> HalResult<Variant> {
        let capability = CapabilityId::ComActivationDispatch;
        if !self.policy.allow_com_activation {
            return Err(self.denied(capability, "get_object"));
        }
        let class_name = com_optional_string(&class);
        // An omitted pathname is an `Empty`/`Null`/`Error` variant; a *present* one keeps its
        // string form — which may be "" (the new-instance mode, distinct from omitted).
        let pathname_present = !matches!(
            pathname.vtype(),
            VarType::Empty | VarType::Null | VarType::Error
        );
        let path_text = if pathname_present {
            Some(
                variant_to_vba_string(&pathname)
                    .map_err(|detail| {
                        HalError::adapter_fault(self.profile, capability, "get_object", detail)
                    })?
                    .as_str()
                    .to_string(),
            )
        } else {
            None
        };

        // A call with neither a class nor a non-empty pathname (`GetObject()` /
        // `GetObject("")`) is invalid in every mode — reject it identically across profiles,
        // BEFORE the native gate, so the diagnostic does not depend on whether native COM is
        // available.
        let pathname_absent_or_empty = path_text.as_deref().map(str::is_empty).unwrap_or(true);
        if class_name.is_none() && pathname_absent_or_empty {
            return Err(HalError::adapter_fault(
                self.profile,
                capability,
                "get_object",
                "GetObject requires a pathname or a class",
            ));
        }

        // `GetObject("", class)` returns a NEW instance of `class` — identical to
        // `CreateObject(class)`, and available in every mode (incl. the portable projection),
        // so handle it before the native-COM gate.
        if let (Some(path), Some(class)) = (path_text.as_deref(), class_name.as_deref())
            && path.is_empty()
        {
            return self.create_object_variant(Variant::from_string(class.to_string()));
        }

        // `GetObject("New:{...}")` makes a new object of a class.
        if let (Some(path), None) = (path_text.as_deref(), class_name.as_deref())
            && data_object::is_class(path)
        {
            return self.create_object_variant(pathname);
        }

        if !self.supports(capability) && !self.policy.windows_faithful {
            return Err(self
                .unsupported(capability, "get_object")
                .with_host_error_code(if pathname_absent_or_empty { 429 } else { 432 }));
        }

        #[cfg(target_os = "windows")]
        if self.native_com_enabled() {
            note_route(Route::SystemCom);
            self.ensure_thread_com_apartment("get_object")?;
            // The VBA Err.Number a failure surfaces depends on the shape: the
            // running-instance form is 429 ("can't create object"), the file form
            // is 432 ("file name or class name not found") — both live-verified.
            let (result, fail_num) = match (path_text.as_deref(), class_name.as_deref()) {
                // `GetObject(, class)` — the currently-running registered instance.
                (None, Some(class)) => (self.com_bridge.get_active_object(class), 429),
                // `GetObject(path[, class])` — bind to the object the file names.
                (Some(path), class_opt) if !path.is_empty() => {
                    (self.com_bridge.bind_file_object(path, class_opt), 432)
                }
                // The invalid shapes were already rejected above; defend the invariant.
                _ => {
                    unreachable!("GetObject invalid-arg shapes are rejected before the native gate")
                }
            };
            let object =
                result.map_err(|message| self.com_getobject_adapter_fault(message, fail_num))?;
            return Ok(Variant::from_object_ref(object));
        }

        // Non-native (deterministic/portable) or non-Windows: the running-instance and
        // file-bind modes have no headless equivalent, so decline honestly — surfacing the
        // same VBA Err.Number the live form would (432 for the file shape, else 429).
        let fail_num = if path_text.as_deref().is_some_and(|p| !p.is_empty()) {
            432
        } else {
            429
        };
        let _ = &class_name;
        Err(HalError::adapter_fault(
            self.profile,
            capability,
            "get_object",
            "GetObject cannot bind a running or file object without native COM",
        )
        .with_host_error_code(fail_num))
    }

    unsafe fn bind_native_dispatch_object_variant(
        &self,
        prog_id: &str,
        dispatch: *mut core::ffi::c_void,
    ) -> HalResult<Variant> {
        let capability = CapabilityId::ComActivationDispatch;
        let given = GivenDispatch(dispatch);
        if !self.supports(capability) {
            return Err(self.unsupported(capability, "bind_native_dispatch_object"));
        }
        if !self.policy.allow_com_activation {
            return Err(self.denied(capability, "bind_native_dispatch_object"));
        }
        #[cfg(target_os = "windows")]
        {
            if !self.native_com_enabled() {
                return Err(HalError::adapter_fault(
                    self.profile,
                    capability,
                    "bind_native_dispatch_object",
                    "native COM is disabled for this host profile",
                ));
            }
            self.ensure_thread_com_apartment("bind_native_dispatch_object")?;
            // SAFETY: this unsafe fn's trait contract (ComHal::
            // bind_native_dispatch_object_variant) obliges our caller to pass null or
            // an `IDispatch` pointer carrying one retained reference it owns; the
            // bridge takes ownership of that reference on success or failure, and
            // `ensure_thread_com_apartment` above initialized COM on this thread.
            let object = unsafe {
                self.com_bridge
                    .bind_host_dispatch_object(prog_id, given.take().cast::<RawIDispatch>())
            }
            .map_err(|message| {
                HalError::adapter_fault(
                    self.profile,
                    capability,
                    "bind_native_dispatch_object",
                    message,
                )
            })?;
            Ok(Variant::from_object_ref(object))
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = (prog_id, given);
            Err(self.unsupported(capability, "bind_native_dispatch_object"))
        }
    }

    fn retain_native_dispatch_object(
        &self,
        object: ObjectRef,
    ) -> HalResult<*mut core::ffi::c_void> {
        let capability = CapabilityId::ComActivationDispatch;
        let operation = "retain_native_dispatch_object";
        #[cfg(target_os = "windows")]
        if self.native_com_enabled() {
            self.ensure_thread_com_apartment(operation)?;
            let dispatch = self
                .com_bridge
                .resolve_native_dispatch_for_object(object)
                .map_err(|message| {
                    HalError::adapter_fault(self.profile, capability, operation, message)
                })?;
            // SAFETY: the bridge retains this live same-apartment object. The
            // caller receives a separate reference and cannot invalidate it.
            unsafe {
                calcvba_com::add_ref_dispatch(dispatch);
            }
            return Ok(dispatch.cast());
        }
        let _ = object;
        Err(self.unsupported(capability, operation))
    }

    unsafe fn bind_native_dispatch_value(
        &self,
        type_hint: &str,
        dispatch: *mut core::ffi::c_void,
    ) -> HalResult<Variant> {
        let capability = CapabilityId::ComActivationDispatch;
        let operation = "bind_native_dispatch_value";
        let given = GivenDispatch(dispatch);
        if !self.supports(capability) {
            return Err(self.unsupported(capability, operation));
        }
        if !self.policy.allow_com_activation {
            return Err(self.denied(capability, operation));
        }
        #[cfg(target_os = "windows")]
        if self.native_com_enabled() {
            self.ensure_thread_com_apartment(operation)?;
            // SAFETY: the caller transfers one same-apartment dispatch reference.
            return unsafe {
                self.com_bridge
                    .bind_native_dispatch_result(given.take().cast(), type_hint)
            }
            .map(Variant::from_object_ref)
            .map_err(|message| {
                HalError::adapter_fault(self.profile, capability, operation, message)
            });
        }
        let _ = (type_hint, given);
        Err(self.unsupported(capability, operation))
    }

    unsafe fn prepare_typed_object(
        &self,
        object: ObjectRef,
        members: &[crate::traits::TypeLibMemberMetadata],
    ) -> HalResult<calcvba_host_api::HostObject> {
        let capability = CapabilityId::ComActivationDispatch;
        if !self.supports(capability) {
            return Err(self.unsupported(capability, "prepare_typed_object"));
        }
        if !self.policy.allow_com_activation {
            return Err(self.denied(capability, "prepare_typed_object"));
        }
        #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
        if self.native_com_enabled() {
            self.ensure_thread_com_apartment("prepare_typed_object")?;
            // SAFETY: forward the caller's trusted exact descriptor contract;
            // the bridge additionally checks ownership, policy-independent ABI
            // bounds, IID support and proxy alignment before preparing slots.
            return unsafe { self.com_bridge.prepare_typed_object(object, members) }.map_err(
                |message| {
                    HalError::adapter_fault(
                        self.profile,
                        capability,
                        "prepare_typed_object",
                        message,
                    )
                },
            );
        }
        let _ = (object, members);
        Err(self.unsupported(capability, "prepare_typed_object"))
    }

    unsafe fn prepare_typed_object_with_interfaces(
        &self,
        object: ObjectRef,
        members: &[crate::traits::TypeLibMemberMetadata],
        interfaces: &[calcvba_com::TypeLibInterfaceMetadata],
    ) -> HalResult<calcvba_host_api::HostObject> {
        let capability = CapabilityId::ComActivationDispatch;
        let operation = "prepare_typed_object_with_interfaces";
        if !self.supports(capability) {
            return Err(self.unsupported(capability, operation));
        }
        if !self.policy.allow_com_activation {
            return Err(self.denied(capability, operation));
        }
        #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
        if self.native_com_enabled() {
            self.ensure_thread_com_apartment(operation)?;
            // SAFETY: forward the caller's exact trusted descriptor contract;
            // the bridge validates ownership, slot bounds, QI and proxy alignment.
            return unsafe {
                self.com_bridge
                    .prepare_typed_object_with_interfaces(object, members, interfaces)
            }
            .map_err(|message| {
                HalError::adapter_fault(self.profile, capability, operation, message)
            });
        }
        let _ = (object, members, interfaces);
        Err(self.unsupported(capability, operation))
    }

    fn prepare_dynamic_object(&self, object: ObjectRef) -> HalResult<calcvba_host_api::HostObject> {
        let capability = CapabilityId::ComActivationDispatch;
        let operation = "prepare_dynamic_object";
        // An object of this process that answers for itself needs no native view.
        if let Some(own) = crate::host_objects::answering(&object) {
            return Ok(own);
        }
        if !self.supports(capability) {
            return Err(self.unsupported(capability, operation));
        }
        if !self.policy.allow_com_activation {
            return Err(self.denied(capability, operation));
        }
        #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
        if self.native_com_enabled() {
            self.ensure_thread_com_apartment(operation)?;
            return self
                .com_bridge
                .prepare_dynamic_object(object)
                .map_err(|message| {
                    HalError::adapter_fault(self.profile, capability, operation, message)
                });
        }
        let _ = object;
        Err(self.unsupported(capability, operation))
    }
    unsafe fn prepare_typed_object_with_locale(
        &self,
        object: ObjectRef,
        members: &[crate::traits::TypeLibMemberMetadata],
        interfaces: &[calcvba_com::TypeLibInterfaceMetadata],
        locale_id: u32,
    ) -> HalResult<calcvba_host_api::HostObject> {
        let capability = CapabilityId::ComActivationDispatch;
        let operation = "prepare_typed_object_with_locale";
        if !self.supports(capability) {
            return Err(self.unsupported(capability, operation));
        }
        if !self.policy.allow_com_activation {
            return Err(self.denied(capability, operation));
        }
        #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
        if self.native_com_enabled() {
            self.ensure_thread_com_apartment(operation)?;
            // SAFETY: forward the caller's exact trusted descriptor contract;
            // the bridge validates ownership, slot bounds, QI and proxy alignment.
            return unsafe {
                self.com_bridge.prepare_typed_object_with_locale(
                    object,
                    members,
                    interfaces,
                    Some(locale_id),
                )
            }
            .map_err(|message| {
                HalError::adapter_fault(self.profile, capability, operation, message)
            });
        }
        let _ = (object, members, interfaces, locale_id);
        Err(self.unsupported(capability, operation))
    }

    fn release_object_variant(&self, object: ObjectRef) -> HalResult<Variant> {
        let capability = CapabilityId::ComActivationDispatch;
        if !self.supports(capability) {
            return Err(self.unsupported(capability, "release_object"));
        }
        if !self.policy.allow_com_activation {
            return Err(self.denied(capability, "release_object"));
        }
        let removed_projection = release_projection_object_ref(self, &object)?;
        let object_raw = object.raw();
        if !self.native_com_enabled() {
            return Ok(Variant::from_i32(
                if removed_projection || object_raw != 0 {
                    1
                } else {
                    0
                },
            ));
        }
        self.ensure_thread_com_apartment("release_object")?;
        #[cfg(target_os = "windows")]
        {
            // SAFETY: `ensure_thread_com_apartment` succeeded above, satisfying
            // release_object's contract that this thread is COM-initialized for the
            // native connection-point transport teardown the release path performs;
            // the bindings map owns the one retained dispatch reference being dropped.
            let released =
                unsafe { self.com_bridge.release_object(object.clone()) }.map_err(|message| {
                    HalError::adapter_fault(self.profile, capability, "release_object", message)
                })?;
            if super::com_event_trace_enabled() {
                eprintln!(
                    "[calcvba-hal][com-event] release-object object={} removed_callbacks={}",
                    object_raw,
                    released.stale_callbacks.len()
                );
            }
            Ok(Variant::from_i32(1))
        }
        #[cfg(not(target_os = "windows"))]
        unreachable!("native COM is not available on this platform")
    }

    fn describe_object(&self, object: ObjectRef) -> HalResult<Option<ComObjectDescriptor>> {
        let capability = CapabilityId::ComActivationDispatch;
        if !self.supports(capability) {
            return Err(self.unsupported(capability, "describe_object"));
        }
        if !self.policy.allow_com_activation {
            return Err(self.denied(capability, "describe_object"));
        }
        #[cfg(target_os = "windows")]
        {
            let descriptor =
                self.com_bridge
                    .describe_object(object.clone())
                    .map_err(|message| {
                        HalError::adapter_fault(
                            self.profile,
                            capability,
                            "describe_object",
                            message,
                        )
                    })?;
            if descriptor.is_some() || self.native_com_enabled() {
                return Ok(descriptor);
            }
        }
        let descriptor = if object.is_nothing_placeholder() || !object.is_compat_object() {
            None
        } else if let Some(prog_id_name) = projection_prog_id_name(self, &object)? {
            Some(ComObjectDescriptor {
                object: object.clone(),
                prog_id_name,
                transport: ComObjectTransportKind::Projection,
                supports_events: false,
                known_member_tokens: Vec::new(),
                known_event_tokens: Vec::new(),
                default_member_token: None,
                default_member_name: None,
                typelib_cache_key: None,
            })
        } else {
            Some(ComObjectDescriptor {
                object: object.clone(),
                prog_id_name: projection_prog_id_name(self, &object)
                    .ok()
                    .flatten()
                    .unwrap_or_else(|| format!("projection:{}", object.raw())),
                transport: ComObjectTransportKind::Projection,
                supports_events: false,
                known_member_tokens: Vec::new(),
                known_event_tokens: Vec::new(),
                default_member_token: None,
                default_member_name: None,
                typelib_cache_key: None,
            })
        };
        Ok(descriptor)
    }

    fn enumerate_object(&self, object: ObjectRef) -> HalResult<Vec<Variant>> {
        let capability = CapabilityId::ComActivationDispatch;
        // A portable class's collection, as for its TypeName.
        #[cfg(not(windows))]
        if self.policy.allow_com_activation
            && let Some(items) = super::builtin_com::BuiltinObject::enumerate(self, &object)?
        {
            note_route(Route::PortableClass);
            return Ok(items);
        }
        if !self.supports(capability) {
            return Err(self.unsupported(capability, "enumerate_object"));
        }
        if !self.policy.allow_com_activation {
            return Err(self.denied(capability, "enumerate_object"));
        }
        if let Some(items) =
            portable_dispatch_for_object(self, &object)?.and_then(|dispatch| dispatch.enumerate())
        {
            return items
                .map_err(|message| portable_dispatch_failure(self, message))?
                .into_iter()
                .map(|item| match item {
                    PortableTypedCallResult::Value(result) => {
                        Ok(result.value.unwrap_or_else(Variant::empty))
                    }
                    PortableTypedCallResult::Object(object) => {
                        portable_object_result_variant(self, object)
                    }
                })
                .collect();
        }
        if !self.native_com_enabled() {
            // No real COM transport: surface a normal host/COM enumeration fault.
            return Err(HalError::adapter_fault(
                self.profile,
                capability,
                "enumerate_object",
                "COM-E-ENUM-PATH-UNSUPPORTED: COM collection enumeration requires host-backed Windows native mode",
            ));
        }
        self.ensure_thread_com_apartment("enumerate_object")?;
        #[cfg(target_os = "windows")]
        {
            let prog_id_hint = self
                .com_bridge
                .describe_object(object.clone())
                .ok()
                .flatten()
                .map(|descriptor| descriptor.prog_id_name)
                .unwrap_or_default();
            // SAFETY: `ensure_thread_com_apartment` succeeded above, so this thread is
            // COM-initialized as the enumerate path requires; the bridge resolves
            // `object` against its bindings map, whose one retained `IDispatch`
            // reference keeps the pointer live for the DISPID_NEWENUM invoke and the
            // IEnumVARIANT drive.
            let elements = unsafe {
                calcvba_com::enumerate_object_with_shared_state(
                    object,
                    &prog_id_hint,
                    self.com_bridge.shared_state(),
                )
            }
            .map_err(|message| {
                HalError::adapter_fault(self.profile, capability, "enumerate_object", message)
            })?;
            Ok(elements)
        }
        #[cfg(not(target_os = "windows"))]
        unreachable!("native COM is not available on this platform")
    }

    fn object_default_value(&self, object: ObjectRef) -> HalResult<Option<Variant>> {
        let capability = CapabilityId::ComActivationDispatch;
        if !self.supports(capability) || !self.policy.allow_com_activation {
            return Ok(None);
        }
        #[cfg(target_os = "windows")]
        if self.native_com_enabled() {
            // HostObject tables provide their own ABI and do not expose IDispatch metadata.
            if calcvba_host_api::HostObject::from_object_ref(&object).is_some() {
                return Ok(None);
            }
            self.ensure_thread_com_apartment("object_default_value")?;
            let Ok(dispatch) = self
                .com_bridge
                .resolve_native_dispatch_for_object(object.clone())
            else {
                return Ok(None);
            };
            // SAFETY: the bridge retains this dispatch on the current COM apartment.
            let kind = unsafe { calcvba_com::try_live_object_default_vartype(dispatch) }
                .map_err(|message| self.com_dispatch_adapter_fault(message))?;
            if kind == Some(12) {
                return self
                    .dispatch_invoke_dynamic_variant(&calcvba_com::DynamicCallRequest {
                        object,
                        member: calcvba_com::DynamicMemberSelector::DefaultMember,
                        args: Vec::new(),
                        call_kind_hint: Some(calcvba_com::DynamicCallKind::PropertyGet),
                    })
                    .map(Some);
            }
            return Ok(kind
                .and_then(calcvba_runtime::VarType::from_u16)
                .map(Variant::zeroed));
        }
        let _ = object;
        Ok(None)
    }

    fn object_type_name(&self, object: ObjectRef) -> HalResult<Option<String>> {
        let capability = CapabilityId::ComActivationDispatch;
        #[cfg(not(windows))]
        if self.policy.allow_com_activation
            && let Some(name) = super::builtin_com::BuiltinObject::type_name(&object)
        {
            return Ok(Some(name.into()));
        }
        if !self.supports(capability) || !self.policy.allow_com_activation {
            // No COM access: caller keeps the generic "Object".
            return Ok(None);
        }
        #[cfg(target_os = "windows")]
        if self.native_com_enabled() {
            if calcvba_host_api::HostObject::from_object_ref(&object).is_some() {
                return Ok(None);
            }
            self.ensure_thread_com_apartment("object_type_name")?;
            return self
                .com_bridge
                .object_type_name(object)
                .map_err(|message| self.com_dispatch_adapter_fault(message));
        }
        // Projection/deterministic path: report the ProgID's trailing segment when
        // one is registered (e.g. a fixture object), else None.
        let prog_id_name = projection_prog_id_name(self, &object)?;
        Ok(prog_id_name.and_then(|name| {
            name.rsplit('.')
                .next()
                .filter(|segment| !segment.is_empty())
                .map(str::to_string)
        }))
    }

    fn dispatch_invoke_variant(&self, request: &ComInvokeRequest) -> HalResult<Variant> {
        #[cfg(target_os = "windows")]
        if !request.object.is_compat_object() {
            if !self.policy.allow_com_activation {
                return Err(self.denied(CapabilityId::ComActivationDispatch, "dispatch_invoke"));
            }
            let kind = match request.invoke_kind_hint {
                Some(calcvba_com::ComInvokeKind::PropertyGet) => {
                    calcvba_com::DynamicCallKind::PropertyGet
                }
                Some(calcvba_com::ComInvokeKind::PropertyPut) => {
                    calcvba_com::DynamicCallKind::PropertyLet
                }
                Some(calcvba_com::ComInvokeKind::PropertyPutRef) => {
                    calcvba_com::DynamicCallKind::PropertySet
                }
                _ => calcvba_com::DynamicCallKind::Method,
            };
            return invoke_foreign_request(
                self,
                &request.object,
                calcvba_com::call::ComMember::Id(request.member.raw()),
                dynamic_call_kind(Some(kind)),
                request.args.iter().map(|arg| {
                    (
                        arg.value.as_ref().map(|value| value.variant()),
                        arg.name.as_deref(),
                        None,
                    )
                }),
            )
            .map(|(value, _)| value);
        }
        let object = request.object.raw();
        let member = request.member.raw();
        let args = request.args.as_slice();
        let positional_values = com_legacy_runtime_arg_values(args);
        let capability = CapabilityId::ComActivationDispatch;
        if !self.supports(capability) {
            return Err(self.unsupported(capability, "dispatch_invoke"));
        }
        if !self.policy.allow_com_activation {
            return Err(self.denied(capability, "dispatch_invoke"));
        }
        #[cfg(target_os = "windows")]
        if self.native_com_enabled() {
            match self.com_bridge.dispatch_invoke_variant(
                request,
                self.policy.com_invocation_strategy == ComInvocationStrategy::PreferVtable,
            ) {
                Ok(Some(value)) => {
                    return Ok(value);
                }
                Ok(None) => {}
                Err(WindowsComBridgeDispatchError::Message(message)) => {
                    return Err(self.com_dispatch_adapter_fault(message));
                }
                Err(WindowsComBridgeDispatchError::InvokeFailure(failure)) => {
                    return Err(self.com_dispatch_invoke_fault(failure));
                }
            }
        }
        let positional_values = positional_values.ok_or_else(|| {
            HalError::adapter_fault(
                self.profile,
                capability,
                "dispatch_invoke",
                "COM-E-VALUE-TRANSPORT-UNSUPPORTED: fallback dispatch lane requires legacy runtime-token arguments",
            )
        })?;
        if args.is_empty() {
            match member {
                // Preserve the controlled imported RaiseException lane on the deterministic
                // projection path so host-returned CreateObject fallback handles can surface
                // the same bounded adapter fault instead of silently collapsing into success.
                17 => {
                    return Err(self.controlled_dispatch_exception_fault(member));
                }
                // Preserve the controlled self-object lane on the deterministic projection
                // path by returning the already bound object identity rather than inventing
                // another raw handle that carries no metadata.
                23 | 24 => {
                    return Ok(Variant::from_object_ref(ObjectRef::from_compat_identity(
                        object,
                    )));
                }
                _ => {}
            }
        }
        Ok(Variant::from_i32(
            positional_values
                .iter()
                .fold(object.saturating_add(member), |acc, arg| {
                    acc.saturating_add(*arg)
                }),
        ))
    }

    fn dispatch_invoke_dynamic_variant(&self, request: &DynamicCallRequest) -> HalResult<Variant> {
        let capability = CapabilityId::ComActivationDispatch;
        if !self.policy.allow_com_activation {
            return Err(self.denied(capability, "dispatch_invoke"));
        }
        #[cfg(target_os = "windows")]
        if !request.object.is_compat_object() {
            return invoke_foreign_dynamic(self, request).map(|(value, _)| value);
        }
        if let Some(value) = invoke_portable_dispatch(self, request)? {
            return Ok(value.value.unwrap_or_else(Variant::empty));
        }
        if !self.supports(capability) {
            return Err(self.unsupported(capability, "dispatch_invoke"));
        }
        #[cfg(target_os = "windows")]
        if self.native_com_enabled() {
            match self.com_bridge.dispatch_invoke_dynamic_variant(
                request,
                self.policy.com_invocation_strategy == ComInvocationStrategy::PreferVtable,
            ) {
                Ok(Some(value)) => {
                    return Ok(value);
                }
                Ok(None) => {}
                Err(WindowsComBridgeDispatchError::Message(message)) => {
                    return Err(self.com_dispatch_adapter_fault(message));
                }
                Err(WindowsComBridgeDispatchError::InvokeFailure(failure)) => {
                    return Err(self.com_dispatch_invoke_fault(failure));
                }
            }
        }
        let lowered = match &request.member {
            DynamicMemberSelector::Name(name) => {
                #[cfg(target_os = "windows")]
                {
                    if let Some(descriptor) = self
                        .com_bridge
                        .describe_object(request.object.clone())
                        .map_err(|message| self.com_dispatch_adapter_fault(message))?
                        && let Some((member_token, _)) = self
                            .com_bridge
                            .known_member_spec_for_prog_id_name_by_name(
                                &descriptor.prog_id_name,
                                name,
                            )
                            .map_err(|message| self.com_dispatch_adapter_fault(message))?
                    {
                        ComInvokeRequest {
                            object: request.object.clone(),
                            member: member_token,
                            args: request.args.clone().into_iter().map(Into::into).collect(),
                            invoke_kind_hint: request.call_kind_hint.map(Into::into),
                        }
                    } else {
                        return Err(dynamic_member_name_unresolved(self.profile, name));
                    }
                }
                #[cfg(not(target_os = "windows"))]
                {
                    if let Some(member_token) =
                        projection_member_token_by_name(self, &request.object, name)?
                    {
                        ComInvokeRequest {
                            object: request.object.clone(),
                            member: member_token,
                            args: request.args.clone().into_iter().map(Into::into).collect(),
                            invoke_kind_hint: request.call_kind_hint.map(Into::into),
                        }
                    } else {
                        return Err(dynamic_member_name_unresolved(self.profile, name));
                    }
                }
            }
            DynamicMemberSelector::Token(_)
            | DynamicMemberSelector::TokenNamed { .. }
            | DynamicMemberSelector::DefaultMember => {
                request.try_into_com_invoke_request().map_err(|detail| {
                    HalError::adapter_fault(
                        self.profile,
                        capability,
                        "dispatch_invoke",
                        format!("dynamic call request cannot lower to COM invoke: {detail}"),
                    )
                })?
            }
        };
        self.dispatch_invoke_variant(&lowered)
    }

    fn dispatch_invoke_dynamic_variant_with_writebacks(
        &self,
        request: &DynamicCallRequest,
    ) -> HalResult<(Variant, Vec<Option<Variant>>)> {
        let capability = CapabilityId::ComActivationDispatch;
        if !self.policy.allow_com_activation {
            return Err(self.denied(capability, "dispatch_invoke"));
        }
        #[cfg(target_os = "windows")]
        if !request.object.is_compat_object() {
            return invoke_foreign_dynamic(self, request);
        }
        if let Some(result) = invoke_portable_dispatch(self, request)? {
            let mut writebacks = vec![None; request.args.len()];
            for writeback in result.writebacks {
                let mut found = false;
                for (index, argument) in request.args.iter().enumerate() {
                    if argument.by_ref == Some(writeback.slot) {
                        writebacks[index] = Some(writeback.value.clone());
                        found = true;
                    }
                }
                if !found {
                    return Err(portable_dispatch_failure(
                        self,
                        format!(
                            "writeback slot {} is not a caller ByRef argument",
                            writeback.slot.id
                        ),
                    ));
                }
            }
            return Ok((result.value.unwrap_or_else(Variant::empty), writebacks));
        }
        let has_byref_args = request.args.iter().any(|arg| arg.by_ref.is_some());
        if !has_byref_args {
            return Ok((self.dispatch_invoke_dynamic_variant(request)?, Vec::new()));
        }
        if !self.supports(capability) {
            return Err(self.unsupported(capability, "dispatch_invoke"));
        }

        #[cfg(target_os = "windows")]
        if self.native_com_enabled() {
            let lowered = match &request.member {
                DynamicMemberSelector::Name(name) => {
                    if let Some(descriptor) = self
                        .com_bridge
                        .describe_object(request.object.clone())
                        .map_err(|message| self.com_dispatch_adapter_fault(message))?
                        && let Some((member_token, _)) = self
                            .com_bridge
                            .known_member_spec_for_prog_id_name_by_name(
                                &descriptor.prog_id_name,
                                name,
                            )
                            .map_err(|message| self.com_dispatch_adapter_fault(message))?
                    {
                        ComInvokeRequest {
                            object: request.object.clone(),
                            member: member_token,
                            args: request.args.clone().into_iter().map(Into::into).collect(),
                            invoke_kind_hint: request.call_kind_hint.map(Into::into),
                        }
                    } else {
                        return Err(dynamic_member_name_unresolved(self.profile, name));
                    }
                }
                DynamicMemberSelector::Token(_)
                | DynamicMemberSelector::TokenNamed { .. }
                | DynamicMemberSelector::DefaultMember => {
                    request.try_into_com_invoke_request().map_err(|detail| {
                        HalError::adapter_fault(
                            self.profile,
                            capability,
                            "dispatch_invoke",
                            format!("dynamic call request cannot lower to COM invoke: {detail}"),
                        )
                    })?
                }
            };
            match self.com_bridge.dispatch_invoke_call_result(
                &lowered,
                self.policy.com_invocation_strategy == ComInvocationStrategy::PreferVtable,
            ) {
                Ok(Some(result)) => {
                    let mut writebacks = vec![None; request.args.len()];
                    for writeback in result.writebacks {
                        let index = writeback.slot.id as usize;
                        let Some(slot) = writebacks.get_mut(index) else {
                            return Err(HalError::adapter_fault(
                                self.profile,
                                capability,
                                "dispatch_invoke",
                                format!(
                                    "COM-E-BYREF-WRITEBACK-SLOT-RANGE: runtime writeback slot {} exceeds argument count {}",
                                    writeback.slot.id,
                                    request.args.len()
                                ),
                            ));
                        };
                        *slot = Some(writeback.value);
                    }
                    return Ok((result.value.unwrap_or_else(Variant::empty), writebacks));
                }
                Ok(None) => {}
                Err(WindowsComBridgeDispatchError::Message(message)) => {
                    return Err(self.com_dispatch_adapter_fault(message));
                }
                Err(WindowsComBridgeDispatchError::InvokeFailure(failure)) => {
                    return Err(self.com_dispatch_invoke_fault(failure));
                }
            }
        }

        Err(HalError::adapter_fault(
            self.profile,
            capability,
            "dispatch_invoke",
            "COM-E-BYREF-WRITEBACK-UNSUPPORTED: dynamic COM ByRef calls require a writeback-capable native COM dispatch path",
        ))
    }

    fn invoke_early_bound(
        &self,
        object: ObjectRef,
        member: &crate::traits::TypeLibMemberMetadata,
        args: &[calcvba_com::DynamicCallArg],
    ) -> HalResult<calcvba_runtime::RuntimeCallResult> {
        let capability = CapabilityId::ComActivationDispatch;
        if !self.policy.allow_com_activation {
            return Err(self.denied(capability, "invoke_early_bound"));
        }
        if let Some(dispatch) = portable_dispatch_for_object(self, &object)? {
            let result = dispatch
                .invoke_early_bound(member, args)
                .map_err(|message| {
                    HalError::adapter_fault(
                        self.profile,
                        capability,
                        "invoke_early_bound",
                        format!("COM-E-PORTABLE-EARLY-FAILED: {message}"),
                    )
                })?;
            return match result {
                PortableTypedCallResult::Value(result) => Ok(result),
                PortableTypedCallResult::Object(object) => {
                    portable_object_result_variant(self, object)
                        .map(calcvba_runtime::RuntimeCallResult::value)
                }
            };
        }
        if !self.supports(capability) {
            return Err(self.unsupported(capability, "invoke_early_bound"));
        }
        #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
        if self.native_com_enabled() {
            self.ensure_thread_com_apartment("invoke_early_bound")?;
            return self
                .com_bridge
                .invoke_early_bound(object, member, args)
                .map_err(|error| match error {
                    WindowsComBridgeDispatchError::Message(message) => {
                        self.com_dispatch_adapter_fault(message)
                    }
                    WindowsComBridgeDispatchError::InvokeFailure(failure) => {
                        self.com_dispatch_invoke_fault(failure)
                    }
                });
        }
        #[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
        let _ = (object, member, args);
        Err(self.unsupported(capability, "invoke_early_bound"))
    }

    fn subscribe_event(
        &self,
        object: ObjectRef,
        event: ComMemberToken,
    ) -> HalResult<ComSubscriptionToken> {
        let capability = CapabilityId::ComActivationDispatch;
        if !self.supports(capability) {
            return Err(self.unsupported(capability, "subscribe_event"));
        }
        if !self.policy.allow_com_activation {
            return Err(self.denied(capability, "subscribe_event"));
        }
        if !self.native_com_enabled() {
            return Err(HalError::adapter_fault(
                self.profile,
                capability,
                "subscribe_event",
                "COM-E-EVENT-PATH-UNSUPPORTED: native COM event subscription requires host-backed Windows native mode",
            ));
        }
        self.ensure_thread_com_apartment("subscribe_event")?;
        #[cfg(target_os = "windows")]
        {
            // SAFETY: `ensure_thread_com_apartment` succeeded above, so this thread is
            // COM-initialized as subscribe_event requires; the bridge resolves `object`
            // against its own bindings map (erroring on stale tokens), so any native
            // connection-point Advise runs on a dispatch reference that map still
            // retains for the duration of the call.
            let (subscription, transport, expected_arity) =
                unsafe { self.com_bridge.subscribe_event(object.clone(), event) }.map_err(
                    |message| {
                        HalError::adapter_fault(
                            self.profile,
                            capability,
                            "subscribe_event",
                            message,
                        )
                    },
                )?;
            if super::com_event_trace_enabled() {
                eprintln!(
                    "[calcvba-hal][com-event] subscribe object={} event={} subscription={} transport={} arity={}",
                    object.raw(),
                    event.raw(),
                    subscription.raw(),
                    transport.kind_label(),
                    expected_arity
                );
            }
            Ok(subscription)
        }
        #[cfg(not(target_os = "windows"))]
        unreachable!("native COM is not available on this platform")
    }

    fn unsubscribe_event_variant(&self, subscription: ComSubscriptionToken) -> HalResult<Variant> {
        let capability = CapabilityId::ComActivationDispatch;
        if !self.supports(capability) {
            return Err(self.unsupported(capability, "unsubscribe_event"));
        }
        if !self.policy.allow_com_activation {
            return Err(self.denied(capability, "unsubscribe_event"));
        }
        if !self.native_com_enabled() {
            return Err(HalError::adapter_fault(
                self.profile,
                capability,
                "unsubscribe_event",
                "COM-E-EVENT-PATH-UNSUPPORTED: native COM event subscription requires host-backed Windows native mode",
            ));
        }
        self.ensure_thread_com_apartment("unsubscribe_event")?;
        #[cfg(target_os = "windows")]
        {
            // SAFETY: `ensure_thread_com_apartment` succeeded above, so this thread is
            // COM-initialized as unsubscribe_event requires; the bridge resolves
            // `subscription` in its own subscription table (erroring on stale tokens),
            // so the Unadvise teardown only touches a transport the bridge still owns.
            unsafe { self.com_bridge.unsubscribe_event(subscription) }.map_err(|message| {
                HalError::adapter_fault(self.profile, capability, "unsubscribe_event", message)
            })?;
            Ok(Variant::from_i32(1))
        }
        #[cfg(not(target_os = "windows"))]
        unreachable!("native COM is not available on this platform")
    }

    fn poll_event_callback(&self) -> HalResult<Option<ComCallbackPayload>> {
        let capability = CapabilityId::ComActivationDispatch;
        if !self.supports(capability) {
            return Err(self.unsupported(capability, "poll_event_callback"));
        }
        if !self.policy.allow_com_activation {
            return Err(self.denied(capability, "poll_event_callback"));
        }
        if !self.native_com_enabled() {
            return Ok(None);
        }
        #[cfg(target_os = "windows")]
        {
            self.com_bridge.poll_event_callback().map_err(|message| {
                HalError::adapter_fault(self.profile, capability, "poll_event_callback", message)
            })
        }
        #[cfg(not(target_os = "windows"))]
        unreachable!("native COM is not available on this platform")
    }

    fn event_callback_subscription(
        &self,
        callback: ComCallbackToken,
    ) -> HalResult<ComSubscriptionToken> {
        let capability = CapabilityId::ComActivationDispatch;
        if !self.supports(capability) {
            return Err(self.unsupported(capability, "event_callback_subscription"));
        }
        if !self.policy.allow_com_activation {
            return Err(self.denied(capability, "event_callback_subscription"));
        }
        if !self.native_com_enabled() {
            return Err(HalError::adapter_fault(
                self.profile,
                capability,
                "event_callback_subscription",
                "COM-E-EVENT-PATH-UNSUPPORTED: native COM event callback lookup requires host-backed Windows native mode",
            ));
        }
        #[cfg(target_os = "windows")]
        {
            self.com_bridge
                .event_callback_subscription(callback)
                .map_err(|message| {
                    HalError::adapter_fault(
                        self.profile,
                        capability,
                        "event_callback_subscription",
                        message,
                    )
                })
        }
        #[cfg(not(target_os = "windows"))]
        unreachable!("native COM is not available on this platform")
    }

    fn event_callback_arity(&self, callback: ComCallbackToken) -> HalResult<usize> {
        let capability = CapabilityId::ComActivationDispatch;
        if !self.supports(capability) {
            return Err(self.unsupported(capability, "event_callback_arity"));
        }
        if !self.policy.allow_com_activation {
            return Err(self.denied(capability, "event_callback_arity"));
        }
        if !self.native_com_enabled() {
            return Err(HalError::adapter_fault(
                self.profile,
                capability,
                "event_callback_arity",
                "COM-E-EVENT-PATH-UNSUPPORTED: native COM event callback lookup requires host-backed Windows native mode",
            ));
        }
        #[cfg(target_os = "windows")]
        {
            self.com_bridge
                .event_callback_arity(callback)
                .map_err(|message| {
                    HalError::adapter_fault(
                        self.profile,
                        capability,
                        "event_callback_arity",
                        message,
                    )
                })
        }
        #[cfg(not(target_os = "windows"))]
        unreachable!("native COM is not available on this platform")
    }

    fn event_callback_variant(
        &self,
        callback: ComCallbackToken,
        index: usize,
    ) -> HalResult<calcvba_runtime::Variant> {
        let capability = CapabilityId::ComActivationDispatch;
        if !self.supports(capability) {
            return Err(self.unsupported(capability, "event_callback_variant"));
        }
        if !self.policy.allow_com_activation {
            return Err(self.denied(capability, "event_callback_variant"));
        }
        if !self.native_com_enabled() {
            return Err(HalError::adapter_fault(
                self.profile,
                capability,
                "event_callback_variant",
                "COM-E-EVENT-PATH-UNSUPPORTED: native COM event callback lookup requires host-backed Windows native mode",
            ));
        }
        #[cfg(target_os = "windows")]
        {
            self.com_bridge
                .event_callback_variant(callback, index)
                .map_err(|message| {
                    HalError::adapter_fault(
                        self.profile,
                        capability,
                        "event_callback_variant",
                        message,
                    )
                })
        }
        #[cfg(not(target_os = "windows"))]
        unreachable!("native COM is not available on this platform")
    }

    fn release_event_callback_variant(&self, callback: ComCallbackToken) -> HalResult<Variant> {
        let capability = CapabilityId::ComActivationDispatch;
        if !self.supports(capability) {
            return Err(self.unsupported(capability, "release_event_callback"));
        }
        if !self.policy.allow_com_activation {
            return Err(self.denied(capability, "release_event_callback"));
        }
        if !self.native_com_enabled() {
            return Err(HalError::adapter_fault(
                self.profile,
                capability,
                "release_event_callback",
                "COM-E-EVENT-PATH-UNSUPPORTED: native COM event callback release requires host-backed Windows native mode",
            ));
        }
        #[cfg(target_os = "windows")]
        {
            self.com_bridge
                .release_event_callback(callback)
                .map_err(|message| {
                    HalError::adapter_fault(
                        self.profile,
                        capability,
                        "release_event_callback",
                        message,
                    )
                })?;
            Ok(Variant::from_i32(1))
        }
        #[cfg(not(target_os = "windows"))]
        unreachable!("native COM is not available on this platform")
    }

    fn resolve_typelib_reference(
        &self,
        request: &TypeLibResolveRequest,
    ) -> HalResult<TypeLibResolvedIdentity> {
        let capability = CapabilityId::ComActivationDispatch;
        if !self.windows_typelib_supported() {
            return Err(self.unsupported(capability, "resolve_typelib_reference"));
        }
        if !self.policy.allow_com_activation {
            return Err(self.denied(capability, "resolve_typelib_reference"));
        }
        #[cfg(target_os = "windows")]
        {
            self.com_bridge
                .resolve_typelib_reference(request)
                .map_err(|message| {
                    HalError::adapter_fault(
                        self.profile,
                        capability,
                        "resolve_typelib_reference",
                        message,
                    )
                })
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = request;
            Err(self.unsupported(capability, "resolve_typelib_reference"))
        }
    }

    fn load_typelib_metadata(
        &self,
        identity: &TypeLibResolvedIdentity,
    ) -> HalResult<TypeLibMetadataBlob> {
        let capability = CapabilityId::ComActivationDispatch;
        if !self.windows_typelib_supported() {
            return Err(self.unsupported(capability, "load_typelib_metadata"));
        }
        if !self.policy.allow_com_activation {
            return Err(self.denied(capability, "load_typelib_metadata"));
        }
        #[cfg(target_os = "windows")]
        {
            self.com_bridge
                .load_typelib_metadata(identity)
                .map_err(|message| {
                    HalError::adapter_fault(
                        self.profile,
                        capability,
                        "load_typelib_metadata",
                        message,
                    )
                })
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = identity;
            Err(self.unsupported(capability, "load_typelib_metadata"))
        }
    }

    fn invalidate_typelib_cache(
        &self,
        scope: TypeLibCacheScope,
        reference_name: Option<&str>,
    ) -> HalResult<Variant> {
        let capability = CapabilityId::ComActivationDispatch;
        if !self.windows_typelib_supported() {
            return Err(self.unsupported(capability, "invalidate_typelib_cache"));
        }
        if !self.policy.allow_com_activation {
            return Err(self.denied(capability, "invalidate_typelib_cache"));
        }
        #[cfg(target_os = "windows")]
        {
            let removed = self
                .com_bridge
                .invalidate_typelib_cache(scope, reference_name)
                .map_err(|message| {
                    HalError::adapter_fault(
                        self.profile,
                        capability,
                        "invalidate_typelib_cache",
                        message,
                    )
                })?;
            Ok(Variant::from_i32(
                i32::try_from(removed).unwrap_or(i32::MAX),
            ))
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = (scope, reference_name);
            Err(self.unsupported(capability, "invalidate_typelib_cache"))
        }
    }

    fn com_dispatch_transport_counts(&self) -> (u64, u64) {
        #[cfg(target_os = "windows")]
        {
            (
                self.com_bridge.vtable_call_count(),
                self.com_bridge.idispatch_call_count(),
            )
        }
        #[cfg(not(target_os = "windows"))]
        {
            (0, 0)
        }
    }
}

/// A snapshot `For Each` source for objects that are still runtime handles.
struct SnapshotItems(std::vec::IntoIter<Variant>);

impl calcvba_com::call::ComEnumerator for SnapshotItems {
    fn next_item(&mut self) -> Result<Option<Variant>, calcvba_com::call::ComFault> {
        Ok(self.0.next())
    }
}

#[cfg(test)]
mod tests {
    use super::{DYNAMIC_NAME_UNRESOLVED_LABEL, dynamic_member_name_unresolved};
    use crate::{
        error::HalErrorKind,
        model::{CapabilityId, HalProfileId},
    };

    #[test]
    fn dynamic_member_name_unresolved_diagnostic_is_stable() {
        let error = dynamic_member_name_unresolved(HalProfileId::Linux, "Visible");

        assert_eq!(error.kind, HalErrorKind::AdapterFault);
        assert_eq!(error.stable_code, "HAL-E-ADAPTER-FAULT");
        assert_eq!(error.profile, HalProfileId::Linux);
        assert_eq!(error.capability, CapabilityId::ComActivationDispatch);
        assert_eq!(error.operation, "dispatch_invoke");
        assert_eq!(error.host_error_code, None);
        assert_eq!(
            error.message,
            "COM-E-DYNAMIC-NAME-UNRESOLVED: dynamic member name `Visible` requires authoritative metadata resolution before COM lowering"
        );

        let diagnostic = error.to_diagnostic();
        assert_eq!(diagnostic.code.as_str(), "HAL-E-ADAPTER-FAULT");
        assert_eq!(diagnostic.message, error.message);
        assert!(
            diagnostic
                .message
                .starts_with(DYNAMIC_NAME_UNRESOLVED_LABEL)
        );
        assert_eq!(
            diagnostic.metadata.get("capability").map(String::as_str),
            Some("ComActivationDispatch")
        );
        assert_eq!(
            diagnostic.metadata.get("operation").map(String::as_str),
            Some("dispatch_invoke")
        );
    }
}
