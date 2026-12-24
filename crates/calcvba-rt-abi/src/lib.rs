//! Shared runtime ABI substrate for vm3 and the Cranelift JIT.
//!
//! This crate is intentionally free of Cranelift and interpreter-frame state. It hosts
//! the VM-agnostic cells and helper decisions that both engines must share.

use calcvba_runtime::ObjectRefExt;
mod call_policy;
mod class_descriptor;
mod default_member;
mod library_object;
mod termination;
pub use call_policy::{
    byref_variant_payload, coerce_project_argument, order_project_arguments,
    param_array_write_values, require_byref_type, require_object, validate_project_argument,
    write_param_array_aliases,
};
pub use class_descriptor::{
    MemberAccess, coerce_value_for_runtime_type, decode_native_class_metadata,
    encode_native_class_metadata, hidden_me_receiver_param_count, resolve_project_member_for_call,
    runtime_class_descriptors_for_program, runtime_class_spec_for_program, runtime_invoke_kind,
    runtime_invoke_kind_from_typelib, runtime_member_params, runtime_value_type,
    vba_record_layout_for_program_record,
};
pub use default_member::{
    ClassOperandPick, ObjectMemberRoute, VBA_COLLECTION_ROUTE_KEY, class_operand_pick,
    collection_member_name, document_member_object, has_no_default_value, indexed_object,
    indexes_result, late_write_reads_getter, may_have_default_value, object_member_route,
    object_receiver, project_has_default_get, read_default_value, resolve_project_default_member,
};
pub use library_object::{invoke_library_object, normalize_call_by_name_err_fault};
pub use termination::drain_terminations;

use calcvba_bundle::{NativeImplId, NumericCoerceTarget, NumericMode, StringCompareMode};
use calcvba_eval::arith::{self, ArithError, CmpOp as EvalCmpOp};
use calcvba_eval::typed;
use calcvba_hal::HostServices;
use calcvba_ir::value::{CalcArg, CalcCallArg, CalcConst, CalcOperand, CalcPlace, ErrField};
use calcvba_ir::{BlockId, CalcProgram, CalcTy, ErrorHandler, FuncId};
use calcvba_lib::LibContext;
use calcvba_runtime::object_ref::{ObjectRef, RuntimeClassDescriptor};
use calcvba_runtime::{Utf16String, VarType, Variant, vba_error::error_description};
use std::collections::HashMap;
use std::ffi::c_void;
use std::marker::PhantomData;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::rc::Rc;
use std::slice;
/// The runtime value of an OxIR constant (an operand, or a parameter's declared default).
pub fn ox_const_variant(c: &CalcConst) -> Variant {
    match c {
        CalcConst::Empty => Variant::empty(),
        CalcConst::Null => Variant::null(),
        CalcConst::Nothing => Variant::nothing(),
        CalcConst::Bool(b) => Variant::from_bool(*b),
        CalcConst::I16(n) => Variant::from_i16(*n),
        CalcConst::I32(n) => Variant::from_i32(*n),
        CalcConst::I64(n) => Variant::from_i64(*n),
        CalcConst::F32(bits) => Variant::from_f32(f32::from_bits(*bits)),
        CalcConst::F64(bits) => Variant::from_f64(f64::from_bits(*bits)),
        CalcConst::Currency(scaled) => Variant::from_currency_scaled_i64(*scaled),
        CalcConst::Date(bits) => Variant::from_date_f64(f64::from_bits(*bits)),
        CalcConst::Str(s) => Variant::from_string(s.clone()),
        CalcConst::NullStr => Variant::null_string(),
        // DISP_E_PARAMNOTFOUND: the Missing an omitted argument carries.
        CalcConst::Missing => Variant::from_scode(0x8002_0004u32 as i32),
    }
}

pub mod automatic_events;
mod forms;
pub mod library;
pub mod native_callback;
pub mod native_export;
pub mod object_types;
pub mod outside;
pub mod stack_budget;

/// Coerce an array subscript or ReDim bound to a VBA Long.
pub fn array_subscript(value: &Variant) -> Result<i32, ArithError> {
    arith::int(value).and_then(typed::narrow_i64_to_i32)
}

/// Copy-out to a declared caller slot. Conversion completes before either the
/// caller or a ParamArray element is changed, including checked narrow types.
pub fn coerce_declared_value(value: &Variant, ty: &CalcTy) -> Result<Variant, ArithError> {
    if let Some(target) = declared_numeric_target(ty) {
        return arith::coerce_numeric(value, target);
    }
    match ty {
        CalcTy::Str => arith::coerce_string(value),
        CalcTy::FixedStr(len) => arith::coerce_fixed_string(value, *len as usize),
        _ => Ok(value.clone()),
    }
}

/// [`coerce_declared_value`] of a value the caller gives away: one that needs no conversion is
/// moved, not copied.
pub fn coerce_declared_owned(value: Variant, ty: &CalcTy) -> Result<Variant, ArithError> {
    if *ty == CalcTy::Str && value.vtype() == VarType::String && value.byref_target().is_none() {
        // It stands for the copy that VBA makes.
        if !value.raw_bstr_ptr().is_null() {
            calcvba_runtime::bstr::record_string_build();
        }
        return Ok(value);
    }
    if declared_numeric_target(ty).is_some() || matches!(ty, CalcTy::Str | CalcTy::FixedStr(_)) {
        return coerce_declared_value(&value, ty);
    }
    Ok(value)
}

pub fn declared_numeric_target(ty: &CalcTy) -> Option<NumericCoerceTarget> {
    Some(match ty {
        CalcTy::Byte => NumericCoerceTarget::Byte,
        CalcTy::Integer => NumericCoerceTarget::Integer,
        CalcTy::Long => NumericCoerceTarget::Long,
        CalcTy::LongLong => NumericCoerceTarget::LongLong,
        CalcTy::Single => NumericCoerceTarget::Single,
        CalcTy::Double => NumericCoerceTarget::Double,
        CalcTy::Currency => NumericCoerceTarget::Currency,
        CalcTy::Date => NumericCoerceTarget::Date,
        CalcTy::Bool => NumericCoerceTarget::Boolean,
        _ => return None,
    })
}

/// ObjPtr borrows the object's actual native Automation face when it has one.
/// The source value and host binding retain its lifetime, as in VBA; no pointer
/// registry ownership is added by observing an object's address.
pub fn object_variant_pointer(host: &dyn HostServices, value: &Variant) -> Result<i64, String> {
    #[cfg(target_os = "windows")]
    if let Some(object) = value.as_object_ref()
        && !object.is_nothing_placeholder()
        && !object.is_project_instance()
        && let Ok(pointer) = host.com().retain_native_dispatch_object(object)
    {
        let address = pointer as usize as i64;
        // SAFETY: the adapter returned one owned dispatch reference. Release
        // that extra reference; the original value/binding still owns the object.
        unsafe {
            calcvba_com::release_dispatch(pointer.cast());
        }
        return Ok(address);
    }
    let _ = host;
    match value.vtype() {
        VarType::Empty | VarType::Null => Ok(0),
        VarType::Object => Ok(value
            .as_object_ref()
            .filter(|object| !object.is_nothing_placeholder())
            .map_or(0, |object| object.raw_iunknown() as usize as i64)),
        _ => Err("ObjPtr requires an object reference".to_string()),
    }
}

/// Project-instance ids start above class route keys, matching vm3/vm2 allocation.
pub const INSTANCE_ID_BASE: i32 = 0x1000_0000;

/// A run-time fault carrying the `Err` state it populates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fault {
    pub code: i32,
    pub message: Utf16String,
    pub source: Option<Utf16String>,
    pub help_file: Option<Utf16String>,
    pub help_context: Option<i32>,
}

impl Fault {
    /// A run-time error VBA raises. `Err.Description` is VBA's text for `code`; `detail` is it only
    /// for a number VBA has no text for.
    pub fn new(code: i32, detail: impl AsRef<str>) -> Self {
        Self::described(code, error_description(code, detail.as_ref()))
    }

    /// A broken promise between the engine and its runtime: error 5, saying what broke.
    pub fn internal(detail: impl Into<Utf16String>) -> Self {
        Self::described(5, detail)
    }

    /// A fault whose description is its own: `Err.Raise`'s, or a component's.
    pub fn described(code: i32, message: impl Into<Utf16String>) -> Self {
        Self {
            code,
            message: message.into(),
            source: None,
            help_file: None,
            help_context: None,
        }
    }

    /// A VBA runtime error with its standard description.
    pub fn standard(code: i32) -> Self {
        Self::new(code, default_error_message(code))
    }

    /// A fault from the shared arithmetic/coercion kernel.
    pub fn from_arith(e: ArithError) -> Self {
        Self::new(e.code, e.message)
    }

    /// A bare untyped runtime-helper message: VBA type mismatch (13).
    pub fn from_string(_message: String) -> Self {
        Self::standard(13)
    }

    /// A built-in library error already carries its VBA error code structurally.
    pub fn from_lib(e: calcvba_lib::LibError) -> Self {
        Self {
            code: e.code,
            message: e.message,
            source: None,
            help_file: None,
            help_context: None,
        }
    }

    /// A HAL fault carries the real VBA `Err.Number` recovered from the host when
    /// available, falling back to error 5.
    pub fn from_hal(e: calcvba_hal::HalError) -> Self {
        let info = e.host_error_info.unwrap_or_default();
        Self {
            code: e.host_error_code.unwrap_or(5),
            // What the host itself says, else VBA's text for the number; a host that cannot do
            // it at all says so.
            message: info.description.unwrap_or_else(|| match e.host_error_code {
                Some(code) => error_description(code, &e.message).into(),
                None => e.message.into(),
            }),
            source: info.source,
            help_file: info.help_file,
            help_context: info.help_context.map(|value| value as i32),
        }
    }
}

/// The active `On Error` handler policy of a procedure activation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorMode {
    None,
    ResumeNext,
    Goto(BlockId),
}

/// The seeds a `Resume`/`Resume Next` uses from a caught fault.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResumePoint {
    pub resume: BlockId,
    pub resume_next: BlockId,
    pub handler: ErrorMode,
}

/// The `Err` object's observable state.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ErrState {
    pub number: i32,
    pub description: Utf16String,
    pub source: Utf16String,
    pub help_file: Utf16String,
    pub help_context: i32,
    pub inherit_fields: bool,
}

/// Explicit Err.Raise fields; None preserves omission independently of empty text.
#[derive(Default)]
pub struct RaiseFields {
    pub source: Option<Utf16String>,
    pub description: Option<Utf16String>,
    pub help_file: Option<Utf16String>,
    pub help_context: Option<i32>,
}

/// Error-policy cells saved at an activation boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SavedErrState {
    pub error_mode: ErrorMode,
    pub active_error: Option<ResumePoint>,
}

/// Result of a landing pad's fault-dispatch decision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FaultAction {
    Propagate(Fault),
    ResumeNext(BlockId),
    Handle(BlockId),
}

/// The target form requested by a `Resume` terminator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResumeTarget {
    Same,
    Next,
    Label(BlockId),
}

/// Shared Err/On Error state and routing decisions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ErrEngine {
    pub error_mode: ErrorMode,
    pub active_error: Option<ResumePoint>,
    pub err: ErrState,
    pub erl_line: i32,
    pub last_dll_error: i32,
    pub pending_fault: Option<Fault>,
}

/// A `WithEvents` binding shared by interpreter and JIT event ingress.
pub struct EventBinding {
    pub owner: Variant,
    pub source: Variant,
    pub order: u64,
}

/// Keep one owning copy of each subscription. The reverse index holds only
/// keys, so it neither prolongs object lifetime nor changes finalizer order.
#[derive(Default)]
pub struct EventBindings {
    by_owner: std::collections::BTreeMap<i64, EventBinding>,
    by_source: HashMap<i32, Vec<i64>>,
}

impl EventBindings {
    pub fn is_empty(&self) -> bool {
        self.by_owner.is_empty()
    }

    pub fn get(&self, key: &i64) -> Option<&EventBinding> {
        self.by_owner.get(key)
    }

    fn source(binding: &EventBinding) -> i32 {
        binding
            .source
            .as_object_ref()
            .map_or(0, |object| object.raw())
    }

    pub fn insert(&mut self, key: i64, binding: EventBinding) {
        self.remove(&key);
        self.by_source
            .entry(Self::source(&binding))
            .or_default()
            .push(key);
        self.by_owner.insert(key, binding);
    }

    pub fn remove(&mut self, key: &i64) {
        if let Some(old) = self.by_owner.remove(key) {
            let source = Self::source(&old);
            if let Some(keys) = self.by_source.get_mut(&source) {
                keys.retain(|held| held != key);
                if keys.is_empty() {
                    self.by_source.remove(&source);
                }
            }
        }
    }

    pub fn disconnect_owner(&mut self, owner: i32) {
        let first = i64::from(owner) << 32;
        let range = first..=first | 0xffff_ffff;
        while let Some((&key, _)) = self.by_owner.range(range.clone()).next() {
            self.remove(&key);
        }
    }

    /// A raw ID can be shared by outside objects. Callers still apply their
    /// identity test and snapshot the targets before entering the first handler.
    pub fn for_source(&self, raw: i32) -> impl Iterator<Item = (&i64, &EventBinding)> {
        self.by_source
            .get(&raw)
            .into_iter()
            .flatten()
            .map(|key| (key, &self.by_owner[key]))
    }
}

/// A WithEvents variable's sink advised on a COM source (step 8c): the sink delivers its events
/// synchronously to the running program for this subscription. Dropping it unadvises the sink.
pub struct ComEventConnection {
    pub connection: Box<dyn calcvba_com::call::ComEventConnection>,
    /// The instance holding the WithEvents variable (`Me` of its handlers).
    pub owner: Variant,
    /// The program whose routes name the handlers.
    pub program: usize,
    /// The WithEvents binding token the routes are keyed by.
    pub binding: i32,
}

/// A COM event as a call of its WithEvents handler: `me` is the instance holding the variable;
/// `args` are the event arguments prepared for the handler's parameters.
pub struct EventHandlerCall {
    pub program: usize,
    pub handler: usize,
    pub me: Variant,
    pub args: Vec<Variant>,
}

/// Host sink registered by COM server/export code for project `RaiseEvent` fan-out.
pub type ProjectEventSink<'h> =
    Box<dyn FnMut(ObjectRef, i32, Vec<Variant>) -> Result<(), String> + 'h>;

/// An abort that ends the whole run. A reentrant COM event records its abort
/// here until the host call returns, since it cannot unwind through the host
/// (Excel probes events8 and events8end).
#[derive(Debug, Clone)]
pub enum RunAbort {
    /// An error the handler left unhandled: a top-level run-time error, whatever `On Error` the
    /// code that fired the event had.
    Fault(Fault),
    /// A procedure failed to compile before any of its statements ran.
    Compile(String),
    /// `End` in the handler: the rest of the handler, the code after the call that fired the
    /// event and the callers all stop at once.
    End,
    /// The host gave the run up while it waited: as `End`, and no `Class_Terminate` runs. The
    /// project keeps its variables.
    GivenUp,
}

impl RunAbort {
    /// The ABI status a compiled caller returns for it: `ST_ABORT` or `ST_HALT`.
    pub fn status(&self) -> i32 {
        match self {
            Self::Fault(_) | Self::Compile(_) => ST_ABORT,
            Self::End | Self::GivenUp => ST_HALT,
        }
    }
}

pub fn deferred_compile_message(args: &[Variant]) -> String {
    args.first().and_then(Variant::as_bstr).map_or_else(
        || "Procedure failed to compile".into(),
        |text| text.as_str(),
    )
}

/// Shared event fabric state. Procedure execution remains engine-owned; the cells that
/// describe subscriptions, ordering, and host sinks are VM-agnostic session state.
#[derive(Default)]
pub struct EventFabric<'h> {
    pub automatic: Rc<std::cell::RefCell<automatic_events::AutomaticEventState>>,
    /// By owner and variable: the owner's number is the upper half of the key.
    pub withevents: EventBindings,
    pub next_withevents_order: u64,
    /// WithEvents sinks advised on COM sources, by WithEvents key.
    pub com_connections: HashMap<i64, ComEventConnection>,
    /// How a procedure VBA code re-entered through a host call (a WithEvents handler) ended the
    /// whole run. Taken when the host call that delivered the event returns.
    pub pending_abort: Option<RunAbort>,
    pub withevents_iters: Vec<(Vec<ObjectRef>, usize)>,
    pub project_event_sink: Option<ProjectEventSink<'h>>,
}

impl EventFabric<'_> {
    /// How many WithEvents variables of an object are connected.
    pub fn connected_variables(&self, owner: i32) -> usize {
        let first = i64::from(owner) << 32;
        self.withevents
            .by_owner
            .range(first..=first | 0xffff_ffff)
            .count()
    }
}

/// Synchronous engine callback used by the runtime for VBA procedure activation.
///
/// # Safety
/// The installer must keep `ctx` live on the installing thread until the bridge is
/// cleared and through every callback already in flight when it is cleared. A non-null
/// `me` points to an initialized `Variant` that is readable only for the duration of
/// the call and must not be retained. The callback must validate the program/procedure
/// indexes, must not unwind across the C ABI boundary, and must not replace or clear
/// its installed bridge before the enclosing runtime callback sequence returns. It may
/// synchronously re-enter the runtime using the same execution state. It returns one
/// of the runtime `ST_*` status codes; a nonzero `suppress` requests the engine's
/// existing suppressed-fault activation behavior.
pub type ProcInvokeFn = unsafe extern "C" fn(
    ctx: *mut c_void,
    target_prog: usize,
    proc: usize,
    me: *const Variant,
    suppress: i32,
) -> i32;

#[derive(Clone, Copy)]
struct ProcInvokeBridge {
    ctx: *mut c_void,
    invoke: ProcInvokeFn,
}

struct PredeclaredInitCallback {
    bridge: ProcInvokeBridge,
    proc: usize,
}

struct PredeclaredInitPlan {
    value: Variant,
    callback: Option<PredeclaredInitCallback>,
}

impl ExecState<'_> {
    /// The source interface (an IID in registry form) a WithEvents binding in `program` advises a
    /// sink on: the declared type's, from the routes' type-library metadata (design doc, step 8c).
    /// `None` when the binding's class handles no event of it, so no sink is needed.
    ///
    /// Advising is a host call, which may deliver events: the caller makes it with no borrow of
    /// this state held, then records the connection ([`Self::insert_com_connection`]).
    pub fn com_event_interface(&self, program: usize, binding: i32) -> Option<String> {
        self.programs
            .get(program)?
            .program
            .com_event_interface(binding)
            .map(str::to_owned)
    }

    /// Records an advised WithEvents sink.
    pub fn insert_com_connection(&mut self, key: i64, connection: ComEventConnection) {
        self.events.com_connections.insert(key, connection);
    }

    /// Takes the sinks of the WithEvents keys `selected` selects (rebinding, `Set x = Nothing`, the
    /// owner cleared or terminated). Dropping them unadvises them, a host call: the caller drops
    /// them with no borrow of this state held.
    #[must_use = "dropping the connections unadvises them"]
    pub fn take_com_connections(
        &mut self,
        selected: impl Fn(i64) -> bool,
    ) -> Vec<ComEventConnection> {
        let keys: Vec<i64> = self
            .events
            .com_connections
            .keys()
            .copied()
            .filter(|key| selected(*key))
            .collect();
        keys.into_iter()
            .filter_map(|key| self.events.com_connections.remove(&key))
            .collect()
    }

    /// The handler call for COM event `dispid` on WithEvents subscription `key`, as VBA binds it:
    /// for a ByRef parameter a `VT_BYREF` argument is passed as the reference (the server's
    /// storage) and any other argument as a local copy; ByVal parameters get copies of the values.
    /// `None` when the subscription is gone or routes no handler for the event.
    pub fn com_event_call(
        &self,
        key: u64,
        dispid: i32,
        args: &[Variant],
    ) -> Option<EventHandlerCall> {
        let connection = self.events.com_connections.get(&(key as i64))?;
        let loaded = self.programs.get(connection.program)?;
        // A native route names its event by the type library's token; the sink sees the DISPID.
        let handler = loaded
            .program
            .event_routes
            .iter()
            .find(|route| {
                route.binding == connection.binding
                    && route
                        .native
                        .as_ref()
                        .is_some_and(|native| native.dispatch_member_id == Some(dispid))
            })?
            .handler;
        let function = loaded.program.funcs.get(handler)?;
        let args = args
            .iter()
            .enumerate()
            .map(|(index, arg)| {
                // Local 0 is the handler's `Me`; event argument `index` is local `index + 1`.
                let by_ref = function
                    .locals
                    .get(index + 1)
                    .and_then(|local| local.param.as_ref())
                    .is_some_and(|param| param.by_ref);
                if by_ref && arg.byref_target().is_some() {
                    arg.clone_reference()
                } else {
                    // Cloning a reference reads its target (VariantCopyInd).
                    arg.clone()
                }
            })
            .collect();
        Some(EventHandlerCall {
            program: connection.program,
            handler,
            me: connection.owner.clone(),
            args,
        })
    }
}

/// One linked VBA project image's mutable runtime tables.
pub struct LoadedProgram<'h> {
    pub program: &'h CalcProgram,
    pub globals: Vec<Variant>,
    pub class_descriptors: Vec<&'static RuntimeClassDescriptor>,
    pub predeclared_singletons: HashMap<usize, Variant>,
    pub event_routes: HashMap<(i32, i32), usize>,
}
/// Raw class-allocation fields share the same same-thread session lease as the
/// typed global/Err pointers. No complete ExecState borrow spans a callback.
pub struct TypedClassContext {
    automatic: Rc<std::cell::RefCell<automatic_events::AutomaticEventState>>,
    default_lease: std::rc::Weak<()>,
    next: *mut i32,
    pub draining: *mut bool,
    pub owner: calcvba_runtime::object_owner::RuntimeObjectOwner,
    descriptors: Vec<Vec<&'static RuntimeClassDescriptor>>,
    singletons: Vec<*mut HashMap<usize, Variant>>,
}
/// Canonical default slots without an allocator or a retained runtime owner.
/// Hosts must lease the originating session before touching the raw maps.
pub struct DefaultInstanceContext {
    lease: std::rc::Weak<()>,
    descriptors: Vec<Vec<&'static RuntimeClassDescriptor>>,
    singletons: Vec<*mut HashMap<usize, Variant>>,
}
impl DefaultInstanceContext {
    pub fn is_alive(&self) -> bool {
        self.lease.upgrade().is_some()
    }
    pub fn find_predeclared_class(&self, name: &str) -> Option<(usize, usize)> {
        let entry = self.descriptors.len().checked_sub(1)?;
        let (unit_name, bare) = name
            .rsplit_once('.')
            .map_or((None, name), |(unit, class)| (Some(unit), class));
        for (unit, classes) in self.descriptors.iter().enumerate() {
            if unit_name.is_none() && unit != entry {
                continue;
            }
            for (class, descriptor) in classes.iter().enumerate() {
                if descriptor.predeclared
                    && descriptor.name.eq_ignore_ascii_case(bare)
                    && unit_name.is_none_or(|name| {
                        descriptor
                            .project_identity
                            .is_some_and(|identity| identity.unit_name.eq_ignore_ascii_case(name))
                    })
                {
                    return Some((unit, class));
                }
            }
        }
        None
    }
    /// # Safety
    /// The originating session and its canonical maps remain live and leased on
    /// this thread. No map borrow may span a callback or another map operation.
    pub unsafe fn predeclared(&self, unit: usize, class: usize) -> Option<Variant> {
        let map = *self.singletons.get(unit)?;
        // SAFETY: the caller leases this exact canonical map.
        unsafe { (&*map).get(&class).cloned() }
    }
    /// # Safety
    /// Same live, same-thread map lease as predeclared. Expected retains the
    /// object while its default owner is removed; this operation runs no VBA.
    pub unsafe fn clear_predeclared_if_same(
        &self,
        unit: usize,
        class: usize,
        expected: &ObjectRef,
    ) -> bool {
        let Some(map) = self.singletons.get(unit).copied() else {
            return false;
        };
        // SAFETY: these bounded map borrows end before releasing the old owner.
        let matches = unsafe { (&*map).get(&class) }
            .and_then(Variant::as_object_ref)
            .is_some_and(|object| object.raw_iunknown() == expected.raw_iunknown());
        if !matches {
            return false;
        }
        // SAFETY: the preceding shared map borrow ended; no callback spans this
        // exclusive removal. Dropping the owner can only queue termination.
        let old = unsafe { (&mut *map).remove(&class) };
        drop(old);
        true
    }
}
impl TypedClassContext {
    pub fn default_instances(&self) -> DefaultInstanceContext {
        DefaultInstanceContext {
            lease: self.default_lease.clone(),
            descriptors: self.descriptors.clone(),
            singletons: self.singletons.clone(),
        }
    }
    /// # Safety
    /// The canonical session maps stay leased on this thread; no reference is retained.
    pub unsafe fn predeclared(&self, unit: usize, class: usize) -> Option<Variant> {
        let map = *self.singletons.get(unit)?;
        // SAFETY: inherited short canonical-map access contract.
        unsafe { (&*map).get(&class).cloned() }
    }
    /// # Safety
    /// Same canonical map lease; replacing a value must not overlap another map access.
    pub unsafe fn set_predeclared(
        &self,
        unit: usize,
        class: usize,
        value: Variant,
    ) -> Result<(), i32> {
        let map = *self.singletons.get(unit).ok_or(5)?;
        // SAFETY: short exclusive map access ends before the old owner is released.
        let old = unsafe { (&mut *map).insert(class, value) };
        drop(old);
        Ok(())
    }
    /// # Safety
    /// The originating execution state stays leased and uniquely executes on
    /// this thread; reset/disposal cannot overlap this brief allocation.
    pub unsafe fn allocate(
        &self,
        unit: usize,
        class: usize,
        terminate: bool,
    ) -> Result<calcvba_runtime::ObjectRef, i32> {
        let descriptor = *self
            .descriptors
            .get(unit)
            .and_then(|p| p.get(class))
            .ok_or(5)?;
        // SAFETY: caller retains the exact canonical identity counter field.
        let id = unsafe { *self.next };
        let next = id.checked_add(1).ok_or(7)?;
        // SAFETY: publish the next identity without retaining a state borrow.
        unsafe {
            *self.next = next;
        }
        Ok(calcvba_runtime::ObjectRef::from_project_instance(
            id,
            class as i32,
            unit as i32,
            terminate,
            descriptor,
        ))
    }
}

