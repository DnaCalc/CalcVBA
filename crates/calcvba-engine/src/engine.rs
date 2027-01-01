//! Engine: the host orchestration entry point for the clean execution stack.
//!
//! `Engine` configures host services (HAL profile / policy / callbacks) and runs
//! VBA on the clean pipeline — `calcvba_bind` → `calcvba_ir::elaborate` →
//! `calcvba_vm3` — for a single source module (optionally carrying typelib/native/host
//! references, so an early-bound COM call reaches the resolver) or a `.basproj`
//! project closure. vm3 is the sole runtime; the legacy `Op`-bundle interpreter
//! and the older compiler/VM path were removed; see git history.

#[cfg(target_os = "windows")]
use std::ffi::c_void;
use std::sync::Arc;

use calcvba_com::PortableComProjection;
use calcvba_diagnostics::{Diagnostic, DiagnosticPhase as SharedDiagnosticPhase};
use calcvba_hal::{
    adapters::builder::HostBuilder,
    callbacks::HostCallbacks,
    model::{HalDescriptor, HalProfileId, HostPolicy, UnsupportedFeatureMode, native_host_profile},
    traits::HostServices,
};
use calcvba_runtime::{ObjectRef, Variant};
use calcvba_symbol::{CatalogTypeLibResolver, DictionarySource, TypeLibResolver};

use crate::runner::RuntimeProfileId;

pub use calcvba_jit::JIT_NOT_IMPLEMENTED_MESSAGE;
use calcvba_jit::{JitEngine, JitError, JitOutcome};
const DEFAULT_SINGLE_SOURCE_PROJECT_NAME: &str = "VBAProject";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiagnosticPhase {
    CompileTime,
    Runtime,
}

/// The outcome of a vm3 run for the differential harness: a result snapshot, an
/// out-of-scope construct to skip, or a genuine failure. The skip/fail split lets the
/// harness gate the golden snapshot on the subset vm3 currently runs, growing automatically
/// as vm3 implements more (an `Unsupported` program becomes `Ran` once its construct lands).
#[derive(Debug, Clone)]
pub enum Vm3Snapshot {
    /// The run completed: the module globals followed by the entry `Main` frame's locals.
    Ran(Vec<Variant>),
    /// vm3 does not yet implement a construct the program uses (an elaboration- or
    /// execution-time `Unimplemented`) — SKIP it (out of vm3's current scope, not a
    /// divergence). The string names the construct.
    Unsupported(String),
    /// A genuine failure: a bind error, an elaboration `Malformed`, an uncaught run-time
    /// fault, or a vm3 `Malformed` defect.
    Failed(String),
}

/// The final `Err` object of a run — the data the differential harness compares for the
/// error-state axis. Captured from the live VM, so it reflects the residual `Err` of a clean
/// completion (e.g. an error swallowed by `On Error Resume Next`) as well as an uncaught
/// raised error.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FinalErr {
    pub number: i32,
    pub source: String,
    pub description: String,
    pub last_dll_error: i32,
}

/// A run's observable outcome with its final `Err` object attached (axes 1 + 2), for the
/// differential harness. The snapshot-only methods remain for other callers. Distinguishes an
/// uncaught *VBA* error ([`SnapshotOutcome::Raised`]) from a compile/defect
/// ([`SnapshotOutcome::Failed`]) — a distinction the coarse `Result<_, _>` snapshot path
/// cannot make but the error axis needs.
#[derive(Debug, Clone)]
pub enum SnapshotOutcome {
    /// The run completed: `values` is the result snapshot, `err` the residual `Err` object.
    Completed { values: Vec<Variant>, err: FinalErr },
    /// An uncaught VBA run-time error propagated out; `err` carries its number/source/
    /// description.
    Raised { err: FinalErr },
    /// (vm3 only) vm3 does not yet implement a construct the program uses — SKIP it (out of
    /// scope, not a divergence).
    Unsupported(String),
    /// A genuine pre-execution defect (bind / linearize / elaborate / `Malformed`) — not a
    /// VBA run-time error.
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PhaseDiagnostic {
    phase: DiagnosticPhase,
    message: String,
    diagnostic: Box<Diagnostic>,
    /// The VBA `Err.Number` this diagnostic carries, when it wraps a runtime
    /// fault. Consumers that surface the error across a VBA boundary (the COM
    /// server's `EXCEPINFO`) need the real code, not a flattened default.
    vba_code: Option<i32>,
    vba_fault: Option<Box<calcvba_rt_abi::Fault>>,
}

impl PhaseDiagnostic {
    pub(crate) fn from_diagnostic(diagnostic: Diagnostic) -> Self {
        let phase = if diagnostic.phase.is_runtime() {
            DiagnosticPhase::Runtime
        } else {
            DiagnosticPhase::CompileTime
        };
        let message = diagnostic.message.clone();
        Self {
            phase,
            message,
            diagnostic: Box::new(diagnostic),
            vba_code: None,
            vba_fault: None,
        }
    }

    pub(crate) fn with_vba_code(mut self, code: i32) -> Self {
        self.vba_code = Some(code);
        self
    }

    pub fn vba_fault(&self) -> Option<&calcvba_rt_abi::Fault> {
        self.vba_fault.as_deref()
    }

    fn with_vba_fault(mut self, fault: calcvba_rt_abi::Fault) -> Self {
        self.vba_code = Some(fault.code);
        self.vba_fault = Some(Box::new(fault));
        self
    }

    pub fn phase(&self) -> DiagnosticPhase {
        self.phase
    }

    pub fn message(&self) -> &str {
        &self.message
    }

    pub fn diagnostic(&self) -> &Diagnostic {
        &self.diagnostic
    }

    /// The VBA `Err.Number` for a runtime fault, or `None` for a non-fault
    /// diagnostic (a host/compile error with no VBA code).
    pub fn vba_code(&self) -> Option<i32> {
        self.vba_code
    }
}

impl std::fmt::Display for PhaseDiagnostic {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let phase = match self.phase {
            DiagnosticPhase::CompileTime => "compile-time",
            DiagnosticPhase::Runtime => "runtime",
        };
        write!(f, "{phase} diagnostic: {}", self.message)
    }
}

impl std::error::Error for PhaseDiagnostic {}

fn deferred_compile_diagnostic(message: String) -> PhaseDiagnostic {
    PhaseDiagnostic::from_diagnostic(Diagnostic::error(
        "BIND-E-DEFERRED-COMPILE",
        SharedDiagnosticPhase::Bind,
        message,
    ))
}

fn jit_runtime_diagnostic(err: JitError) -> PhaseDiagnostic {
    let (code, message) = match err {
        JitError::BudgetExceeded => ("RUN-E-BUDGET", "execution budget exhausted".into()),
        JitError::Unsupported(what) | JitError::UnsupportedIn { what, .. } => {
            ("RUN-E-JIT-UNSUPPORTED", what)
        }
        JitError::Compile(msg) => ("RUN-E-JIT-COMPILE", msg),
        JitError::VbaCompile(msg) => return deferred_compile_diagnostic(msg),
        JitError::Runtime(msg) => ("RUN-E-JIT-RUNTIME", msg),
    };
    PhaseDiagnostic::from_diagnostic(Diagnostic::error(
        code,
        SharedDiagnosticPhase::Runtime,
        message,
    ))
}

fn jit_outcome_to_snapshot(outcome: JitOutcome) -> SnapshotOutcome {
    let err = FinalErr {
        number: outcome.err.number,
        source: outcome.err.source,
        description: outcome.err.description,
        last_dll_error: outcome.err.last_dll_error,
    };
    if outcome.raised {
        SnapshotOutcome::Raised { err }
    } else {
        SnapshotOutcome::Completed {
            values: outcome.values,
            err,
        }
    }
}

fn vm3_runtime_diagnostic(err: calcvba_vm3::Vm3Error) -> PhaseDiagnostic {
    let code = match &err {
        calcvba_vm3::Vm3Error::BudgetExceeded => "RUN-E-BUDGET",
        calcvba_vm3::Vm3Error::VbaCompile(message) => {
            return deferred_compile_diagnostic(message.clone());
        }
        calcvba_vm3::Vm3Error::Unimplemented { .. } => "VM3-E-UNIMPLEMENTED",
        calcvba_vm3::Vm3Error::Fault(_) | calcvba_vm3::Vm3Error::EventAbort(_) => "VM3-E-FAULT",
        calcvba_vm3::Vm3Error::Malformed(_)
        | calcvba_vm3::Vm3Error::Halted
        | calcvba_vm3::Vm3Error::DebugBreak
        | calcvba_vm3::Vm3Error::Waiting => "VM3-E-MALFORMED",
    };
    // A runtime fault carries the VBA Err.Number; keep it so consumers that
    // re-raise across a VBA boundary (the COM server EXCEPINFO) report the real
    // code (Err.Raise 457, subscript 9, overflow 6) instead of a flat default.
    let vba_fault = match &err {
        calcvba_vm3::Vm3Error::Fault(fault) | calcvba_vm3::Vm3Error::EventAbort(fault) => {
            Some(fault.clone())
        }
        _ => None,
    };
    let diagnostic = PhaseDiagnostic::from_diagnostic(Diagnostic::error(
        code,
        SharedDiagnosticPhase::Host,
        err.to_string(),
    ));
    match vba_fault {
        Some(fault) => diagnostic.with_vba_fault(fault),
        None => diagnostic,
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ExecBackend {
    #[default]
    Vm3,
    Jit,
}

impl ExecBackend {
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "vm3" => Some(Self::Vm3),
            "jit" => Some(Self::Jit),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Vm3 => "vm3",
            Self::Jit => "jit",
        }
    }

    pub fn is_jit(self) -> bool {
        matches!(self, Self::Jit)
    }
}

impl std::fmt::Display for ExecBackend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Default)]
pub struct HostConfig {
    pub backend: ExecBackend,
}

impl HostConfig {
    pub fn vm3() -> Self {
        Self {
            backend: ExecBackend::Vm3,
        }
    }

    pub fn jit() -> Self {
        Self {
            backend: ExecBackend::Jit,
        }
    }
}

#[derive(Clone, Default)]
pub struct HostProfileProvider {
    typelib_resolver: Option<Arc<dyn TypeLibResolver>>,
    portable_com_projection: Option<Arc<PortableComProjection>>,
    host_policy: Option<HostPolicy>,
}

impl HostProfileProvider {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_typelib_resolver(mut self, resolver: Arc<dyn TypeLibResolver>) -> Self {
        self.typelib_resolver = Some(resolver);
        self
    }

    pub fn with_portable_com_projection(mut self, projection: Arc<PortableComProjection>) -> Self {
        self.portable_com_projection = Some(projection);
        self
    }

    pub fn with_host_policy(mut self, policy: HostPolicy) -> Self {
        self.host_policy = Some(policy);
        self
    }
}

pub struct Engine {
    config: HostConfig,
    runtime_profile: RuntimeProfileId,
    portability_mode: Option<calcvba_symbol::portability::Mode>,
    host_callbacks: Option<Arc<dyn HostCallbacks>>,
    portable_com_projection: Option<Arc<PortableComProjection>>,
    typelib_resolver: Arc<dyn TypeLibResolver>,
    dictionary_source: Option<DictionarySource>,
    host_services: Arc<dyn HostServices>,
}

/// A project runtime session: the in-process COM server's create-class / invoke-member /
/// event-sink surface over a linked [`calcvba_ir::OxImage`], on vm3 or the JIT (the
/// engine's configured backend). Built by [`Engine::prepare_image_session`].
pub struct ProjectRuntimeSession {
    backend: SessionBackend,
    host_services: Arc<dyn HostServices>,
    object_owner: calcvba_runtime::object_owner::RuntimeObjectOwner,
}

