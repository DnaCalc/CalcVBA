//! calcvba-runtime: VBA's runtime semantics over the Automation values of `calcvba-automation`,
//! which it re-exports at their historical paths (`calcvba_runtime::variant`, `::bstr`,
//! `::safe_array`, ...).

pub mod address;
pub mod alloc;
pub mod ansi;
pub mod arithmetic;
pub use calcvba_automation::bstr;
pub mod builtins;
pub mod calendar;
pub mod call_frame;
pub mod callback_thunks;
pub mod class_descriptor;
pub mod class_dispatch;
pub mod coerce;
pub mod collection;
pub use calcvba_automation::com;
pub use calcvba_automation::com_record;
pub mod date;
pub mod date_text;
pub use calcvba_automation::decimal;
pub use calcvba_automation::extended;
pub mod events;
pub use calcvba_automation::live_counters;
mod listener;
pub mod local_time;
pub mod object_owner;
pub mod object_ref;
pub use calcvba_automation::oleaut;
pub mod pointer_helpers;
pub mod pow;
pub mod regional;
pub use calcvba_automation::safe_array;
pub mod stand_in;
pub mod string_compare;
pub use calcvba_automation::value_types;
pub use calcvba_automation::variant;
pub mod vba_date;
pub mod vba_error;
pub mod vba_radix;
pub mod win32_declare;
pub use calcvba_automation::vba_record;

pub use bstr::Utf16String;
pub use call_frame::{
    RuntimeByRefSlot, RuntimeByRefWriteback, RuntimeCallArgument, RuntimeCallContext,
    RuntimeCallError, RuntimeCallFrame, RuntimeCallKind, RuntimeCallResult, RuntimeCallSelector,
    RuntimeCallSource, RuntimeNamedArgument,
};
pub use callback_thunks::{
    CallbackExecutor, CallbackRegistration, CallbackSignature, CallbackThunkError, CallbackType,
    register_callback, register_callback_with_signature,
};
pub use class_descriptor::{
    RuntimeClassActivationSpec, RuntimeClassAsNewFieldSpec, RuntimeClassFieldSpec,
    RuntimeClassSpec, RuntimeEventSpec, RuntimeImplementedInterfaceSpec, RuntimeMemberSpec,
    RuntimeParamSpec, RuntimeProjectRecordSpec, RuntimeRecordMemberSpec,
    build_runtime_class_descriptor, default_class_interface_iid,
    default_class_source_interface_iid, default_record_type_guid, runtime_project_interface_guid,
};
pub use class_dispatch::{
    class_dual_vtable_ptr, class_dual_vtable_slot_count, current_thread_id,
    invoke_early_bound_slot, invoke_early_bound_slot_raw,
};
pub use coerce::{print_display_text, variant_to_vba_string, write_display_text};
pub use com_record::{ComRecord, ComRecordRef};
pub use decimal::Decimal96;
pub use listener::Listener;
#[cfg(any(test, feature = "live-counters"))]
pub use live_counters::current_thread_live_handle_counts;
pub use live_counters::{HandleBalance, LiveHandleCounts, live_handle_counts};
pub use object_ref::{
    Guid, IUnknownVtbl, ObjectRef, ObjectRefExt, RUNTIME_CLASS_LIFECYCLE_NONE,
    RUNTIME_GUID_ICONNECTIONPOINT, RUNTIME_GUID_ICONNECTIONPOINTCONTAINER, RUNTIME_GUID_IDISPATCH,
    RUNTIME_GUID_IUNKNOWN, RUNTIME_ICONNECTIONPOINT_INTERFACE_IDENTITY,
    RUNTIME_ICONNECTIONPOINTCONTAINER_INTERFACE_IDENTITY, RUNTIME_IDISPATCH_INTERFACE_IDENTITY,
    RUNTIME_IUNKNOWN_INTERFACE_IDENTITY, RawRuntimeIUnknown, RuntimeApartmentModel,
    RuntimeClassActivationDescriptor, RuntimeClassAsNewFieldDescriptor, RuntimeClassDescriptor,
    RuntimeClassFieldDescriptor, RuntimeClassLifecycleDescriptor, RuntimeDescriptorIssue,
    RuntimeDispatchCacheKey, RuntimeDispatchPlan, RuntimeDispatchPlanCache, RuntimeEventDescriptor,
    RuntimeInterfaceDescriptor, RuntimeInterfaceId, RuntimeInterfaceIdentity, RuntimeInterfaceKind,
    RuntimeInterfaceProjection, RuntimeLifetimePolicy, RuntimeMemberBacking,
    RuntimeMemberDescriptor, RuntimeMemberInvokeKind, RuntimeObjectIdentity,
    RuntimeParamDescriptor, RuntimeProjectClassIdentity, RuntimeRecordMemberLayout,
    RuntimeValueType,
};
pub use object_ref::{
    finish_pending_termination, has_pending_terminations, reset_pending_terminations,
    retained_parked_termination_object, take_pending_terminations,
};
pub use value_types::{BindingHandle, CurrencyValue, DynLinkSymbol, F64Subtype, F64Value};
pub use variant::{VarType, Variant, VariantCore, VariantData, WIRE_SIZE};
pub use vba_date::{
    VBA_EPOCH_DAYS_FROM_UNIX, civil_from_days, days_from_civil, days_in_month, format_general_date,
    format_write_date, is_leap_year, serial_to_hms, serial_to_ymd, ymd_to_serial,
};
pub use vba_error::default_error_message;
pub use vba_radix::{
    VbaRadixWidth, parse_vba_radix, parse_vba_radix_with_width, vba_radix_signed_value,
    vba_radix_width,
};
pub use vba_record::{
    MAX_VBA_RECORD_FIXED_ARRAY_RANK, MAX_VBA_RECORD_LAYOUT_GRAPH_DEPTH,
    MAX_VBA_RECORD_LAYOUT_GRAPH_VISITS, MAX_VBA_RECORD_SIZE, VbaRecord, VbaRecordFieldHandle,
    VbaRecordFieldKind, VbaRecordFieldLayout, VbaRecordFieldSpec, VbaRecordIdentity,
    VbaRecordLayout,
};

pub use calcvba_automation::automation_record;