/// Shared procedure invocation seam used by host/event ingress and future JIT tiering.
///
/// The implementor owns frames and instruction dispatch. The ABI layer owns only the
/// call boundary shape: target project, procedure id, optional `Me`/argument values,
/// fault suppression policy, and result carrier.
pub trait ProcInvoker {
    type Error;

    fn invoke_proc_with_values(
        &mut self,
        target_prog: usize,
        proc: FuncId,
        me: Variant,
        args: Vec<Variant>,
        suppress: bool,
    ) -> Result<Variant, Self::Error>;

    fn invoke_callback_proc_with_values(
        &mut self,
        target_prog: usize,
        proc: FuncId,
        args: Vec<Variant>,
        suppress: bool,
    ) -> Result<Variant, Self::Error>;

    fn maybe_drain(&mut self);
}

/// VBA `VariantChanged` equality predicate used by compound ByRef copy-out guards.
pub fn variant_changed(current: &Variant, original: &Variant) -> bool {
    current != original
}

pub enum MarshalArgRef<'a> {
    Operand(&'a CalcOperand),
    ByRef(&'a CalcPlace),
}

/// Collect an `OxArg` list into by-value `Variant` arguments using engine-owned readers.
pub fn marshal_ox_args<E>(
    args: &[CalcArg],
    mut read: impl FnMut(MarshalArgRef<'_>) -> Result<Variant, E>,
    omitted: impl Fn() -> Variant,
) -> Result<Vec<Variant>, E> {
    args.iter()
        .map(|arg| match arg {
            CalcArg::ByVal(op) => read(MarshalArgRef::Operand(op)),
            CalcArg::ByRef(place) => read(MarshalArgRef::ByRef(place)),
            CalcArg::Omitted => Ok(omitted()),
        })
        .collect()
}

/// Collect an `OxCallArg` list into by-value native/library arguments.
pub fn marshal_ox_call_args<E>(
    args: &[CalcCallArg],
    mut read: impl FnMut(MarshalArgRef<'_>) -> Result<Variant, E>,
    omitted: impl Fn() -> Variant,
) -> Result<Vec<Variant>, E> {
    args.iter()
        .map(|arg| match arg {
            CalcCallArg::Operand(op) | CalcCallArg::ByValOverride(op) => {
                read(MarshalArgRef::Operand(op))
            }
            CalcCallArg::ByRef(place) => read(MarshalArgRef::ByRef(place)),
            CalcCallArg::Omitted => Ok(omitted()),
            CalcCallArg::Named { value, .. } => read(MarshalArgRef::Operand(value)),
            CalcCallArg::Const(value) => Ok(Variant::from_i32(*value)),
        })
        .collect()
}

/// A host budget in OxIR basic-block entries, shared across calls. Compiled code charges
/// `remaining` itself, one per block entry; an unlimited budget counts down from `u64::MAX`.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StepBudget {
    remaining: u64,
    limited: bool,
}

/// What the callbacks of a host call left: the steps they used, the steps the host gave the run
/// beyond those it had, and an error that an event handler left unhandled.
#[must_use]
pub struct CallbacksEnd {
    spent: u64,
    given: u64,
    unhandled: Option<calcvba_host_api::UnhandledEventFailure>,
}

impl StepBudget {
    /// Byte offset of the count compiled code decrements.
    pub const REMAINING_OFFSET: usize = std::mem::offset_of!(StepBudget, remaining);

    pub const fn new(limit: Option<u64>) -> Self {
        match limit {
            Some(remaining) => Self {
                remaining,
                limited: true,
            },
            None => Self {
                remaining: u64::MAX,
                limited: false,
            },
        }
    }

    /// The entries left, or `None` without a limit.
    #[inline]
    pub const fn limit(&self) -> Option<u64> {
        if self.limited {
            Some(self.remaining)
        } else {
            None
        }
    }

    /// Lend the current limit to typed callbacks during a synchronous host call. The engine
    /// settles the end of the call ([`ExecState::settle_callbacks`]), since a reentrant procedure
    /// on the running executor can also spend steps during the call. No executor borrow may span
    /// it.
    pub fn with_callbacks<T>(self, call: impl FnOnce() -> T) -> (T, CallbacksEnd) {
        let start = self.limit().unwrap_or(u64::MAX);
        let mut context = calcvba_host_api::TypedContext {
            remaining_blocks: start,
        };
        let result = calcvba_host_api::with_native_call(&mut context, call);
        let end = CallbacksEnd {
            spent: start.saturating_sub(context.remaining_blocks),
            given: context.remaining_blocks.saturating_sub(start),
            unhandled: calcvba_host_api::take_unhandled_event_failure(&context),
        };
        (result, end)
    }

    fn give(&mut self, steps: u64) {
        self.remaining = self.remaining.saturating_add(steps);
    }

    /// Whether `steps` more entries may run.
    #[inline]
    pub const fn allows(&self, steps: u64) -> bool {
        !self.limited || self.remaining >= steps
    }

    #[inline]
    fn consume(&mut self, steps: u64) -> bool {
        if self.remaining >= steps {
            self.remaining -= steps;
            return true;
        }
        self.remaining = if self.limited { 0 } else { u64::MAX };
        !self.limited
    }
}

/// VM-agnostic observable execution state shared by vm3 and the JIT.
///
/// This is deliberately not an interpreter frame. Stack slots, instruction pointers,
/// `For Each` cursors, and other engine-private execution mechanics stay in the owning
/// engine. Cross-engine runtime state lives here.
pub struct ExecState<'h> {
    // Drop this lease before dropping the canonical maps and their owners.
    default_instance_lease: Rc<()>,
    /// The host's budget, charged by both engines and by compiled code.
    pub steps: StepBudget,
    pub programs: Vec<LoadedProgram<'h>>,
    pub default_error_source: String,
    /// Heap-stable canonical Err state. Typed continuations retain its raw
    /// authority across short borrows of the enclosing session during reentry.
    pub err_engine: Box<ErrEngine>,
    pub events: EventFabric<'h>,
    pub lib: Box<LibContext>,
    pub host: &'h dyn HostServices,
    proc_invoker: Option<ProcInvokeBridge>,
    pub next_instance_id: i32,
    pub draining: bool,
    /// Per-execution cache for late-bound project member dispatch plans (dc-yqq0.22).
    pub dispatch_plan_cache: calcvba_runtime::RuntimeDispatchPlanCache,
    _not_send: PhantomData<Rc<()>>,
    pub object_owner: calcvba_runtime::object_owner::RuntimeObjectOwner,
}

/// Byte offset of [`ExecState::steps`] for compiled code.
pub const EXEC_STEPS_OFFSET: usize = std::mem::offset_of!(ExecState<'static>, steps);

impl<'h> ExecState<'h> {
    pub fn default_instance_context(&mut self) -> DefaultInstanceContext {
        DefaultInstanceContext {
            lease: Rc::downgrade(&self.default_instance_lease),
            descriptors: self
                .programs
                .iter()
                .map(|p| p.class_descriptors.clone())
                .collect(),
            singletons: self
                .programs
                .iter_mut()
                .map(|p| &raw mut p.predeclared_singletons)
                .collect(),
        }
    }
    pub fn typed_class_context(&mut self) -> Option<TypedClassContext> {
        if self.programs.iter().all(|p| p.class_descriptors.is_empty()) {
            return None;
        }
        Some(TypedClassContext {
            automatic: self.events.automatic.clone(),
            default_lease: Rc::downgrade(&self.default_instance_lease),
            next: &raw mut self.next_instance_id,
            draining: &raw mut self.draining,
            owner: self.object_owner.clone(),
            descriptors: self
                .programs
                .iter()
                .map(|p| p.class_descriptors.clone())
                .collect(),
            singletons: self
                .programs
                .iter_mut()
                .map(|program| &raw mut program.predeclared_singletons)
                .collect(),
        })
    }
    pub fn new(host: &'h dyn HostServices) -> Self {
        Self {
            default_instance_lease: Rc::new(()),
            object_owner: calcvba_runtime::object_owner::RuntimeObjectOwner::current(),
            steps: StepBudget::new(None),
            programs: Vec::new(),
            default_error_source: "VBAProject".to_string(),
            err_engine: Box::default(),
            events: EventFabric::default(),
            lib: Box::default(),
            host,
            proc_invoker: None,
            next_instance_id: INSTANCE_ID_BASE,
            draining: false,
            dispatch_plan_cache: calcvba_runtime::RuntimeDispatchPlanCache::new(),
            _not_send: PhantomData,
        }
    }

    /// Charge one bounded execution checkpoint. Exhaustion is a host abort,
    /// never a catchable VBA error, so On Error cannot defeat a host budget.
    #[inline]
    pub fn consume_execution_step(&mut self) -> bool {
        self.consume_execution_steps(1)
    }

    /// Charge `steps` bounded execution checkpoints in one check (used when fused
    /// bytecode hops over empty jump blocks or a loop header chain).
    #[inline]
    pub fn consume_execution_steps(&mut self, steps: u64) -> bool {
        self.steps.consume(steps) || !calcvba_hal::wait::allowed() && self.go_on()
    }

    /// Where a run cannot park, it goes on when its host lets it (`calcvba_hal::wait::slices`).
    #[cold]
    fn go_on(&mut self) -> bool {
        let more = calcvba_hal::wait::more_steps();
        if more.is_some() {
            self.steps = StepBudget::new(more);
        }
        more.is_some()
    }

    /// Charges a host call for its callbacks. An error a handler left unhandled ends the run
    /// ([`EventFabric::pending_abort`]), also a handler of another project. `false`: the budget
    /// is used up.
    pub fn settle_callbacks(&mut self, end: CallbacksEnd) -> bool {
        use calcvba_host_api::UnhandledEventFailure;
        if let Some(UnhandledEventFailure::Runtime(fault)) = &end.unhandled
            && fault.number == -1
        {
            // The handler ran on this budget and used it up.
            self.steps.consume(end.spent);
            return false;
        }
        self.steps.give(end.given);
        if let Some(failure) = end.unhandled {
            self.events
                .pending_abort
                .get_or_insert_with(|| match failure {
                    UnhandledEventFailure::Runtime(fault) => RunAbort::Fault(Fault {
                        code: fault.number,
                        message: fault.description.into(),
                        source: fault.source.map(Into::into),
                        help_file: fault.help_file.map(Into::into),
                        help_context: fault.help_context,
                    }),
                    UnhandledEventFailure::Compile(message) => RunAbort::Compile(message),
                });
        }
        self.steps.consume(end.spent) || self.go_on()
    }
}

/// C-ABI status code: operation completed.
pub const ST_OK: i32 = 0;
/// C-ABI status code: VBA fault payload was seated into [`ExecState`].
pub const ST_FAULT: i32 = 1;
/// C-ABI status code: VBA `End`/halt propagation.
pub const ST_HALT: i32 = 2;
/// Host execution budget exhausted; bypass VBA fault handlers while unwinding.
pub const ST_ABORT: i32 = 3;

pub const RT_ARITH_ADD: u32 = 1;
pub const RT_ARITH_SUB: u32 = 2;
pub const RT_ARITH_MUL: u32 = 3;
pub const RT_ARITH_DIV: u32 = 4;
pub const RT_ARITH_INT_DIV: u32 = 5;
pub const RT_ARITH_MOD: u32 = 6;
pub const RT_ARITH_POW: u32 = 7;

pub const RT_LOGIC_AND: u32 = 1;
pub const RT_LOGIC_OR: u32 = 2;
pub const RT_LOGIC_XOR: u32 = 3;
pub const RT_LOGIC_EQV: u32 = 4;
pub const RT_LOGIC_IMP: u32 = 5;

pub const RT_COMPARE_EQ: u32 = 1;
pub const RT_COMPARE_NE: u32 = 2;
pub const RT_COMPARE_LT: u32 = 3;
pub const RT_COMPARE_LE: u32 = 4;
pub const RT_COMPARE_GT: u32 = 5;
pub const RT_COMPARE_GE: u32 = 6;

pub const RT_STRING_COMPARE_BINARY: u32 = 0;
pub const RT_STRING_COMPARE_TEXT: u32 = 1;

pub const RT_NUMERIC_WIDENING: u32 = 0;
pub const RT_NUMERIC_CHECKED_BYTE: u32 = 1;
pub const RT_NUMERIC_CHECKED_INTEGER: u32 = 2;
pub const RT_NUMERIC_CHECKED_LONG: u32 = 3;
pub const RT_NUMERIC_CHECKED_LONGLONG: u32 = 4;
pub const RT_NUMERIC_CHECKED_SINGLE: u32 = 5;
pub const RT_NUMERIC_CHECKED_DOUBLE: u32 = 6;
pub const RT_NUMERIC_CHECKED_CURRENCY: u32 = 7;
pub const RT_NUMERIC_CHECKED_DATE: u32 = 8;
pub const RT_NUMERIC_CHECKED_BOOLEAN: u32 = 9;

pub const RT_FAULT_DISP_UNWIND: i32 = 0;
pub const RT_FAULT_DISP_RESUME_NEXT: i32 = 1;
pub const RT_FAULT_DISP_HANDLER: i32 = 2;

pub const RT_ERROR_HANDLER_GOTO_0: u32 = 0;
pub const RT_ERROR_HANDLER_RESUME_NEXT: u32 = 1;
pub const RT_ERROR_HANDLER_GOTO_LABEL: u32 = 2;
pub const RT_ERROR_HANDLER_GOTO_MINUS_1: u32 = 3;

pub const RT_ERR_FIELD_NUMBER: u32 = 0;
pub const RT_ERR_FIELD_DESCRIPTION: u32 = 1;
pub const RT_ERR_FIELD_SOURCE: u32 = 2;
pub const RT_ERR_FIELD_HELP_FILE: u32 = 3;
pub const RT_ERR_FIELD_HELP_CONTEXT: u32 = 4;
pub const RT_ERR_FIELD_LAST_DLL_ERROR: u32 = 5;

pub const RT_RESUME_SAME: u32 = 0;
pub const RT_RESUME_NEXT: u32 = 1;
pub const RT_RESUME_LABEL: u32 = 2;

const RT_ERROR_MODE_NONE: u32 = 0;
const RT_ERROR_MODE_RESUME_NEXT: u32 = 1;
const RT_ERROR_MODE_GOTO: u32 = 2;

#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RtSavedErrState {
    pub error_mode_kind: u32,
    pub error_mode_block: u32,
    pub active_error_present: u32,
    pub active_resume: u32,
    pub active_resume_next: u32,
    pub active_handler_kind: u32,
    pub active_handler_block: u32,
}

/// Opaque raw pointer type used by C-ABI shims.
///
/// A non-null pointer of this type is valid only when produced by [`exec_state_as_raw`]
/// from a live, uniquely borrowed [`ExecState`] that remains on the originating thread
/// for the entire helper call. Generated code may pass null to obtain `ST_FAULT`, but
/// any other invalid, stale, misaligned, aliased, or cross-thread state pointer violates
/// the helper contract. Likewise, every non-null value/input pointer must be aligned and
/// readable as its declared type for the documented extent, every non-null output pointer
/// must be aligned, initialized as its declared type, and uniquely writable, and pointer
/// ranges must not overlap in a way that violates
/// Rust aliasing. Pointer/length pairs must describe one allocated object and lengths must
/// fit that allocation. Unless a helper explicitly transfers or releases a value, the
/// caller retains ownership and all borrows end when the synchronous call returns.
///
/// Safe Rust cannot invoke these entry points directly:
///
/// ```compile_fail
/// use calcvba_rt_abi::rt_err_clear;
///
/// let _ = rt_err_clear(std::ptr::null_mut());
/// ```
pub enum RawExecState {}

pub fn exec_state_as_raw(state: &mut ExecState<'_>) -> *mut RawExecState {
    state as *mut ExecState<'_> as *mut RawExecState
}

fn with_status(work: impl FnOnce() -> i32) -> i32 {
    catch_unwind(AssertUnwindSafe(work)).unwrap_or(ST_FAULT)
}

/// Reconstitutes the typed execution state behind an ABI handle.
///
/// # Safety
/// `state` must be null or must be the exact pointer returned by [`exec_state_as_raw`]
/// for a live, uniquely borrowed, same-thread [`ExecState`] that remains valid for `'a`.
/// No other access to that state may overlap the returned mutable borrow.
unsafe fn state_from_raw<'a>(state: *mut RawExecState) -> Option<&'a mut ExecState<'a>> {
    if state.is_null() {
        None
    } else {
        // SAFETY: this is the pointer conversion whose complete validity, lifetime,
        // alignment, same-thread, and exclusivity obligations are imposed on the caller.
        Some(unsafe { &mut *(state as *mut ExecState<'a>) })
    }
}

/// Ends a run that the host gave up while it waited, and returns the status that unwinds it.
///
/// # Safety
/// As for [`seat_fault`].
pub unsafe fn give_up(state: *mut RawExecState) -> i32 {
    // SAFETY: the caller's contract.
    if let Some(exec) = unsafe { state_from_raw(state) } {
        exec.events.pending_abort = Some(RunAbort::GivenUp);
    }
    ST_HALT
}

/// Records `fault` in an ABI execution state and returns `ST_FAULT`.
///
/// # Safety
/// `state` must be null or be the live same-thread handle from [`exec_state_as_raw`]
/// with exclusive access to the execution state during this call.
pub unsafe fn seat_fault(state: *mut RawExecState, fault: Fault) -> i32 {
    // SAFETY: the caller upholds `state_from_raw`'s contract; that function performs
    // only the null check and pointer conversion, not runtime pointer validation.
    if let Some(state) = unsafe { state_from_raw(state) } {
        state
            .err_engine
            .raise(fault, state.default_error_source.clone());
    }
    ST_FAULT
}

/// Assigns a typed result through an ABI output pointer.
///
/// # Safety
/// `state` must be null or satisfy [`state_from_raw`]'s contract. If non-null, `out`
/// must be aligned, writable, uniquely accessible, and initialized as a valid `T` so
/// assignment may replace its prior value. It must remain live for this call.
unsafe fn write_out<T>(state: *mut RawExecState, out: *mut T, value: T) -> i32 {
    if out.is_null() {
        // SAFETY: the caller upholds the execution-state contract even when output
        // validation fails and a fault must be recorded.
        return unsafe { seat_fault(state, Fault::internal("runtime ABI output pointer is null")) };
    }
    // SAFETY: null was rejected and the caller guarantees `out` names aligned,
    // initialized, uniquely writable storage for `T` for this assignment.
    unsafe {
        *out = value;
    }
    ST_OK
}

/// Borrows a typed input through an ABI pointer.
///
/// # Safety
/// `state` must be null or satisfy [`state_from_raw`]'s contract. If non-null, `input`
/// must be aligned, initialized as a valid `T`, readable for `'a`, and not overlap any
/// mutable access for the duration of the returned borrow.
unsafe fn read_in<'a, T>(
    state: *mut RawExecState,
    input: *const T,
    name: &str,
) -> Result<&'a T, i32> {
    if input.is_null() {
        // SAFETY: the caller upholds the execution-state contract even when input
        // validation fails and a fault must be recorded.
        Err(unsafe {
            seat_fault(
                state,
                Fault::internal(format!("runtime ABI {name} pointer is null")),
            )
        })
    } else {
        // SAFETY: null was rejected and the ABI requires `input` to name a live `T`.
        Ok(unsafe { &*input })
    }
}

/// Decode the numeric regime compiled code passes.
#[inline]
pub fn numeric_mode_from_raw(raw: u32) -> Result<NumericMode, Fault> {
    let mode = match raw {
        RT_NUMERIC_WIDENING => NumericMode::Widening,
        RT_NUMERIC_CHECKED_BYTE => NumericMode::Checked(NumericCoerceTarget::Byte),
        RT_NUMERIC_CHECKED_INTEGER => NumericMode::Checked(NumericCoerceTarget::Integer),
        RT_NUMERIC_CHECKED_LONG => NumericMode::Checked(NumericCoerceTarget::Long),
        RT_NUMERIC_CHECKED_LONGLONG => NumericMode::Checked(NumericCoerceTarget::LongLong),
        RT_NUMERIC_CHECKED_SINGLE => NumericMode::Checked(NumericCoerceTarget::Single),
        RT_NUMERIC_CHECKED_DOUBLE => NumericMode::Checked(NumericCoerceTarget::Double),
        RT_NUMERIC_CHECKED_CURRENCY => NumericMode::Checked(NumericCoerceTarget::Currency),
        RT_NUMERIC_CHECKED_DATE => NumericMode::Checked(NumericCoerceTarget::Date),
        RT_NUMERIC_CHECKED_BOOLEAN => NumericMode::Checked(NumericCoerceTarget::Boolean),
        _ => return Err(Fault::internal(format!("unknown numeric mode {raw}"))),
    };
    Ok(mode)
}

pub fn numeric_target_from_raw(raw: u32) -> Result<NumericCoerceTarget, Fault> {
    let target = match raw {
        RT_NUMERIC_CHECKED_BYTE => NumericCoerceTarget::Byte,
        RT_NUMERIC_CHECKED_INTEGER => NumericCoerceTarget::Integer,
        RT_NUMERIC_CHECKED_LONG => NumericCoerceTarget::Long,
        RT_NUMERIC_CHECKED_LONGLONG => NumericCoerceTarget::LongLong,
        RT_NUMERIC_CHECKED_SINGLE => NumericCoerceTarget::Single,
        RT_NUMERIC_CHECKED_DOUBLE => NumericCoerceTarget::Double,
        RT_NUMERIC_CHECKED_CURRENCY => NumericCoerceTarget::Currency,
        RT_NUMERIC_CHECKED_DATE => NumericCoerceTarget::Date,
        RT_NUMERIC_CHECKED_BOOLEAN => NumericCoerceTarget::Boolean,
        _ => return Err(Fault::internal(format!("unknown numeric target {raw}"))),
    };
    Ok(target)
}

fn compare_op_from_raw(raw: u32) -> Result<EvalCmpOp, Fault> {
    let op = match raw {
        RT_COMPARE_EQ => EvalCmpOp::Eq,
        RT_COMPARE_NE => EvalCmpOp::Ne,
        RT_COMPARE_LT => EvalCmpOp::Lt,
        RT_COMPARE_LE => EvalCmpOp::Le,
        RT_COMPARE_GT => EvalCmpOp::Gt,
        RT_COMPARE_GE => EvalCmpOp::Ge,
        _ => return Err(Fault::internal(format!("unknown compare op {raw}"))),
    };
    Ok(op)
}

fn string_compare_mode_from_raw(raw: u32) -> Result<StringCompareMode, Fault> {
    let mode = match raw {
        RT_STRING_COMPARE_BINARY => StringCompareMode::Binary,
        RT_STRING_COMPARE_TEXT => StringCompareMode::Text,
        _ => {
            return Err(Fault::internal(format!(
                "unknown string compare mode {raw}"
            )));
        }
    };
    Ok(mode)
}

fn error_mode_to_raw(mode: ErrorMode) -> (u32, u32) {
    match mode {
        ErrorMode::None => (RT_ERROR_MODE_NONE, 0),
        ErrorMode::ResumeNext => (RT_ERROR_MODE_RESUME_NEXT, 0),
        ErrorMode::Goto(block) => (RT_ERROR_MODE_GOTO, block.0 as u32),
    }
}

fn error_mode_from_raw(kind: u32, block: u32) -> Result<ErrorMode, Fault> {
    match kind {
        RT_ERROR_MODE_NONE => Ok(ErrorMode::None),
        RT_ERROR_MODE_RESUME_NEXT => Ok(ErrorMode::ResumeNext),
        RT_ERROR_MODE_GOTO => Ok(ErrorMode::Goto(BlockId(block as usize))),
        _ => Err(Fault::internal(format!("unknown error mode {kind}"))),
    }
}

fn saved_err_to_raw(saved: SavedErrState) -> RtSavedErrState {
    let (error_mode_kind, error_mode_block) = error_mode_to_raw(saved.error_mode);
    let mut raw = RtSavedErrState {
        error_mode_kind,
        error_mode_block,
        ..RtSavedErrState::default()
    };
    if let Some(active) = saved.active_error {
        let (active_handler_kind, active_handler_block) = error_mode_to_raw(active.handler);
        raw.active_error_present = 1;
        raw.active_resume = active.resume.0 as u32;
        raw.active_resume_next = active.resume_next.0 as u32;
        raw.active_handler_kind = active_handler_kind;
        raw.active_handler_block = active_handler_block;
    }
    raw
}

fn saved_err_from_raw(raw: RtSavedErrState) -> Result<SavedErrState, Fault> {
    let error_mode = error_mode_from_raw(raw.error_mode_kind, raw.error_mode_block)?;
    let active_error = match raw.active_error_present {
        0 => None,
        1 => Some(ResumePoint {
            resume: BlockId(raw.active_resume as usize),
            resume_next: BlockId(raw.active_resume_next as usize),
            handler: error_mode_from_raw(raw.active_handler_kind, raw.active_handler_block)?,
        }),
        other => {
            return Err(Fault::internal(format!(
                "unknown active error presence flag {other}"
            )));
        }
    };
    Ok(SavedErrState {
        error_mode,
        active_error,
    })
}

/// Releases a runtime-owned Variant slot when its type matches `expected`.
///
/// # Safety
/// A non-null `value` must be aligned, initialized as a valid [`Variant`], uniquely
/// writable for this call, and live through replacement with [`Variant::empty`].
unsafe fn release_variant_slot(value: *mut Variant, expected: Option<VarType>) -> i32 {
    if value.is_null() {
        return ST_OK;
    }
    // SAFETY: null was rejected and the ABI requires unique access to the slot.
    unsafe {
        if expected.is_none_or(|ty| (*value).vtype() == ty) {
            *value = Variant::empty();
        }
    }
    ST_OK
}

/// Runtime-helper raw-pointer entry point.
///
/// # Safety
/// Every raw pointer argument must satisfy the validity, lifetime, alignment, initialization,
/// aliasing, and pointer/length requirements documented on [RawExecState].
/// Specifically, a non-null `out` must identify aligned, initialized, uniquely writable storage for one `i32`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_add_i32(
    state: *mut RawExecState,
    lhs: i32,
    rhs: i32,
    out: *mut i32,
) -> i32 {
    with_status(|| {
        match typed::checked_i64_add(i64::from(lhs), i64::from(rhs))
            .and_then(typed::narrow_i64_to_i32)
        {
            // SAFETY: the exported helper contract guarantees live unique state and aligned, initialized, uniquely writable typed output storage.
            Ok(value) => unsafe { write_out(state, out, value) },
            // SAFETY: the exported helper contract guarantees that non-null `state` is the live, uniquely borrowed execution state.
            Err(err) => unsafe { seat_fault(state, Fault::from_arith(err)) },
        }
    })
}

