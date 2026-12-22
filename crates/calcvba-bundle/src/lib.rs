//! `calcvba-bundle` — the clean, slim execution target.
//!
//! This crate defines the *ideal* shape of the executable semantic package per
//! `docs/ARCHITECTURE.md`: a primitive instruction
//! set (`isa::Op`), one native-call form (`isa::CallNative` over
//! `native::NativeImplId`), and the metadata that makes a program runnable and
//! JIT-targetable. It is built on the `calcvba-runtime` value substrate and has no
//! dependency on the legacy compiler crate.
//!
//! The `coreir` tree is the front-end's resolved program shape (`calcvba-bind` builds it; the
//! vm3 path elaborates it to OxIR). The `Bundle`/`Op`/`ProcedureDescriptor` machine that follows
//! is no longer a `CoreProgram → Bundle` lowering target — the `Op`-bundle interpreter (vm2) and
//! its `linearize` lowering + `.oxb` package have been retired. What remains of the `Op` machine
//! is the hand-authored synthetic `VBA` library bundle ([`vba_library::vba_library_bundle`]),
//! which vm3 reads to resolve built-in library functions; the `Bundle`/`Op`/`ProcedureDescriptor`
//! types stay solely to carry that bundle.

pub mod array_runtime;
pub mod coreir;
pub mod isa;
pub mod native;
pub mod source;
pub mod vartype;
pub mod vba_library;

pub use array_runtime::{
    array_element_type_for_vartype, default_array_element, redim_safearray_from_elements,
    safearray_vartype_for_element, vba_record_field_kind, vba_record_layout_for_fields,
};
pub use isa::{CallArg, NativeCallee, Op, ProcArg};
pub use native::{LibraryModule, NativeBody, NativeImplId, NativeMethodId, STRCONV_UTF16_BYTES};
pub use vartype::{BuiltinType, FixedArrayBound, VarTypeRef};
pub use vba_library::vba_library_bundle;

pub use coreir::{
    CoreArg, CoreBinOp, CoreCallee, CoreClass, CoreClassField, CoreConst, CoreParam, CorePlace,
    CoreProc, CoreProgram, CorePtrOperand, CoreStmt, CoreUnOp, CoreValue, GlobalId, LabelId,
    LocalId, ProcId,
};

use calcvba_runtime::DynLinkSymbol;

// ── Shared scalar enums (the bundle's own clean copies) ──────────────────────

/// String comparison mode for `=`/`<>`/`InStr`/`Like` (`Option Compare`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum StringCompareMode {
    Binary,
    Text,
}
/// Declared operand rules, retained before Variant payloads erase static types.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum ComparisonCoercion {
    #[default]
    Strict,
    String,
    Numeric,
    Variant,
}

/// Target type of a fixed-scalar narrowing coercion (`CoerceNumeric`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum NumericCoerceTarget {
    Boolean,
    Byte,
    Integer,
    Long,
    LongLong,
    Single,
    Double,
    Currency,
    Date,
}

/// One step of a typed floating expression ([`RealStep`] lists are postfix). A load takes the
/// expression's next operand; the operators work on the values loaded so far. Between the steps a
/// value keeps 64 significant bits, as in Excel VBA; `calcvba_eval::real` evaluates the list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[repr(u8)]
pub enum RealStep {
    /// A Double or a Date.
    LoadDouble,
    LoadSingle,
    /// A Boolean, Byte, Integer or Long.
    LoadLong,
    /// Rounded to a Double first.
    LoadLongLong,
    LoadCurrency,
    Add,
    Sub,
    Mul,
    Div,
    Neg,
    Abs,
    Int,
    Fix,
    Sgn,
    /// Stands for an expression with more than [`REAL_DEPTH`] waiting values: error 16.
    TooComplex,
    /// `CDbl` of the expression so far: rounded to a Double, which overflows as a store does.
    ToDouble,
    /// The end of a power's operand: a division by zero passes on as an infinity, of which the
    /// power makes an Overflow.
    Taken,
}

impl RealStep {
    /// Every step; a step's number is its place here.
    pub const ALL: [Self; 17] = [
        Self::LoadDouble,
        Self::LoadSingle,
        Self::LoadLong,
        Self::LoadLongLong,
        Self::LoadCurrency,
        Self::Add,
        Self::Sub,
        Self::Mul,
        Self::Div,
        Self::Neg,
        Self::Abs,
        Self::Int,
        Self::Fix,
        Self::Sgn,
        Self::TooComplex,
        Self::ToDouble,
        Self::Taken,
    ];

