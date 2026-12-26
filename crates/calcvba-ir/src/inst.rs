//! The CalcVBA IR instruction set, terminators, and basic blocks.
//!
//! CalcVBA IR reuses ~90% of the proven `calcvba_bundle::isa::Op` vocabulary, but **typed,
//! block-structured, and with effects made explicit**. A block holds a list of
//! straight-line instructions plus a single control [`OxTerminator`]; fallible
//! instructions transfer to the block's `fault_target` landing pad on a raised
//! error (the explicit-fault-edge model that replaces the interpreter's implicit
//! per-op fault check and lowers cleanly to a branch on a returned status).
//!
//! COM dispatch is a first-class, *typed* pair of instructions
//! ([`OxInst::ComCallEarly`] / [`OxInst::ComCallLate`]) driven by the typed COM
//! interface + method-descriptor tables ([`crate::com`]) — **not** a `CallNative`
//! variant (which would be exactly the type-erasure this IR exists to undo).
//!
//! Also not yet modelled (added when a consumer needs them): host-injected object
//! handles (`isa::Op::LoadProjectObjectRef`) and the peephole
//! `AddConstI32`/`SubConstI32`/`IncSlot` ops (CalcVBA IR favours a general [`OxInst::Arith`]
//! and lets the optimizer introduce strength-reduced forms later).

use serde::{Deserialize, Serialize};

use calcvba_bundle::{
    ArrayElementType, AssignmentIntent, AssignmentTargetKind, NumericCoerceTarget, NumericMode,
    RealStep, StringCompareMode,
};

use calcvba_com::TypeLibMemberInvokeKind;

use crate::com::ComMethodRef;
use crate::ids::{BlockId, FuncId, ImportId};
use crate::ty::{CalcTy, ClassId};
use crate::value::{
    ArithOp, BoundWhich, CalcAddrBase, CalcAddrStep, CalcArg, CalcCallArg, CalcCoerceTarget,
    CalcNativeCallee, CalcOperand, CalcPlace, CmpOp, ErrField, LogicalOp, PtrKind,
};

/// Auto-instantiation target for a VBA `As New` slot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum CalcAsNew {
    ProjectClass { class: ClassId },
    ExternClass { import: ImportId },
    ComClass { prog_id: String },
}

/// How an `On Error` statement sets the active handler.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ErrorHandler {
    /// `On Error Resume Next`.
    ResumeNext,
    /// `On Error GoTo 0` — clear the handler.
    Goto0,
    /// `On Error GoTo -1` — clear the active-error latch and reset `Err`, but KEEP the
    /// current handler policy (so a re-armed handler can re-catch). Distinct from
    /// `Goto0`, which disables the handler.
    GotoMinus1,
    /// `On Error GoTo <label>` — the handler block.
    GotoLabel(BlockId),
}