// One session per server process: the VM3 is kept inline rather than boxed.
#[allow(clippy::large_enum_variant)]
enum SessionBackend {
    Vm3(calcvba_vm3::Vm3<'static>),
    Jit(Box<JitImageSession>),
    /// A JIT session lent to a host event callback while its run is suspended in RaiseEvent:
    /// the run owns the session, so a nested call is refused instead of entering it twice.
    JitBusy,
}

/// A compiled image and its session, retained for the process as vm3's linked programs are.
struct JitImageSession {
    programs: &'static [calcvba_ir::CalcProgram],
    image: &'static calcvba_jit::CompiledImage<'static>,
    session: calcvba_jit::JitSession<'static>,
}

#[path = "default_instances.rs"]
mod default_instances;
pub use default_instances::DefaultInstanceAccess;

fn jit_busy_diagnostic() -> PhaseDiagnostic {
    PhaseDiagnostic::from_diagnostic(Diagnostic::error(
        "JIT-E-REENTRY",
        SharedDiagnosticPhase::Host,
        "the JIT session is running the event that made this call; re-entry is not supported",
    ))
}

/// A JIT member call's outcome as vm3 reports it: the value, or the VBA fault it raised.
fn jit_value(outcome: Result<JitOutcome, JitError>) -> Result<Variant, PhaseDiagnostic> {
    let outcome = outcome.map_err(jit_runtime_diagnostic)?;
    if outcome.raised {
        let mut fault =
            calcvba_rt_abi::Fault::described(outcome.err.number, outcome.err.description);
        if !outcome.err.source.is_empty() {
            fault.source = Some(outcome.err.source.into());
        }
        let message = format!("runtime error {}: {}", fault.code, fault.message);
        return Err(PhaseDiagnostic::from_diagnostic(Diagnostic::error(
            "JIT-E-FAULT",
            SharedDiagnosticPhase::Host,
            message,
        ))
        .with_vba_fault(fault));
    }
    Ok(outcome
        .values
        .into_iter()
        .next()
        .unwrap_or_else(Variant::empty))
}

impl JitImageSession {
    /// Resolve `name` on the object's class descriptor through the session's dispatch plan cache.
    fn member(
        &mut self,
        object: &ObjectRef,
        name: &str,
        kind: Option<calcvba_bundle::ProjectMemberKind>,
    ) -> Result<(usize, &'static calcvba_runtime::RuntimeMemberDescriptor), PhaseDiagnostic> {
        use calcvba_runtime::ObjectRefExt;
        let not_supported = || {
            PhaseDiagnostic::from_diagnostic(Diagnostic::error(
                "JIT-E-FAULT",
                SharedDiagnosticPhase::Host,
                calcvba_runtime::default_error_message(438),
            ))
            .with_vba_fault(calcvba_rt_abi::Fault::new(
                438,
                calcvba_runtime::default_error_message(438),
            ))
        };
        let program_index = usize::try_from(object.bundle_id()).map_err(|_| not_supported())?;
        let dispatch = object
            .class_descriptor()
            .dispatch_interface()
            .ok_or_else(not_supported)?;
        let requested_kind = kind.map(calcvba_rt_abi::runtime_invoke_kind);
        let plan = self
            .session
            .dispatch_plan_cache_mut()
            .resolve_project_member_for_host(dispatch, name, requested_kind)
            .ok_or_else(not_supported)?;
        let member = dispatch
            .member_at(plan.member_index)
            .ok_or_else(not_supported)?;
        Ok((program_index, member))
    }

    fn invoke(
        &mut self,
        object: ObjectRef,
        name: &str,
        kind: Option<calcvba_bundle::ProjectMemberKind>,
        args: &mut [Variant],
        aliases: &[usize],
    ) -> Result<Variant, PhaseDiagnostic> {
        let (program, member) = self.member(&object, name, kind)?;
        let effective_kind = kind
            .map(calcvba_rt_abi::runtime_invoke_kind)
            .unwrap_or(member.invoke_kind);
        self.invoke_descriptor(object, program, member, effective_kind, args, aliases)
    }

    fn invoke_descriptor(
        &mut self,
        object: ObjectRef,
        program: usize,
        member: &'static calcvba_runtime::RuntimeMemberDescriptor,
        invoke_kind: calcvba_runtime::RuntimeMemberInvokeKind,
        args: &mut [Variant],
        aliases: &[usize],
    ) -> Result<Variant, PhaseDiagnostic> {
        use calcvba_runtime::{
            ObjectRefExt, RuntimeMemberBacking, RuntimeMemberInvokeKind, RuntimeValueType,
        };
        let fault_diag = |fault: calcvba_rt_abi::Fault| {
            let message = format!("runtime error {}: {}", fault.code, fault.message);
            PhaseDiagnostic::from_diagnostic(Diagnostic::error(
                "JIT-E-FAULT",
                SharedDiagnosticPhase::Host,
                message,
            ))
            .with_vba_fault(fault)
        };
        match member.backing {
            RuntimeMemberBacking::Proc(proc) => {
                let func = calcvba_ir::FuncId(proc);
                // A host passes an omitted argument as Missing; an Optional parameter then starts
                // as a call that leaves it out starts it, exactly as vm3 binds it.
                const MISSING: i32 = 0x8002_0004u32 as i32;
                // An object of another session can come back through a host.
                let locals = &self
                    .programs
                    .get(program)
                    .and_then(|program| program.funcs.get(func.0))
                    .ok_or_else(|| {
                        fault_diag(calcvba_rt_abi::Fault::new(
                            438,
                            calcvba_runtime::default_error_message(438),
                        ))
                    })?
                    .locals;
                for (index, arg) in args.iter_mut().enumerate() {
                    if arg.vtype() == calcvba_runtime::VarType::Error
                        && arg.as_error_code() == Some(MISSING)
                        && let Some(omitted) = locals
                            .get(index + 1)
                            .and_then(calcvba_vm3::omitted_param_value)
                    {
                        *arg = omitted.map_err(vm3_runtime_diagnostic)?;
                    }
                }
                jit_value(self.image.invoke_member_in_session(
                    &mut self.session,
                    program,
                    func,
                    Variant::from_object_ref(object),
                    args,
                    aliases,
                    None,
                ))
            }
            RuntimeMemberBacking::Field(field_token) => match invoke_kind {
                RuntimeMemberInvokeKind::PropertyGet | RuntimeMemberInvokeKind::Method => {
                    if !args.is_empty() {
                        return Err(fault_diag(calcvba_rt_abi::Fault::new(
                            450,
                            calcvba_runtime::default_error_message(450),
                        )));
                    }
                    let raw = object
                        .project_field_get(field_token)
                        .unwrap_or_else(Variant::empty);
                    let target_ty = member.return_type.unwrap_or(RuntimeValueType::Variant);
                    calcvba_rt_abi::coerce_value_for_runtime_type(&raw, target_ty)
                        .map_err(fault_diag)
                }
                RuntimeMemberInvokeKind::PropertyLet => {
                    let [value] = args else {
                        return Err(fault_diag(calcvba_rt_abi::Fault::new(
                            450,
                            calcvba_runtime::default_error_message(450),
                        )));
                    };
                    let target_ty = member
                        .params
                        .last()
                        .map_or(RuntimeValueType::Variant, |param| param.value_type);
                    let coerced = calcvba_rt_abi::coerce_value_for_runtime_type(value, target_ty)
                        .map_err(fault_diag)?;
                    object.project_field_set(field_token, coerced);
                    Ok(Variant::empty())
                }
                RuntimeMemberInvokeKind::PropertySet => {
                    let [value] = args else {
                        return Err(fault_diag(calcvba_rt_abi::Fault::new(
                            450,
                            calcvba_runtime::default_error_message(450),
                        )));
                    };
                    if value.vtype() != calcvba_runtime::VarType::Object {
                        return Err(fault_diag(calcvba_rt_abi::Fault::new(
                            424,
                            calcvba_runtime::default_error_message(424),
                        )));
                    }
                    object.project_field_set(field_token, value.clone());
                    Ok(Variant::empty())
                }
            },
            RuntimeMemberBacking::None => Err(fault_diag(calcvba_rt_abi::Fault::new(
                438,
                calcvba_runtime::default_error_message(438),
            ))),
        }
    }
}

impl calcvba_runtime::events::MemberInvoker for ProjectRuntimeSession {
    fn invoke_member(
        &mut self,
        object: ObjectRef,
        member: &'static calcvba_runtime::RuntimeMemberDescriptor,
        invoke_kind: calcvba_runtime::RuntimeMemberInvokeKind,
        args: &mut [Variant],
        aliases: &[usize],
    ) -> Result<Variant, calcvba_runtime::events::MemberFault> {
        self.invoke_member_descriptor_with_writebacks(object, member, invoke_kind, args, aliases)
            .map_err(|diag| {
                let number = diag
                    .vba_fault
                    .as_ref()
                    .map(|fault| fault.code)
                    .or(diag.vba_code)
                    .unwrap_or(5);
                let description = diag
                    .vba_fault
                    .as_ref()
                    .map(|fault| fault.message.clone())
                    .unwrap_or_else(|| diag.diagnostic.message.clone().into());
                let source = diag
                    .vba_fault
                    .as_ref()
                    .and_then(|fault| fault.source.clone())
                    .unwrap_or_default();
                let help_file = diag
                    .vba_fault
                    .as_ref()
                    .and_then(|fault| fault.help_file.clone())
                    .unwrap_or_default();
                let help_context = diag
                    .vba_fault
                    .as_ref()
                    .and_then(|fault| fault.help_context)
                    .unwrap_or(0);
                calcvba_runtime::events::MemberFault {
                    number,
                    description,
                    source,
                    help_file,
                    help_context,
                    compile: false,
                }
            })
    }
}

impl ProjectRuntimeSession {
    /// Install a weak between-runs [`calcvba_runtime::events::MemberInvoker`] inherited by every
    /// project class instance created in this session (including `New` inside VBA methods).
    pub fn set_member_invoker(
        &mut self,
        invoker: std::rc::Weak<std::cell::RefCell<dyn calcvba_runtime::events::MemberInvoker>>,
    ) {
        self.object_owner.set_member_invoker(invoker);
    }

    /// Mint a project-class instance by name (running its `Class_Initialize`) in the entry
    /// program. A class the image doesn't declare is "can't create object" (429, surfaced as a
    /// diagnostic).
    pub fn create_class_instance(
        &mut self,
        class_name: &str,
    ) -> Result<ObjectRef, PhaseDiagnostic> {
        let host = Arc::clone(&self.host_services);
        let _policy = host.enter_policy();
        let _owner = self.object_owner.enter();
        let value = match &mut self.backend {
            SessionBackend::Vm3(vm) => vm
                .create_project_instance(class_name)
                .map_err(vm3_runtime_diagnostic)?,
            SessionBackend::Jit(jit) => {
                let program = jit.programs.len() - 1;
                let class = jit.programs[program]
                    .classes
                    .iter()
                    .position(|class| class.name.eq_ignore_ascii_case(class_name))
                    .ok_or_else(|| {
                        PhaseDiagnostic::from_diagnostic(Diagnostic::error(
                            "JIT-E-CREATE",
                            SharedDiagnosticPhase::Host,
                            format!("ActiveX component can't create object: {class_name}"),
                        ))
                        .with_vba_code(429)
                    })?;
                jit_value(
                    jit.image
                        .new_instance_in_session(&mut jit.session, program, class),
                )?
            }
            SessionBackend::JitBusy => return Err(jit_busy_diagnostic()),
        };
        value.as_object_ref().ok_or_else(|| {
            PhaseDiagnostic::from_diagnostic(Diagnostic::error(
                "VM3-E-CREATE",
                SharedDiagnosticPhase::Host,
                format!("New {class_name} did not yield an object instance"),
            ))
        })
    }

    /// Invoke a member by name on a held instance with pre-marshaled by-value args.
    pub fn invoke_member_values(
        &mut self,
        object: ObjectRef,
        member_name: &str,
        kind_hint: Option<calcvba_bundle::ProjectMemberKind>,
        mut args: Vec<Variant>,
    ) -> Result<Variant, PhaseDiagnostic> {
        let host = Arc::clone(&self.host_services);
        let _policy = host.enter_policy();
        let _owner = self.object_owner.enter();
        match &mut self.backend {
            SessionBackend::Vm3(vm) => vm
                .invoke_member_values(object, member_name, kind_hint, args)
                .map_err(vm3_runtime_diagnostic),
            SessionBackend::Jit(jit) => {
                let aliases: Vec<usize> = (0..args.len()).collect();
                jit.invoke(object, member_name, kind_hint, &mut args, &aliases)
            }
            SessionBackend::JitBusy => Err(jit_busy_diagnostic()),
        }
    }

