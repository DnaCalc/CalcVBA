//! Same-thread incoming event services supplied by the host object library.
use super::InterfaceId;
use crate::Value;
use std::{any::Any, rc::Rc};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EventParameter {
    Object(Option<InterfaceId>),
    Boolean,
    BooleanByRef,
    /// A signed 16-bit value carried by a Variant.
    Integer,
    /// A signed 16-bit Variant cell owned by the event source.
    IntegerByRef,
    /// A 32-bit floating-point value carried by a Variant.
    Single,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EventDescriptor {
    pub name: String,
    pub interface: InterfaceId,
    pub dispatch_id: i32,
    pub parameters: Vec<EventParameter>,
}
pub type EventCallback = Rc<dyn Fn(&mut [Value]) -> Result<(), i32>>;
/// Dropping the library's retained owner unsubscribes before releasing its source.
pub struct EventSubscription {
    _owner: Box<dyn Any>,
}
impl EventSubscription {
    pub fn new(owner: impl Any) -> Self {
        Self {
            _owner: Box::new(owner),
        }
    }
}