/// Runtime-helper raw-pointer entry point.
///
/// # Safety
/// Every raw pointer argument must satisfy the validity, lifetime, alignment, initialization,
/// aliasing, and pointer/length requirements documented on [RawExecState].
/// Specifically, a non-null `out` must identify aligned, initialized, uniquely writable storage for one `i32`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_sub_i32(
    state: *mut RawExecState,
    lhs: i32,
    rhs: i32,
    out: *mut i32,
) -> i32 {
    with_status(|| {
        match typed::checked_i64_sub(i64::from(lhs), i64::from(rhs))
            .and_then(typed::narrow_i64_to_i32)
        {
            // SAFETY: the exported helper contract guarantees live unique state and aligned, initialized, uniquely writable typed output storage.
            Ok(value) => unsafe { write_out(state, out, value) },
            // SAFETY: the exported helper contract guarantees that non-null `state` is the live, uniquely borrowed execution state.
            Err(err) => unsafe { seat_fault(state, Fault::from_arith(err)) },
        }
    })
}

/// Runtime-helper raw-pointer entry point.
///
/// # Safety
/// Every raw pointer argument must satisfy the validity, lifetime, alignment, initialization,
/// aliasing, and pointer/length requirements documented on [RawExecState].
/// Specifically, a non-null `out` must identify aligned, initialized, uniquely writable storage for one `i32`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_mul_i32(
    state: *mut RawExecState,
    lhs: i32,
    rhs: i32,
    out: *mut i32,
) -> i32 {
    with_status(|| {
        match typed::checked_i64_mul(i64::from(lhs), i64::from(rhs))
            .and_then(typed::narrow_i64_to_i32)
        {
            // SAFETY: the exported helper contract guarantees live unique state and aligned, initialized, uniquely writable typed output storage.
            Ok(value) => unsafe { write_out(state, out, value) },
            // SAFETY: the exported helper contract guarantees that non-null `state` is the live, uniquely borrowed execution state.
            Err(err) => unsafe { seat_fault(state, Fault::from_arith(err)) },
        }
    })
}

/// Runtime-helper raw-pointer entry point.
///
/// # Safety
/// Every raw pointer argument must satisfy the validity, lifetime, alignment, initialization,
/// aliasing, and pointer/length requirements documented on [RawExecState].
/// Specifically, a non-null `out` must identify aligned, initialized, uniquely writable storage for one `i32`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_div_i32(
    state: *mut RawExecState,
    lhs: i32,
    rhs: i32,
    out: *mut i32,
) -> i32 {
    with_status(|| {
        match typed::checked_i64_binop(typed::CheckedIntBinOp::Div, i64::from(lhs), i64::from(rhs))
            .and_then(typed::narrow_i64_to_i32)
        {
            // SAFETY: the exported helper contract guarantees live unique state and aligned, initialized, uniquely writable typed output storage.
            Ok(value) => unsafe { write_out(state, out, value) },
            // SAFETY: the exported helper contract guarantees that non-null `state` is the live, uniquely borrowed execution state.
            Err(err) => unsafe { seat_fault(state, Fault::from_arith(err)) },
        }
    })
}

/// Runtime-helper raw-pointer entry point.
///
/// # Safety
/// Every raw pointer argument must satisfy the validity, lifetime, alignment, initialization,
/// aliasing, and pointer/length requirements documented on [RawExecState].
/// Specifically, a non-null `out` must identify aligned, initialized, uniquely writable storage for one `i32`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_rem_i32(
    state: *mut RawExecState,
    lhs: i32,
    rhs: i32,
    out: *mut i32,
) -> i32 {
    with_status(|| {
        match typed::checked_rem_at_width(i64::from(lhs), i64::from(rhs), i32::MIN.into())
            .and_then(typed::narrow_i64_to_i32)
        {
            // SAFETY: the exported helper contract guarantees live unique state and aligned, initialized, uniquely writable typed output storage.
            Ok(value) => unsafe { write_out(state, out, value) },
            // SAFETY: the exported helper contract guarantees that non-null `state` is the live, uniquely borrowed execution state.
            Err(err) => unsafe { seat_fault(state, Fault::from_arith(err)) },
        }
    })
}

/// Runtime-helper raw-pointer entry point.
///
/// # Safety
/// Every raw pointer argument must satisfy the validity, lifetime, alignment, initialization,
/// aliasing, and pointer/length requirements documented on [RawExecState].
/// Specifically, a non-null `out` must identify aligned, initialized, uniquely writable storage for one `i32`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_add_i16(
    state: *mut RawExecState,
    lhs: i32,
    rhs: i32,
    out: *mut i32,
) -> i32 {
    with_status(|| {
        match typed::checked_i64_add(i64::from(lhs), i64::from(rhs))
            .and_then(typed::narrow_i64_to_i16)
        {
            // SAFETY: the exported helper contract guarantees live unique state and aligned, initialized, uniquely writable typed output storage.
            Ok(value) => unsafe { write_out(state, out, i32::from(value)) },
            // SAFETY: the exported helper contract guarantees that non-null `state` is the live, uniquely borrowed execution state.
            Err(err) => unsafe { seat_fault(state, Fault::from_arith(err)) },
        }
    })
}

/// Runtime-helper raw-pointer entry point.
///
/// # Safety
/// Every raw pointer argument must satisfy the validity, lifetime, alignment, initialization,
/// aliasing, and pointer/length requirements documented on [RawExecState].
/// Specifically, a non-null `out` must identify aligned, initialized, uniquely writable storage for one `i32`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_sub_i16(
    state: *mut RawExecState,
    lhs: i32,
    rhs: i32,
    out: *mut i32,
) -> i32 {
    with_status(|| {
        match typed::checked_i64_sub(i64::from(lhs), i64::from(rhs))
            .and_then(typed::narrow_i64_to_i16)
        {
            // SAFETY: the exported helper contract guarantees live unique state and aligned, initialized, uniquely writable typed output storage.
            Ok(value) => unsafe { write_out(state, out, i32::from(value)) },
            // SAFETY: the exported helper contract guarantees that non-null `state` is the live, uniquely borrowed execution state.
            Err(err) => unsafe { seat_fault(state, Fault::from_arith(err)) },
        }
    })
}

/// Runtime-helper raw-pointer entry point.
///
/// # Safety
/// Every raw pointer argument must satisfy the validity, lifetime, alignment, initialization,
/// aliasing, and pointer/length requirements documented on [RawExecState].
/// Specifically, a non-null `out` must identify aligned, initialized, uniquely writable storage for one `i32`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_mul_i16(
    state: *mut RawExecState,
    lhs: i32,
    rhs: i32,
    out: *mut i32,
) -> i32 {
    with_status(|| {
        match typed::checked_i64_mul(i64::from(lhs), i64::from(rhs))
            .and_then(typed::narrow_i64_to_i16)
        {
            // SAFETY: the exported helper contract guarantees live unique state and aligned, initialized, uniquely writable typed output storage.
            Ok(value) => unsafe { write_out(state, out, i32::from(value)) },
            // SAFETY: the exported helper contract guarantees that non-null `state` is the live, uniquely borrowed execution state.
            Err(err) => unsafe { seat_fault(state, Fault::from_arith(err)) },
        }
    })
}

/// Runtime-helper raw-pointer entry point.
///
/// # Safety
/// Every raw pointer argument must satisfy the validity, lifetime, alignment, initialization,
/// aliasing, and pointer/length requirements documented on [RawExecState].
/// Specifically, a non-null `out` must identify aligned, initialized, uniquely writable storage for one `i32`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_add_u8(
    state: *mut RawExecState,
    lhs: i32,
    rhs: i32,
    out: *mut i32,
) -> i32 {
    with_status(|| {
        match typed::checked_i64_add(i64::from(lhs), i64::from(rhs))
            .and_then(typed::narrow_i64_to_u8)
        {
            // SAFETY: the exported helper contract guarantees live unique state and aligned, initialized, uniquely writable typed output storage.
            Ok(value) => unsafe { write_out(state, out, i32::from(value)) },
            // SAFETY: the exported helper contract guarantees that non-null `state` is the live, uniquely borrowed execution state.
            Err(err) => unsafe { seat_fault(state, Fault::from_arith(err)) },
        }
    })
}

/// Runtime-helper raw-pointer entry point.
///
/// # Safety
/// Every raw pointer argument must satisfy the validity, lifetime, alignment, initialization,
/// aliasing, and pointer/length requirements documented on [RawExecState].
/// Specifically, a non-null `out` must identify aligned, initialized, uniquely writable storage for one `i32`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_sub_u8(
    state: *mut RawExecState,
    lhs: i32,
    rhs: i32,
    out: *mut i32,
) -> i32 {
    with_status(|| {
        match typed::checked_i64_sub(i64::from(lhs), i64::from(rhs))
            .and_then(typed::narrow_i64_to_u8)
        {
            // SAFETY: the exported helper contract guarantees live unique state and aligned, initialized, uniquely writable typed output storage.
            Ok(value) => unsafe { write_out(state, out, i32::from(value)) },
            // SAFETY: the exported helper contract guarantees that non-null `state` is the live, uniquely borrowed execution state.
            Err(err) => unsafe { seat_fault(state, Fault::from_arith(err)) },
        }
    })
}

/// Runtime-helper raw-pointer entry point.
///
/// # Safety
/// Every raw pointer argument must satisfy the validity, lifetime, alignment, initialization,
/// aliasing, and pointer/length requirements documented on [RawExecState].
/// Specifically, a non-null `out` must identify aligned, initialized, uniquely writable storage for one `i32`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_mul_u8(
    state: *mut RawExecState,
    lhs: i32,
    rhs: i32,
    out: *mut i32,
) -> i32 {
    with_status(|| {
        match typed::checked_i64_mul(i64::from(lhs), i64::from(rhs))
            .and_then(typed::narrow_i64_to_u8)
        {
            // SAFETY: the exported helper contract guarantees live unique state and aligned, initialized, uniquely writable typed output storage.
            Ok(value) => unsafe { write_out(state, out, i32::from(value)) },
            // SAFETY: the exported helper contract guarantees that non-null `state` is the live, uniquely borrowed execution state.
            Err(err) => unsafe { seat_fault(state, Fault::from_arith(err)) },
        }
    })
}

/// Runtime-helper raw-pointer entry point.
///
/// # Safety
/// Every raw pointer argument must satisfy the validity, lifetime, alignment, initialization,
/// aliasing, and pointer/length requirements documented on [RawExecState].
/// Specifically, a non-null output pointer must identify aligned, initialized, uniquely writable storage for one `i64`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_add_i64(
    state: *mut RawExecState,
    lhs: i64,
    rhs: i64,
    out: *mut i64,
) -> i32 {
    with_status(|| match typed::checked_i64_add(lhs, rhs) {
        // SAFETY: the exported helper contract guarantees live unique state and aligned, initialized, uniquely writable typed output storage.
        Ok(value) => unsafe { write_out(state, out, value) },
        // SAFETY: the exported helper contract guarantees that non-null `state` is the live, uniquely borrowed execution state.
        Err(err) => unsafe { seat_fault(state, Fault::from_arith(err)) },
    })
}

/// Runtime-helper raw-pointer entry point.
///
/// # Safety
/// Every raw pointer argument must satisfy the validity, lifetime, alignment, initialization,
/// aliasing, and pointer/length requirements documented on [RawExecState].
/// Specifically, a non-null output pointer must identify aligned, initialized, uniquely writable storage for one `i64`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_sub_i64(
    state: *mut RawExecState,
    lhs: i64,
    rhs: i64,
    out: *mut i64,
) -> i32 {
    with_status(|| match typed::checked_i64_sub(lhs, rhs) {
        // SAFETY: the exported helper contract guarantees live unique state and aligned, initialized, uniquely writable typed output storage.
        Ok(value) => unsafe { write_out(state, out, value) },
        // SAFETY: the exported helper contract guarantees that non-null `state` is the live, uniquely borrowed execution state.
        Err(err) => unsafe { seat_fault(state, Fault::from_arith(err)) },
    })
}

/// Runtime-helper raw-pointer entry point.
///
/// # Safety
/// Every raw pointer argument must satisfy the validity, lifetime, alignment, initialization,
/// aliasing, and pointer/length requirements documented on [RawExecState].
/// Specifically, a non-null output pointer must identify aligned, initialized, uniquely writable storage for one `i64`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_mul_i64(
    state: *mut RawExecState,
    lhs: i64,
    rhs: i64,
    out: *mut i64,
) -> i32 {
    with_status(|| match typed::checked_i64_mul(lhs, rhs) {
        // SAFETY: the exported helper contract guarantees live unique state and aligned, initialized, uniquely writable typed output storage.
        Ok(value) => unsafe { write_out(state, out, value) },
        // SAFETY: the exported helper contract guarantees that non-null `state` is the live, uniquely borrowed execution state.
        Err(err) => unsafe { seat_fault(state, Fault::from_arith(err)) },
    })
}

/// Runtime-helper raw-pointer entry point.
///
/// # Safety
/// Every raw pointer argument must satisfy the validity, lifetime, alignment, initialization,
/// aliasing, and pointer/length requirements documented on [RawExecState].
/// Specifically, a non-null output pointer must identify aligned, initialized, uniquely writable storage for one `i64`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_div_i64(
    state: *mut RawExecState,
    lhs: i64,
    rhs: i64,
    out: *mut i64,
) -> i32 {
    with_status(
        || match typed::checked_i64_binop(typed::CheckedIntBinOp::Div, lhs, rhs) {
            // SAFETY: the exported helper contract guarantees live unique state and aligned, initialized, uniquely writable typed output storage.
            Ok(value) => unsafe { write_out(state, out, value) },
            // SAFETY: the exported helper contract guarantees that non-null `state` is the live, uniquely borrowed execution state.
            Err(err) => unsafe { seat_fault(state, Fault::from_arith(err)) },
        },
    )
}

/// Runtime-helper raw-pointer entry point.
///
/// # Safety
/// Every raw pointer argument must satisfy the validity, lifetime, alignment, initialization,
/// aliasing, and pointer/length requirements documented on [RawExecState].
/// Specifically, a non-null output pointer must identify aligned, initialized, uniquely writable storage for one `i64`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_rem_i64(
    state: *mut RawExecState,
    lhs: i64,
    rhs: i64,
    out: *mut i64,
) -> i32 {
    with_status(
        || match typed::checked_i64_binop(typed::CheckedIntBinOp::Rem, lhs, rhs) {
            // SAFETY: the exported helper contract guarantees live unique state and aligned, initialized, uniquely writable typed output storage.
            Ok(value) => unsafe { write_out(state, out, value) },
            // SAFETY: the exported helper contract guarantees that non-null `state` is the live, uniquely borrowed execution state.
            Err(err) => unsafe { seat_fault(state, Fault::from_arith(err)) },
        },
    )
}

/// Runtime-helper raw-pointer entry point.
///
/// # Safety
/// Every raw pointer argument must satisfy the validity, lifetime, alignment, initialization,
/// aliasing, and pointer/length requirements documented on [RawExecState].
/// Specifically, a non-null output pointer must identify aligned, initialized, uniquely writable storage for one `i64`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_currency_add(
    state: *mut RawExecState,
    lhs_scaled: i64,
    rhs_scaled: i64,
    out_scaled: *mut i64,
) -> i32 {
    with_status(
        || match typed::currency_add_scaled(lhs_scaled, rhs_scaled) {
            // SAFETY: the exported helper contract guarantees live unique state and aligned, initialized, uniquely writable typed output storage.
            Ok(value) => unsafe { write_out(state, out_scaled, value) },
            // SAFETY: the exported helper contract guarantees that non-null `state` is the live, uniquely borrowed execution state.
            Err(err) => unsafe { seat_fault(state, Fault::from_arith(err)) },
        },
    )
}

/// Runtime-helper raw-pointer entry point.
///
/// # Safety
/// Every raw pointer argument must satisfy the validity, lifetime, alignment, initialization,
/// aliasing, and pointer/length requirements documented on [RawExecState].
/// Specifically, a non-null output pointer must identify aligned, initialized, uniquely writable storage for one `i64`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_currency_sub(
    state: *mut RawExecState,
    lhs_scaled: i64,
    rhs_scaled: i64,
    out_scaled: *mut i64,
) -> i32 {
    with_status(
        || match typed::currency_sub_scaled(lhs_scaled, rhs_scaled) {
            // SAFETY: the exported helper contract guarantees live unique state and aligned, initialized, uniquely writable typed output storage.
            Ok(value) => unsafe { write_out(state, out_scaled, value) },
            // SAFETY: the exported helper contract guarantees that non-null `state` is the live, uniquely borrowed execution state.
            Err(err) => unsafe { seat_fault(state, Fault::from_arith(err)) },
        },
    )
}

/// Runtime-helper raw-pointer entry point.
///
/// # Safety
/// Every raw pointer argument must satisfy the validity, lifetime, alignment, initialization,
/// aliasing, and pointer/length requirements documented on [RawExecState].
/// Specifically, a non-null output pointer must identify aligned, initialized, uniquely writable storage for one `i64`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_currency_mul(
    state: *mut RawExecState,
    lhs_scaled: i64,
    rhs_scaled: i64,
    out_scaled: *mut i64,
) -> i32 {
    with_status(|| {
        match typed::currency_mul_scaled_i128(i128::from(lhs_scaled), i128::from(rhs_scaled)) {
            // SAFETY: the exported helper contract guarantees live unique state and aligned, initialized, uniquely writable typed output storage.
            Ok(value) => unsafe { write_out(state, out_scaled, value) },
            // SAFETY: the exported helper contract guarantees that non-null `state` is the live, uniquely borrowed execution state.
            Err(err) => unsafe { seat_fault(state, Fault::from_arith(err)) },
        }
    })
}

/// Runtime-helper raw-pointer entry point.
///
/// # Safety
/// Every raw pointer argument must satisfy the validity, lifetime, alignment, initialization,
/// aliasing, and pointer/length requirements documented on [RawExecState].
/// Specifically, `lhs` and `rhs` must identify initialized `Variant`s; a non-null `out` must identify an initialized, uniquely writable `Variant` and must not overlap either input.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_arith_v(
    state: *mut RawExecState,
    op: u32,
    mode: u32,
    lhs: *const Variant,
    rhs: *const Variant,
    out: *mut Variant,
) -> i32 {
    with_status(|| {
        // SAFETY: the exported helper contract guarantees live unique state and an aligned, initialized, nonaliasing input valid for the borrow.
        let lhs = match unsafe { read_in(state, lhs, "lhs") } {
            Ok(value) => value,
            Err(status) => return status,
        };
        // SAFETY: the exported helper contract guarantees live unique state and an aligned, initialized, nonaliasing input valid for the borrow.
        let rhs = match unsafe { read_in(state, rhs, "rhs") } {
            Ok(value) => value,
            Err(status) => return status,
        };
        let mode = match numeric_mode_from_raw(mode) {
            Ok(mode) => mode,
            // SAFETY: the exported helper contract guarantees that non-null `state` is the live, uniquely borrowed execution state.
            Err(fault) => return unsafe { seat_fault(state, fault) },
        };
        let result = match op {
            RT_ARITH_ADD => arith::add(lhs, rhs, mode),
            RT_ARITH_SUB => arith::sub(lhs, rhs, mode),
            RT_ARITH_MUL => arith::mul(lhs, rhs, mode),
            RT_ARITH_DIV => arith::div(lhs, rhs),
            RT_ARITH_INT_DIV => arith::int_div(lhs, rhs, mode),
            RT_ARITH_MOD => arith::modulo(lhs, rhs, mode),
            RT_ARITH_POW => arith::pow(lhs, rhs),
            _ => {
                // SAFETY: the exported helper contract guarantees that non-null
                // `state` is the live, uniquely borrowed execution state.
                return unsafe {
                    seat_fault(
                        state,
                        Fault::internal(format!("unknown arithmetic op {op}")),
                    )
                };
            }
        };
        match result {
            Ok(value) => {
                let non_finite_double = value.vtype() == VarType::Double
                    && value.as_f64().is_some_and(|f| !f.is_finite());
                // SAFETY: the exported helper contract guarantees live unique state and aligned, initialized, uniquely writable typed output storage.
                let status = unsafe { write_out(state, out, value) };
                if status != ST_OK {
                    return status;
                }
                if non_finite_double {
                    // SAFETY: the exported helper contract guarantees that non-null `state` is the live, uniquely borrowed execution state.
                    return unsafe { seat_fault(state, Fault::from_arith(ArithError::overflow())) };
                }
                ST_OK
            }
            // SAFETY: the exported helper contract guarantees that non-null `state` is the live, uniquely borrowed execution state.
            Err(err) => unsafe { seat_fault(state, Fault::from_arith(err)) },
        }
    })
}