/// One straight-line CalcVBA IR instruction. Whether an instruction can raise (and so
/// transfers to its block's `fault_target`) is given by [`OxInst::is_fallible`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum CalcInst {
    // ── Moves / representation ───────────────────────────────────────────────
    /// Mark a local/global object slot as `As New`; reads lazily instantiate it
    /// when the stored value is Empty/Nothing.
    AsNew {
        place: CalcPlace,
        binding: CalcAsNew,
    },
    /// `dst := value` (a typed copy / load of a constant or place).
    Assign {
        dst: CalcPlace,
        value: CalcOperand,
    },
    /// `dst := box(value : from)` — a pure typed→Variant representation change.
    Box {
        dst: CalcPlace,
        src: CalcOperand,
        from: CalcTy,
    },
    /// `dst := unbox(value) : to` — Variant→typed. `checked` re-verifies the tag
    /// (fallible: type mismatch 13); unchecked is emitted only where the tag is
    /// statically proven.
    Unbox {
        dst: CalcPlace,
        src: CalcOperand,
        to: CalcTy,
        checked: bool,
    },
    /// A value-changing coercion (narrowing with banker's rounding, fixed-string
    /// pad/truncate, …). Fallible: overflow (6) / type mismatch (13).
    Coerce {
        dst: CalcPlace,
        src: CalcOperand,
        target: CalcCoerceTarget,
    },
    /// `dst := truthy(src)` — reduce an operand to a Boolean by VBA truthiness (the
    /// `is_truthy` rule a conditional uses: non-zero numeric → `True`, `""`/0 → `False`).
    /// Fallible (type mismatch 13 on a non-coercible operand, e.g. `If "abc" Then`). The
    /// elaboration emits this before a conditional [`OxTerminator::Branch`] whenever the
    /// condition is not already Boolean, so the branch condition is a **pre-computed
    /// Boolean** (the documented `Branch` invariant) and the truthiness fault routes
    /// through the block's normal fault pad like any other fallible instruction — keeping
    /// the terminator a pure control transfer.
    Truthy {
        dst: CalcPlace,
        src: CalcOperand,
    },
    /// `Let`/`Set` legality check (diagnostic metadata; fallible).
    ValidateAssignment {
        src: CalcOperand,
        intent: AssignmentIntent,
        target_kind: AssignmentTargetKind,
        target_name: String,
        target_type_name: String,
    },
    /// `AddressOf proc` — materialize a procedure reference into `dst`.
    LoadProcRef {
        dst: CalcPlace,
        proc: FuncId,
    },
    /// `dst := (current != original)` — VBA-`Variant`-equality change detection. Used to
    /// guard the copy-out of a compound `ByRef` argument: the caller snapshots the copied-in
    /// value (`original`) before the call and writes the (possibly-mutated) `current` temp
    /// back to the place ONLY when this reports a change. Mirrors vm2's `Op::VariantChanged`
    /// then `JumpIfZero` guard, so an unchanged compound `ByRef` param never clobbers an
    /// out-of-band mutation of the same place and never re-runs a `WithEvents` (un)subscribe.
    VariantChanged {
        dst: CalcPlace,
        current: CalcOperand,
        original: CalcOperand,
    },

    // ── Arithmetic / comparison / logic ──────────────────────────────────────
    /// `Checked` arithmetic is fallible (overflow 6); `Widening` never raises.
    Arith {
        dst: CalcPlace,
        op: ArithOp,
        lhs: CalcOperand,
        rhs: CalcOperand,
        mode: NumericMode,
    },
    /// Floating division (`/`) — always `f64`. Fallible: division by zero (11).
    Div {
        dst: CalcPlace,
        lhs: CalcOperand,
        rhs: CalcOperand,
    },
    /// A typed floating expression, whole: `steps` are postfix, each load takes the next of
    /// `operands`, and 64 significant bits are kept until the result is converted to `to` for
    /// `dst` (`calcvba_eval::real`). `dst` has the type `to`. `quiet` is a comparison's operand,
    /// which passes the Double range without error 6. A result with an error is stored, and
    /// then the error is raised, or its number left in `failed` (0 for none) for a
    /// [`CalcInst::RaiseNumber`] after `dst` has reached the element or field it is for.
    Real {
        dst: CalcPlace,
        to: NumericCoerceTarget,
        quiet: bool,
        steps: Vec<RealStep>,
        operands: Vec<CalcOperand>,
        failed: Option<CalcPlace>,
    },
    /// Raise the error whose number is the Long `number`, unless it is 0.
    RaiseNumber {
        number: CalcOperand,
    },
    /// Exponentiation (`^`) — always `f64`.
    Pow {
        dst: CalcPlace,
        lhs: CalcOperand,
        rhs: CalcOperand,
    },
    /// Unary negation (carries the numeric regime).
    Neg {
        dst: CalcPlace,
        src: CalcOperand,
        mode: NumericMode,
    },
    /// String concatenation (`&`).
    Concat {
        dst: CalcPlace,
        lhs: CalcOperand,
        rhs: CalcOperand,
    },
    Compare {
        dst: CalcPlace,
        op: CmpOp,
        lhs: CalcOperand,
        rhs: CalcOperand,
        mode: StringCompareMode,
        #[serde(default)]
        coercion: calcvba_bundle::ComparisonCoercion,
    },
    /// Object identity (`Is`).
    CompareObjectIs {
        dst: CalcPlace,
        lhs: CalcOperand,
        rhs: CalcOperand,
    },
    Logical {
        dst: CalcPlace,
        op: LogicalOp,
        lhs: CalcOperand,
        rhs: CalcOperand,
    },
    Not {
        dst: CalcPlace,
        src: CalcOperand,
    },
    /// `TypeOf obj Is <type>`.
    TypeOfIs {
        dst: CalcPlace,
        object: CalcOperand,
        type_name: String,
    },

    // ── Calls (all fallible) ─────────────────────────────────────────────────
    /// Call a compiled VBA procedure (this unit).
    CallProc {
        dst: Option<CalcPlace>,
        proc: FuncId,
        args: Vec<CalcArg>,
    },
    /// Call through an `AddressOf` procedure reference held in `target`.
    CallProcRef {
        dst: Option<CalcPlace>,
        target: CalcOperand,
        args: Vec<CalcArg>,
    },
    /// A cross-bundle call (resolved via the import table at link time).
    CallExtern {
        dst: Option<CalcPlace>,
        import: ImportId,
        args: Vec<CalcArg>,
    },
    /// A base-library built-in or `Declare Lib` external call.
    CallNative {
        dst: Option<CalcPlace>,
        callee: CalcNativeCallee,
        args: Vec<CalcCallArg>,
    },
    /// `CallByName` — dispatch a member by a runtime name (genuinely dynamic).
    CallByName {
        dst: Option<CalcPlace>,
        object: CalcOperand,
        name: CalcOperand,
        calltype: CalcOperand,
        args: Vec<CalcCallArg>,
    },
    /// **Early-bound, descriptor-typed COM call.** `method` names the typed member
    /// descriptor (an `calcvba_com::TypeLibMemberMetadata`, resolved via
    /// [`crate::program::OxProgram::com_method`]); `recv` is the interface receiver;
    /// `args` are typed per the descriptor's parameters (interface pointers, scalars,
    /// BSTR, SAFEARRAY / record per each param's wire shape). The hidden `[lcid]` and
    /// omitted-optional trailing arguments are **synthesized from the descriptor** at
    /// lowering/runtime — they are *not* present in `args`. Fallible: on `hr < 0` the
    /// block's `fault_target` receives control with `Err` populated from the rich
    /// HRESULT/EXCEPINFO mapping (not the flatten-to-5 default — the must-fix in M3).
    ///
    /// `invoke_kind` is the **call-site** accessor (a value read coerces to
    /// `PropertyGet`, a `Property Let`/`Set` to `PropertyPut`/`PropertyPutRef`). It
    /// equals the descriptor's own invoke-kind in the common case; the two diverge only
    /// for a member whose dispid is shared across get/put/putref where the binder
    /// resolved one variant in a context that wants another (a default-member read).
    /// It carries exactly the `kind_hint` the legacy Op path used, so vm3/JIT reproduce
    /// vm2's accessor selection — the descriptor gives the typed signature, this gives
    /// the syntactic accessor.
    ComCallEarly {
        dst: Option<CalcPlace>,
        method: ComMethodRef,
        invoke_kind: TypeLibMemberInvokeKind,
        recv: CalcOperand,
        args: Vec<CalcCallArg>,
    },
    /// **Late-bound COM call** — a genuinely `Object`/`Variant` receiver dispatched by
    /// member `name`, or by the receiver's default member when `default_member` is true,
    /// with Variant `args` (correct VBA late-binding semantics, not erasure).
    /// `invoke_kind` selects method / property-get / -put / -putref. Fallible like
    /// [`OxInst::ComCallEarly`].
    ComCallLate {
        dst: Option<CalcPlace>,
        recv: CalcOperand,
        name: String,
        #[serde(default)]
        default_member: bool,
        invoke_kind: TypeLibMemberInvokeKind,
        args: Vec<CalcCallArg>,
    },

    // ── Objects / fields / instances ─────────────────────────────────────────
    NewObject {
        dst: CalcPlace,
        class: ClassId,
    },
    NewExtern {
        dst: CalcPlace,
        import: ImportId,
    },
    Predeclared {
        dst: CalcPlace,
        class: ClassId,
    },
    PredeclaredExtern {
        dst: CalcPlace,
        import: ImportId,
    },
    PredeclaredSet {
        class: ClassId,
        value: CalcOperand,
    },
    PredeclaredExternSet {
        import: ImportId,
        value: CalcOperand,
    },
    NewRecord {
        dst: CalcPlace,
        fields: Vec<ArrayElementType>,
    },
    /// Read instance field `field` (a resolved field token) of `object`. Fallible
    /// (a COM property accessor can raise).
    FieldGet {
        dst: CalcPlace,
        object: CalcOperand,
        field: i32,
    },
    FieldSet {
        object: CalcOperand,
        field: i32,
        value: CalcOperand,
    },
    /// Read positional field `index` of a UDT record (value aggregate).
    RecordGet {
        dst: CalcPlace,
        record: CalcOperand,
        index: usize,
    },
    RecordSet {
        record: CalcPlace,
        index: usize,
        value: CalcOperand,
    },
    /// `LSet targetUdt = sourceUdt`: overlay the source record bytes onto the
    /// target record's overlapping storage prefix.
    RecordLSet {
        record: CalcPlace,
        value: CalcOperand,
    },
    /// Fused read of an element from a UDT record's array field — `rec.field(i...)`.
    /// This avoids materializing the whole fixed-array field as a temporary SAFEARRAY
    /// for every element access.
    RecordArrayGet {
        dst: CalcPlace,
        record: CalcOperand,
        index: usize,
        indices: Vec<CalcOperand>,
    },
    /// Fused write of an element in a UDT record's array field — `rec.field(i...) = value`.
    RecordArraySet {
        record: CalcPlace,
        index: usize,
        indices: Vec<CalcOperand>,
        value: CalcOperand,
    },

    // ── Arrays ───────────────────────────────────────────────────────────────
    ArrayLiteral {
        dst: CalcPlace,
        values: Vec<CalcOperand>,
        #[serde(default)]
        aliases: Vec<Option<CalcPlace>>,
        /// The array's first index (its `LBound`): `Option Base` for `Array()`,
        /// 0 for `ParamArray` boxing.
        lower_bound: i32,
    },
    ArrayAppend {
        dst: CalcPlace,
        array: CalcOperand,
        item: CalcOperand,
    },
    /// `ReDim [Preserve]`.
    ArrayRedim {
        #[serde(default)]
        explicit_element: bool,
        dst: CalcPlace,
        upper_bounds: Vec<CalcOperand>,
        lower_bounds: Vec<CalcOperand>,
        element: ArrayElementType,
        preserve: bool,
        /// Whether the allocated array is fixed-size (set on the runtime
        /// SAFEARRAY's `FADF_FIXEDSIZE` bit); see [`super::OxInst::ArrayErase`].
        fixed: bool,
    },
    /// Array element read (fallible: subscript out of range 9; or default-member
    /// dispatch if the receiver is an object).
    ArrayGet {
        dst: CalcPlace,
        array: CalcOperand,
        indices: Vec<CalcOperand>,
    },
    ArraySet {
        array: CalcPlace,
        indices: Vec<CalcOperand>,
        value: CalcOperand,
    },
    /// Fused read of an element of an array held in `object`'s field `field` —
    /// `obj.field(i…)`. Reads the single element in place through the field's
    /// SAFEARRAY descriptor, so element access into a field-held array is O(1)
    /// instead of cloning the whole field array per access (which `FieldGet` +
    /// `ArrayGet` would do). Falls back to materialize-then-index when the field is
    /// not an array (e.g. an object whose default member is indexed).
    FieldArrayGet {
        dst: CalcPlace,
        object: CalcOperand,
        field: i32,
        indices: Vec<CalcOperand>,
    },
    /// Fused write of an element of an array held in `object`'s field `field` —
    /// `obj.field(i…) = value`. The in-place counterpart to [`OxInst::FieldArrayGet`].
    FieldArraySet {
        object: CalcOperand,
        field: i32,
        indices: Vec<CalcOperand>,
        value: CalcOperand,
    },
    ArrayErase {
        array: CalcPlace,
        element: ArrayElementType,
    },
    Bound {
        dst: CalcPlace,
        which: BoundWhich,
        array: CalcOperand,
        dimension: Option<CalcOperand>,
    },
    ForEachInit {
        iter: CalcPlace,
        source: CalcOperand,
    },
    ForEachNext {
        iter: CalcPlace,
        item: CalcPlace,
        has_value: CalcPlace,
    },

    // ── WithEvents / events ──────────────────────────────────────────────────
    WithEventsGet {
        dst: CalcPlace,
        owner: CalcOperand,
        binding: i32,
    },
    WithEventsSet {
        dst: CalcPlace,
        owner: CalcOperand,
        binding: i32,
        value: CalcOperand,
    },
    WithEventsClearOwner {
        dst: CalcPlace,
        owner: CalcOperand,
    },
    WithEventsFirstOwner {
        dst: CalcPlace,
        source: CalcOperand,
        binding: i32,
    },
    WithEventsNextOwner {
        dst: CalcPlace,
    },
    /// Raise a project event to every subscribed `WithEvents` sink (fallible: a
    /// handler can raise).
    RaiseEvent {
        source: CalcOperand,
        event: i32,
        args: Vec<CalcArg>,
    },

    // ── Pointer helpers / Err fields ─────────────────────────────────────────
    /// `dst :=` the real address of the storage `base` + `path` names (`VarPtr`), the
    /// BSTR it holds (`StrPtr`) or the interface pointer (`ObjPtr`), as VBA gives them: a
    /// Variant's cell, the payload of a typed cell, an element at `pvData` + offset, a
    /// field inside a record. An r-value operand is a statement temporary.
    AddrOf {
        dst: CalcPlace,
        kind: PtrKind,
        base: CalcAddrBase,
        path: Vec<CalcAddrStep>,
    },
    /// `dst :=` a `VT_BYREF` reference to the array element or UDT field `base` + `path`
    /// names, for passing it ByRef: the callee reads and writes the storage itself, as in VBA
    /// (a Variant element is `VT_BYREF | VT_VARIANT`, the element cell; a typed one
    /// `VT_BYREF | vt`; for a record a record cell whose fields lie in that storage). The elaborator emits it only for storage that has a reference form.
    MakeRef {
        dst: CalcPlace,
        base: CalcAddrBase,
        path: Vec<CalcAddrStep>,
    },
    /// The call a `MakeRef` reference was made for has returned: release the array locks it
    /// took (VBA locks every array on the path while the reference is out, so `ReDim`, `Erase`
    /// and replacing the array raise error 10). Clearing the temporary at a statement boundary,
    /// and leaving the procedure, release them too.
    ReleaseRef {
        src: CalcPlace,
    },
    /// The `For Each` loop of iterator `iter` has ended through `Exit For` or by running out:
    /// release the lock `ForEachInit` took on an array source. A `GoTo` out of the loop skips
    /// it, and the array stays locked until the procedure returns, as in VBA.
    ForEachEnd {
        iter: CalcPlace,
    },
    ErrFieldGet {
        dst: CalcPlace,
        field: ErrField,
    },
    ErlGet {
        dst: CalcPlace,
    },
    ErrFieldSet {
        field: ErrField,
        src: CalcOperand,
    },

    // ── Error-state setters (no control transfer) ────────────────────────────
    SetErrorHandler(ErrorHandler),
    ClearErr,

    // ── VBA-observable effects (explicit so the optimizer can't reorder/elide) ─
    /// Take a reference (IUnknown AddRef) — pins object liveness.
    AddRef {
        object: CalcOperand,
    },
    /// Release a reference; `may_terminate` carries the "world" effect because
    /// `Class_Terminate` can run arbitrary user code.
    Release {
        object: CalcOperand,
        may_terminate: bool,
    },
    /// The start of a VBA source statement (drives `Resume` granularity and
    /// finalization timing). `stmt` is the source-statement index. `clear_temps_from`
    /// releases compiler temporaries that belonged to the previous statement while
    /// preserving lower-numbered temps that intentionally live across a compound
    /// statement, such as `For` limits or `With` receivers.
    StmtBoundary {
        stmt: u32,
        clear_temps_from: usize,
    },
    /// A numeric source line label has become the active line number for this
    /// procedure activation. A later caught error copies it into `Erl`.
    SetLineNumber {
        line: i32,
    },
    /// Run parked `Class_Terminate`s to a fixpoint (pinned to statement boundaries
    /// / proc epilogue / the post-fault path).
    DrainTerminations,
    /// Exit Sub, Function, or Property clears Err while a GoTo handler is active.
    ClearErrOnExit,

    // ── A referenced project's `Public` module variables ─────────────────────
    /// Read the variable a `ModuleVar` import names (in its owning program's globals)
    /// into `dst`.
    ExternGlobalGet {
        dst: CalcPlace,
        import: ImportId,
    },
    /// Assign the variable a `ModuleVar` import names; `value` already has its declared
    /// type.
    ExternGlobalSet {
        import: ImportId,
        value: CalcOperand,
    },
}

