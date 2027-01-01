#![allow(unsafe_op_in_unsafe_fn)]

use crate::runtime_state::ComEventCallbackValue;
use crate::windows_connection_point::WindowsEventArg;
use crate::{
    ComBinding, ComCallbackToken, ComEventPath, ComEventSpec, ComInvokeArg, ComMemberSpec,
    ComMemberToken, ComObjectToken, ComRuntimeState, ComSubscriptionToken, DispatchEventSinkConfig,
    RawIDispatch, WindowsConnectionPointTransport, binding_from_typelib_metadata,
    get_dispid_by_name, release_dispatch, release_unknown, source_interface_event_spec_supported,
    try_advise_dispatch_event_sink, try_advise_single_i32_source_interface_event_sink,
    unadvise_connection_point,
};
use calcvba_runtime::ObjectRefExt;

use calcvba_runtime::{ObjectRef, Variant};
use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::ops::{Deref, DerefMut};
use std::sync::{Arc, Mutex, MutexGuard};

const COM_EVENT_DISPATCH_MEMBER_WILDCARD: i32 = i32::MIN + 3_333;

type DispatchEventCallback = Arc<dyn Fn(&[WindowsEventArg]) -> bool + Send + Sync>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowsComSubscriptionTransport {
    Projection,
    NativeConnectionPoint(WindowsConnectionPointTransport),
}

impl WindowsComSubscriptionTransport {
    pub fn kind_label(&self) -> &'static str {
        match self {
            Self::Projection => "projection",
            Self::NativeConnectionPoint(_) => "native-connection-point",
        }
    }

    pub fn is_projection(&self) -> bool {
        matches!(self, Self::Projection)
    }
}

#[derive(Debug, Default)]
pub struct WindowsComClientState {
    inner: ComRuntimeState<WindowsComSubscriptionTransport>,
    /// The session's application objects by CLSID (`{…}`, upper case): the instances the host
    /// registered, or that a first use created. The state owns one `IDispatch` reference to
    /// each, and every lookup hands out a reference of its own.
    app_objects: BTreeMap<String, usize>,
    /// Per-interface-IID cache of "is this interface marshaled by PSOAInterface?"
    /// (`HKCR\Interface\{iid}\ProxyStubClsid32 == {00020424-…}`, the oleaut
    /// universal marshaler whose proxy is a typelib-aligned, vtable-callable slot
    /// table). The vtable dispatch site reads this when an object is a marshaling
    /// proxy, to decide whether an out-of-process slot call is ABI-safe (PSOA) or
    /// must fall back to IDispatch (PSDispatch / any other / missing). Keyed by the
    /// braced uppercase IID string so the registry read happens once per IID, not
    /// once per call. Holds no COM references — needs no teardown in `Drop`.
    psoa_interface_iid_cache: BTreeMap<String, bool>,
    /// What left the state while its lock was held. Releasing a COM reference can run the
    /// object's own code, which may come back to this state, so the `_shared` functions let
    /// these go after they unlock (see [`unlocked`]).
    retired: Retired,
}

/// References and callback values taken out of the client state, released when dropped.
#[derive(Debug, Default)]
struct Retired {
    /// Interface pointers with one owned reference each (never zero).
    references: Vec<usize>,
    callbacks: Vec<crate::ComEventCallback>,
}

impl Retired {
    /// Takes over one reference; 0 is nothing.
    fn reference(&mut self, pointer: usize) {
        if pointer != 0 {
            self.references.push(pointer);
        }
    }
}

impl Drop for Retired {
    fn drop(&mut self) {
        for pointer in self.references.drain(..) {
            // SAFETY: each entry is one owned reference that `reference` took over; an
            // IDispatch pointer releases through the same IUnknown slot.
            unsafe { release_unknown(pointer as *mut core::ffi::c_void) };
        }
    }
}

/// Unlocks the state, and only then releases what the locked step took out of it.
pub(crate) fn unlocked<T>(mut state: MutexGuard<'_, WindowsComClientState>, value: T) -> T {
    let retired = std::mem::take(&mut state.retired);
    drop(state);
    drop(retired);
    value
}

impl WindowsComClientState {
    /// The binding of a runtime compat object (by handle). A foreign object is its interface
    /// pointer and has no binding (design doc, step 8): `ComObjectToken(0)`, which no binding
    /// has.
    pub fn token_for_object(&self, object: &ObjectRef) -> ComObjectToken {
        if object.is_compat_object() {
            return ComObjectToken::new(object.raw());
        }
        ComObjectToken::new(0)
    }

    /// Look up the cached "interface IID is marshaled by PSOAInterface" decision.
    pub fn psoa_interface_cache_get(&self, iid_braces: &str) -> Option<bool> {
        self.psoa_interface_iid_cache.get(iid_braces).copied()
    }

    /// Record the "interface IID is marshaled by PSOAInterface" decision so the
    /// registry probe runs once per interface IID for the bridge's lifetime.
    pub fn psoa_interface_cache_put(&mut self, iid_braces: String, is_psoa: bool) {
        self.psoa_interface_iid_cache.insert(iid_braces, is_psoa);
    }
}

impl Deref for WindowsComClientState {
    type Target = ComRuntimeState<WindowsComSubscriptionTransport>;

    fn deref(&self) -> &Self::Target {
        &self.inner
    }
}

impl DerefMut for WindowsComClientState {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.inner
    }
}

impl Drop for WindowsComClientState {
    fn drop(&mut self) {
        for subscription in self.subscriptions.values() {
            if let WindowsComSubscriptionTransport::NativeConnectionPoint(native) =
                subscription.transport
            {
                // SAFETY: every transport still present in `subscriptions` was produced by
                // `advise_event_subscription` and has not been released: unsubscribe and
                // release_object always remove a subscription from this map before
                // releasing its transport (W1-com-004), so this Drop owns the one final
                // Unadvise/Release. The result is ignored because guest teardown must
                // never abort the host.
                unsafe {
                    let _ = unadvise_connection_point(native);
                }
            }
        }
        self.subscriptions.clear();
        self.callbacks.clear();
        self.pending_callbacks.clear();
        for dispatch in std::mem::take(&mut self.app_objects).into_values() {
            // SAFETY: the map owns exactly one retained IDispatch reference per app object.
            unsafe { release_dispatch(dispatch as *mut RawIDispatch) };
        }
        for binding in self.bindings.values_mut() {
            if binding.native_dispatch != 0 {
                // SAFETY: the bindings map owns exactly one retained `IDispatch` reference
                // per native binding, established when the binding was created; the
                // non-zero check guarantees the reference exists and zeroing the field
                // right after ensures it is released exactly once.
                unsafe {
                    release_dispatch(binding.native_dispatch as *mut RawIDispatch);
                }
                binding.native_dispatch = 0;
            }
            if binding.native_unknown != 0 {
                // SAFETY: the bindings map owns exactly one retained `IUnknown` identity
                // reference per binding, obtained via `query_unknown_from_dispatch` at bind
                // time; the non-zero check guarantees the reference exists and zeroing the
                // field right after ensures it is released exactly once.
                unsafe {
                    release_unknown(binding.native_unknown as *mut core::ffi::c_void);
                }
                binding.native_unknown = 0;
            }
            binding.runtime_object = None;
        }
        self.bindings.clear();
    }
}

