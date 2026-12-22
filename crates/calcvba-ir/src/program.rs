//! Program structure: parameters, locals, globals, functions, classes, and the
//! whole compilation unit ([`OxProgram`]).
//!
//! Cross-bundle, event, declare, and COM-export metadata are reused verbatim from
//! `calcvba_bundle`/`calcvba_com` — these are stable contracts CalcVBA IR does not re-model. The
//! *typed COM interface table* ([`crate::com`]) is the one organizing structure CalcVBA IR
//! adds, carried here as [`OxProgram::com_interfaces`].

use serde::{Deserialize, Serialize};

use calcvba_bundle::{
    ArrayElementType, BundleExport, BundleImport, ComClassExport, EventRoute,
    ExternalCallDescriptor, ProcedureKind, ProjectMemberKind,
};

use calcvba_com::TypeLibMemberMetadata;

use crate::com::{ComInterface, ComMethodRef};
use crate::ids::{BlockId, FuncId, LocalId};
use crate::inst::{CalcAsNew, CalcBlock};
use crate::ty::{CalcTy, IfaceId, RecordLayoutId};
use crate::value::CalcConst;

/// Parameter-specific facts for a [`OxLocal`] that is a procedure parameter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CalcParamInfo {
    /// Source-level `Optional` marker. Omitted defaults are bound by the caller,
    /// but package/runtime descriptor consumers still need the signature fact.
    #[serde(default)]
    pub optional: bool,
    /// Callee-side `ByRef` declaration (the *caller* decides actual aliasing).
    pub by_ref: bool,
    /// A trailing `ParamArray`.
    pub variadic: bool,
    /// The `Optional` parameter's declared default (`= 3`): the folded constant, already in the
    /// declared type where the symbol layer converts it (`Optional n As Long = 5` is Long 5). A
    /// call the binder sees fills it in; where a call leaves the parameter out (late bound,
    /// `CallByName`, an explicit `,`), the callee's frame starts with it, put through the
    /// parameter's store conversion as the binder's fill is. An omitted Variant parameter
    /// without one is Missing; a typed one is its type's zero.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<CalcConst>,
}

impl CalcParamInfo {
    /// The parameter declares a default value.
    pub fn has_default(&self) -> bool {
        self.default.is_some()
    }
}

/// A frame-local typed variable (indexed by [`LocalId`]). Parameters occupy the
/// first `param_count` locals of a function, in order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CalcLocal {
    pub name: String,
    pub ty: CalcTy,
    /// Element layout for declared array slots. This comes from the binder's
    /// target-aware metadata and preserves source-level array facts that are not
    /// otherwise represented by a scalar `OxTy`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub array_element: Option<ArrayElementType>,
    /// `Some` if this local is a parameter.
    pub param: Option<CalcParamInfo>,
    /// Address-taken (`VarPtr`/`StrPtr`) or aliased ByRef into a project proc — must
    /// stay in an addressable memory cell (a backend must not SSA-promote it). Set
    /// by the elaboration pass.
    pub escaped: bool,
}

/// A module-level typed global (indexed by [`crate::ids::GlobalId`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CalcGlobal {
    pub name: String,
    pub ty: CalcTy,
    /// Element layout for declared array slots; see [`OxLocal::array_element`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub array_element: Option<ArrayElementType>,
}

/// A compiled procedure: its typed frame and its basic-block CFG.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CalcFunc {
    pub name: String,
    pub kind: ProcedureKind,
    /// Frame locals (parameters first), indexed by [`LocalId`].
    pub locals: Vec<CalcLocal>,
    /// Compiler temporaries, indexed by [`crate::ids::TempId`].
    #[serde(default)]
    pub temps: Vec<CalcTy>,
    /// How many of `locals` are parameters.
    pub param_count: usize,
    /// The local holding the function/property-get result (`None` for a `Sub`).
    pub return_local: Option<LocalId>,
    /// Basic blocks, indexed by [`BlockId`].
    pub blocks: Vec<CalcBlock>,
    /// The entry block.
    pub entry: BlockId,
    /// Where the function's code comes from, for diagnostics.
    #[serde(default, skip_serializing_if = "FuncLines::is_empty")]
    pub lines: FuncLines,
}

/// The module that declares a function and the source line of each of its blocks. Empty for a
/// compiler-generated function and for a program built without source.
///
/// Lines are no part of the code: a function moved down its module by an edit above it is equal
/// to what it was, so a debugger's edit can go on in it.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FuncLines {
    pub module: String,
    /// Parallel to the function's blocks: the 1-based line of the statement whose code the block
    /// holds, 0 for a block that holds none.
    pub blocks: Vec<u32>,
}