impl CalcInst {
    /// Whether this instruction can raise a VBA error and therefore transfers to its
    /// block's `fault_target` on failure. The verifier requires a `fault_target` for
    /// any block that contains a fallible instruction.
    ///
    /// This is a **safe over-approximation**: an op is treated as fallible unless it
    /// is *provably* pure. Under-approximating would be unsound — a faulting op in a
    /// block with no landing pad has nowhere to route `On Error`. Note in particular
    /// that even `Widening` arithmetic and `Compare`/`Logical`/`Not`/`Concat` can
    /// raise type mismatch (13) on a non-coercible operand (they go through the same
    /// `arith` functions that return `Result` in the interpreter), and `Bound` can
    /// raise subscript-out-of-range (9) on a non-array.
    pub fn is_fallible(&self) -> bool {
        match self {
            // Provably pure — cannot raise a VBA run-time error.
            CalcInst::AsNew { .. }
            | CalcInst::LoadProcRef { .. }
            | CalcInst::ErrFieldGet { .. }
            | CalcInst::ErlGet { .. }
            | CalcInst::SetErrorHandler(_)
            | CalcInst::ClearErr
            | CalcInst::ClearErrOnExit
            | CalcInst::StmtBoundary { .. }
            | CalcInst::SetLineNumber { .. }
            // `Release` only enqueues; the user code in `Class_Terminate` runs at
            // `DrainTerminations`, whose error handling is bespoke (not the fault
            // edge), so neither routes through `fault_target`.
            | CalcInst::Release { .. }
            | CalcInst::DrainTerminations
            | CalcInst::NewRecord { .. }
            | CalcInst::WithEventsClearOwner { .. }
            | CalcInst::WithEventsFirstOwner { .. }
            | CalcInst::WithEventsNextOwner { .. } => false,

            // These are pure for ordinary operands, but an operand read may lazily
            // instantiate an `As New` slot and run user `Class_Initialize`.
            CalcInst::Assign { .. }
            | CalcInst::Box { .. }
            | CalcInst::VariantChanged { .. }
            | CalcInst::CompareObjectIs { .. }
            | CalcInst::TypeOfIs { .. }
            | CalcInst::AddrOf { .. }
            | CalcInst::MakeRef { .. }
            | CalcInst::ReleaseRef { .. }
            | CalcInst::ForEachEnd { .. }
            | CalcInst::AddRef { .. } => true,

            // `Unbox` is fallible only when it re-checks the tag.
            CalcInst::Unbox { checked, .. } => *checked,

            // Everything else may raise (coercion, all arithmetic/comparison/logic,
            // division, calls, COM/field accessors, array access, object
            // construction running `Class_Initialize`, events, `For Each` over a COM
            // enumerator, …).
            _ => true,
        }
    }
}