/// Runtime-helper raw-pointer entry point.
///
/// # Safety
/// Every raw pointer argument must satisfy the validity, lifetime, alignment, initialization,
/// aliasing, and pointer/length requirements documented on [RawExecState].
/// Specifically, `src` must identify an initialized `Variant`; a non-null `out` must identify an initialized, uniquely writable `Variant` and must not overlap `src`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_neg_v(
    state: *mut RawExecState,
    mode: u32,
    src: *const Variant,
    out: *mut Variant,
) -> i32 {
    with_status(|| {
        // SAFETY: the exported helper contract guarantees live unique state and an aligned, initialized, nonaliasing input valid for the borrow.
        let src = match unsafe { read_in(state, src, "src") } {
            Ok(value) => value,
            Err(status) => return status,
        };
        let mode = match numeric_mode_from_raw(mode) {
            Ok(mode) => mode,
            // SAFETY: the exported helper contract guarantees that non-null `state` is the live, uniquely borrowed execution state.
            Err(fault) => return unsafe { seat_fault(state, fault) },
        };
        match arith::neg(src, mode) {
            // SAFETY: the exported helper contract guarantees live unique state and aligned, initialized, uniquely writable typed output storage.
            Ok(value) => unsafe { write_out(state, out, value) },
            // SAFETY: the exported helper contract guarantees that non-null `state` is the live, uniquely borrowed execution state.
            Err(err) => unsafe { seat_fault(state, Fault::from_arith(err)) },
        }
    })
}

/// Runtime-helper raw-pointer entry point.
///
/// # Safety
/// Every raw pointer argument must satisfy the validity, lifetime, alignment, initialization,
/// aliasing, and pointer/length requirements documented on [RawExecState].
/// Specifically, `lhs` and `rhs` must identify initialized `Variant`s; a non-null `out` must identify an initialized, uniquely writable `Variant` and must not overlap either input.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_logical_v(
    state: *mut RawExecState,
    op: u32,
    lhs: *const Variant,
    rhs: *const Variant,
    out: *mut Variant,
) -> i32 {
    with_status(|| {
        // SAFETY: the exported helper contract guarantees live unique state and an aligned, initialized, nonaliasing input valid for the borrow.
        let lhs = match unsafe { read_in(state, lhs, "lhs") } {
            Ok(value) => value,
            Err(status) => return status,
        };
        // SAFETY: the exported helper contract guarantees live unique state and an aligned, initialized, nonaliasing input valid for the borrow.
        let rhs = match unsafe { read_in(state, rhs, "rhs") } {
            Ok(value) => value,
            Err(status) => return status,
        };
        let result = match op {
            RT_LOGIC_AND => arith::and(lhs, rhs),
            RT_LOGIC_OR => arith::or(lhs, rhs),
            RT_LOGIC_XOR => arith::xor(lhs, rhs),
            RT_LOGIC_EQV => arith::eqv(lhs, rhs),
            RT_LOGIC_IMP => arith::imp(lhs, rhs),
            _ => {
                // SAFETY: the exported helper contract guarantees that non-null
                // `state` is the live, uniquely borrowed execution state.
                return unsafe {
                    seat_fault(state, Fault::internal(format!("unknown logical op {op}")))
                };
            }
        };
        match result {
            // SAFETY: the exported helper contract guarantees live unique state and aligned, initialized, uniquely writable typed output storage.
            Ok(value) => unsafe { write_out(state, out, value) },
            // SAFETY: the exported helper contract guarantees that non-null `state` is the live, uniquely borrowed execution state.
            Err(err) => unsafe { seat_fault(state, Fault::from_arith(err)) },
        }
    })
}

/// Runtime-helper raw-pointer entry point.
///
/// # Safety
/// Every raw pointer argument must satisfy the validity, lifetime, alignment, initialization,
/// aliasing, and pointer/length requirements documented on [RawExecState].
/// Specifically, `src` must identify an initialized `Variant`; a non-null `out` must identify an initialized, uniquely writable `Variant` and must not overlap `src`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_not_v(
    state: *mut RawExecState,
    src: *const Variant,
    out: *mut Variant,
) -> i32 {
    with_status(|| {
        // SAFETY: the exported helper contract guarantees live unique state and an aligned, initialized, nonaliasing input valid for the borrow.
        let src = match unsafe { read_in(state, src, "src") } {
            Ok(value) => value,
            Err(status) => return status,
        };
        match arith::not(src) {
            // SAFETY: the exported helper contract guarantees live unique state and aligned, initialized, uniquely writable typed output storage.
            Ok(value) => unsafe { write_out(state, out, value) },
            // SAFETY: the exported helper contract guarantees that non-null `state` is the live, uniquely borrowed execution state.
            Err(err) => unsafe { seat_fault(state, Fault::from_arith(err)) },
        }
    })
}

/// Runtime-helper raw-pointer entry point.
///
/// # Safety
/// Every raw pointer argument must satisfy the validity, lifetime, alignment, initialization,
/// aliasing, and pointer/length requirements documented on [RawExecState].
/// Specifically, `src` must identify an initialized `Variant`, and a non-null `out` must identify aligned, initialized, uniquely writable storage for one `i32`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_truthy_v(
    state: *mut RawExecState,
    src: *const Variant,
    out: *mut i32,
) -> i32 {
    with_status(|| {
        // SAFETY: the exported helper contract guarantees live unique state and an aligned, initialized, nonaliasing input valid for the borrow.
        let src = match unsafe { read_in(state, src, "src") } {
            Ok(value) => value,
            Err(status) => return status,
        };
        match arith::is_truthy(src) {
            // SAFETY: the exported helper contract guarantees live unique state and aligned, initialized, uniquely writable typed output storage.
            Ok(value) => unsafe { write_out(state, out, i32::from(u8::from(value))) },
            // SAFETY: the exported helper contract guarantees that non-null `state` is the live, uniquely borrowed execution state.
            Err(err) => unsafe { seat_fault(state, Fault::from_arith(err)) },
        }
    })
}

/// Runtime-helper raw-pointer entry point.
///
/// # Safety
/// Every raw pointer argument must satisfy the validity, lifetime, alignment, initialization,
/// aliasing, and pointer/length requirements documented on [RawExecState].
/// Specifically, `lhs` and `rhs` must identify initialized `Variant`s; a non-null `out` must identify an initialized, uniquely writable `Variant` and must not overlap either input.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_compare_v(
    state: *mut RawExecState,
    op: u32,
    mode: u32,
    lhs: *const Variant,
    rhs: *const Variant,
    out: *mut Variant,
) -> i32 {
    // SAFETY: forwards this entry's exact retained input/output/state contract.
    unsafe {
        compare_declared_values(
            state,
            op,
            mode,
            calcvba_bundle::ComparisonCoercion::Strict,
            lhs,
            rhs,
            out,
        )
    }
}
/// # Safety
/// Identical initialized, nonaliasing state/input/output contract to rt_compare_v.
pub unsafe fn compare_declared_values(
    state: *mut RawExecState,
    op: u32,
    mode: u32,
    coercion: calcvba_bundle::ComparisonCoercion,
    lhs: *const Variant,
    rhs: *const Variant,
    out: *mut Variant,
) -> i32 {
    with_status(|| {
        // SAFETY: the exported helper contract guarantees live unique state and an aligned, initialized, nonaliasing input valid for the borrow.
        let lhs = match unsafe { read_in(state, lhs, "lhs") } {
            Ok(value) => value,
            Err(status) => return status,
        };
        // SAFETY: the exported helper contract guarantees live unique state and an aligned, initialized, nonaliasing input valid for the borrow.
        let rhs = match unsafe { read_in(state, rhs, "rhs") } {
            Ok(value) => value,
            Err(status) => return status,
        };
        let op = match compare_op_from_raw(op) {
            Ok(op) => op,
            // SAFETY: the exported helper contract guarantees that non-null `state` is the live, uniquely borrowed execution state.
            Err(fault) => return unsafe { seat_fault(state, fault) },
        };
        let mode = match string_compare_mode_from_raw(mode) {
            Ok(mode) => mode,
            // SAFETY: the exported helper contract guarantees that non-null `state` is the live, uniquely borrowed execution state.
            Err(fault) => return unsafe { seat_fault(state, fault) },
        };
        match arith::compare_declared(lhs, rhs, mode, op, coercion) {
            // SAFETY: the exported helper contract guarantees live unique state and aligned, initialized, uniquely writable typed output storage.
            Ok(value) => unsafe { write_out(state, out, value) },
            // SAFETY: the exported helper contract guarantees that non-null `state` is the live, uniquely borrowed execution state.
            Err(err) => unsafe { seat_fault(state, Fault::from_arith(err)) },
        }
    })
}

/// Runtime-helper raw-pointer entry point.
///
/// # Safety
/// Every raw pointer argument must satisfy the validity, lifetime, alignment, initialization,
/// aliasing, and pointer/length requirements documented on [RawExecState].
/// Specifically, `src` must identify an initialized `Variant`; a non-null `out` must identify an initialized, uniquely writable `Variant` and must not overlap `src`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_coerce_numeric_v(
    state: *mut RawExecState,
    target: u32,
    src: *const Variant,
    out: *mut Variant,
) -> i32 {
    with_status(|| {
        // SAFETY: the exported helper contract guarantees live unique state and an aligned, initialized, nonaliasing input valid for the borrow.
        let src = match unsafe { read_in(state, src, "src") } {
            Ok(value) => value,
            Err(status) => return status,
        };
        let target = match numeric_target_from_raw(target) {
            Ok(target) => target,
            // SAFETY: the exported helper contract guarantees that non-null `state` is the live, uniquely borrowed execution state.
            Err(fault) => return unsafe { seat_fault(state, fault) },
        };
        match arith::coerce_numeric(src, target) {
            // SAFETY: the exported helper contract guarantees live unique state and aligned, initialized, uniquely writable typed output storage.
            Ok(value) => unsafe { write_out(state, out, value) },
            // SAFETY: the exported helper contract guarantees that non-null `state` is the live, uniquely borrowed execution state.
            Err(err) => unsafe { seat_fault(state, Fault::from_arith(err)) },
        }
    })
}

/// Runtime-helper raw-pointer entry point.
///
/// # Safety
/// Every raw pointer argument must satisfy the validity, lifetime, alignment, initialization,
/// aliasing, and pointer/length requirements documented on [RawExecState].
/// Specifically, `src` must identify an initialized `Variant`; a non-null `out` must identify an initialized, uniquely writable `Variant` and must not overlap `src`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_coerce_string_v(
    state: *mut RawExecState,
    src: *const Variant,
    out: *mut Variant,
) -> i32 {
    with_status(|| {
        // SAFETY: the exported helper contract guarantees live unique state and an aligned, initialized, nonaliasing input valid for the borrow.
        let src = match unsafe { read_in(state, src, "src") } {
            Ok(value) => value,
            Err(status) => return status,
        };
        match arith::coerce_string(src) {
            // SAFETY: the exported helper contract guarantees live unique state and aligned, initialized, uniquely writable typed output storage.
            Ok(value) => unsafe { write_out(state, out, value) },
            // SAFETY: the exported helper contract guarantees that non-null `state` is the live, uniquely borrowed execution state.
            Err(err) => unsafe { seat_fault(state, Fault::from_arith(err)) },
        }
    })
}

/// Runtime-helper raw-pointer entry point.
///
/// # Safety
/// Every raw pointer argument must satisfy the validity, lifetime, alignment, initialization,
/// aliasing, and pointer/length requirements documented on [RawExecState].
/// Specifically, `src` must identify an initialized `Variant`; a non-null `out` must identify an initialized, uniquely writable `Variant` and must not overlap `src`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_coerce_fixed_string_v(
    state: *mut RawExecState,
    len: u32,
    src: *const Variant,
    out: *mut Variant,
) -> i32 {
    with_status(|| {
        // SAFETY: the exported helper contract guarantees live unique state and an aligned, initialized, nonaliasing input valid for the borrow.
        let src = match unsafe { read_in(state, src, "src") } {
            Ok(value) => value,
            Err(status) => return status,
        };
        match arith::coerce_fixed_string(src, len as usize) {
            // SAFETY: the exported helper contract guarantees live unique state and aligned, initialized, uniquely writable typed output storage.
            Ok(value) => unsafe { write_out(state, out, value) },
            // SAFETY: the exported helper contract guarantees that non-null `state` is the live, uniquely borrowed execution state.
            Err(err) => unsafe { seat_fault(state, Fault::from_arith(err)) },
        }
    })
}

/// Runtime-helper raw-pointer entry point.
///
/// # Safety
/// Every raw pointer argument must satisfy the validity, lifetime, alignment, initialization,
/// aliasing, and pointer/length requirements documented on [RawExecState].
/// Specifically, `src` must identify an initialized `Variant`; a non-null `out` must identify an initialized, uniquely writable `Variant` and must not overlap `src`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_variant_clone(
    state: *mut RawExecState,
    src: *const Variant,
    out: *mut Variant,
) -> i32 {
    with_status(|| {
        if src.is_null() {
            // SAFETY: the exported helper contract guarantees that non-null `state` is the live, uniquely borrowed execution state.
            return unsafe {
                seat_fault(state, Fault::internal("runtime ABI source pointer is null"))
            };
        }
        // SAFETY: null was rejected and the ABI requires `src` to name a live `Variant`.
        let value = unsafe { (*src).clone() };
        // SAFETY: the exported helper contract guarantees live unique state and aligned, initialized, uniquely writable typed output storage.
        unsafe { write_out(state, out, value) }
    })
}

/// Runtime-helper raw-pointer entry point.
///
/// # Safety
/// Every raw pointer argument must satisfy the validity, lifetime, alignment, initialization,
/// aliasing, and pointer/length requirements documented on [RawExecState].
/// Specifically, `value` may be null; otherwise it must uniquely identify an initialized, uniquely writable `Variant` slot for the full call. `state` is not dereferenced.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_variant_release(state: *mut RawExecState, value: *mut Variant) -> i32 {
    with_status(|| {
        let _ = state;
        // SAFETY: the exported release contract guarantees a non-null slot is an initialized, uniquely writable live Variant.
        unsafe { release_variant_slot(value, None) }
    })
}

/// Runtime-helper raw-pointer entry point.
///
/// # Safety
/// Every raw pointer argument must satisfy the validity, lifetime, alignment, initialization,
/// aliasing, and pointer/length requirements documented on [RawExecState].
/// Specifically, `value` may be null; otherwise it must uniquely identify an initialized, uniquely writable `Variant` slot for the full call. `state` is not dereferenced.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_bstr_release(state: *mut RawExecState, value: *mut Variant) -> i32 {
    with_status(|| {
        let _ = state;
        // SAFETY: the exported release contract guarantees a non-null slot is an initialized, uniquely writable live Variant.
        unsafe { release_variant_slot(value, Some(VarType::String)) }
    })
}

/// Runtime-helper raw-pointer entry point.
///
/// # Safety
/// Every raw pointer argument must satisfy the validity, lifetime, alignment, initialization,
/// aliasing, and pointer/length requirements documented on [RawExecState].
/// Specifically, `value` may be null; otherwise it must uniquely identify an initialized, uniquely writable `Variant` slot for the full call. `state` is not dereferenced.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_object_release(state: *mut RawExecState, value: *mut Variant) -> i32 {
    with_status(|| {
        let _ = state;
        // SAFETY: the exported release contract guarantees a non-null slot is an initialized, uniquely writable live Variant.
        unsafe { release_variant_slot(value, Some(VarType::Object)) }
    })
}

/// Runtime-helper raw-pointer entry point.
///
/// # Safety
/// Every raw pointer argument must satisfy the validity, lifetime, alignment, initialization,
/// aliasing, and pointer/length requirements documented on [RawExecState].
/// Specifically, `value` may be null; otherwise it must uniquely identify an initialized, uniquely writable `Variant` slot for the full call. `state` is not dereferenced.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_array_release(state: *mut RawExecState, value: *mut Variant) -> i32 {
    with_status(|| {
        let _ = state;
        // SAFETY: the exported release contract guarantees a non-null slot is an initialized, uniquely writable live Variant.
        unsafe { release_variant_slot(value, Some(VarType::ArrayVariant)) }
    })
}

/// Runtime-helper raw-pointer entry point.
///
/// # Safety
/// Every raw pointer argument must satisfy the validity, lifetime, alignment, initialization,
/// aliasing, and pointer/length requirements documented on [RawExecState].
/// Specifically, `value` may be null; otherwise it must uniquely identify an initialized, uniquely writable `Variant` slot for the full call. `state` is not dereferenced.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_record_release(state: *mut RawExecState, value: *mut Variant) -> i32 {
    with_status(|| {
        let _ = state;
        // SAFETY: the exported release contract guarantees a non-null slot is an initialized, uniquely writable live Variant.
        unsafe { release_variant_slot(value, Some(VarType::Record)) }
    })
}

/// Runtime-helper raw-pointer entry point.
///
/// # Safety
/// Every raw pointer argument must satisfy the validity, lifetime, alignment, initialization,
/// aliasing, and pointer/length requirements documented on [RawExecState].
/// Specifically, `args` may be null only when `argc == 0`; otherwise it must identify `argc` consecutive initialized `Variant`s. A non-null `out` must identify an initialized, uniquely writable `Variant` that does not overlap that slice.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_lib_invoke(
    state: *mut RawExecState,
    native_id: u32,
    args: *const Variant,
    argc: usize,
    out: *mut Variant,
) -> i32 {
    // SAFETY: this entry point forwards the exact state, argument slice, and output-slot
    // contract required by `rt_lib_invoke_with_policy` without retaining any pointer.
    unsafe { rt_lib_invoke_with_policy(state, native_id, args, argc, 0, out) }
}

/// Runtime-helper raw-pointer entry point.
///
/// # Safety
/// Every raw pointer argument must satisfy the validity, lifetime, alignment, initialization,
/// aliasing, and pointer/length requirements documented on [RawExecState].
/// Specifically, `args` may be null only when `argc == 0`; otherwise it must identify `argc` consecutive initialized `Variant`s. A non-null `out` must identify an initialized, uniquely writable `Variant` that does not overlap that slice.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_lib_invoke_with_policy(
    state: *mut RawExecState,
    native_id: u32,
    args: *const Variant,
    argc: usize,
    string_typed_alias: i32,
    out: *mut Variant,
) -> i32 {
    with_status(|| {
        let id = match NativeImplId::ALL.get(native_id as usize).copied() {
            Some(id) => id,
            None => {
                // SAFETY: the exported helper contract guarantees that non-null
                // `state` is the live, uniquely borrowed execution state.
                return unsafe {
                    seat_fault(
                        state,
                        Fault::internal(format!("unknown library id {native_id}")),
                    )
                };
            }
        };
        if args.is_null() && argc != 0 {
            // SAFETY: the exported helper contract guarantees that non-null `state` is the live, uniquely borrowed execution state.
            return unsafe {
                seat_fault(state, Fault::internal("runtime ABI args pointer is null"))
            };
        }
        let argv = if argc == 0 {
            &[]
        } else {
            // SAFETY: nonzero-length null was rejected and the exported helper
            // contract guarantees `argc` consecutive initialized Variants.
            unsafe { slice::from_raw_parts(args, argc) }
        };
        if id == NativeImplId::DeferredCompileError {
            // SAFETY: the exported contract supplies the live execution state.
            let Some(exec) = (unsafe { state_from_raw(state) }) else {
                return ST_FAULT;
            };
            return exec
                .events
                .pending_abort
                .get_or_insert_with(|| RunAbort::Compile(deferred_compile_message(argv)))
                .status();
        }
        // Format$ accepts a Null value (captured empty result); other $ aliases reject Null.
        if string_typed_alias != 0
            && id != NativeImplId::Format
            && let Err(err) = calcvba_lib::validate_string_alias_args(id, argv)
        {
            // SAFETY: the exported helper contract guarantees that non-null `state` is the live, uniquely borrowed execution state.
            return unsafe { seat_fault(state, Fault::from_lib(err)) };
        }
        // `Error()` with no argument is the text of the last error (`Err.Description`).
        if id == NativeImplId::ErrorText && argv.is_empty() {
            // SAFETY: the exported contract supplies the live state; this short borrow ends
            // before the write.
            let Some(exec) = (unsafe { state_from_raw(state) }) else {
                return ST_FAULT;
            };
            let text = Variant::from_string(&exec.err_engine.err.description);
            // SAFETY: the exported helper contract guarantees live unique state and aligned, initialized, uniquely writable typed output storage.
            return unsafe { write_out(state, out, text) };
        }
        let host = {
            // SAFETY: the exported contract supplies the live state. Copying the
            // shared host handle ends this typed borrow before host-capable dispatch.
            let Some(exec) = (unsafe { state_from_raw(state) }) else {
                return ST_FAULT;
            };
            exec.host
        };
        let mut context = host_entry::TypedContext {
            remaining_blocks: u64::MAX,
        };
        let forms = if matches!(id, NativeImplId::Load | NativeImplId::Unload) {
            // SAFETY: clone the event state before dispatch so no borrow spans the host call.
            let events =
                (unsafe { state_from_raw(state) }).map(|exec| exec.events.automatic.clone());
            if events.is_none() {
                return ST_FAULT;
            }
            events
        } else {
            None
        };
        let answered = calcvba_hal::wait::until_answered(|| {
            let lifecycle = forms
                .as_ref()
                .and_then(|events| host_entry::form_statement(events, id, argv, &mut context));
            match lifecycle {
                Some(result) => result.map_err(|fault| {
                    calcvba_lib::ContextFreeInvokeError::Library(calcvba_lib::LibError::new(
                        fault.number,
                        fault.description,
                    ))
                }),
                None => calcvba_lib::invoke_context_free(id, argv, host),
            }
        });
        let Ok(result) = answered else {
            // SAFETY: the run goes on only to unwind; the state is not borrowed.
            return unsafe { give_up(state) };
        };
        // A WithEvents handler that left an error unhandled during the call (DoEvents, MsgBox)
        // ends the run past every `On Error` (design doc, step 8c).
        // SAFETY: the host call returned; a short borrow of the live state.
        if let Some(exec) = (unsafe { state_from_raw(state) })
            && let Some(abort) = &exec.events.pending_abort
        {
            return abort.status();
        }
        let result = match result {
            Ok(value) => Ok(value),
            Err(calcvba_lib::ContextFreeInvokeError::Library(err)) => Err(err),
            Err(calcvba_lib::ContextFreeInvokeError::ContextRequired) => {
                let argv = match calcvba_lib::prepare_contextual_args(id, argv, host) {
                    Ok(argv) => argv,
                    // SAFETY: the exported helper contract supplies the live execution state.
                    Err(err) => return unsafe { seat_fault(state, Fault::from_lib(err)) },
                };
                // SAFETY: contextual IDs only access library state and the contextual
                // dispatcher has no host/callback parameter. This short state borrow
                // therefore cannot survive re-entry.
                let Some(exec) = (unsafe { state_from_raw(state) }) else {
                    return ST_FAULT;
                };
                calcvba_lib::invoke_contextual(id, &argv, &mut exec.lib)
            }
        };
        match result {
            // SAFETY: the exported helper contract guarantees live unique state and aligned, initialized, uniquely writable typed output storage.
            Ok(value) => unsafe { write_out(state, out, value) },
            // SAFETY: the exported helper contract guarantees that non-null `state` is the live, uniquely borrowed execution state.
            Err(err) => unsafe { seat_fault(state, Fault::from_lib(err)) },
        }
    })
}

