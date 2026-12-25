//! Capability policy for the host layer.
//!
//! [`PolicyHost`] wraps any [`HostServices`] and checks capabilities for file access, processes,
//! environment, settings, `Declare`, COM activation, keyboard input and dialogs. Both backends
//! reach those services only through the host they are given, so one wrapper covers VM3 and
//! the JIT. In Safe mode a denied operation raises the nearest real VBA run-time error
//! (70, 53 or 429) with its own `Err.Description`, and the [`HalError`] keeps the stable code
//! `HAL-E-POLICY-DENIED` so a harness can tell a policy denial from the real error. Every
//! request, allowed or denied, goes into a bounded audit log that the harness drains per case.
//!
//! Policy design record: `docs/design/capability-policy-review-2026-11-11.md`.
//!
//! Checked and logged: `Open` (read or write by mode), `Kill`/`MkDir`/`RmDir`/`Name`/`FileCopy`/
//! `SetAttr`/`ChDir`/`ChDrive`, `Dir`/`FileLen`/`GetAttr`/`FileDateTime`/`CurDir`, `Shell`,
//! `Environ`/`Command`, the four settings functions, every `Declare` call, `SendKeys`/
//! `AppActivate`, `MsgBox`/`InputBox`, and COM activation through
//! [`HostServices::authorize_com_activation`]. Operations on buffered file handles stay in
//! memory until `Close` flushes a writable handle. `Now`/`Timer`, `Debug.Print` and
//! `DoEvents` pass through unlogged. The wrapper checks native
//! type-library loading and COM member dispatch during compilation and execution.

use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};
use std::rc::Rc;
use std::sync::Arc;

use calcvba_com::call::{ComArg, ComArgValue};
use calcvba_runtime::{BindingHandle, DynLinkSymbol, RuntimeCallArgument, VarType, Variant};

use crate::error::{HalError, HalResult, HostErrorInfo};
use crate::file_open::FileOpenMode;
use crate::model::{CapabilityId, HalDescriptor, HalProfileId, HostPolicy};
use crate::outside::{CallRecording, OutsideCall, SourceLocation, route::Route};
use crate::traits::{
    ComHal, ConsoleHal, DiagnosticsHal, DynLinkDescriptorView, DynamicLinkHal, EventPumpHal,
    FileSystemHal, HostServices, InputBoxCall, MsgBoxCall, ProcessEnvHal, ProjectCatalogHal,
    ProjectMutationHal, ProjectReferenceHal, TimeLocaleHal, UiInteractionHal,
};

/// The stable code carried by every policy denial.
pub const POLICY_DENIED_CODE: &str = "HAL-E-POLICY-DENIED";

/// What a gated operation needs. One capability per family of operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Capability {
    FsRead,
    FsWrite,
    Process,
    Env,
    Settings,
    Ffi,
    ComActivate,
    UiKeys,
    UiDialog,
    UiFileDialog,
    Clipboard,
    Print,
    Network,
}

impl Capability {
    pub const ALL: [Capability; 13] = [
        Capability::FsRead,
        Capability::FsWrite,
        Capability::Process,
        Capability::Env,
        Capability::Settings,
        Capability::Ffi,
        Capability::ComActivate,
        Capability::UiKeys,
        Capability::UiDialog,
        Capability::UiFileDialog,
        Capability::Clipboard,
        Capability::Print,
        Capability::Network,
    ];

    /// The stable dotted name used in reports and CLI output.
    pub const fn name(self) -> &'static str {
        match self {
            Capability::FsRead => "fs.read",
            Capability::FsWrite => "fs.write",
            Capability::Process => "process",
            Capability::Env => "env",
            Capability::Settings => "settings",
            Capability::Ffi => "ffi",
            Capability::ComActivate => "com.activate",
            Capability::UiKeys => "ui.keys",
            Capability::UiDialog => "ui.dialog",
            Capability::UiFileDialog => "ui.filedialog",
            Capability::Clipboard => "clipboard",
            Capability::Print => "print",
            Capability::Network => "network",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|c| c.name() == name)
    }

    /// The VBA run-time error and `Err.Description` raised when Safe mode denies it.
    /// 70 is Excel's number for a blocked `SendKeys` or a locked file, 53 for a `Declare`
    /// whose library is absent, 429 for a class that cannot be created.
    pub const fn safe_error(self) -> (i32, &'static str) {
        match self {
            Capability::Ffi => (53, "File not found"),
            Capability::ComActivate => (429, "ActiveX component can't create object"),
            _ => (70, "Permission denied"),
        }
    }

    const fn hal_capability(self) -> CapabilityId {
        match self {
            Capability::FsRead | Capability::FsWrite => CapabilityId::FileSystemIo,
            Capability::Process | Capability::Env | Capability::Settings => {
                CapabilityId::ProcessEnv
            }
            Capability::Ffi => CapabilityId::DynamicLinking,
            Capability::ComActivate | Capability::Network => CapabilityId::ComActivationDispatch,
            Capability::UiKeys
            | Capability::UiDialog
            | Capability::UiFileDialog
            | Capability::Clipboard
            | Capability::Print => CapabilityId::UiInteraction,
        }
    }

    const fn bit(self) -> u16 {
        1 << (self as u8)
    }
}

impl std::fmt::Display for Capability {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}

/// A set of capabilities.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CapabilitySet(u16);

impl CapabilitySet {
    pub const EMPTY: CapabilitySet = CapabilitySet(0);
    pub const ALL: CapabilitySet = CapabilitySet((1 << Capability::ALL.len()) - 1);

    pub fn of(caps: &[Capability]) -> Self {
        Self(caps.iter().fold(0, |acc, c| acc | c.bit()))
    }
    pub fn contains(self, cap: Capability) -> bool {
        self.0 & cap.bit() != 0
    }
    pub fn insert(&mut self, cap: Capability) {
        self.0 |= cap.bit();
    }
    pub fn is_empty(self) -> bool {
        self.0 == 0
    }
    pub fn iter(self) -> impl Iterator<Item = Capability> {
        Capability::ALL
            .into_iter()
            .filter(move |c| self.contains(*c))
    }
    pub fn union(self, other: CapabilitySet) -> CapabilitySet {
        CapabilitySet(self.0 | other.0)
    }
    pub fn difference(self, other: CapabilitySet) -> CapabilitySet {
        CapabilitySet(self.0 & !other.0)
    }
    pub fn intersection(self, other: CapabilitySet) -> CapabilitySet {
        CapabilitySet(self.0 & other.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Allowed,
    Denied,
}

/// One request that reached the policy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditRecord {
    pub seq: u64,
    pub capability: Capability,
    /// The HAL operation name (`open`, `kill`, `shell`, `invoke_descriptor_arguments`, ...).
    pub op: &'static str,
    /// Path, command, variable name, `lib!symbol` or ProgID, truncated to [`DETAIL_MAX`] characters.
    pub detail: String,
    pub decision: Decision,
    pub err_number: Option<i32>,
}

/// Exact per-`(capability, detail)` totals; these keep counting after the record list is full.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditCount {
    pub capability: Capability,
    pub detail: String,
    pub allowed: u64,
    pub denied: u64,
}

/// What [`AuditHandle::drain`] returns.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AuditSnapshot {
    /// The first [`MAX_RECORDS`] full records since the last drain.
    pub records: Vec<AuditRecord>,
    pub counts: Vec<AuditCount>,
    /// Exact totals per capability, independent of the bounded detail map.
    pub capability_counts: Vec<AuditCount>,
    pub total: u64,
    pub denied: u64,
    /// Records past the cap (counted in `counts`, not kept in `records`).
    pub dropped_records: u64,
    /// Requests whose `(capability, detail)` key was past the key cap (counted only in
    /// `total`, `denied` and `capability_counts`).
    pub dropped_keys: u64,
    /// The most recent [`MAX_CALLS`] requests about objects outside the project, when the log
    /// records them ([`AuditHandle::record_calls`]).
    pub calls: Vec<OutsideCall>,
    /// Earlier recorded requests that `calls` no longer holds.
    pub dropped_calls: u64,
    /// The last such request that failed, whether or not the log records them all. Not one the
    /// host's own object answered: the host explains those itself.
    pub last_failure: Option<OutsideCall>,
}

impl AuditSnapshot {
    /// The capabilities requested since the last drain, allowed or denied.
    pub fn requested(&self) -> CapabilitySet {
        let mut set = CapabilitySet::EMPTY;
        for count in &self.capability_counts {
            set.insert(count.capability);
        }
        set
    }
    pub fn denied_set(&self) -> CapabilitySet {
        let mut set = CapabilitySet::EMPTY;
        for count in &self.capability_counts {
            if count.denied > 0 {
                set.insert(count.capability);
            }
        }
        set
    }
    pub fn denied_any(&self) -> bool {
        self.denied > 0
    }
}

pub const DETAIL_MAX: usize = 260;
pub const MAX_RECORDS: usize = 256;
pub const MAX_KEYS: usize = 1024;
pub const MAX_CALLS: usize = 256;

#[derive(Default)]
struct AuditState {
    seq: u64,
    records: Vec<AuditRecord>,
    counts: BTreeMap<(Capability, String), (u64, u64)>,
    capability_counts: BTreeMap<Capability, (u64, u64)>,
    total: u64,
    denied: u64,
    dropped_records: u64,
    dropped_keys: u64,
    denials_ever: u64,
    recording: CallRecording,
    /// Requests recorded since the log was made, across drains.
    calls_ever: u64,
    calls: VecDeque<OutsideCall>,
    dropped_calls: u64,
    last_failure: Option<OutsideCall>,
    /// The log asks an object for its class name to describe a request; that is no request of
    /// the program's.
    describing: bool,
}

