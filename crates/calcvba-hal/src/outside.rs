//! The record of a program's requests about objects outside its project: making one, getting a
//! running one, calling it, enumerating it and listening to its events.
//!
//! Each request leaves one [`OutsideCall`] in the host's audit log
//! ([`HostServices::audit_log`]): what was asked and how the source bound it, the route it took,
//! who decided the outcome, what the COM server answered and the VBA error the program saw. The
//! shared runtime helpers make every request through [`request`], so VM3 and the JIT leave the
//! same record. The log keeps the last failure always and the other requests only when asked
//! ([`crate::AuditHandle::record_calls`]); argument values can hold private data and are kept
//! only with [`CallRecording::AllWithValues`].
use calcvba_com::call::{ComArg, ComArgValue, ComCallKind, ComFault};
use calcvba_com::route::{Decider, Notes, Route, ServerAnswer};
use calcvba_runtime::vba_error::{default_error_message, error_description};
use calcvba_runtime::{Variant, variant_to_vba_string};

use crate::capability::{AuditHandle, truncate};
use crate::error::{HalError, HalErrorKind};
use crate::traits::HostServices;

pub use calcvba_com::route;

/// Which requests a log keeps beside the last one that failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CallRecording {
    /// None.
    #[default]
    LastFailure,
    /// The most recent ones, without argument values.
    All,
    /// The most recent ones, with argument values and the paths `GetObject` is given.
    AllWithValues,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutsideRequest {
    /// `New`, `As New` or `CreateObject`.
    Create,
    /// `GetObject`.
    Get,
    /// A library's application object, behind an unqualified member.
    ApplicationObject,
    /// A method or property.
    Call,
    /// `For Each`: making the enumerator, or asking it for an item.
    Enumerate,
    /// `WithEvents`.
    Subscribe,
}

/// How the source bound a request: early through a type library, or late by name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceBinding {
    Early,
    Late,
}

/// The statement that made a request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceLocation {
    pub module: String,
    /// The 1-based line of the module's source.
    pub line: u32,
}

/// The shape of one argument, in source order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutsideArgument {
    pub name: Option<String>,
    /// The value's `VARTYPE`; for a ByRef argument, `VT_BYREF` and its target's. `None` when the
    /// argument was left out.
    pub vartype: Option<u16>,
    /// Only with [`CallRecording::AllWithValues`].
    pub value: Option<String>,
}

/// The VBA error a failed request raised.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutsideError {
    pub number: i32,
    pub description: String,
}

/// One request about an object outside the project.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutsideCall {
    pub seq: u64,
    pub request: OutsideRequest,
    /// The class or interface: as the source or its type library names it, otherwise the name the
    /// object gives.
    pub class: Option<String>,
    pub member: Option<String>,
    pub kind: Option<ComCallKind>,
    /// `None` for `For Each`, which has one form.
    pub binding: Option<SourceBinding>,
    pub arguments: Vec<OutsideArgument>,
    /// `None` when the request was refused before it took a route.
    pub route: Option<Route>,
    pub decided_by: Decider,
    /// What the COM server answered to a request that failed.
    pub server: Option<ServerAnswer>,
    pub error: Option<OutsideError>,
    /// The diagnostic text of whoever refused, beside the text VBA shows.
    pub detail: Option<String>,
    pub location: Option<SourceLocation>,
}