    /// Invoke host arguments, preserving ByRef aliases and values on success or fault.
    pub fn invoke_member_values_with_writebacks(
        &mut self,
        object: ObjectRef,
        member_name: &str,
        kind_hint: Option<calcvba_bundle::ProjectMemberKind>,
        args: &mut [Variant],
        aliases: &[usize],
    ) -> Result<Variant, PhaseDiagnostic> {
        let host = Arc::clone(&self.host_services);
        let _policy = host.enter_policy();
        let _owner = self.object_owner.enter();
        match &mut self.backend {
            SessionBackend::Vm3(vm) => vm
                .invoke_member_values_with_writebacks(object, member_name, kind_hint, args, aliases)
                .map_err(vm3_runtime_diagnostic),
            SessionBackend::Jit(jit) => jit.invoke(object, member_name, kind_hint, args, aliases),
            SessionBackend::JitBusy => Err(jit_busy_diagnostic()),
        }
    }

    /// Invoke a member already resolved to its [`calcvba_runtime::RuntimeMemberDescriptor`]
    /// (by DISPID or vtable slot), preserving ByRef aliases and write-backs.
    pub fn invoke_member_descriptor_with_writebacks(
        &mut self,
        object: ObjectRef,
        member: &'static calcvba_runtime::RuntimeMemberDescriptor,
        invoke_kind: calcvba_runtime::RuntimeMemberInvokeKind,
        args: &mut [Variant],
        aliases: &[usize],
    ) -> Result<Variant, PhaseDiagnostic> {
        use calcvba_runtime::ObjectRefExt;
        let host = Arc::clone(&self.host_services);
        let _policy = host.enter_policy();
        let _owner = self.object_owner.enter();
        match &mut self.backend {
            SessionBackend::Vm3(vm) => vm
                .invoke_member_descriptor_captured(object, member, invoke_kind, args, aliases)
                .map_err(vm3_runtime_diagnostic),
            SessionBackend::Jit(jit) => {
                let program = usize::try_from(object.bundle_id()).map_err(|_| {
                    PhaseDiagnostic::from_diagnostic(Diagnostic::error(
                        "JIT-E-FAULT",
                        SharedDiagnosticPhase::Host,
                        calcvba_runtime::default_error_message(438),
                    ))
                    .with_vba_fault(calcvba_rt_abi::Fault::new(
                        438,
                        calcvba_runtime::default_error_message(438),
                    ))
                })?;
                jit.invoke_descriptor(object, program, member, invoke_kind, args, aliases)
            }
            SessionBackend::JitBusy => Err(jit_busy_diagnostic()),
        }
    }

    /// Register this session as the thread's between-runs [`calcvba_runtime::events::MemberInvoker`]
    /// for incoming `IDispatch::Invoke` calls on project instances held by a host.
    ///
    /// # Safety
    /// No other Rust reference to this session may exist while the returned scope is active;
    /// drop the scope before using `self` directly again.
    pub unsafe fn enter_member_invoker_scope(
        &mut self,
    ) -> calcvba_runtime::events::MemberInvokerScope {
        let invoker: &mut dyn calcvba_runtime::events::MemberInvoker = self;
        // SAFETY: forwarded caller contract; scope pops before `self` is borrowed again.
        unsafe {
            calcvba_runtime::events::MemberInvokerScope::enter(std::ptr::NonNull::from(invoker))
        }
    }

    /// Register the host event sink (project `RaiseEvent` -> connection-point clients).
    pub fn set_project_event_sink<F>(&mut self, sink: F)
    where
        F: FnMut(ObjectRef, i32, Vec<Variant>) -> Result<(), String> + 'static,
    {
        match &mut self.backend {
            SessionBackend::Vm3(vm) => vm.set_project_event_sink(sink),
            SessionBackend::Jit(jit) => jit.session.set_project_event_sink(Box::new(sink)),
            SessionBackend::JitBusy => {}
        }
    }

    /// Yield exclusive session ownership while a synchronous COM event runs.
    /// Returning the same session resumes the suspended VBA activation with all
    /// changes made by nested member calls retained. On the JIT the run keeps the
    /// session, so the callback gets a session that refuses nested calls.
    pub fn set_reentrant_project_event_sink<F>(&mut self, sink: F)
    where
        F: Fn(Self, ObjectRef, i32, Vec<Variant>) -> (Self, Result<(), String>) + 'static,
    {
        let host_services = self.host_services.clone();
        let object_owner = self.object_owner.clone();
        match &mut self.backend {
            SessionBackend::Vm3(vm) => {
                vm.set_reentrant_project_event_sink(move |vm, source, event, args| {
                    let session = Self {
                        backend: SessionBackend::Vm3(vm),
                        host_services: host_services.clone(),
                        object_owner: object_owner.clone(),
                    };
                    let (session, outcome) = sink(session, source, event, args);
                    match session.backend {
                        SessionBackend::Vm3(vm) => (vm, outcome),
                        _ => unreachable!("an event callback returns the vm3 session it was lent"),
                    }
                });
            }
            SessionBackend::Jit(jit) => {
                jit.session
                    .set_project_event_sink(Box::new(move |source, event, args| {
                        let lent = Self {
                            backend: SessionBackend::JitBusy,
                            host_services: host_services.clone(),
                            object_owner: object_owner.clone(),
                        };
                        sink(lent, source, event, args).1
                    }));
            }
            SessionBackend::JitBusy => {}
        }
    }

    /// Remove the host event sink.
    pub fn clear_project_event_sink(&mut self) {
        match &mut self.backend {
            SessionBackend::Vm3(vm) => vm.clear_project_event_sink(),
            SessionBackend::Jit(jit) => jit.session.clear_project_event_sink(),
            SessionBackend::JitBusy => {}
        }
    }

    /// Bind a retained native `IDispatch*` into the runtime COM object table (a host-boundary,
    /// vm-agnostic operation).
    ///
    /// # Safety
    ///
    /// `dispatch` must be null or a valid `IDispatch*` carrying one retained reference owned by
    /// the caller; the HAL takes ownership of that reference.
    #[cfg(target_os = "windows")]
    pub unsafe fn bind_native_dispatch_object_value(
        &mut self,
        prog_id: &str,
        dispatch: *mut c_void,
    ) -> Result<Variant, PhaseDiagnostic> {
        // SAFETY: the caller upholds the same retained-`IDispatch*` contract this method's safety
        // section documents; the reference is transferred to the host COM boundary.
        unsafe {
            self.host_services
                .com()
                .bind_native_dispatch_value(prog_id, dispatch)
        }
        .map_err(|err| PhaseDiagnostic::from_diagnostic(err.to_diagnostic()))
    }

    /// Transfer a retained native IDispatch to a COM result or ByRef cell.
    #[cfg(target_os = "windows")]
    pub fn retain_native_dispatch_object(
        &self,
        object: ObjectRef,
    ) -> Result<*mut c_void, PhaseDiagnostic> {
        self.host_services
            .com()
            .retain_native_dispatch_object(object)
            .map_err(|err| PhaseDiagnostic::from_diagnostic(err.to_diagnostic()))
    }
}

impl Default for Engine {
    fn default() -> Self {
        Self::new(HostConfig::default())
    }
}

fn build_host_services(
    profile: HalProfileId,
    runtime_class: calcvba_hal::model::HalRuntimeClass,
    policy: HostPolicy,
    callbacks: Option<Arc<dyn HostCallbacks>>,
    portable_com_projection: Option<Arc<PortableComProjection>>,
) -> Arc<dyn HostServices> {
    let mut builder = HostBuilder::new()
        .profile(profile)
        .runtime_class(runtime_class)
        .policy(policy);
    if let Some(callbacks) = callbacks {
        builder = builder.callbacks(callbacks);
    }
    if let Some(projection) = portable_com_projection {
        builder = builder.portable_objects(projection);
    }
    builder.build()
}

impl Engine {
    pub fn new(config: HostConfig) -> Self {
        let runtime_profile = RuntimeProfileId::default_for_hal_profile(native_host_profile());
        let policy = HostPolicy {
            runtime_class: Some(runtime_profile.runtime_class()),
            ..HostPolicy::default()
        };
        Self {
            config,
            runtime_profile,
            portability_mode: None,
            host_callbacks: None,
            portable_com_projection: None,
            typelib_resolver: Arc::new(CatalogTypeLibResolver),
            dictionary_source: None,
            host_services: build_host_services(
                runtime_profile.hal_profile(),
                runtime_profile.runtime_class(),
                policy,
                None,
                None,
            ),
        }
    }
    pub fn set_hal_profile(&mut self, profile: HalProfileId) {
        let policy = self.host_services.policy().clone();
        self.runtime_profile = RuntimeProfileId::default_for_hal_profile(profile);
        let runtime_class = policy
            .runtime_class
            .unwrap_or(self.runtime_profile.runtime_class());
        self.host_services = build_host_services(
            profile,
            runtime_class,
            policy,
            self.host_callbacks.clone(),
            self.portable_com_projection.clone(),
        );
    }

    pub fn set_runtime_profile(&mut self, runtime_profile: RuntimeProfileId) {
        self.runtime_profile = runtime_profile;
        let mut policy = self.host_services.policy().clone();
        policy.runtime_class = Some(runtime_profile.runtime_class());
        self.host_services = build_host_services(
            runtime_profile.hal_profile(),
            runtime_profile.runtime_class(),
            policy,
            self.host_callbacks.clone(),
            self.portable_com_projection.clone(),
        );
    }

    pub fn with_runtime_profile(mut self, runtime_profile: RuntimeProfileId) -> Self {
        self.set_runtime_profile(runtime_profile);
        self
    }

    pub fn with_hal_profile(mut self, profile: HalProfileId) -> Self {
        self.set_hal_profile(profile);
        self
    }
    pub fn set_host_policy(&mut self, policy: HostPolicy) {
        let profile = self.host_services.profile();
        let runtime_class = policy
            .runtime_class
            .unwrap_or(self.runtime_profile.runtime_class());
        self.host_services = build_host_services(
            profile,
            runtime_class,
            policy,
            self.host_callbacks.clone(),
            self.portable_com_projection.clone(),
        );
    }

    pub fn set_host_callbacks(&mut self, callbacks: Option<Arc<dyn HostCallbacks>>) {
        self.host_callbacks = callbacks;
        let policy = self.host_services.policy().clone();
        let runtime_class = policy
            .runtime_class
            .unwrap_or(self.runtime_profile.runtime_class());
        self.host_services = build_host_services(
            self.host_services.profile(),
            runtime_class,
            policy,
            self.host_callbacks.clone(),
            self.portable_com_projection.clone(),
        );
    }

    pub fn with_host_callbacks(mut self, callbacks: Arc<dyn HostCallbacks>) -> Self {
        self.set_host_callbacks(Some(callbacks));
        self
    }

    pub fn set_portable_com_projection(&mut self, projection: Option<Arc<PortableComProjection>>) {
        self.portable_com_projection = projection;
        let policy = self.host_services.policy().clone();
        let runtime_class = policy
            .runtime_class
            .unwrap_or(self.runtime_profile.runtime_class());
        self.host_services = build_host_services(
            self.host_services.profile(),
            runtime_class,
            policy,
            self.host_callbacks.clone(),
            self.portable_com_projection.clone(),
        );
    }

    pub fn with_portable_com_projection(mut self, projection: Arc<PortableComProjection>) -> Self {
        self.set_portable_com_projection(Some(projection));
        self
    }

    /// Where `Scripting.Dictionary` comes from (see
    /// [`TypeLibResolver::dictionary_source`]); unset, the resolver decides. A policy that may not
    /// activate COM classes always gets the engine class.
    pub fn set_dictionary_source(&mut self, source: DictionarySource) {
        self.dictionary_source = Some(source);
    }

