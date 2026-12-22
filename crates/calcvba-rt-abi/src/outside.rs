//! The requests a running program makes about objects outside its project, shared by VM3 and the
//! JIT: each goes to the host and leaves its record in the host's log
//! ([`calcvba_hal::outside`]).
use calcvba_bundle::NativeImplId;
use calcvba_com::TypeLibMemberMetadata;
use calcvba_com::call::{
    ComArg, ComArgValue, ComCallKind, ComEnumerator, ComEventConnection, ComFault, ComMember,
};
use calcvba_com::route::{Route, note_route};
use calcvba_com::typed_slots::plan::ServiceParameters;
use calcvba_hal::host_objects;
pub use calcvba_hal::host_objects::host_object;
use calcvba_hal::outside::{
    Asked, OutsideRequest, SourceBinding, SourceLocation, arguments, request, request_on,
};
use calcvba_hal::traits::TypeLibMemberInvokeKind;
use calcvba_hal::{AuditHandle, HalResult, HostServices};
use calcvba_host_api::TypedFault;
use calcvba_host_api::object::{EarlyMemberCall, HostObject};
use calcvba_ir::{BlockId, CalcProgram, FuncId};
use calcvba_runtime::{ObjectRef, Variant};

use crate::Fault;
use crate::host_entry::value::from_variant;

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
        || host_objects::call_late(host, object, member, kind, args),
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
        || match host_objects::answering(object) {
            Some(own) => call_own_early(host, &own, member, args),
            None => host.com().invoke_early_bound_object(object, member, args),
        },
    )
}

/// An early-bound call that the object answers itself. As in an `IDispatch` call, it learns that
/// an argument was left out; the typed route ([`crate::host_entry`]) gives the declared default.
fn call_own_early(
    host: &dyn HostServices,
    own: &HostObject,
    member: &TypeLibMemberMetadata,
    args: &[ComArg<'_>],
) -> HalResult<Variant> {
    const OPERATION: &str = "invoke_early_bound_object";
    note_route(Route::HostObject);
    let failed = |number: i32| {
        host_objects::failure(
            host,
            OPERATION,
            TypedFault {
                number,
                description: crate::default_error_message(number),
                source: None,
                help_file: None,
                help_context: None,
            },
        )
    };
    let interface = member
        .interface_iid
        .map_or(own.header().iid, |iid| iid.to_bytes());
    let view = if own.header().iid == interface {
        own.clone()
    } else {
        own.resolve_interface(interface)
            .map_err(|number| failed(if number == 429 { 429 } else { 438 }))?
    };
    let has_named = args.iter().any(|argument| argument.name.is_some());
    let parameters = ServiceParameters::new(member, args.len(), has_named);
    let filled: Vec<_> = args
        .iter()
        .enumerate()
        .map(|(index, argument)| parameters.index(index, argument.name))
        .collect();
    let mut arguments =
        host_objects::Arguments::new(own, args, |index| parameters.is_by_ref(filled[index]));
    for ((argument, value), &parameter) in args.iter().zip(&mut arguments.values).zip(&filled) {
        if let ComArgValue::Value(_) | ComArgValue::ByValOverride(_) = argument.value
            && value.as_error_code() != Some(0x8002_0004_u32 as i32)
            && let Some(carrier) = parameters.carrier(parameter)
        {
            let converted = from_variant(carrier, value.clone()).map_err(failed)?;
            *value = converted.into();
        }
    }
    arguments.call(host, OPERATION, |arguments, values, context| {
        let call = EarlyMemberCall {
            interface,
            member_id: member.token,
            vtable_slot: member.vtable_slot,
            name: &member.name,
            kind: host_objects::member_kind(call_kind(member.invoke_kind)),
            arguments: &arguments,
        };
        view.invoke_early(&call, values, context)
    })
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
        || host_objects::enumerate(host, object),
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

/// The sink of a `WithEvents` variable for the source interface `interface` (an IID), on an object
/// outside the host's own model. The host session subscribes to its own objects
/// ([`crate::automatic_events::AutomaticEventState::subscribe`]).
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