    pub fn is_load(self) -> bool {
        self as u8 <= Self::LoadCurrency as u8
    }

    /// How many values the step takes off those held.
    pub fn arity(self) -> usize {
        match self {
            Self::Add | Self::Sub | Self::Mul | Self::Div => 2,
            Self::TooComplex => 0,
            _ => usize::from(!self.is_load()),
        }
    }
}

/// The values a typed floating expression may hold at once. One more is error 16 in Excel VBA.
pub const REAL_DEPTH: usize = 8;

/// How an arithmetic opcode (`Add`/`Sub`/`Mul`/`Neg`/`IntDiv`/`Mod`) types its result
/// — the bytecode's *complete* description of the numeric regime. The binder picks it
/// from the operands' static types (the same runtime tags can mean different regimes,
/// so only the binder knows); the VM and the future Cranelift JIT read it off the op,
/// with no separate coercion node.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum NumericMode {
    /// A `Variant` operand: widen the result (Integer→Long→Double) on overflow; never
    /// raises. The VBA "Variant arithmetic" regime.
    Widening,
    /// Fixed-typed operands: compute in this numeric type and raise Overflow (error 6)
    /// when the result leaves its range.
    Checked(NumericCoerceTarget),
}

/// Element type of a runtime array (for `ReDim`/typed element storage).
///
/// `Record` carries the recursive per-field layout of a UDT element, so a `ReDim`
/// of a UDT array (`ReDim o.Lines(0 To n)`, `Lines() As ocrLine`) can seed each
/// element with a default record — recursively materializing nested scalar-UDT
/// subfields (`ocrLine.Words() As OcrWord`, `OcrWord.Rect As RECTF`) so
/// `Lines(i).Words(j).Rect.X` reads back without a per-field fault. A UDT field
/// that is itself an *array* of UDT stays `Variant` (unallocated until its own
/// `ReDim`). This variant makes `ArrayElementType` non-`Copy`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum ArrayElementType {
    Variant,
    Integer,
    Long,
    LongLong,
    Byte,
    Single,
    Double,
    Currency,
    Date,
    String,
    FixedString(usize),
    Boolean,
    /// A UDT-record element: the per-field element layout (one entry per record
    /// field, in field order).
    Record(Vec<ArrayElementType>),
    /// A fixed-size inline array field inside a UDT record.
    FixedArray {
        element: Box<ArrayElementType>,
        bounds: Vec<FixedArrayBound>,
    },
    /// An untyped object array element or UDT field (`As Object`: `IID_IDispatch`).
    Object,
    /// A class- or interface-typed object array element (`As Collection`, `As Class1`,
    /// an imported COM interface): `VT_DISPATCH` with `FADF_HAVEIID` carrying this
    /// 16-byte COM IID at `psa - 16` (`SafeArrayGetIID`).
    Interface([u8; 16]),
    /// A dynamic-array UDT field (`d() As Long`): a `SAFEARRAY*` in the record, as in VBA.
    DynamicArray(Box<ArrayElementType>),
}

/// Assignment intent on a `ValidateAssignment` (Let vs Set vs implicit).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum AssignmentIntent {
    Implicit,
    Let,
    Set,
}

/// The static kind of an assignment target (drives Let/Set legality).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum AssignmentTargetKind {
    Variant,
    Object,
    Scalar,
}

/// How a project/COM member call resolves its accessor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum ProjectMemberKind {
    Method,
    PropertyGet,
    PropertyLet,
    PropertySet,
}

/// Selector for a COM/late-bound member dispatch (`CallNative`'s `ComDispatch`).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ComMemberSelector {
    DispatchId(i32),
    DispatchIdNamed { id: i32, name: String },
    Name(String),
}

// ── Declare (`Declare Lib`) descriptors ──────────────────────────────────────

/// Parameter / return type of a `Declare Lib` external call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum DeclareParamType {
    Long,
    Integer,
    String,
    Boolean,
    Double,
    Single,
    Currency,
    Date,
    Byte,
    LongLong,
    LongPtr,
    Variant,
    Any,
    Array,
}

/// A `Declare Lib` external-call descriptor, referenced by `NativeCallee::Declare`.
///
/// `param_by_ref`/`param_types` drive native marshaling; the per-call-site
/// write-back *target* is the `CallArg::ByRef` slot at the call site (vm2's
/// `declare_call`), so the descriptor carries no write-back slot of its own.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ExternalCallDescriptor {
    pub descriptor_id: u32,
    pub declared_name: String,
    pub library: String,
    pub alias: String,
    pub ordinal_alias: bool,
    pub symbol: DynLinkSymbol,
    pub marshal_lane: String,
    pub calling_convention: String,
    pub selection_policy: String,
    pub param_count: usize,
    pub param_types: Vec<DeclareParamType>,
    pub param_by_ref: Vec<bool>,
    pub return_type: Option<DeclareParamType>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub return_record_fields: Option<Vec<ArrayElementType>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub return_record_name: Option<String>,
}