/// The control-flow terminator that ends every basic block.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum CalcTerminator {
    /// Unconditional branch.
    Jump(BlockId),
    /// Conditional branch. `cond` is a **pre-computed** Boolean/numeric-truthy
    /// operand: any fallible truthiness coercion (e.g. of a `String` condition) is a
    /// preceding fallible instruction in the block, so the branch itself never
    /// faults — keeping the "terminators are pure control transfers" invariant that
    /// makes the fault model sound.
    Branch {
        cond: CalcOperand,
        then_blk: BlockId,
        else_blk: BlockId,
    },
    /// Return from the procedure (the return value is the function's return local).
    Return,
    /// End top-level execution.
    Halt,
    /// The **landing pad** of a faulting statement: a block whose `fault_target`
    /// edges from that statement's fallible instructions all converge here. Control
    /// arrives after the runtime has populated `Err`. The pad records the resume
    /// target `(resume, resume_next)` and dispatches on the active error mode:
    /// - no active handler → propagate the error as an early return;
    /// - `On Error Resume Next` → continue at `resume_next`;
    /// - `On Error GoTo h` → transfer to the (runtime-held) handler block `h`.
    ///
    /// `resume` is the faulting statement's own start block (the seed a later
    /// `Resume` jumps to); `resume_next` is the following statement's start block (the
    /// seed for `Resume Next`, and the direct target when the mode is `Resume Next`).
    /// The handler block is not a static operand — it lives in the runtime error-mode
    /// cell set by [`OxInst::SetErrorHandler`].
    FaultDispatch {
        resume: BlockId,
        resume_next: BlockId,
    },
    /// `Resume` — re-enter the faulting statement (jumps to the resume target's
    /// `resume` block, captured by the [`OxTerminator::FaultDispatch`] that fired).
    Resume,
    /// `Resume Next` — continue past the faulting statement (the resume target's
    /// `resume_next` block).
    ResumeNext,
    /// `Resume <label>`.
    ResumeLabel(BlockId),
    /// `Err.Raise Number[, Source][, Description][, HelpFile][, HelpContext]` /
    /// `Error <n>`. `number` is the error code operand (a `Const` when statically
    /// known); the optional explicit fields fall back to the VBA defaults for the
    /// number at raise time, or inherit when `inherit` applies.
    ///
    /// `inherit` selects omitted-argument semantics: `true` (`Err.Raise`) inherits the
    /// un-cleared `Err` field per MS-VBAL §9071; `false` (the legacy `Error <n>`
    /// statement) always takes the defaults (oracle-confirmed — `Error <n>` does not
    /// inherit).
    Raise {
        number: CalcOperand,
        source: Option<CalcOperand>,
        description: Option<CalcOperand>,
        help_file: Option<CalcOperand>,
        help_context: Option<CalcOperand>,
        inherit: bool,
    },
    /// `GoSub <label>` — push a return point and branch.
    GoSub { target: BlockId, ret: BlockId },
    /// `Return` from the most recent `GoSub`.
    GoSubReturn,
    /// Statically unreachable (e.g. after an unconditional `Exit`).
    Unreachable,
}