#[derive(Debug, Clone)]
pub struct ReleasedWindowsComObject {
    pub transports: Vec<WindowsComSubscriptionTransport>,
    pub stale_callbacks: BTreeSet<ComCallbackToken>,
}

fn callback_sink(
    com_state: Arc<Mutex<WindowsComClientState>>,
    subscription: ComSubscriptionToken,
) -> DispatchEventCallback {
    // Hold the shared state WEAKLY: the native connection point owns this
    // closure until Unadvise, and the only implicit Unadvise lives in
    // WindowsComClientState::Drop — a strong Arc here therefore formed a
    // cycle (state → binding → server connection point → sink → state) that
    // kept the state, every retained IDispatch/IUnknown reference, and the
    // sinks alive forever once a bridge was discarded with live
    // subscriptions (W1-com-008). An event arriving after the last strong
    // reference is gone is reported unconsumed — the runtime that would
    // drain it no longer exists.
    let com_state = Arc::downgrade(&com_state);
    Arc::new(move |args: &[WindowsEventArg]| {
        let Some(com_state) = com_state.upgrade() else {
            release_unbound_event_dispatches(args);
            return false;
        };
        // Made before the lock and dropped after it: releasing an object can run its code.
        let values = args
            .iter()
            .map(|arg| match arg {
                WindowsEventArg::Value(value) => value.clone(),
                WindowsEventArg::Dispatch(dispatch) => {
                    // SAFETY: the sink retained this IDispatch reference for transfer to
                    // the runtime state. `native_dispatch_object` consumes it.
                    Variant::from_object_ref(unsafe { native_dispatch_object(*dispatch) })
                }
            })
            .collect::<Vec<_>>();
        let mut state = match com_state.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        let queued = state.subscriptions.contains_key(&subscription)
            && state.queue_callback_for_subscription(subscription, &values);
        unlocked(state, queued)
    })
}

fn release_unbound_event_dispatches(args: &[WindowsEventArg]) {
    for arg in args {
        if let WindowsEventArg::Dispatch(dispatch) = arg {
            // SAFETY: each dispatch was retained by the sink for callback transfer and
            // was not handed to the runtime state on this path.
            unsafe { release_dispatch(*dispatch) };
        }
    }
}

/// # Safety
///
/// `dispatch` must be a valid live `IDispatch` pointer, `spec` and
/// `connection_point_iid` must describe the event interface implemented by that
/// object, and `com_state` must remain a valid shared runtime container for the
/// lifetime of any transport returned by this call.
pub unsafe fn advise_event_subscription(
    dispatch: *mut RawIDispatch,
    com_state: Arc<Mutex<WindowsComClientState>>,
    subscription: ComSubscriptionToken,
    spec: &ComEventSpec,
    expected_arity: usize,
    connection_point_iid: &str,
) -> Result<Option<WindowsConnectionPointTransport>, String> {
    match spec.path {
        ComEventPath::Dispatch => try_advise_dispatch_event_sink(
            dispatch,
            connection_point_iid,
            DispatchEventSinkConfig {
                event_dispatch_member: spec
                    .dispatch_member_id
                    .unwrap_or(COM_EVENT_DISPATCH_MEMBER_WILDCARD),
                expected_arity,
                connection_point_iid: None,
                on_event: callback_sink(com_state, subscription),
            },
        ),
        ComEventPath::SourceInterface => {
            if !source_interface_event_spec_supported(spec) {
                return Err(format!(
                    "COM-E-EVENT-PATH-UNSUPPORTED: source-interface COM event callbacks (COM-EVT-B) are unsupported for connection-point IID `{connection_point_iid}` in current lane"
                ));
            }
            try_advise_single_i32_source_interface_event_sink(
                dispatch,
                connection_point_iid,
                expected_arity,
                callback_sink(com_state, subscription),
            )
        }
    }
}

/// # Safety
///
/// `transport` must have been produced by `advise_event_subscription` and must
/// still represent a live connection-point subscription owned by the caller.
pub unsafe fn release_subscription_transport(
    transport: WindowsComSubscriptionTransport,
) -> Result<(), String> {
    if let WindowsComSubscriptionTransport::NativeConnectionPoint(native) = transport {
        unadvise_connection_point(native)?;
    }
    Ok(())
}

pub fn event_signature_arity_for_binding(
    binding: &ComBinding,
    event: ComMemberToken,
) -> Option<usize> {
    binding
        .event_specs
        .get(&event)
        .map(|spec| spec.callback_arity)
}

pub fn event_is_source_interface_only(binding: &ComBinding, event: ComMemberToken) -> bool {
    binding
        .event_specs
        .get(&event)
        .is_some_and(|spec| matches!(spec.path, ComEventPath::SourceInterface))
}

pub fn event_callback_args_from_invoke_args(
    binding: &ComBinding,
    member: ComMemberToken,
    args: &[ComInvokeArg],
) -> Result<Option<(ComMemberToken, Vec<Variant>)>, String> {
    let Some(trigger_spec) = binding.event_trigger_specs.get(&member).copied() else {
        return Ok(None);
    };
    if args.len() < trigger_spec.callback_arity {
        return Ok(None);
    }
    let mut values: Vec<Variant> = args
        .iter()
        .take(trigger_spec.callback_arity)
        .enumerate()
        .map(|(index, arg)| {
            arg.value
                .as_ref()
                .map(|value| value.variant().clone())
                .ok_or_else(|| {
                    format!(
                        "COM-E-VALUE-TRANSPORT-UNSUPPORTED: projected event trigger `{}` requires concrete callback argument {}",
                        trigger_spec.event_token.raw(),
                        index
                    )
                })
        })
        .collect::<Result<_, _>>()?;
    if trigger_spec.second_arg_is_incremented
        && values.len() >= 2
        && let Some(first) = values[0]
            .as_i32()
            .or_else(|| values[0].as_i16().map(i32::from))
            .or_else(|| values[0].as_u8().map(i32::from))
    {
        values[1] = Variant::from_i32(first.saturating_add(1));
    }
    Ok(Some((trigger_spec.event_token, values)))
}

pub fn collect_stale_callbacks_for_subscription(
    state: &WindowsComClientState,
    subscription: ComSubscriptionToken,
    object: i32,
) -> BTreeSet<ComCallbackToken> {
    state
        .callbacks
        .iter()
        .filter_map(|(callback, payload)| {
            if payload.subscription == subscription && payload.object == object {
                Some(*callback)
            } else {
                None
            }
        })
        .collect()
}