/// Runtime-helper raw-pointer entry point.
///
/// # Safety
/// Every raw pointer argument must satisfy the validity, lifetime, alignment, initialization,
/// aliasing, and pointer/length requirements documented on [RawExecState].
/// Specifically, a non-null `state` must remain live, same-thread, and uniquely borrowed for the complete call, including any synchronous callback.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_maybe_drain(state: *mut RawExecState) -> i32 {
    with_status(|| {
        // SAFETY: the exported helper contract supplies the live same-thread state;
        // the private orchestrator ensures no typed borrow survives a callback.
        unsafe { termination::maybe_drain_with_bridge(state) }
            .map(|_| ST_OK)
            // SAFETY: the exported helper contract guarantees that non-null `state` is the live, uniquely borrowed execution state.
            .unwrap_or_else(|fault| unsafe { seat_fault(state, fault) })
    })
}

/// Runtime-helper raw-pointer entry point.
///
/// # Safety
/// Every raw pointer argument must satisfy the validity, lifetime, alignment, initialization,
/// aliasing, and pointer/length requirements documented on [RawExecState].
/// Specifically, non-null `state` must be uniquely borrowed; when `invoke` is present,
/// `ctx` must satisfy [`ProcInvokeFn`] and remain valid on this thread until the bridge
/// is replaced or cleared and until any callback already in flight has returned. The
/// caller must clear the bridge before destroying `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_install_proc_invoker(
    state: *mut RawExecState,
    ctx: *mut c_void,
    invoke: Option<ProcInvokeFn>,
) -> i32 {
    with_status(|| {
        // SAFETY: the exported helper contract guarantees that a non-null state came from
        // `exec_state_as_raw` and remains uniquely borrowed for this synchronous call.
        let Some(exec) = (unsafe { state_from_raw(state) }) else {
            return ST_FAULT;
        };
        exec.proc_invoker = invoke.map(|invoke| ProcInvokeBridge { ctx, invoke });
        ST_OK
    })
}

/// Runtime-helper raw-pointer entry point.
///
/// # Safety
/// Every raw pointer argument must satisfy the validity, lifetime, alignment, initialization,
/// aliasing, and pointer/length requirements documented on [RawExecState].
/// Specifically, a non-null `state` must remain live, same-thread, and uniquely borrowed for the complete call, including any synchronous callback.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_clear_proc_invoker(state: *mut RawExecState) -> i32 {
    with_status(|| {
        // SAFETY: the exported helper contract guarantees that a non-null state came from
        // `exec_state_as_raw` and remains uniquely borrowed for this synchronous call.
        let Some(exec) = (unsafe { state_from_raw(state) }) else {
            return ST_FAULT;
        };
        exec.proc_invoker = None;
        ST_OK
    })
}

/// Runtime-helper raw-pointer entry point.
///
/// # Safety
/// Every raw pointer argument must satisfy the validity, lifetime, alignment, initialization,
/// aliasing, and pointer/length requirements documented on [RawExecState].
/// Specifically, non-null `state` must remain uniquely borrowed through any synchronous initializer callback, and a non-null `out` must identify an initialized, uniquely writable `Variant`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_project_new_object(
    state: *mut RawExecState,
    program_index: usize,
    class_index: usize,
    out: *mut Variant,
) -> i32 {
    with_status(|| {
        let plan = {
            // SAFETY: the exported helper contract supplies the live state. This
            // borrow ends before the optional initializer callback below.
            let Some(exec) = (unsafe { state_from_raw(state) }) else {
                return ST_FAULT;
            };
            if exec
                .events
                .automatic
                .borrow()
                .forms
                .contains_key(&(program_index, class_index))
            {
                // SAFETY: same execution lease, with no map borrow across Load.
                return unsafe {
                    load_registered_form(state, program_index, class_index, false, out)
                };
            }
            (|| -> Result<(Variant, Option<(ProcInvokeBridge, usize)>), Fault> {
                let Some(loaded) = exec.programs.get(program_index) else {
                    return Err(Fault::internal(format!("unknown program {program_index}")));
                };
                let Some(descriptor) = loaded.class_descriptors.get(class_index).copied() else {
                    return Err(Fault::internal(format!("unknown class {class_index}")));
                };
                let Some(class) = loaded.program.classes.get(class_index) else {
                    return Err(Fault::internal(format!("unknown class {class_index}")));
                };
                let initialize = class.initialize;
                let has_terminate = class.terminate.is_some();
                let callback = match initialize {
                    Some(init) => Some((
                        exec.proc_invoker.ok_or_else(|| {
                            Fault::internal("rt_project_new_object requires an installed ProcInvoker for Class_Initialize",
                            )
                        })?,
                        init.0,
                    )),
                    None => None,
                };
                let instance_id = exec.next_instance_id;
                exec.next_instance_id += 1;
                let object = ObjectRef::from_project_instance(
                    instance_id,
                    class_index as i32,
                    program_index as i32,
                    has_terminate,
                    descriptor,
                );
                Ok((Variant::from_object_ref(object), callback))
            })()
        };
        let (value, callback) = match plan {
            Ok(plan) => plan,
            // SAFETY: the state borrow used to construct the plan ended above.
            Err(fault) => return unsafe { seat_fault(state, fault) },
        };
        if let Some((bridge, init)) = callback {
            // SAFETY: the installed bridge contract keeps its opaque context live.
            // The owned `Me` Variant is borrowed only for this synchronous call,
            // and no typed execution-state borrow is live while it may re-enter.
            let status = unsafe { (bridge.invoke)(bridge.ctx, program_index, init, &value, 0) };
            if status != ST_OK {
                if let Some(object) = value.as_object_ref() {
                    object.mark_initialization_failed();
                }
                return status;
            }
        }
        // SAFETY: the exported helper contract guarantees live unique state and aligned, initialized, uniquely writable typed output storage.
        unsafe { write_out(state, out, value) }
    })
}

fn variant_is_nothing(value: &Variant) -> bool {
    match value.vtype() {
        VarType::Object => value
            .as_object_ref()
            .is_none_or(|object| object.is_nothing_placeholder()),
        VarType::Empty | VarType::Null => true,
        _ => value.as_i16() == Some(0) || value.as_i32() == Some(0),
    }
}

#[cfg(test)]
fn object_identity(value: &Variant) -> i32 {
    value
        .as_object_ref()
        .map(|object| object.raw())
        .unwrap_or(0)
}

/// A new default instance of a document module (a class with the host-document field) takes
/// the host object the host registered for that module, if any. VM3 and compiled code both
/// create default instances through this.
pub fn attach_host_document(
    host: &dyn HostServices,
    class: &calcvba_ir::CalcClass,
    object: &ObjectRef,
) -> Result<(), Fault> {
    if !class
        .fields
        .iter()
        .any(|field| field.token == calcvba_bundle::HOST_DOCUMENT_FIELD)
    {
        return Ok(());
    }
    if let Some(document) = host
        .com()
        .document_object_variant(&class.name)
        .map_err(Fault::from_hal)?
    {
        object.project_field_set(calcvba_bundle::HOST_DOCUMENT_FIELD, document);
    }
    Ok(())
}

// SAFETY: same lease as rt_project_new_object and rt_project_predeclared_instance.
unsafe fn load_registered_form(
    state: *mut RawExecState,
    program_index: usize,
    class_index: usize,
    default: bool,
    out: *mut Variant,
) -> i32 {
    // SAFETY: the caller leases the state only until we have the class context.
    let Some(exec) = (unsafe { state_from_raw(state) }) else {
        return ST_FAULT;
    };
    let Some(classes) = exec.typed_class_context() else {
        return ST_FAULT;
    };
    let mut context = host_entry::TypedContext {
        remaining_blocks: u64::MAX,
    };
    // SAFETY: the state borrow ended. Load may re-enter through Initialize.
    let result =
        unsafe { classes.load_user_form(program_index, class_index, default, &mut context) };
    // SAFETY: callbacks have returned and the helper still owns the output cell.
    unsafe {
        if let Some(abort) =
            state_from_raw(state).and_then(|exec| exec.events.pending_abort.as_ref())
        {
            abort.status()
        } else {
            match result {
                Ok(value) => write_out(state, out, value),
                Err(fault) => seat_fault(state, fault),
            }
        }
    }
}

/// Runtime-helper raw-pointer entry point.
///
/// # Safety
/// Every raw pointer argument must satisfy the validity, lifetime, alignment, initialization,
/// aliasing, and pointer/length requirements documented on [RawExecState].
/// Specifically, non-null `state` must remain uniquely borrowed through any synchronous initializer callback, and a non-null `out` must identify an initialized, uniquely writable `Variant`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_project_predeclared_instance(
    state: *mut RawExecState,
    program_index: usize,
    class_index: usize,
    out: *mut Variant,
) -> i32 {
    with_status(|| {
        let plan = {
            // SAFETY: the exported helper contract supplies the live state. This
            // borrow ends before the optional initializer callback below.
            let Some(exec) = (unsafe { state_from_raw(state) }) else {
                return ST_FAULT;
            };
            if let Some(value) = exec
                .programs
                .get(program_index)
                .and_then(|loaded| loaded.predeclared_singletons.get(&class_index))
                .cloned()
            {
                // SAFETY: the map borrow has ended and the output cell is leased by the caller.
                return unsafe { write_out(state, out, value) };
            }
            if exec
                .events
                .automatic
                .borrow()
                .forms
                .contains_key(&(program_index, class_index))
            {
                // SAFETY: same execution lease, with no map borrow across Load.
                return unsafe {
                    load_registered_form(state, program_index, class_index, true, out)
                };
            }
            (|| -> Result<PredeclaredInitPlan, Fault> {
                let Some(loaded) = exec.programs.get(program_index) else {
                    return Err(Fault::internal(format!("unknown program {program_index}")));
                };
                let Some(descriptor) = loaded.class_descriptors.get(class_index).copied() else {
                    return Err(Fault::internal(format!("unknown class {class_index}")));
                };
                let Some(class) = loaded.program.classes.get(class_index) else {
                    return Err(Fault::internal(format!("unknown class {class_index}")));
                };
                let initialize = class.initialize;
                let has_terminate = class.terminate.is_some();
                let bridge = match initialize {
                    Some(_) => Some(exec.proc_invoker.ok_or_else(|| {
                        Fault::internal("rt_project_predeclared_instance requires an installed ProcInvoker for Class_Initialize",
                        )
                    })?),
                    None => None,
                };
                let instance_id = exec.next_instance_id;
                exec.next_instance_id += 1;
                let object = ObjectRef::from_project_instance(
                    instance_id,
                    class_index as i32,
                    program_index as i32,
                    has_terminate,
                    descriptor,
                );
                attach_host_document(exec.host, class, &object)?;
                let value = Variant::from_object_ref(object);
                exec.programs[program_index]
                    .predeclared_singletons
                    .insert(class_index, value.clone());
                Ok(PredeclaredInitPlan {
                    value,
                    callback: initialize.zip(bridge).map(|(init, bridge)| {
                        PredeclaredInitCallback {
                            bridge,
                            proc: init.0,
                        }
                    }),
                })
            })()
        };
        let PredeclaredInitPlan { value, callback } = match plan {
            Ok(plan) => plan,
            // SAFETY: the state borrow used to construct the plan ended above.
            Err(fault) => return unsafe { seat_fault(state, fault) },
        };
        if let Some(PredeclaredInitCallback { bridge, proc }) = callback {
            // SAFETY: the installed bridge contract keeps its opaque context live.
            // The owned `Me` Variant is borrowed only for this synchronous call,
            // and no typed execution-state borrow is live while it may re-enter.
            let status = unsafe { (bridge.invoke)(bridge.ctx, program_index, proc, &value, 0) };
            if status != ST_OK {
                if let Some(object) = value.as_object_ref() {
                    object.mark_initialization_failed();
                }
                // SAFETY: the callback returned, so the state may be borrowed again.
                let Some(exec) = (unsafe { state_from_raw(state) }) else {
                    return status;
                };
                let Some(loaded) = exec.programs.get_mut(program_index) else {
                    return status;
                };
                loaded.predeclared_singletons.remove(&class_index);
                return status;
            }
        }
        // SAFETY: the exported helper contract guarantees live unique state and aligned, initialized, uniquely writable typed output storage.
        unsafe { write_out(state, out, value) }
    })
}

/// Runtime-helper raw-pointer entry point.
///
/// # Safety
/// Every raw pointer argument must satisfy the validity, lifetime, alignment, initialization,
/// aliasing, and pointer/length requirements documented on [RawExecState].
/// Specifically, non-null `state` must be uniquely borrowed and `value` must identify an initialized `Variant` that remains readable for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_project_set_predeclared_instance(
    state: *mut RawExecState,
    program_index: usize,
    class_index: usize,
    value: *const Variant,
) -> i32 {
    with_status(|| {
        // SAFETY: the exported helper contract guarantees live unique state and an aligned, initialized, nonaliasing input valid for the borrow.
        let value = match unsafe { read_in(state, value, "predeclared value") } {
            Ok(value) => value,
            Err(status) => return status,
        };
        // SAFETY: the exported helper contract guarantees that a non-null state came from
        // `exec_state_as_raw` and remains uniquely borrowed for this synchronous call.
        let Some(exec) = (unsafe { state_from_raw(state) }) else {
            return ST_FAULT;
        };
        let Some(loaded) = exec.programs.get_mut(program_index) else {
            // SAFETY: the exported helper contract guarantees that non-null
            // `state` is the live, uniquely borrowed execution state.
            return unsafe {
                seat_fault(
                    state,
                    Fault::internal(format!("unknown program {program_index}")),
                )
            };
        };
        if class_index >= loaded.program.classes.len() {
            // SAFETY: the exported helper contract guarantees that non-null `state` is the live, uniquely borrowed execution state.
            return unsafe {
                seat_fault(
                    state,
                    Fault::internal(format!("unknown class {class_index}")),
                )
            };
        }
        if variant_is_nothing(value) {
            loaded.predeclared_singletons.remove(&class_index);
        } else {
            loaded
                .predeclared_singletons
                .insert(class_index, value.clone());
        }
        ST_OK
    })
}

/// Runtime-helper raw-pointer entry point.
///
/// # Safety
/// Every raw pointer argument must satisfy the validity, lifetime, alignment, initialization,
/// aliasing, and pointer/length requirements documented on [RawExecState].
/// Specifically, a non-null `state` must remain live, same-thread, and uniquely borrowed for the complete call, including any synchronous callback.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_err_clear(state: *mut RawExecState) -> i32 {
    with_status(|| {
        // SAFETY: the exported helper contract guarantees that a non-null state came from
        // `exec_state_as_raw` and remains uniquely borrowed for this synchronous call.
        let Some(exec) = (unsafe { state_from_raw(state) }) else {
            return ST_FAULT;
        };
        exec.err_engine.clear_all();
        ST_OK
    })
}

/// Clear the active error on explicit procedure exit.
///
/// # Safety
/// A non-null `state` must come from [exec_state_as_raw] and remain live,
/// uniquely borrowed and on the owning thread for this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_err_clear_on_exit(state: *mut RawExecState) -> i32 {
    with_status(|| {
        // SAFETY: the caller supplies live, uniquely borrowed execution state.
        let Some(exec) = (unsafe { state_from_raw(state) }) else {
            return ST_FAULT;
        };
        exec.err_engine.clear_err_on_exit();
        ST_OK
    })
}

/// Runtime-helper raw-pointer entry point.
///
/// # Safety
/// Every raw pointer argument must satisfy the validity, lifetime, alignment, initialization,
/// aliasing, and pointer/length requirements documented on [RawExecState].
/// Specifically, non-null `state` must be uniquely borrowed and a non-null `out` must identify aligned, initialized, uniquely writable storage for one `i32`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_err_number(state: *mut RawExecState, out: *mut i32) -> i32 {
    with_status(|| {
        // SAFETY: the exported helper contract guarantees that a non-null state came from
        // `exec_state_as_raw` and remains uniquely borrowed for this synchronous call.
        let Some(exec) = (unsafe { state_from_raw(state) }) else {
            return ST_FAULT;
        };
        // SAFETY: the exported helper contract guarantees live unique state and aligned, initialized, uniquely writable typed output storage.
        unsafe { write_out(state, out, exec.err_engine.err.number) }
    })
}

/// Runtime-helper raw-pointer entry point.
///
/// # Safety
/// Every raw pointer argument must satisfy the validity, lifetime, alignment, initialization,
/// aliasing, and pointer/length requirements documented on [RawExecState].
/// Specifically, non-null `state` must be uniquely borrowed and a non-null `out` must identify aligned, initialized, uniquely writable storage for one `i32`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_err_i32_field(
    state: *mut RawExecState,
    field: u32,
    out: *mut i32,
) -> i32 {
    with_status(|| {
        // SAFETY: the exported helper contract guarantees that a non-null state came from
        // `exec_state_as_raw` and remains uniquely borrowed for this synchronous call.
        let Some(exec) = (unsafe { state_from_raw(state) }) else {
            return ST_FAULT;
        };
        let value = match field {
            RT_ERR_FIELD_NUMBER => exec.err_engine.err.number,
            RT_ERR_FIELD_HELP_CONTEXT => exec.err_engine.err.help_context,
            RT_ERR_FIELD_LAST_DLL_ERROR => exec.err_engine.last_dll_error,
            // SAFETY: the exported helper contract guarantees that non-null `state` is the live, uniquely borrowed execution state.
            _ => return unsafe { seat_fault(state, Fault::internal("Err field is not numeric")) },
        };
        // SAFETY: the exported helper contract guarantees live unique state and aligned, initialized, uniquely writable typed output storage.
        unsafe { write_out(state, out, value) }
    })
}

/// Runtime-helper raw-pointer entry point.
///
/// # Safety
/// Every raw pointer argument must satisfy the validity, lifetime, alignment, initialization,
/// aliasing, and pointer/length requirements documented on [RawExecState].
/// On success, `out_ptr` receives a borrow into `state`; it remains valid only while that
/// state and the selected Err string remain alive and unmodified.
/// Specifically, non-null `state` must be uniquely borrowed; non-null `out_ptr` and `out_len` must identify initialized, uniquely writable pointer and `i32` slots and must not overlap.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_err_string_field_utf16(
    state: *mut RawExecState,
    field: u32,
    out_ptr: *mut *const u16,
    out_len: *mut i32,
) -> i32 {
    with_status(|| {
        // SAFETY: the exported helper contract guarantees that a non-null state came from
        // `exec_state_as_raw` and remains uniquely borrowed for this synchronous call.
        let Some(exec) = (unsafe { state_from_raw(state) }) else {
            return ST_FAULT;
        };
        let value = match field {
            RT_ERR_FIELD_DESCRIPTION => &exec.err_engine.err.description,
            RT_ERR_FIELD_SOURCE => &exec.err_engine.err.source,
            RT_ERR_FIELD_HELP_FILE => &exec.err_engine.err.help_file,
            // SAFETY: the exported helper contract guarantees that non-null `state` is the live, uniquely borrowed execution state.
            _ => return unsafe { seat_fault(state, Fault::internal("Err field is not string")) },
        };
        let units = value.as_units();
        let Ok(len) = i32::try_from(units.len()) else {
            // SAFETY: the exported helper contract guarantees that non-null `state` is the live, uniquely borrowed execution state.
            return unsafe { seat_fault(state, Fault::internal("Err field string is too long")) };
        };
        // SAFETY: the exported helper contract guarantees live unique state and aligned, initialized, uniquely writable typed output storage.
        let status = unsafe { write_out(state, out_ptr, units.as_ptr()) };
        if status != ST_OK {
            return status;
        }
        // SAFETY: the exported helper contract guarantees live unique state and aligned, initialized, uniquely writable typed output storage.
        unsafe { write_out(state, out_len, len) }
    })
}

/// Runtime-helper raw-pointer entry point.
///
/// # Safety
/// Every raw pointer argument must satisfy the validity, lifetime, alignment, initialization,
/// aliasing, and pointer/length requirements documented on [RawExecState].
/// Specifically, non-null `state` must be uniquely borrowed; non-null `out` must identify
/// an initialized, uniquely writable `i32` slot.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_erl_get(state: *mut RawExecState, out: *mut i32) -> i32 {
    with_status(|| {
        // SAFETY: the exported helper contract guarantees that a non-null state came from
        // `exec_state_as_raw` and remains uniquely borrowed for this synchronous call.
        let Some(exec) = (unsafe { state_from_raw(state) }) else {
            return ST_FAULT;
        };
        // SAFETY: the exported helper contract guarantees live unique state and aligned,
        // initialized, uniquely writable typed output storage.
        unsafe { write_out(state, out, exec.err_engine.erl_line) }
    })
}

fn coerced_string_utf16(value: &Variant) -> Result<Utf16String, Fault> {
    let coerced = arith::coerce_string(value).map_err(Fault::from_arith)?;
    Ok(coerced
        .as_bstr()
        .map(|b| Utf16String::from_bstr(&b))
        .unwrap_or_default())
}

/// Runtime-helper raw-pointer entry point.
///
/// # Safety
/// Every raw pointer argument must satisfy the validity, lifetime, alignment, initialization,
/// aliasing, and pointer/length requirements documented on [RawExecState].
/// Specifically, non-null `state` must be uniquely borrowed; non-null `value` must identify
/// a live `Variant` for the complete call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_err_set_field(
    state: *mut RawExecState,
    field: u32,
    value: *const Variant,
) -> i32 {
    with_status(|| {
        if value.is_null() {
            return ST_FAULT;
        }
        // SAFETY: the exported helper contract guarantees that a non-null state came from
        // `exec_state_as_raw` and remains uniquely borrowed for this synchronous call.
        let Some(exec) = (unsafe { state_from_raw(state) }) else {
            return ST_FAULT;
        };
        // SAFETY: null was rejected and the caller keeps the Variant live for this call.
        let value = unsafe { &*value };
        let field = match field {
            RT_ERR_FIELD_NUMBER => ErrField::Number,
            RT_ERR_FIELD_HELP_CONTEXT => ErrField::HelpContext,
            RT_ERR_FIELD_DESCRIPTION => ErrField::Description,
            RT_ERR_FIELD_SOURCE => ErrField::Source,
            RT_ERR_FIELD_HELP_FILE => ErrField::HelpFile,
            RT_ERR_FIELD_LAST_DLL_ERROR => ErrField::LastDllError,
            // SAFETY: state is live and uniquely borrowed, and exec is unused here.
            _ => return unsafe { seat_fault(state, Fault::internal("unknown Err field")) },
        };
        match exec.err_engine.set_field(field, value) {
            Ok(()) => ST_OK,
            // SAFETY: the exported helper contract guarantees that non-null `state` is the
            // live, uniquely borrowed execution state.
            Err(fault) => unsafe { seat_fault(state, fault) },
        }
    })
}

/// Runtime-helper raw-pointer entry point.
///
/// # Safety
/// Every raw pointer argument must satisfy the validity, lifetime, alignment, initialization,
/// aliasing, and pointer/length requirements documented on [RawExecState].
/// Specifically, a non-null `state` must remain live, same-thread, and uniquely borrowed for the complete call, including any synchronous callback.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_set_error_handler(
    state: *mut RawExecState,
    handler_kind: u32,
    block: u32,
) -> i32 {
    with_status(|| {
        // SAFETY: the exported helper contract guarantees that a non-null state came from
        // `exec_state_as_raw` and remains uniquely borrowed for this synchronous call.
        let Some(exec) = (unsafe { state_from_raw(state) }) else {
            return ST_FAULT;
        };
        let handler = match handler_kind {
            RT_ERROR_HANDLER_GOTO_0 => ErrorHandler::Goto0,
            RT_ERROR_HANDLER_RESUME_NEXT => ErrorHandler::ResumeNext,
            RT_ERROR_HANDLER_GOTO_LABEL => ErrorHandler::GotoLabel(BlockId(block as usize)),
            RT_ERROR_HANDLER_GOTO_MINUS_1 => ErrorHandler::GotoMinus1,
            _ => {
                // SAFETY: the exported helper contract guarantees that non-null
                // `state` is the live, uniquely borrowed execution state.
                return unsafe {
                    seat_fault(
                        state,
                        Fault::internal(format!("unknown error handler kind {handler_kind}")),
                    )
                };
            }
        };
        exec.err_engine.set_error_handler(&handler);
        ST_OK
    })
}

/// Runtime-helper raw-pointer entry point.
///
/// # Safety
/// Every raw pointer argument must satisfy the validity, lifetime, alignment, initialization,
/// aliasing, and pointer/length requirements documented on [RawExecState].
/// Specifically, non-null `state` must be uniquely borrowed and a non-null `out` must identify aligned, initialized, uniquely writable storage for one `i32`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_last_dll_error(state: *mut RawExecState, out: *mut i32) -> i32 {
    with_status(|| {
        // SAFETY: the exported helper contract guarantees that a non-null state came from
        // `exec_state_as_raw` and remains uniquely borrowed for this synchronous call.
        let Some(exec) = (unsafe { state_from_raw(state) }) else {
            return ST_FAULT;
        };
        // SAFETY: the exported helper contract guarantees live unique state and aligned, initialized, uniquely writable typed output storage.
        unsafe { write_out(state, out, exec.err_engine.last_dll_error) }
    })
}