    pub fn set_typelib_resolver(&mut self, resolver: Arc<dyn TypeLibResolver>) {
        self.typelib_resolver = resolver;
    }

    pub fn with_typelib_resolver(mut self, resolver: Arc<dyn TypeLibResolver>) -> Self {
        self.set_typelib_resolver(resolver);
        self
    }

    pub fn set_host_profile_provider(&mut self, provider: HostProfileProvider) {
        if let Some(resolver) = provider.typelib_resolver {
            self.set_typelib_resolver(resolver);
        }
        if let Some(projection) = provider.portable_com_projection {
            self.set_portable_com_projection(Some(projection));
        }
        if let Some(policy) = provider.host_policy {
            self.set_host_policy(policy);
        }
    }

    pub fn with_host_profile_provider(mut self, provider: HostProfileProvider) -> Self {
        self.set_host_profile_provider(provider);
        self
    }
    pub fn set_unsupported_feature_mode(&mut self, mode: UnsupportedFeatureMode) {
        let mut policy = self.host_services.policy().clone();
        policy.unsupported_feature_mode = mode;
        self.set_host_policy(policy);
    }

    /// Enable host-native runtime services for wrapper targets that are already
    /// executing inside the local host process boundary, such as an in-process
    /// COM server receiving native COM interface pointers from Office.
    pub fn enable_host_native_runtime(&mut self) {
        let mut policy = self.host_services.policy().clone();
        policy.deterministic_mode = false;
        policy.allow_com_activation = true;
        policy.allow_dynamic_link = true;
        policy.runtime_class = Some(self.runtime_profile.runtime_class());
        self.set_host_policy(policy);
    }

    pub fn host_policy(&self) -> &HostPolicy {
        self.host_services.policy()
    }

    /// The resolver the binder sees: this engine's, except that `Scripting.Dictionary` is the
    /// engine class whenever this engine's policy may not activate COM classes.
    fn bind_types(&self) -> BindTypes<'_> {
        BindTypes {
            inner: &*self.typelib_resolver,
            com_activation: self.host_services.permits_com_activation(),
            dictionary: self.dictionary_source,
        }
    }

    /// Replace the host services with a wrapper around the current ones, for example
    /// `calcvba_hal::PolicyHost`. Later `set_*` calls that rebuild the host discard the wrapper,
    /// so install it last.
    pub fn wrap_host_services(
        &mut self,
        wrap: impl FnOnce(Arc<dyn HostServices>) -> Arc<dyn HostServices>,
    ) {
        self.host_services = wrap(self.host_services.clone());
    }

    pub fn host_services(&self) -> Arc<dyn HostServices> {
        self.host_services.clone()
    }

    pub fn runtime_profile(&self) -> RuntimeProfileId {
        self.runtime_profile
    }

    fn effective_codepage(&self, project_codepage: Option<u16>) -> Option<u16> {
        self.host_policy().codepage.or(project_codepage)
    }

    pub fn set_portability_mode(&mut self, mode: calcvba_symbol::portability::Mode) {
        self.portability_mode = Some(mode);
        let mut policy = self.host_policy().clone();
        policy.windows_faithful = mode == calcvba_symbol::portability::Mode::WindowsFaithful;
        self.set_host_policy(policy);
    }

    fn portability_host(&self) -> calcvba_symbol::portability::Host {
        use calcvba_symbol::portability::Host;
        match self.runtime_profile {
            RuntimeProfileId::WindowsGui
            | RuntimeProfileId::WindowsStdio
            | RuntimeProfileId::WindowsHeadless => Host::Windows,
            RuntimeProfileId::LinuxStdio => Host::Linux,
            RuntimeProfileId::MacOsHeadless => Host::MacOs,
            RuntimeProfileId::WasmWasiLocal => Host::Wasi,
            RuntimeProfileId::WasmBrowserSandbox => Host::Browser,
            RuntimeProfileId::NullFloor => Host::current(),
        }
    }

    fn emit_portability_warnings(&self, warnings: Vec<Diagnostic>) {
        for warning in warnings {
            let _ = self
                .host_services
                .diag()
                .debug_print_variant(Variant::from_string(warning.render_human()));
        }
    }

    fn portability_mode_for(
        &self,
        projects: &[calcvba_symbol::manifest::SymbolProjectManifest],
    ) -> calcvba_symbol::portability::Mode {
        use calcvba_symbol::portability::Mode;
        self.portability_mode.unwrap_or_else(|| {
            projects
                .last()
                .map(Mode::for_project)
                .unwrap_or(Mode::Native)
        })
    }

    fn check_portability(
        &self,
        projects: &[calcvba_symbol::manifest::SymbolProjectManifest],
    ) -> Result<(), PhaseDiagnostic> {
        use calcvba_symbol::portability::Mode;
        let mode = self.portability_mode_for(projects);
        if mode != Mode::Strict {
            return Ok(());
        }
        let host = self.portability_host();
        let projects: Vec<_> = projects
            .iter()
            .map(|manifest| self.manifest_with_runtime_conditional_target(manifest))
            .collect();
        let warnings = mode
            .check(&projects, host)
            .map_err(|diagnostic| PhaseDiagnostic::from_diagnostic(*diagnostic))?;
        self.emit_portability_warnings(warnings);
        Ok(())
    }

    fn check_image_portability(
        &self,
        image: &calcvba_ir::CalcImage,
    ) -> Result<(), PhaseDiagnostic> {
        use calcvba_symbol::portability::{BrowserServices, Mode};
        let Some(mode) = self.portability_mode else {
            return Ok(());
        };
        if mode != Mode::Strict {
            return Ok(());
        }
        let warnings = crate::portability::enforce_image(
            mode,
            image,
            self.portability_host(),
            BrowserServices::default(),
        )
        .map_err(|diagnostic| PhaseDiagnostic::from_diagnostic(*diagnostic))?;
        self.emit_portability_warnings(warnings);
        Ok(())
    }

    fn conditional_compilation_target(
        &self,
    ) -> calcvba_symbol::cond_comp::ConditionalCompilationTarget {
        use calcvba_symbol::cond_comp::{
            ConditionalCompilationHost, ConditionalCompilationPointerWidth,
            ConditionalCompilationTarget,
        };
        // wasm32 uses Excel x64's VBA layout even though its addresses are 32 bits.
        let pointer_width = if cfg!(any(target_arch = "wasm32", target_pointer_width = "64")) {
            ConditionalCompilationPointerWidth::Bits64
        } else {
            ConditionalCompilationPointerWidth::Bits32
        };
        // Runtime profiles describe how OxVBA is hosted; only the Mac profile
        // changes the Office conditional-compilation target away from Windows.
        let host = match self.runtime_profile {
            RuntimeProfileId::MacOsHeadless => ConditionalCompilationHost::Mac,
            RuntimeProfileId::WindowsGui
            | RuntimeProfileId::WindowsStdio
            | RuntimeProfileId::WindowsHeadless
            | RuntimeProfileId::LinuxStdio
            | RuntimeProfileId::WasmWasiLocal
            | RuntimeProfileId::WasmBrowserSandbox
            | RuntimeProfileId::NullFloor => ConditionalCompilationHost::Windows,
        };
        ConditionalCompilationTarget {
            host,
            pointer_width,
            vba7: true,
        }
    }

    fn manifest_with_runtime_conditional_target(
        &self,
        manifest: &calcvba_symbol::manifest::SymbolProjectManifest,
    ) -> calcvba_symbol::manifest::SymbolProjectManifest {
        use calcvba_symbol::cond_comp::ConditionalCompilationHost;
        let mut manifest = manifest.clone();
        if manifest.conditional_compilation_target.host != ConditionalCompilationHost::Unspecified {
            return manifest;
        }
        use calcvba_symbol::portability::Mode;
        let mode = self
            .portability_mode
            .unwrap_or_else(|| Mode::for_project(&manifest));
        manifest.conditional_compilation_target = if mode == Mode::WindowsFaithful {
            if cfg!(all(windows, target_pointer_width = "32")) {
                calcvba_symbol::cond_comp::ConditionalCompilationTarget::windows_32_vba7()
            } else {
                calcvba_symbol::cond_comp::ConditionalCompilationTarget::windows_64_vba7()
            }
        } else {
            self.conditional_compilation_target()
        };
        manifest
    }

    pub fn hal_descriptor(&self) -> HalDescriptor {
        self.host_services.descriptor()
    }

    /// Execute a serialized typed project closure without source or rebinding.
    /// The selected backend executes the whole image; JIT declines never fall back.
    pub fn execute_image_bytes_with_variant_snapshot(
        &self,
        bytes: &[u8],
    ) -> Result<Vec<Variant>, PhaseDiagnostic> {
        let image = calcvba_ir::CalcImage::from_bytes(bytes).map_err(|err| {
            PhaseDiagnostic::from_diagnostic(Diagnostic::error(
                "RUN-E-IMAGE",
                SharedDiagnosticPhase::Host,
                err.to_string(),
            ))
        })?;
        self.execute_image_with_variant_snapshot(&image)
    }

    /// Run an OxImage and return the entry project's globals. Validate before
    /// linking and honor its entry index rather than assuming the last program.
    pub fn execute_image_with_variant_snapshot(
        &self,
        image: &calcvba_ir::CalcImage,
    ) -> Result<Vec<Variant>, PhaseDiagnostic> {
        image.validate().map_err(|err| {
            PhaseDiagnostic::from_diagnostic(Diagnostic::error(
                "RUN-E-IMAGE",
                SharedDiagnosticPhase::Host,
                err.to_string(),
            ))
        })?;
        self.check_image_portability(image)?;
        let mut programs: Vec<_> = image
            .programs
            .iter()
            .enumerate()
            .filter(|(index, _)| *index != image.entry)
            .map(|(_, program)| program)
            .collect();
        let entry = &image.programs[image.entry];
        programs.push(entry);
        let _codepage =
            calcvba_runtime::ansi::enter_codepage(self.effective_codepage(entry.codepage));
        if self.config.backend.is_jit() {
            let compiled = JitEngine
                .compile_image(&programs)
                .map_err(jit_runtime_diagnostic)?;
            let mut outcome = compiled
                .run(&*self.host_services)
                .map_err(jit_runtime_diagnostic)?;
            if outcome.raised {
                return Err(PhaseDiagnostic::from_diagnostic(Diagnostic::error(
                    "RUN-E-JIT-FAULT",
                    SharedDiagnosticPhase::Runtime,
                    outcome.err.description,
                ))
                .with_vba_code(outcome.err.number));
            }
            outcome.values.truncate(entry.globals.len());
            Ok(outcome.values)
        } else {
            let mut vm = calcvba_vm3::Vm3::link(&programs, &*self.host_services)
                .map_err(vm3_runtime_diagnostic)?;
            vm.run_entry().map_err(vm3_runtime_diagnostic)?;
            Ok((0..entry.globals.len())
                .map(|slot| vm.slot(slot).unwrap_or_else(Variant::empty))
                .collect())
        }
    }

    /// Prepare a vm3-backed runtime session from an [`calcvba_ir::OxImage`] (the `.oxi`) — the
    /// path the in-process COM server uses to run on vm3. The image's programs + the
    /// host-service `Arc` are promoted to `'static` (a loaded in-process COM server is
    /// process-lifetime), then linked via `Vm3::link` (entry = the last program, the COM-server
    /// project — the image's `entry`).
    pub fn prepare_image_session(
        &self,
        image: calcvba_ir::CalcImage,
    ) -> Result<ProjectRuntimeSession, PhaseDiagnostic> {
        // The runtimes rely on what this checks. An image from bytes had it already.
        image.verify().map_err(|err| {
            PhaseDiagnostic::from_diagnostic(Diagnostic::error(
                "VM3-E-IMAGE",
                SharedDiagnosticPhase::Host,
                err.to_string(),
            ))
        })?;
        self.prepare_verified_image_session(image)
    }

