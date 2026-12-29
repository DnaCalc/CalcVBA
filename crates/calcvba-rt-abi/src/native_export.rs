//! Header of the per-image, single-owner native-library state. Generated code
//! addresses globals immediately after this header; no procedure lookup occurs.
#[repr(C)]
pub struct Context {
    pub remaining_blocks: u64,
    pub depth: u32,
    /// 0: uninitialised, -1: initialising, -2: ready, positive: failed VBA code.
    pub initialization: i32,
    pub error_source: *const u8,
    pub error_source_len: usize,
    pub error_description: *const u8,
    pub error_description_len: usize,
    pub error_number: i32,
    pub custom_error: u32,
    /// Owned error text retained past the activation that raised it.
    pub error_owner: *mut core::ffi::c_void,
    /// Borrowed String() boundary cells of the active public wrapper.
    pub string_array_cells: *const usize,
    pub string_array_count: usize,
    pub string_array_encoding: u32,
    /// Runtime library/host services, created on demand outside the loader lock.
    pub services: *mut core::ffi::c_void,
}

pub const WRONG_THREAD: i32 = 1444;
pub const E_WRONG_THREAD: i32 = 0x8001010eu32 as i32;

/// Native COM hosting metadata contains entry names and identities, never VBA
/// instructions. The EXE resolves these compiled exports in its own image.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct NativeComServer {
    /// The type library beside the program.
    pub libid: String,
    pub version_major: u16,
    pub version_minor: u16,
    pub classes: Vec<NativeComClass>,
}
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct NativeComClass {
    pub name: String,
    pub prog_id: String,
    pub clsid: String,
    pub iid: String,
    pub constructor: String,
    pub release: String,
    pub entries: Vec<String>,
    pub single_use: bool,
}

/// What a compiled in-process COM server (`OutputType=ComLibrary`) adds to its public
/// classes' own metadata: their COM identities, and for each member of the dual interface
/// the position of its compiled entry in the image's entry table and that entry's Automation
/// signature. Member and parameter names come from the class metadata every native image
/// has. The image holds this as JSON; it has no VBA instructions.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct NativeComLibrary {
    pub classes: Vec<NativeComLibraryClass>,
}
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct NativeComLibraryClass {
    pub name: String,
    pub clsid: String,
    /// The class's default dual interface.
    pub iid: String,
    /// Entry-table index of the compiled `New` of the class; `None` for a class that is
    /// public but not creatable, which has no class object.
    pub constructor: Option<u32>,
    /// In dual-interface order: member `n` is vtable slot `7 + n`.
    pub members: Vec<NativeComMember>,
    /// The public classes this class `Implements`, each a further interface of its instances.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub interfaces: Vec<NativeComInterface>,
}
/// An interface a class `Implements`: the default interface of another public class, with
/// this class's compiled `Interface_Member` procedures behind it.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct NativeComInterface {
    /// The implemented class.
    pub name: String,
    /// That class's default interface.
    pub iid: String,
    /// In the interface's order: member `n` is vtable slot `7 + n`. An entry's first
    /// argument is the interface pointer, whose second word is the object.
    pub members: Vec<NativeComMember>,
}
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct NativeComMember {
    pub name: String,
    pub dispid: i32,
    /// `DISPATCH_METHOD` 1, `DISPATCH_PROPERTYGET` 2, `DISPATCH_PROPERTYPUT` 4 or
    /// `DISPATCH_PROPERTYPUTREF` 8.
    pub kind: u16,
    /// Entry-table index of the compiled vtable entry.
    pub entry: u32,
    /// Each parameter's `VARTYPE`, with `VT_BYREF` (0x4000) for a ByRef parameter.
    pub parameters: Vec<u16>,
    /// The result's `VARTYPE`; `None` for a Sub or a property put.
    pub result: Option<u16>,
}

/// The typed status of `End` in native code: the run ends at once, past every `On Error`
/// handler. No VBA error number takes it (`Err.Raise` turns a number above 65535 into error 5).
pub const END_STATUS: i32 = 0x1_0000;
/// The `cvb_error_control` action a native `End` runs before it unwinds: the objects the run
/// destroys from then on until the reset get no `Class_Terminate`. A template without it
/// answers error 5, which `End` ignores.
pub const ERROR_CONTROL_END: u32 = 8;
/// A template's `cvb_template_features` bit: its `cvb_error_control` takes
/// [`ERROR_CONTROL_END`]. The finished template's helper manifest records the bits; a build
/// whose `End` can reach a `Class_Terminate` needs this one.
pub const TEMPLATE_FEATURE_END: u32 = 1;
/// The error a native export's caller gets for a call that ran `End`: 40040, the 0x800A9C68
/// Excel's `Application.Run` raises for a procedure that ran End.
pub const ENDED_ERROR: i32 = 40040;

pub fn hresult(code: i32) -> i32 {
    match code {
        0 => 0,
        WRONG_THREAD => E_WRONG_THREAD,
        code if code < 0 => code,
        code => (0x800a0000 | (code as u32 & 0xffff)) as i32,
    }
}

/// Retained member-call metadata for native cells. This contains imported COM
/// ABI descriptors and argument ownership facts, never executable source/IR.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct NativeMemberCall {
    pub receiver_kind: u32,
    pub result_kind: u32,
    pub binding: NativeMemberBinding,
    pub arguments: Vec<NativeMemberArgument>,
}
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub enum NativeMemberBinding {
    Early {
        member: Box<calcvba_com::TypeLibMemberMetadata>,
        interfaces: Vec<calcvba_com::TypeLibInterfaceMetadata>,
    },
    Late {
        name: Option<String>,
        kind: calcvba_com::TypeLibMemberInvokeKind,
    },
    CallByName,
}
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct NativeMemberArgument {
    pub kind: u32,
    pub by_ref: bool,
    pub omitted: bool,
    pub name: Option<String>,
}