// ── Procedure / source / hosting metadata ────────────────────────────────────

/// The kind of a compiled procedure (a `CallProc` target).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ProcedureKind {
    Sub,
    Function,
    PropertyGet,
    PropertyLet,
    PropertySet,
}

/// A compiled procedure: its name, entry pc, kind, arity, and frame layout.
///
/// Each call allocates a fresh frame of `frame_slots` locals (recursion-safe);
/// parameters occupy the first `param_count` locals. Slot operands address
/// either a module global (`slot < Bundle::global_count`) or a current-frame
/// local (`slot - global_count`); see [`Bundle::global_count`]. `ByRef`
/// parameters alias the caller's place rather than copying (true aliasing).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ProcedureDescriptor {
    pub name: String,
    pub entry_pc: usize,
    pub kind: ProcedureKind,
    pub param_count: usize,
    /// Number of local slots in this procedure's frame (params first, then
    /// locals/temporaries).
    pub frame_slots: usize,
    /// Frame-local slot holding the function's result (`None` for a `Sub`).
    pub return_slot: Option<usize>,
    /// `Some` when this procedure's body is native VM code (a built-in library
    /// function such as `Left`, or a built-in object method such as a `Collection`
    /// method) rather than bytecode at `entry_pc`. The VM invokes the native body
    /// directly instead of pushing a frame; the `entry_pc` body is then just a
    /// `Return` placeholder keeping indices valid. See [`NativeBody`] for how the
    /// two body kinds (library function vs object method) are dispatched.
    pub native: Option<NativeBody>,
}

/// pc → source line, for diagnostics / error reporting / debugging.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SourceLineMapping {
    pub pc: usize,
    pub line: usize,
}

/// COM-server export descriptor (hosting metadata): a project class exposed as a
/// COM coclass. Carried for COM-server build targets; not used by VM execution.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ComClassExport {
    pub class_name: String,
    pub prog_id: Option<String>,
    pub creatable: bool,
}

/// A late-bound-callable member of a project class: its name, accessor kind, and
/// the procedure that implements it. Early-bound calls lower directly to
/// `CallProc`; this table backs dispatch on an `Object`/`Variant` receiver.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ClassMethod {
    pub name: String,
    pub kind: ProjectMemberKind,
    pub proc: usize,
    /// COM/VBA dispatch id assigned by the project export surface, when this
    /// class member is part of that surface.
    #[serde(default)]
    pub dispid: Option<i32>,
    /// Dual-interface vtable slot assigned by the project export surface, when
    /// this class member is part of that surface.
    #[serde(default)]
    pub vtable_slot: Option<u16>,
    pub is_default_member: bool,
    /// True for the VBA enumerator member (`_NewEnum`, `VB_UserMemId = -4`).
    /// Carried in the executable package so VM/JIT/COM-export consumers do not
    /// need to reconstruct enumerator identity from member names.
    #[serde(default)]
    pub is_enumerator_member: bool,
}

/// A project class instance field, keyed by the same stable token used by the
/// runtime field get/set instructions.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ClassField {
    pub name: String,
    pub token: i32,
    pub ty: VarTypeRef,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub array_element: Option<ArrayElementType>,
}

/// Auto-instantiation metadata for a project class field declared `As New`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ClassAsNew {
    /// `Dim field As New <project class>`.
    ProjectClass { class: usize },
    /// `Dim field As New <referenced project/library class>`.
    ExternClass { import: usize },
    /// `Dim field As New <COM coclass>`, represented by activation ProgID.
    ComClass { prog_id: String },
}

