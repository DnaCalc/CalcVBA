//! Canonical owning subscription state, retained by the session event fabric.
use calcvba_host_api::object::EventSubscription;
use calcvba_runtime::{ObjectRef, Variant};
use std::collections::HashMap;

pub type BindingKey = (usize, i32, i32);
pub struct AutomaticBinding {
    /// Released before Class_Terminate; source/subscriptions survive that body.
    pub owner: Option<ObjectRef>,
    pub source: Variant,
    pub subscriptions: Vec<EventSubscription>,
    pub generation: u64,
}
#[derive(Default)]
pub struct AutomaticEventState {
    pub forms: HashMap<(usize, usize), std::rc::Rc<FormRegistration>>,
    pub bindings: HashMap<BindingKey, AutomaticBinding>,
    pub next_generation: u64,
}

/// Rebind a fresh default instance to the registered host form. The host
/// session owns handler selection and the subscriptions for each generation.
pub type BindForm = std::rc::Rc<dyn Fn(&ObjectRef) -> Result<(), i32>>;
pub struct FormRegistration {
    pub terminate: Option<usize>,
    pub bind: BindForm,
    pub retire: std::rc::Rc<dyn Fn(&ObjectRef)>,
}