    /// [`Self::prepare_image_session`] for an image whose programs are verified.
    fn prepare_verified_image_session(
        &self,
        image: calcvba_ir::CalcImage,
    ) -> Result<ProjectRuntimeSession, PhaseDiagnostic> {
        if image.entry + 1 != image.programs.len() {
            return Err(PhaseDiagnostic::from_diagnostic(Diagnostic::error(
                "VM3-E-IMAGE",
                SharedDiagnosticPhase::Host,
                format!(
                    "image entry {} is not the last of {} programs; the runtime links the entry project last",
                    image.entry,
                    image.programs.len()
                ),
            )));
        }
        self.check_image_portability(&image)?;
        let object_owner = calcvba_runtime::object_owner::RuntimeObjectOwner::fresh()
            .unwrap_or_else(calcvba_runtime::object_owner::RuntimeObjectOwner::current);
        let _owner_scope = object_owner.enter();
        let leaked_programs: &'static [calcvba_ir::CalcProgram] =
            Box::leak(image.programs.into_boxed_slice());
        let program_refs: Vec<&'static calcvba_ir::CalcProgram> = leaked_programs.iter().collect();
        let leaked_host_services: &'static mut Arc<dyn HostServices> =
            Box::leak(Box::new(self.host_services.clone()));
        let host_services: &'static dyn HostServices = &**leaked_host_services;
        let backend = if self.config.backend.is_jit() {
            let image: &'static calcvba_jit::CompiledImage<'static> = Box::leak(Box::new(
                JitEngine
                    .compile_image(&program_refs)
                    .map_err(jit_runtime_diagnostic)?,
            ));
            let session = image
                .start_session(host_services)
                .map_err(jit_runtime_diagnostic)?;
            SessionBackend::Jit(Box::new(JitImageSession {
                programs: leaked_programs,
                image,
                session,
            }))
        } else {
            SessionBackend::Vm3(
                calcvba_vm3::Vm3::link(&program_refs, host_services)
                    .map_err(vm3_runtime_diagnostic)?,
            )
        };
        Ok(ProjectRuntimeSession {
            backend,
            host_services: self.host_services.clone(),
            object_owner,
        })
    }

    /// [`prepare_image_session`](Self::prepare_image_session) from the serialized `.oxi` bytes —
    /// the entry point the in-process COM server uses (it owns only the artifact bytes, so the
    /// `OxImage` deserialization lives here rather than pulling oxir into the comhost).
    pub fn prepare_image_session_bytes(
        &self,
        bytes: &[u8],
    ) -> Result<ProjectRuntimeSession, PhaseDiagnostic> {
        let image = calcvba_ir::CalcImage::from_bytes(bytes).map_err(|err| {
            PhaseDiagnostic::from_diagnostic(Diagnostic::error(
                "VM3-E-IMAGE",
                SharedDiagnosticPhase::Host,
                err.to_string(),
            ))
        })?;
        self.prepare_verified_image_session(image)
    }

    /// Execute a **clean-path** project closure (the leaf-first, entry-last output of
    /// `calcvba_project::load_project_closure`): `calcvba_bind::bind_projects` (one program
    /// per project) → `calcvba_ir::elaborate` each → `calcvba_vm3::Vm3::link` (multi-program
    /// image, entry last) → run. The snapshot is the entry project's module-level globals.
    /// Runs on vm3 (the sole runtime) via
    /// [`execute_project_closure_with_variant_snapshot_vm3`](Self::execute_project_closure_with_variant_snapshot_vm3);
    /// a vm3 out-of-scope/defect surfaces as a `PhaseDiagnostic` (preserving this method's
    /// `Result` signature for its existing callers).
    pub fn execute_project_closure_with_variant_snapshot(
        &self,
        closure: &[calcvba_symbol::manifest::SymbolProjectManifest],
    ) -> Result<Vec<Variant>, PhaseDiagnostic> {
        self.check_portability(closure)?;
        let _codepage = calcvba_runtime::ansi::enter_codepage(
            self.effective_codepage(closure.last().and_then(|manifest| manifest.codepage)),
        );
        if self.config.backend.is_jit() {
            return self.execute_project_closure_with_variant_snapshot_jit(closure);
        }
        match self.execute_project_closure_with_variant_snapshot_vm3(closure) {
            Vm3Snapshot::Ran(values) => Ok(values),
            Vm3Snapshot::Unsupported(what) => Err(PhaseDiagnostic::from_diagnostic(
                Diagnostic::error("VM3-E-UNIMPLEMENTED", SharedDiagnosticPhase::Host, what),
            )),
            Vm3Snapshot::Failed(msg) => Err(PhaseDiagnostic::from_diagnostic(Diagnostic::error(
                "VM3-E-RUNTIME",
                SharedDiagnosticPhase::Host,
                msg,
            ))),
        }
    }

    fn execute_project_closure_with_variant_snapshot_jit(
        &self,
        closure: &[calcvba_symbol::manifest::SymbolProjectManifest],
    ) -> Result<Vec<Variant>, PhaseDiagnostic> {
        let closure: Vec<_> = closure
            .iter()
            .map(|manifest| self.manifest_with_runtime_conditional_target(manifest))
            .collect();
        let _policy = self.host_services.enter_policy();
        let programs = match calcvba_bind::bind_projects_with_portability(
            &closure,
            &self.bind_types(),
            self.portability_mode_for(&closure),
        ) {
            Ok(p) => p,
            Err(e) => {
                return Err(PhaseDiagnostic::from_diagnostic(Diagnostic::error(
                    "BIND-E-JIT-FAILED",
                    SharedDiagnosticPhase::Bind,
                    format!("bind: {e}"),
                )));
            }
        };
        let mut ox_programs = Vec::with_capacity(programs.len());
        for program in &programs {
            match calcvba_ir::elaborate::elaborate(program) {
                Ok(o) => ox_programs.push(o),
                Err(calcvba_ir::elaborate::ElaborateError::Unimplemented { what }) => {
                    return Err(jit_runtime_diagnostic(JitError::Unsupported(format!(
                        "elaborate: {what}"
                    ))));
                }
                Err(e) => {
                    return Err(PhaseDiagnostic::from_diagnostic(Diagnostic::error(
                        "ELAB-E-JIT-FAILED",
                        SharedDiagnosticPhase::Host,
                        format!("elaborate: {e}"),
                    )));
                }
            }
        }
        let refs: Vec<&calcvba_ir::CalcProgram> = ox_programs.iter().collect();
        let engine = JitEngine;
        let compiled = match engine.compile_image(&refs) {
            Ok(compiled) => compiled,
            Err(err) => {
                if err.unsupported_message().is_some() {
                    return Err(jit_runtime_diagnostic(err));
                }
                return Err(PhaseDiagnostic::from_diagnostic(Diagnostic::error(
                    "RUN-E-JIT-COMPILE",
                    SharedDiagnosticPhase::Runtime,
                    err.to_string(),
                )));
            }
        };
        let entry_global_count = ox_programs
            .last()
            .map(|program| program.globals.len())
            .unwrap_or(0);
        match compiled.run(&*self.host_services) {
            Ok(mut outcome) => {
                outcome.values.truncate(entry_global_count);
                if outcome.raised {
                    Err(PhaseDiagnostic::from_diagnostic(Diagnostic::error(
                        "RUN-E-JIT-FAULT",
                        SharedDiagnosticPhase::Runtime,
                        format!("VBA error {}", outcome.err.number),
                    )))
                } else {
                    Ok(outcome.values)
                }
            }
            Err(err) => {
                if err.unsupported_message().is_some() {
                    Err(jit_runtime_diagnostic(err))
                } else {
                    Err(PhaseDiagnostic::from_diagnostic(Diagnostic::error(
                        "RUN-E-JIT-FAILED",
                        SharedDiagnosticPhase::Runtime,
                        err.to_string(),
                    )))
                }
            }
        }
    }

    /// The vm3 counterpart of
    /// [`execute_project_closure_with_variant_snapshot`](Self::execute_project_closure_with_variant_snapshot):
    /// bind the closure, elaborate each project to OxIR, link the whole image on vm3, run the
    /// entry, and snapshot the entry project's globals. This is the `run-project` runtime.
    pub fn execute_project_closure_with_variant_snapshot_vm3(
        &self,
        closure: &[calcvba_symbol::manifest::SymbolProjectManifest],
    ) -> Vm3Snapshot {
        if self.config.backend.is_jit() {
            return Vm3Snapshot::Unsupported("JIT execution is not implemented".to_string());
        }
        let _codepage = calcvba_runtime::ansi::enter_codepage(
            self.effective_codepage(closure.last().and_then(|manifest| manifest.codepage)),
        );
        let closure: Vec<_> = closure
            .iter()
            .map(|manifest| self.manifest_with_runtime_conditional_target(manifest))
            .collect();
        let _policy = self.host_services.enter_policy();
        let programs = match calcvba_bind::bind_projects_with_portability(
            &closure,
            &self.bind_types(),
            self.portability_mode_for(&closure),
        ) {
            Ok(p) => p,
            Err(e) => return Vm3Snapshot::Failed(format!("bind: {e}")),
        };
        let mut ox_programs = Vec::with_capacity(programs.len());
        for program in &programs {
            match calcvba_ir::elaborate::elaborate(program) {
                Ok(o) => ox_programs.push(o),
                Err(calcvba_ir::elaborate::ElaborateError::Unimplemented { what }) => {
                    return Vm3Snapshot::Unsupported(format!("elaborate: {what}"));
                }
                Err(e) => return Vm3Snapshot::Failed(format!("elaborate: {e}")),
            }
        }
        let refs: Vec<&calcvba_ir::CalcProgram> = ox_programs.iter().collect();
        let mut vm = match calcvba_vm3::Vm3::link(&refs, &*self.host_services) {
            Ok(v) => v,
            Err(calcvba_vm3::Vm3Error::Unimplemented { what }) => {
                return Vm3Snapshot::Unsupported(format!("vm3 link: {what}"));
            }
            Err(e) => return Vm3Snapshot::Failed(format!("vm3 link: {e}")),
        };
        if let Err(e) = vm.run_entry() {
            return match e {
                calcvba_vm3::Vm3Error::Unimplemented { what } => {
                    Vm3Snapshot::Unsupported(format!("vm3: {what}"))
                }
                other => Vm3Snapshot::Failed(format!("vm3: {other}")),
            };
        }
        // The entry project's globals are the result snapshot (entry is the last program; after
        // run_entry the cursor rests in it).
        let entry_globals = ox_programs.last().map(|p| p.globals.len()).unwrap_or(0);
        let values = (0..entry_globals)
            .map(|slot| vm.slot(slot).unwrap_or_else(Variant::empty))
            .collect();
        Vm3Snapshot::Ran(values)
    }

    /// Execute a single VBA **source** module on the clean path (`oxvba run <source>`):
    /// wrap it in a one-module project, run it, and snapshot the module-level globals
    /// **followed by the entry `Sub Main` frame's locals** (the script's variables —
    /// the meaningful result of a bare-source run, matching the bind-layer harness and
    /// what the legacy host returned). The closure entry point
    /// (`execute_project_closure_with_variant_snapshot`) snapshots globals only, since a
    /// multi-project closure has no single "the script's locals".
    pub fn execute_source_with_variant_snapshot_clean(
        &self,
        source: &str,
    ) -> Result<Vec<Variant>, PhaseDiagnostic> {
        self.execute_source_with_references_and_snapshot(source, Vec::new())
    }

