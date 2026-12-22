//! What the code that makes a COM request learns on the way: the route it took and what the
//! server answered. The caller that records the request (`calcvba_hal::outside`) collects them
//! with [`collect`]; without one they are dropped.
use crate::typelib::{SourceTypeKind, TypeLibMemberMetadata, TypeLibParamType, TypeLibWireType};
use std::cell::{Cell, RefCell};

/// How a request reached its object.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    /// The declared interface's vtable slot.
    Vtable,
    /// `IDispatch::Invoke`.
    Dispatch,
    /// The platform's COM: a registered class, a running object or a moniker.
    SystemCom,
    /// A portable class CalcVBA implements.
    PortableClass,
    /// An object of the embedding host.
    HostObject,
}

/// How an early-bound call of a member goes, by its type library's description alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EarlyRoute {
    /// Through the interface's vtable slot. Only a proxy whose vtable is not the type library's
    /// (anything but `PSOAInterface`) is called through `IDispatch` instead.
    Vtable,
    /// Through `IDispatch::Invoke`, and why.
    Dispatch(&'static str),
    /// Refused with error 430: the description cannot be trusted, and calling the member
    /// another way would hide that.
    Refused(&'static str),
}

/// The route of an early-bound call of `member`:
/// - A pure dispinterface member has no slot; VBA calls it by DISPID too.
/// - A parameter or result shape the vtable marshaller does not build yet goes through `Invoke`,
///   which every dual member also answers.
/// - A dual member needs a usable slot, a bound, an interface IID and `stdcall`.
pub fn early_route(member: &TypeLibMemberMetadata) -> EarlyRoute {
    let slot = match member.vtable_slot {
        Some(slot)
            if member.is_dual && member.source_typekind == Some(SourceTypeKind::Interface) =>
        {
            slot
        }
        _ => return EarlyRoute::Dispatch("the member has no vtable slot"),
    };
    match member.vtable_slot_bound {
        _ if slot < 7 => return EarlyRoute::Refused("ReservedComSlot"),
        None => return EarlyRoute::Refused("MissingSlotBound"),
        Some(bound) if slot >= bound => return EarlyRoute::Refused("SlotOutOfBounds"),
        Some(_) => {}
    }
    if member.interface_iid.is_none_or(|iid| iid.is_null()) {
        return EarlyRoute::Refused("MissingInterfaceIid");
    }
    if !member.callconv_is_stdcall {
        return EarlyRoute::Refused("NonStdcall");
    }
    // A parameter without a wire shape has a plain Automation type.
    let shapes_supported = member
        .parameter_wire_types
        .iter()
        .take(member.parameter_types.len())
        .all(|wire| !matches!(wire, TypeLibWireType::Record { .. }))
        && member
            .return_wire_type
            .as_ref()
            .is_none_or(|wire| return_is_supported(wire, member.return_type));
    if shapes_supported {
        EarlyRoute::Vtable
    } else {
        EarlyRoute::Dispatch("the vtable marshaller does not build a record passed by value")
    }
}

fn return_is_supported(wire: &TypeLibWireType, return_type: Option<TypeLibParamType>) -> bool {
    match wire {
        TypeLibWireType::Automation(_)
        | TypeLibWireType::InterfacePointer { .. }
        | TypeLibWireType::SafeArray { .. }
        | TypeLibWireType::SafeArrayVariant => true,
        _ => return_type.is_none(),
    }
}

/// Who decided the outcome of a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decider {
    /// A rule of the embedding host, or one of its own objects.
    Host,
    /// The capability policy.
    Policy,
    /// CalcVBA itself.
    Engine,
    /// The COM server, or the platform's COM for an activation.
    Server,
}

/// A server's failure: the `HRESULT`, and the text it gave (`EXCEPINFO` or `IErrorInfo`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ServerAnswer {
    pub hresult: Option<i32>,
    pub description: Option<String>,
    pub source: Option<String>,
}

/// What was noted during one request.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Notes {
    pub route: Option<Route>,
    pub decider: Option<Decider>,
    pub server: Option<ServerAnswer>,
}

thread_local! {
    static ROUTE: Cell<(Option<Route>, Option<Decider>)> = const { Cell::new((None, None)) };
    static SERVER: RefCell<Option<ServerAnswer>> = const { RefCell::new(None) };
}

/// The route of the request being made. The last one noted stands: a call that falls back
/// notes each route it tries.
pub fn note_route(route: Route) {
    ROUTE.set((Some(route), ROUTE.get().1));
}

/// Who decided the outcome, where the route and the error do not say it.
pub fn note_decider(decider: Decider) {
    ROUTE.set((ROUTE.get().0, Some(decider)));
}

/// The server's answer to a request that failed.
pub fn note_server(answer: ServerAnswer) {
    SERVER.with_borrow_mut(|server| *server = Some(answer));
}

/// Runs `request` and returns what it noted. Requests nest: an event handler that runs inside a
/// call makes its own.
pub fn collect<T>(request: impl FnOnce() -> T) -> (T, Notes) {
    struct Outer((Option<Route>, Option<Decider>), Option<ServerAnswer>);
    impl Drop for Outer {
        fn drop(&mut self) {
            ROUTE.set(self.0);
            let server = self.1.take();
            SERVER.with_borrow_mut(|slot| *slot = server);
        }
    }
    let outer = Outer(ROUTE.replace((None, None)), SERVER.take());
    let result = request();
    let (route, decider) = ROUTE.get();
    let notes = Notes {
        route,
        decider,
        server: SERVER.take(),
    };
    drop(outer);
    (result, notes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_nested_request_keeps_the_outer_notes() {
        let ((), notes) = collect(|| {
            note_route(Route::Vtable);
            let ((), inner) = collect(|| {
                note_route(Route::Dispatch);
                note_server(ServerAnswer::default());
            });
            assert_eq!(inner.route, Some(Route::Dispatch));
            assert!(inner.server.is_some());
        });
        assert_eq!(notes.route, Some(Route::Vtable));
        assert_eq!(notes.server, None);
    }
}