/// Shared handle on the audit log. The runtime is single-threaded on the owning VBA thread, so
/// the log is an `Rc<RefCell<..>>`; clone the handle before the host is moved into an engine.
#[derive(Clone, Default)]
pub struct AuditHandle(Rc<RefCell<AuditState>>);

impl AuditHandle {
    fn record(
        &self,
        capability: Capability,
        op: &'static str,
        detail: String,
        decision: Decision,
        err: Option<i32>,
    ) {
        let mut state = self.0.borrow_mut();
        if state.describing {
            return;
        }
        state.seq += 1;
        state.total += 1;
        let denied = decision == Decision::Denied;
        if denied {
            state.denied += 1;
            state.denials_ever += 1;
        }
        let totals = state.capability_counts.entry(capability).or_default();
        if denied {
            totals.1 += 1;
        } else {
            totals.0 += 1;
        }
        let key = (capability, detail.clone());
        if let Some(entry) = state.counts.get_mut(&key) {
            if denied {
                entry.1 += 1;
            } else {
                entry.0 += 1;
            }
        } else if state.counts.len() < MAX_KEYS {
            state
                .counts
                .insert(key, if denied { (0, 1) } else { (1, 0) });
        } else {
            state.dropped_keys += 1;
        }
        if state.records.len() < MAX_RECORDS {
            let seq = state.seq;
            state.records.push(AuditRecord {
                seq,
                capability,
                op,
                detail,
                decision,
                err_number: err,
            });
        } else {
            state.dropped_records += 1;
        }
    }

    /// Take everything logged since the last drain and start a fresh window.
    pub fn drain(&self) -> AuditSnapshot {
        let mut state = self.0.borrow_mut();
        let counts = std::mem::take(&mut state.counts)
            .into_iter()
            .map(|((capability, detail), (allowed, denied))| AuditCount {
                capability,
                detail,
                allowed,
                denied,
            })
            .collect();
        let snapshot = AuditSnapshot {
            records: std::mem::take(&mut state.records),
            counts,
            capability_counts: std::mem::take(&mut state.capability_counts)
                .into_iter()
                .map(|(capability, (allowed, denied))| AuditCount {
                    capability,
                    detail: String::new(),
                    allowed,
                    denied,
                })
                .collect(),
            total: state.total,
            denied: state.denied,
            dropped_records: state.dropped_records,
            dropped_keys: state.dropped_keys,
            calls: std::mem::take(&mut state.calls).into(),
            dropped_calls: state.dropped_calls,
            last_failure: state.last_failure.take(),
        };
        state.seq = 0;
        state.total = 0;
        state.denied = 0;
        state.dropped_records = 0;
        state.dropped_keys = 0;
        state.dropped_calls = 0;
        snapshot
    }

    /// Which requests about objects outside the project the log keeps. The last one that failed
    /// is kept always.
    pub fn record_calls(&self, recording: CallRecording) {
        self.0.borrow_mut().recording = recording;
    }

    pub fn call_recording(&self) -> CallRecording {
        self.0.borrow().recording
    }

    /// The last request about an object outside the project that failed since the last drain.
    pub fn last_failure(&self) -> Option<OutsideCall> {
        self.0.borrow().last_failure.clone()
    }

    /// Runs `describe` without logging what it asks the policy.
    pub(crate) fn describing<T>(&self, describe: impl FnOnce() -> T) -> T {
        struct Restore<'a>(&'a AuditHandle, bool);
        impl Drop for Restore<'_> {
            fn drop(&mut self) {
                self.0.0.borrow_mut().describing = self.1;
            }
        }
        let outer = std::mem::replace(&mut self.0.borrow_mut().describing, true);
        let _restore = Restore(self, outer);
        describe()
    }

    pub(crate) fn push_call(&self, mut call: OutsideCall) {
        let mut state = self.0.borrow_mut();
        state.calls_ever += 1;
        call.seq = state.calls_ever;
        if call.error.is_some() && call.route != Some(Route::HostObject) {
            state.last_failure = Some(call.clone());
        }
        if state.recording != CallRecording::LastFailure {
            if state.calls.len() == MAX_CALLS {
                state.calls.pop_front();
                state.dropped_calls += 1;
            }
            state.calls.push_back(call);
        }
    }

    /// How many requests the log has recorded: a mark for [`Self::locate_calls`].
    pub fn calls_recorded(&self) -> u64 {
        self.0.borrow().calls_ever
    }

    /// Gives the requests recorded since `mark` that have no source location the one of the
    /// statement that made them.
    pub fn locate_calls(&self, mark: u64, location: impl FnOnce() -> Option<SourceLocation>) {
        let mut state = self.0.borrow_mut();
        if state.calls_ever == mark {
            return;
        }
        let Some(location) = location() else { return };
        let AuditState {
            calls,
            last_failure,
            ..
        } = &mut *state;
        for call in calls.iter_mut().chain(last_failure) {
            if call.seq > mark && call.location.is_none() {
                call.location = Some(location.clone());
            }
        }
    }

    /// Denials since this handle was created, across drains. A harness uses it to mark a session
    /// tainted: a denial can leave module state that changes later cases.
    pub fn denials_ever(&self) -> u64 {
        self.0.borrow().denials_ever
    }
}

pub(crate) fn truncate(detail: String) -> String {
    if detail.chars().count() > DETAIL_MAX {
        detail.chars().take(DETAIL_MAX).collect()
    } else {
        detail
    }
}

fn text(value: &Variant) -> String {
    if let Some(s) = value.as_bstr() {
        return s.as_str().to_string();
    }
    if let Some(n) = value.as_i32() {
        return n.to_string();
    }
    String::new()
}

fn settings_detail(parts: &[&Variant]) -> String {
    parts.iter().map(|v| text(v)).collect::<Vec<_>>().join("/")
}

fn declare_detail(descriptor: &DynLinkDescriptorView<'_>) -> String {
    format!("{}!{}", descriptor.library, descriptor.alias)
}

/// Both policies audit each request. Safe admits the four interactive UI capabilities.
/// Full admits every capability.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PolicyMode {
    #[default]
    Safe,
    Full,
}

impl PolicyMode {
    /// Capabilities this mode denies before any caller grants are applied.
    pub fn denied_capabilities(self) -> CapabilitySet {
        match self {
            Self::Safe => CapabilitySet::ALL.difference(CapabilitySet::of(&[
                Capability::UiDialog,
                Capability::UiFileDialog,
                Capability::Clipboard,
                Capability::Print,
            ])),
            Self::Full => CapabilitySet::EMPTY,
        }
    }

    pub const fn name(self) -> &'static str {
        match self {
            PolicyMode::Safe => "safe",
            PolicyMode::Full => "full",
        }
    }
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "safe" => Some(PolicyMode::Safe),
            "full" => Some(PolicyMode::Full),
            _ => None,
        }
    }
}

/// Wraps a [`HostServices`] with the capability policy and the audit log.
pub struct PolicyHost {
    inner: Arc<dyn HostServices>,
    deny: CapabilitySet,
    audit: AuditHandle,
}

#[derive(Clone)]
struct ActivePolicy {
    profile: HalProfileId,
    deny: CapabilitySet,
    audit: AuditHandle,
}

thread_local! {
    static ACTIVE_POLICIES: RefCell<Vec<Rc<ActivePolicy>>> = const { RefCell::new(Vec::new()) };
}

/// Keeps the host policy installed while VBA runs on its owning thread.
#[must_use]
pub struct HostPolicyScope {
    _com: calcvba_com::ComPolicyScope,
    _projected: Option<ProjectedPolicyScope>,
    _parent: Option<Box<Self>>,
}

impl HostPolicyScope {
    pub(crate) fn native_only(com: calcvba_com::ComPolicyScope) -> Self {
        Self {
            _com: com,
            _projected: None,
            _parent: None,
        }
    }
}

struct ProjectedPolicyScope(Rc<ActivePolicy>);

/// How many policies a run entered on this thread, for projected classes and for COM.
#[derive(Clone, Copy)]
pub struct PolicyDepth(usize, usize);

/// The policies of a run that is parked on a stack of its own.
pub struct DetachedPolicies(Vec<Rc<ActivePolicy>>, calcvba_com::access_policy::Detached);

impl PolicyDepth {
    pub fn here() -> Self {
        Self(
            ACTIVE_POLICIES.with_borrow(Vec::len),
            calcvba_com::access_policy::entered(),
        )
    }

    /// `false` while the thread ends, when its policies may be gone already.
    pub fn thread_lives() -> bool {
        ACTIVE_POLICIES.try_with(|_| ()).is_ok() && calcvba_com::access_policy::thread_lives()
    }

    /// Takes away the policies entered since: their run is about to park.
    pub fn detach(self) -> DetachedPolicies {
        DetachedPolicies(
            ACTIVE_POLICIES.with_borrow_mut(|policies| policies.split_off(self.0)),
            calcvba_com::access_policy::detach(self.1),
        )
    }
}

impl DetachedPolicies {
    /// The run goes on under its policies.
    pub fn attach(self) {
        ACTIVE_POLICIES.with_borrow_mut(|policies| policies.extend(self.0));
        self.1.attach();
    }
}

