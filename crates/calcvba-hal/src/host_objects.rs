//! The members of an object that answers for itself. An object library in this process hands out
//! [`HostObject`]s with services; a program's request about such an object goes to those services,
//! early and late, on every backend. [`ComHal`](crate::ComHal) is asked only about other objects.
use crate::traits::write_through_reference;
use crate::{CapabilityId, HalError, HalResult, HostServices, error::HostErrorInfo};
use calcvba_com::call::{ComArg, ComArgValue, ComCallKind, ComEnumerator, ComFault, ComMember};
use calcvba_com::route::{Route, note_route};
use calcvba_host_api::object::{
    DynamicArgument, DynamicMemberCall, DynamicMemberKind, EarlyMemberCall, HostObject,
};
use calcvba_host_api::{
    HostEnumerator, TypedContext, TypedFault, publish_unhandled_event_failure, take_typed_fault,
    take_unhandled_event_failure, with_native_callback_context,
};
use calcvba_runtime::{ObjectRef, ObjectRefExt, VarType, Variant};

/// The host object behind `object`: itself, or that of a document module's instance
/// (`ThisWorkbook` stands for its workbook).
pub fn host_object(object: &ObjectRef) -> Option<HostObject> {
    HostObject::from_object_ref(object).or_else(|| {
        let document = object.project_field_get(calcvba_bundle::HOST_DOCUMENT_FIELD)?;
        HostObject::from_object_ref(&document.as_object_ref()?)
    })
}

/// Whether two references are one object, as `Is` compares them: an object library's own answer for
/// its objects, otherwise the identity of the instance or of the COM object.
pub fn same_object(left: &ObjectRef, right: &ObjectRef) -> bool {
    if left.raw_iunknown() == right.raw_iunknown() {
        return true;
    }
    match (host_object(left), host_object(right)) {
        (Some(left), Some(right)) => left.same_identity(&right),
        (None, None) => left.is_identity() == right.is_identity(),
        _ => false,
    }
}

/// [`same_object`] of two values. `None`: one of them is no object, which is error 424. Only a
/// reference held as such counts: a scalar is not read as Nothing.
pub fn same_object_value(left: &Variant, right: &Variant) -> Option<bool> {
    if left.vtype() != VarType::Object || right.vtype() != VarType::Object {
        return None;
    }
    let object = |value: &Variant| {
        value
            .as_object_ref()
            .filter(|o| !o.is_nothing_placeholder())
    };
    Some(match (object(left), object(right)) {
        (Some(left), Some(right)) => same_object(&left, &right),
        (None, None) => true,
        _ => false,
    })
}

/// The object that answers a request about `object`. `None` when the host is asked.
pub fn answering(object: &ObjectRef) -> Option<HostObject> {
    host_object(object).filter(HostObject::answers_members)
}

/// Runs `call` with the budget the running program lent to this host call. The object may use the
/// budget it is given or borrow the program's again, so the program's is not held meanwhile. An
/// object that waited for a person may leave more than it was lent, and the program goes on with it.
pub fn with_context<T>(call: impl FnOnce(&mut TypedContext) -> T) -> T {
    let lent = with_native_callback_context(|context| context.remaining_blocks);
    let mut context = TypedContext {
        // No program is running, so there is no budget to charge.
        remaining_blocks: *lent.as_ref().unwrap_or(&u64::MAX),
    };
    let result = call(&mut context);
    // Taken also when no program lent a budget: it must not stay for another call.
    let unhandled = take_unhandled_event_failure(&context);
    if let Ok(lent) = lent {
        let spent = lent.saturating_sub(context.remaining_blocks);
        let given = context.remaining_blocks.saturating_sub(lent);
        let _ = with_native_callback_context(|program| {
            program.remaining_blocks = program
                .remaining_blocks
                .saturating_sub(spent)
                .saturating_add(given);
            if let Some(unhandled) = unhandled {
                publish_unhandled_event_failure(program, unhandled);
            }
        });
    }
    result
}