    /// Execute a single VBA **source** module that carries one or more project
    /// references (typelibs, native libraries, host-injected object models) on the
    /// clean path, snapshotting the same way as
    /// [`Self::execute_source_with_variant_snapshot_clean`] (module globals followed
    /// by the entry `Sub Main` frame's locals).
    ///
    /// This is the reference-carrying counterpart of the bare-source entry: passing
    /// a [`calcvba_symbol::manifest::ProjectReference::TypeLibrary`] threads a typelib
    /// through the resolver, so a typed receiver (`Dim x As Excel.Application`)
    /// resolves its members to dispids and the binder lowers them to early-bound COM
    /// dispatch (`EarlyCom{dispid}`) — the early-binding path the bare-source entry
    /// (with `references: Vec::new()`) can never reach.
    pub fn execute_source_with_references_and_snapshot(
        &self,
        source: &str,
        references: Vec<calcvba_symbol::manifest::ProjectReference>,
    ) -> Result<Vec<Variant>, PhaseDiagnostic> {
        use calcvba_symbol::manifest as sym;
        let manifest = sym::SymbolProjectManifest {
            project_name: DEFAULT_SINGLE_SOURCE_PROJECT_NAME.to_string(),
            project_kind: sym::ProjectKind::Source,
            modules: vec![sym::ModuleUnit {
                module_name: "Main".to_string(),
                module_kind: sym::ModuleKind::Procedural,
                attributes: sym::ModuleAttributes::named("Main"),
                source: source.to_string(),
            }],
            references,
            reference_projects: Vec::new(),
            conditional_constants: std::collections::BTreeMap::new(),
            conditional_compilation_target: Default::default(),
            codepage: None,
        };
        self.execute_manifest_with_variant_snapshot(&manifest)
    }

    /// Execute a pre-built single-project **manifest** (one or more modules — e.g. a
    /// procedural `Main` plus a class module — and any references) on the clean path,
    /// snapshotting the module globals followed by the entry `Sub Main` frame's
    /// locals. This is the multi-module counterpart of
    /// [`Self::execute_source_with_references_and_snapshot`]; it is what a `WithEvents`
    /// sink test needs, since `WithEvents` is only valid in a class module. Runs on vm3 (the
    /// sole runtime) via
    /// [`execute_manifest_with_variant_snapshot_vm3`](Self::execute_manifest_with_variant_snapshot_vm3);
    /// a vm3 out-of-scope/defect surfaces as a `PhaseDiagnostic` (preserving this method's
    /// `Result` signature for its existing callers).
    pub fn execute_manifest_with_variant_snapshot(
        &self,
        manifest: &calcvba_symbol::manifest::SymbolProjectManifest,
    ) -> Result<Vec<Variant>, PhaseDiagnostic> {
        self.check_portability(std::slice::from_ref(manifest))?;
        let _codepage =
            calcvba_runtime::ansi::enter_codepage(self.effective_codepage(manifest.codepage));
        if self.config.backend.is_jit() {
            return match self.execute_manifest_snapshot_with_err_jit(manifest) {
                SnapshotOutcome::Completed { values, .. } => Ok(values),
                SnapshotOutcome::Raised { err } => {
                    Err(PhaseDiagnostic::from_diagnostic(Diagnostic::error(
                        "RUN-E-JIT-FAULT",
                        SharedDiagnosticPhase::Runtime,
                        format!("VBA error {}", err.number),
                    )))
                }
                SnapshotOutcome::Unsupported(what) => {
                    Err(jit_runtime_diagnostic(JitError::Unsupported(what)))
                }
                SnapshotOutcome::Failed(msg) => Err(PhaseDiagnostic::from_diagnostic(
                    Diagnostic::error("RUN-E-JIT-FAILED", SharedDiagnosticPhase::Runtime, msg),
                )),
            };
        }
        match self.execute_manifest_with_variant_snapshot_vm3(manifest) {
            Vm3Snapshot::Ran(values) => Ok(values),
            Vm3Snapshot::Unsupported(what) => Err(PhaseDiagnostic::from_diagnostic(
                Diagnostic::error("VM3-E-UNIMPLEMENTED", SharedDiagnosticPhase::Host, what),
            )),
            Vm3Snapshot::Failed(msg) => Err(PhaseDiagnostic::from_diagnostic(Diagnostic::error(
                "VM3-E-RUNTIME",
                SharedDiagnosticPhase::Host,
                msg,
            ))),
        }
    }

    /// Run a single VBA **source** module on the **vm3** path (`calcvba_bind` →
    /// `calcvba_ir::elaborate` → `calcvba_vm3`), snapshotting the module globals followed
    /// by the entry `Sub Main` frame's locals — the *exact* index space
    /// [`Self::execute_source_with_variant_snapshot_clean`] exposes (it shares this vm3 path),
    /// so the differential harness reads a stable observable. Distinguishes a vm3 *out-of-scope*
    /// construct (an elaboration- or execution-time `Unimplemented`) from a genuine
    /// failure, so the harness can skip an unimplemented program rather than score it as a
    /// divergence.
    pub fn execute_source_with_variant_snapshot_vm3(&self, source: &str) -> Vm3Snapshot {
        use calcvba_symbol::manifest as sym;
        let manifest = sym::SymbolProjectManifest {
            project_name: DEFAULT_SINGLE_SOURCE_PROJECT_NAME.to_string(),
            project_kind: sym::ProjectKind::Source,
            modules: vec![sym::ModuleUnit {
                module_name: "Main".to_string(),
                module_kind: sym::ModuleKind::Procedural,
                attributes: sym::ModuleAttributes::named("Main"),
                source: source.to_string(),
            }],
            references: Vec::new(),
            reference_projects: Vec::new(),
            conditional_constants: std::collections::BTreeMap::new(),
            conditional_compilation_target: Default::default(),
            codepage: None,
        };
        self.execute_manifest_with_variant_snapshot_vm3(&manifest)
    }

    /// The manifest-level vm3 entry (see
    /// [`Self::execute_source_with_variant_snapshot_vm3`]).
    pub fn execute_manifest_with_variant_snapshot_vm3(
        &self,
        manifest: &calcvba_symbol::manifest::SymbolProjectManifest,
    ) -> Vm3Snapshot {
        let _codepage =
            calcvba_runtime::ansi::enter_codepage(self.effective_codepage(manifest.codepage));
        let manifest = self.manifest_with_runtime_conditional_target(manifest);
        let _policy = self.host_services.enter_policy();
        let program = match calcvba_bind::bind_program_with_portability(
            &manifest,
            &self.bind_types(),
            self.portability_mode_for(std::slice::from_ref(&manifest)),
        ) {
            Ok(p) => p,
            Err(e) => return Vm3Snapshot::Failed(format!("bind: {e}")),
        };
        let oxp = match calcvba_ir::elaborate::elaborate(&program) {
            Ok(o) => o,
            Err(calcvba_ir::elaborate::ElaborateError::Unimplemented { what }) => {
                return Vm3Snapshot::Unsupported(format!("elaborate: {what}"));
            }
            Err(e) => return Vm3Snapshot::Failed(format!("elaborate: {e}")),
        };
        let vm = match calcvba_vm3::Vm3::run(&oxp, &*self.host_services) {
            Ok(v) => v,
            Err(calcvba_vm3::Vm3Error::Unimplemented { what }) => {
                return Vm3Snapshot::Unsupported(format!("vm3: {what}"));
            }
            Err(e) => return Vm3Snapshot::Failed(format!("vm3: {e}")),
        };
        // The snapshot shape: module globals (vm3's global table is 1:1 with the Core IR
        // globals) followed by the entry `Main` frame's locals.
        let local_count = program
            .entry
            .and_then(|entry| program.procs.get(entry.0))
            .map(|main| main.locals.len())
            .unwrap_or(0);
        let count = oxp.globals.len() + local_count;
        let values = (0..count)
            .map(|slot| vm.slot(slot).unwrap_or_else(Variant::empty))
            .collect();
        Vm3Snapshot::Ran(values)
    }

    /// A debug compilation of one source project, for VM3 under the debugger: the program and
    /// its source map, bound with this engine's type libraries, code page and conditional
    /// compilation target.
    pub fn compile_with_source_map(
        &self,
        manifest: &calcvba_symbol::manifest::SymbolProjectManifest,
    ) -> Result<(calcvba_ir::CalcProgram, calcvba_ir::source_map::SourceMap), PhaseDiagnostic> {
        self.check_portability(std::slice::from_ref(manifest))?;
        let _codepage =
            calcvba_runtime::ansi::enter_codepage(self.effective_codepage(manifest.codepage));
        let manifest = self.manifest_with_runtime_conditional_target(manifest);
        let _policy = self.host_services.enter_policy();
        let failed = |message: String| {
            PhaseDiagnostic::from_diagnostic(Diagnostic::error(
                "BIND-E-DEBUG",
                SharedDiagnosticPhase::Bind,
                message,
            ))
        };
        let core = calcvba_bind::bind_program_with_source_map(&manifest, &self.bind_types())
            .map_err(|error| failed(format!("bind: {error}")))?;
        let (program, map) = calcvba_ir::elaborate::elaborate_with_source_map(
            &core,
            &calcvba_ir::elaborate::ElaborateOptions::default(),
        )
        .map_err(|error| failed(format!("elaborate: {error}")))?;
        let map = map.ok_or_else(|| failed("no source map".into()))?;
        Ok((program, map))
    }

    /// [`Self::compile_with_source_map`] for an edited project while `linked`, the program
    /// compiled before the edit, runs: the import and interface tables keep `linked`'s
    /// numbering, so `Vm3::debug_replace_program` can take the result (edit and continue).
    pub fn compile_edit_with_source_map(
        &self,
        manifest: &calcvba_symbol::manifest::SymbolProjectManifest,
        linked: &calcvba_ir::CalcProgram,
    ) -> Result<(calcvba_ir::CalcProgram, calcvba_ir::source_map::SourceMap), PhaseDiagnostic> {
        self.check_portability(std::slice::from_ref(manifest))?;
        let _codepage =
            calcvba_runtime::ansi::enter_codepage(self.effective_codepage(manifest.codepage));
        let manifest = self.manifest_with_runtime_conditional_target(manifest);
        let _policy = self.host_services.enter_policy();
        let failed = |message: String| {
            PhaseDiagnostic::from_diagnostic(Diagnostic::error(
                "BIND-E-DEBUG",
                SharedDiagnosticPhase::Bind,
                message,
            ))
        };
        let core = calcvba_bind::bind_program_with_source_map_keeping_imports(
            &manifest,
            &self.bind_types(),
            &linked.imports,
        )
        .map_err(|error| failed(error.to_string()))?;
        let (program, map) = calcvba_ir::elaborate::elaborate_with_source_map_keeping_interfaces(
            &core,
            &calcvba_ir::elaborate::ElaborateOptions::default(),
            &linked.com_interfaces,
        )
        .map_err(|error| failed(format!("elaborate: {error}")))?;
        let map = map.ok_or_else(|| failed("no source map".into()))?;
        Ok((program, map))
    }

    /// Compile an Immediate line or a watch expression in procedure `func` of a program that
    /// [`Self::compile_with_source_map`] built from `manifest`, for `Vm3::debug_execute` while
    /// VBA is stopped in that procedure.
    pub fn compile_in_frame(
        &self,
        manifest: &calcvba_symbol::manifest::SymbolProjectManifest,
        program: &calcvba_ir::CalcProgram,
        map: &calcvba_ir::source_map::SourceMap,
        func: calcvba_ir::FuncId,
        input: calcvba_bind::frame_code::FrameInput<'_>,
    ) -> Result<calcvba_ir::source_map::FrameCode, calcvba_bind::frame_code::FrameCompileError>
    {
        let _codepage =
            calcvba_runtime::ansi::enter_codepage(self.effective_codepage(manifest.codepage));
        let manifest = self.manifest_with_runtime_conditional_target(manifest);
        let _policy = self.host_services.enter_policy();
        calcvba_bind::frame_code::compile_in_frame(
            &manifest,
            &self.bind_types(),
            program,
            map,
            func,
            input,
            &calcvba_ir::elaborate::ElaborateOptions::default(),
        )
    }