impl std::fmt::Display for OutsideCall {
    /// One line that explains the request, such as `Module1 line 12: CreateObject "DAO.X" (late):
    /// error 429 "ActiveX component can't create object", decided by the COM server, HRESULT
    /// 0x800401F3`.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Some(at) = &self.location {
            write!(f, "{} line {}: ", at.module, at.line)?;
        }
        let class = self.class.as_deref().unwrap_or("an object");
        let member = self.member.as_deref().unwrap_or("the default member");
        match self.request {
            OutsideRequest::Create => write!(f, "create {class}")?,
            OutsideRequest::Get => write!(f, "GetObject {class}")?,
            OutsideRequest::ApplicationObject => write!(f, "application object {class}")?,
            OutsideRequest::Call => write!(f, "{class}.{member}")?,
            OutsideRequest::Enumerate => write!(f, "For Each over {class}")?,
            OutsideRequest::Subscribe => write!(f, "events {class}")?,
        }
        match self.binding {
            Some(SourceBinding::Early) => f.write_str(" (early bound)")?,
            Some(SourceBinding::Late) => f.write_str(" (late bound)")?,
            None => {}
        }
        match &self.error {
            None => f.write_str(": done")?,
            Some(error) => write!(f, ": error {} \"{}\"", error.number, error.description)?,
        }
        match self.route {
            Some(Route::Vtable) => f.write_str(", through the vtable")?,
            Some(Route::Dispatch) => f.write_str(", through IDispatch")?,
            Some(Route::SystemCom) => f.write_str(", through the system's COM")?,
            Some(Route::PortableClass) => f.write_str(", in a portable CalcVBA class")?,
            Some(Route::HostObject) => f.write_str(", in a host object")?,
            None => f.write_str(", before any route")?,
        }
        f.write_str(match self.decided_by {
            Decider::Host => ", decided by the host",
            Decider::Policy => ", decided by the policy",
            Decider::Engine => ", decided by CalcVBA",
            Decider::Server => ", decided by the COM server",
        })?;
        if let Some(server) = &self.server {
            if let Some(hresult) = server.hresult {
                write!(f, ", HRESULT {:#010X}", hresult as u32)?;
            }
            if let Some(text) = &server.description {
                write!(f, ", server text \"{text}\"")?;
            }
        }
        if let Some(detail) = &self.detail {
            write!(f, " [{detail}]")?;
        }
        Ok(())
    }
}

/// What a request asks, as its caller knows it.
#[derive(Debug, Clone, Default)]
pub struct Asked {
    pub class: Option<String>,
    pub member: Option<String>,
    pub kind: Option<ComCallKind>,
    pub binding: Option<SourceBinding>,
    pub arguments: Vec<OutsideArgument>,
    /// A path the request was given: private, so diagnostic text shows it only with argument
    /// values.
    pub path: Option<String>,
    pub location: Option<SourceLocation>,
}

/// A VBA error on its way to the program, as the record needs it.
pub trait Failure {
    fn error(&self) -> OutsideError;
    fn denied_by_policy(&self) -> bool {
        false
    }
    fn detail(&self) -> Option<String> {
        None
    }
    /// A server answer the failure itself carries.
    fn server(&self) -> Option<ServerAnswer> {
        None
    }
}

impl Failure for HalError {
    fn error(&self) -> OutsideError {
        let number = self.host_error_code.unwrap_or(5);
        let given = self
            .host_error_info
            .as_ref()
            .and_then(|info| info.description.as_ref());
        OutsideError {
            number,
            description: match given {
                Some(text) => text.to_string_lossy(),
                None if self.host_error_code.is_some() => {
                    error_description(number, &self.message).to_string()
                }
                None => self.message.clone(),
            },
        }
    }
    fn denied_by_policy(&self) -> bool {
        self.kind == HalErrorKind::PolicyDenied
    }
    fn detail(&self) -> Option<String> {
        Some(self.message.clone())
    }
}

impl Failure for ComFault {
    fn error(&self) -> OutsideError {
        OutsideError {
            number: self.number,
            description: self.description.as_ref().map_or_else(
                || default_error_message(self.number).to_string(),
                calcvba_runtime::Utf16String::to_string_lossy,
            ),
        }
    }
    fn server(&self) -> Option<ServerAnswer> {
        self.hresult.map(|hresult| ServerAnswer {
            hresult: Some(hresult),
            description: self
                .description
                .as_ref()
                .map(calcvba_runtime::Utf16String::to_string_lossy),
            source: self
                .source
                .as_ref()
                .map(calcvba_runtime::Utf16String::to_string_lossy),
        })
    }
}

/// Makes a request and records it in the host's log. `asked` describes it, with argument values
/// when told to; it runs only for a request the log keeps, before the call for one that is
/// recorded whatever its outcome (a ByRef argument then shows what was passed).
pub fn request<T, E: Failure>(
    host: &dyn HostServices,
    request: OutsideRequest,
    asked: impl FnOnce(bool) -> Asked,
    call: impl FnOnce() -> Result<T, E>,
) -> Result<T, E> {
    request_on(host, request, None, asked, call)
}