/// The `IDispatch` pointer of a foreign object, borrowed from `object`. An object that a server
/// returned as `IUnknown` and that does not answer `IDispatch` has no members to call by name.
fn foreign_native_dispatch(object: &ObjectRef) -> Result<*mut RawIDispatch, String> {
    let raw = object.raw_iunknown();
    // SAFETY: the ObjectRef retains a live COM interface; the queried reference is given back.
    unsafe {
        let queried = crate::query_dispatch_from_unknown(raw.cast())?;
        release_dispatch(queried);
    }
    Ok(raw.cast())
}

pub fn resolve_bound_native_dispatch(
    state: &WindowsComClientState,
    object: ObjectRef,
) -> Result<*mut RawIDispatch, String> {
    // A foreign object that is its interface pointer needs no binding (step 8a).
    if !object.is_compat_object() {
        return foreign_native_dispatch(&object);
    }
    let Some(binding) = state.bindings.get(&state.token_for_object(&object)) else {
        return Err(format!(
            "COM-E-OBJECT-MISSING: unknown COM object handle {}",
            object.raw()
        ));
    };
    if binding.native_dispatch == 0 {
        return Err(format!(
            "COM-E-OBJECT-MARSHAL-UNSUPPORTED: object handle {} is not backed by native IDispatch",
            object.raw()
        ));
    }
    Ok(binding.native_dispatch as *mut RawIDispatch)
}

pub fn resolve_dispatch_for_com_value(
    state: &mut WindowsComClientState,
    object: ObjectRef,
) -> Result<*mut RawIDispatch, String> {
    // A foreign object that is its interface pointer is passed as itself (step 8a).
    if !object.is_compat_object() {
        return Ok(object.raw_iunknown().cast());
    }
    if let Some(binding) = state.bindings.get(&state.token_for_object(&object)) {
        if binding.native_dispatch != 0 {
            return Ok(binding.native_dispatch as *mut RawIDispatch);
        }
        return Err(format!(
            "COM-E-OBJECT-MARSHAL-UNSUPPORTED: object handle {} is not backed by native IDispatch",
            object.raw()
        ));
    }
    if object.is_project_instance() {
        if object.has_dual_dispatch_vtable() {
            return Ok(object.raw_iunknown().cast::<RawIDispatch>());
        }
        return Err(format!(
            "COM-E-OBJECT-MARSHAL-UNSUPPORTED: project object handle {} has no IDispatch interface",
            object.raw()
        ));
    }
    Err(format!(
        "COM-E-OBJECT-MISSING: unknown COM object handle {}",
        object.raw()
    ))
}

pub fn resolve_bound_runtime_object(
    state: &WindowsComClientState,
    object: ObjectRef,
) -> Result<ObjectRef, String> {
    let Some(binding) = state.bindings.get(&state.token_for_object(&object)) else {
        return Err(format!(
            "COM-E-OBJECT-MISSING: unknown COM object handle {}",
            object.raw()
        ));
    };
    binding.runtime_object.map_or_else(
        || {
            Err(format!(
                "COM-E-OBJECT-IDENTITY-MISSING: object handle {} is not backed by retained runtime identity",
                object.raw()
            ))
        },
        |raw| {
            Ok(binding.runtime_class_descriptor.map_or_else(
                || ObjectRef::from_compat_identity(raw),
                |descriptor| ObjectRef::from_compat_identity_with_descriptor(raw, descriptor),
            ))
        },
    )
}

fn retained_runtime_object(binding: &mut ComBinding, handle: ComObjectToken) -> ObjectRef {
    // A native object is its interface pointer (step 8a): the cell holds the IDispatch, with
    // its own reference; the binding keeps only metadata found by COM identity.
    if binding.native_dispatch != 0 {
        let dispatch = binding.native_dispatch as *mut RawIDispatch;
        // SAFETY: the binding owns a live same-apartment IDispatch; the AddRef is the new
        // ObjectRef's own reference.
        unsafe {
            crate::add_ref_dispatch(dispatch);
            if let Some(object) = ObjectRef::from_raw_iunknown_owned(dispatch.cast()) {
                return object;
            }
        }
    }
    if let Some(raw) = binding.runtime_object {
        return binding.runtime_class_descriptor.map_or_else(
            || ObjectRef::from_compat_identity(raw),
            |descriptor| ObjectRef::from_compat_identity_with_descriptor(raw, descriptor),
        );
    }
    let object = binding.runtime_class_descriptor.map_or_else(
        || ObjectRef::from_compat_identity(handle.raw()),
        |descriptor| ObjectRef::from_compat_identity_with_descriptor(handle.raw(), descriptor),
    );
    binding.runtime_object = Some(object.raw());
    object
}

/// # Safety
///
/// dispatch must be null or carry one retained IDispatch reference owned by the caller.
pub unsafe fn bind_native_dispatch_result(
    state: &mut WindowsComClientState,
    dispatch: *mut RawIDispatch,
    prog_id_hint: &str,
) -> ObjectRef {
    let _ = (state, prog_id_hint);
    // SAFETY: the caller's one reference, as this function requires.
    unsafe { native_dispatch_object(dispatch) }
}

/// # Safety
///
/// dispatch must be null or carry one retained IDispatch reference owned by the caller.
unsafe fn native_dispatch_object(dispatch: *mut RawIDispatch) -> ObjectRef {
    if dispatch.is_null() {
        return ObjectRef::from_compat_identity(0);
    }
    // Project objects carry their own `ClassDualVtbl` (`CompatObjectBase`) and foreign objects
    // are their interface pointers, so both cross as themselves with no wrapper or unwrap:
    // the caller's reference moves directly into `ObjectRef`.
    // SAFETY: `dispatch` is non-null and carries the one reference the caller transferred.
    unsafe { ObjectRef::from_raw_iunknown_owned(dispatch.cast()) }
        .unwrap_or_else(|| ObjectRef::from_compat_identity(0))
}

/// The host-object registry key prefix of an object the host bound by ProgID: what
/// `CreateObject` of that ProgID returns.
pub const PROG_ID_OBJECT_PREFIX: &str = "PROGID:";

pub fn release_object_binding(
    state: &mut WindowsComClientState,
    object: ObjectRef,
) -> Result<ReleasedWindowsComObject, String> {
    let token = state.token_for_object(&object);
    if token.raw() == 0 && !object.is_compat_object() {
        // An object the host bound by ProgID leaves that registry when the host releases it,
        // which drops the one reference the registry held.
        let pointer = object.raw_iunknown() as usize;
        let bound: Vec<String> = state
            .app_objects
            .iter()
            .filter(|(key, held)| key.starts_with(PROG_ID_OBJECT_PREFIX) && **held == pointer)
            .map(|(key, _)| key.clone())
            .collect();
        for key in bound {
            if let Some(held) = state.app_objects.remove(&key) {
                state.retired.reference(held);
            }
        }
        // A foreign object is its interface pointer and has no binding: its references are its
        // cells', released with them.
        return Ok(ReleasedWindowsComObject {
            transports: Vec::new(),
            stale_callbacks: BTreeSet::new(),
        });
    }
    let queued: Vec<_> = if state.bindings.contains_key(&token) {
        let client = &mut state.inner;
        client
            .callbacks
            .values()
            .filter(|payload| payload.object == token.raw())
            .cloned()
            .collect()
    } else {
        Vec::new()
    };
    // The clones keep the values alive past the removal below, which happens under the lock.
    state.retired.callbacks.extend(queued);
    let Some((binding, transports, stale_callbacks)) = state.release_object_state(token) else {
        return Err(format!(
            "COM-E-OBJECT-MISSING: unknown COM object token {}",
            object.raw()
        ));
    };
    // `release_object_state` removed the binding from the map, which owned one reference to
    // each pointer.
    state.retired.reference(binding.native_dispatch);
    state.retired.reference(binding.native_unknown);
    Ok(ReleasedWindowsComObject {
        transports,
        stale_callbacks,
    })
}