/// Runtime-helper raw-pointer entry point.
///
/// # Safety
/// Every raw pointer argument must satisfy the validity, lifetime, alignment, initialization,
/// aliasing, and pointer/length requirements documented on [RawExecState].
/// Specifically, a non-null `state` must remain live, same-thread, and uniquely borrowed for the complete call, including any synchronous callback.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_set_last_dll_error(state: *mut RawExecState, value: i32) -> i32 {
    with_status(|| {
        // SAFETY: the exported helper contract guarantees that a non-null state came from
        // `exec_state_as_raw` and remains uniquely borrowed for this synchronous call.
        let Some(exec) = (unsafe { state_from_raw(state) }) else {
            return ST_FAULT;
        };
        exec.err_engine.last_dll_error = value;
        ST_OK
    })
}

/// Runtime-helper raw-pointer entry point.
///
/// # Safety
/// Every raw pointer argument must satisfy the validity, lifetime, alignment, initialization,
/// aliasing, and pointer/length requirements documented on [RawExecState].
/// Specifically, non-null `state` must be uniquely borrowed and a non-null `out_saved` must identify aligned, initialized, uniquely writable storage for one `RtSavedErrState`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_err_enter_activation(
    state: *mut RawExecState,
    out_saved: *mut RtSavedErrState,
) -> i32 {
    with_status(|| {
        // SAFETY: the exported helper contract guarantees that a non-null state came from
        // `exec_state_as_raw` and remains uniquely borrowed for this synchronous call.
        let Some(exec) = (unsafe { state_from_raw(state) }) else {
            return ST_FAULT;
        };
        let engine = &mut exec.err_engine;
        let saved = if engine.error_mode == ErrorMode::None && engine.active_error.is_none() {
            RtSavedErrState::default()
        } else {
            saved_err_to_raw(engine.enter_activation())
        };
        // SAFETY: the exported helper contract guarantees live unique state and aligned, initialized, uniquely writable typed output storage.
        unsafe { write_out(state, out_saved, saved) }
    })
}

/// Runtime-helper raw-pointer entry point.
///
/// # Safety
/// Every raw pointer argument must satisfy the validity, lifetime, alignment, initialization,
/// aliasing, and pointer/length requirements documented on [RawExecState].
/// Specifically, non-null `state` must be uniquely borrowed and `saved` must identify an initialized `RtSavedErrState` that remains readable for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_err_restore_activation(
    state: *mut RawExecState,
    saved: *const RtSavedErrState,
) -> i32 {
    with_status(|| {
        // SAFETY: the exported helper contract guarantees that a non-null state came from
        // `exec_state_as_raw` and remains uniquely borrowed for this synchronous call.
        let Some(exec) = (unsafe { state_from_raw(state) }) else {
            return ST_FAULT;
        };
        // SAFETY: the exported helper contract guarantees live unique state and an aligned, initialized, nonaliasing input valid for the borrow.
        let Ok(saved) = (unsafe { read_in(state, saved, "saved error state") }) else {
            return ST_FAULT;
        };
        if saved.error_mode_kind == RT_ERROR_MODE_NONE && saved.active_error_present == 0 {
            exec.err_engine.error_mode = ErrorMode::None;
            exec.err_engine.active_error = None;
            return ST_OK;
        }
        let saved = match saved_err_from_raw(*saved) {
            Ok(saved) => saved,
            // SAFETY: the exported helper contract guarantees that non-null `state` is the live, uniquely borrowed execution state.
            Err(fault) => return unsafe { seat_fault(state, fault) },
        };
        exec.err_engine.restore(saved);
        ST_OK
    })
}

/// Runtime-helper raw-pointer entry point.
///
/// # Safety
/// Every raw pointer argument must satisfy the validity, lifetime, alignment, initialization,
/// aliasing, and pointer/length requirements documented on [RawExecState].
/// Specifically, a non-null `state` must remain live, same-thread, and uniquely borrowed for the complete call, including any synchronous callback.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_raise_out_of_stack(state: *mut RawExecState) -> i32 {
    // SAFETY: the exported helper contract guarantees that non-null `state` is the live, uniquely borrowed execution state.
    with_status(|| unsafe { seat_fault(state, Fault::new(28, default_error_message(28))) })
}

/// Runtime-helper raw-pointer entry point.
///
/// # Safety
/// Every raw pointer argument must satisfy the validity, lifetime, alignment, initialization,
/// aliasing, and pointer/length requirements documented on [RawExecState].
/// Specifically, a non-null `state` must remain live, same-thread, and uniquely borrowed for the complete call, including any synchronous callback.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_raise_out_of_memory(state: *mut RawExecState) -> i32 {
    // SAFETY: the exported helper contract guarantees that non-null `state` is the live, uniquely borrowed execution state.
    with_status(|| unsafe { seat_fault(state, Fault::new(7, default_error_message(7))) })
}

/// Runtime-helper raw-pointer entry point.
///
/// # Safety
/// Every raw pointer argument must satisfy the validity, lifetime, alignment, initialization,
/// aliasing, and pointer/length requirements documented on [RawExecState].
/// Specifically, a non-null `state` must remain live, same-thread, and uniquely borrowed for the complete call, including any synchronous callback.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_raise_invalid_proc_ref(state: *mut RawExecState) -> i32 {
    // SAFETY: the exported helper contract guarantees that non-null `state` is the live, uniquely borrowed execution state.
    with_status(|| unsafe { seat_fault(state, Fault::new(490, "invalid procedure reference")) })
}

/// Runtime-helper raw-pointer entry point.
///
/// # Safety
/// Every raw pointer argument must satisfy the validity, lifetime, alignment, initialization,
/// aliasing, and pointer/length requirements documented on [RawExecState].
/// Specifically, a non-null `state` must remain live, same-thread, and uniquely borrowed for the complete call, including any synchronous callback.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_raise_type_mismatch(state: *mut RawExecState) -> i32 {
    // SAFETY: the exported helper contract guarantees that non-null `state` is the live, uniquely borrowed execution state.
    with_status(|| unsafe { seat_fault(state, Fault::new(13, default_error_message(13))) })
}

/// Runtime-helper raw-pointer entry point.
///
/// # Safety
/// Every raw pointer argument must satisfy the validity, lifetime, alignment, initialization,
/// aliasing, and pointer/length requirements documented on [RawExecState].
/// Specifically, when `source_len > 0`, `source_ptr` must identify exactly that many readable bytes in one allocation; null is permitted only for a zero-length source. Invalid UTF-8 is reported as a fault rather than being assumed valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_raise_error_number(
    state: *mut RawExecState,
    number: i32,
    inherit_fields: i32,
    source_ptr: *const u8,
    source_len: i32,
) -> i32 {
    with_status(|| {
        // SAFETY: the exported helper contract guarantees that a non-null state came from
        // `exec_state_as_raw` and remains uniquely borrowed for this synchronous call.
        let Some(exec) = (unsafe { state_from_raw(state) }) else {
            return ST_FAULT;
        };
        let source_len = match usize::try_from(source_len) {
            Ok(value) => value,
            Err(_) => {
                // SAFETY: the exported helper contract guarantees that non-null
                // `state` is the live, uniquely borrowed execution state.
                return unsafe {
                    seat_fault(state, Fault::internal("invalid Err.Raise source length"))
                };
            }
        };
        let default_source = if source_len == 0 {
            "VBAProject"
        } else {
            if source_ptr.is_null() {
                // SAFETY: the exported helper contract guarantees that non-null `state` is the live, uniquely borrowed execution state.
                return unsafe {
                    seat_fault(state, Fault::internal("invalid Err.Raise source pointer"))
                };
            }
            // SAFETY: the exported helper contract requires this non-null pointer
            // and converted length to describe one live readable byte allocation.
            let bytes = unsafe { std::slice::from_raw_parts(source_ptr, source_len) };
            match std::str::from_utf8(bytes) {
                Ok(value) => value,
                Err(_) => {
                    // SAFETY: the exported helper contract guarantees that non-null
                    // `state` is the live, uniquely borrowed execution state.
                    return unsafe {
                        seat_fault(state, Fault::internal("invalid Err.Raise source utf8"))
                    };
                }
            }
        };
        let fault =
            exec.err_engine
                .explicit_fault(number, RaiseFields::default(), inherit_fields != 0);
        exec.err_engine.raise(fault, default_source);
        ST_FAULT
    })
}

/// Runtime-helper raw-pointer entry point.
///
/// # Safety
/// Every raw pointer argument must satisfy the validity, lifetime, alignment, initialization,
/// aliasing, and pointer/length requirements documented on [RawExecState].
/// Specifically, a non-null `state` must remain live, same-thread, and uniquely borrowed for the complete call, including any synchronous callback.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_raise_runtime_error_number(
    state: *mut RawExecState,
    number: i32,
) -> i32 {
    // SAFETY: the exported helper contract guarantees that non-null `state` is the live, uniquely borrowed execution state.
    with_status(|| unsafe { seat_fault(state, Fault::standard(number)) })
}

/// Runtime-helper raw-pointer entry point.
///
/// # Safety
/// Every raw pointer argument must satisfy the validity, lifetime, alignment, initialization,
/// aliasing, and pointer/length requirements documented on [RawExecState].
/// Specifically, a non-null `state` must remain live, same-thread, and uniquely borrowed for the complete call, including any synchronous callback.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_raise_expected_array(state: *mut RawExecState) -> i32 {
    // SAFETY: the exported helper contract guarantees that non-null `state` is the live, uniquely borrowed execution state.
    with_status(|| unsafe { seat_fault(state, Fault::new(13, "expected an array")) })
}

/// Runtime-helper raw-pointer entry point.
///
/// # Safety
/// Every raw pointer argument must satisfy the validity, lifetime, alignment, initialization,
/// aliasing, and pointer/length requirements documented on [RawExecState].
/// Specifically, a non-null `state` must remain live, same-thread, and uniquely borrowed for the complete call, including any synchronous callback.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_raise_array_has_no_bounds(state: *mut RawExecState) -> i32 {
    // SAFETY: the exported helper contract guarantees that non-null `state` is the live, uniquely borrowed execution state.
    with_status(|| unsafe { seat_fault(state, Fault::new(9, "array has no bounds")) })
}

/// Runtime-helper raw-pointer entry point.
///
/// # Safety
/// Every raw pointer argument must satisfy the validity, lifetime, alignment, initialization,
/// aliasing, and pointer/length requirements documented on [RawExecState].
/// Specifically, a non-null `state` must remain live, same-thread, and uniquely borrowed for the complete call, including any synchronous callback.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_raise_fixed_or_temporarily_locked_array(
    state: *mut RawExecState,
) -> i32 {
    // SAFETY: the exported helper contract guarantees that non-null `state` is the live, uniquely borrowed execution state.
    with_status(|| unsafe { seat_fault(state, Fault::new(10, default_error_message(10))) })
}

/// Runtime-helper raw-pointer entry point.
///
/// # Safety
/// Every raw pointer argument must satisfy the validity, lifetime, alignment, initialization,
/// aliasing, and pointer/length requirements documented on [RawExecState].
/// Specifically, a non-null `state` must remain live, same-thread, and uniquely borrowed for the complete call, including any synchronous callback.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_raise_subscript_out_of_range(state: *mut RawExecState) -> i32 {
    // SAFETY: the exported helper contract guarantees that non-null `state` is the live, uniquely borrowed execution state.
    with_status(|| unsafe { seat_fault(state, Fault::standard(9)) })
}

/// Runtime-helper raw-pointer entry point.
///
/// # Safety
/// Every raw pointer argument must satisfy the validity, lifetime, alignment, initialization,
/// aliasing, and pointer/length requirements documented on [RawExecState].
/// Specifically, non-null `state` must be uniquely borrowed; non-null `out_dispatch` and `out_block` must identify separate aligned, initialized, uniquely writable `i32` and `u32` slots.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_route_fault(
    state: *mut RawExecState,
    resume: u32,
    resume_next: u32,
    current_line: i32,
    out_dispatch: *mut i32,
    out_block: *mut u32,
) -> i32 {
    with_status(|| {
        // SAFETY: the exported helper contract guarantees that a non-null state came from
        // `exec_state_as_raw` and remains uniquely borrowed for this synchronous call.
        let Some(exec) = (unsafe { state_from_raw(state) }) else {
            return ST_FAULT;
        };
        let action = match exec.err_engine.dispatch_fault(
            BlockId(resume as usize),
            BlockId(resume_next as usize),
            current_line,
        ) {
            Ok(action) => action,
            // SAFETY: the exported helper contract guarantees that non-null `state` is the live, uniquely borrowed execution state.
            Err(msg) => return unsafe { seat_fault(state, Fault::internal(msg)) },
        };
        match action {
            FaultAction::Propagate(fault) => {
                exec.err_engine.pending_fault = Some(fault);
                // SAFETY: the exported helper contract guarantees live unique state and aligned, initialized, uniquely writable typed output storage.
                unsafe { write_out(state, out_dispatch, RT_FAULT_DISP_UNWIND) }
            }
            FaultAction::ResumeNext(block) => {
                // SAFETY: the exported helper contract guarantees live unique state and aligned, initialized, uniquely writable typed output storage.
                if unsafe { write_out(state, out_block, block.0 as u32) } != ST_OK {
                    return ST_FAULT;
                }
                // SAFETY: the exported helper contract guarantees live unique state and aligned, initialized, uniquely writable typed output storage.
                unsafe { write_out(state, out_dispatch, RT_FAULT_DISP_RESUME_NEXT) }
            }
            FaultAction::Handle(block) => {
                // SAFETY: the exported helper contract guarantees live unique state and aligned, initialized, uniquely writable typed output storage.
                if unsafe { write_out(state, out_block, block.0 as u32) } != ST_OK {
                    return ST_FAULT;
                }
                // SAFETY: the exported helper contract guarantees live unique state and aligned, initialized, uniquely writable typed output storage.
                unsafe { write_out(state, out_dispatch, RT_FAULT_DISP_HANDLER) }
            }
        }
    })
}

/// Runtime-helper raw-pointer entry point.
///
/// # Safety
/// Every raw pointer argument must satisfy the validity, lifetime, alignment, initialization,
/// aliasing, and pointer/length requirements documented on [RawExecState].
/// Specifically, non-null `state` must be uniquely borrowed and a non-null `out_block` must identify aligned, initialized, uniquely writable storage for one `u32`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_resume(
    state: *mut RawExecState,
    target_kind: u32,
    label: u32,
    out_block: *mut u32,
) -> i32 {
    with_status(|| {
        // SAFETY: the exported helper contract guarantees that a non-null state came from
        // `exec_state_as_raw` and remains uniquely borrowed for this synchronous call.
        let Some(exec) = (unsafe { state_from_raw(state) }) else {
            return ST_FAULT;
        };
        let target = match target_kind {
            RT_RESUME_SAME => ResumeTarget::Same,
            RT_RESUME_NEXT => ResumeTarget::Next,
            RT_RESUME_LABEL => ResumeTarget::Label(BlockId(label as usize)),
            _ => {
                // SAFETY: the exported helper contract guarantees that non-null
                // `state` is the live, uniquely borrowed execution state.
                return unsafe {
                    seat_fault(
                        state,
                        Fault::internal(format!("unknown resume target {target_kind}")),
                    )
                };
            }
        };
        match exec.err_engine.resume(target) {
            // SAFETY: the exported helper contract guarantees live unique state and aligned, initialized, uniquely writable typed output storage.
            Ok(block) => unsafe { write_out(state, out_block, block.0 as u32) },
            // SAFETY: the exported helper contract guarantees that non-null `state` is the live, uniquely borrowed execution state.
            Err(fault) => unsafe { seat_fault(state, fault) },
        }
    })
}

impl Default for ErrEngine {
    fn default() -> Self {
        Self {
            error_mode: ErrorMode::None,
            active_error: None,
            err: ErrState::default(),
            erl_line: 0,
            last_dll_error: 0,
            pending_fault: None,
        }
    }
}

impl ErrEngine {
    pub fn save(&self) -> SavedErrState {
        SavedErrState {
            error_mode: self.error_mode,
            active_error: self.active_error,
        }
    }

    pub fn restore(&mut self, saved: SavedErrState) {
        self.error_mode = saved.error_mode;
        self.active_error = saved.active_error;
    }

    pub fn enter_activation(&mut self) -> SavedErrState {
        let saved = self.save();
        self.error_mode = ErrorMode::None;
        self.active_error = None;
        saved
    }

    pub fn clear_err(&mut self) {
        self.err = ErrState::default();
        self.erl_line = 0;
    }

    /// The `Err.Clear` statement: "clears all property settings of the Err object" (VBA
    /// reference), LastDllError among them. Excel 16.0.20625 (vbe2, env1.bas): after a
    /// GetEnvironmentVariableW that failed with 203, `Err.Clear`, then `Err.LastDllError` is 0.
    pub fn clear_all(&mut self) {
        self.clear_err();
        self.last_dll_error = 0;
    }

    pub fn field_value(&self, field: ErrField) -> Variant {
        match field {
            ErrField::Number => Variant::from_i32(self.err.number),
            ErrField::Description => Variant::from_string(&self.err.description),
            ErrField::Source => Variant::from_string(&self.err.source),
            ErrField::HelpFile => Variant::from_string(&self.err.help_file),
            ErrField::HelpContext => Variant::from_i32(self.err.help_context),
            ErrField::LastDllError => Variant::from_i32(self.last_dll_error),
        }
    }

    /// Apply an Err property write. Number alone leaves the other fields' inheritance intact.
    pub fn set_field(&mut self, field: ErrField, value: &Variant) -> Result<(), Fault> {
        let coerce_long = || {
            arith::coerce_numeric(value, NumericCoerceTarget::Long)
                .map(|value| value.as_i32().unwrap_or(0))
                .map_err(Fault::from_arith)
        };
        match field {
            ErrField::Number => {
                self.err.number = coerce_long()?;
                return Ok(());
            }
            ErrField::HelpContext => self.err.help_context = coerce_long()?,
            ErrField::Description => self.err.description = coerced_string_utf16(value)?,
            ErrField::Source => self.err.source = coerced_string_utf16(value)?,
            ErrField::HelpFile => self.err.help_file = coerced_string_utf16(value)?,
            ErrField::LastDllError => return Err(Fault::new(5, "Err.LastDllError is read-only")),
        }
        self.err.inherit_fields = true;
        Ok(())
    }

    pub fn clear_err_on_exit(&mut self) {
        if self.active_error.take().is_some() {
            self.clear_err();
        }
    }

    pub fn set_error_handler(&mut self, handler: &ErrorHandler) {
        self.clear_err();
        match handler {
            // Excel 16.0.20625.20142 (2026-12-01): after `On Error GoTo -1` in a handler, a new error
            // raised there enters the same handler again (6 entries before the test's guard stopped
            // it), where without it the error propagates to the caller. Entering the handler had
            // switched the mode to None; leaving the error state arms the handler that ran.
            ErrorHandler::GotoMinus1 => {
                if let Some(active) = self.active_error.take()
                    && self.error_mode == ErrorMode::None
                {
                    self.error_mode = active.handler;
                }
            }
            ErrorHandler::ResumeNext => self.error_mode = ErrorMode::ResumeNext,
            ErrorHandler::Goto0 => self.error_mode = ErrorMode::None,
            ErrorHandler::GotoLabel(block) => self.error_mode = ErrorMode::Goto(*block),
        }
    }

    /// Construct the fault produced by a Variant-valued Err.Raise.
    pub fn fault_from_raise_args(
        &self,
        [number, source, description, help_file, help_context]: [Option<&Variant>; 5],
        inherit: bool,
    ) -> Fault {
        let long = |value: &Variant| {
            arith::coerce_numeric(value, NumericCoerceTarget::Long)
                .map(|v| v.as_i32().unwrap_or(0))
                .map_err(Fault::from_arith)
        };
        let text = |value: Option<&Variant>| value.map(coerced_string_utf16).transpose();
        let coerce_args = || {
            let number = number.ok_or_else(|| Fault::new(449, default_error_message(449)))?;
            let number = long(number)?;
            let fields = RaiseFields {
                source: text(source)?,
                description: text(description)?,
                help_file: text(help_file)?,
                help_context: help_context.map(long).transpose()?,
            };
            Ok(self.explicit_fault(number, fields, inherit))
        };
        coerce_args().unwrap_or_else(|fault| fault)
    }

    /// Apply Err.Raise argument validation and omission rules before seating a fault.
    pub fn explicit_fault(&self, number: i32, fields: RaiseFields, inherit: bool) -> Fault {
        if number == 0 || number > 65535 {
            return Fault::new(5, default_error_message(5));
        }
        let inherit = inherit && self.err.inherit_fields;
        Fault {
            code: number,
            message: fields.description.unwrap_or_else(|| {
                if inherit {
                    self.err.description.clone()
                } else {
                    default_error_message(number).into()
                }
            }),
            source: fields
                .source
                .or_else(|| inherit.then(|| self.err.source.clone())),
            help_file: fields
                .help_file
                .or_else(|| inherit.then(|| self.err.help_file.clone())),
            help_context: fields
                .help_context
                .or_else(|| inherit.then_some(self.err.help_context)),
        }
    }

    /// Populate `Err` from a raised fault and stash it for the landing pad.
    pub fn raise(&mut self, mut fault: Fault, default_source: impl Into<Utf16String>) {
        self.err.number = fault.code;
        self.err.description = fault.message.clone();
        self.err.inherit_fields = true;

        let source = fault
            .source
            .clone()
            .unwrap_or_else(|| default_source.into());
        self.err.source = source.clone();
        fault.source = Some(source);

        let help_file = fault
            .help_file
            .clone()
            .unwrap_or_else(|| default_error_help_file().into());
        self.err.help_file = help_file.clone();
        fault.help_file = Some(help_file);

        let help_context = fault
            .help_context
            .unwrap_or_else(|| default_error_help_context(fault.code));
        self.err.help_context = help_context;
        fault.help_context = Some(help_context);

        self.pending_fault = Some(fault);
    }

    pub fn dispatch_fault(
        &mut self,
        resume: BlockId,
        resume_next: BlockId,
        current_line: i32,
    ) -> Result<FaultAction, &'static str> {
        let rp = ResumePoint {
            resume,
            resume_next,
            handler: self.error_mode,
        };
        match (self.error_mode, self.active_error.is_some()) {
            // A second fault escapes the active handler, even after a new On Error.
            (ErrorMode::None, _) | (_, true) => self
                .pending_fault
                .take()
                .map(FaultAction::Propagate)
                .ok_or("FaultDispatch reached with no pending fault"),
            (ErrorMode::ResumeNext, false) => {
                self.pending_fault = None;
                self.erl_line = current_line;
                // DISCREPANCY (see docs/OXIR_VM3_ERROR_MODEL.md R4, bd-ivaha.31):
                // this clears the active-error latch on the implicit skip, but
                // R4 (citing MS-VBAL §5.4.4) says it should be
                // `Some((resume, resume_next))`. `On Error Resume Next` does not
                // establish a handler, so `None` may be correct (an explicit
                // `Resume Next` under it would then be error 20) — but this is
                // NOT live-oracle-confirmed either way. Keep code and spec in
                // sync (they currently disagree) once a probe resolves it; the
                // Goto arm below latches `Some`.
                self.active_error = None;
                Ok(FaultAction::ResumeNext(resume_next))
            }
            (ErrorMode::Goto(handler), false) => {
                self.pending_fault = None;
                self.error_mode = ErrorMode::None;
                self.erl_line = current_line;
                self.active_error = Some(rp);
                Ok(FaultAction::Handle(handler))
            }
        }
    }

    pub fn resume(&mut self, target: ResumeTarget) -> Result<BlockId, Fault> {
        let Some(rp) = self.active_error.take() else {
            return Err(Fault::new(20, default_error_message(20)));
        };
        self.clear_err();
        self.error_mode = rp.handler;
        Ok(match target {
            ResumeTarget::Same => rp.resume,
            ResumeTarget::Next => rp.resume_next,
            ResumeTarget::Label(block) => block,
        })
    }
}