/// [`request`] about an object the program holds, which names its own class when the source did
/// not.
pub fn request_on<T, E: Failure>(
    host: &dyn HostServices,
    request: OutsideRequest,
    object: Option<&calcvba_runtime::ObjectRef>,
    asked: impl FnOnce(bool) -> Asked,
    call: impl FnOnce() -> Result<T, E>,
) -> Result<T, E> {
    let Some(log) = host.audit_log() else {
        return call();
    };
    let recording = log.call_recording();
    let values = recording == CallRecording::AllWithValues;
    let (before, after) = if recording == CallRecording::LastFailure {
        (None, Some(asked))
    } else {
        (Some(asked(values)), None)
    };
    let (result, notes) = route::collect(call);
    let failure = result.as_ref().err();
    let mut asked = match (before, after) {
        (Some(asked), _) => asked,
        (None, Some(asked)) if failure.is_some() => asked(values),
        _ => return result,
    };
    if asked.class.is_none()
        && !failure.is_some_and(Failure::denied_by_policy)
        && let Some(object) = object
    {
        asked.class = log
            .describing(|| crate::host_objects::type_name(host, object))
            .ok()
            .flatten();
    }
    push(log, request, asked, notes, failure, values);
    result
}

/// Asks a running `For Each` for its next item: only a failure is recorded.
pub fn request_item<T, E: Failure>(
    log: &AuditHandle,
    asked: impl FnOnce() -> Asked,
    call: impl FnOnce() -> Result<T, E>,
) -> Result<T, E> {
    let (result, notes) = route::collect(call);
    if let Err(failure) = &result {
        push(
            log,
            OutsideRequest::Enumerate,
            asked(),
            notes,
            Some(failure),
            log.call_recording() == CallRecording::AllWithValues,
        );
    }
    result
}

fn push<E: Failure>(
    log: &AuditHandle,
    request: OutsideRequest,
    asked: Asked,
    notes: Notes,
    failure: Option<&E>,
    values: bool,
) {
    let error = failure.map(Failure::error);
    let server = failure.and_then(|failure| notes.server.clone().or_else(|| failure.server()));
    let decided_by = decider(
        &notes,
        failure.is_some_and(Failure::denied_by_policy),
        failure.is_some(),
        server.is_some(),
    );
    let mut detail = failure.and_then(Failure::detail);
    if !values && let Some(path) = asked.path.as_deref().filter(|path| !path.is_empty()) {
        detail = detail.map(|text| text.replace(path, "<path>"));
    }
    let detail = detail.filter(|text| {
        error
            .as_ref()
            .is_none_or(|error| error.description != *text)
    });
    log.push_call(OutsideCall {
        seq: 0,
        request,
        class: asked.class.map(truncate),
        member: asked.member.map(truncate),
        kind: asked.kind,
        binding: asked.binding,
        arguments: asked.arguments,
        route: notes.route,
        decided_by,
        server,
        error,
        detail: detail.map(truncate),
        location: asked.location,
    });
}

fn decider(notes: &Notes, denied: bool, failed: bool, server: bool) -> Decider {
    if denied {
        return Decider::Policy;
    }
    if let Some(decider) = notes.decider {
        return decider;
    }
    match notes.route {
        Some(Route::HostObject) => Decider::Host,
        Some(Route::Vtable | Route::Dispatch | Route::SystemCom) if server || !failed => {
            Decider::Server
        }
        _ => Decider::Engine,
    }
}

/// The shapes of a call's arguments, with their values when `values`.
pub fn arguments(args: &[ComArg<'_>], values: bool) -> Vec<OutsideArgument> {
    args.iter()
        .map(|arg| {
            let value = match arg.value {
                ComArgValue::Value(value)
                | ComArgValue::ByValOverride(value)
                | ComArgValue::Reference(value) => Some(value),
                ComArgValue::Missing => None,
            };
            argument(value, arg.name, values)
        })
        .collect()
}

/// The shape of one argument value.
pub fn argument(value: Option<&Variant>, name: Option<&str>, values: bool) -> OutsideArgument {
    OutsideArgument {
        name: name.map(str::to_owned),
        vartype: value.map(|value| match value.byref_target() {
            Some((vartype, _)) => 0x4000 | vartype,
            None => value.raw_vt(),
        }),
        value: value.filter(|_| values).map(|value| {
            // Cloning a reference reads its target.
            let value = value.clone();
            let text = if value.as_object_ref().is_some() || value.as_safearray().is_some() {
                format!("{:?}", value.vtype())
            } else {
                variant_to_vba_string(&value)
                    .map(|text| text.as_str().to_string())
                    .unwrap_or_else(|_| format!("{:?}", value.vtype()))
            };
            truncate(text)
        }),
    }
}
