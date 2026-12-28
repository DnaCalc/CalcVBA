use crate::Fault;
use calcvba_runtime::{
    ObjectRef, ObjectRefExt, RuntimeClassDescriptor, RuntimeMemberBacking, RuntimeMemberDescriptor,
    RuntimeMemberInvokeKind, VarType, Variant,
};

/// Reserved project object route for VBA's built-in Collection.
pub const VBA_COLLECTION_ROUTE_KEY: i32 = i32::MIN;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ObjectMemberRoute {
    Library,
    Collection,
    Project,
    Foreign,
}

pub fn object_member_route(object: &ObjectRef) -> ObjectMemberRoute {
    if calcvba_lib::objects::is_object(object) {
        ObjectMemberRoute::Library
    } else if object.route_key() == VBA_COLLECTION_ROUTE_KEY {
        ObjectMemberRoute::Collection
    } else if object.is_project_instance() {
        ObjectMemberRoute::Project
    } else {
        ObjectMemberRoute::Foreign
    }
}

/// The host's object that a document module's instance stands for, asked for the member `name` that
/// the module itself does not have: `o.Name` where `o As Object` holds `ThisWorkbook` or a form.
pub fn document_member_object(document: &ObjectRef, name: &str) -> Option<ObjectRef> {
    if name.is_empty() {
        return None;
    }
    document
        .project_field_get(calcvba_bundle::HOST_DOCUMENT_FIELD)?
        .as_object_ref()
        .filter(|object| !object.is_nothing_placeholder())
}

pub fn answering_object(object: ObjectRef) -> ObjectRef {
    calcvba_runtime::stand_in::stand_in(&object).unwrap_or(object)
}

/// The object that answers a call on `value`: the one it holds, or what stands in for an instance of
/// another project.
pub fn object_receiver(value: &Variant) -> Result<ObjectRef, Fault> {
    held_object(value).map(answering_object)
}

/// The object that `value` holds.
pub fn held_object(value: &Variant) -> Result<ObjectRef, Fault> {
    value.as_object_ref().ok_or_else(|| {
        Fault::standard(if value.vtype() == VarType::Object {
            91
        } else {
            424
        })
    })
}

/// Collection's default member is Item, which requires an index.
pub fn collection_member_name(name: &str, args_empty: bool) -> Result<&str, Fault> {
    match (name.is_empty(), args_empty) {
        (true, true) => Err(Fault::standard(450)),
        (true, false) => Ok("Item"),
        (false, _) => Ok(name),
    }
}

pub fn resolve_project_default_member(
    descriptor: &RuntimeClassDescriptor,
    kind: RuntimeMemberInvokeKind,
    args_empty: bool,
    public_only: bool,
) -> Result<&'static RuntimeMemberDescriptor, Fault> {
    let member = descriptor
        .resolve_member_by_dispid(0, kind, args_empty, public_only)
        .ok_or_else(|| Fault::standard(438))?;
    if args_empty && kind == RuntimeMemberInvokeKind::PropertyGet && !takes_no_arguments(member) {
        return Err(Fault::standard(449));
    }
    Ok(member)
}

pub(crate) fn takes_no_arguments(member: &RuntimeMemberDescriptor) -> bool {
    member.params.iter().all(|p| p.optional || p.param_array)
}

/// Whether the arguments of a late read index what the member returns, as it takes none itself:
/// `bag.Things(1)` with a function or a field `Things`. [`indexed_object`] says what they index.
/// A name given to an argument must be one of a function's own (448).
pub fn indexes_result(
    member: &RuntimeMemberDescriptor,
    kind: RuntimeMemberInvokeKind,
    args: usize,
    named: bool,
) -> bool {
    use RuntimeMemberInvokeKind::{Method, PropertyGet};
    let field = matches!(member.backing, RuntimeMemberBacking::Field(_));
    args > 0
        && matches!(kind, Method | PropertyGet)
        && (field || (!named && member.params.is_empty() && member.return_type.is_some()))
}

/// The object whose default member takes the index; a member that returned none is error 451.
/// Excel 16.0.20625, dc-jp0gj.
pub fn indexed_object(value: Variant) -> Result<Variant, Fault> {
    if value.vtype() == VarType::Object {
        Ok(value)
    } else {
        Err(Fault::standard(451))
    }
}

/// Arithmetic and conversions follow object defaults until a non-object value
/// is found. A single explicit Let value read uses one dispatch instead.
pub fn read_default_value<E>(
    mut value: Variant,
    mut invoke: impl FnMut(Variant) -> Result<Variant, E>,
    error: impl FnOnce(Fault) -> E,
) -> Result<Variant, E> {
    for _ in 0..64 {
        if value.vtype() != VarType::Object {
            return Ok(value);
        }
        value = invoke(value)?;
    }
    Err(error(Fault::standard(28)))
}