/// The failure of an object's own answer, with everything `Err` shows of it.
pub fn failure(host: &dyn HostServices, operation: &'static str, fault: TypedFault) -> HalError {
    HalError::adapter_fault(
        host.profile(),
        CapabilityId::ComActivationDispatch,
        operation,
        fault.description.clone(),
    )
    .with_host_error_code(fault.number)
    .with_host_error_info(HostErrorInfo {
        source: fault.source.map(Into::into),
        description: Some(fault.description.into()),
        help_file: fault.help_file.map(Into::into),
        help_context: fault.help_context.map(|context| context as u32),
    })
}

/// The argument cells of one call. The object reads and writes copies; [`Self::write_back`] puts
/// what it changed in the caller's variables.
pub struct Arguments<'a, 'v> {
    given: &'a [ComArg<'v>],
    pub values: Vec<Variant>,
    pub described: Vec<DynamicArgument>,
    /// Whether the object ever changes an argument ([`HostObject::changes_arguments`]).
    changes: bool,
}

impl<'a, 'v> Arguments<'a, 'v> {
    /// `by_ref` says whether the parameter an argument fills takes a reference; the object gets
    /// the value of a variable passed to one that does not.
    pub fn new(own: &HostObject, given: &'a [ComArg<'v>], by_ref: impl Fn(usize) -> bool) -> Self {
        let mut values = Vec::with_capacity(given.len());
        let mut described = Vec::with_capacity(given.len());
        for (index, argument) in given.iter().enumerate() {
            let target = |index: usize| match given[index].value {
                ComArgValue::Reference(reference) if by_ref(index) => {
                    reference.byref_target().map(|(_, address)| address)
                }
                _ => None,
            };
            let address = target(index);
            described.push(DynamicArgument {
                name: argument.name.map(str::to_owned),
                by_ref: matches!(argument.value, ComArgValue::Reference(_)) && by_ref(index),
                // One variable passed twice is one cell, that of its first argument.
                alias: address
                    .and_then(|_| (0..index).find(|&earlier| target(earlier) == address))
                    .unwrap_or(index),
            });
            values.push(match argument.value {
                // Cloning a reference reads its target.
                ComArgValue::Value(value)
                | ComArgValue::ByValOverride(value)
                | ComArgValue::Reference(value) => value.clone(),
                ComArgValue::Missing => Variant::from_error_code(0x8002_0004_u32 as i32),
            });
        }
        Self {
            given,
            values,
            described,
            changes: own.changes_arguments(),
        }
    }

    /// Calls the object, then writes the ByRef cells it changed, also when the call failed.
    pub fn call(
        mut self,
        host: &dyn HostServices,
        operation: &'static str,
        call: impl FnOnce(
            Vec<DynamicArgument>,
            &mut [Variant],
            &mut TypedContext,
        ) -> Result<Variant, TypedFault>,
    ) -> HalResult<Variant> {
        // The copies keep what they hold, so that a new text or record is seen as another one.
        let before: Vec<_> = self
            .described
            .iter()
            .zip(&self.values)
            .enumerate()
            .map(|(index, (argument, value))| {
                (self.changes && argument.by_ref && argument.alias == index).then(|| value.clone())
            })
            .collect();
        let result = with_context(|context| call(self.described, &mut self.values, context));
        let mut written = Ok(());
        for ((value, before), given) in self.values.into_iter().zip(before).zip(self.given) {
            if let ComArgValue::Reference(reference) = given.value
                && before.is_some_and(|before| before != value)
                && let Err(error) = write_through_reference(reference, value)
                && written.is_ok()
            {
                written = Err(error);
            }
        }
        // The object's own error comes before one of putting its values back.
        let value = result.map_err(|fault| failure(host, operation, fault))?;
        written.map(|()| value)
    }
}

/// What a call does with the member, as an object's services see it.
pub fn member_kind(kind: ComCallKind) -> DynamicMemberKind {
    match kind {
        ComCallKind::Method => DynamicMemberKind::Method,
        ComCallKind::Get => DynamicMemberKind::Get,
        ComCallKind::Let => DynamicMemberKind::Let,
        ComCallKind::Set => DynamicMemberKind::Set,
    }
}