impl Drop for ProjectedPolicyScope {
    fn drop(&mut self) {
        ACTIVE_POLICIES.with_borrow_mut(|policies| {
            policies.retain(|policy| !Rc::ptr_eq(policy, &self.0));
        });
    }
}

/// Checks an external operation against the policy of every program that runs on this thread, and records it there.
///
/// Projected classes and file handles implement external operations inside the adapter, where they pass by the
/// wrapped VBA file, UI and process facets. A host whose object model reaches files for the running program does too.
pub fn authorize_host_operation(
    capability: Capability,
    op: &'static str,
    detail: &str,
) -> HalResult<()> {
    ACTIVE_POLICIES.with_borrow(|policies| {
        for (index, policy) in policies.iter().enumerate() {
            // One that several nested runs entered checks and records once. Each run enters its
            // own, because it may park without the others.
            if !policies[..index].iter().any(|outer| outer.is(policy)) {
                policy.check(capability, op, detail.into())?;
            }
        }
        Ok(())
    })
}

impl ActivePolicy {
    fn is(&self, other: &Self) -> bool {
        self.profile == other.profile
            && self.deny == other.deny
            && Rc::ptr_eq(&self.audit.0, &other.audit.0)
    }

    fn check(&self, capability: Capability, op: &'static str, detail: String) -> HalResult<()> {
        let detail = truncate(detail);
        if self.deny.contains(capability) {
            let (number, description) = capability.safe_error();
            self.audit
                .record(capability, op, detail, Decision::Denied, Some(number));
            let mut error = HalError::policy_denied(self.profile, capability.hal_capability(), op)
                .with_host_error_code(number)
                .with_host_error_info(HostErrorInfo {
                    description: Some(description.into()),
                    ..HostErrorInfo::default()
                });
            error.message = description.into();
            Err(error)
        } else {
            self.audit
                .record(capability, op, detail, Decision::Allowed, None);
            Ok(())
        }
    }
}

impl PolicyHost {
    pub fn with_mode(inner: Arc<dyn HostServices>, mode: PolicyMode) -> Self {
        Self::with_denied(inner, mode.denied_capabilities())
    }

    /// Safe mode admits the UI capabilities and audits all policy requests.
    pub fn safe(inner: Arc<dyn HostServices>) -> Self {
        Self::with_mode(inner, PolicyMode::Safe)
    }

    /// Full mode admits and audits every capability.
    pub fn full(inner: Arc<dyn HostServices>) -> Self {
        Self::with_mode(inner, PolicyMode::Full)
    }

    pub fn with_denied(inner: Arc<dyn HostServices>, deny: CapabilitySet) -> Self {
        Self {
            inner,
            deny,
            audit: AuditHandle::default(),
        }
    }

    /// The host as the shared handle an engine or embedder holds.
    #[expect(
        clippy::arc_with_non_send_sync,
        reason = "Execution stays on the owning VBA thread, like the HostBuilder hosts."
    )]
    pub fn into_host(self) -> Arc<dyn HostServices> {
        Arc::new(self)
    }

    /// Log into a handle the caller already holds, so several hosts (one per loaded module) can
    /// share one audit log.
    pub fn with_audit(mut self, audit: AuditHandle) -> Self {
        self.audit = audit;
        self
    }

    pub fn audit(&self) -> AuditHandle {
        self.audit.clone()
    }

    pub fn denied_capabilities(&self) -> CapabilitySet {
        self.deny
    }

    fn active_policy(&self) -> ActivePolicy {
        ActivePolicy {
            profile: self.inner.profile(),
            deny: self.deny,
            audit: self.audit.clone(),
        }
    }

    fn check(&self, capability: Capability, op: &'static str, detail: String) -> HalResult<()> {
        self.active_policy().check(capability, op, detail)
    }

    fn check_open(&self, op: &'static str, path: &Variant, mode: &Variant) -> HalResult<()> {
        let mode = FileOpenMode::from_variant(mode);
        if mode.is_none_or(FileOpenMode::requires_write) {
            self.check(Capability::FsWrite, op, text(path))?;
        }
        if mode.is_none_or(FileOpenMode::requires_read) {
            self.check(Capability::FsRead, op, text(path))?;
        }
        Ok(())
    }

    fn native_com_policy(&self) -> calcvba_com::ComPolicyScope {
        let policy = self.active_policy();
        calcvba_com::ComPolicyScope::enter(move |op, detail| {
            policy
                .check(Capability::ComActivate, op, detail.into())
                .map_err(|error| format!("{POLICY_DENIED_CODE}: {}", error.message))
        })
    }
}

impl HostServices for PolicyHost {
    fn profile(&self) -> HalProfileId {
        self.inner.profile()
    }
    fn descriptor(&self) -> HalDescriptor {
        self.inner.descriptor()
    }
    fn policy(&self) -> &HostPolicy {
        self.inner.policy()
    }
    fn permits_com_activation(&self) -> bool {
        !self.deny.contains(Capability::ComActivate) && self.inner.permits_com_activation()
    }
    fn console(&self) -> &dyn ConsoleHal {
        self.inner.console()
    }
    fn ui(&self) -> &dyn UiInteractionHal {
        self
    }
    fn events(&self) -> &dyn EventPumpHal {
        self.inner.events()
    }
    fn fs(&self) -> &dyn FileSystemHal {
        self
    }
    fn process(&self) -> &dyn ProcessEnvHal {
        self
    }
    fn typed_route_takes_outside_objects(&self) -> bool {
        self.inner.typed_route_takes_outside_objects()
    }
    fn audit_log(&self) -> Option<&AuditHandle> {
        Some(&self.audit)
    }
    fn com(&self) -> &dyn ComHal {
        // COM is gated at activation through `authorize_com_activation`; every other
        // COM method is the inner host's own, so no forwarder can be forgotten.
        self.inner.com()
    }
    fn time_locale(&self) -> &dyn TimeLocaleHal {
        self.inner.time_locale()
    }
    fn dynlink(&self) -> &dyn DynamicLinkHal {
        self
    }
    fn diag(&self) -> &dyn DiagnosticsHal {
        self.inner.diag()
    }
    fn project_catalog(&self) -> Option<&dyn ProjectCatalogHal> {
        self.inner.project_catalog()
    }
    fn project_references(&self) -> Option<&dyn ProjectReferenceHal> {
        self.inner.project_references()
    }
    fn project_mutation(&self) -> Option<&dyn ProjectMutationHal> {
        self.inner.project_mutation()
    }
    fn is_host_class(&self, target: &str) -> bool {
        self.inner.is_host_class(target)
    }
    fn enter_com_policy(&self) -> calcvba_com::ComPolicyScope {
        self.native_com_policy()
            .with_parent(self.inner.enter_com_policy())
    }
    fn enter_policy(&self) -> HostPolicyScope {
        let parent = self.inner.enter_policy();
        let policy = Rc::new(self.active_policy());
        ACTIVE_POLICIES.with_borrow_mut(|policies| policies.push(policy.clone()));
        HostPolicyScope {
            _com: self.native_com_policy(),
            _projected: Some(ProjectedPolicyScope(policy)),
            _parent: Some(Box::new(parent)),
        }
    }
    fn create_offered_object(&self, prog_id: &str) -> HalResult<Option<Variant>> {
        self.inner.create_offered_object(prog_id)
    }
    fn authorize_capability(
        &self,
        capability: Capability,
        op: &'static str,
        detail: &str,
    ) -> HalResult<()> {
        self.check(capability, op, detail.into())?;
        self.inner.authorize_capability(capability, op, detail)
    }
    fn portable_automation_enabled(&self) -> bool {
        self.inner.portable_automation_enabled()
    }

    fn authorize_com_activation(&self, op: &'static str, target: &str) -> HalResult<()> {
        // The inner host resolves these classes internally for both activation routes.
        // GetObject may bind an arbitrary moniker regardless of its class argument.
        if matches!(op, "create_object" | "app_object") && self.inner.is_host_class(target) {
            return self.inner.authorize_com_activation(op, target);
        }
        self.check(Capability::ComActivate, op, target.to_string())?;
        self.inner.authorize_com_activation(op, target)
    }
}

impl FileSystemHal for PolicyHost {
    fn windows_path_for_host(&self, path: &std::path::Path) -> Option<String> {
        self.inner.fs().windows_path_for_host(path)
    }

    fn open_variant(&self, path: Variant, mode: Variant) -> HalResult<Variant> {
        self.check_open("open", &path, &mode)?;
        self.inner.fs().open_variant(path, mode)
    }

    fn open_with_record_len(
        &self,
        path: Variant,
        mode: Variant,
        record_len: Variant,
    ) -> HalResult<Variant> {
        self.check_open("open_with_record_len", &path, &mode)?;
        self.inner.fs().open_with_record_len(path, mode, record_len)
    }

    fn close_variant(&self, handle: Variant) -> HalResult<Variant> {
        let _policy = self.enter_policy();
        self.inner.fs().close_variant(handle)
    }

    fn kill_variant(&self, path: Variant) -> HalResult<Variant> {
        self.check(Capability::FsWrite, "kill", text(&path))?;
        self.inner.fs().kill_variant(path)
    }

    fn mkdir_variant(&self, path: Variant) -> HalResult<Variant> {
        self.check(Capability::FsWrite, "mkdir", text(&path))?;
        self.inner.fs().mkdir_variant(path)
    }

    fn rmdir_variant(&self, path: Variant) -> HalResult<Variant> {
        self.check(Capability::FsWrite, "rmdir", text(&path))?;
        self.inner.fs().rmdir_variant(path)
    }