pub fn resolve_subscription_transport(
    state: &WindowsComClientState,
    subscription: ComSubscriptionToken,
) -> Result<WindowsComSubscriptionTransport, String> {
    let Some(entry) = state.subscriptions.get(&subscription) else {
        return Err(format!(
            "COM-E-EVENT-ADVISE-FAILED: unknown COM event subscription token {}",
            subscription.raw()
        ));
    };
    Ok(entry.transport)
}

pub fn take_polled_callback_payload(
    state: &mut WindowsComClientState,
) -> Option<crate::ComCallbackPayload> {
    state.take_polled_callback()
}

pub fn callback_subscription_token(
    state: &WindowsComClientState,
    callback: ComCallbackToken,
) -> Result<ComSubscriptionToken, String> {
    let Some(payload) = state.callbacks.get(&callback) else {
        return Err(format!(
            "COM-E-EVENT-CALLBACK-MISSING: unknown callback token {}",
            callback.raw()
        ));
    };
    Ok(payload.subscription)
}

pub fn callback_arity(
    state: &WindowsComClientState,
    callback: ComCallbackToken,
) -> Result<usize, String> {
    let Some(payload) = state.callbacks.get(&callback) else {
        return Err(format!(
            "COM-E-EVENT-CALLBACK-MISSING: unknown callback token {}",
            callback.raw()
        ));
    };
    Ok(payload.args.len())
}

pub fn callback_arg(
    state: &WindowsComClientState,
    callback: ComCallbackToken,
    index: usize,
) -> Result<ComEventCallbackValue, String> {
    let Some(payload) = state.callbacks.get(&callback) else {
        return Err(format!(
            "COM-E-EVENT-CALLBACK-MISSING: unknown callback token {}",
            callback.raw()
        ));
    };
    payload
        .args
        .get(index)
        .cloned()
        .ok_or_else(|| {
            format!(
                "COM-E-EVENT-CALLBACK-SIGNATURE-MISMATCH: callback argument index {} exceeds callback arity {}",
                index,
                payload.args.len()
            )
        })
}

pub fn release_callback(
    state: &mut WindowsComClientState,
    callback: ComCallbackToken,
) -> Result<(), String> {
    let Some(payload) = state.callbacks.remove(&callback) else {
        return Err(format!(
            "COM-E-EVENT-CALLBACK-MISSING: unknown callback token {}",
            callback.raw()
        ));
    };
    state.retired.callbacks.push(payload);
    state.pending_callbacks.retain(|token| *token != callback);
    if state.last_pumped_callback == Some(callback) {
        state.last_pumped_callback = None;
    }
    Ok(())
}

pub fn remove_subscription_callbacks(
    state: &mut WindowsComClientState,
    subscription: ComSubscriptionToken,
) -> Result<BTreeSet<ComCallbackToken>, String> {
    let Some(entry) = state.subscriptions.remove(&subscription) else {
        return Err(format!(
            "COM-E-EVENT-ADVISE-FAILED: unknown COM event subscription token {}",
            subscription.raw()
        ));
    };
    let stale_callbacks =
        collect_stale_callbacks_for_subscription(state, subscription, entry.object);
    for callback in &stale_callbacks {
        if let Some(payload) = state.callbacks.remove(callback) {
            state.retired.callbacks.push(payload);
        }
    }
    state
        .pending_callbacks
        .retain(|callback| !stale_callbacks.contains(callback));
    if state
        .last_pumped_callback
        .is_some_and(|callback| stale_callbacks.contains(&callback))
    {
        state.last_pumped_callback = None;
    }
    Ok(stale_callbacks)
}

pub fn insert_bound_object_binding(
    state: &mut WindowsComClientState,
    mut binding: ComBinding,
) -> ObjectRef {
    if binding.native_dispatch != 0 {
        // A native object is its interface pointer: the binding's IDispatch reference moves
        // into the ObjectRef, its identity reference is released, and nothing is kept.
        state.retired.reference(binding.native_unknown);
        // SAFETY: the binding owns one retained reference to the pointer.
        unsafe {
            if let Some(object) =
                ObjectRef::from_raw_iunknown_owned(binding.native_dispatch as *mut _)
            {
                return object;
            }
        }
        return ObjectRef::from_compat_identity(0);
    }
    let handle = state.allocate_handle();
    let object = retained_runtime_object(&mut binding, handle);
    state.bindings.insert(handle, binding);
    object
}

/// Registers `dispatch` (one reference, taken over) as the session's instance of the
/// application object `class_key`, replacing (and releasing) an earlier one.
pub fn register_app_object(
    state: &mut WindowsComClientState,
    class_key: &str,
    dispatch: *mut RawIDispatch,
) {
    if let Some(previous) = state
        .app_objects
        .insert(class_key.to_string(), dispatch as usize)
    {
        state.retired.reference(previous);
    }
}

/// The session's instance of the application object `class_key`, with a reference of its own.
pub fn app_object(state: &mut WindowsComClientState, class_key: &str) -> Option<ObjectRef> {
    let dispatch = state.app_objects.get(class_key).copied()? as *mut RawIDispatch;
    // SAFETY: the registry owns a live reference; the AddRef is the ObjectRef's own.
    unsafe {
        crate::add_ref_dispatch(dispatch);
        ObjectRef::from_raw_iunknown_owned(dispatch.cast())
    }
}

pub fn insert_bound_object_binding_at_handle(
    state: &mut WindowsComClientState,
    object: ObjectRef,
    mut binding: ComBinding,
) -> ObjectRef {
    if !object.is_compat_object() {
        // A foreign object is its interface pointer and carries no binding.
        let _ = binding;
        return object;
    }
    let runtime_object = if object.raw() == 0 {
        object
    } else {
        if binding.runtime_object.is_none() {
            binding.runtime_object = Some(object.raw());
        }
        let raw = binding
            .runtime_object
            .expect("non-zero object binding must retain a runtime object");
        binding.runtime_class_descriptor.map_or_else(
            || ObjectRef::from_compat_identity(raw),
            |descriptor| ObjectRef::from_compat_identity_with_descriptor(raw, descriptor),
        )
    };
    state
        .bindings
        .insert(ComObjectToken::new(runtime_object.raw()), binding);
    runtime_object
}