/// A member called by name, or by DISPID (0 is the default member).
pub fn call_late(
    host: &dyn HostServices,
    object: &ObjectRef,
    member: ComMember<'_>,
    kind: ComCallKind,
    args: &[ComArg<'_>],
) -> HalResult<Variant> {
    let Some(own) = answering(object) else {
        return host.com().invoke_object(object, member, kind, args);
    };
    note_route(Route::HostObject);
    let kind = member_kind(kind);
    let name = match member {
        ComMember::Name(name) => Some(name.to_owned()),
        ComMember::Id(0) => None,
        ComMember::Id(member_id) => {
            return Arguments::new(&own, args, |_| true).call(
                host,
                "invoke_object",
                |arguments, values, context| {
                    let call = EarlyMemberCall {
                        interface: own.header().iid,
                        member_id,
                        vtable_slot: None,
                        name: "",
                        kind,
                        arguments: &arguments,
                    };
                    own.invoke_early(&call, values, context)
                },
            );
        }
    };
    Arguments::new(&own, args, |_| true).call(
        host,
        "invoke_object",
        |arguments, values, context| {
            let call = DynamicMemberCall {
                name,
                kind,
                arguments,
            };
            own.invoke_dynamic(&call, values, context)
        },
    )
}

/// The items of a `For Each` over an object, one at a time.
pub fn enumerate(host: &dyn HostServices, object: &ObjectRef) -> HalResult<Box<dyn ComEnumerator>> {
    let Some(own) = answering(object) else {
        return host.com().object_enumerator(object);
    };
    note_route(Route::HostObject);
    let items = with_context(|context| {
        own.enumerator(context)
            .map_err(|number| published(context, number))
    });
    match items {
        Ok(items) => Ok(Box::new(Items(items))),
        Err(fault) => Err(failure(host, "object_enumerator", fault)),
    }
}

struct Items(HostEnumerator);
impl ComEnumerator for Items {
    fn next_item(&mut self) -> Result<Option<Variant>, ComFault> {
        with_context(|context| {
            let item = self.0.advance(context);
            item.map(|item| item.map(Variant::from))
                .map_err(|number| published(context, number))
        })
        .map_err(|fault| ComFault {
            number: fault.number,
            description: Some(fault.description.into()),
            source: fault.source.map(Into::into),
            help_file: fault.help_file.map(Into::into),
            help_context: fault.help_context.map(|context| context as u32),
            hresult: None,
        })
    }
}

/// The failure a service reported by number, with the text it published for it.
fn published(context: &TypedContext, number: i32) -> TypedFault {
    take_typed_fault(context, number).unwrap_or_else(|| TypedFault {
        number,
        description: calcvba_runtime::default_error_message(number).into(),
        source: None,
        help_file: None,
        help_context: None,
    })
}

/// A foreign name `[text]`: the object's `DISPID_EVALUATE` member called with the text.
pub fn evaluate_foreign(
    host: &dyn HostServices,
    object: &ObjectRef,
    text: &Variant,
) -> HalResult<Variant> {
    const DISPID_EVALUATE: i32 = -5;
    if answering(object).is_none() {
        return host
            .com()
            .evaluate_foreign_variant(object.clone(), text.clone());
    }
    call_late(
        host,
        object,
        ComMember::Id(DISPID_EVALUATE),
        ComCallKind::Method,
        &[ComArg::value(text)],
    )
}

/// The class name `TypeName` gives for an object outside the project.
pub fn type_name(host: &dyn HostServices, object: &ObjectRef) -> HalResult<Option<String>> {
    match answering(object).and_then(|own| own.type_name()) {
        Some(name) => Ok(Some(name)),
        None => host.com().object_type_name(object.clone()),
    }
}

/// The value of an object's default member read without arguments, when it has one.
pub fn default_value(host: &dyn HostServices, object: &ObjectRef) -> HalResult<Option<Variant>> {
    if let Some(own) = answering(object)
        && let Some(value) = with_context(|context| own.default_value(context))
    {
        return value
            .map(Some)
            .map_err(|fault| failure(host, "object_default_value", fault));
    }
    host.com().object_default_value(object.clone())
}