pub fn project_has_default_get(value: &Variant) -> bool {
    value.as_object_ref().is_some_and(|object| {
        object.is_project_instance()
            && crate::object_types::has_parameterless_default_get_descriptor(
                object.class_descriptor(),
            )
    })
}

/// Whether to ask `value` for a default value, for a function that takes the object where there is
/// none ([`calcvba_bundle::native::ObjectArgument::ValueIfAny`]).
pub fn may_have_default_value(value: &Variant) -> bool {
    value.as_object_ref().is_some_and(|object| {
        !object.is_nothing_placeholder()
            && match object_member_route(&object) {
                ObjectMemberRoute::Project => project_has_default_get(value),
                ObjectMemberRoute::Foreign => true,
                ObjectMemberRoute::Library | ObjectMemberRoute::Collection => false,
            }
    })
}

/// Whether an argument of a class member is an object whose default value the parameter takes:
/// `thing.Amount = Cells(2, 1)` where `Amount` takes a Double. `Nothing` is error 91 there.
pub fn argument_reads_default_value(value: &Variant, formal: &calcvba_ir::CalcLocal) -> bool {
    value.vtype() == VarType::Object
        && formal.param.as_ref().is_some_and(|param| !param.variadic)
        && (crate::declared_numeric_target(&formal.ty).is_some()
            || matches!(
                formal.ty,
                calcvba_ir::CalcTy::Str | calcvba_ir::CalcTy::FixedStr(_)
            ))
}

/// Whether an outside object answered that it has no default member to read without arguments.
pub fn has_no_default_value(error: i32) -> bool {
    matches!(error, 438 | 449 | 450)
}

/// What a late Let or Set does that found no accessor for it (`fault`, 438). `Ok`: the object the
/// member returns takes the value in its default member, or error 451 if it returns none; so
/// `rs!Code = 5`, `rs.Fields("Code") = 5` and `rs.Current = 5` write through read-only members. A
/// function takes a value only after an index, and nothing returned takes a Set (450). `name` is
/// `""` for the default member; `args` counts the value too. A COM server refuses the write of
/// a read-only property itself (450). Excel 16.0.20625, dc-z07hc, dc-jp0gj.
pub fn late_write_reads_getter(
    descriptor: &RuntimeClassDescriptor,
    name: &str,
    kind: RuntimeMemberInvokeKind,
    args: usize,
    public_only: bool,
    fault: Fault,
) -> Result<(), Fault> {
    use RuntimeMemberInvokeKind::{Method, PropertyGet, PropertyLet, PropertySet};
    if fault.code != 438 || !matches!(kind, PropertyLet | PropertySet) {
        return Err(fault);
    }
    let getter = descriptor.dispatch_interface().and_then(|interface| {
        interface.members.iter().find(|member| {
            (if name.is_empty() {
                member.dispatch_id == 0
            } else {
                member.name.eq_ignore_ascii_case(name.trim())
            }) && matches!(member.invoke_kind, Method | PropertyGet)
                && member.return_type.is_some()
                && (!public_only || member.externally_visible)
        })
    });
    match (getter, kind, args >= 2) {
        (Some(_), PropertyLet, true) => Ok(()),
        (Some(_), PropertySet, true) => Err(Fault::standard(450)),
        (Some(member), PropertyLet, false) if !name.is_empty() => {
            if member.invoke_kind == PropertyGet && !descriptor.is_com_class() {
                Ok(())
            } else {
                Err(Fault::standard(450))
            }
        }
        _ => Err(fault),
    }
}

/// Which operand of a binary operator VBE7 answers with its default member.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClassOperandPick {
    Left,
    Right,
}

fn holds_project_class_object(value: &Variant) -> bool {
    value.vtype() == VarType::Object
        && value.as_object_ref().is_some_and(|o| {
            !o.is_nothing_placeholder()
                && o.is_project_instance()
                && !o.class_descriptor().is_com_class()
        })
}

/// VBE7's rule for a binary operator (`+ - * / \ Mod ^ & Like And Or Xor Eqv Imp`) over a VBA
/// class object held in a Variant: the operation is dropped and the answer is the right
/// operand's default member when it holds such an object, else the left's (a Null right
/// operand is invalid use of Null, 94). Binding converts an operand that is a call result
/// (and the left operand beside it) to its simple value first, so such operands never reach
/// this rule holding an object. `None` is the ordinary operation.
pub fn class_operand_pick(
    left: &Variant,
    right: &Variant,
) -> Result<Option<ClassOperandPick>, Fault> {
    if (left.raw_vt() != 9 && left.raw_vt() != 13) && (right.raw_vt() != 9 && right.raw_vt() != 13)
    {
        return Ok(None);
    }
    if holds_project_class_object(right) {
        return Ok(Some(ClassOperandPick::Right));
    }
    if holds_project_class_object(left) {
        if right.vtype() == VarType::Null {
            return Err(Fault::standard(94));
        }
        return Ok(Some(ClassOperandPick::Left));
    }
    Ok(None)
}
