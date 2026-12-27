//! HAL trait contracts.
//!

use crate::{
    error::{HalError, HalResult},
    model::{CapabilityId, HalDescriptor, HalProfileId, HostPolicy},
    project::{
        HostExtensionModuleChange, ProjectDescriptor, ProjectReferenceDescriptor,
        ResolvedProjectReference,
    },
};
use calcvba_com::{
    ComCallbackPayload, ComCallbackToken, ComInvokeRequest, ComMemberToken, ComObjectDescriptor,
    ComSubscriptionToken, DynamicCallRequest,
};
pub use calcvba_com::{
    TypeLibCacheScope, TypeLibEventDispatchPath, TypeLibEventMetadata, TypeLibMemberInvokeKind,
    TypeLibMemberMetadata, TypeLibMetadataBlob, TypeLibParamType, TypeLibResolveRequest,
    TypeLibResolvedIdentity,
};
use calcvba_runtime::{BindingHandle, DynLinkSymbol, ObjectRef, RuntimeCallArgument, Variant};
use std::borrow::Cow;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DynLinkDescriptorView<'a> {
    pub descriptor_id: u32,
    pub declared_name: &'a str,
    pub library: &'a str,
    pub alias: &'a str,
    pub ordinal_alias: bool,
    pub symbol: DynLinkSymbol,
    pub marshal_lane: &'a str,
    pub calling_convention: &'a str,
    pub selection_policy: &'a str,
    pub param_count: usize,
    pub param_types: &'a [String],
    pub param_by_ref: &'a [bool],
    pub return_type: Option<Cow<'a, str>>,
    pub return_record_layout: Option<std::sync::Arc<calcvba_runtime::vba_record::VbaRecordLayout>>,
}

impl DynLinkDescriptorView<'_> {
    pub fn contract_violation(&self) -> Option<&'static str> {
        if self.declared_name.trim().is_empty() {
            return Some("declared_name is empty");
        }
        if self.library.trim().is_empty() {
            return Some("library is empty");
        }
        if self.alias.trim().is_empty() {
            return Some("alias is empty");
        }
        if self.marshal_lane != "m0-deterministic" && self.marshal_lane != "m1-native-ffi" {
            return Some("marshal_lane is not m0-deterministic or m1-native-ffi");
        }
        if self.calling_convention != "platform-default" {
            return Some("calling_convention is not platform-default");
        }
        let expected_selection_policy = if self.ordinal_alias {
            "ordinal-literal-canonical"
        } else {
            "case-insensitive-canonical"
        };
        if self.selection_policy != expected_selection_policy {
            return Some("selection_policy does not match ordinal_alias contract");
        }
        if self.param_count != self.param_types.len() {
            return Some("param_count does not match param_types length");
        }
        if self.param_count != self.param_by_ref.len() {
            return Some("param_count does not match param_by_ref length");
        }
        None
    }
}

/// Root HAL service registry, used on the owning VBA thread.
///
/// A host may retain thread-bound callbacks or COM objects. Shared ownership
/// does not make it transferable to a worker:
///
/// ```compile_fail
/// fn move_host(host: std::sync::Arc<dyn calcvba_hal::HostServices>) {
///     std::thread::spawn(move || drop(host));
/// }
/// ```
///
/// HAL traits below expose a value-model boundary: methods accept and return
/// direct [`Variant`] carriers at VM/JIT call sites. Implementations should
/// override retained companions directly; trait defaults fault rather than
/// silently projecting through compatibility methods.
pub trait HostServices {
    fn profile(&self) -> HalProfileId;
    fn descriptor(&self) -> HalDescriptor;
    fn policy(&self) -> &HostPolicy;

    fn console(&self) -> &dyn ConsoleHal;
    fn ui(&self) -> &dyn UiInteractionHal;
    fn events(&self) -> &dyn EventPumpHal;
    fn fs(&self) -> &dyn FileSystemHal;
    fn process(&self) -> &dyn ProcessEnvHal;
    fn com(&self) -> &dyn ComHal;
    fn time_locale(&self) -> &dyn TimeLocaleHal;
    fn dynlink(&self) -> &dyn DynamicLinkHal;
    fn diag(&self) -> &dyn DiagnosticsHal;
    /// Install this host's policy while compiling or executing native COM routes.
    fn enter_com_policy(&self) -> calcvba_com::ComPolicyScope {
        calcvba_com::ComPolicyScope::unrestricted()
    }
    /// Install this host's policy while VBA executes, including projected objects.
    fn enter_policy(&self) -> crate::capability::HostPolicyScope {
        crate::capability::HostPolicyScope::native_only(self.enter_com_policy())
    }
    /// Create an engine or host class whose implementation is already available in-process.
    /// Implementations must never activate foreign COM or bind a moniker here.
    fn create_offered_object(&self, _prog_id: &str) -> HalResult<Option<Variant>> {
        Ok(None)
    }
    /// Ask about an outside operation that uses more than one HAL facet.
    fn authorize_capability(
        &self,
        _capability: crate::Capability,
        _op: &'static str,
        _detail: &str,
    ) -> HalResult<()> {
        Ok(())
    }
    /// True only for an exact class resolved internally, without native COM fallback.
    /// Never applies to GetObject.
    fn is_host_class(&self, _target: &str) -> bool {
        false
    }
    /// Whether the project's dialect supplies portable implementations of COM classes.
    fn portable_automation_enabled(&self) -> bool {
        true
    }

    /// Policy hook before CreateObject/GetObject or New reaches the COM facet.
    /// The default permits it; PolicyHost denies or audits native activation.
    fn authorize_com_activation(&self, _op: &'static str, _target: &str) -> HalResult<()> {
        Ok(())
    }
    /// Whether code bound for this host may activate COM classes at all, asked at compile time
    /// (no audit record): a host that may not gets the engine's own `Scripting.Dictionary`.
    fn permits_com_activation(&self) -> bool {
        self.policy().allow_com_activation
    }
    /// Whether a session may call objects outside this host's own on its typed route, through
    /// [`ComHal::prepare_dynamic_object`]. A host that answers `false` has a project that makes
    /// such objects run on the general route throughout.
    fn typed_route_takes_outside_objects(&self) -> bool {
        true
    }
    /// The log that keeps this host's requests about objects outside the project
    /// ([`crate::outside`]).
    fn audit_log(&self) -> Option<&crate::AuditHandle> {
        None
    }
    fn project_catalog(&self) -> Option<&dyn ProjectCatalogHal> {
        None
    }
    fn project_references(&self) -> Option<&dyn ProjectReferenceHal> {
        None
    }
    fn project_mutation(&self) -> Option<&dyn ProjectMutationHal> {
        None
    }
}