    fn cur_dir_variant(&self, drive: Variant) -> HalResult<Variant> {
        self.check(Capability::FsRead, "cur_dir", text(&drive))?;
        self.inner.fs().cur_dir_variant(drive)
    }

    fn ch_dir_variant(&self, path: Variant) -> HalResult<Variant> {
        self.check(Capability::FsWrite, "ch_dir", text(&path))?;
        self.inner.fs().ch_dir_variant(path)
    }

    fn file_len_variant(&self, path: Variant) -> HalResult<Variant> {
        self.check(Capability::FsRead, "file_len", text(&path))?;
        self.inner.fs().file_len_variant(path)
    }

    fn file_copy_variant(&self, source: Variant, dest: Variant) -> HalResult<Variant> {
        self.check(
            Capability::FsWrite,
            "file_copy",
            format!("{} -> {}", text(&source), text(&dest)),
        )?;
        self.check(Capability::FsRead, "file_copy", text(&source))?;
        self.inner.fs().file_copy_variant(source, dest)
    }

    fn get_attr_variant(&self, path: Variant) -> HalResult<Variant> {
        self.check(Capability::FsRead, "get_attr", text(&path))?;
        self.inner.fs().get_attr_variant(path)
    }

    fn set_attr_variant(&self, path: Variant, attributes: Variant) -> HalResult<Variant> {
        self.check(Capability::FsWrite, "set_attr", text(&path))?;
        self.inner.fs().set_attr_variant(path, attributes)
    }

    fn ch_drive_variant(&self, drive: Variant) -> HalResult<Variant> {
        self.check(Capability::FsWrite, "ch_drive", text(&drive))?;
        self.inner.fs().ch_drive_variant(drive)
    }

    fn file_date_time_variant(&self, path: Variant) -> HalResult<Variant> {
        self.check(Capability::FsRead, "file_date_time", text(&path))?;
        self.inner.fs().file_date_time_variant(path)
    }

    fn seek_variant(&self, handle: Variant, position: Variant) -> HalResult<Variant> {
        self.inner.fs().seek_variant(handle, position)
    }

    fn file_attr_variant(&self, handle: Variant, kind: Variant) -> HalResult<Variant> {
        self.inner.fs().file_attr_variant(handle, kind)
    }

    fn eof_variant(&self, handle: Variant) -> HalResult<Variant> {
        self.inner.fs().eof_variant(handle)
    }

    fn lof_variant(&self, handle: Variant) -> HalResult<Variant> {
        self.inner.fs().lof_variant(handle)
    }

    fn free_file_variant(&self, range_selector: Variant) -> HalResult<Variant> {
        self.inner.fs().free_file_variant(range_selector)
    }

    fn read_bytes_variant(&self, handle: Variant, count: Variant) -> HalResult<Variant> {
        self.inner.fs().read_bytes_variant(handle, count)
    }

    fn input_chars_variant(&self, handle: Variant, count: Variant) -> HalResult<Variant> {
        self.inner.fs().input_chars_variant(handle, count)
    }

    fn write_bytes_variant(&self, handle: Variant, data: Variant) -> HalResult<Variant> {
        self.inner.fs().write_bytes_variant(handle, data)
    }

    fn print_line_variant(&self, handle: Variant, data: Variant) -> HalResult<Variant> {
        self.inner.fs().print_line_variant(handle, data)
    }

    fn print_column_variant(&self, handle: Variant) -> HalResult<Variant> {
        self.inner.fs().print_column_variant(handle)
    }

    fn print_width_variant(&self, handle: Variant) -> HalResult<Variant> {
        self.inner.fs().print_width_variant(handle)
    }

    fn input_fields_variant(&self, handle: Variant, count: Variant) -> HalResult<Variant> {
        self.inner.fs().input_fields_variant(handle, count)
    }

    fn line_input_variant(&self, handle: Variant) -> HalResult<Variant> {
        self.inner.fs().line_input_variant(handle)
    }

    fn loc_variant(&self, handle: Variant) -> HalResult<Variant> {
        self.inner.fs().loc_variant(handle)
    }

    fn put_record_variant(
        &self,
        handle: Variant,
        position: Variant,
        value: Variant,
        fixed: Variant,
    ) -> HalResult<Variant> {
        self.inner
            .fs()
            .put_record_variant(handle, position, value, fixed)
    }

    fn get_record_variant(
        &self,
        handle: Variant,
        position: Variant,
        vtype: Variant,
        str_len: Variant,
    ) -> HalResult<Variant> {
        self.inner
            .fs()
            .get_record_variant(handle, position, vtype, str_len)
    }

    fn width_variant(&self, handle: Variant, width: Variant) -> HalResult<Variant> {
        self.inner.fs().width_variant(handle, width)
    }

    fn name_variant(&self, old_path: Variant, new_path: Variant) -> HalResult<Variant> {
        self.check(
            Capability::FsWrite,
            "name",
            format!("{} -> {}", text(&old_path), text(&new_path)),
        )?;
        self.inner.fs().name_variant(old_path, new_path)
    }

    fn lock_variant(&self, handle: Variant, start: Variant, end: Variant) -> HalResult<Variant> {
        self.inner.fs().lock_variant(handle, start, end)
    }

    fn unlock_variant(&self, handle: Variant, start: Variant, end: Variant) -> HalResult<Variant> {
        self.inner.fs().unlock_variant(handle, start, end)
    }
}

impl ProcessEnvHal for PolicyHost {
    fn command_variant(&self) -> HalResult<Variant> {
        self.check(Capability::Env, "command", "Command".to_string())?;
        self.inner.process().command_variant()
    }

    fn get_setting_variant(
        &self,
        appname: Variant,
        section: Variant,
        key: Variant,
        default: Variant,
    ) -> HalResult<Variant> {
        self.check(
            Capability::Settings,
            "get_setting",
            settings_detail(&[&appname, &section, &key]),
        )?;
        self.inner
            .process()
            .get_setting_variant(appname, section, key, default)
    }

    fn get_all_settings_variant(&self, appname: Variant, section: Variant) -> HalResult<Variant> {
        self.check(
            Capability::Settings,
            "get_all_settings",
            settings_detail(&[&appname, &section]),
        )?;
        self.inner
            .process()
            .get_all_settings_variant(appname, section)
    }

    fn save_setting_variant(
        &self,
        appname: Variant,
        section: Variant,
        key: Variant,
        setting: Variant,
    ) -> HalResult<Variant> {
        self.check(
            Capability::Settings,
            "save_setting",
            settings_detail(&[&appname, &section, &key]),
        )?;
        self.inner
            .process()
            .save_setting_variant(appname, section, key, setting)
    }

    fn delete_setting_variant(
        &self,
        appname: Variant,
        section: Variant,
        key: Variant,
    ) -> HalResult<Variant> {
        self.check(
            Capability::Settings,
            "delete_setting",
            settings_detail(&[&appname, &section, &key]),
        )?;
        self.inner
            .process()
            .delete_setting_variant(appname, section, key)
    }

    fn shell_variant(&self, command: Variant, window_style: Variant) -> HalResult<Variant> {
        self.check(Capability::Process, "shell", text(&command))?;
        self.inner.process().shell_variant(command, window_style)
    }

    fn environ_variant(&self, key: Variant) -> HalResult<Variant> {
        self.check(Capability::Env, "environ", text(&key))?;
        self.inner.process().environ_variant(key)
    }

    fn dir_variant(&self, path: Variant, attrs: Variant) -> HalResult<Variant> {
        self.check(Capability::FsRead, "dir", text(&path))?;
        self.inner.process().dir_variant(path, attrs)
    }
}

impl PolicyHost {
    /// A dialog whose answer came later is asked for again; its first call was the one checked
    /// and recorded. The next dialog is a new one, also after a host that didn't look whether
    /// this one was repeated.
    fn dialog<T>(
        &self,
        op: &'static str,
        show: impl FnOnce(&dyn UiInteractionHal) -> HalResult<T>,
    ) -> HalResult<T> {
        if !crate::wait::repeated() {
            self.check(Capability::UiDialog, op, String::new())?;
        }
        let answer = show(self.inner.ui());
        crate::wait::take_repeated();
        answer
    }
}

impl UiInteractionHal for PolicyHost {
    fn msg_box(&self, call: MsgBoxCall) -> HalResult<Variant> {
        self.dialog("msg_box", |ui| ui.msg_box(call))
    }

    fn input_box(&self, call: InputBoxCall) -> HalResult<Variant> {
        self.dialog("input_box", |ui| ui.input_box(call))
    }

    fn msg_box_variant(&self, prompt: Variant, style: Variant) -> HalResult<Variant> {
        self.dialog("msg_box", |ui| ui.msg_box_variant(prompt, style))
    }

    fn input_box_variant(&self, prompt: Variant, default_value: Variant) -> HalResult<Variant> {
        self.dialog("input_box", |ui| {
            ui.input_box_variant(prompt, default_value)
        })
    }

    fn send_keys_variant(&self, keys: Variant, wait: Variant) -> HalResult<Variant> {
        self.check(Capability::UiKeys, "send_keys", String::new())?;
        self.inner.ui().send_keys_variant(keys, wait)
    }

    fn app_activate_variant(&self, title: Variant, wait: Variant) -> HalResult<Variant> {
        self.check(Capability::UiKeys, "app_activate", String::new())?;
        self.inner.ui().app_activate_variant(title, wait)
    }
}