impl From<&coreir::CoreAsNew> for ClassAsNew {
    fn from(binding: &coreir::CoreAsNew) -> Self {
        match binding {
            coreir::CoreAsNew::ProjectClass { class } => Self::ProjectClass { class: class.0 },
            coreir::CoreAsNew::ExternClass { import } => Self::ExternClass { import: *import },
            coreir::CoreAsNew::ComClass { prog_id } => Self::ComClass {
                prog_id: prog_id.clone(),
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ClassAsNewField {
    /// Stable per-class field token, matching [`ClassField::token`].
    pub field: i32,
    pub binding: ClassAsNew,
}

impl From<&coreir::CoreClassAsNewField> for ClassAsNewField {
    fn from(field: &coreir::CoreClassAsNewField) -> Self {
        Self {
            field: field.field,
            binding: ClassAsNew::from(&field.binding),
        }
    }
}

/// A project class: its name, lifecycle hooks, and late-bound member table.
/// Instances are allocated by [`Op::NewObject`] and refcounted via the runtime
/// IUnknown object model; `Class_Initialize` runs on construction and
/// `Class_Terminate` when the last reference is released. Methods/properties are
/// ordinary procedures called with the instance as a hidden `Me` argument; field
/// state is reached via [`Op::FieldGet`]/[`Op::FieldSet`].
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ClassDescriptor {
    pub name: String,
    /// True for a `VB_PredeclaredId = True` class whose name denotes a singleton
    /// default instance.
    #[serde(default)]
    pub predeclared: bool,
    /// `Class_Initialize` procedure index (run on `New`), if any.
    pub initialize: Option<usize>,
    /// `Class_Terminate` procedure index (run on final release), if any.
    pub terminate: Option<usize>,
    /// Instance fields reachable by `FieldGet`/`FieldSet`.
    #[serde(default)]
    pub fields: Vec<ClassField>,
    /// Per-instance lazy `As New` field bindings.
    #[serde(default)]
    pub as_new_fields: Vec<ClassAsNewField>,
    /// Members reachable by name on a late-bound receiver.
    pub methods: Vec<ClassMethod>,
    /// Display names of interfaces this class implements (for `TypeOf`/`Set`).
    pub implements: Vec<String>,
}

/// One `WithEvents` event route: when the event `event` fires on a source whose
/// sink binding is `binding`, run the sink's handler procedure `handler` (with
/// the sink instance as `Me`). `binding` matches the token a `WithEventsSet`
/// stores; `event` is the source class's stable id for that event.
pub const HOST_DOCUMENT_FIELD: i32 = i32::MIN;

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct EventRoute {
    pub binding: i32,
    pub event: i32,
    pub handler: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native: Option<calcvba_com::TypeLibEventMetadata>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub document_class: Option<usize>,
}

// ── The bundle ───────────────────────────────────────────────────────────────

/// A complete, runnable program: the instruction stream plus the metadata the VM
/// and (future) JIT need. This is the in-memory executable semantic package.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Bundle {
    /// The flat instruction stream; jumps/calls target indices into this vec.
    pub ops: Vec<Op>,
    /// Compiled procedures (call targets), in deterministic order.
    pub procedures: Vec<ProcedureDescriptor>,
    /// Entry point pc for top-level / `Sub Main` execution.
    pub entry_pc: usize,
    /// Hidden procedure index for once-per-run global/static initialization.
    pub global_initializer: Option<usize>,
    /// Module-level global slot count. A slot operand `s` addresses a global
    /// when `s < global_count`; otherwise it addresses the current frame's
    /// local at `s - global_count`. Globals persist across calls; locals are
    /// per-frame (recursion-safe).
    pub global_count: usize,
    /// Local-slot count of the top-level (entry) frame.
    pub entry_frame_slots: usize,
    /// Sorted pcs at which source statements begin, for statement-granular
    /// `Resume` / `Resume Next`. Empty ⇒ op-granularity (each op is a statement).
    pub statement_starts: Vec<usize>,
    /// `Declare Lib` external-call descriptors, indexed by `descriptor_id`.
    pub external_calls: Vec<ExternalCallDescriptor>,
    /// pc → source-line map.
    pub source_map: Vec<SourceLineMapping>,
    /// COM-server export descriptors (hosting; empty for ordinary programs).
    pub com_class_exports: Vec<ComClassExport>,
    /// Project class table (instances allocated by `Op::NewObject`).
    pub classes: Vec<ClassDescriptor>,
    /// `WithEvents` event routes (sink binding + event id → handler procedure).
    pub event_routes: Vec<EventRoute>,
    /// This bundle's unit name (its project name) — the key other bundles'
    /// imports reference. Empty for an anonymous single bundle.
    pub unit_name: String,
    /// Public members this bundle exports for cross-bundle (".NET assembly")
    /// references, keyed by a stable [`ExportToken`].
    pub exports: Vec<BundleExport>,
    /// Cross-bundle members this bundle references; resolved against other loaded
    /// bundles' `exports` at link time. An `Op::CallExtern` carries an index into
    /// this vec.
    pub imports: Vec<BundleImport>,
}

/// A stable, cross-bundle reference token for an exported member. These are
/// *names*, not private indices — a bundle's internal proc/class indices are not
/// part of its public contract (that is the whole point of separate compilation).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ExportToken {
    /// A hidden-module / free function (a `TKIND_MODULE` member): the owning
    /// module, the member name, and its accessor kind. Matched case-insensitively.
    ModuleFunc {
        module: String,
        member: String,
        kind: ProjectMemberKind,
    },
    /// A public coclass, by name. Matched case-insensitively.
    Class { name: String },
    /// A standard module's `Public` variable: the owning module and the variable name.
    /// A referencing project reads and writes the variable itself (the Public statement:
    /// available to all procedures in all modules in all applications unless Option
    /// Private Module is in effect). Matched case-insensitively.
    ModuleVar { module: String, member: String },
}

impl ExportToken {
    /// Case-insensitive token equality (VBA name matching).
    pub fn matches(&self, other: &ExportToken) -> bool {
        match (self, other) {
            (
                ExportToken::ModuleFunc {
                    module: m1,
                    member: n1,
                    kind: k1,
                },
                ExportToken::ModuleFunc {
                    module: m2,
                    member: n2,
                    kind: k2,
                },
            ) => k1 == k2 && m1.eq_ignore_ascii_case(m2) && n1.eq_ignore_ascii_case(n2),
            (ExportToken::Class { name: a }, ExportToken::Class { name: b }) => {
                a.eq_ignore_ascii_case(b)
            }
            (
                ExportToken::ModuleVar {
                    module: m1,
                    member: n1,
                },
                ExportToken::ModuleVar {
                    module: m2,
                    member: n2,
                },
            ) => m1.eq_ignore_ascii_case(m2) && n1.eq_ignore_ascii_case(n2),
            _ => false,
        }
    }
}

/// What an export token resolves to inside its own bundle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ExportTarget {
    /// A procedure index into the exporting bundle's `procedures`.
    Proc(usize),
    /// A class index into the exporting bundle's `classes`.
    Class(usize),
    /// A module-global index into the exporting bundle's `globals`.
    Global(usize),
}

/// One exported member of a bundle.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct BundleExport {
    pub token: ExportToken,
    pub target: ExportTarget,
}

