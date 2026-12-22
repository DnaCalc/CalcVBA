//! The requests a running program makes about objects outside its project, shared by VM3 and the
//! JIT: each goes to the host and leaves its record in the host's log
//! ([`calcvba_hal::outside`]).
use calcvba_bundle::NativeImplId;
use calcvba_com::TypeLibMemberMetadata;
use calcvba_com::call::{
    ComArg, ComCallKind, ComEnumerator, ComEventConnection, ComFault, ComMember,
};
use calcvba_hal::outside::{
    Asked, OutsideRequest, SourceBinding, SourceLocation, arguments, request, request_on,
};
use calcvba_hal::traits::TypeLibMemberInvokeKind;
use calcvba_hal::{AuditHandle, HalResult, HostServices};
use calcvba_ir::{BlockId, CalcProgram, FuncId};
use calcvba_runtime::{ObjectRef, Variant};

use crate::Fault;

/// The code that is running: a block of a function of a loaded program.
#[derive(Clone, Copy)]
pub struct CodeSite<'p> {
    pub program: &'p CalcProgram,
    pub func: FuncId,
    pub block: BlockId,
}

impl CodeSite<'_> {
    /// The source statement whose code this is.
    pub fn location(&self) -> Option<SourceLocation> {
        let (module, line) = self.program.funcs.get(self.func.0)?.lines.at(self.block)?;
        Some(SourceLocation {
            module: module.to_owned(),
            line,
        })
    }

    /// The program's name for the interface that declares `member`.
    fn interface_name(&self, member: &TypeLibMemberMetadata) -> Option<String> {
        let iid = member.interface_iid?;
        self.program
            .com_interfaces
            .iter()
            .find(|interface| {
                interface.com_members().is_some_and(|members| {
                    members.iter().any(|known| {
                        known.interface_iid == Some(iid) && known.token == member.token
                    })
                })
            })
            .map(|interface| interface.name().to_owned())
    }
}

fn call_kind(kind: TypeLibMemberInvokeKind) -> ComCallKind {
    match kind {
        TypeLibMemberInvokeKind::Method => ComCallKind::Method,
        TypeLibMemberInvokeKind::PropertyGet => ComCallKind::Get,
        TypeLibMemberInvokeKind::PropertyPut => ComCallKind::Let,
        TypeLibMemberInvokeKind::PropertyPutRef => ComCallKind::Set,
    }
}

/// A member called by name, or by DISPID for the default member.
pub fn call_late(
    host: &dyn HostServices,
    site: Option<CodeSite<'_>>,
    object: &ObjectRef,
    member: ComMember<'_>,
    kind: ComCallKind,
    args: &[ComArg<'_>],
) -> HalResult<Variant> {
    request_on(
        host,
        OutsideRequest::Call,
        Some(object),
        |values| Asked {
            member: match member {
                ComMember::Name(name) => Some(name.to_owned()),
                ComMember::Id(0) => None,
                ComMember::Id(id) => Some(format!("DISPID {id}")),
            },
            kind: Some(kind),
            binding: Some(SourceBinding::Late),
            arguments: arguments(args, values),
            location: site.and_then(|site| site.location()),
            ..Asked::default()
        },
        || host.com().invoke_object(object, member, kind, args),
    )
}

/// A member the compiler bound through a type library.
pub fn call_early(
    host: &dyn HostServices,
    site: Option<CodeSite<'_>>,
    object: &ObjectRef,
    member: &TypeLibMemberMetadata,
    args: &[ComArg<'_>],
) -> HalResult<Variant> {
    request_on(
        host,
        OutsideRequest::Call,
        Some(object),
        |values| Asked {
            class: site.and_then(|site| site.interface_name(member)),
            member: Some(member.name.clone()),
            kind: Some(call_kind(member.invoke_kind)),
            binding: Some(SourceBinding::Early),
            arguments: arguments(args, values),
            location: site.and_then(|site| site.location()),
            ..Asked::default()
        },
        || host.com().invoke_early_bound_object(object, member, args),
    )
}

/// The enumerator of a `For Each`. A failure to give an item is recorded as the loop's.
pub fn enumerate(
    host: &dyn HostServices,
    site: Option<CodeSite<'_>>,
    object: &ObjectRef,
) -> HalResult<Box<dyn ComEnumerator>> {
    let location = || site.and_then(|site| site.location());
    let inner = request_on(
        host,
        OutsideRequest::Enumerate,
        Some(object),
        |_| Asked {
            location: location(),
            ..Asked::default()
        },
        || host.com().object_enumerator(object),
    )?;
    Ok(match host.audit_log() {
        Some(log) => Box::new(LoggedEnumerator {
            inner,
            log: log.clone(),
            location: location(),
        }),
        None => inner,
    })
}

struct LoggedEnumerator {
    inner: Box<dyn ComEnumerator>,
    log: AuditHandle,
    location: Option<SourceLocation>,
}

impl ComEnumerator for LoggedEnumerator {
    fn next_item(&mut self) -> Result<Option<Variant>, ComFault> {
        let inner = &mut self.inner;
        calcvba_hal::outside::request_item(
            &self.log,
            || Asked {
                member: Some("Next".into()),
                location: self.location.clone(),
                ..Asked::default()
            },
            || inner.next_item(),
        )
    }
}

/// The sink of a `WithEvents` variable for the source interface `interface` (an IID).
pub fn subscribe(
    host: &dyn HostServices,
    site: Option<CodeSite<'_>>,
    source: &ObjectRef,
    interface: &str,
    key: u64,
) -> HalResult<Box<dyn ComEventConnection>> {
    request(
        host,
        OutsideRequest::Subscribe,
        |_| Asked {
            class: Some(interface.to_owned()),
            binding: Some(SourceBinding::Early),
            location: site.and_then(|site| site.location()),
            ..Asked::default()
        },
        || host.com().advise_events(source, interface, key),
    )
}

/// Runs a library function. The ones that make or get an object outside the project record it
/// themselves; `site` gives those records the statement they are in, which only the engine knows.
pub fn library_call<'p, T>(
    host: &dyn HostServices,
    id: Option<NativeImplId>,
    site: impl FnOnce() -> Option<CodeSite<'p>>,
    call: impl FnOnce() -> T,
) -> T {
    let log = matches!(
        id,
        Some(
            NativeImplId::CreateObject
                | NativeImplId::NewComObject
                | NativeImplId::GetObject
                | NativeImplId::AppObject
                | NativeImplId::EvaluateForeign
        )
    )
    .then(|| host.audit_log())
    .flatten();
    let Some(log) = log else { return call() };
    let mark = log.calls_recorded();
    let result = call();
    log.locate_calls(mark, || site()?.location());
    result
}

impl Fault {
    /// The fault of a COM call the host did not see, such as an enumerator's next item.
    pub fn from_com(fault: ComFault) -> Self {
        Self {
            code: fault.number,
            message: fault
                .description
                .unwrap_or_else(|| crate::default_error_message(fault.number).into()),
            source: fault.source,
            help_file: fault.help_file,
            help_context: fault.help_context.map(|context| context as i32),
        }
    }
}