impl DynamicLinkHal for PolicyHost {
    fn bind_descriptor(&self, descriptor: &DynLinkDescriptorView<'_>) -> HalResult<BindingHandle> {
        if is_workbook_memory_move(descriptor) {
            return Err(workbook_memory_move_error(self.profile()));
        }
        self.inner.dynlink().bind_descriptor(descriptor)
    }

    fn invoke_bound_variants(
        &self,
        binding: BindingHandle,
        args: &[Variant],
    ) -> HalResult<(Variant, Vec<Variant>)> {
        self.check(
            Capability::Ffi,
            "invoke_bound_variants",
            "bound-call".to_string(),
        )?;
        self.inner.dynlink().invoke_bound_variants(binding, args)
    }

    fn invoke_descriptor_variants(
        &self,
        descriptor: &DynLinkDescriptorView<'_>,
        args: &[Variant],
    ) -> HalResult<(Variant, Vec<Variant>)> {
        self.check(
            Capability::Ffi,
            "invoke_descriptor_variants",
            declare_detail(descriptor),
        )?;
        if is_workbook_memory_move(descriptor) {
            return Err(workbook_memory_move_error(self.profile()));
        }
        self.inner
            .dynlink()
            .invoke_descriptor_variants(descriptor, args)
    }

    fn invoke_descriptor_arguments(
        &self,
        descriptor: &DynLinkDescriptorView<'_>,
        args: &[RuntimeCallArgument],
    ) -> HalResult<(Variant, Vec<Variant>)> {
        self.check(
            Capability::Ffi,
            "invoke_descriptor_arguments",
            declare_detail(descriptor),
        )?;
        if is_workbook_memory_move(descriptor) {
            return Err(workbook_memory_move_error(self.profile()));
        }
        self.inner
            .dynlink()
            .invoke_descriptor_arguments(descriptor, args)
    }