impl CalcTerminator {
    /// Whether ending a block with this terminator can raise a VBA run-time error and
    /// must therefore route through the enclosing statement's fault pad (so `On Error`
    /// can catch it). `Branch` is a pure transfer (its condition is a pre-computed
    /// operand) and `Jump`/`Return`/`FaultDispatch`/… are control moves; the
    /// fallible terminators are the raises plus the resume/return forms that can fail:
    /// - `Raise` — `Err.Raise` / `Error n`;
    /// - `Resume`/`ResumeNext`/`ResumeLabel` — error 20 ("Resume without error") when
    ///   there is no active error (MS-VBAL §5.4.4.2);
    /// - `GoSubReturn` — error 3 ("Return without GoSub") on an empty resumption list
    ///   (MS-VBAL §5.4.2.15);
    /// - `GoSub` — error 28 ("Out of stack space") when too many wait for their `Return`.
    pub fn is_fallible(&self) -> bool {
        matches!(
            self,
            CalcTerminator::Raise { .. }
                | CalcTerminator::Resume
                | CalcTerminator::ResumeNext
                | CalcTerminator::ResumeLabel(_)
                | CalcTerminator::GoSub { .. }
                | CalcTerminator::GoSubReturn
        )
    }
}

/// One basic block: a list of straight-line instructions, an optional fault landing
/// pad for the fallible ones, and a single control terminator.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CalcBlock {
    pub id: BlockId,
    pub instrs: Vec<CalcInst>,
    /// The landing pad that this block's fallible instructions transfer to on a
    /// raised error (the enclosing statement's handler-dispatch block). Required
    /// when any instruction in `instrs` is fallible.
    pub fault_target: Option<BlockId>,
    pub terminator: CalcTerminator,
}

