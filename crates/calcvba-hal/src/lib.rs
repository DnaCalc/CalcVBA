//! calcvba-hal: host abstraction contracts, profile adapters, and conformance harness.

pub mod adapters;
pub mod callbacks;
pub mod capability;
pub mod dynamic_bridge;
pub mod error;
mod file_open;
pub mod host_objects;
pub mod model;
pub mod output_tap;
pub mod outside;
pub mod project;
pub mod traits;
pub mod wait;

pub use capability::{
    AuditCount, AuditHandle, AuditRecord, AuditSnapshot, Capability, CapabilitySet, Decision,
    POLICY_DENIED_CODE, PolicyHost, PolicyMode, authorize_host_operation,
};
pub use dynamic_bridge::HalComDynamicBridge;
pub use error::{HalError, HalErrorKind, HalResult};
pub use model::{
    CapabilityDescriptor, CapabilityId, ComInvocationStrategy, HalDescriptor, HalProfileId,
    HalRuntimeClass, HostPolicy, UiVirtualizationMode, UnsupportedFeatureMode, WasmRuntimeClass,
    host_backed_mode_active, host_backed_profile_matches_host,
};
pub use output_tap::{
    HostOutputChannel, HostOutputTap, ThreadOutputTapGuard, install_thread_output_tap,
};
pub use outside::{
    CallRecording, OutsideArgument, OutsideCall, OutsideRequest, SourceBinding, SourceLocation,
};
pub use project::{
    HostExtensionModuleChange, InMemoryProjectCatalog, ProjectCallbackError, ProjectCallbackResult,
    ProjectDescriptor, ProjectDescriptorKind, ProjectReferenceDescriptor, ProjectReferenceKind,
    ResolvedProjectReference,
};
pub use traits::{
    ComHal, ConsoleHal, DiagnosticsHal, DynLinkDescriptorView, DynamicLinkHal, EventPumpHal,
    FileSystemHal, HostServices, InputBoxCall, MsgBoxCall, ProcessEnvHal, ProjectCatalogHal,
    ProjectMutationHal, ProjectReferenceHal, TimeLocaleHal, TypeLibCacheScope,
    TypeLibEventDispatchPath, TypeLibEventMetadata, TypeLibMemberMetadata, TypeLibMetadataBlob,
    TypeLibResolveRequest, TypeLibResolvedIdentity, UiInteractionHal,
};