/// The default VBA message for a run-time error code.
pub fn default_error_message(code: i32) -> String {
    calcvba_runtime::default_error_message(code).to_string()
}

pub fn default_error_help_file() -> String {
    "C:\\Program Files\\Common Files\\Microsoft Shared\\VBA\\VBA7.1\\1033\\VbLR6.chm".to_string()
}

pub fn default_error_help_context(code: i32) -> i32 {
    let code = if code < 0 { 440 } else { code };
    let message = calcvba_runtime::default_error_message(code);
    if message == "Application-defined or object-defined error" {
        1_000_095
    } else {
        1_000_000 + code
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use calcvba_com::ComSubscriptionToken;
    #[test]
    fn host_error_fields_remain_separate_from_transport_diagnostics() {
        let error = calcvba_hal::HalError::adapter_fault(
            calcvba_hal::model::HalProfileId::Windows,
            calcvba_hal::model::CapabilityId::ComActivationDispatch,
            "invoke_early_bound",
            "transport detail: HRESULT 0x800A000D",
        )
        .with_host_error_code(13)
        .with_host_error_info(calcvba_hal::error::HostErrorInfo {
            source: Some("Host.Library".into()),
            description: Some("exact server text".into()),
            help_file: Some("host-help.chm".into()),
            help_context: Some(0x8000_0001),
        });
        assert!(error.to_diagnostic().message.contains("HRESULT"));
        let fault = Fault::from_hal(error);
        assert_eq!(fault.code, 13);
        assert_eq!(fault.message, "exact server text");
        assert_eq!(fault.source, Some(Utf16String::from("Host.Library")));
        assert_eq!(fault.help_file, Some(Utf16String::from("host-help.chm")));
        assert_eq!(fault.help_context, Some(0x8000_0001u32 as i32));
    }

    #[test]
    fn hal_fault_lone_surrogates_survive_err_engine_and_utf16_abi() {
        let source_units = [0x0053u16, 0xD800, 0x0072, 0x0063];
        let desc_units = [0x0044u16, 0xDC00, 0x002D, 0xDFFF];
        let help_units = [0x0048u16, 0xD801, 0x002E, 0x0063, 0x0068, 0x006D];
        let error = calcvba_hal::HalError::adapter_fault(
            calcvba_hal::model::HalProfileId::Linux,
            calcvba_hal::model::CapabilityId::ComActivationDispatch,
            "invoke_late_bound",
            "transport fallback",
        )
        .with_host_error_code(1000)
        .with_host_error_info(calcvba_hal::error::HostErrorInfo {
            source: Some(Utf16String::from_units(source_units)),
            description: Some(Utf16String::from_units(desc_units)),
            help_file: Some(Utf16String::from_units(help_units)),
            help_context: Some(42),
        });
        let fault = Fault::from_hal(error);
        assert_eq!(fault.message.as_units(), &desc_units);
        assert_eq!(
            fault.source.as_ref().map(Utf16String::as_units),
            Some(&source_units[..])
        );
        assert_eq!(
            fault.help_file.as_ref().map(Utf16String::as_units),
            Some(&help_units[..])
        );

        let host =
            calcvba_hal::adapters::null::NullHostServices::new(calcvba_hal::HostPolicy::default());
        let mut state = ExecState::new(&host);
        state.err_engine.raise(fault, "VBAProject");

        for (field, expected) in [
            (RT_ERR_FIELD_SOURCE, &source_units[..]),
            (RT_ERR_FIELD_DESCRIPTION, &desc_units[..]),
            (RT_ERR_FIELD_HELP_FILE, &help_units[..]),
        ] {
            let mut ptr = std::ptr::null();
            let mut len = 0;
            // SAFETY: uniquely borrowed live ExecState and initialized local out slots.
            let status = unsafe {
                rt_err_string_field_utf16(exec_state_as_raw(&mut state), field, &mut ptr, &mut len)
            };
            assert_eq!(status, ST_OK);
            // SAFETY: pointer/len borrow into live state's Err UTF-16 buffer.
            let units = unsafe { std::slice::from_raw_parts(ptr, len as usize) };
            assert_eq!(units, expected);
        }
    }
    #[test]
    fn execution_budget_exhaustion_never_wraps_or_modifies_vba_err() {
        let host =
            calcvba_hal::adapters::null::NullHostServices::new(calcvba_hal::HostPolicy::default());
        for initial in 0..128 {
            let mut state = ExecState::new(&host);
            state.steps = StepBudget::new(Some(initial));
            for _ in 0..initial {
                assert!(state.consume_execution_step());
            }
            assert!(!state.consume_execution_step());
            assert!(!state.consume_execution_step());
            assert_eq!(state.steps.limit(), Some(0));
            assert_eq!(state.err_engine.err.number, 0);
        }
        let mut state = ExecState::new(&host);
        state.steps = StepBudget::new(Some(u64::MAX));
        state.err_engine.err.number = 13;
        assert!(state.consume_execution_step());
        assert_eq!(state.steps.limit(), Some(u64::MAX - 1));
        assert_eq!(state.err_engine.err.number, 13);
    }
    use calcvba_com::{ComCallbackPayload, ComCallbackToken, ComMemberToken, ComObjectDescriptor};
    use calcvba_hal::adapters::null::NullHostServices;
    use calcvba_hal::{
        ComHal, ConsoleHal, DiagnosticsHal, DynamicLinkHal, EventPumpHal, FileSystemHal,
        HalDescriptor, HalProfileId, HalResult, HostPolicy, ProcessEnvHal, TimeLocaleHal,
        TypeLibCacheScope, TypeLibMetadataBlob, TypeLibResolveRequest, TypeLibResolvedIdentity,
        UiInteractionHal,
    };
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicPtr, Ordering};

    struct ReentrantUnsubscribeHost {
        inner: NullHostServices,
        state: AtomicPtr<RawExecState>,
        calls: Mutex<Vec<i32>>,
        owner_key: i64,
    }

    impl ReentrantUnsubscribeHost {
        fn new(owner_key: i64) -> Self {
            Self {
                inner: NullHostServices::new(HostPolicy::default()),
                state: AtomicPtr::new(std::ptr::null_mut()),
                calls: Mutex::new(Vec::new()),
                owner_key,
            }
        }
    }

    impl HostServices for ReentrantUnsubscribeHost {
        fn profile(&self) -> HalProfileId {
            self.inner.profile()
        }

        fn descriptor(&self) -> HalDescriptor {
            self.inner.descriptor()
        }

        fn policy(&self) -> &HostPolicy {
            self.inner.policy()
        }

        fn console(&self) -> &dyn ConsoleHal {
            self.inner.console()
        }

        fn ui(&self) -> &dyn UiInteractionHal {
            self.inner.ui()
        }

        fn events(&self) -> &dyn EventPumpHal {
            self.inner.events()
        }

        fn fs(&self) -> &dyn FileSystemHal {
            self.inner.fs()
        }

        fn process(&self) -> &dyn ProcessEnvHal {
            self.inner.process()
        }

        fn com(&self) -> &dyn ComHal {
            self
        }

        fn time_locale(&self) -> &dyn TimeLocaleHal {
            self.inner.time_locale()
        }

        fn dynlink(&self) -> &dyn DynamicLinkHal {
            self.inner.dynlink()
        }

        fn diag(&self) -> &dyn DiagnosticsHal {
            self.inner.diag()
        }
    }

    impl ComHal for ReentrantUnsubscribeHost {
        fn describe_object(&self, object: ObjectRef) -> HalResult<Option<ComObjectDescriptor>> {
            self.inner.com().describe_object(object)
        }

        fn subscribe_event(
            &self,
            object: ObjectRef,
            event: ComMemberToken,
        ) -> HalResult<ComSubscriptionToken> {
            self.inner.com().subscribe_event(object, event)
        }

        fn poll_event_callback(&self) -> HalResult<Option<ComCallbackPayload>> {
            self.inner.com().poll_event_callback()
        }

        fn event_callback_subscription(
            &self,
            callback: ComCallbackToken,
        ) -> HalResult<ComSubscriptionToken> {
            self.inner.com().event_callback_subscription(callback)
        }

        fn event_callback_arity(&self, callback: ComCallbackToken) -> HalResult<usize> {
            self.inner.com().event_callback_arity(callback)
        }

        fn resolve_typelib_reference(
            &self,
            request: &TypeLibResolveRequest,
        ) -> HalResult<TypeLibResolvedIdentity> {
            self.inner.com().resolve_typelib_reference(request)
        }

        fn load_typelib_metadata(
            &self,
            identity: &TypeLibResolvedIdentity,
        ) -> HalResult<TypeLibMetadataBlob> {
            self.inner.com().load_typelib_metadata(identity)
        }

        fn invalidate_typelib_cache(
            &self,
            scope: TypeLibCacheScope,
            reference_name: Option<&str>,
        ) -> HalResult<Variant> {
            self.inner
                .com()
                .invalidate_typelib_cache(scope, reference_name)
        }
    }

    #[test]
    fn goto_dispatch_demotes_and_resume_rearms() {
        let mut err = ErrEngine {
            error_mode: ErrorMode::Goto(BlockId(7)),
            pending_fault: Some(Fault::new(11, "division by zero")),
            ..ErrEngine::default()
        };
        let action = err
            .dispatch_fault(BlockId(1), BlockId(2), 100)
            .expect("dispatch");
        assert_eq!(action, FaultAction::Handle(BlockId(7)));
        assert_eq!(err.error_mode, ErrorMode::None);
        assert!(err.active_error.is_some());
        assert_eq!(err.erl_line, 100);

        let resume = err.resume(ResumeTarget::Next).expect("resume next");
        assert_eq!(resume, BlockId(2));
        assert_eq!(err.error_mode, ErrorMode::Goto(BlockId(7)));
    }

    #[test]
    fn resume_without_active_error_raises_20() {
        let mut err = ErrEngine::default();
        let fault = err
            .resume(ResumeTarget::Next)
            .expect_err("missing active error");
        assert_eq!(fault.code, 20);
    }

    #[test]
    fn checked_i32_shim_writes_output() {
        // SAFETY: this test passes a uniquely borrowed live ExecState and only
        // initialized local input/output slots that remain valid for every helper call.
        unsafe {
            let host = NullHostServices::new(HostPolicy::default());
            let mut state = ExecState::new(&host);
            let mut out = 0;
            let status = rt_add_i32(exec_state_as_raw(&mut state), 2, 5, &mut out);
            assert_eq!(status, ST_OK);
            assert_eq!(out, 7);
        }
    }

    #[test]
    fn checked_i32_shim_seats_overflow_fault() {
        // SAFETY: this test passes a uniquely borrowed live ExecState and only
        // initialized local input/output slots that remain valid for every helper call.
        unsafe {
            let host = NullHostServices::new(HostPolicy::default());
            let mut state = ExecState::new(&host);
            let mut out = 0;
            let status = rt_add_i32(exec_state_as_raw(&mut state), i32::MAX, 1, &mut out);
            assert_eq!(status, ST_FAULT);
            assert_eq!(state.err_engine.err.number, 6);
        }
    }

    #[test]
    fn raise_error_number_respects_legacy_error_defaults_and_err_raise_inheritance() {
        // SAFETY: this test passes a uniquely borrowed live ExecState and only
        // initialized local input/output slots that remain valid for every helper call.
        unsafe {
            let host = NullHostServices::new(HostPolicy::default());
            let mut state = ExecState::new(&host);
            let source = b"Main";

            state.err_engine.err = ErrState {
                number: 100,
                description: "previous description".into(),
                source: "PreviousSource".into(),
                help_file: "previous.chm".into(),
                help_context: 77,
                inherit_fields: true,
            };

            let status = rt_raise_error_number(
                exec_state_as_raw(&mut state),
                5,
                0,
                source.as_ptr(),
                source.len() as i32,
            );
            assert_eq!(status, ST_FAULT);
            assert_eq!(state.err_engine.err.number, 5);
            assert_eq!(state.err_engine.err.description, default_error_message(5));
            assert_eq!(state.err_engine.err.source, "Main");
            assert_eq!(state.err_engine.err.help_file, default_error_help_file());
            assert_eq!(
                state.err_engine.err.help_context,
                default_error_help_context(5)
            );

            state.err_engine.err = ErrState {
                number: 100,
                description: "previous description".into(),
                source: "PreviousSource".into(),
                help_file: "previous.chm".into(),
                help_context: 77,
                inherit_fields: true,
            };

            let status = rt_raise_error_number(
                exec_state_as_raw(&mut state),
                42,
                1,
                source.as_ptr(),
                source.len() as i32,
            );
            assert_eq!(status, ST_FAULT);
            assert_eq!(state.err_engine.err.number, 42);
            assert_eq!(state.err_engine.err.description, "previous description");
            assert_eq!(state.err_engine.err.source, "PreviousSource");
            assert_eq!(state.err_engine.err.help_file, "previous.chm");
            assert_eq!(state.err_engine.err.help_context, 77);
        }
    }

    #[test]
    fn err_field_getters_project_current_and_cleared_state() {
        // SAFETY: this test passes a uniquely borrowed live ExecState and only
        // initialized local input/output slots that remain valid for every helper call.
        unsafe {
            let host = NullHostServices::new(HostPolicy::default());
            let mut state = ExecState::new(&host);
            state
                .err_engine
                .raise(Fault::new(9, default_error_message(9)), "VBAProject");

            let mut number = 0;
            let status = rt_err_i32_field(
                exec_state_as_raw(&mut state),
                RT_ERR_FIELD_NUMBER,
                &mut number,
            );
            assert_eq!(status, ST_OK);
            assert_eq!(number, 9);

            let mut help_context = 0;
            let status = rt_err_i32_field(
                exec_state_as_raw(&mut state),
                RT_ERR_FIELD_HELP_CONTEXT,
                &mut help_context,
            );
            assert_eq!(status, ST_OK);
            assert_eq!(help_context, default_error_help_context(9));

            let mut ptr = std::ptr::null();
            let mut len = 0;
            let status = rt_err_string_field_utf16(
                exec_state_as_raw(&mut state),
                RT_ERR_FIELD_DESCRIPTION,
                &mut ptr,
                &mut len,
            );
            assert_eq!(status, ST_OK);
            // SAFETY: the ABI returned a pointer/length to the live state's UTF-16 string.
            let description =
                Utf16String::from_units(std::slice::from_raw_parts(ptr, len as usize));
            assert_eq!(description, default_error_message(9));

            let status = rt_err_clear(exec_state_as_raw(&mut state));
            assert_eq!(status, ST_OK);

            let status = rt_err_i32_field(
                exec_state_as_raw(&mut state),
                RT_ERR_FIELD_NUMBER,
                &mut number,
            );
            assert_eq!(status, ST_OK);
            assert_eq!(number, 0);

            let status = rt_err_string_field_utf16(
                exec_state_as_raw(&mut state),
                RT_ERR_FIELD_DESCRIPTION,
                &mut ptr,
                &mut len,
            );
            assert_eq!(status, ST_OK);
            assert_eq!(len, 0);
            assert!(!ptr.is_null());
        }
    }

    #[test]
    fn err_field_set_and_erl_get_round_trip() {
        // SAFETY: uniquely borrowed live ExecState and initialized local slots.
        unsafe {
            let host = NullHostServices::new(HostPolicy::default());
            let mut state = ExecState::new(&host);
            let number = Variant::from_i32(5);
            let status =
                rt_err_set_field(exec_state_as_raw(&mut state), RT_ERR_FIELD_NUMBER, &number);
            assert_eq!(status, ST_OK);
            assert_eq!(state.err_engine.err.number, 5);

            let description = Variant::from_string("custom".to_string());
            let status = rt_err_set_field(
                exec_state_as_raw(&mut state),
                RT_ERR_FIELD_DESCRIPTION,
                &description,
            );
            assert_eq!(status, ST_OK);
            assert_eq!(state.err_engine.err.description, "custom");
            assert!(state.err_engine.err.inherit_fields);

            state.err_engine.erl_line = 10;
            let mut erl = 0;
            let status = rt_erl_get(exec_state_as_raw(&mut state), &mut erl);
            assert_eq!(status, ST_OK);
            assert_eq!(erl, 10);

            let last_dll = Variant::from_i32(1);
            let status = rt_err_set_field(
                exec_state_as_raw(&mut state),
                RT_ERR_FIELD_LAST_DLL_ERROR,
                &last_dll,
            );
            assert_eq!(status, ST_FAULT);
        }
    }

    #[test]
    fn checked_i32_div_rem_shims_write_output() {
        // SAFETY: this test passes a uniquely borrowed live ExecState and only
        // initialized local input/output slots that remain valid for every helper call.
        unsafe {
            let host = NullHostServices::new(HostPolicy::default());
            let mut state = ExecState::new(&host);
            let mut out = 0;
            let status = rt_div_i32(exec_state_as_raw(&mut state), 17, 5, &mut out);
            assert_eq!(status, ST_OK);
            assert_eq!(out, 3);

            let status = rt_rem_i32(exec_state_as_raw(&mut state), 17, 5, &mut out);
            assert_eq!(status, ST_OK);
            assert_eq!(out, 2);
        }
    }

    #[test]
    fn checked_i32_div_rem_shims_seat_division_by_zero_fault() {
        // SAFETY: this test passes a uniquely borrowed live ExecState and only
        // initialized local input/output slots that remain valid for every helper call.
        unsafe {
            let host = NullHostServices::new(HostPolicy::default());
            let mut state = ExecState::new(&host);
            let mut out = 0;
            let status = rt_div_i32(exec_state_as_raw(&mut state), 17, 0, &mut out);
            assert_eq!(status, ST_FAULT);
            assert_eq!(state.err_engine.err.number, 11);

            state.err_engine.clear_err();
            let status = rt_rem_i32(exec_state_as_raw(&mut state), 17, 0, &mut out);
            assert_eq!(status, ST_FAULT);
            assert_eq!(state.err_engine.err.number, 11);
        }
    }

    #[test]
    fn checked_i16_shim_writes_output() {
        // SAFETY: this test passes a uniquely borrowed live ExecState and only
        // initialized local input/output slots that remain valid for every helper call.
        unsafe {
            let host = NullHostServices::new(HostPolicy::default());
            let mut state = ExecState::new(&host);
            let mut out = 0;
            let status = rt_add_i16(exec_state_as_raw(&mut state), 32_000, 12, &mut out);
            assert_eq!(status, ST_OK);
            assert_eq!(out, 32_012);
        }
    }

    #[test]
    fn checked_i16_shim_seats_overflow_fault() {
        // SAFETY: this test passes a uniquely borrowed live ExecState and only
        // initialized local input/output slots that remain valid for every helper call.
        unsafe {
            let host = NullHostServices::new(HostPolicy::default());
            let mut state = ExecState::new(&host);
            let mut out = 0;
            let status = rt_add_i16(
                exec_state_as_raw(&mut state),
                i32::from(i16::MAX),
                1,
                &mut out,
            );
            assert_eq!(status, ST_FAULT);
            assert_eq!(state.err_engine.err.number, 6);
        }
    }

    #[test]
    fn checked_u8_shim_writes_output() {
        // SAFETY: this test passes a uniquely borrowed live ExecState and only
        // initialized local input/output slots that remain valid for every helper call.
        unsafe {
            let host = NullHostServices::new(HostPolicy::default());
            let mut state = ExecState::new(&host);
            let mut out = 0;
            let status = rt_add_u8(exec_state_as_raw(&mut state), 12, 5, &mut out);
            assert_eq!(status, ST_OK);
            assert_eq!(out, 17);
        }
    }

    #[test]
    fn checked_u8_shim_seats_overflow_fault() {
        // SAFETY: this test passes a uniquely borrowed live ExecState and only
        // initialized local input/output slots that remain valid for every helper call.
        unsafe {
            let host = NullHostServices::new(HostPolicy::default());
            let mut state = ExecState::new(&host);
            let mut out = 0;
            let status = rt_add_u8(
                exec_state_as_raw(&mut state),
                i32::from(u8::MAX),
                1,
                &mut out,
            );
            assert_eq!(status, ST_FAULT);
            assert_eq!(state.err_engine.err.number, 6);
        }
    }

    #[test]
    fn checked_i64_shim_writes_output() {
        // SAFETY: this test passes a uniquely borrowed live ExecState and only
        // initialized local input/output slots that remain valid for every helper call.
        unsafe {
            let host = NullHostServices::new(HostPolicy::default());
            let mut state = ExecState::new(&host);
            let mut out = 0;
            let status = rt_add_i64(exec_state_as_raw(&mut state), 5_000_000_000, 12, &mut out);
            assert_eq!(status, ST_OK);
            assert_eq!(out, 5_000_000_012);
        }
    }

    #[test]
    fn checked_i64_shim_seats_overflow_fault() {
        // SAFETY: this test passes a uniquely borrowed live ExecState and only
        // initialized local input/output slots that remain valid for every helper call.
        unsafe {
            let host = NullHostServices::new(HostPolicy::default());
            let mut state = ExecState::new(&host);
            let mut out = 0;
            let status = rt_add_i64(exec_state_as_raw(&mut state), i64::MAX, 1, &mut out);
            assert_eq!(status, ST_FAULT);
            assert_eq!(state.err_engine.err.number, 6);
        }
    }

    #[test]
    fn checked_i64_div_rem_shims_write_output() {
        // SAFETY: this test passes a uniquely borrowed live ExecState and only
        // initialized local input/output slots that remain valid for every helper call.
        unsafe {
            let host = NullHostServices::new(HostPolicy::default());
            let mut state = ExecState::new(&host);
            let mut out = 0;
            let status = rt_div_i64(exec_state_as_raw(&mut state), 5_000_000_017, 5, &mut out);
            assert_eq!(status, ST_OK);
            assert_eq!(out, 1_000_000_003);

            let status = rt_rem_i64(exec_state_as_raw(&mut state), 5_000_000_017, 5, &mut out);
            assert_eq!(status, ST_OK);
            assert_eq!(out, 2);
        }
    }

    #[test]
    fn out_of_stack_shim_seats_vba_error_28() {
        // SAFETY: this test passes a uniquely borrowed live ExecState and only
        // initialized local input/output slots that remain valid for every helper call.
        unsafe {
            let host = NullHostServices::new(HostPolicy::default());
            let mut state = ExecState::new(&host);
            let status = rt_raise_out_of_stack(exec_state_as_raw(&mut state));
            assert_eq!(status, ST_FAULT);
            assert_eq!(state.err_engine.err.number, 28);
            assert_eq!(state.err_engine.err.description, "Out of stack space");
        }
    }

    #[test]
    fn invalid_proc_ref_shim_seats_vba_error_490() {
        // SAFETY: this test passes a uniquely borrowed live ExecState and only
        // initialized local input/output slots that remain valid for every helper call.
        unsafe {
            let host = NullHostServices::new(HostPolicy::default());
            let mut state = ExecState::new(&host);
            let status = rt_raise_invalid_proc_ref(exec_state_as_raw(&mut state));
            assert_eq!(status, ST_FAULT);
            assert_eq!(state.err_engine.err.number, 490);
            assert_eq!(
                state.err_engine.err.description,
                "invalid procedure reference"
            );
        }
    }

    #[test]
    fn activation_shims_clear_and_restore_error_policy() {
        // SAFETY: this test passes a uniquely borrowed live ExecState and only
        // initialized local input/output slots that remain valid for every helper call.
        unsafe {
            let host = NullHostServices::new(HostPolicy::default());
            let mut state = ExecState::new(&host);
            state.err_engine.error_mode = ErrorMode::Goto(BlockId(7));
            state.err_engine.active_error = Some(ResumePoint {
                resume: BlockId(2),
                resume_next: BlockId(3),
                handler: ErrorMode::ResumeNext,
            });

            let mut saved = RtSavedErrState::default();
            let status = rt_err_enter_activation(exec_state_as_raw(&mut state), &mut saved);
            assert_eq!(status, ST_OK);
            assert_eq!(state.err_engine.error_mode, ErrorMode::None);
            assert_eq!(state.err_engine.active_error, None);

            let status = rt_err_restore_activation(exec_state_as_raw(&mut state), &saved);
            assert_eq!(status, ST_OK);
            assert_eq!(state.err_engine.error_mode, ErrorMode::Goto(BlockId(7)));
            assert_eq!(
                state.err_engine.active_error,
                Some(ResumePoint {
                    resume: BlockId(2),
                    resume_next: BlockId(3),
                    handler: ErrorMode::ResumeNext,
                })
            );
        }
    }

    #[test]
    fn currency_shim_uses_scaled_i128_kernel() {
        // SAFETY: this test passes a uniquely borrowed live ExecState and only
        // initialized local input/output slots that remain valid for every helper call.
        unsafe {
            let host = NullHostServices::new(HostPolicy::default());
            let mut state = ExecState::new(&host);
            let mut out = 0;
            let status = rt_currency_mul(exec_state_as_raw(&mut state), 12_345, 67_891, &mut out);
            assert_eq!(status, ST_OK);
            assert_eq!(out, 83_811);
        }
    }

    #[test]
    fn variant_arith_shim_writes_variant_result() {
        // SAFETY: this test passes a uniquely borrowed live ExecState and only
        // initialized local input/output slots that remain valid for every helper call.
        unsafe {
            let host = NullHostServices::new(HostPolicy::default());
            let mut state = ExecState::new(&host);
            let lhs = Variant::from_i32(20);
            let rhs = Variant::from_i32(22);
            let mut out = Variant::empty();
            let status = rt_arith_v(
                exec_state_as_raw(&mut state),
                RT_ARITH_ADD,
                RT_NUMERIC_CHECKED_LONG,
                &lhs,
                &rhs,
                &mut out,
            );
            assert_eq!(status, ST_OK);
            assert_eq!(out.as_i32(), Some(42));
        }
    }

    #[test]
    fn variant_div_pow_shim_write_double_results() {
        // SAFETY: this test passes a uniquely borrowed live ExecState and only
        // initialized local input/output slots that remain valid for every helper call.
        unsafe {
            let host = NullHostServices::new(HostPolicy::default());
            let mut state = ExecState::new(&host);
            let lhs = Variant::from_f64(9.0);
            let rhs = Variant::from_f64(2.0);
            let mut out = Variant::empty();
            let status = rt_arith_v(
                exec_state_as_raw(&mut state),
                RT_ARITH_DIV,
                RT_NUMERIC_WIDENING,
                &lhs,
                &rhs,
                &mut out,
            );
            assert_eq!(status, ST_OK);
            assert_eq!(out.as_f64(), Some(4.5));

            let status = rt_arith_v(
                exec_state_as_raw(&mut state),
                RT_ARITH_POW,
                RT_NUMERIC_WIDENING,
                &lhs,
                &rhs,
                &mut out,
            );
            assert_eq!(status, ST_OK);
            assert_eq!(out.as_f64(), Some(81.0));
        }
    }

    #[test]
    fn variant_neg_shim_writes_variant_result() {
        // SAFETY: this test passes a uniquely borrowed live ExecState and only
        // initialized local input/output slots that remain valid for every helper call.
        unsafe {
            let host = NullHostServices::new(HostPolicy::default());
            let mut state = ExecState::new(&host);
            let src = Variant::from_f64(2.5);
            let mut out = Variant::empty();
            let status = rt_neg_v(
                exec_state_as_raw(&mut state),
                RT_NUMERIC_WIDENING,
                &src,
                &mut out,
            );
            assert_eq!(status, ST_OK);
            assert_eq!(out.as_f64(), Some(-2.5));
        }
    }

    #[test]
    fn variant_logical_shim_uses_shared_null_logic() {
        // SAFETY: this test passes a uniquely borrowed live ExecState and only
        // initialized local input/output slots that remain valid for every helper call.
        unsafe {
            let host = NullHostServices::new(HostPolicy::default());
            let mut state = ExecState::new(&host);
            let lhs = Variant::null();
            let rhs = Variant::from_bool(false);
            let mut out = Variant::empty();
            let status = rt_logical_v(
                exec_state_as_raw(&mut state),
                RT_LOGIC_AND,
                &lhs,
                &rhs,
                &mut out,
            );
            assert_eq!(status, ST_OK);
            assert_eq!(out.as_bool(), Some(false));
        }
    }

    #[test]
    fn variant_not_shim_preserves_null() {
        // SAFETY: this test passes a uniquely borrowed live ExecState and only
        // initialized local input/output slots that remain valid for every helper call.
        unsafe {
            let host = NullHostServices::new(HostPolicy::default());
            let mut state = ExecState::new(&host);
            let src = Variant::null();
            let mut out = Variant::empty();
            let status = rt_not_v(exec_state_as_raw(&mut state), &src, &mut out);
            assert_eq!(status, ST_OK);
            assert_eq!(out.vtype(), VarType::Null);
        }
    }

    #[test]
    fn variant_truthy_shim_treats_null_as_false() {
        // SAFETY: this test passes a uniquely borrowed live ExecState and only
        // initialized local input/output slots that remain valid for every helper call.
        unsafe {
            let host = NullHostServices::new(HostPolicy::default());
            let mut state = ExecState::new(&host);
            let src = Variant::null();
            let mut out = -1;
            let status = rt_truthy_v(exec_state_as_raw(&mut state), &src, &mut out);
            assert_eq!(status, ST_OK);
            assert_eq!(out, 0);
        }
    }

    #[test]
    fn variant_compare_shim_preserves_null() {
        // SAFETY: this test passes a uniquely borrowed live ExecState and only
        // initialized local input/output slots that remain valid for every helper call.
        unsafe {
            let host = NullHostServices::new(HostPolicy::default());
            let mut state = ExecState::new(&host);
            let lhs = Variant::null();
            let rhs = Variant::from_i32(1);
            let mut out = Variant::empty();
            let status = rt_compare_v(
                exec_state_as_raw(&mut state),
                RT_COMPARE_EQ,
                RT_STRING_COMPARE_BINARY,
                &lhs,
                &rhs,
                &mut out,
            );
            assert_eq!(status, ST_OK);
            assert_eq!(out.vtype(), VarType::Null);
        }
    }

    #[test]
    fn variant_numeric_coerce_shim_writes_variant_result() {
        // SAFETY: this test passes a uniquely borrowed live ExecState and only
        // initialized local input/output slots that remain valid for every helper call.
        unsafe {
            let host = NullHostServices::new(HostPolicy::default());
            let mut state = ExecState::new(&host);
            let src = Variant::from_f64(6.5);
            let mut out = Variant::empty();
            let status = rt_coerce_numeric_v(
                exec_state_as_raw(&mut state),
                RT_NUMERIC_CHECKED_DOUBLE,
                &src,
                &mut out,
            );
            assert_eq!(status, ST_OK);
            assert_eq!(out.as_f64(), Some(6.5));
        }
    }

    #[test]
    fn variant_numeric_coerce_shim_writes_boolean_result() {
        // SAFETY: this test passes a uniquely borrowed live ExecState and only
        // initialized local input/output slots that remain valid for every helper call.
        unsafe {
            let host = NullHostServices::new(HostPolicy::default());
            let mut state = ExecState::new(&host);
            let src = Variant::from_i32(2);
            let mut out = Variant::empty();
            let status = rt_coerce_numeric_v(
                exec_state_as_raw(&mut state),
                RT_NUMERIC_CHECKED_BOOLEAN,
                &src,
                &mut out,
            );
            assert_eq!(status, ST_OK);
            assert_eq!(out.as_bool(), Some(true));
        }
    }

    #[test]
    fn type_specific_releases_are_null_safe_and_match_only_their_type() {
        // SAFETY: this test passes a uniquely borrowed live ExecState and only
        // initialized local input/output slots that remain valid for every helper call.
        unsafe {
            let host = NullHostServices::new(HostPolicy::default());
            let mut state = ExecState::new(&host);
            assert_eq!(
                rt_bstr_release(exec_state_as_raw(&mut state), std::ptr::null_mut()),
                ST_OK
            );

            let mut text = Variant::from_string("abc");
            let status = rt_bstr_release(exec_state_as_raw(&mut state), &mut text);
            assert_eq!(status, ST_OK);
            assert_eq!(text.vtype(), VarType::Empty);

            let mut number = Variant::from_i32(7);
            let status = rt_bstr_release(exec_state_as_raw(&mut state), &mut number);
            assert_eq!(status, ST_OK);
            assert_eq!(number.as_i32(), Some(7));
        }
    }

    #[test]
    fn lib_invoke_shim_calls_shared_library_context() {
        // SAFETY: this test passes a uniquely borrowed live ExecState and only
        // initialized local input/output slots that remain valid for every helper call.
        unsafe {
            let host = NullHostServices::new(HostPolicy::default());
            let mut state = ExecState::new(&host);
            let len_id = NativeImplId::ALL
                .iter()
                .position(|id| *id == NativeImplId::Len)
                .expect("Len id") as u32;
            let args = [Variant::from_string("abcd")];
            let mut out = Variant::empty();
            let status = rt_lib_invoke(
                exec_state_as_raw(&mut state),
                len_id,
                args.as_ptr(),
                args.len(),
                &mut out,
            );
            assert_eq!(status, ST_OK);
            assert_eq!(out.as_i32(), Some(4));
        }
    }

    #[test]
    fn lib_invoke_accepts_null_pointer_for_zero_arguments() {
        // SAFETY: the live state and initialized output satisfy the helper contract;
        // null is explicitly permitted for the zero-length argument slice.
        unsafe {
            let host = NullHostServices::new(HostPolicy::default());
            let mut state = ExecState::new(&host);
            let date_id = NativeImplId::ALL
                .iter()
                .position(|id| *id == NativeImplId::DateNow)
                .expect("Date id") as u32;
            let mut out = Variant::empty();

            let status = rt_lib_invoke(
                exec_state_as_raw(&mut state),
                date_id,
                std::ptr::null(),
                0,
                &mut out,
            );

            assert_eq!(status, ST_OK);
            assert_eq!(out.as_date_f64(), Some(46_082.0));
        }
    }

    #[test]
    fn err_and_fault_shims_route_through_err_engine() {
        // SAFETY: this test passes a uniquely borrowed live ExecState and only
        // initialized local input/output slots that remain valid for every helper call.
        unsafe {
            let host = NullHostServices::new(HostPolicy::default());
            let mut state = ExecState::new(&host);
            state.err_engine.error_mode = ErrorMode::Goto(BlockId(9));
            state
                .err_engine
                .raise(Fault::new(11, "division by zero"), "TestProject");

            let mut dispatch = -1;
            let mut block = 0;
            let status = rt_route_fault(
                exec_state_as_raw(&mut state),
                1,
                2,
                77,
                &mut dispatch,
                &mut block,
            );
            assert_eq!(status, ST_OK);
            assert_eq!(dispatch, RT_FAULT_DISP_HANDLER);
            assert_eq!(block, 9);

            let mut resumed = 0;
            let status = rt_resume(
                exec_state_as_raw(&mut state),
                RT_RESUME_NEXT,
                0,
                &mut resumed,
            );
            assert_eq!(status, ST_OK);
            assert_eq!(resumed, 2);

            let mut number = -1;
            assert_eq!(
                rt_err_number(exec_state_as_raw(&mut state), &mut number),
                ST_OK
            );
            assert_eq!(number, 0);
            assert_eq!(
                rt_set_last_dll_error(exec_state_as_raw(&mut state), 1234),
                ST_OK
            );
            let mut last = 0;
            assert_eq!(
                rt_last_dll_error(exec_state_as_raw(&mut state), &mut last),
                ST_OK
            );
            assert_eq!(last, 1234);
        }
    }

    #[test]
    fn rt_resume_without_active_error_uses_state_default_source() {
        // SAFETY: this test passes a uniquely borrowed live ExecState and only
        // initialized local input/output slots that remain valid for every helper call.
        unsafe {
            let host = NullHostServices::new(HostPolicy::default());
            let mut state = ExecState::new(&host);
            state.default_error_source = "Main".to_string();
            state.err_engine.error_mode = ErrorMode::ResumeNext;

            let mut resumed = 0;
            let status = rt_resume(
                exec_state_as_raw(&mut state),
                RT_RESUME_NEXT,
                0,
                &mut resumed,
            );

            assert_eq!(status, ST_FAULT);
            assert_eq!(state.err_engine.err.number, 20);
            assert_eq!(state.err_engine.err.source, "Main");
        }
    }

    #[test]
    fn type_mismatch_shim_seats_error_13() {
        // SAFETY: this test passes a uniquely borrowed live ExecState and only
        // initialized local input/output slots that remain valid for every helper call.
        unsafe {
            let host = NullHostServices::new(HostPolicy::default());
            let mut state = ExecState::new(&host);

            let status = rt_raise_type_mismatch(exec_state_as_raw(&mut state));

            assert_eq!(status, ST_FAULT);
            assert_eq!(state.err_engine.err.number, 13);
            assert_eq!(state.err_engine.err.description, "Type mismatch");
        }
    }

    #[test]
    fn maybe_drain_shim_is_ok_when_queue_is_empty() {
        // SAFETY: this test passes a uniquely borrowed live ExecState and only
        // initialized local input/output slots that remain valid for every helper call.
        unsafe {
            calcvba_runtime::reset_pending_terminations();
            let host = NullHostServices::new(HostPolicy::default());
            let mut state = ExecState::new(&host);
            assert_eq!(rt_maybe_drain(exec_state_as_raw(&mut state)), ST_OK);
        }
    }

    /// A connection whose drop (the Unadvise) re-enters the runtime once and advises a new sink
    /// for the same terminating owner.
    struct ReentrantConnection {
        id: i32,
        host: &'static ReentrantUnsubscribeHost,
    }

    impl calcvba_com::call::ComEventConnection for ReentrantConnection {}

    impl Drop for ReentrantConnection {
        fn drop(&mut self) {
            self.host
                .calls
                .lock()
                .expect("unadvise calls lock")
                .push(self.id);
            if self.id == 41 {
                let state = self.host.state.load(Ordering::SeqCst);
                // SAFETY: the test stores the live state root before cleanup, and cleanup holds
                // no typed state borrow while it drops connections.
                let exec = unsafe { state_from_raw(state) }.expect("live reentry state");
                exec.insert_com_connection(
                    self.host.owner_key,
                    ComEventConnection {
                        connection: Box::new(ReentrantConnection {
                            id: 42,
                            host: self.host,
                        }),
                        owner: Variant::from_i32((self.host.owner_key >> 32) as i32),
                        program: 0,
                        binding: 9,
                    },
                );
            }
        }
    }

    #[test]
    fn terminated_owner_cleanup_unadvises_a_sink_advised_during_unadvise() {
        // SAFETY: the raw state root remains live for cleanup and the connection re-enters only
        // while cleanup has released every typed state borrow.
        unsafe {
            let owner_raw = 73i32;
            let key = (i64::from(owner_raw) << 32) | 9;
            let host: &'static ReentrantUnsubscribeHost =
                Box::leak(Box::new(ReentrantUnsubscribeHost::new(key)));
            let mut state = ExecState::new(host);
            state.insert_com_connection(
                key,
                ComEventConnection {
                    connection: Box::new(ReentrantConnection { id: 41, host }),
                    owner: Variant::from_i32(owner_raw),
                    program: 0,
                    binding: 9,
                },
            );
            state.events.withevents.insert(
                key,
                EventBinding {
                    owner: Variant::from_i32(owner_raw),
                    source: Variant::empty(),
                    order: 0,
                },
            );
            let mut raw_state = exec_state_as_raw(&mut state);
            host.state.store(raw_state, Ordering::SeqCst);

            termination::cleanup_terminated_owner(
                &mut raw_state,
                |raw| state_from_raw(*raw).expect("live cleanup state"),
                owner_raw,
            );

            assert_eq!(
                *host.calls.lock().expect("unadvise calls lock"),
                vec![41, 42]
            );
            assert!(state.events.com_connections.is_empty());
            assert!(state.events.withevents.is_empty());
        }
    }

    fn lifecycle_test_program(
        initialize: Option<FuncId>,
        terminate: Option<FuncId>,
        predeclared: bool,
    ) -> CalcProgram {
        CalcProgram {
            unit_name: "LifecycleTest".to_string(),
            classes: vec![calcvba_ir::CalcClass {
                name: "Widget".to_string(),
                runtime_type_name: None,
                predeclared,
                initialize,
                terminate,
                fields: Vec::new(),
                methods: Vec::new(),
                events: Vec::new(),
                as_new_fields: Vec::new(),
                implements: Vec::new(),
            }],
            ..CalcProgram::default()
        }
    }

    fn loaded_test_program(program: &CalcProgram) -> LoadedProgram<'_> {
        LoadedProgram {
            program,
            globals: Vec::new(),
            class_descriptors: runtime_class_descriptors_for_program(program),
            predeclared_singletons: HashMap::new(),
            event_routes: HashMap::new(),
        }
    }

    struct PredeclaredReentryCtx {
        state: *mut RawExecState,
        calls: usize,
        nested_status: i32,
        nested_identity: i32,
    }

    unsafe extern "C" fn reenter_predeclared_initializer(
        ctx: *mut c_void,
        target_prog: usize,
        _proc: usize,
        _me: *const Variant,
        _suppress: i32,
    ) -> i32 {
        if ctx.is_null() {
            return ST_FAULT;
        }
        // SAFETY: the test installs this exact context for the complete call.
        let ctx = unsafe { &mut *ctx.cast::<PredeclaredReentryCtx>() };
        ctx.calls += 1;
        let mut nested = Variant::empty();
        // SAFETY: the callback receives the still-live same-thread state and an
        // initialized unique output. The predeclared slot is already populated,
        // so this nested call does not recursively invoke the bridge.
        ctx.nested_status =
            unsafe { rt_project_predeclared_instance(ctx.state, target_prog, 0, &mut nested) };
        ctx.nested_identity = object_identity(&nested);
        ST_FAULT
    }

    #[test]
    fn predeclared_initializer_can_reenter_and_failed_instance_is_removed() {
        // This control-plane test deliberately avoids generated code and is suitable
        // for Miri: it exercises the callback/reborrow boundary with a fake entry.
        // SAFETY: all raw state, callback-context, and output pointers below come
        // from live uniquely owned test locals and are cleared before those expire.
        unsafe {
            let program = lifecycle_test_program(Some(FuncId(0)), None, true);
            let host = NullHostServices::new(HostPolicy::default());
            let mut state = ExecState::new(&host);
            state.programs.push(loaded_test_program(&program));
            let raw_state = exec_state_as_raw(&mut state);
            let mut callback = PredeclaredReentryCtx {
                state: raw_state,
                calls: 0,
                nested_status: ST_FAULT,
                nested_identity: 0,
            };
            assert_eq!(
                rt_install_proc_invoker(
                    raw_state,
                    (&raw mut callback).cast::<c_void>(),
                    Some(reenter_predeclared_initializer),
                ),
                ST_OK
            );
            let mut out = Variant::empty();

            let status = rt_project_predeclared_instance(raw_state, 0, 0, &mut out);

            assert_eq!(rt_clear_proc_invoker(raw_state), ST_OK);
            assert_eq!(status, ST_FAULT);
            assert_eq!(callback.calls, 1);
            assert_eq!(callback.nested_status, ST_OK);
            assert_ne!(callback.nested_identity, 0);
            assert!(state.programs[0].predeclared_singletons.is_empty());
        }
    }

    #[test]
    fn missing_initializer_bridge_does_not_consume_instance_identity() {
        // SAFETY: the raw state and initialized output remain live and uniquely
        // owned for the complete helper calls.
        unsafe {
            let program = lifecycle_test_program(Some(FuncId(0)), None, false);
            let host = NullHostServices::new(HostPolicy::default());
            let mut state = ExecState::new(&host);
            state.programs.push(loaded_test_program(&program));
            let initial_identity = state.next_instance_id;
            let raw_state = exec_state_as_raw(&mut state);
            let mut out = Variant::empty();

            assert_eq!(rt_project_new_object(raw_state, 0, 0, &mut out), ST_FAULT);
            assert_eq!(state.next_instance_id, initial_identity);
            assert_eq!(object_identity(&out), 0);
        }
    }

    struct PredeclaredReplacementCtx {
        state: *mut RawExecState,
        replacement_status: i32,
    }

    unsafe extern "C" fn replace_then_fail_predeclared_initializer(
        ctx: *mut c_void,
        target_prog: usize,
        _proc: usize,
        _me: *const Variant,
        _suppress: i32,
    ) -> i32 {
        if ctx.is_null() {
            return ST_FAULT;
        }
        // SAFETY: the test installs this exact context through the synchronous call.
        let ctx = unsafe { &mut *ctx.cast::<PredeclaredReplacementCtx>() };
        let replacement = Variant::from_i32(123);
        // SAFETY: callback owns the live raw state root and initialized replacement.
        ctx.replacement_status =
            unsafe { rt_project_set_predeclared_instance(ctx.state, target_prog, 0, &replacement) };
        ST_FAULT
    }

    #[test]
    fn failed_predeclared_initializer_clears_reentrant_replacement() {
        // SAFETY: all raw state, callback-context, and output pointers are derived
        // from live uniquely owned locals and the bridge is cleared before expiry.
        unsafe {
            let program = lifecycle_test_program(Some(FuncId(0)), None, true);
            let host = NullHostServices::new(HostPolicy::default());
            let mut state = ExecState::new(&host);
            state.programs.push(loaded_test_program(&program));
            let raw_state = exec_state_as_raw(&mut state);
            let mut callback = PredeclaredReplacementCtx {
                state: raw_state,
                replacement_status: ST_FAULT,
            };
            assert_eq!(
                rt_install_proc_invoker(
                    raw_state,
                    (&raw mut callback).cast::<c_void>(),
                    Some(replace_then_fail_predeclared_initializer),
                ),
                ST_OK
            );
            let mut out = Variant::empty();

            let status = rt_project_predeclared_instance(raw_state, 0, 0, &mut out);

            assert_eq!(rt_clear_proc_invoker(raw_state), ST_OK);
            assert_eq!(status, ST_FAULT);
            assert_eq!(callback.replacement_status, ST_OK);
            assert!(state.programs[0].predeclared_singletons.is_empty());
        }
    }

    struct DrainReentryCtx {
        state: *mut RawExecState,
        calls: usize,
        nested_status: i32,
    }

    unsafe extern "C" fn reenter_drain_callback(
        ctx: *mut c_void,
        _target_prog: usize,
        _proc: usize,
        _me: *const Variant,
        _suppress: i32,
    ) -> i32 {
        if ctx.is_null() {
            return ST_FAULT;
        }
        // SAFETY: the test installs this exact context for the complete call.
        let ctx = unsafe { &mut *ctx.cast::<DrainReentryCtx>() };
        ctx.calls += 1;
        // SAFETY: the callback receives the live same-thread state. The nested
        // drain observes the guard and returns without borrowing across recursion.
        ctx.nested_status = unsafe { rt_maybe_drain(ctx.state) };
        // SAFETY: the same live state may be used after the nested call returns.
        unsafe { rt_raise_runtime_error_number(ctx.state, 91) }
    }

    #[test]
    fn termination_drain_reentry_restores_err_and_resets_guard() {
        // This fake-entry lifecycle test contains no Cranelift execution and can run
        // under Miri to check raw callback reborrows and cleanup ordering.
        // SAFETY: all raw state, callback-context, and output pointers below come
        // from live uniquely owned test locals and are cleared before those expire.
        unsafe {
            calcvba_runtime::reset_pending_terminations();
            let program = lifecycle_test_program(None, Some(FuncId(0)), false);
            let host = NullHostServices::new(HostPolicy::default());
            let mut state = ExecState::new(&host);
            state.programs.push(loaded_test_program(&program));
            let raw_state = exec_state_as_raw(&mut state);
            let mut callback = DrainReentryCtx {
                state: raw_state,
                calls: 0,
                nested_status: ST_FAULT,
            };
            assert_eq!(
                rt_install_proc_invoker(
                    raw_state,
                    (&raw mut callback).cast::<c_void>(),
                    Some(reenter_drain_callback),
                ),
                ST_OK
            );
            let mut object = Variant::empty();
            assert_eq!(rt_project_new_object(raw_state, 0, 0, &mut object), ST_OK);
            drop(object);
            assert!(calcvba_runtime::has_pending_terminations());
            state
                .err_engine
                .raise(Fault::described(7, "saved Err"), "LifecycleTest");

            let status = rt_maybe_drain(raw_state);

            assert_eq!(rt_clear_proc_invoker(raw_state), ST_OK);
            assert_eq!(status, ST_OK);
            assert_eq!(callback.calls, 1);
            assert_eq!(callback.nested_status, ST_OK);
            assert_eq!(state.err_engine.err.number, 7);
            assert_eq!(state.err_engine.err.description, "saved Err");
            assert!(!state.draining);
            assert!(!calcvba_runtime::has_pending_terminations());
            calcvba_runtime::reset_pending_terminations();
        }
    }
}
pub mod host_entry;