pub fn cache_member_dispid(
    state: &mut WindowsComClientState,
    object: ObjectRef,
    member: ComMemberToken,
    dispid: i32,
) {
    let token = state.token_for_object(&object);
    if let Some(binding) = state.bindings.get_mut(&token) {
        binding.member_dispids.insert(member, dispid);
    }
}

/// # Safety
///
/// `dispatch` must be a valid live `IDispatch` pointer for the duration of the lookup.
pub unsafe fn resolve_member_dispid_cached(
    com_state: &Arc<Mutex<WindowsComClientState>>,
    dispatch: *mut RawIDispatch,
    object: ObjectRef,
    binding: &ComBinding,
    member: ComMemberToken,
    intended_kind: crate::TypeLibMemberInvokeKind,
    fallback_spec: Option<ComMemberSpec>,
) -> Result<Option<(i32, ComMemberSpec)>, String> {
    // Select the spec for the intended access kind so a read/write property's
    // get / let / set FUNCDESCs (which share a memid) each resolve to their OWN
    // vtable slot and ABI param shape rather than collapsing to one.
    let spec = if let Some(spec) = binding.lookup_member_spec(member, intended_kind).cloned() {
        spec
    } else if let Some(spec) = fallback_spec {
        spec
    } else {
        return Ok(None);
    };
    if let Some(dispid) = binding.member_dispids.get(&member).copied() {
        return Ok(Some((dispid, spec)));
    }
    // SAFETY: forwarded caller contract — this function's `# Safety` requires `dispatch` to
    // be a valid live `IDispatch` for the duration of the lookup, which is exactly what
    // `get_dispid_by_name` requires.
    // The state is not locked here: the object's code may come back to it.
    let dispid = unsafe { get_dispid_by_name(dispatch, &spec.name) }?;
    let mut state = lock_state(com_state, "resolve_member_dispid")?;
    cache_member_dispid(&mut state, object, member, dispid);
    Ok(Some((dispid, spec)))
}

/// # Safety
///
/// `dispatch` must be a valid live `IDispatch` pointer for the duration of the resolve/advise path.
pub unsafe fn resolve_event_subscription_transport(
    binding: &ComBinding,
    event: ComMemberToken,
    dispatch: *mut RawIDispatch,
    com_state: Arc<Mutex<WindowsComClientState>>,
    subscription: ComSubscriptionToken,
    expected_arity: usize,
) -> Result<WindowsComSubscriptionTransport, String> {
    if binding.native_dispatch == 0 {
        return Ok(WindowsComSubscriptionTransport::Projection);
    }
    let Some(spec) = binding.event_specs.get(&event) else {
        return Ok(WindowsComSubscriptionTransport::Projection);
    };
    let Some(connection_point_iid) = spec.connection_point_iid.as_deref() else {
        if matches!(spec.path, ComEventPath::SourceInterface) {
            return Err(
                "COM-E-EVENT-PATH-UNSUPPORTED: source-interface COM event callbacks (COM-EVT-B) require connection-point metadata in current lane".to_string(),
            );
        }
        return Ok(WindowsComSubscriptionTransport::Projection);
    };
    // SAFETY: `dispatch` is live per this function's `# Safety` contract; `spec` and
    // `connection_point_iid` come from this binding's own `event_specs`, so they describe
    // the event interface implemented by that object; and the sink holds `com_state` only
    // weakly (W1-com-008), so the shared-state-outlives-transport requirement is met by the
    // bridge that owns the strong Arc.
    let advised = unsafe {
        advise_event_subscription(
            dispatch,
            com_state,
            subscription,
            spec,
            expected_arity,
            connection_point_iid,
        )
    }?;
    Ok(match advised {
        Some(native) => WindowsComSubscriptionTransport::NativeConnectionPoint(native),
        None => WindowsComSubscriptionTransport::Projection,
    })
}

fn lock_state<'a>(
    com_state: &'a Arc<Mutex<WindowsComClientState>>,
    op: &'static str,
) -> Result<MutexGuard<'a, WindowsComClientState>, String> {
    com_state
        .lock()
        .map_err(|_| format!("COM-E-STATE-LOCK-POISONED: {op} state lock poisoned"))
}

pub fn insert_bound_object_binding_shared(
    com_state: &Arc<Mutex<WindowsComClientState>>,
    binding: ComBinding,
) -> Result<ObjectRef, String> {
    let mut state = lock_state(com_state, "insert_bound_object_binding")?;
    let object = insert_bound_object_binding(&mut state, binding);
    Ok(unlocked(state, object))
}

/// Registers `dispatch` under `class_key` ([`register_app_object`]).
///
/// # Safety
///
/// `dispatch` must carry one retained `IDispatch` reference, which this function takes over, also
/// when it fails.
pub unsafe fn register_app_object_shared(
    com_state: &Arc<Mutex<WindowsComClientState>>,
    class_key: &str,
    dispatch: *mut RawIDispatch,
) -> Result<(), String> {
    let mut state = match lock_state(com_state, "register_app_object") {
        Ok(state) => state,
        Err(message) => {
            // SAFETY: the caller's one reference, which the registry did not take.
            unsafe { release_dispatch(dispatch) };
            return Err(message);
        }
    };
    register_app_object(&mut state, class_key, dispatch);
    unlocked(state, ());
    Ok(())
}

pub fn app_object_shared(
    com_state: &Arc<Mutex<WindowsComClientState>>,
    class_key: &str,
) -> Result<Option<ObjectRef>, String> {
    let mut state = lock_state(com_state, "app_object")?;
    Ok(app_object(&mut state, class_key))
}

pub fn insert_bound_object_binding_at_handle_shared(
    com_state: &Arc<Mutex<WindowsComClientState>>,
    object: ObjectRef,
    binding: ComBinding,
) -> Result<ObjectRef, String> {
    let mut state = lock_state(com_state, "insert_bound_object_binding_at_handle")?;
    Ok(insert_bound_object_binding_at_handle(
        &mut state, object, binding,
    ))
}

pub fn resolve_bound_native_dispatch_shared(
    com_state: &Arc<Mutex<WindowsComClientState>>,
    object: ObjectRef,
) -> Result<*mut RawIDispatch, String> {
    if !object.is_compat_object() {
        // No binding to look up, and the query runs the object's code.
        return foreign_native_dispatch(&object);
    }
    let state = lock_state(com_state, "resolve_bound_native_dispatch")?;
    resolve_bound_native_dispatch(&state, object)
}

pub fn resolve_dispatch_for_com_value_shared(
    com_state: &Arc<Mutex<WindowsComClientState>>,
    object: ObjectRef,
) -> Result<*mut RawIDispatch, String> {
    let mut state = lock_state(com_state, "resolve_dispatch_for_com_value")?;
    resolve_dispatch_for_com_value(&mut state, object)
}

pub fn resolve_bound_runtime_object_shared(
    com_state: &Arc<Mutex<WindowsComClientState>>,
    object: ObjectRef,
) -> Result<ObjectRef, String> {
    let state = lock_state(com_state, "resolve_bound_runtime_object")?;
    resolve_bound_runtime_object(&state, object)
}