    /// Compile an Immediate line or a watch expression for no procedure in a program that
    /// [`Self::compile_with_source_map`] built from `manifest`, for `Vm3::debug_execute_idle`
    /// while no VBA runs (the VBE's design mode).
    pub fn compile_in_project(
        &self,
        manifest: &calcvba_symbol::manifest::SymbolProjectManifest,
        program: &calcvba_ir::CalcProgram,
        input: calcvba_bind::frame_code::FrameInput<'_>,
    ) -> Result<calcvba_ir::source_map::FrameCode, calcvba_bind::frame_code::FrameCompileError>
    {
        let _codepage =
            calcvba_runtime::ansi::enter_codepage(self.effective_codepage(manifest.codepage));
        let manifest = self.manifest_with_runtime_conditional_target(manifest);
        let _policy = self.host_services.enter_policy();
        calcvba_bind::frame_code::compile_in_project(
            &manifest,
            &self.bind_types(),
            program,
            input,
            &calcvba_ir::elaborate::ElaborateOptions::default(),
        )
    }

    /// Like [`Self::execute_manifest_with_variant_snapshot_vm3`], but also surfaces the final
    /// `Err` object and distinguishes an uncaught VBA error from a vm3 defect — the observable
    /// the differential error-state axis needs. Keep the VM alive through entry
    /// execution to capture LastDllError even when an uncaught Fault is returned.
    pub fn execute_manifest_snapshot_with_err_vm3(
        &self,
        manifest: &calcvba_symbol::manifest::SymbolProjectManifest,
    ) -> SnapshotOutcome {
        let _codepage =
            calcvba_runtime::ansi::enter_codepage(self.effective_codepage(manifest.codepage));
        let manifest = self.manifest_with_runtime_conditional_target(manifest);
        let _policy = self.host_services.enter_policy();
        let program = match calcvba_bind::bind_program_with_portability(
            &manifest,
            &self.bind_types(),
            self.portability_mode_for(std::slice::from_ref(&manifest)),
        ) {
            Ok(p) => p,
            Err(e) => return SnapshotOutcome::Failed(format!("bind: {e}")),
        };
        let oxp = match calcvba_ir::elaborate::elaborate(&program) {
            Ok(o) => o,
            Err(calcvba_ir::elaborate::ElaborateError::Unimplemented { what }) => {
                return SnapshotOutcome::Unsupported(format!("elaborate: {what}"));
            }
            Err(e) => return SnapshotOutcome::Failed(format!("elaborate: {e}")),
        };
        let (result, fault_last_dll_error) =
            match calcvba_vm3::Vm3::link(&[&oxp], &*self.host_services) {
                Ok(mut vm) => {
                    let result = vm.run_entry();
                    let last_error = vm.last_dll_error();
                    (result.map(|()| vm), last_error)
                }
                Err(error) => (Err(error), 0),
            };
        match result {
            Ok(vm) => {
                let err = FinalErr {
                    number: vm.err_number(),
                    source: vm.err_source().to_string(),
                    description: vm.err_description().to_string(),
                    last_dll_error: vm.last_dll_error(),
                };
                let local_count = program
                    .entry
                    .and_then(|entry| program.procs.get(entry.0))
                    .map(|main| main.locals.len())
                    .unwrap_or(0);
                let count = oxp.globals.len() + local_count;
                let values = (0..count)
                    .map(|slot| vm.slot(slot).unwrap_or_else(Variant::empty))
                    .collect();
                SnapshotOutcome::Completed { values, err }
            }
            Err(calcvba_vm3::Vm3Error::Unimplemented { what }) => {
                SnapshotOutcome::Unsupported(format!("vm3: {what}"))
            }
            // An error a WithEvents handler left unhandled ends the run the same way.
            Err(calcvba_vm3::Vm3Error::Fault(fault) | calcvba_vm3::Vm3Error::EventAbort(fault)) => {
                SnapshotOutcome::Raised {
                    err: FinalErr {
                        number: fault.code,
                        source: fault
                            .source
                            .map(|s| s.to_string_lossy())
                            .unwrap_or_else(|| oxp.unit_name.clone()),
                        description: fault.message.to_string_lossy(),
                        last_dll_error: fault_last_dll_error,
                    },
                }
            }
            Err(calcvba_vm3::Vm3Error::Malformed(m)) => {
                SnapshotOutcome::Failed(format!("vm3: {m}"))
            }
            Err(calcvba_vm3::Vm3Error::BudgetExceeded) => {
                SnapshotOutcome::Failed("execution budget exhausted".into())
            }
            Err(calcvba_vm3::Vm3Error::VbaCompile(message)) => SnapshotOutcome::Failed(message),
            Err(calcvba_vm3::Vm3Error::Halted) => {
                SnapshotOutcome::Failed("vm3: End escaped the run".into())
            }
            Err(calcvba_vm3::Vm3Error::DebugBreak | calcvba_vm3::Vm3Error::Waiting) => {
                SnapshotOutcome::Failed("vm3: a debugger stop escaped the run".into())
            }
        }
    }

    /// JIT counterpart of [`Self::execute_manifest_snapshot_with_err_vm3`]. It compiles the
    /// elaborated OxIR image through `calcvba-jit`; unsupported shapes are whole-program
    /// declines, not VM fallback.
    pub fn execute_manifest_snapshot_with_err_jit(
        &self,
        manifest: &calcvba_symbol::manifest::SymbolProjectManifest,
    ) -> SnapshotOutcome {
        self.execute_manifest_snapshot_with_err_jit_shape(manifest, false)
    }

    fn execute_manifest_snapshot_with_err_jit_shape(
        &self,
        manifest: &calcvba_symbol::manifest::SymbolProjectManifest,
        globals_only: bool,
    ) -> SnapshotOutcome {
        let _codepage =
            calcvba_runtime::ansi::enter_codepage(self.effective_codepage(manifest.codepage));
        let manifest = self.manifest_with_runtime_conditional_target(manifest);
        let _policy = self.host_services.enter_policy();
        let program = match calcvba_bind::bind_program_with_portability(
            &manifest,
            &self.bind_types(),
            self.portability_mode_for(std::slice::from_ref(&manifest)),
        ) {
            Ok(p) => p,
            Err(e) => return SnapshotOutcome::Failed(format!("bind: {e}")),
        };
        let oxp = match calcvba_ir::elaborate::elaborate(&program) {
            Ok(o) => o,
            Err(calcvba_ir::elaborate::ElaborateError::Unimplemented { what }) => {
                return SnapshotOutcome::Unsupported(format!("elaborate: {what}"));
            }
            Err(e) => return SnapshotOutcome::Failed(format!("elaborate: {e}")),
        };
        let engine = JitEngine;
        let compiled = match engine.compile_image(&[&oxp]) {
            Ok(compiled) => compiled,
            Err(err) => {
                if let Some(what) = err.unsupported_message() {
                    return SnapshotOutcome::Unsupported(what.to_string());
                }
                return SnapshotOutcome::Failed(err.to_string());
            }
        };
        let global_count = oxp.globals.len();
        match compiled.run(&*self.host_services) {
            Ok(mut outcome) => {
                if globals_only {
                    outcome.values.truncate(global_count);
                }
                jit_outcome_to_snapshot(outcome)
            }
            Err(err) => {
                if let Some(what) = err.unsupported_message() {
                    SnapshotOutcome::Unsupported(what.to_string())
                } else {
                    SnapshotOutcome::Failed(err.to_string())
                }
            }
        }
    }
}

/// See [`Engine::bind_types`].
struct BindTypes<'a> {
    inner: &'a dyn TypeLibResolver,
    com_activation: bool,
    dictionary: Option<DictionarySource>,
}