    fn invoke_declare(
        &self,
        descriptor: &DynLinkDescriptorView<'_>,
        args: &[ComArg<'_>],
    ) -> HalResult<Variant> {
        self.check(
            Capability::Ffi,
            "invoke_declare",
            declare_detail(descriptor),
        )?;
        if is_workbook_memory_move(descriptor) {
            return move_workbook_memory(descriptor, args)
                .ok_or_else(|| workbook_memory_move_error(self.profile()));
        }
        self.inner.dynlink().invoke_declare(descriptor, args)
    }

    fn invoke_symbol_variant(&self, symbol: DynLinkSymbol, arg: &Variant) -> HalResult<Variant> {
        self.check(Capability::Ffi, "invoke_symbol", "symbol-call".to_string())?;
        self.inner.dynlink().invoke_symbol_variant(symbol, arg)
    }

    fn last_dll_error(&self) -> i32 {
        self.inner.dynlink().last_dll_error()
    }
}

fn is_workbook_memory_move(descriptor: &DynLinkDescriptorView<'_>) -> bool {
    descriptor.alias.eq_ignore_ascii_case("RtlMoveMemory")
}

fn workbook_memory_move_error(profile: HalProfileId) -> HalError {
    HalError::adapter_fault(
        profile,
        CapabilityId::DynamicLinking,
        "RtlMoveMemory",
        "RtlMoveMemory requires live ByRef scalar storage and a length within both operands",
    )
    .with_host_error_code(5)
}

fn move_workbook_memory(
    descriptor: &DynLinkDescriptorView<'_>,
    args: &[ComArg<'_>],
) -> Option<Variant> {
    let [destination, source, length] = args else {
        return None;
    };
    if descriptor.param_by_ref != [true, true, false] || descriptor.return_type.is_some() {
        return None;
    }
    let ComArgValue::Value(length) = length.value else {
        return None;
    };
    let length = length
        .as_i64()
        .or_else(|| length.as_i32().map(i64::from))
        .or_else(|| length.as_i16().map(i64::from))
        .and_then(|length| usize::try_from(length).ok())?;
    let destination = workbook_scalar_span(destination.value, length)?;
    let source = workbook_scalar_span(source.value, length)?;
    // SAFETY: both references are live until the call returns. Their scalar types contain
    // no owned resources, both spans were checked, and copy permits overlapping storage.
    unsafe { std::ptr::copy(source, destination, length) };
    Some(Variant::empty())
}

fn workbook_scalar_span(value: ComArgValue<'_>, length: usize) -> Option<*mut u8> {
    let ComArgValue::Reference(reference) = value else {
        return None;
    };
    let (vt, address) = reference.byref_target()?;
    let size = match VarType::from_u16(vt)? {
        VarType::Byte => 1,
        VarType::Integer | VarType::Boolean => 2,
        VarType::Long | VarType::Single => 4,
        VarType::LongLong | VarType::Double | VarType::Currency | VarType::Date => 8,
        _ => return None,
    };
    (!address.is_null() && length <= size).then_some(address)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    /// An inner host that records which HAL method reached it.
    struct Recorder {
        calls: RefCell<Vec<&'static str>>,
        null: Arc<dyn HostServices>,
    }
    impl Recorder {
        fn log(&self, name: &'static str) {
            self.calls.borrow_mut().push(name);
        }
    }
    impl HostServices for Recorder {
        fn is_host_class(&self, target: &str) -> bool {
            target.eq_ignore_ascii_case("DnaCalc.Application")
        }

        fn profile(&self) -> HalProfileId {
            self.null.profile()
        }
        fn descriptor(&self) -> HalDescriptor {
            self.null.descriptor()
        }
        fn policy(&self) -> &HostPolicy {
            self.null.policy()
        }
        fn console(&self) -> &dyn ConsoleHal {
            self.null.console()
        }
        fn ui(&self) -> &dyn UiInteractionHal {
            self
        }
        fn events(&self) -> &dyn EventPumpHal {
            self.null.events()
        }
        fn fs(&self) -> &dyn FileSystemHal {
            self
        }
        fn process(&self) -> &dyn ProcessEnvHal {
            self
        }
        fn com(&self) -> &dyn ComHal {
            self.null.com()
        }
        fn time_locale(&self) -> &dyn TimeLocaleHal {
            self.null.time_locale()
        }
        fn dynlink(&self) -> &dyn DynamicLinkHal {
            self
        }
        fn diag(&self) -> &dyn DiagnosticsHal {
            self.null.diag()
        }
    }

    impl FileSystemHal for Recorder {
        fn open_variant(&self, _path: Variant, _mode: Variant) -> HalResult<Variant> {
            self.log("open_variant");
            Ok(Variant::from_i32(7))
        }
        fn open_with_record_len(
            &self,
            _path: Variant,
            _mode: Variant,
            _record_len: Variant,
        ) -> HalResult<Variant> {
            self.log("open_with_record_len");
            Ok(Variant::from_i32(7))
        }
        fn close_variant(&self, _handle: Variant) -> HalResult<Variant> {
            self.log("close_variant");
            Ok(Variant::from_i32(7))
        }
        fn kill_variant(&self, _path: Variant) -> HalResult<Variant> {
            self.log("kill_variant");
            Ok(Variant::from_i32(7))
        }
        fn mkdir_variant(&self, _path: Variant) -> HalResult<Variant> {
            self.log("mkdir_variant");
            Ok(Variant::from_i32(7))
        }
        fn rmdir_variant(&self, _path: Variant) -> HalResult<Variant> {
            self.log("rmdir_variant");
            Ok(Variant::from_i32(7))
        }
        fn cur_dir_variant(&self, _drive: Variant) -> HalResult<Variant> {
            self.log("cur_dir_variant");
            Ok(Variant::from_i32(7))
        }
        fn ch_dir_variant(&self, _path: Variant) -> HalResult<Variant> {
            self.log("ch_dir_variant");
            Ok(Variant::from_i32(7))
        }
        fn file_len_variant(&self, _path: Variant) -> HalResult<Variant> {
            self.log("file_len_variant");
            Ok(Variant::from_i32(7))
        }
        fn file_copy_variant(&self, _source: Variant, _dest: Variant) -> HalResult<Variant> {
            self.log("file_copy_variant");
            Ok(Variant::from_i32(7))
        }
        fn get_attr_variant(&self, _path: Variant) -> HalResult<Variant> {
            self.log("get_attr_variant");
            Ok(Variant::from_i32(7))
        }
        fn set_attr_variant(&self, _path: Variant, _attributes: Variant) -> HalResult<Variant> {
            self.log("set_attr_variant");
            Ok(Variant::from_i32(7))
        }
        fn ch_drive_variant(&self, _drive: Variant) -> HalResult<Variant> {
            self.log("ch_drive_variant");
            Ok(Variant::from_i32(7))
        }
        fn file_date_time_variant(&self, _path: Variant) -> HalResult<Variant> {
            self.log("file_date_time_variant");
            Ok(Variant::from_i32(7))
        }
        fn seek_variant(&self, _handle: Variant, _position: Variant) -> HalResult<Variant> {
            self.log("seek_variant");
            Ok(Variant::from_i32(7))
        }
        fn eof_variant(&self, _handle: Variant) -> HalResult<Variant> {
            self.log("eof_variant");
            Ok(Variant::from_i32(7))
        }
        fn lof_variant(&self, _handle: Variant) -> HalResult<Variant> {
            self.log("lof_variant");
            Ok(Variant::from_i32(7))
        }
        fn free_file_variant(&self, _range_selector: Variant) -> HalResult<Variant> {
            self.log("free_file_variant");
            Ok(Variant::from_i32(7))
        }
        fn read_bytes_variant(&self, _handle: Variant, _count: Variant) -> HalResult<Variant> {
            self.log("read_bytes_variant");
            Ok(Variant::from_i32(7))
        }
        fn input_chars_variant(&self, _handle: Variant, _count: Variant) -> HalResult<Variant> {
            self.log("input_chars_variant");
            Ok(Variant::from_i32(7))
        }
        fn write_bytes_variant(&self, _handle: Variant, _data: Variant) -> HalResult<Variant> {
            self.log("write_bytes_variant");
            Ok(Variant::from_i32(7))
        }
        fn print_line_variant(&self, _handle: Variant, _data: Variant) -> HalResult<Variant> {
            self.log("print_line_variant");
            Ok(Variant::from_i32(7))
        }
        fn print_column_variant(&self, _handle: Variant) -> HalResult<Variant> {
            self.log("print_column_variant");
            Ok(Variant::from_i32(7))
        }
        fn print_width_variant(&self, _handle: Variant) -> HalResult<Variant> {
            self.log("print_width_variant");
            Ok(Variant::from_i32(7))
        }
        fn input_fields_variant(&self, _handle: Variant, _count: Variant) -> HalResult<Variant> {
            self.log("input_fields_variant");
            Ok(Variant::from_i32(7))
        }
        fn line_input_variant(&self, _handle: Variant) -> HalResult<Variant> {
            self.log("line_input_variant");
            Ok(Variant::from_i32(7))
        }
        fn loc_variant(&self, _handle: Variant) -> HalResult<Variant> {
            self.log("loc_variant");
            Ok(Variant::from_i32(7))
        }
        fn put_record_variant(
            &self,
            _handle: Variant,
            _position: Variant,
            _value: Variant,
            _fixed: Variant,
        ) -> HalResult<Variant> {
            self.log("put_record_variant");
            Ok(Variant::from_i32(7))
        }
        fn get_record_variant(
            &self,
            _handle: Variant,
            _position: Variant,
            _vtype: Variant,
            _str_len: Variant,
        ) -> HalResult<Variant> {
            self.log("get_record_variant");
            Ok(Variant::from_i32(7))
        }
        fn width_variant(&self, _handle: Variant, _width: Variant) -> HalResult<Variant> {
            self.log("width_variant");
            Ok(Variant::from_i32(7))
        }
        fn name_variant(&self, _old_path: Variant, _new_path: Variant) -> HalResult<Variant> {
            self.log("name_variant");
            Ok(Variant::from_i32(7))
        }
        fn lock_variant(
            &self,
            _handle: Variant,
            _start: Variant,
            _end: Variant,
        ) -> HalResult<Variant> {
            self.log("lock_variant");
            Ok(Variant::from_i32(7))
        }
        fn unlock_variant(
            &self,
            _handle: Variant,
            _start: Variant,
            _end: Variant,
        ) -> HalResult<Variant> {
            self.log("unlock_variant");
            Ok(Variant::from_i32(7))
        }
    }
    impl ProcessEnvHal for Recorder {
        fn command_variant(&self) -> HalResult<Variant> {
            self.log("command_variant");
            Ok(Variant::from_i32(7))
        }
        fn get_setting_variant(
            &self,
            _appname: Variant,
            _section: Variant,
            _key: Variant,
            _default: Variant,
        ) -> HalResult<Variant> {
            self.log("get_setting_variant");
            Ok(Variant::from_i32(7))
        }
        fn get_all_settings_variant(
            &self,
            _appname: Variant,
            _section: Variant,
        ) -> HalResult<Variant> {
            self.log("get_all_settings_variant");
            Ok(Variant::from_i32(7))
        }
        fn save_setting_variant(
            &self,
            _appname: Variant,
            _section: Variant,
            _key: Variant,
            _setting: Variant,
        ) -> HalResult<Variant> {
            self.log("save_setting_variant");
            Ok(Variant::from_i32(7))
        }
        fn delete_setting_variant(
            &self,
            _appname: Variant,
            _section: Variant,
            _key: Variant,
        ) -> HalResult<Variant> {
            self.log("delete_setting_variant");
            Ok(Variant::from_i32(7))
        }
        fn shell_variant(&self, _command: Variant, _window_style: Variant) -> HalResult<Variant> {
            self.log("shell_variant");
            Ok(Variant::from_i32(7))
        }
        fn environ_variant(&self, _key: Variant) -> HalResult<Variant> {
            self.log("environ_variant");
            Ok(Variant::from_i32(7))
        }
        fn dir_variant(&self, _path: Variant, _attrs: Variant) -> HalResult<Variant> {
            self.log("dir_variant");
            Ok(Variant::from_i32(7))
        }
    }
    impl UiInteractionHal for Recorder {
        fn msg_box_variant(&self, _prompt: Variant, _style: Variant) -> HalResult<Variant> {
            self.log("msg_box_variant");
            Ok(Variant::from_i32(7))
        }
        fn input_box_variant(
            &self,
            _prompt: Variant,
            _default_value: Variant,
        ) -> HalResult<Variant> {
            self.log("input_box_variant");
            Ok(Variant::from_i32(7))
        }
        fn send_keys_variant(&self, _keys: Variant, _wait: Variant) -> HalResult<Variant> {
            self.log("send_keys_variant");
            Ok(Variant::from_i32(7))
        }
        fn app_activate_variant(&self, _title: Variant, _wait: Variant) -> HalResult<Variant> {
            self.log("app_activate_variant");
            Ok(Variant::from_i32(7))
        }
    }
    impl DynamicLinkHal for Recorder {
        fn bind_descriptor(
            &self,
            _descriptor: &DynLinkDescriptorView<'_>,
        ) -> HalResult<BindingHandle> {
            self.log("bind_descriptor");
            Ok(BindingHandle::from(1))
        }
        fn invoke_bound_variants(
            &self,
            _binding: BindingHandle,
            _args: &[Variant],
        ) -> HalResult<(Variant, Vec<Variant>)> {
            self.log("invoke_bound_variants");
            Ok((Variant::from_i32(7), Vec::new()))
        }
        fn invoke_descriptor_variants(
            &self,
            _descriptor: &DynLinkDescriptorView<'_>,
            _args: &[Variant],
        ) -> HalResult<(Variant, Vec<Variant>)> {
            self.log("invoke_descriptor_variants");
            Ok((Variant::from_i32(7), Vec::new()))
        }
        fn invoke_descriptor_arguments(
            &self,
            _descriptor: &DynLinkDescriptorView<'_>,
            _args: &[RuntimeCallArgument],
        ) -> HalResult<(Variant, Vec<Variant>)> {
            self.log("invoke_descriptor_arguments");
            Ok((Variant::from_i32(7), Vec::new()))
        }
        fn invoke_declare(
            &self,
            _descriptor: &DynLinkDescriptorView<'_>,
            _args: &[calcvba_com::call::ComArg<'_>],
        ) -> HalResult<Variant> {
            self.log("invoke_declare");
            Ok(Variant::from_i32(7))
        }
        fn invoke_symbol_variant(
            &self,
            _symbol: DynLinkSymbol,
            _arg: &Variant,
        ) -> HalResult<Variant> {
            self.log("invoke_symbol_variant");
            Ok(Variant::from_i32(7))
        }
        fn last_dll_error(&self) -> i32 {
            self.log("last_dll_error");
            42
        }
    }

    fn v() -> Variant {
        Variant::from_string("x")
    }

    fn view() -> DynLinkDescriptorView<'static> {
        DynLinkDescriptorView {
            descriptor_id: 1,
            declared_name: "F",
            library: "lib",
            alias: "F",
            ordinal_alias: false,
            symbol: 1.into(),
            marshal_lane: "m1-native-ffi",
            calling_convention: "platform-default",
            selection_policy: "case-insensitive-canonical",
            param_count: 0,
            param_types: &[],
            param_by_ref: &[],
            return_type: None,
            return_record_layout: None,
        }
    }

    #[expect(clippy::arc_with_non_send_sync, reason = "test host; single-threaded")]
    fn recorder() -> Arc<Recorder> {
        Arc::new(Recorder {
            calls: RefCell::new(Vec::new()),
            null: crate::adapters::null::NullHostServices::boxed(HostPolicy::default()),
        })
    }

    #[test]
    fn workbook_memory_copy_refuses_unissued_addresses_before_native_dispatch() {
        let inner = recorder();
        let host = PolicyHost::full(inner.clone());
        let param_types = ["LongPtr".into(), "LongPtr".into(), "LongPtr".into()];
        let descriptor = DynLinkDescriptorView {
            library: "kernel32",
            alias: "rtlmovememory",
            param_count: 3,
            param_types: &param_types,
            param_by_ref: &[false; 3],
            ..view()
        };
        let released = {
            let value = Box::new(0_i32);
            Variant::from_i64((&raw const *value).addr() as i64)
        };
        let length = Variant::from_i64(4);
        for address in [Variant::from_i64(123), released] {
            assert!(
                host.dynlink()
                    .invoke_declare(
                        &descriptor,
                        &[
                            ComArg::value(&address),
                            ComArg::value(&address),
                            ComArg::value(&length),
                        ],
                    )
                    .is_err()
            );
        }
        assert!(host.dynlink().bind_descriptor(&descriptor).is_err());
        assert!(
            host.dynlink()
                .invoke_descriptor_variants(&descriptor, &[])
                .is_err()
        );
        assert!(
            host.dynlink()
                .invoke_descriptor_arguments(&descriptor, &[])
                .is_err()
        );
        assert!(inner.calls.borrow().is_empty());
    }

    #[test]
    fn workbook_memory_copy_checks_live_scalar_bounds_before_copying() {
        let inner = recorder();
        let host = PolicyHost::full(inner.clone());
        let param_types = ["Any".into(), "Any".into(), "LongPtr".into()];
        let descriptor = DynLinkDescriptorView {
            library: "kernel32",
            alias: "RtlMoveMemory",
            param_count: 3,
            param_types: &param_types,
            param_by_ref: &[true, true, false],
            ..view()
        };
        let mut destination = 0_i32;
        let mut source = 42_i32;
        // SAFETY: both scalar slots live through both calls and match VT_I4.
        let (destination_ref, source_ref) = unsafe {
            (
                Variant::by_ref(VarType::Long as u16, (&raw mut destination).cast()),
                Variant::by_ref(VarType::Long as u16, (&raw mut source).cast()),
            )
        };
        let copy = |length| {
            host.dynlink().invoke_declare(
                &descriptor,
                &[
                    ComArg::reference(&destination_ref),
                    ComArg::reference(&source_ref),
                    ComArg::value(&Variant::from_i64(length)),
                ],
            )
        };
        assert!(copy(5).is_err());
        assert_eq!(destination, 0);
        assert!(copy(4).is_ok());
        assert_eq!(destination, 42);
        assert!(inner.calls.borrow().is_empty());
    }

    type Call = Box<dyn Fn(&dyn HostServices) -> bool>;

    /// Every method of the four wrapped facets as `(name, is_gated, call)`; the wrapper
    /// must forward each to the inner host, and deny the gated ones in Safe mode.
    fn all_calls() -> Vec<(&'static str, bool, Call)> {
        vec![
            (
                "open_variant",
                true,
                Box::new(|host| host.fs().open_variant(v(), v()).is_ok()),
            ),
            (
                "open_with_record_len",
                true,
                Box::new(|host| host.fs().open_with_record_len(v(), v(), v()).is_ok()),
            ),
            (
                "close_variant",
                false,
                Box::new(|host| host.fs().close_variant(v()).is_ok()),
            ),
            (
                "kill_variant",
                true,
                Box::new(|host| host.fs().kill_variant(v()).is_ok()),
            ),
            (
                "mkdir_variant",
                true,
                Box::new(|host| host.fs().mkdir_variant(v()).is_ok()),
            ),
            (
                "rmdir_variant",
                true,
                Box::new(|host| host.fs().rmdir_variant(v()).is_ok()),
            ),
            (
                "cur_dir_variant",
                true,
                Box::new(|host| host.fs().cur_dir_variant(v()).is_ok()),
            ),
            (
                "ch_dir_variant",
                true,
                Box::new(|host| host.fs().ch_dir_variant(v()).is_ok()),
            ),
            (
                "file_len_variant",
                true,
                Box::new(|host| host.fs().file_len_variant(v()).is_ok()),
            ),
            (
                "file_copy_variant",
                true,
                Box::new(|host| host.fs().file_copy_variant(v(), v()).is_ok()),
            ),
            (
                "get_attr_variant",
                true,
                Box::new(|host| host.fs().get_attr_variant(v()).is_ok()),
            ),
            (
                "set_attr_variant",
                true,
                Box::new(|host| host.fs().set_attr_variant(v(), v()).is_ok()),
            ),
            (
                "ch_drive_variant",
                true,
                Box::new(|host| host.fs().ch_drive_variant(v()).is_ok()),
            ),
            (
                "file_date_time_variant",
                true,
                Box::new(|host| host.fs().file_date_time_variant(v()).is_ok()),
            ),
            (
                "seek_variant",
                false,
                Box::new(|host| host.fs().seek_variant(v(), v()).is_ok()),
            ),
            (
                "eof_variant",
                false,
                Box::new(|host| host.fs().eof_variant(v()).is_ok()),
            ),
            (
                "lof_variant",
                false,
                Box::new(|host| host.fs().lof_variant(v()).is_ok()),
            ),
            (
                "free_file_variant",
                false,
                Box::new(|host| host.fs().free_file_variant(v()).is_ok()),
            ),
            (
                "read_bytes_variant",
                false,
                Box::new(|host| host.fs().read_bytes_variant(v(), v()).is_ok()),
            ),
            (
                "input_chars_variant",
                false,
                Box::new(|host| host.fs().input_chars_variant(v(), v()).is_ok()),
            ),
            (
                "write_bytes_variant",
                false,
                Box::new(|host| host.fs().write_bytes_variant(v(), v()).is_ok()),
            ),
            (
                "print_line_variant",
                false,
                Box::new(|host| host.fs().print_line_variant(v(), v()).is_ok()),
            ),
            (
                "print_column_variant",
                false,
                Box::new(|host| host.fs().print_column_variant(v()).is_ok()),
            ),
            (
                "print_width_variant",
                false,
                Box::new(|host| host.fs().print_width_variant(v()).is_ok()),
            ),
            (
                "input_fields_variant",
                false,
                Box::new(|host| host.fs().input_fields_variant(v(), v()).is_ok()),
            ),
            (
                "line_input_variant",
                false,
                Box::new(|host| host.fs().line_input_variant(v()).is_ok()),
            ),
            (
                "loc_variant",
                false,
                Box::new(|host| host.fs().loc_variant(v()).is_ok()),
            ),
            (
                "put_record_variant",
                false,
                Box::new(|host| host.fs().put_record_variant(v(), v(), v(), v()).is_ok()),
            ),
            (
                "get_record_variant",
                false,
                Box::new(|host| host.fs().get_record_variant(v(), v(), v(), v()).is_ok()),
            ),
            (
                "width_variant",
                false,
                Box::new(|host| host.fs().width_variant(v(), v()).is_ok()),
            ),
            (
                "name_variant",
                true,
                Box::new(|host| host.fs().name_variant(v(), v()).is_ok()),
            ),
            (
                "lock_variant",
                false,
                Box::new(|host| host.fs().lock_variant(v(), v(), v()).is_ok()),
            ),
            (
                "unlock_variant",
                false,
                Box::new(|host| host.fs().unlock_variant(v(), v(), v()).is_ok()),
            ),
            (
                "command_variant",
                true,
                Box::new(|host| host.process().command_variant().is_ok()),
            ),
            (
                "get_setting_variant",
                true,
                Box::new(|host| {
                    host.process()
                        .get_setting_variant(v(), v(), v(), v())
                        .is_ok()
                }),
            ),
            (
                "get_all_settings_variant",
                true,
                Box::new(|host| host.process().get_all_settings_variant(v(), v()).is_ok()),
            ),
            (
                "save_setting_variant",
                true,
                Box::new(|host| {
                    host.process()
                        .save_setting_variant(v(), v(), v(), v())
                        .is_ok()
                }),
            ),
            (
                "delete_setting_variant",
                true,
                Box::new(|host| host.process().delete_setting_variant(v(), v(), v()).is_ok()),
            ),
            (
                "shell_variant",
                true,
                Box::new(|host| host.process().shell_variant(v(), v()).is_ok()),
            ),
            (
                "environ_variant",
                true,
                Box::new(|host| host.process().environ_variant(v()).is_ok()),
            ),
            (
                "dir_variant",
                true,
                Box::new(|host| host.process().dir_variant(v(), v()).is_ok()),
            ),
            (
                "msg_box_variant",
                false,
                Box::new(|host| host.ui().msg_box_variant(v(), v()).is_ok()),
            ),
            (
                "input_box_variant",
                false,
                Box::new(|host| host.ui().input_box_variant(v(), v()).is_ok()),
            ),
            (
                "send_keys_variant",
                true,
                Box::new(|host| host.ui().send_keys_variant(v(), v()).is_ok()),
            ),
            (
                "app_activate_variant",
                true,
                Box::new(|host| host.ui().app_activate_variant(v(), v()).is_ok()),
            ),
            (
                "bind_descriptor",
                false,
                Box::new(|host| host.dynlink().bind_descriptor(&view()).is_ok()),
            ),
            (
                "invoke_bound_variants",
                true,
                Box::new(|host| {
                    host.dynlink()
                        .invoke_bound_variants(BindingHandle::from(1), &[])
                        .is_ok()
                }),
            ),
            (
                "invoke_descriptor_variants",
                true,
                Box::new(|host| {
                    host.dynlink()
                        .invoke_descriptor_variants(&view(), &[])
                        .is_ok()
                }),
            ),
            (
                "invoke_descriptor_arguments",
                true,
                Box::new(|host| {
                    host.dynlink()
                        .invoke_descriptor_arguments(&view(), &[])
                        .is_ok()
                }),
            ),
            (
                "invoke_declare",
                true,
                Box::new(|host| host.dynlink().invoke_declare(&view(), &[]).is_ok()),
            ),
            (
                "invoke_symbol_variant",
                true,
                Box::new(|host| {
                    host.dynlink()
                        .invoke_symbol_variant(DynLinkSymbol::from(1), &v())
                        .is_ok()
                }),
            ),
            (
                "last_dll_error",
                false,
                Box::new(|host| {
                    let _ = host.dynlink().last_dll_error();
                    true
                }),
            ),
        ]
    }

    #[test]
    fn full_mode_forwards_every_method_to_the_inner_host() {
        for (name, _, call) in all_calls() {
            let inner = recorder();
            let host = PolicyHost::full(inner.clone());
            assert!(call(&host), "{name} failed through the wrapper");
            assert_eq!(
                inner.calls.borrow().as_slice(),
                [name],
                "{name} did not reach the inner host"
            );
        }
    }

    #[test]
    fn safe_mode_denies_gated_methods_and_forwards_the_rest() {
        for (name, gated, call) in all_calls() {
            let inner = recorder();
            let host = PolicyHost::safe(inner.clone());
            let ok = call(&host);
            if gated {
                assert!(!ok, "{name} should be denied in Safe mode");
                assert!(
                    inner.calls.borrow().is_empty(),
                    "{name} reached the inner host"
                );
                assert_eq!(host.audit().drain().denied, 1, "{name}");
            } else {
                assert!(ok, "{name} should pass through in Safe mode");
                assert_eq!(inner.calls.borrow().as_slice(), [name]);
                let audit = host.audit().drain();
                let expected = u64::from(matches!(name, "msg_box_variant" | "input_box_variant"));
                assert_eq!(audit.total, expected, "{name}");
            }
        }
    }

    #[test]
    fn safe_dialogs_pass_through_and_are_audited() {
        let inner = recorder();
        let host = PolicyHost::safe(inner.clone());
        assert!(host.ui().msg_box_variant(v(), v()).is_ok());
        assert!(host.ui().input_box_variant(v(), v()).is_ok());
        assert_eq!(
            inner.calls.borrow().as_slice(),
            ["msg_box_variant", "input_box_variant"]
        );
        let audit = host.audit().drain();
        assert_eq!(audit.total, 2);
        assert_eq!(audit.denied, 0);
        assert_eq!(
            audit
                .records
                .iter()
                .map(|row| row.capability.name())
                .collect::<Vec<_>>(),
            ["ui.dialog", "ui.dialog"]
        );
        for name in ["ui.dialog", "ui.filedialog", "clipboard", "print"] {
            let capability = Capability::from_name(name).unwrap();
            assert!(!host.denied_capabilities().contains(capability));
        }
    }

    #[test]
    fn com_activation_is_gated_and_audited() {
        let inner = recorder();
        let safe = PolicyHost::safe(inner.clone());
        let err = safe
            .authorize_com_activation("create_object", "Scripting.Dictionary")
            .expect_err("denied");
        assert_eq!(err.host_error_code, Some(429));
        assert_eq!(err.message, "ActiveX component can't create object");
        let full = PolicyHost::full(inner);
        full.authorize_com_activation("get_object", "Excel.Application")
            .expect("allowed");
        let snapshot = full.audit().drain();
        assert_eq!(snapshot.records.len(), 1);
        assert_eq!(snapshot.records[0].detail, "Excel.Application");
        assert_eq!(snapshot.records[0].decision, Decision::Allowed);
    }

    #[test]
    fn embedder_classes_pass_unlogged() {
        let host = PolicyHost::safe(recorder());
        for operation in ["create_object", "app_object"] {
            host.authorize_com_activation(operation, "DnaCalc.Application")
                .expect("host class");
            assert_eq!(host.audit().drain().total, 0);
            assert!(
                host.authorize_com_activation(operation, "Scripting.Dictionary")
                    .is_err()
            );
            assert_eq!(host.audit().drain().denied, 1);
        }
    }

    #[test]
    fn getobject_and_unregistered_prefix_classes_are_never_exempt() {
        let host = PolicyHost::safe(recorder());
        for (op, target) in [
            ("get_object", "DnaCalc.Application"),
            ("get_object", "dnacalc.application"),
            ("get_object", "DNACALC.Application"),
            ("create_object", "DnaCalc.Attacker"),
            ("app_object", "DnaCalc.Attacker"),
        ] {
            assert!(
                host.authorize_com_activation(op, target).is_err(),
                "{op}: {target}"
            );
        }
    }

    /// The first dialog is the parked one made again, which was recorded before it parked. The
    /// host doesn't look at that, and the second dialog is recorded.
    #[test]
    fn only_the_repeated_dialog_is_not_recorded_again() {
        let host = PolicyHost::safe(crate::adapters::null::NullHostServices::boxed(
            HostPolicy::default(),
        ));
        let _scope = crate::wait::scope(true);
        crate::wait::repeat();
        for _ in 0..2 {
            let _ = host
                .ui()
                .msg_box_variant(Variant::from_i32(1), Variant::from_i32(0));
        }
        assert_eq!(host.audit().drain().total, 1);
    }

    #[test]
    fn a_parked_run_keeps_the_policy_that_an_outer_run_entered_too() {
        let host = PolicyHost::safe(crate::adapters::null::NullHostServices::boxed(
            HostPolicy::default(),
        ));
        let record = || {
            let denied = authorize_host_operation(Capability::FsRead, "open", "x").is_err();
            (denied, host.audit().drain().total)
        };
        let outer = host.enter_policy();
        let depth = PolicyDepth::here();
        let inner = host.enter_policy();
        assert_eq!(record(), (true, 1));
        let parked = depth.detach();
        drop(outer);
        assert_eq!(record(), (false, 0));
        parked.attach();
        assert_eq!(record(), (true, 1));
        drop(inner);
        assert_eq!(record(), (false, 0));
    }

    #[test]
    fn safe_policy_covers_foreign_dispatch_and_compiler_type_libraries() {
        let host = PolicyHost::safe(recorder());
        {
            let _scope = host.enter_com_policy();
            assert!(calcvba_com::authorize_native_com("com.dispatch", "foreign object").is_err());
            assert!(
                calcvba_com::authorize_native_com("typelib.load", "\\\\server\\share\\evil.dll")
                    .is_err()
            );
            let full = PolicyHost::full(recorder());
            let _nested = full.enter_com_policy();
            assert!(calcvba_com::authorize_native_com("com.dispatch", "foreign object").is_err());
        }
        let snapshot = host.audit().drain();
        assert_eq!(snapshot.denied, 3);
        assert!(snapshot.denied_set().contains(Capability::ComActivate));
        assert!(calcvba_com::authorize_native_com("com.dispatch", "restored").is_ok());
    }

    #[test]
    fn audit_saturation_retains_every_capability_and_denial() {
        let audit = AuditHandle::default();
        for i in 0..MAX_KEYS {
            audit.record(
                Capability::FsRead,
                "read",
                i.to_string(),
                Decision::Allowed,
                None,
            );
        }
        audit.record(
            Capability::Process,
            "shell",
            "blocked".into(),
            Decision::Denied,
            Some(70),
        );
        let snapshot = audit.drain();
        assert!(snapshot.requested().contains(Capability::Process));
        assert!(snapshot.denied_set().contains(Capability::Process));
        assert_eq!(snapshot.total, MAX_KEYS as u64 + 1);
        assert!(audit.drain().requested().is_empty());
    }

    /// dc-63dlo: the host answers for its own objects and explains their errors itself, so such an
    /// error, however often VBA catches one, does not hide why an outside object failed.
    #[test]
    fn a_host_objects_error_does_not_replace_the_last_outside_failure() {
        use crate::outside::{OutsideError, OutsideRequest, route::Decider, route::Route};
        let failed = |class: &str, route, decided_by| OutsideCall {
            seq: 0,
            request: OutsideRequest::Call,
            class: Some(class.into()),
            member: None,
            kind: None,
            binding: None,
            arguments: Vec::new(),
            route: Some(route),
            decided_by,
            server: None,
            error: Some(OutsideError {
                number: 1004,
                description: String::new(),
            }),
            detail: None,
            location: None,
        };
        let audit = AuditHandle::default();
        audit.record_calls(CallRecording::All);
        audit.push_call(failed("Host.Thing", Route::HostObject, Decider::Host));
        assert_eq!(audit.last_failure(), None);
        audit.push_call(failed("Outside.Thing", Route::Dispatch, Decider::Server));
        audit.push_call(failed("Host.Thing", Route::HostObject, Decider::Host));
        let kept = audit.last_failure().and_then(|call| call.class);
        assert_eq!(kept.as_deref(), Some("Outside.Thing"));
        assert_eq!(
            audit.drain().calls.len(),
            3,
            "asked for, every request is kept"
        );
    }

    #[test]
    fn audit_log_is_bounded_with_exact_counts() {
        let host = PolicyHost::safe(recorder());
        let p = Variant::from_string("C:/x");
        for _ in 0..(MAX_RECORDS * 3) {
            let _ = host.fs().kill_variant(p.clone());
        }
        for i in 0..(MAX_KEYS + 5) {
            let _ = host
                .fs()
                .kill_variant(Variant::from_string(format!("p{i}").as_str()));
        }
        let long = "a".repeat(DETAIL_MAX * 2);
        let _ = host.fs().kill_variant(Variant::from_string(long.as_str()));
        let handle = host.audit();
        let snapshot = handle.drain();
        assert_eq!(snapshot.records.len(), MAX_RECORDS);
        assert!(snapshot.dropped_records > 0);
        assert_eq!(snapshot.total, (MAX_RECORDS * 3 + MAX_KEYS + 5 + 1) as u64);
        assert_eq!(snapshot.counts.len(), MAX_KEYS);
        assert!(snapshot.dropped_keys > 0);
        let kept = snapshot
            .counts
            .iter()
            .find(|c| c.detail == "C:/x")
            .expect("exact count");
        assert_eq!(kept.denied, (MAX_RECORDS * 3) as u64);
        assert!(
            snapshot
                .records
                .iter()
                .all(|r| r.detail.chars().count() <= DETAIL_MAX)
        );
        assert_eq!(handle.drain().total, 0, "drain resets the window");
        assert!(handle.denials_ever() > 0);
    }
}