/// # Safety
///
/// dispatch must be null or carry one retained IDispatch reference owned by the caller.
pub unsafe fn bind_native_dispatch_result_shared(
    com_state: &Arc<Mutex<WindowsComClientState>>,
    dispatch: *mut RawIDispatch,
    prog_id_hint: &str,
) -> Result<ObjectRef, String> {
    // The object is its interface pointer, so no part of the client state is needed.
    let _ = (com_state, prog_id_hint);
    // SAFETY: the caller's one reference, as this function requires.
    Ok(unsafe { native_dispatch_object(dispatch) })
}

/// # Safety
///
/// dispatch must be null or carry one retained IDispatch reference owned by the caller.
pub unsafe fn bind_native_runtime_object_result_shared(
    com_state: &Arc<Mutex<WindowsComClientState>>,
    dispatch: *mut RawIDispatch,
    prog_id_hint: &str,
) -> Result<ObjectRef, String> {
    // SAFETY: forwarded caller contract — this function's `# Safety` requires `dispatch` to
    // be null or carry one retained `IDispatch` reference owned by the caller, the exact
    // precondition of the shared binding path (which takes ownership of that reference).
    let handle = unsafe { bind_native_dispatch_result_shared(com_state, dispatch, prog_id_hint) }?;
    if handle.raw() == 0 {
        return Ok(handle);
    }
    if handle.is_project_instance() {
        return Ok(handle);
    }
    resolve_bound_runtime_object_shared(com_state, handle)
}

pub fn release_object_binding_shared(
    com_state: &Arc<Mutex<WindowsComClientState>>,
    object: ObjectRef,
) -> Result<ReleasedWindowsComObject, String> {
    let mut state = lock_state(com_state, "release_object_binding")?;
    let released = release_object_binding(&mut state, object);
    unlocked(state, released)
}

pub fn mark_next_callback_pumped_shared(
    com_state: &Arc<Mutex<WindowsComClientState>>,
) -> Result<Option<ComCallbackToken>, String> {
    let mut state = lock_state(com_state, "mark_next_callback_pumped")?;
    Ok(state.mark_next_callback_pumped())
}

/// # Safety
///
/// The caller must ensure the current thread is in the required COM apartment
/// before native connection-point subscription work is attempted.
pub unsafe fn subscribe_event_shared(
    com_state: &Arc<Mutex<WindowsComClientState>>,
    object: ObjectRef,
    event: ComMemberToken,
) -> Result<(ComSubscriptionToken, WindowsComSubscriptionTransport, usize), String> {
    let (binding, expected_arity, subscription) = {
        let state = lock_state(com_state, "subscribe_event")?;
        let token = state.token_for_object(&object);
        if !state.bindings.contains_key(&token) {
            return Err(format!(
                "COM-E-EVENT-CONNECTIONPOINT-MISSING: unknown COM object token {}",
                object.raw()
            ));
        }
        // Lazily recover event metadata from the live object when this binding carries
        // none for the requested event. An object returned by a method call (e.g. a
        // Workbook from `Workbooks.Add`) is bound with no typelib metadata, so its
        // `event_specs` start empty; recover them from the object's own type
        // information (the same path a `CreateObject`'d source uses) so `WithEvents`
        // on the returned object can subscribe.
        let needs_recovery = state.bindings.get(&token).is_some_and(|binding| {
            binding.native_dispatch != 0
                && event_signature_arity_for_binding(binding, event).is_none()
        });
        let recovery = state
            .bindings
            .get(&token)
            .filter(|_| needs_recovery)
            .map(|binding| (binding.native_dispatch, binding.prog_id_name.clone()));
        // Reading the object's type information runs its code, so the state is not locked.
        drop(state);
        let recovered = recovery.and_then(|(dispatch, prog_id)| {
            // SAFETY: `dispatch` is the live `IDispatch` this binding retains for its
            // lifetime (released only on the VM thread, which is the thread inside this
            // call); recovery only reads its type information.
            unsafe {
                crate::windows_typelib_loader::build_metadata_blob_from_dispatch(
                    dispatch as *mut RawIDispatch,
                    &prog_id,
                )
            }
            .map(|blob| binding_from_typelib_metadata(prog_id, dispatch, Some(&blob)))
        });
        let mut state = lock_state(com_state, "subscribe_event")?;
        if let Some(recovered) = recovered
            && let Some(stored) = state.bindings.get_mut(&token)
        {
            // Merge ONLY the recovered event specs. `build_metadata_blob_from_dispatch`
            // recovers events-only (its `members` is always empty, by design — walking a
            // marshalled out-of-process typelib per member is catastrophically slow), so
            // member calls keep going through the independent live-recovery path. There
            // is deliberately no `member_specs` merge here: it could only ever copy
            // empty-over-empty, and a real merge would silently route OOP member calls
            // onto the slow declined-vtable path this whole design avoids.
            for (event_token, spec) in recovered.event_specs {
                stored.event_specs.entry(event_token).or_insert(spec);
            }
        }
        let Some(binding) = state.bindings.get(&token).cloned() else {
            return Err(format!(
                "COM-E-EVENT-CONNECTIONPOINT-MISSING: unknown COM object token {}",
                object.raw()
            ));
        };
        let Some(expected_arity) = event_signature_arity_for_binding(&binding, event) else {
            return Err(format!(
                "COM-E-EVENT-CONNECTIONPOINT-MISSING: object `{}` does not expose event token {}",
                binding.prog_id_name,
                event.raw()
            ));
        };
        if let Some(spec) = binding.event_specs.get(&event)
            && spec.has_byref_parameters()
        {
            return Err(format!(
                "COM-E-EVENT-BYREF-UNSUPPORTED: queued COM event transport cannot preserve ByRef writeback for object `{}` event token {}",
                binding.prog_id_name,
                event.raw()
            ));
        }
        let subscription = state.allocate_subscription();
        (binding, expected_arity, subscription)
    };
    // SAFETY: the state lock is deliberately dropped here because Advise can re-enter; the
    // dispatch pointer stays live across this unlocked window because the bindings map owns
    // one retained `IDispatch` reference for the handle and bindings are only released from
    // the VM thread that is currently inside this subscribe (cross-thread state access is
    // limited to event sinks, which only queue callback payloads). A zero
    // `native_dispatch` is fine: the callee returns the projection transport before
    // touching the pointer. The COM apartment is supplied by this function's `# Safety`.
    let transport = unsafe {
        resolve_event_subscription_transport(
            &binding,
            event,
            binding.native_dispatch as *mut RawIDispatch,
            Arc::clone(com_state),
            subscription,
            expected_arity,
        )
    }?;
    let mut state = lock_state(com_state, "subscribe_event_insert")?;
    if !state
        .bindings
        .contains_key(&state.token_for_object(&object))
    {
        // Unadvise calls the source.
        drop(state);
        if let WindowsComSubscriptionTransport::NativeConnectionPoint(native) = transport {
            // SAFETY: this transport was just produced by the advise above and was never
            // inserted into the subscriptions map (the binding vanished mid-subscribe), so
            // this rollback path is the sole owner of its one final Unadvise/Release; the
            // COM apartment is supplied by this function's `# Safety` contract.
            unsafe {
                let _ = release_subscription_transport(
                    WindowsComSubscriptionTransport::NativeConnectionPoint(native),
                );
            }
        }
        return Err(format!(
            "COM-E-EVENT-CONNECTIONPOINT-MISSING: unknown COM object token {}",
            object.raw()
        ));
    }
    state.subscriptions.insert(
        subscription,
        crate::ComEventSubscription {
            object: object.raw(),
            event,
            transport,
        },
    );
    Ok((subscription, transport, expected_arity))
}