impl PartialEq for FuncLines {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl Eq for FuncLines {}

impl FuncLines {
    pub fn is_empty(&self) -> bool {
        self.module.is_empty()
    }

    /// The module and line of the statement whose code `block` holds.
    pub fn at(&self, block: BlockId) -> Option<(&str, u32)> {
        let line = *self.blocks.get(block.0)?;
        (line != 0).then_some((self.module.as_str(), line))
    }
}

/// A late-bound-callable member of a project class.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CalcClassMethod {
    #[serde(default)]
    pub externally_visible: bool,
    pub name: String,
    pub kind: ProjectMemberKind,
    pub proc: FuncId,
    /// COM/VBA dispatch id assigned by the project export surface, when this
    /// class member is part of that surface.
    #[serde(default)]
    pub dispid: Option<i32>,
    /// Dual-interface vtable slot assigned by the project export surface, when
    /// this class member is part of that surface.
    #[serde(default)]
    pub vtable_slot: Option<u16>,
    pub is_default_member: bool,
    #[serde(default)]
    pub is_enumerator_member: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CalcClassAsNewField {
    /// Stable per-class instance-field token.
    pub field: i32,
    /// Activation target for this field's `As New` declaration.
    pub binding: CalcAsNew,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CalcClassField {
    #[serde(default)]
    pub externally_visible: bool,
    pub name: String,
    /// Stable per-class instance-field token used by field get/set instructions.
    pub token: i32,
    pub ty: CalcTy,
    /// Element layout for declared array fields.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub array_element: Option<ArrayElementType>,
    /// COM/VBA dispatch id assigned to this public field's property accessors, if public.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dispid: Option<i32>,
    /// Dual-interface vtable slot for the public field's PropertyGet accessor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub get_vtable_slot: Option<u16>,
    /// Dual-interface vtable slot for the public field's PropertyLet accessor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub put_vtable_slot: Option<u16>,
    /// Dual-interface vtable slot for the public field's PropertySet accessor (Object/Variant fields).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub putref_vtable_slot: Option<u16>,
}

/// A declared `Event` member on a project class.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CalcClassEvent {
    pub name: String,
    pub event_id: i32,
    pub callback_arity: u8,
    pub externally_visible: bool,
}

/// A project class: lifecycle hooks, late-bound member table, implemented interfaces.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CalcClass {
    pub name: String,
    /// Public type name of an engine-supplied class; ordinary classes use `name`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_type_name: Option<String>,
    /// True for a `VB_PredeclaredId = True` class whose name denotes a singleton
    /// default instance.
    #[serde(default)]
    pub predeclared: bool,
    pub initialize: Option<FuncId>,
    pub terminate: Option<FuncId>,
    #[serde(default)]
    pub fields: Vec<CalcClassField>,
    pub methods: Vec<CalcClassMethod>,
    #[serde(default)]
    pub events: Vec<CalcClassEvent>,
    #[serde(default)]
    pub as_new_fields: Vec<CalcClassAsNewField>,
    /// Display names of `Implements`ed interfaces (for `TypeOf`/`Set` and typed
    /// interface dispatch).
    pub implements: Vec<String>,
}

impl CalcClass {
    pub fn type_name(&self) -> &str {
        self.runtime_type_name.as_deref().unwrap_or(&self.name)
    }
}

