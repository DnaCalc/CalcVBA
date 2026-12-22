//! What the code that makes a COM request learns on the way: the route it took and what the
//! server answered. The caller that records the request (`calcvba_hal::outside`) collects them
//! with [`collect`]; without one they are dropped.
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