/// # Safety
///
/// The caller must ensure the current thread is in the required COM apartment
/// before native connection-point unsubscription work is attempted.
pub unsafe fn unsubscribe_event_shared(
    com_state: &Arc<Mutex<WindowsComClientState>>,
    subscription: ComSubscriptionToken,
) -> Result<(), String> {
    // Remove the subscription from the state BEFORE releasing the transport:
    // release_subscription_transport drops our only connection-point
    // reference even when Unadvise reports failure, so a transport left in
    // the map would be Unadvised/Released a second time by release_object or
    // the state Drop — through an interface we no longer own (W1-com-004).
    // Resolving and removing under one lock also closes the gap where a
    // concurrent path could observe the subscription mid-teardown.
    let transport = {
        let mut state = lock_state(com_state, "unsubscribe_event_transport")?;
        let transport = resolve_subscription_transport(&state, subscription)?;
        let _ = remove_subscription_callbacks(&mut state, subscription)?;
        unlocked(state, transport)
    };
    // SAFETY: the transport was resolved and removed from the subscriptions map under one
    // lock above, so no other path (release_object, state Drop) can release it again
    // (W1-com-004); this call therefore owns the one final Unadvise/Release, and the COM
    // apartment is supplied by this function's `# Safety` contract.
    unsafe { release_subscription_transport(transport) }
}

pub fn queue_projection_event_callbacks_shared(
    com_state: &Arc<Mutex<WindowsComClientState>>,
    object: ObjectRef,
    binding: &ComBinding,
    member: ComMemberToken,
    args: &[ComInvokeArg],
) -> Result<usize, String> {
    if !binding.event_trigger_specs.contains_key(&member) {
        return Ok(0);
    }
    let Some((event, args)) = event_callback_args_from_invoke_args(binding, member, args)? else {
        return Ok(0);
    };
    let Some(expected_arity) = event_signature_arity_for_binding(binding, event) else {
        return Err(format!(
            "COM-E-EVENT-CONNECTIONPOINT-MISSING: object `{}` does not expose event token {}",
            binding.prog_id_name,
            event.raw()
        ));
    };
    if event_is_source_interface_only(binding, event) {
        return Ok(0);
    }
    if args.len() != expected_arity {
        return Err(format!(
            "COM-E-EVENT-CALLBACK-SIGNATURE-MISMATCH: event token {} expected {} argument(s), queued {}",
            event.raw(),
            expected_arity,
            args.len()
        ));
    }
    let mut state = lock_state(com_state, "queue_projection_event_callbacks")?;
    Ok(
        state.queue_callbacks_for_source_event(&object, event, args.as_slice(), |transport| {
            transport.is_projection()
        }),
    )
}

#[cfg(test)]
// Test-support code exercising the documented production binding paths.
#[allow(clippy::undocumented_unsafe_blocks)]
mod tests {
    use super::{
        WindowsComClientState, WindowsComSubscriptionTransport, bind_native_dispatch_result,
        bind_native_runtime_object_result_shared, event_callback_args_from_invoke_args,
        queue_projection_event_callbacks_shared, resolve_dispatch_for_com_value,
    };
    use crate::{
        ComBinding, ComEventPath, ComEventSpec, ComEventSubscription, ComEventTriggerSpec,
        ComInvokeArg, ComMemberToken, ComObjectToken,
    };
    use calcvba_runtime::ObjectRefExt;
    use calcvba_runtime::Variant;
    use calcvba_runtime::{ObjectRef, bstr::BStr};
    use std::sync::{Arc, Mutex};

    #[test]
    fn callback_sink_does_not_keep_state_alive() {
        // W1-com-008: the sink closure is owned by the native connection
        // point until Unadvise, and the only implicit Unadvise lives in
        // WindowsComClientState::Drop — so a strong capture formed a cycle
        // that pinned the state (and its retained COM references) forever
        // once a bridge was discarded with live subscriptions.
        let state = Arc::new(Mutex::new(WindowsComClientState::default()));
        let weak = Arc::downgrade(&state);
        let sink = super::callback_sink(Arc::clone(&state), crate::ComSubscriptionToken::new(1));
        drop(state);
        assert!(
            weak.upgrade().is_none(),
            "the event sink must not keep the shared state alive"
        );
        // A late event after teardown is reported unconsumed, not a panic.
        assert!(!sink(&[]));
    }

    #[test]
    fn null_native_runtime_object_result_preserves_nothing_identity() {
        let state = Arc::new(Mutex::new(WindowsComClientState::default()));

        let object = unsafe {
            bind_native_runtime_object_result_shared(
                &state,
                std::ptr::null_mut(),
                "Excel.Range.Find",
            )
        }
        .expect("null native runtime object should bind as Nothing");

        assert_eq!(object.raw(), 0);
        assert!(
            state.lock().expect("state").bindings.is_empty(),
            "Nothing should not allocate a COM binding"
        );
    }

    #[test]
    fn byref_event_subscription_declines_before_queued_transport() {
        let object = ObjectRef::from_compat_identity(20_222);
        let event = ComMemberToken::new(22);
        let state = Arc::new(Mutex::new(WindowsComClientState::default()));
        let mut binding = ComBinding::new("ByRef.Event.Source".to_string(), 0);
        binding.event_specs.insert(
            event,
            ComEventSpec {
                callback_arity: 1,
                parameter_types: vec![crate::TypeLibParamType::ByRefBoolean],
                path: ComEventPath::Dispatch,
                connection_point_iid: None,
                dispatch_member_id: Some(event.raw()),
            },
        );
        state
            .lock()
            .expect("state")
            .bindings
            .insert(ComObjectToken::new(object.raw()), binding);

        let err = unsafe { super::subscribe_event_shared(&state, object, event) }
            .expect_err("ByRef COM events require synchronous writeback transport");

        assert!(
            err.contains("COM-E-EVENT-BYREF-UNSUPPORTED"),
            "expected stable ByRef event decline, got {err}"
        );
        assert!(
            state.lock().expect("state").subscriptions.is_empty(),
            "declined ByRef events must not leave queued subscriptions behind"
        );
    }