impl CalcBlock {
    /// A block with no instructions and the given terminator.
    pub fn new(id: BlockId, terminator: CalcTerminator) -> Self {
        Self {
            id,
            instrs: Vec::new(),
            fault_target: None,
            terminator,
        }
    }
}

/// The successor blocks named by a terminator (for CFG traversal / verification).
/// Note: this does **not** include `fault_target` (a block property) nor the
/// runtime-resolved `Resume`/`GoSubReturn` targets. For
/// [`OxTerminator::FaultDispatch`] both `resume` and `resume_next` are reported (both
/// are blocks the fault/resume machinery can transfer to); the *runtime-held* handler
/// block is dynamic and therefore not a static successor (like `Resume`'s target).
pub fn terminator_successors(t: &CalcTerminator) -> Vec<BlockId> {
    match t {
        CalcTerminator::Jump(b) | CalcTerminator::ResumeLabel(b) => vec![*b],
        CalcTerminator::Branch {
            then_blk, else_blk, ..
        } => vec![*then_blk, *else_blk],
        CalcTerminator::GoSub { target, ret } => vec![*target, *ret],
        CalcTerminator::FaultDispatch {
            resume,
            resume_next,
        } => vec![*resume, *resume_next],
        CalcTerminator::Return
        | CalcTerminator::Halt
        | CalcTerminator::Resume
        | CalcTerminator::ResumeNext
        | CalcTerminator::Raise { .. }
        | CalcTerminator::GoSubReturn
        | CalcTerminator::Unreachable => Vec::new(),
    }
}

/// The operands this terminator reads (for use/liveness checks). `Branch` reads its
/// condition; `Raise` reads its number plus any explicit Source/Description operands;
/// every other terminator is a pure control transfer.
pub fn terminator_operands(t: &CalcTerminator) -> Vec<&CalcOperand> {
    match t {
        CalcTerminator::Branch { cond, .. } => vec![cond],
        CalcTerminator::Raise {
            number,
            source,
            description,
            help_file,
            help_context,
            ..
        } => {
            let mut ops = vec![number];
            ops.extend(source.iter());
            ops.extend(description.iter());
            ops.extend(help_file.iter());
            ops.extend(help_context.iter());
            ops
        }
        _ => Vec::new(),
    }
}

#[doc(hidden)]
pub use self::{
    CalcAsNew as OxAsNew, CalcBlock as OxBlock, CalcInst as OxInst, CalcTerminator as OxTerminator,
};