/// A complete compilation unit in CalcVBA IR — the typed, CFG-structured program shape.
/// vm3 interprets it; the Cranelift backend lowers it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct CalcProgram {
    /// Procedures, indexed by [`FuncId`].
    pub funcs: Vec<CalcFunc>,
    /// Module globals, indexed by [`crate::ids::GlobalId`].
    pub globals: Vec<CalcGlobal>,
    /// Project classes, indexed by [`crate::ty::ClassId`].
    pub classes: Vec<CalcClass>,
    /// UDT record layouts, indexed by [`RecordLayoutId`]. Each entry is the recursive
    /// field layout used by the runtime `VbaRecord` carrier.
    #[serde(default)]
    pub record_layouts: Vec<Vec<ArrayElementType>>,
    /// Parallel source-case UDT names, indexed by [`RecordLayoutId`] (empty string for
    /// anonymous nested record entries). Preserves nominal UDT identity for COM `IRecordInfo`.
    #[serde(default)]
    pub record_names: Vec<String>,
    /// Entry procedure (`None` ⇒ `Main` or the first proc).
    pub entry: Option<FuncId>,
    /// Hidden once-per-run global/static initializer.
    pub global_initializer: Option<FuncId>,
    /// This unit's name (its project name) — the key cross-bundle imports use.
    pub unit_name: String,
    /// WithEvents event routes (reused verbatim from the bundle).
    pub event_routes: Vec<EventRoute>,
    /// `Declare Lib` external-call descriptors, keyed by `descriptor_id`.
    pub external_calls: Vec<ExternalCallDescriptor>,
    /// COM-server export descriptors (hosting metadata).
    pub com_class_exports: Vec<ComClassExport>,
    /// Typed COM interface table, indexed by [`crate::ty::IfaceId`]: one entry per
    /// referenced/served COM interface (the canonical `calcvba_com::TypeLibInterfaceMetadata`
    /// grouping, with its full typed member descriptors) and per project `Implements`
    /// interface a typed object value can name. Persisted in the `.oxi` image so vm3/JIT make
    /// typed COM calls with no typelib re-resolution. An early-bound call
    /// ([`crate::inst::OxInst::ComCallEarly`]) names a member here via
    /// [`crate::com::ComMethodRef`]; resolve it with [`OxProgram::com_method`].
    pub com_interfaces: Vec<ComInterface>,
    /// Public members exported for cross-bundle references.
    pub exports: Vec<BundleExport>,
    /// Cross-bundle references this unit makes, indexed by [`crate::ids::ImportId`].
    pub imports: Vec<BundleImport>,
    /// Optional project ANSI code page (e.g. 1252, 1251, 932).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codepage: Option<u16>,
    /// Whether the project is written in VBA for Mac.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub mac_dialect: bool,
}

impl CalcProgram {
    /// The source interface (IID) the `WithEvents` variable of `binding` listens to; `None` when
    /// the source is a project class.
    pub fn com_event_interface(&self, binding: i32) -> Option<&str> {
        self.event_routes
            .iter()
            .filter(|route| route.binding == binding)
            .find_map(|route| route.native.as_ref()?.connection_point_iid.as_deref())
    }

    /// The exact imported interface identity for a retained nominal type name.
    pub fn named_interface_iid(&self, name: &str) -> Option<[u8; 16]> {
        let exact = self
            .com_interfaces
            .iter()
            .any(|interface| interface.name().eq_ignore_ascii_case(name));
        let mut selected = None;
        for interface in &self.com_interfaces {
            if !(if exact {
                interface.name().eq_ignore_ascii_case(name)
            } else {
                !name.contains('.')
                    && interface
                        .name()
                        .rsplit('.')
                        .next()
                        .is_some_and(|bare| bare.eq_ignore_ascii_case(name))
            }) {
                continue;
            }
            let crate::com::ComInterface::Com(metadata) = interface else {
                continue;
            };
            let iid = metadata.iid?;
            let mut bytes = [0; 16];
            bytes[..4].copy_from_slice(&iid.data1.to_le_bytes());
            bytes[4..6].copy_from_slice(&iid.data2.to_le_bytes());
            bytes[6..8].copy_from_slice(&iid.data3.to_le_bytes());
            bytes[8..].copy_from_slice(&iid.data4);
            if selected.is_some_and(|old| old != bytes) {
                return None;
            }
            selected = Some(bytes);
        }
        selected
    }
    /// An empty program.
    pub fn empty() -> Self {
        Self::default()
    }

    /// The interface-table entry named by an [`IfaceId`], if in range.
    pub fn com_interface(&self, id: IfaceId) -> Option<&ComInterface> {
        self.com_interfaces.get(id.0)
    }

    /// Resolve a [`ComMethodRef`] to its typed member descriptor. Returns `None` if
    /// the interface index is out of range, the entry is a project (non-COM)
    /// interface, or the member index is out of range.
    pub fn com_method(&self, method: ComMethodRef) -> Option<&TypeLibMemberMetadata> {
        self.com_interface(method.iface)?
            .com_members()?
            .get(method.member)
    }

    /// The recursive field layout for a UDT record type.
    pub fn record_layout(&self, id: RecordLayoutId) -> Option<&[ArrayElementType]> {
        self.record_layouts.get(id.0).map(Vec::as_slice)
    }

    /// The declared source-case name for a UDT record type, when recorded.
    pub fn record_name(&self, id: RecordLayoutId) -> Option<&str> {
        self.record_names
            .get(id.0)
            .map(String::as_str)
            .filter(|name| !name.is_empty())
    }
}

#[doc(hidden)]
pub use self::{
    CalcClass as OxClass, CalcClassAsNewField as OxClassAsNewField, CalcClassEvent as OxClassEvent,
    CalcClassField as OxClassField, CalcClassMethod as OxClassMethod, CalcFunc as OxFunc,
    CalcGlobal as OxGlobal, CalcLocal as OxLocal, CalcParamInfo as OxParamInfo,
    CalcProgram as OxProgram,
};