/// The object call for runtime-handle objects (portable objects, and foreign objects until they
/// are all their interface pointers): the dynamic request, then each returned ByRef value written
/// through its reference. [`ComHal::invoke_object`]'s default.
pub fn invoke_object_by_request<H: ComHal + ?Sized>(
    hal: &H,
    object: &ObjectRef,
    member: calcvba_com::call::ComMember<'_>,
    kind: calcvba_com::call::ComCallKind,
    args: &[calcvba_com::call::ComArg<'_>],
) -> HalResult<Variant> {
    use calcvba_com::call::{ComArgValue, ComCallKind, ComMember};
    use calcvba_com::{DynamicCallKind, DynamicMemberSelector, DynamicValue};
    let call_args = args
        .iter()
        .enumerate()
        .map(|(index, arg)| calcvba_com::DynamicCallArg {
            value: match arg.value {
                ComArgValue::Value(value) | ComArgValue::ByValOverride(value) => {
                    Some(DynamicValue::from_variant(value.clone()))
                }
                // Cloning a reference reads its target.
                ComArgValue::Reference(reference) => {
                    Some(DynamicValue::from_variant(reference.clone()))
                }
                ComArgValue::Missing => None,
            },
            name: arg.name.map(str::to_string),
            by_ref: reference_slot(args, index),
        })
        .collect();
    let request = DynamicCallRequest {
        object: object.clone(),
        member: match member {
            ComMember::Name(name) => DynamicMemberSelector::Name(name.to_string()),
            ComMember::Id(0) => DynamicMemberSelector::DefaultMember,
            ComMember::Id(id) => DynamicMemberSelector::Token(id),
        },
        args: call_args,
        call_kind_hint: Some(match kind {
            ComCallKind::Method => DynamicCallKind::Method,
            ComCallKind::Get => DynamicCallKind::PropertyGet,
            ComCallKind::Let => DynamicCallKind::PropertyLet,
            ComCallKind::Set => DynamicCallKind::PropertySet,
        }),
    };
    let (value, writebacks) = hal.dispatch_invoke_dynamic_variant_with_writebacks(&request)?;
    for (arg, written) in args.iter().zip(writebacks) {
        if let (ComArgValue::Reference(reference), Some(written)) = (arg.value, written) {
            write_through_reference(reference, written)?;
        }
    }
    Ok(value)
}

/// The early-bound call for runtime-handle objects: [`ComHal::invoke_early_bound`] over the
/// argument values, then each returned ByRef value written through its reference.
/// [`ComHal::invoke_early_bound_object`]'s default.
pub fn invoke_early_bound_object_by_request<H: ComHal + ?Sized>(
    hal: &H,
    object: &ObjectRef,
    member: &TypeLibMemberMetadata,
    args: &[calcvba_com::call::ComArg<'_>],
) -> HalResult<Variant> {
    use calcvba_com::call::ComArgValue;
    let call_args: Vec<_> = args
        .iter()
        .enumerate()
        .map(|(index, arg)| calcvba_com::DynamicCallArg {
            value: match arg.value {
                ComArgValue::Value(value) | ComArgValue::ByValOverride(value) => {
                    Some(calcvba_com::DynamicValue::from_variant(value.clone()))
                }
                // Cloning a reference reads its target.
                ComArgValue::Reference(reference) => {
                    Some(calcvba_com::DynamicValue::from_variant(reference.clone()))
                }
                ComArgValue::Missing => None,
            },
            name: arg.name.map(str::to_string),
            by_ref: reference_slot(args, index),
        })
        .collect();
    let result = hal.invoke_early_bound(object.clone(), member, &call_args)?;
    for writeback in result.writebacks {
        if let Some(ComArgValue::Reference(reference)) =
            args.get(writeback.slot.id as usize).map(|arg| arg.value)
        {
            write_through_reference(reference, writeback.value)?;
        }
    }
    Ok(result.value.unwrap_or_else(Variant::empty))
}

/// The write-back slot of a ByRef argument for the dynamic request: references to the same
/// storage share the id of the first, so the callee sees one cell for them (an argument passed
/// twice, or a ByRef parameter passed on with the variable it aliases), as VBA passes them.
fn reference_slot(
    args: &[calcvba_com::call::ComArg<'_>],
    index: usize,
) -> Option<calcvba_runtime::RuntimeByRefSlot> {
    use calcvba_com::call::ComArgValue;
    let ComArgValue::Reference(reference) = args[index].value else {
        return None;
    };
    let target = reference.byref_target().map(|(_, address)| address);
    // The portable classes take a Byte array variable and not a Variant that holds one.
    let variant = cfg!(not(windows))
        && reference
            .byref_target()
            .is_some_and(|(vt, _)| vt == calcvba_runtime::safe_array::VT_VARIANT_VALUE);
    let expected = variant.then_some(calcvba_runtime::RuntimeValueType::Variant);
    let first = args[..index]
        .iter()
        .position(|arg| {
            matches!(arg.value, ComArgValue::Reference(other)
                if other.byref_target().map(|(_, address)| address) == target)
        })
        .unwrap_or(index);
    Some(calcvba_runtime::RuntimeByRefSlot::new(
        first as u32,
        expected,
    ))
}

/// Stores a value a callee returned for a ByRef argument through its `VT_BYREF` reference,
/// coerced to the target's type first (VBA error 13 when it does not convert).
pub fn write_through_reference(reference: &Variant, value: Variant) -> HalResult<()> {
    let fault = |detail: String| {
        HalError::adapter_fault(
            HalProfileId::Null,
            CapabilityId::ComActivationDispatch,
            "invoke_object",
            detail,
        )
        .with_host_error_code(13)
    };
    let Some((vt, _)) = reference.byref_target() else {
        return Err(fault("ByRef argument is not a reference".into()));
    };
    let value = if vt == 0x0C || vt & 0x2000 != 0 {
        value
    } else {
        let target = calcvba_runtime::VarType::from_u16(vt)
            .ok_or_else(|| fault(format!("reference target {vt:#06X}")))?;
        calcvba_runtime::coerce::coerce_to(&value, target).map_err(fault)?
    };
    // SAFETY: the reference was built by the caller for this call and its target is live.
    unsafe { reference.write_through(value) }.map_err(fault)
}

/// [`DynamicLinkHal::invoke_declare`]'s default: the values go to
/// [`DynamicLinkHal::invoke_descriptor_arguments`] (references to one storage share a ByRef
/// identity), and each returned value is written through its reference.
pub fn invoke_declare_by_values<H: DynamicLinkHal + ?Sized>(
    hal: &H,
    descriptor: &DynLinkDescriptorView<'_>,
    args: &[calcvba_com::call::ComArg<'_>],
) -> HalResult<Variant> {
    use calcvba_com::call::ComArgValue;
    let call_args: Vec<RuntimeCallArgument> = args
        .iter()
        .enumerate()
        .map(|(index, arg)| RuntimeCallArgument {
            value: match arg.value {
                ComArgValue::Value(value) | ComArgValue::ByValOverride(value) => value.clone(),
                // Cloning a reference reads its target.
                ComArgValue::Reference(reference) => reference.clone(),
                ComArgValue::Missing => Variant::empty(),
            },
            by_ref: reference_slot(args, index),
        })
        .collect();
    let (value, writebacks) = hal.invoke_descriptor_arguments(descriptor, &call_args)?;
    for (arg, written) in args.iter().zip(writebacks) {
        if let ComArgValue::Reference(reference) = arg.value {
            write_through_reference(reference, written)?;
        }
    }
    Ok(value)
}

fn variant_companion_not_overridden<T>(
    capability: CapabilityId,
    operation: &'static str,
) -> HalResult<T> {
    Err(HalError::adapter_fault(
        HalProfileId::Null,
        capability,
        operation,
        "retained Variant companion is not implemented by this HAL adapter",
    ))
}

pub trait ConsoleHal {
    /// Console text output with line semantics for stdio-style hosts.
    fn print_line_variant(&self, _data: Variant) -> HalResult<Variant> {
        variant_companion_not_overridden(CapabilityId::ConsoleIo, "print_line_variant")
    }
    /// Delimited field parsing from stdin-like input (BASIC `Input`).
    fn input_fields_variant(&self, _count: Variant) -> HalResult<Variant> {
        variant_companion_not_overridden(CapabilityId::ConsoleIo, "input_fields_variant")
    }
    /// Line-oriented read from stdin-like input (BASIC `Line Input`).
    fn line_input_variant(&self) -> HalResult<Variant> {
        variant_companion_not_overridden(CapabilityId::ConsoleIo, "line_input_variant")
    }
}

/// The arguments of VBA's `MsgBox`; one the call omits is `Empty`.
#[derive(Debug, Clone)]
pub struct MsgBoxCall {
    pub prompt: Variant,
    pub buttons: Variant,
    pub title: Variant,
    pub help_file: Variant,
    pub context: Variant,
}

/// The arguments of VBA's `InputBox`; one the call omits is `Empty`.
#[derive(Debug, Clone)]
pub struct InputBoxCall {
    pub prompt: Variant,
    pub title: Variant,
    pub default: Variant,
    /// Twips from the left and top of the screen.
    pub position: [Variant; 2],
    pub help_file: Variant,
    pub context: Variant,
}

pub trait UiInteractionHal {
    /// VBA's `MsgBox`. A host that shows no title or help needs only [`Self::msg_box_variant`].
    fn msg_box(&self, call: MsgBoxCall) -> HalResult<Variant> {
        self.msg_box_variant(call.prompt, call.buttons)
    }
    /// VBA's `InputBox`. A host that shows no title or help needs only
    /// [`Self::input_box_variant`].
    fn input_box(&self, call: InputBoxCall) -> HalResult<Variant> {
        self.input_box_variant(call.prompt, call.default)
    }
    /// Deterministically implements `MsgBox` interaction or a policy/capability error.
    fn msg_box_variant(&self, _prompt: Variant, _style: Variant) -> HalResult<Variant> {
        variant_companion_not_overridden(CapabilityId::UiInteraction, "msg_box_variant")
    }
    /// Deterministically implements `InputBox` interaction or a policy/capability error.
    fn input_box_variant(&self, _prompt: Variant, _default_value: Variant) -> HalResult<Variant> {
        variant_companion_not_overridden(CapabilityId::UiInteraction, "input_box_variant")
    }
    /// Sends keystrokes to the active application when a real UI host supports it.
    fn send_keys_variant(&self, _keys: Variant, _wait: Variant) -> HalResult<Variant> {
        variant_companion_not_overridden(CapabilityId::UiInteraction, "send_keys_variant")
    }
    /// Activates a top-level application window by title or Shell task id.
    fn app_activate_variant(&self, _title: Variant, _wait: Variant) -> HalResult<Variant> {
        variant_companion_not_overridden(CapabilityId::UiInteraction, "app_activate_variant")
    }
}

pub trait EventPumpHal {
    /// Deterministically pumps host events, or reports unsupported behavior.
    fn do_events_variant(&self) -> HalResult<Variant> {
        variant_companion_not_overridden(CapabilityId::EventPump, "do_events_variant")
    }
}

pub trait FileSystemHal {
    /// Express a host-selected path in the same Windows namespace that the file facet resolves.
    fn windows_path_for_host(&self, _path: &std::path::Path) -> Option<String> {
        None
    }

    fn open_variant(&self, _path: Variant, _mode: Variant) -> HalResult<Variant> {
        variant_companion_not_overridden(CapabilityId::FileSystemIo, "open_variant")
    }
    /// `Open … Len = N` — like [`Self::open_variant`] but also records the fixed
    /// record length for Random-mode positioning. The default ignores the length
    /// (sequential/Binary modes do not use it).
    fn open_with_record_len(
        &self,
        path: Variant,
        mode: Variant,
        _record_len: Variant,
    ) -> HalResult<Variant> {
        self.open_variant(path, mode)
    }
    fn close_variant(&self, _handle: Variant) -> HalResult<Variant> {
        variant_companion_not_overridden(CapabilityId::FileSystemIo, "close_variant")
    }
    fn kill_variant(&self, _path: Variant) -> HalResult<Variant> {
        variant_companion_not_overridden(CapabilityId::FileSystemIo, "kill_variant")
    }
    fn mkdir_variant(&self, _path: Variant) -> HalResult<Variant> {
        variant_companion_not_overridden(CapabilityId::FileSystemIo, "mkdir_variant")
    }
    fn rmdir_variant(&self, _path: Variant) -> HalResult<Variant> {
        variant_companion_not_overridden(CapabilityId::FileSystemIo, "rmdir_variant")
    }
    fn cur_dir_variant(&self, _drive: Variant) -> HalResult<Variant> {
        variant_companion_not_overridden(CapabilityId::FileSystemIo, "cur_dir_variant")
    }
    fn ch_dir_variant(&self, _path: Variant) -> HalResult<Variant> {
        variant_companion_not_overridden(CapabilityId::FileSystemIo, "ch_dir_variant")
    }
    fn file_len_variant(&self, _path: Variant) -> HalResult<Variant> {
        variant_companion_not_overridden(CapabilityId::FileSystemIo, "file_len_variant")
    }
    fn file_copy_variant(&self, _source: Variant, _dest: Variant) -> HalResult<Variant> {
        variant_companion_not_overridden(CapabilityId::FileSystemIo, "file_copy_variant")
    }
    /// File attribute bits for a path (VBA `GetAttr(path)` — `vbReadOnly`/`vbHidden`/…).
    fn get_attr_variant(&self, _path: Variant) -> HalResult<Variant> {
        variant_companion_not_overridden(CapabilityId::FileSystemIo, "get_attr_variant")
    }
    /// Set a file's attribute bits (VBA `SetAttr path, attributes`).
    fn set_attr_variant(&self, _path: Variant, _attributes: Variant) -> HalResult<Variant> {
        variant_companion_not_overridden(CapabilityId::FileSystemIo, "set_attr_variant")
    }
    /// Change the current drive (VBA `ChDrive drive`).
    fn ch_drive_variant(&self, _drive: Variant) -> HalResult<Variant> {
        variant_companion_not_overridden(CapabilityId::FileSystemIo, "ch_drive_variant")
    }
    /// A file's last-modified time as a VBA `Date` serial (VBA `FileDateTime(path)`).
    fn file_date_time_variant(&self, _path: Variant) -> HalResult<Variant> {
        variant_companion_not_overridden(CapabilityId::FileSystemIo, "file_date_time_variant")
    }
    fn seek_variant(&self, _handle: Variant, _position: Variant) -> HalResult<Variant> {
        variant_companion_not_overridden(CapabilityId::FileSystemIo, "seek_variant")
    }
    /// `FileAttr(handle, kind)`: the mode (kind 1) the file number was opened in.
    fn file_attr_variant(&self, _handle: Variant, _kind: Variant) -> HalResult<Variant> {
        variant_companion_not_overridden(CapabilityId::FileSystemIo, "file_attr_variant")
    }
    fn eof_variant(&self, _handle: Variant) -> HalResult<Variant> {
        variant_companion_not_overridden(CapabilityId::FileSystemIo, "eof_variant")
    }
    fn lof_variant(&self, _handle: Variant) -> HalResult<Variant> {
        variant_companion_not_overridden(CapabilityId::FileSystemIo, "lof_variant")
    }
    fn free_file_variant(&self, _range_selector: Variant) -> HalResult<Variant> {
        variant_companion_not_overridden(CapabilityId::FileSystemIo, "free_file_variant")
    }
    /// Binary read: reads `count` bytes from the current position (VBA `Get #`).
    fn read_bytes_variant(&self, _handle: Variant, _count: Variant) -> HalResult<Variant> {
        variant_companion_not_overridden(CapabilityId::FileSystemIo, "read_bytes_variant")
    }
    /// VBA Input/Input$: character input, including sequential-file EOF semantics.
    fn input_chars_variant(&self, _handle: Variant, _count: Variant) -> HalResult<Variant> {
        variant_companion_not_overridden(CapabilityId::FileSystemIo, "input_chars_variant")
    }
    /// Formatted write output with delimiter semantics (current VBA `Write #` lane).
    fn write_bytes_variant(&self, _handle: Variant, _data: Variant) -> HalResult<Variant> {
        variant_companion_not_overridden(CapabilityId::FileSystemIo, "write_bytes_variant")
    }
    /// Formatted text output with delimiter semantics (VBA `Print #`).
    fn print_line_variant(&self, _handle: Variant, _data: Variant) -> HalResult<Variant> {
        variant_companion_not_overridden(CapabilityId::FileSystemIo, "print_line_variant")
    }
    /// Current zero-based output column for formatted sequential output.
    fn print_column_variant(&self, _handle: Variant) -> HalResult<Variant> {
        variant_companion_not_overridden(CapabilityId::FileSystemIo, "print_column_variant")
    }
    /// Current output line width for formatted sequential output (`0` disables wrapping).
    fn print_width_variant(&self, _handle: Variant) -> HalResult<Variant> {
        variant_companion_not_overridden(CapabilityId::FileSystemIo, "print_width_variant")
    }
    /// Delimited field parsing from stream (VBA `Input #`).
    fn input_fields_variant(&self, _handle: Variant, _count: Variant) -> HalResult<Variant> {
        variant_companion_not_overridden(CapabilityId::FileSystemIo, "input_fields_variant")
    }
    /// Line-oriented read until newline or EOF (VBA `Line Input #`).
    fn line_input_variant(&self, _handle: Variant) -> HalResult<Variant> {
        variant_companion_not_overridden(CapabilityId::FileSystemIo, "line_input_variant")
    }
    /// Returns current byte position in the file (VBA `Loc()`).
    fn loc_variant(&self, _handle: Variant) -> HalResult<Variant> {
        variant_companion_not_overridden(CapabilityId::FileSystemIo, "loc_variant")
    }
    /// Random/binary write of one record (VBA `Put #n, [rec], value`). An empty
    /// `position` writes at the current position; `fixed` (nonzero) marks a
    /// fixed-length-string source (written raw, with no length prefix).
    fn put_record_variant(
        &self,
        _handle: Variant,
        _position: Variant,
        _value: Variant,
        _fixed: Variant,
    ) -> HalResult<Variant> {
        variant_companion_not_overridden(CapabilityId::FileSystemIo, "put_record_variant")
    }
    /// Random/binary read of one record (VBA `Get #n, [rec], var`). An empty
    /// `position` reads at the current position; `vtype` is the target's VBA type
    /// code (a `VarType` discriminant) fixing the record size; `str_len` carries
    /// the string-length intent (> 0 = a fixed-length string of that many bytes;
    /// <= 0 = a variable string whose current length is `-str_len`, used for a
    /// Binary-mode read).
    fn get_record_variant(
        &self,
        _handle: Variant,
        _position: Variant,
        _vtype: Variant,
        _str_len: Variant,
    ) -> HalResult<Variant> {
        variant_companion_not_overridden(CapabilityId::FileSystemIo, "get_record_variant")
    }
    /// Set the output line width for a handle (VBA `Width #n, width`).
    fn width_variant(&self, _handle: Variant, _width: Variant) -> HalResult<Variant> {
        variant_companion_not_overridden(CapabilityId::FileSystemIo, "width_variant")
    }
    /// Rename/move a file (VBA `Name old As new`).
    fn name_variant(&self, _old_path: Variant, _new_path: Variant) -> HalResult<Variant> {
        variant_companion_not_overridden(CapabilityId::FileSystemIo, "name_variant")
    }
    /// Lock a byte range of an open file (VBA `Lock #n [, range]`).
    fn lock_variant(&self, _handle: Variant, _start: Variant, _end: Variant) -> HalResult<Variant> {
        variant_companion_not_overridden(CapabilityId::FileSystemIo, "lock_variant")
    }
    /// Unlock a byte range of an open file (VBA `Unlock #n [, range]`).
    fn unlock_variant(
        &self,
        _handle: Variant,
        _start: Variant,
        _end: Variant,
    ) -> HalResult<Variant> {
        variant_companion_not_overridden(CapabilityId::FileSystemIo, "unlock_variant")
    }
}

pub trait ProcessEnvHal {
    fn command_variant(&self) -> HalResult<Variant> {
        variant_companion_not_overridden(CapabilityId::ProcessEnv, "command_variant")
    }
    fn get_setting_variant(
        &self,
        _appname: Variant,
        _section: Variant,
        _key: Variant,
        _default: Variant,
    ) -> HalResult<Variant> {
        variant_companion_not_overridden(CapabilityId::ProcessEnv, "get_setting_variant")
    }
    fn get_all_settings_variant(&self, _appname: Variant, _section: Variant) -> HalResult<Variant> {
        variant_companion_not_overridden(CapabilityId::ProcessEnv, "get_all_settings_variant")
    }
    fn save_setting_variant(
        &self,
        _appname: Variant,
        _section: Variant,
        _key: Variant,
        _setting: Variant,
    ) -> HalResult<Variant> {
        variant_companion_not_overridden(CapabilityId::ProcessEnv, "save_setting_variant")
    }
    fn delete_setting_variant(
        &self,
        _appname: Variant,
        _section: Variant,
        _key: Variant,
    ) -> HalResult<Variant> {
        variant_companion_not_overridden(CapabilityId::ProcessEnv, "delete_setting_variant")
    }
    fn shell_variant(&self, _command: Variant, _window_style: Variant) -> HalResult<Variant> {
        variant_companion_not_overridden(CapabilityId::ProcessEnv, "shell_variant")
    }
    fn environ_variant(&self, _key: Variant) -> HalResult<Variant> {
        variant_companion_not_overridden(CapabilityId::ProcessEnv, "environ_variant")
    }
    fn dir_variant(&self, _path: Variant, _attrs: Variant) -> HalResult<Variant> {
        variant_companion_not_overridden(CapabilityId::ProcessEnv, "dir_variant")
    }
}

pub trait ComHal {
    fn create_object_variant(&self, _prog_id: Variant) -> HalResult<Variant> {
        variant_companion_not_overridden(
            CapabilityId::ComActivationDispatch,
            "create_object_variant",
        )
    }
    /// VBA `GetObject([pathname], [class])`. Three modes by the shape of the arguments:
    /// an omitted `pathname` (an `Empty`/`Null` variant) binds to the currently-running
    /// instance of `class` (`GetActiveObject`); a zero-length `pathname` creates a new
    /// instance of `class` (like `CreateObject`); a non-empty `pathname` binds to the
    /// object that file names (`CoGetObject`). Activation failures carry the VBA error
    /// number for their shape (429 for running/create activation, 432 for file bind);
    /// native HRESULT detail is preserved in the fault message.
    fn get_object_variant(&self, _pathname: Variant, _class: Variant) -> HalResult<Variant> {
        variant_companion_not_overridden(CapabilityId::ComActivationDispatch, "get_object_variant")
    }
    /// The session's instance of application object `class` (a CLSID `{…}` or a ProgID): the
    /// one the host registered; otherwise, when the host permits COM activation, a new one the
    /// session keeps (`CoCreateInstance`); otherwise error 429. `AppObject(class)` in the IR.
    fn app_object_variant(&self, _class: Variant) -> HalResult<Variant> {
        variant_companion_not_overridden(CapabilityId::ComActivationDispatch, "app_object_variant")
    }
    /// Registers the host's instance of application object `class` (a CLSID or ProgID), such
    /// as Excel's `Application` for `Excel.Global`.
    ///
    /// # Safety
    ///
    /// `dispatch` must be a valid `IDispatch` pointer carrying one retained reference owned by
    /// the caller, which an implementation that accepts it takes over.
    unsafe fn register_app_object(
        &self,
        _class: &str,
        _dispatch: *mut core::ffi::c_void,
    ) -> HalResult<()> {
        variant_companion_not_overridden(CapabilityId::ComActivationDispatch, "register_app_object")
    }
    /// The host object of document module `module` (a workbook for `ThisWorkbook`, a sheet
    /// for `Sheet1`), when the host registered one: the document's default instance carries
    /// it, and members of the document's host type reach it.
    fn document_object_variant(&self, _module: &str) -> HalResult<Option<Variant>> {
        Ok(None)
    }
    /// Registers the host object of document module `module`.
    ///
    /// # Safety
    ///
    /// `dispatch` must be a valid `IDispatch` pointer carrying one retained reference owned by
    /// the caller, which an implementation that accepts it takes over.
    unsafe fn register_document_object(
        &self,
        _module: &str,
        _dispatch: *mut core::ffi::c_void,
    ) -> HalResult<()> {
        variant_companion_not_overridden(
            CapabilityId::ComActivationDispatch,
            "register_document_object",
        )
    }
    /// A foreign name `[text]` evaluated by `object`: its `DISPID_EVALUATE` (-5) member called
    /// with the text, as VBA does (Excel's `Evaluate`). An object without one raises 438.
    fn evaluate_foreign_variant(&self, object: ObjectRef, text: Variant) -> HalResult<Variant> {
        const DISPID_EVALUATE: i32 = -5;
        self.invoke_object(
            &object,
            calcvba_com::call::ComMember::Id(DISPID_EVALUATE),
            calcvba_com::call::ComCallKind::Method,
            &[calcvba_com::call::ComArg::value(&text)],
        )
    }
    /// Bind an existing native `IDispatch` pointer into the host COM state: the object is its
    /// interface pointer. `_prog_id` is a type hint only.
    ///
    /// # Safety
    ///
    /// `dispatch` must be null or a valid `IDispatch` pointer carrying one
    /// retained reference owned by the caller. The implementation takes over that
    /// reference, also when it refuses: a caller never releases it.
    unsafe fn bind_native_dispatch_object_variant(
        &self,
        _prog_id: &str,
        _dispatch: *mut core::ffi::c_void,
    ) -> HalResult<Variant> {
        variant_companion_not_overridden(
            CapabilityId::ComActivationDispatch,
            "bind_native_dispatch_object_variant",
        )
    }
    /// Return an independently retained same-apartment IDispatch for a bound
    /// object. The caller owns one reference and must release or transfer it.
    fn retain_native_dispatch_object(
        &self,
        _object: ObjectRef,
    ) -> HalResult<*mut core::ffi::c_void> {
        variant_companion_not_overridden(
            CapabilityId::ComActivationDispatch,
            "retain_native_dispatch_object",
        )
    }
    /// Bind an incoming argument/result by its COM identity, without assigning
    /// it as a named host root. The type hint does not identify an instance.
    /// # Safety
    /// dispatch transfers one live same-apartment IDispatch reference, also when
    /// the call fails.
    unsafe fn bind_native_dispatch_value(
        &self,
        type_hint: &str,
        dispatch: *mut core::ffi::c_void,
    ) -> HalResult<Variant> {
        // SAFETY: forwards the retained pointer contract to the host adapter.
        unsafe { self.bind_native_dispatch_object_variant(type_hint, dispatch) }
    }
    /// Retain an activated IDispatch for owning Object/Variant member dispatch.
    fn prepare_dynamic_object(
        &self,
        _object: ObjectRef,
    ) -> HalResult<calcvba_host_api::HostObject> {
        variant_companion_not_overridden(
            CapabilityId::ComActivationDispatch,
            "prepare_dynamic_object",
        )
    }
    /// Prepare selected authoritative dual-interface members for typed host slots.
    /// The returned owner retains a QI'd native receiver in the current apartment.
    /// # Safety
    /// Each accepted descriptor whose IID the receiver supports must name its
    /// actual slot ABI, obtained from trusted compiler-retained type information.
    unsafe fn prepare_typed_object(
        &self,
        _object: ObjectRef,
        _members: &[TypeLibMemberMetadata],
    ) -> HalResult<calcvba_host_api::HostObject> {
        variant_companion_not_overridden(
            CapabilityId::ComActivationDispatch,
            "prepare_typed_object",
        )
    }
    fn release_object_variant(&self, _object: ObjectRef) -> HalResult<Variant> {
        variant_companion_not_overridden(
            CapabilityId::ComActivationDispatch,
            "release_object_variant",
        )
    }
    /// # Safety
    /// Selected members and interfaces are unchanged trusted compiler-retained
    /// native ABI metadata. All objects remain in the creating COM apartment.
    /// Pure dispinterfaces require their complete, unchanged interface member
    /// order: it defines typed table indices separately from native vtable slots.
    unsafe fn prepare_typed_object_with_interfaces(
        &self,
        _object: ObjectRef,
        _members: &[TypeLibMemberMetadata],
        _interfaces: &[calcvba_com::TypeLibInterfaceMetadata],
    ) -> HalResult<calcvba_host_api::HostObject> {
        variant_companion_not_overridden(
            CapabilityId::ComActivationDispatch,
            "prepare_typed_object_with_interfaces",
        )
    }
    /// # Safety
    /// The same exact metadata/apartment contract as prepare_typed_object_with_interfaces.
    /// locale_id is retained for all native and prebound dispatch member calls.
    unsafe fn prepare_typed_object_with_locale(
        &self,
        _object: ObjectRef,
        _members: &[TypeLibMemberMetadata],
        _interfaces: &[calcvba_com::TypeLibInterfaceMetadata],
        _locale_id: u32,
    ) -> HalResult<calcvba_host_api::HostObject> {
        variant_companion_not_overridden(
            CapabilityId::ComActivationDispatch,
            "prepare_typed_object_with_locale",
        )
    }
    fn describe_object(&self, object: ObjectRef) -> HalResult<Option<ComObjectDescriptor>>;
    /// Snapshot a foreign COM collection's elements via `IEnumVARIANT` (VBA
    /// `For Each`). Collecting every element up front is intentional: the
    /// returned `Vec` is the loop's iteration source, so a mid-loop `Exit For`
    /// works against the snapshot (no live enumerator is held). Object-valued
    /// elements are bound as `ObjectRef`s like any other COM result. Adapters
    /// without a real COM transport (null/wasm/replay) return a capability error
    /// by default, which the VM surfaces through normal VBA error handling.
    fn enumerate_object(&self, _object: ObjectRef) -> HalResult<Vec<Variant>> {
        variant_companion_not_overridden(CapabilityId::ComActivationDispatch, "enumerate_object")
    }
    /// The class/type name VBA's `TypeName` reports for a COM object — e.g.
    /// `"Dictionary"` for a `Scripting.Dictionary`. `None` when the adapter
    /// cannot determine it (no COM transport, or the object exposes no usable
    /// type identity), in which case the caller keeps the generic `"Object"`.
    fn object_type_name(&self, _object: ObjectRef) -> HalResult<Option<String>> {
        Ok(None)
    }
    /// A reflected zero-argument default value, when this adapter supplies one.
    /// Information built-ins such as VarType inspect its type without replacing the
    /// original object argument. None leaves an object without this reflection intact.
    fn object_default_value(&self, _object: ObjectRef) -> HalResult<Option<Variant>> {
        Ok(None)
    }
    /// Call a member of a COM object over the runtime cell (step 8 of the VARIANT-layout
    /// programme): ByVal argument cells are borrowed, ByRef arguments are `VT_BYREF` references
    /// the callee writes through, and the result moves into the returned cell.
    ///
    /// The default serves objects that are still runtime handles (portable objects, and foreign
    /// objects until they are all their interface pointers): it sends the dynamic request and
    /// writes each returned ByRef value through its reference.
    fn invoke_object(
        &self,
        object: &ObjectRef,
        member: calcvba_com::call::ComMember<'_>,
        kind: calcvba_com::call::ComCallKind,
        args: &[calcvba_com::call::ComArg<'_>],
    ) -> HalResult<Variant> {
        invoke_object_by_request(self, object, member, kind, args)
    }
    /// Call the compiler-selected interface member (early bound) over the runtime cells, with
    /// the argument shapes of [`Self::invoke_object`]. The default marshals through
    /// [`Self::invoke_early_bound`] and writes each returned ByRef value through its reference.
    fn invoke_early_bound_object(
        &self,
        object: &ObjectRef,
        member: &TypeLibMemberMetadata,
        args: &[calcvba_com::call::ComArg<'_>],
    ) -> HalResult<Variant> {
        invoke_early_bound_object_by_request(self, object, member, args)
    }
    /// Advise a WithEvents sink for the source interface `interface` (an IID in registry form,
    /// from the declared type's type library) on `source`; the sink hands each event to the
    /// running program's executor (`calcvba_runtime::events`) for subscription `key`. Dropping the
    /// returned connection unadvises it. The default has no event transport: VBA error 459.
    fn advise_events(
        &self,
        _source: &ObjectRef,
        _interface: &str,
        _key: u64,
    ) -> HalResult<Box<dyn calcvba_com::call::ComEventConnection>> {
        Err(HalError::adapter_fault(
            HalProfileId::Null,
            CapabilityId::ComActivationDispatch,
            "advise_events",
            "this host has no COM event transport",
        )
        .with_host_error_code(459))
    }
    /// A `For Each` over a COM object, one item at a time. The default enumerates through
    /// [`Self::enumerate_object`].
    fn object_enumerator(
        &self,
        object: &ObjectRef,
    ) -> HalResult<Box<dyn calcvba_com::call::ComEnumerator>> {
        struct Items(std::vec::IntoIter<Variant>);
        impl calcvba_com::call::ComEnumerator for Items {
            fn next_item(&mut self) -> Result<Option<Variant>, calcvba_com::call::ComFault> {
                Ok(self.0.next())
            }
        }
        Ok(Box::new(Items(
            self.enumerate_object(object.clone())?.into_iter(),
        )))
    }
    fn dispatch_invoke_variant(&self, _request: &ComInvokeRequest) -> HalResult<Variant> {
        variant_companion_not_overridden(
            CapabilityId::ComActivationDispatch,
            "dispatch_invoke_variant",
        )
    }
    fn dispatch_invoke_dynamic_variant(&self, _request: &DynamicCallRequest) -> HalResult<Variant> {
        variant_companion_not_overridden(
            CapabilityId::ComActivationDispatch,
            "dispatch_invoke_dynamic_variant",
        )
    }
    /// Dynamic dispatch that also returns per-argument write-back values for
    /// `[out]`/`[in,out]` COM parameters — `Some(value)` for an argument the
    /// callee modified, aligned to `request.args`. The default returns no
    /// write-backs (value-only); a host with COM out-param support overrides this.
    /// The caller (vm3) applies a write-back only to a `ByRef` call-site slot.
    fn dispatch_invoke_dynamic_variant_with_writebacks(
        &self,
        request: &DynamicCallRequest,
    ) -> HalResult<(Variant, Vec<Option<Variant>>)> {
        Ok((self.dispatch_invoke_dynamic_variant(request)?, Vec::new()))
    }
    /// Invoke the compiler-selected interface member. Native Windows adapters must
    /// use its IID, slot and wire signature, without name lookup or Invoke fallback
    /// for dual interfaces. Pure dispinterfaces use an explicit fixed-DISPID call.
    /// Portable hosts may provide an explicit typed object adapter. Missing support
    /// is an error; this default deliberately never delegates to dynamic dispatch.
    fn invoke_early_bound(
        &self,
        _object: ObjectRef,
        _member: &TypeLibMemberMetadata,
        _args: &[calcvba_com::DynamicCallArg],
    ) -> HalResult<calcvba_runtime::RuntimeCallResult> {
        variant_companion_not_overridden(CapabilityId::ComActivationDispatch, "invoke_early_bound")
    }
    fn subscribe_event(
        &self,
        object: ObjectRef,
        event: ComMemberToken,
    ) -> HalResult<ComSubscriptionToken>;
    fn unsubscribe_event_variant(&self, _subscription: ComSubscriptionToken) -> HalResult<Variant> {
        variant_companion_not_overridden(
            CapabilityId::ComActivationDispatch,
            "unsubscribe_event_variant",
        )
    }
    fn poll_event_callback(&self) -> HalResult<Option<ComCallbackPayload>>;
    fn event_callback_subscription(
        &self,
        callback: ComCallbackToken,
    ) -> HalResult<ComSubscriptionToken>;
    fn event_callback_arity(&self, callback: ComCallbackToken) -> HalResult<usize>;
    fn event_callback_variant(
        &self,
        _callback: ComCallbackToken,
        _index: usize,
    ) -> HalResult<Variant> {
        variant_companion_not_overridden(
            CapabilityId::ComActivationDispatch,
            "event_callback_variant",
        )
    }
    fn release_event_callback_variant(&self, _callback: ComCallbackToken) -> HalResult<Variant> {
        variant_companion_not_overridden(
            CapabilityId::ComActivationDispatch,
            "release_event_callback_variant",
        )
    }
    fn resolve_typelib_reference(
        &self,
        request: &TypeLibResolveRequest,
    ) -> HalResult<TypeLibResolvedIdentity>;
    fn load_typelib_metadata(
        &self,
        identity: &TypeLibResolvedIdentity,
    ) -> HalResult<TypeLibMetadataBlob>;
    fn invalidate_typelib_cache(
        &self,
        scope: TypeLibCacheScope,
        reference_name: Option<&str>,
    ) -> HalResult<Variant>;

    /// `(vtable_call_count, idispatch_call_count)`: how many early-bound member
    /// calls this adapter has dispatched through the COM vtable fast path versus
    /// `IDispatch::Invoke` so far. A host test reads this to prove which transport
    /// carried a given member under a `PreferVtable` policy. Adapters with no real
    /// COM transport (deterministic / null / wasm) report `(0, 0)`.
    fn com_dispatch_transport_counts(&self) -> (u64, u64) {
        (0, 0)
    }
}

pub trait TimeLocaleHal {
    fn date_serial_now_variant(&self) -> HalResult<Variant> {
        variant_companion_not_overridden(CapabilityId::TimeLocale, "date_serial_now_variant")
    }
    fn time_serial_now_variant(&self) -> HalResult<Variant> {
        variant_companion_not_overridden(CapabilityId::TimeLocale, "time_serial_now_variant")
    }
    fn timer_ticks_variant(&self) -> HalResult<Variant> {
        variant_companion_not_overridden(CapabilityId::TimeLocale, "timer_ticks_variant")
    }
}

pub trait DynamicLinkHal {
    /// Resolves descriptor metadata into an invocation binding token.
    fn bind_descriptor(&self, descriptor: &DynLinkDescriptorView<'_>) -> HalResult<BindingHandle> {
        Ok(descriptor.symbol.raw().into())
    }

    /// Variant-native multi-argument invoke path.
    fn invoke_bound_variants(
        &self,
        _binding: BindingHandle,
        _args: &[Variant],
    ) -> HalResult<(Variant, Vec<Variant>)> {
        variant_companion_not_overridden(CapabilityId::DynamicLinking, "invoke_bound_variants")
    }

    /// Descriptor-driven Variant-native multi-arg invoke path.
    fn invoke_descriptor_variants(
        &self,
        _descriptor: &DynLinkDescriptorView<'_>,
        _args: &[Variant],
    ) -> HalResult<(Variant, Vec<Variant>)> {
        variant_companion_not_overridden(CapabilityId::DynamicLinking, "invoke_descriptor_variants")
    }

    /// Calls a `Declare` with argument cells (design doc, step 9): ByVal arguments are borrowed
    /// values; ByRef arguments, and a String variable passed to a ByVal String parameter (for
    /// its copy-back), are `VT_BYREF` references to the caller's storage. The callee writes
    /// through the references; the result is returned.
    ///
    /// The default serves hosts without a direct marshaller: it sends the values to
    /// [`Self::invoke_descriptor_arguments`] (references to one storage share a ByRef identity)
    /// and writes each returned value through its reference.
    fn invoke_declare(
        &self,
        descriptor: &DynLinkDescriptorView<'_>,
        args: &[calcvba_com::call::ComArg<'_>],
    ) -> HalResult<Variant> {
        invoke_declare_by_values(self, descriptor, args)
    }

    /// Values plus canonical caller-storage identities. Repeated native ByRef
    /// slots must share storage; equal values alone never establish aliasing.
    /// Older adapters remain usable for distinct slots, and decline repeated
    /// aliases before execution rather than silently copying them independently.
    fn invoke_descriptor_arguments(
        &self,
        descriptor: &DynLinkDescriptorView<'_>,
        args: &[RuntimeCallArgument],
    ) -> HalResult<(Variant, Vec<Variant>)> {
        let mut slots = std::collections::BTreeSet::new();
        for (index, arg) in args.iter().enumerate() {
            if descriptor.param_by_ref.get(index) == Some(&true)
                && let Some(slot) = arg.by_ref
                && !slots.insert(slot.id)
            {
                return variant_companion_not_overridden(
                    CapabilityId::DynamicLinking,
                    "invoke_descriptor_arguments with repeated ByRef aliases",
                );
            }
        }
        let values = args.iter().map(|arg| arg.value.clone()).collect::<Vec<_>>();
        self.invoke_descriptor_variants(descriptor, &values)
    }

    /// Variant-native symbol-token invoke path retained for no-descriptor
    /// VM/JIT external call sites.
    fn invoke_symbol_variant(&self, _symbol: DynLinkSymbol, _arg: &Variant) -> HalResult<Variant> {
        variant_companion_not_overridden(CapabilityId::DynamicLinking, "invoke_symbol_variant")
    }

    /// The OS last-error code captured immediately after the most recent native
    /// `Declare` call on this adapter — what VBA's `Err.LastDllError` reads. `0` for
    /// adapters that make no real native call (deterministic / null / wasm), or before
    /// any native call has run.
    fn last_dll_error(&self) -> i32 {
        0
    }
}

pub trait DiagnosticsHal {
    fn emit_variant(&self, _code: Variant, _payload: Variant) -> HalResult<Variant> {
        variant_companion_not_overridden(CapabilityId::DiagnosticsTelemetry, "emit_variant")
    }
    /// Show one Immediate window line.
    fn debug_print_variant(&self, _text: Variant) -> HalResult<Variant> {
        variant_companion_not_overridden(CapabilityId::DiagnosticsTelemetry, "debug_print_variant")
    }
    /// The Immediate window's insertion column (0 at the start of a line) that
    /// `Debug.Print` lays its output list out from: a trailing `;` or `,` leaves the
    /// insertion point after the text it printed.
    fn debug_print_column(&self) -> usize {
        0
    }
    /// `Debug.Print`'s laid-out output: each `\r\n` ends an Immediate line; text after
    /// the last one stays on the open line, which a later `Debug.Print` continues.
    /// Without an open line of its own a host shows that text as a line.
    fn debug_write_variant(&self, text: Variant) -> HalResult<Variant> {
        let text = text.as_bstr().map(|text| text.as_str()).unwrap_or_default();
        let text = text.strip_suffix("\r\n").unwrap_or(&text);
        let mut result = Variant::from_i32(0);
        for line in text.split("\r\n") {
            result = self.debug_print_variant(Variant::from_string(line))?;
        }
        Ok(result)
    }
}

pub trait ProjectCatalogHal {
    fn list_projects(&self) -> HalResult<Vec<ProjectDescriptor>>;
    fn get_project(&self, project_name: &str) -> HalResult<ProjectDescriptor>;
}

pub trait ProjectReferenceHal {
    fn list_references(&self, project_name: &str) -> HalResult<Vec<ProjectReferenceDescriptor>>;
    fn resolve_reference(
        &self,
        reference: &ProjectReferenceDescriptor,
    ) -> HalResult<ResolvedProjectReference>;
}

pub trait ProjectMutationHal {
    fn attach_host_extension_module(&self, change: &HostExtensionModuleChange) -> HalResult<()>;
}

#[cfg(test)]
mod native_argument_tests {
    use super::*;
    use calcvba_runtime::RuntimeByRefSlot;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct LegacyAdapter(AtomicUsize);
    impl DynamicLinkHal for LegacyAdapter {
        fn invoke_descriptor_variants(
            &self,
            _: &DynLinkDescriptorView<'_>,
            args: &[Variant],
        ) -> HalResult<(Variant, Vec<Variant>)> {
            self.0.fetch_add(1, Ordering::Relaxed);
            Ok((args[0].clone(), args.to_vec()))
        }
    }

    #[test]
    fn legacy_adapter_declines_repeated_aliases_before_execution() {
        let adapter = LegacyAdapter(AtomicUsize::new(0));
        let descriptor = DynLinkDescriptorView {
            descriptor_id: 1,
            declared_name: "Probe",
            library: "unused.dll",
            alias: "Probe",
            ordinal_alias: false,
            symbol: 1.into(),
            marshal_lane: "m1-native-ffi",
            calling_convention: "platform-default",
            selection_policy: "case-insensitive-canonical",
            param_count: 2,
            param_types: &["Long".into(), "Long".into()],
            param_by_ref: &[true, true],
            return_type: None,
            return_record_layout: None,
        };
        let arg =
            |id| RuntimeCallArgument::by_ref(Variant::from_i32(1), RuntimeByRefSlot::new(id, None));
        assert!(
            adapter
                .invoke_descriptor_arguments(&descriptor, &[arg(0), arg(0)])
                .is_err()
        );
        assert_eq!(adapter.0.load(Ordering::Relaxed), 0);
        assert!(
            adapter
                .invoke_descriptor_arguments(&descriptor, &[arg(0), arg(1)])
                .is_ok()
        );
        assert_eq!(adapter.0.load(Ordering::Relaxed), 1);
    }
}
