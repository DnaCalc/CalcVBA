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
    /// A signed 32-bit value carried by a Variant, such as the element that a chart's Select names.
    Long,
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
    /// The listener is the source's own module (`Sheet1`), not a `WithEvents` variable. Excel calls
    /// it after the variable's handler (16.0.20625, dc-dls0z).
    pub own_module: bool,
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