    #[test]
    fn projection_event_callback_args_accept_non_legacy_com_values() {
        let mut binding = ComBinding::new("Test.Object".to_string(), 0);
        binding.event_trigger_specs.insert(
            ComMemberToken::new(7),
            ComEventTriggerSpec {
                event_token: ComMemberToken::new(11),
                callback_arity: 1,
                second_arg_is_incremented: false,
            },
        );
        binding.event_specs.insert(
            ComMemberToken::new(11),
            ComEventSpec {
                callback_arity: 1,
                parameter_types: vec![crate::TypeLibParamType::String],
                path: ComEventPath::Dispatch,
                connection_point_iid: None,
                dispatch_member_id: Some(11),
            },
        );

        let values = event_callback_args_from_invoke_args(
            &binding,
            ComMemberToken::new(7),
            &[ComInvokeArg::positional_value(Variant::from_string(
                BStr::from("payload"),
            ))],
        )
        .expect("projection callback args should be widened from invoke args")
        .expect("event trigger should be recognized");

        assert_eq!(values.0.raw(), 11);
        assert_eq!(values.1, vec![Variant::from_string(BStr::from("payload"))]);
    }

    #[test]
    fn projection_callback_queue_preserves_runtime_object_identity_token() {
        let object = ObjectRef::from_compat_identity(20_111);
        let subscription = crate::ComSubscriptionToken::new(40_111);
        let state = Arc::new(Mutex::new(WindowsComClientState::default()));
        {
            let mut locked = state.lock().expect("state");
            locked.subscriptions.insert(
                subscription,
                ComEventSubscription {
                    object: object.raw(),
                    event: ComMemberToken::new(11),
                    transport: WindowsComSubscriptionTransport::Projection,
                },
            );
        }

        let mut binding = ComBinding::new("Test.Object".to_string(), 0);
        binding.event_trigger_specs.insert(
            ComMemberToken::new(7),
            ComEventTriggerSpec {
                event_token: ComMemberToken::new(11),
                callback_arity: 1,
                second_arg_is_incremented: false,
            },
        );
        binding.event_specs.insert(
            ComMemberToken::new(11),
            ComEventSpec {
                callback_arity: 1,
                parameter_types: vec![crate::TypeLibParamType::String],
                path: ComEventPath::Dispatch,
                connection_point_iid: None,
                dispatch_member_id: Some(11),
            },
        );

        let queued = queue_projection_event_callbacks_shared(
            &state,
            object.clone(),
            &binding,
            ComMemberToken::new(7),
            &[ComInvokeArg::positional_value(Variant::from_string(
                BStr::from("payload"),
            ))],
        )
        .expect("projection callback queue should succeed");
        assert_eq!(queued, 1);

        let payload = state
            .lock()
            .expect("state")
            .take_polled_callback()
            .expect("queued payload");
        assert_eq!(payload.subscription, subscription);
        assert_eq!(payload.object.raw(), object.raw());
        assert_eq!(payload.event.raw(), 11);
        assert_eq!(
            payload
                .args
                .iter()
                .map(|value| value.variant().clone())
                .collect::<Vec<_>>(),
            vec![Variant::from_string(BStr::from("payload"))]
        );
    }

    fn dual_project_class_descriptor(
        name: &str,
    ) -> &'static calcvba_runtime::RuntimeClassDescriptor {
        calcvba_runtime::build_runtime_class_descriptor(&calcvba_runtime::RuntimeClassSpec {
            unit_name: "BridgeStateTest".into(),
            class_index: 0,
            name: name.into(),
            runtime_type_name: None,
            default_interface_iid: None,
            source_interface_iid: None,
            predeclared: false,
            lifecycle: calcvba_runtime::RUNTIME_CLASS_LIFECYCLE_NONE,
            record_members: Vec::new(),
            project_records: Vec::new(),
            fields: Vec::new(),
            as_new_fields: Vec::new(),
            implements: Vec::new(),
            methods: Vec::new(),
            implemented_interfaces: Vec::new(),
            events: Vec::new(),
        })
    }

    #[test]
    fn project_runtime_object_resolves_directly_to_its_own_dual_interface() {
        let descriptor = dual_project_class_descriptor("DirectWidget");
        let object = ObjectRef::from_project_instance(90_002, 0, 0, false, descriptor);
        assert!(object.is_project_instance());
        assert!(object.has_dual_dispatch_vtable());

        let mut state = WindowsComClientState::default();
        let first = resolve_dispatch_for_com_value(&mut state, object.clone())
            .expect("project object should cross as its own IDispatch");
        let second = resolve_dispatch_for_com_value(&mut state, object.clone())
            .expect("project object should return the same pointer every time");

        assert_eq!(first, second);
        assert_eq!(first, object.raw_iunknown().cast::<crate::RawIDispatch>());
    }

    #[test]
    fn project_runtime_object_without_dual_vtable_refuses_wrapper_creation() {
        let descriptor_owner = ObjectRef::from_compat_identity(90_101);
        let object = ObjectRef::from_project_instance(
            90_102,
            90_101,
            0,
            false,
            descriptor_owner.class_descriptor(),
        );
        assert!(object.is_project_instance());
        assert!(!object.has_dual_dispatch_vtable());

        let mut state = WindowsComClientState::default();
        let err = resolve_dispatch_for_com_value(&mut state, object)
            .expect_err("non-dual compat object must not mint a wrapper");
        assert!(err.contains("COM-E-OBJECT-MARSHAL-UNSUPPORTED"));
    }

    #[test]
    fn native_dispatch_result_preserves_direct_project_object_identity() {
        let descriptor = dual_project_class_descriptor("RoundTripWidget");
        let object = ObjectRef::from_project_instance(91_002, 0, 0, false, descriptor);
        let mut state = WindowsComClientState::default();
        let dispatch = resolve_dispatch_for_com_value(&mut state, object.clone())
            .expect("project object should cross as its own IDispatch");

        unsafe {
            crate::add_ref_dispatch(dispatch);
        }
        let rebound = unsafe { bind_native_dispatch_result(&mut state, dispatch, "direct") };

        assert_eq!(rebound.raw(), object.raw());
        assert_eq!(rebound.is_identity(), object.is_identity());
        assert!(rebound.is_project_instance());
        assert!(
            state.bindings.is_empty(),
            "direct project object results should not allocate native COM bindings"
        );
    }

    #[test]
    fn native_runtime_object_result_accepts_direct_project_object() {
        let descriptor = dual_project_class_descriptor("SharedRoundTripWidget");
        let object = ObjectRef::from_project_instance(92_002, 0, 0, false, descriptor);
        let state = Arc::new(Mutex::new(WindowsComClientState::default()));
        let dispatch = {
            let mut locked = state.lock().expect("state");
            resolve_dispatch_for_com_value(&mut locked, object.clone())
                .expect("project object should cross as its own IDispatch")
        };

        unsafe {
            crate::add_ref_dispatch(dispatch);
        }
        let rebound = unsafe {
            bind_native_runtime_object_result_shared(&state, dispatch, "direct")
                .expect("direct project object result should not require a COM binding")
        };

        assert_eq!(rebound.raw(), object.raw());
        assert_eq!(rebound.is_identity(), object.is_identity());
        assert!(rebound.is_project_instance());
        assert!(state.lock().expect("state").bindings.is_empty());
    }
}
