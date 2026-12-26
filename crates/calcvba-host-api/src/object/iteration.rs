//! Same-thread host services for retained object interface views and iterators.
use super::{HostObject, InterfaceId};
use crate::{TypedContext, Value};

#[derive(Clone, Copy, Debug)]
pub enum DynamicMemberKind {
    Method,
    Get,
    Let,
    Set,
}
pub struct DynamicArgument {
    pub name: Option<String>,
    pub by_ref: bool,
    pub alias: usize,
}
/// A genuinely untyped VBA call. None selects DISPID_VALUE.
pub struct DynamicMemberCall {
    pub name: Option<String>,
    pub kind: DynamicMemberKind,
    pub arguments: Vec<DynamicArgument>,
}

/// One compiler-planned early-bound member call routed to host services when
/// the object supplies no per-slot table entry for that member.
pub struct EarlyMemberCall<'a> {
    pub interface: InterfaceId,
    pub member_id: i32,
    pub vtable_slot: Option<u16>,
    pub name: &'a str,
    pub kind: DynamicMemberKind,
    pub arguments: &'a [DynamicArgument],
}

/// One retained, live iterator. Each advance completes synchronously; its owner
/// survives instruction-boundary suspension and is released on exhaustion/drop.
pub struct HostEnumerator {
    next: Box<Next>,
}
type Next = dyn FnMut(&mut TypedContext) -> Result<Option<Value>, i32>;
impl HostEnumerator {
    pub fn new(
        next: impl FnMut(&mut TypedContext) -> Result<Option<Value>, i32> + 'static,
    ) -> Self {
        Self {
            next: Box::new(next),
        }
    }
    pub fn advance(&mut self, context: &mut TypedContext) -> Result<Option<Value>, i32> {
        (self.next)(context)
    }
}

/// Optional capabilities supplied by an object library. Engine code knows no
/// native pointers or application member names through this contract.
pub trait HostObjectServices {
    /// Create a distinct unloaded window for New or UserForms.Add. The runtime
    /// installs the instance's subscriptions before asking the window to Load.
    fn new_user_form(&self) -> Result<HostObject, i32> {
        Err(361)
    }
    /// A shown modeless window keeps its instance alive after the last VBA
    /// reference goes away. This query must not run VBA or pump messages.
    fn user_form_visible(&self) -> bool {
        false
    }

    /// Whether the object answers calls of its members, or only offers its interfaces.
    fn answers_members(&self) -> bool {
        true
    }
    /// Whether the object has a member of this name, asked by an outside COM object before it calls
    /// one. An object that cannot tell says yes, and the call itself fails.
    fn has_member(&self, _name: &str) -> bool {
        true
    }
    /// Whether a member ever changes one of its arguments. An object whose members only read them
    /// spares the caller's variables the writing back.
    fn changes_arguments(&self) -> bool {
        true
    }
    /// Whether `other`, another wrapper, is this same object to `Is`. Two wrappers of one interface
    /// table are one object without asking.
    fn is_same_object(&self, _other: &HostObject) -> bool {
        false
    }
    /// The class name `TypeName` gives. `None` leaves the question to the host.
    fn type_name(&self) -> Option<String> {
        None
    }
    /// The default member's value where VBA reads it without arguments (`VarType(x)`). `None`
    /// leaves the question to the host.
    fn default_value(
        &self,
        _context: &mut TypedContext,
    ) -> Option<Result<calcvba_runtime::Variant, crate::TypedFault>> {
        None
    }

    fn subscribe_event(
        &self,
        _descriptor: &super::EventDescriptor,
        _callback: super::EventCallback,
    ) -> Result<super::EventSubscription, i32> {
        Err(438)
    }
    fn invoke_dynamic(
        &self,
        _call: &DynamicMemberCall,
        _arguments: &mut [calcvba_runtime::Variant],
        _context: &mut TypedContext,
    ) -> Result<calcvba_runtime::Variant, crate::TypedFault> {
        Err(crate::TypedFault {
            number: 438,
            description: calcvba_runtime::default_error_message(438).into(),
            source: None,
            help_file: None,
            help_context: None,
        })
    }
    fn invoke_early(
        &self,
        _call: &EarlyMemberCall<'_>,
        _arguments: &mut [calcvba_runtime::Variant],
        _context: &mut TypedContext,
    ) -> Result<calcvba_runtime::Variant, crate::TypedFault> {
        Err(crate::TypedFault {
            number: 438,
            description: calcvba_runtime::default_error_message(438).into(),
            source: None,
            help_file: None,
            help_context: None,
        })
    }
    fn resolve_interface(&self, _iid: InterfaceId) -> Result<HostObject, i32> {
        Err(13)
    }
    fn enumerator(&self, _context: &mut TypedContext) -> Result<HostEnumerator, i32> {
        Err(438)
    }
}