/// A cross-bundle reference a bundle makes (resolved at link time to a
/// `(bundle, target)` pair).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct BundleImport {
    /// The referenced unit (project) name.
    pub unit: String,
    pub token: ExportToken,
}

impl Bundle {
    /// An empty bundle (no program). Useful as a builder seed.
    pub fn empty() -> Self {
        Self {
            ops: Vec::new(),
            procedures: Vec::new(),
            entry_pc: 0,
            global_initializer: None,
            global_count: 0,
            entry_frame_slots: 0,
            statement_starts: Vec::new(),
            external_calls: Vec::new(),
            source_map: Vec::new(),
            com_class_exports: Vec::new(),
            classes: Vec::new(),
            event_routes: Vec::new(),
            unit_name: String::new(),
            exports: Vec::new(),
            imports: Vec::new(),
        }
    }

    /// Look up a `Declare` descriptor by id.
    pub fn external_call(&self, descriptor_id: u32) -> Option<&ExternalCallDescriptor> {
        self.external_calls
            .iter()
            .find(|d| d.descriptor_id == descriptor_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn package_class_as_new_metadata_converts_from_core() {
        let project = coreir::CoreClassAsNewField {
            field: 7,
            binding: coreir::CoreAsNew::ProjectClass {
                class: coreir::ClassId(2),
            },
        };
        assert_eq!(
            ClassAsNewField::from(&project),
            ClassAsNewField {
                field: 7,
                binding: ClassAsNew::ProjectClass { class: 2 },
            }
        );

        let extern_class = coreir::CoreClassAsNewField {
            field: 8,
            binding: coreir::CoreAsNew::ExternClass { import: 3 },
        };
        assert_eq!(
            ClassAsNewField::from(&extern_class),
            ClassAsNewField {
                field: 8,
                binding: ClassAsNew::ExternClass { import: 3 },
            }
        );

        let com_class = coreir::CoreClassAsNewField {
            field: 9,
            binding: coreir::CoreAsNew::ComClass {
                prog_id: "Excel.Application".to_string(),
            },
        };
        assert_eq!(
            ClassAsNewField::from(&com_class),
            ClassAsNewField {
                field: 9,
                binding: ClassAsNew::ComClass {
                    prog_id: "Excel.Application".to_string(),
                },
            }
        );
    }
}