impl TypeLibResolver for BindTypes<'_> {
    fn resolve(
        &self,
        request: &calcvba_com::TypeLibResolveRequest,
    ) -> Option<calcvba_com::TypeLibMetadataBlob> {
        self.inner.resolve(request)
    }
    fn resolve_shared(
        &self,
        request: &calcvba_com::TypeLibResolveRequest,
    ) -> Option<calcvba_symbol::SharedTypeLib> {
        self.inner.resolve_shared(request)
    }
    fn interface_iid(
        &self,
        request: &calcvba_com::TypeLibResolveRequest,
        blob: &calcvba_com::TypeLibMetadataBlob,
    ) -> Option<calcvba_com::ComInterfaceIid> {
        self.inner.interface_iid(request, blob)
    }
    fn dictionary_source(&self) -> DictionarySource {
        if self.com_activation {
            self.dictionary
                .unwrap_or_else(|| self.inner.dictionary_source())
        } else {
            DictionarySource::Engine
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Engine, HostConfig};
    use calcvba_bundle::ProjectMemberKind;
    use calcvba_ir::CalcImage;
    use calcvba_runtime::ObjectRefExt;
    use calcvba_runtime::Variant;
    use calcvba_symbol::manifest::{
        ModuleAttributes, ModuleKind, ModuleUnit, ProjectKind, SymbolProjectManifest,
    };

    /// Build a vm3-backed [`super::ProjectRuntimeSession`] from a single-project manifest (bind →
    /// elaborate → `OxImage` → `prepare_image_session`), the in-process COM-server path.
    fn image_session_for(
        engine: &Engine,
        manifest: &SymbolProjectManifest,
    ) -> super::ProjectRuntimeSession {
        let typelibs = calcvba_symbol::CatalogTypeLibResolver;
        let program = calcvba_bind::bind_program(manifest, &typelibs).expect("bind");
        let oxp = calcvba_ir::elaborate::elaborate(&program).expect("elaborate");
        engine
            .prepare_image_session(CalcImage::new(vec![oxp]))
            .expect("prepare image session")
    }

    #[test]
    fn manifest_snapshots_run_under_the_project_codepage() {
        let manifest = SymbolProjectManifest {
            project_name: "Cp".into(),
            project_kind: ProjectKind::Source,
            modules: vec![ModuleUnit {
                module_name: "M".into(),
                module_kind: ModuleKind::Procedural,
                attributes: ModuleAttributes::named("M"),
                source: "Public g As Long\nPublic Sub Main()\ng = Asc(ChrW(&H3042))\nEnd Sub\n"
                    .into(),
            }],
            references: Vec::new(),
            reference_projects: Vec::new(),
            conditional_constants: Default::default(),
            conditional_compilation_target: Default::default(),
            codepage: Some(932),
        };
        for config in [HostConfig::vm3(), HostConfig::jit()] {
            let engine = Engine::new(config);
            for outcome in [
                engine.execute_manifest_snapshot_with_err_vm3(&manifest),
                engine.execute_manifest_snapshot_with_err_jit(&manifest),
            ] {
                let super::SnapshotOutcome::Completed { values, .. } = outcome else {
                    panic!("snapshot did not complete");
                };
                assert_eq!(values[0].as_i32(), Some(-32096));
            }
        }
    }

    #[test]
    fn jit_new_collection_executes_supported_shape() {
        let engine = Engine::new(HostConfig::jit());
        let snapshot = engine
            .execute_source_with_variant_snapshot_clean(
                "Sub Main()\n\
                 Dim c As Collection\n\
                 Set c = New Collection\n\
                 End Sub\n",
            )
            .expect("New Collection is a supported JIT shape");
        assert!(
            snapshot.iter().any(|value| value.as_object_ref().is_some()),
            "expected the Collection local to contain an object, got {snapshot:?}"
        );
    }

    #[test]
    fn single_source_err_source_defaults_to_excel_project_name() {
        let engine = Engine::new(HostConfig::vm3());
        let snapshot = engine.execute_source_with_variant_snapshot_vm3(
            "Sub Main()\n\
             Dim sourceName As String\n\
             On Error Resume Next\n\
             Error 9\n\
             sourceName = Err.Source\n\
             End Sub\n",
        );
        let values = match snapshot {
            super::Vm3Snapshot::Ran(values) => values,
            other => panic!("single-source Err.Source probe did not run: {other:?}"),
        };
        assert!(
            values
                .iter()
                .any(|value| value.as_bstr().map(|s| s.as_str()).as_deref() == Some("VBAProject")),
            "expected Err.Source to default to VBAProject, got {values:?}"
        );
    }

    #[test]
    fn session_byref_aliases_fault_values_and_error_details_survive() {
        let mut attributes = ModuleAttributes::named("Probe");
        attributes.vb_exposed = true;
        attributes.vb_creatable = true;
        let manifest = SymbolProjectManifest {
            project_name: "ProbeServer".into(),
            project_kind: ProjectKind::Library,
            modules: vec![ModuleUnit {
                module_name: "Probe".into(),
                module_kind: ModuleKind::Class,
                attributes,
                source: r#"
Public Sub AliasPair(ByRef first As Long, ByRef second As Long)
    first = first + 1
    second = second + 10
End Sub
Public Sub ChangeValue(ByVal value As Long)
    value = 99
End Sub
Public Sub Fail(ByRef value As Long)
    value = 67
    Err.Raise 457, "Probe", "failure", "probe.chm", 91
End Sub
"#
                .into(),
            }],
            references: Vec::new(),
            reference_projects: Vec::new(),
            conditional_constants: Default::default(),
            conditional_compilation_target: Default::default(),
            codepage: None,
        };
        let engine = Engine::new(HostConfig::vm3());
        let mut session = image_session_for(&engine, &manifest);
        let object = session.create_class_instance("Probe").unwrap();
        let mut args = [Variant::from_i32(2), Variant::from_i32(2)];
        session
            .invoke_member_values_with_writebacks(
                object.clone(),
                "AliasPair",
                None,
                &mut args,
                &[0, 0],
            )
            .unwrap();
        assert!(args.iter().all(|value| value.as_i32() == Some(13)));
        let mut args = [Variant::from_i32(5)];
        session
            .invoke_member_values_with_writebacks(
                object.clone(),
                "ChangeValue",
                None,
                &mut args,
                &[0],
            )
            .unwrap();
        assert_eq!(args[0].as_i32(), Some(5));
        let error = session
            .invoke_member_values_with_writebacks(object, "Fail", None, &mut args, &[0])
            .unwrap_err();
        assert_eq!(args[0].as_i32(), Some(67));
        let fault = error.vba_fault().unwrap();
        assert_eq!(fault.code, 457);
        assert_eq!(fault.message, "failure");
        assert_eq!(fault.source, Some("Probe".into()));
        assert_eq!(fault.help_file, Some("probe.chm".into()));
        assert_eq!(fault.help_context, Some(91));
    }

    #[test]
    fn package_session_can_create_class_and_invoke_member() {
        let mut attrs = ModuleAttributes::named("Calculator");
        attrs.vb_exposed = true;
        attrs.vb_creatable = true;
        let manifest = SymbolProjectManifest {
            project_name: "DemoServer".to_string(),
            project_kind: ProjectKind::Library,
            modules: vec![ModuleUnit {
                module_name: "Calculator".to_string(),
                module_kind: ModuleKind::Class,
                attributes: attrs,
                source: r#"
Public Function Add(ByVal a As Long, ByVal b As Long) As Long
    Add = a + b
End Function
"#
                .to_string(),
            }],
            references: Vec::new(),
            reference_projects: Vec::new(),
            conditional_constants: Default::default(),
            conditional_compilation_target: Default::default(),
            codepage: None,
        };
        let engine = Engine::new(HostConfig::default());
        let mut session = image_session_for(&engine, &manifest);

        let object = session
            .create_class_instance("Calculator")
            .expect("create class instance");
        let result = session
            .invoke_member_values(
                object,
                "Add",
                Some(ProjectMemberKind::Method),
                vec![Variant::from_i32(2), Variant::from_i32(3)],
            )
            .expect("invoke Add");
        assert_eq!(result.as_i32(), Some(5));
    }

    #[test]
    fn invoke_member_error_carries_the_vba_error_number() {
        // The runtime-fault diagnostic must keep the guest's Err.Number so the
        // COM server surfaces the real code (not a flattened 5) on EXCEPINFO.
        let mut attrs = ModuleAttributes::named("Thrower");
        attrs.vb_exposed = true;
        attrs.vb_creatable = true;
        let manifest = SymbolProjectManifest {
            project_name: "DemoServer".to_string(),
            project_kind: ProjectKind::Library,
            modules: vec![ModuleUnit {
                module_name: "Thrower".to_string(),
                module_kind: ModuleKind::Class,
                attributes: attrs,
                source: "\nPublic Sub Boom()\n    Err.Raise 457\nEnd Sub\n".to_string(),
            }],
            references: Vec::new(),
            reference_projects: Vec::new(),
            conditional_constants: Default::default(),
            conditional_compilation_target: Default::default(),
            codepage: None,
        };
        let engine = Engine::new(HostConfig::default());
        let mut session = image_session_for(&engine, &manifest);
        let object = session
            .create_class_instance("Thrower")
            .expect("create instance");
        let err = session
            .invoke_member_values(object, "Boom", Some(ProjectMemberKind::Method), vec![])
            .expect_err("Boom raises");
        assert_eq!(
            err.vba_code(),
            Some(457),
            "runtime fault must carry Err.Number 457, not a flattened default"
        );
    }

    #[test]
    fn package_session_project_event_sink_receives_raise_event() {
        use calcvba_runtime::com::{DISPATCH_METHOD, DispParams, IDispatchVtbl, IID_NULL, S_OK};

        let mut attrs = ModuleAttributes::named("Notifier");
        attrs.vb_exposed = true;
        attrs.vb_creatable = true;
        let manifest = SymbolProjectManifest {
            project_name: "DemoServer".to_string(),
            project_kind: ProjectKind::Library,
            modules: vec![ModuleUnit {
                module_name: "Notifier".to_string(),
                module_kind: ModuleKind::Class,
                attributes: attrs,
                source: r#"
Public Event Changed(ByVal value As Long)
Private current As Long

Public Function Fire(ByVal value As Long) As Long
    current = value
    RaiseEvent Changed(value)
    Fire = current
End Function

Public Function Bump() As Long
    current = current + 1
    Bump = current
End Function
"#
                .to_string(),
            }],
            references: Vec::new(),
            reference_projects: Vec::new(),
            conditional_constants: Default::default(),
            conditional_compilation_target: Default::default(),
            codepage: None,
        };
        for config in [HostConfig::vm3(), HostConfig::jit()] {
            let backend = config.backend;
            let engine = Engine::new(config);
            let mut session = image_session_for(&engine, &manifest);
            let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
            let seen_sink = seen.clone();
            session.set_project_event_sink(move |source, event_id, args| {
                seen_sink.borrow_mut().push((
                    source.raw(),
                    event_id,
                    args.first().and_then(Variant::as_i32),
                ));
                let name: Vec<u16> = "Bump".encode_utf16().chain([0]).collect();
                let mut id = 0;
                let mut params = DispParams::default();
                let mut result = Variant::empty();
                let this = source.raw_iunknown().cast::<std::ffi::c_void>();
                // SAFETY: source owns this project IDispatch on its VBA thread. All arguments
                // and output storage remain live through each synchronous COM call.
                unsafe {
                    let vtable = &**this.cast::<*const IDispatchVtbl>();
                    assert_eq!(
                        (vtable.get_ids_of_names)(this, &IID_NULL, &name.as_ptr(), 1, 0, &mut id),
                        S_OK
                    );
                    assert_eq!(
                        (vtable.invoke)(
                            this,
                            id,
                            &IID_NULL,
                            0,
                            DISPATCH_METHOD,
                            (&raw mut params).cast(),
                            (&raw mut result).cast(),
                            std::ptr::null_mut(),
                            std::ptr::null_mut(),
                        ),
                        S_OK
                    );
                }
                assert_eq!(result.as_i32(), Some(43));
                Ok(())
            });

            let object = session
                .create_class_instance("Notifier")
                .expect("create class instance");
            let raw = object.raw();
            let result = session
                .invoke_member_values(
                    object,
                    "Fire",
                    Some(ProjectMemberKind::Method),
                    vec![Variant::from_i32(42)],
                )
                .expect("invoke Fire");

            assert_eq!(*seen.borrow(), vec![(raw, 0, Some(42))]);
            assert_eq!(result.as_i32(), Some(43), "{backend:?}");
        }
    }

    #[test]
    fn package_session_event_reentry_retains_frames_and_nested_changes() {
        let mut attrs = ModuleAttributes::named("Notifier");
        attrs.vb_exposed = true;
        attrs.vb_creatable = true;
        let manifest = SymbolProjectManifest {
            project_name: "ReentryServer".into(),
            project_kind: ProjectKind::Library,
            modules: vec![ModuleUnit {
                module_name: "Notifier".into(),
                module_kind: ModuleKind::Class,
                attributes: attrs,
                source: r#"
Public Event Changed(ByVal value As Long)
Private mValue As Long
Public Property Get Value() As Long
    Value = mValue
End Property
Public Property Let Value(ByVal value As Long)
    mValue = value
End Property
Public Sub Fire(ByVal value As Long)
    mValue = mValue + value
    RaiseEvent Changed(value)
    mValue = mValue + 10
End Sub
"#
                .into(),
            }],
            references: Vec::new(),
            reference_projects: Vec::new(),
            conditional_constants: Default::default(),
            conditional_compilation_target: Default::default(),
            codepage: None,
        };
        let engine = Engine::new(HostConfig::default());
        let mut session = image_session_for(&engine, &manifest);
        let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let events = seen.clone();
        session.set_reentrant_project_event_sink(move |mut session, source, _, args| {
            let value = session
                .invoke_member_values(
                    source.clone(),
                    "Value",
                    Some(ProjectMemberKind::PropertyGet),
                    vec![],
                )
                .unwrap()
                .as_i32()
                .unwrap();
            events.borrow_mut().push(value);
            session
                .invoke_member_values(
                    source.clone(),
                    "Value",
                    Some(ProjectMemberKind::PropertyLet),
                    vec![Variant::from_i32(value + 1)],
                )
                .unwrap();
            if args[0].as_i32() == Some(2) {
                session
                    .invoke_member_values(
                        source,
                        "Fire",
                        Some(ProjectMemberKind::Method),
                        vec![Variant::from_i32(1)],
                    )
                    .unwrap();
            }
            (session, Ok(()))
        });
        let object = session.create_class_instance("Notifier").unwrap();
        session
            .invoke_member_values(
                object.clone(),
                "Fire",
                Some(ProjectMemberKind::Method),
                vec![Variant::from_i32(2)],
            )
            .unwrap();
        assert_eq!(*seen.borrow(), vec![2, 4]);
        assert_eq!(
            session
                .invoke_member_values(
                    object,
                    "Value",
                    Some(ProjectMemberKind::PropertyGet),
                    vec![]
                )
                .unwrap()
                .as_i32(),
            Some(25)
        );
    }

    /// Answers with the one it keeps; an answer made from `resolve` would be another.
    struct Keeps(calcvba_symbol::SharedTypeLib);

    impl calcvba_symbol::TypeLibResolver for Keeps {
        fn resolve(
            &self,
            _: &calcvba_com::TypeLibResolveRequest,
        ) -> Option<calcvba_com::TypeLibMetadataBlob> {
            Some((**self.0.metadata()).clone())
        }
        fn resolve_shared(
            &self,
            _: &calcvba_com::TypeLibResolveRequest,
        ) -> Option<calcvba_symbol::SharedTypeLib> {
            Some(self.0.clone())
        }
    }

    fn excel_range() -> calcvba_com::TypeLibResolveRequest {
        calcvba_com::TypeLibResolveRequest {
            reference_name: "Excel".into(),
            requested_coclass: Some("Range".into()),
            importlib_hint: None,
            libid_hint: Some("{00020813-0000-0000-C000-000000000046}".into()),
            major_version_hint: None,
            minor_version_hint: None,
            lcid_hint: None,
        }
    }

    #[test]
    fn a_kept_type_library_is_passed_on_and_not_copied() {
        use calcvba_symbol::TypeLibResolver;
        let request = excel_range();
        let kept = calcvba_symbol::provider::EmbeddedTypeLibResolver
            .resolve_shared(&request)
            .unwrap();
        let keeps = Keeps(kept.clone());
        let through = super::BindTypes {
            inner: &keeps,
            com_activation: true,
            dictionary: None,
        };
        assert!(std::sync::Arc::ptr_eq(
            kept.metadata(),
            through.resolve_shared(&request).unwrap().metadata()
        ));
    }
}
