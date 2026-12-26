//! A structural verifier for CalcVBA IR.
//!
//! It checks CFG well-formedness — block-id consistency, in-range terminator /
//! fault-target / label targets, a fault landing pad for every block that contains a
//! fallible instruction, valid entry/return/param shape, in-range func/import/class
//! references, in-range local/global/temp references, and that every `ComCallEarly`'s
//! [`crate::com::ComMethodRef`] resolves (interface in range, a COM — not project —
//! interface, member in range).

use std::collections::HashSet;

use crate::analysis::escape_facts;
use crate::com::{ComInterface, ComMethodRef};
use crate::inst::{CalcAsNew, CalcInst, ErrorHandler, terminator_operands, terminator_successors};
use crate::passes::{assign_repr_preserving, operand_ty, place_ty};
use crate::program::{CalcFunc, CalcProgram};
use crate::ty::CalcTy;
use crate::value::{
    CalcAddrBase, CalcAddrStep, CalcArg, CalcCallArg, CalcNativeCallee, CalcOperand, CalcPlace,
};
use calcvba_bundle::{ProcedureKind, ProjectMemberKind, REAL_DEPTH, RealStep};

/// A single structural defect found by [`verify_program`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VerifyError {
    BadEventRoute {
        route: usize,
        reason: &'static str,
    },
    /// `block.id` does not match its position in the block list.
    BlockIdMismatch {
        func: usize,
        position: usize,
        id: usize,
    },
    /// The function's entry block index is out of range.
    BadEntry {
        func: usize,
        entry: usize,
        blocks: usize,
    },
    /// The program's entry `FuncId` is out of range.
    BadProgramEntry {
        entry: usize,
        funcs: usize,
    },
    /// The program's `global_initializer` `FuncId` is out of range.
    /// An export names a procedure or class the program does not have.
    BadExportTarget {
        export: usize,
        class: bool,
        target: usize,
        limit: usize,
    },
    BadGlobalInitializer {
        initializer: usize,
        funcs: usize,
    },
    /// A terminator names a successor block that does not exist.
    BadSuccessor {
        func: usize,
        block: usize,
        target: usize,
        blocks: usize,
    },
    /// A block's `fault_target` names a block that does not exist.
    BadFaultTarget {
        func: usize,
        block: usize,
        target: usize,
        blocks: usize,
    },
    /// A block contains a fallible instruction but has no `fault_target`.
    MissingFaultTarget {
        func: usize,
        block: usize,
        inst: usize,
    },
    /// A block ends in a fallible terminator (`Raise`/`Resume*`/`GoSubReturn`) but has
    /// no `fault_target`, so a raised error could not reach the statement's handler.
    MissingFaultTargetForTerminator {
        func: usize,
        block: usize,
    },
    /// `param_count` exceeds the number of locals.
    BadParamCount {
        func: usize,
        param_count: usize,
        locals: usize,
    },
    /// A parameter's local has no parameter metadata.
    ParamWithoutMetadata {
        func: usize,
        local: usize,
    },
    /// An external call describes fewer or more parameters than it counts.
    BadExternalCall {
        descriptor: usize,
        param_count: usize,
    },
    /// An instruction calls an external procedure the program does not describe.
    BadDeclareRef {
        func: usize,
        block: usize,
        inst: usize,
        descriptor_id: u32,
    },
    /// A record field index is outside the record's layout.
    BadRecordField {
        func: usize,
        block: usize,
        inst: usize,
        index: usize,
        fields: usize,
    },
    /// The return local index is out of range.
    BadReturnLocal {
        func: usize,
        local: usize,
        locals: usize,
    },
    /// A place or operand names a local outside the function frame.
    BadLocalRef {
        func: usize,
        block: usize,
        inst: Option<usize>,
        local: usize,
        locals: usize,
    },
    /// A place or operand names a global outside the program global table.
    BadGlobalRef {
        func: usize,
        block: usize,
        inst: Option<usize>,
        global: usize,
        globals: usize,
    },
    /// A place or operand names a temp outside the function temp table.
    BadTempRef {
        func: usize,
        block: usize,
        inst: Option<usize>,
        temp: usize,
        temps: usize,
    },
    /// A statement-boundary temp clear floor is beyond the function temp table.
    BadStmtBoundaryTemp {
        func: usize,
        block: usize,
        inst: usize,
        clear_temps_from: usize,
        temps: usize,
    },
    /// A local's stored escape flag disagrees with the shared escape analysis.
    BadEscapedLocal {
        func: usize,
        local: usize,
        expected: bool,
        actual: bool,
    },
    /// An `Assign` copies between different machine representations without an explicit
    /// `Box`/`Unbox`/`Coerce`.
    BadAssignRepresentation {
        func: usize,
        block: usize,
        inst: usize,
        dst: CalcTy,
        src: CalcTy,
    },
    /// A `CallProc` names a function that does not exist.
    BadProcRef {
        func: usize,
        block: usize,
        inst: usize,
        proc: usize,
        funcs: usize,
    },
    /// A cross-bundle reference names an import that does not exist.
    BadImportRef {
        func: usize,
        block: usize,
        inst: usize,
        import: usize,
        imports: usize,
    },
    /// An object instruction names a class that does not exist.
    BadClassRef {
        func: usize,
        block: usize,
        inst: usize,
        class: usize,
        classes: usize,
    },
    /// A class field `As New` binding names a referenced project import that does not exist.
    BadClassFieldAsNewImportRef {
        class_index: usize,
        field: i32,
        import: usize,
        imports: usize,
    },
    /// A class field `As New` binding names a project class that does not exist.
    BadClassFieldAsNewClassRef {
        class_index: usize,
        field: i32,
        class: usize,
        classes: usize,
    },
    /// A class declares the same instance field token more than once.
    DuplicateClassFieldToken {
        class_index: usize,
        field: i32,
    },
    /// A class field `As New` binding names a field token absent from the class field table.
    BadClassFieldAsNewFieldRef {
        class_index: usize,
        field: i32,
    },
    /// A class lifecycle hook names a function outside the program function table.
    BadClassLifecycleProcRef {
        class_index: usize,
        hook: &'static str,
        proc: usize,
        funcs: usize,
    },
    /// A class lifecycle hook procedure does not start with the hidden `Me` receiver
    /// parameter required by the class/member ABI.
    BadClassLifecycleReceiver {
        class_index: usize,
        hook: &'static str,
        proc: usize,
        param_count: usize,
        first_local: Option<String>,
    },
    /// A class lifecycle hook points at a non-`Sub` procedure.
    BadClassLifecycleProcKind {
        class_index: usize,
        hook: &'static str,
        proc: usize,
        kind: ProcedureKind,
    },
    /// A class method descriptor names a function outside the program function table.
    BadClassMethodProcRef {
        class_index: usize,
        method_index: usize,
        proc: usize,
        funcs: usize,
    },
    /// A class method procedure does not start with the hidden `Me` receiver
    /// parameter required by the class/member ABI.
    BadClassMethodReceiver {
        class_index: usize,
        method_index: usize,
        proc: usize,
        param_count: usize,
        first_local: Option<String>,
    },
    /// A class method descriptor's accessor kind disagrees with the target procedure kind.
    BadClassMethodProcKind {
        class_index: usize,
        method_index: usize,
        proc: usize,
        member_kind: ProjectMemberKind,
        proc_kind: ProcedureKind,
    },
    /// A class `Property Let`/`Property Set` descriptor target does not expose the
    /// assigned-value parameter as the final source-visible parameter after hidden `Me`.
    BadClassPropertySetterValueParam {
        class_index: usize,
        method_index: usize,
        proc: usize,
        member_kind: ProjectMemberKind,
        visible_params: usize,
        param_count: usize,
        locals: usize,
    },
    /// A class `Property Let`/`Property Set` descriptor target carries the assigned
    /// value parameter as ByRef instead of VBA's runtime-ByVal setter value.
    BadClassPropertySetterValueByRef {
        class_index: usize,
        method_index: usize,
        proc: usize,
        member_kind: ProjectMemberKind,
        param_index: usize,
        name: String,
    },
    /// A class marks multiple differently named dispatch members as default.
    AmbiguousClassDefaultMember {
        class_index: usize,
        method_index: usize,
        first_name: String,
        name: String,
    },
    /// A class default-member row carries an explicit non-zero DISPID.
    BadClassDefaultMemberDispid {
        class_index: usize,
        method_index: usize,
        name: String,
        kind: ProjectMemberKind,
        dispid: i32,
    },
    /// A class marks more than one dispatch row as `_NewEnum`.
    DuplicateClassEnumeratorMember {
        class_index: usize,
        method_index: usize,
        first_method_index: usize,
        name: String,
    },
    /// A class marks a setter as `_NewEnum`; project enumerators must be callable
    /// with get/method semantics because the runtime invokes them with no assigned value.
    BadClassEnumeratorMemberKind {
        class_index: usize,
        method_index: usize,
        name: String,
        kind: ProjectMemberKind,
    },
    /// A `_NewEnum` row carries an explicit DISPID other than -4.
    BadClassEnumeratorDispid {
        class_index: usize,
        method_index: usize,
        name: String,
        kind: ProjectMemberKind,
        dispid: i32,
    },
    /// A `_NewEnum` target has source-visible parameters, but VM enumeration invokes
    /// project enumerators with only the hidden `Me` receiver.
    BadClassEnumeratorVisibleParams {
        class_index: usize,
        method_index: usize,
        proc: usize,
        visible_params: usize,
        param_count: usize,
    },
    /// A class method dispatch table contains a duplicate case-insensitive name/kind key.
    DuplicateClassMethod {
        class_index: usize,
        method_index: usize,
        name: String,
        kind: ProjectMemberKind,
    },
    /// An `On Error GoTo <label>` names a block that does not exist.
    BadLabelTarget {
        func: usize,
        block: usize,
        inst: usize,
        target: usize,
        blocks: usize,
    },
    /// A `ComCallEarly` names an interface-table entry that does not exist.
    BadComIfaceRef {
        func: usize,
        block: usize,
        inst: usize,
        iface: usize,
        interfaces: usize,
    },
    /// A `ComCallEarly` names a *project* `Implements` interface — an early-bound COM
    /// call requires a COM interface (project interface members lower to typed proc
    /// dispatch, not `ComCallEarly`).
    ComCallEarlyOnProjectIface {
        func: usize,
        block: usize,
        inst: usize,
        iface: usize,
    },
    /// A `Real` expression whose steps do not fit its operands.
    BadRealExpression {
        func: usize,
        block: usize,
        inst: usize,
    },
    /// A `ComCallEarly` names a member index past the end of its COM interface's
    /// member list.
    BadComMemberRef {
        func: usize,
        block: usize,
        inst: usize,
        iface: usize,
        member: usize,
        members: usize,
    },
}

/// Whether the steps use every operand, never hold too many values, and leave one.
fn real_steps_balance(steps: &[RealStep], operands: usize) -> bool {
    if steps == [RealStep::TooComplex] {
        return operands == 0;
    }
    let mut held = 0usize;
    let mut loads = 0;
    for step in steps {
        if step.is_load() {
            held += 1;
            loads += 1;
        } else if *step == RealStep::TooComplex || held < step.arity() {
            return false;
        } else {
            held -= step.arity() - 1;
        }
        if held > REAL_DEPTH {
            return false;
        }
    }
    held == 1 && loads == operands
}

fn site(block: usize, inst: Option<usize>) -> String {
    match inst {
        Some(inst) => format!("block {block} inst {inst}"),
        None => format!("block {block} terminator"),
    }
}

impl std::fmt::Display for VerifyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            VerifyError::BadEventRoute { route, reason } => {
                write!(f, "event route {route}: {reason}")
            }
            VerifyError::BlockIdMismatch { func, position, id } => write!(
                f,
                "func {func}: block at position {position} has id {id} (must equal its position)"
            ),
            VerifyError::BadEntry {
                func,
                entry,
                blocks,
            } => {
                write!(
                    f,
                    "func {func}: entry block {entry} out of range ({blocks} blocks)"
                )
            }
            VerifyError::BadProgramEntry { entry, funcs } => {
                write!(f, "program entry func {entry} out of range ({funcs} funcs)")
            }
            VerifyError::BadExportTarget {
                export,
                class,
                target,
                limit,
            } => write!(
                f,
                "export {export} targets {} {target} out of range ({limit} available)",
                if *class { "class" } else { "func" }
            ),
            VerifyError::BadGlobalInitializer { initializer, funcs } => write!(
                f,
                "program global_initializer func {initializer} out of range ({funcs} funcs)"
            ),
            VerifyError::BadSuccessor {
                func,
                block,
                target,
                blocks,
            } => write!(
                f,
                "func {func} block {block}: successor {target} out of range ({blocks} blocks)"
            ),
            VerifyError::BadFaultTarget {
                func,
                block,
                target,
                blocks,
            } => write!(
                f,
                "func {func} block {block}: fault_target {target} out of range ({blocks} blocks)"
            ),
            VerifyError::BadRealExpression { func, block, inst } => write!(
                f,
                "func {func} block {block} inst {inst}: malformed floating expression"
            ),
            VerifyError::MissingFaultTarget { func, block, inst } => write!(
                f,
                "func {func} block {block}: instruction {inst} is fallible but the block has no fault_target"
            ),
            VerifyError::MissingFaultTargetForTerminator { func, block } => write!(
                f,
                "func {func} block {block}: terminator is fallible (Raise) but the block has no fault_target"
            ),
            VerifyError::BadParamCount {
                func,
                param_count,
                locals,
            } => write!(
                f,
                "func {func}: param_count {param_count} exceeds local count {locals}"
            ),
            VerifyError::ParamWithoutMetadata { func, local } => write!(
                f,
                "func {func}: parameter local {local} has no parameter metadata"
            ),
            VerifyError::BadExternalCall {
                descriptor,
                param_count,
            } => write!(
                f,
                "external call {descriptor}: its parameter lists do not have its {param_count} parameters"
            ),
            VerifyError::BadDeclareRef {
                func,
                block,
                inst,
                descriptor_id,
            } => write!(
                f,
                "func {func} block {block} inst {inst}: no external call {descriptor_id}"
            ),
            VerifyError::BadRecordField {
                func,
                block,
                inst,
                index,
                fields,
            } => write!(
                f,
                "func {func} block {block} inst {inst}: field {index} of a record of {fields} fields"
            ),
            VerifyError::BadReturnLocal {
                func,
                local,
                locals,
            } => write!(
                f,
                "func {func}: return local {local} out of range ({locals} locals)"
            ),
            VerifyError::BadLocalRef {
                func,
                block,
                inst,
                local,
                locals,
            } => write!(
                f,
                "func {func} {}: local {local} out of range ({locals} locals)",
                site(*block, *inst)
            ),
            VerifyError::BadGlobalRef {
                func,
                block,
                inst,
                global,
                globals,
            } => write!(
                f,
                "func {func} {}: global {global} out of range ({globals} globals)",
                site(*block, *inst)
            ),
            VerifyError::BadTempRef {
                func,
                block,
                inst,
                temp,
                temps,
            } => write!(
                f,
                "func {func} {}: temp {temp} out of range ({temps} temps)",
                site(*block, *inst)
            ),
            VerifyError::BadStmtBoundaryTemp {
                func,
                block,
                inst,
                clear_temps_from,
                temps,
            } => write!(
                f,
                "func {func} block {block} inst {inst}: StmtBoundary clear_temps_from {clear_temps_from} out of range ({temps} temps)"
            ),
            VerifyError::BadEscapedLocal {
                func,
                local,
                expected,
                actual,
            } => write!(
                f,
                "func {func}: local {local} escaped={actual} but escape analysis expects {expected}"
            ),
            VerifyError::BadAssignRepresentation {
                func,
                block,
                inst,
                dst,
                src,
            } => write!(
                f,
                "func {func} block {block} inst {inst}: Assign copies {src:?} into {dst:?} without an explicit representation conversion"
            ),
            VerifyError::BadProcRef {
                func,
                block,
                inst,
                proc,
                funcs,
            } => write!(
                f,
                "func {func} block {block} inst {inst}: CallProc proc {proc} out of range ({funcs} funcs)"
            ),
            VerifyError::BadImportRef {
                func,
                block,
                inst,
                import,
                imports,
            } => write!(
                f,
                "func {func} block {block} inst {inst}: import {import} out of range ({imports} imports)"
            ),
            VerifyError::BadClassRef {
                func,
                block,
                inst,
                class,
                classes,
            } => write!(
                f,
                "func {func} block {block} inst {inst}: class {class} out of range ({classes} classes)"
            ),
            VerifyError::BadClassFieldAsNewImportRef {
                class_index,
                field,
                import,
                imports,
            } => write!(
                f,
                "class {class_index} field {field}: As New import {import} out of range ({imports} imports)"
            ),
            VerifyError::BadClassFieldAsNewClassRef {
                class_index,
                field,
                class,
                classes,
            } => write!(
                f,
                "class {class_index} field {field}: As New class {class} out of range ({classes} classes)"
            ),
            VerifyError::DuplicateClassFieldToken { class_index, field } => write!(
                f,
                "class {class_index}: duplicate field token {field} in class field table"
            ),
            VerifyError::BadClassFieldAsNewFieldRef { class_index, field } => write!(
                f,
                "class {class_index} field {field}: As New field token is absent from the class field table"
            ),
            VerifyError::BadClassLifecycleProcRef {
                class_index,
                hook,
                proc,
                funcs,
            } => write!(
                f,
                "class {class_index} {hook} proc {proc} out of range ({funcs} funcs)"
            ),
            VerifyError::BadClassLifecycleReceiver {
                class_index,
                hook,
                proc,
                param_count,
                first_local,
            } => write!(
                f,
                "class {class_index} {hook} proc {proc} must start with hidden Me receiver parameter (param_count={param_count}, first_local={first_local:?})"
            ),
            VerifyError::BadClassLifecycleProcKind {
                class_index,
                hook,
                proc,
                kind,
            } => write!(
                f,
                "class {class_index} {hook} proc {proc} has kind {kind:?}, expected Sub"
            ),
            VerifyError::BadClassMethodProcRef {
                class_index,
                method_index,
                proc,
                funcs,
            } => write!(
                f,
                "class {class_index} method {method_index} proc {proc} out of range ({funcs} funcs)"
            ),
            VerifyError::BadClassMethodReceiver {
                class_index,
                method_index,
                proc,
                param_count,
                first_local,
            } => write!(
                f,
                "class {class_index} method {method_index} proc {proc} must start with hidden Me receiver parameter (param_count={param_count}, first_local={first_local:?})"
            ),
            VerifyError::BadClassMethodProcKind {
                class_index,
                method_index,
                proc,
                member_kind,
                proc_kind,
            } => write!(
                f,
                "class {class_index} method {method_index} proc {proc} has kind {proc_kind:?}, incompatible with member kind {member_kind:?}"
            ),
            VerifyError::BadClassPropertySetterValueParam {
                class_index,
                method_index,
                proc,
                member_kind,
                visible_params,
                param_count,
                locals,
            } => write!(
                f,
                "class {class_index} method {method_index} proc {proc} member {member_kind:?} must expose a final source-visible setter value parameter after hidden Me (visible_params={visible_params}, param_count={param_count}, locals={locals})"
            ),
            VerifyError::BadClassPropertySetterValueByRef {
                class_index,
                method_index,
                proc,
                member_kind,
                param_index,
                name,
            } => write!(
                f,
                "class {class_index} method {method_index} proc {proc} member {member_kind:?} setter value parameter {param_index} ({name:?}) must be runtime ByVal"
            ),
            VerifyError::AmbiguousClassDefaultMember {
                class_index,
                method_index,
                first_name,
                name,
            } => write!(
                f,
                "class {class_index} method {method_index}: default member {name:?} conflicts with existing default member {first_name:?}"
            ),
            VerifyError::BadClassDefaultMemberDispid {
                class_index,
                method_index,
                name,
                kind,
                dispid,
            } => write!(
                f,
                "class {class_index} method {method_index} {name:?}/{kind:?}: default member explicit DISPID must be 0, got {dispid}"
            ),
            VerifyError::DuplicateClassEnumeratorMember {
                class_index,
                method_index,
                first_method_index,
                name,
            } => write!(
                f,
                "class {class_index} method {method_index}: duplicate _NewEnum member {name:?} conflicts with method {first_method_index}"
            ),
            VerifyError::BadClassEnumeratorMemberKind {
                class_index,
                method_index,
                name,
                kind,
            } => write!(
                f,
                "class {class_index} method {method_index} {name:?}: _NewEnum member kind must be PropertyGet or Method, got {kind:?}"
            ),
            VerifyError::BadClassEnumeratorDispid {
                class_index,
                method_index,
                name,
                kind,
                dispid,
            } => write!(
                f,
                "class {class_index} method {method_index} {name:?}/{kind:?}: _NewEnum explicit DISPID must be -4, got {dispid}"
            ),
            VerifyError::BadClassEnumeratorVisibleParams {
                class_index,
                method_index,
                proc,
                visible_params,
                param_count,
            } => write!(
                f,
                "class {class_index} method {method_index} proc {proc}: _NewEnum target must not expose source-visible parameters (visible_params={visible_params}, param_count={param_count})"
            ),
            VerifyError::DuplicateClassMethod {
                class_index,
                method_index,
                name,
                kind,
            } => write!(
                f,
                "class {class_index} method {method_index}: duplicate dispatch key {name:?}/{kind:?}"
            ),
            VerifyError::BadLabelTarget {
                func,
                block,
                inst,
                target,
                blocks,
            } => write!(
                f,
                "func {func} block {block} inst {inst}: On Error label {target} out of range ({blocks} blocks)"
            ),
            VerifyError::BadComIfaceRef {
                func,
                block,
                inst,
                iface,
                interfaces,
            } => write!(
                f,
                "func {func} block {block} inst {inst}: ComCallEarly interface {iface} out of range ({interfaces} com_interfaces)"
            ),
            VerifyError::ComCallEarlyOnProjectIface {
                func,
                block,
                inst,
                iface,
            } => write!(
                f,
                "func {func} block {block} inst {inst}: ComCallEarly targets project interface {iface} (needs a COM interface)"
            ),
            VerifyError::BadComMemberRef {
                func,
                block,
                inst,
                iface,
                member,
                members,
            } => write!(
                f,
                "func {func} block {block} inst {inst}: ComCallEarly member {member} out of range ({members} members of com_interface {iface})"
            ),
        }
    }
}

impl std::error::Error for VerifyError {}

/// Verify an entire program. Returns every structural defect found (empty ⇒ valid).
pub fn verify_program(program: &CalcProgram) -> Result<(), Vec<VerifyError>> {
    let mut errors = Vec::new();
    let funcs = program.funcs.len();
    // The program-level entry and global-initializer `FuncId`s are dereferenced
    // directly when a frame is built (`Vm3::new_frame_in` indexes `funcs[..]`),
    // so an out-of-range one from a corrupt image would panic the host; reject it.
    if let Some(entry) = program.entry
        && entry.0 >= funcs
    {
        errors.push(VerifyError::BadProgramEntry {
            entry: entry.0,
            funcs,
        });
    }
    if let Some(initializer) = program.global_initializer
        && initializer.0 >= funcs
    {
        errors.push(VerifyError::BadGlobalInitializer {
            initializer: initializer.0,
            funcs,
        });
    }
    for (export, item) in program.exports.iter().enumerate() {
        let (class, target, limit) = match item.target {
            calcvba_bundle::ExportTarget::Proc(target) => (false, target, funcs),
            calcvba_bundle::ExportTarget::Class(target) => (true, target, program.classes.len()),
            calcvba_bundle::ExportTarget::Global(target) => (false, target, program.globals.len()),
        };
        if target >= limit {
            errors.push(VerifyError::BadExportTarget {
                export,
                class,
                target,
                limit,
            });
        }
    }
    for (descriptor, call) in program.external_calls.iter().enumerate() {
        if call.param_types.len() != call.param_count || call.param_by_ref.len() != call.param_count
        {
            errors.push(VerifyError::BadExternalCall {
                descriptor,
                param_count: call.param_count,
            });
        }
    }
    verify_classes(program, &mut errors);
    verify_event_routes(program, &mut errors);
    for (fi, func) in program.funcs.iter().enumerate() {
        verify_func(program, fi, func, &mut errors);
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

fn verify_event_routes(program: &CalcProgram, errors: &mut Vec<VerifyError>) {
    let mut seen = HashSet::new();
    for (index, route) in program.event_routes.iter().enumerate() {
        let mut fail = |reason| {
            errors.push(VerifyError::BadEventRoute {
                route: index,
                reason,
            })
        };
        let Some(handler) = program.funcs.get(route.handler) else {
            fail("handler is out of range");
            continue;
        };
        if handler.kind != ProcedureKind::Sub || !func_has_hidden_me_receiver(handler) {
            fail("handler must be a Sub with Me");
        }
        if route
            .document_class
            .is_some_and(|class| class >= program.classes.len())
        {
            fail("document class is out of range");
        }
        let source = route
            .native
            .as_ref()
            .and_then(|native| native.connection_point_iid.as_deref());
        if !seen.insert((route.binding, route.event, source)) {
            fail("duplicate source event route");
        }
        let Some(native) = &route.native else {
            continue;
        };
        if native.token != route.event
            || usize::from(native.callback_arity) != native.parameter_types.len()
            || handler.param_count != native.parameter_types.len() + 1
            || (!native.parameter_iids.is_empty()
                && native.parameter_iids.len() != native.parameter_types.len())
        {
            fail("native event arity or identity disagrees");
        }
        if native.dispatch_path == calcvba_com::TypeLibEventDispatchPath::Dispatch
            && (native.dispatch_member_id != Some(route.event)
                || source
                    .and_then(calcvba_com::ComInterfaceIid::parse)
                    .is_none_or(|iid| iid.is_null()))
        {
            fail("invalid dispatch source IID or DISPID");
        }
        for (i, ty) in native.parameter_types.iter().enumerate() {
            if handler.locals.get(i + 1).is_none_or(|local| {
                !event_parameter_matches(
                    program,
                    ty,
                    native.parameter_iids.get(i).copied().flatten(),
                    &local.ty,
                )
            }) {
                fail("handler parameter type disagrees");
            }
            if handler
                .locals
                .get(i + 1)
                .and_then(|local| local.param.as_ref())
                .is_none_or(|p| p.by_ref != ty.is_by_ref() || p.optional || p.variadic)
            {
                fail("handler passing mode disagrees");
            }
        }
    }
}

fn event_parameter_matches(
    program: &CalcProgram,
    native: &calcvba_com::TypeLibParamType,
    iid: Option<calcvba_com::ComInterfaceIid>,
    ty: &CalcTy,
) -> bool {
    use calcvba_com::TypeLibParamType as P;
    if matches!(native, P::Object | P::ByRefObject) {
        return match (ty, iid) {
            (CalcTy::Object(crate::ObjClass::ComIface(interface)), Some(iid)) => {
                matches!(program.com_interfaces.get(interface.0),Some(ComInterface::Com(metadata)) if metadata.iid==Some(iid))
            }
            // `Sh As Object` in Excel's SheetChange: a Windows type library names IDispatch.
            (CalcTy::Object(crate::ObjClass::Untyped), Some(iid)) => {
                iid == calcvba_com::ComInterfaceIid::DISPATCH
            }
            (CalcTy::Object(_), None) => true,
            _ => false,
        };
    }
    iid.is_none()
        && matches!(
            (native, ty),
            (P::Variant | P::ByRefVariant, CalcTy::Variant)
                | (P::Boolean | P::ByRefBoolean, CalcTy::Bool)
                | (P::Byte | P::ByRefByte, CalcTy::Byte)
                | (P::Integer | P::ByRefInteger, CalcTy::Integer)
                | (P::Long | P::ByRefLong, CalcTy::Long)
                | (P::LongLong | P::ByRefLongLong, CalcTy::LongLong)
                | (
                    P::LongPtr | P::ByRefLongPtr,
                    CalcTy::Long | CalcTy::LongLong
                )
                | (P::Single | P::ByRefSingle, CalcTy::Single)
                | (P::Double | P::ByRefDouble, CalcTy::Double)
                | (P::String | P::ByRefString, CalcTy::Str)
                | (P::Currency | P::ByRefCurrency, CalcTy::Currency)
                | (P::Date | P::ByRefDate, CalcTy::Date)
                | (P::Decimal | P::ByRefDecimal, CalcTy::Decimal)
                | (P::Record | P::ByRefRecord, CalcTy::Record(_))
        )
}

fn verify_classes(program: &CalcProgram, errors: &mut Vec<VerifyError>) {
    let imports = program.imports.len();
    let classes = program.classes.len();
    let funcs = program.funcs.len();
    for (class_index, class) in program.classes.iter().enumerate() {
        if let Some(proc) = class.initialize {
            if proc.0 >= funcs {
                errors.push(VerifyError::BadClassLifecycleProcRef {
                    class_index,
                    hook: "Class_Initialize",
                    proc: proc.0,
                    funcs,
                });
            } else if !func_has_hidden_me_receiver(&program.funcs[proc.0]) {
                errors.push(VerifyError::BadClassLifecycleReceiver {
                    class_index,
                    hook: "Class_Initialize",
                    proc: proc.0,
                    param_count: program.funcs[proc.0].param_count,
                    first_local: program.funcs[proc.0]
                        .locals
                        .first()
                        .map(|local| local.name.clone()),
                });
            } else if program.funcs[proc.0].kind != ProcedureKind::Sub {
                errors.push(VerifyError::BadClassLifecycleProcKind {
                    class_index,
                    hook: "Class_Initialize",
                    proc: proc.0,
                    kind: program.funcs[proc.0].kind,
                });
            }
        }
        if let Some(proc) = class.terminate {
            if proc.0 >= funcs {
                errors.push(VerifyError::BadClassLifecycleProcRef {
                    class_index,
                    hook: "Class_Terminate",
                    proc: proc.0,
                    funcs,
                });
            } else if !func_has_hidden_me_receiver(&program.funcs[proc.0]) {
                errors.push(VerifyError::BadClassLifecycleReceiver {
                    class_index,
                    hook: "Class_Terminate",
                    proc: proc.0,
                    param_count: program.funcs[proc.0].param_count,
                    first_local: program.funcs[proc.0]
                        .locals
                        .first()
                        .map(|local| local.name.clone()),
                });
            } else if program.funcs[proc.0].kind != ProcedureKind::Sub {
                errors.push(VerifyError::BadClassLifecycleProcKind {
                    class_index,
                    hook: "Class_Terminate",
                    proc: proc.0,
                    kind: program.funcs[proc.0].kind,
                });
            }
        }
        let mut method_keys = HashSet::new();
        let mut default_member_name: Option<(String, String)> = None;
        let mut enumerator_member_index: Option<usize> = None;
        for (method_index, method) in class.methods.iter().enumerate() {
            if method.proc.0 >= funcs {
                errors.push(VerifyError::BadClassMethodProcRef {
                    class_index,
                    method_index,
                    proc: method.proc.0,
                    funcs,
                });
            } else if !func_has_hidden_me_receiver(&program.funcs[method.proc.0]) {
                errors.push(VerifyError::BadClassMethodReceiver {
                    class_index,
                    method_index,
                    proc: method.proc.0,
                    param_count: program.funcs[method.proc.0].param_count,
                    first_local: program.funcs[method.proc.0]
                        .locals
                        .first()
                        .map(|local| local.name.clone()),
                });
            } else if !class_member_kind_matches_proc_kind(
                method.kind,
                program.funcs[method.proc.0].kind,
            ) {
                errors.push(VerifyError::BadClassMethodProcKind {
                    class_index,
                    method_index,
                    proc: method.proc.0,
                    member_kind: method.kind,
                    proc_kind: program.funcs[method.proc.0].kind,
                });
            } else if matches!(
                method.kind,
                ProjectMemberKind::PropertyLet | ProjectMemberKind::PropertySet
            ) {
                verify_class_property_setter_value_param(
                    class_index,
                    method_index,
                    method.proc.0,
                    method.kind,
                    &program.funcs[method.proc.0],
                    errors,
                );
            }
            if method.is_default_member {
                verify_class_default_member_metadata(
                    class_index,
                    method_index,
                    method,
                    &mut default_member_name,
                    errors,
                );
            }
            if method.is_enumerator_member {
                verify_class_enumerator_member_metadata(
                    class_index,
                    method_index,
                    method,
                    program.funcs.get(method.proc.0),
                    &mut enumerator_member_index,
                    errors,
                );
            }
            if !method_keys.insert((method.name.to_ascii_lowercase(), method.kind)) {
                errors.push(VerifyError::DuplicateClassMethod {
                    class_index,
                    method_index,
                    name: method.name.clone(),
                    kind: method.kind,
                });
            }
        }
        let mut fields = HashSet::new();
        for field in &class.fields {
            if !fields.insert(field.token) {
                errors.push(VerifyError::DuplicateClassFieldToken {
                    class_index,
                    field: field.token,
                });
            }
        }
        for field in &class.as_new_fields {
            if !fields.contains(&field.field) {
                errors.push(VerifyError::BadClassFieldAsNewFieldRef {
                    class_index,
                    field: field.field,
                });
            }
            match &field.binding {
                CalcAsNew::ExternClass { import } if import.0 >= imports => {
                    errors.push(VerifyError::BadClassFieldAsNewImportRef {
                        class_index,
                        field: field.field,
                        import: import.0,
                        imports,
                    });
                }
                CalcAsNew::ProjectClass { class } if class.0 >= classes => {
                    errors.push(VerifyError::BadClassFieldAsNewClassRef {
                        class_index,
                        field: field.field,
                        class: class.0,
                        classes,
                    });
                }
                _ => {}
            }
        }
    }
}

fn verify_class_default_member_metadata(
    class_index: usize,
    method_index: usize,
    method: &crate::program::CalcClassMethod,
    default_member_name: &mut Option<(String, String)>,
    errors: &mut Vec<VerifyError>,
) {
    if let Some(dispid) = method.dispid
        && dispid != 0
    {
        errors.push(VerifyError::BadClassDefaultMemberDispid {
            class_index,
            method_index,
            name: method.name.clone(),
            kind: method.kind,
            dispid,
        });
    }
    let folded = method.name.to_ascii_lowercase();
    match default_member_name {
        Some((first_folded, first_name)) if *first_folded != folded => {
            errors.push(VerifyError::AmbiguousClassDefaultMember {
                class_index,
                method_index,
                first_name: first_name.clone(),
                name: method.name.clone(),
            });
        }
        Some(_) => {}
        None => *default_member_name = Some((folded, method.name.clone())),
    }
}

fn verify_class_enumerator_member_metadata(
    class_index: usize,
    method_index: usize,
    method: &crate::program::CalcClassMethod,
    func: Option<&CalcFunc>,
    enumerator_member_index: &mut Option<usize>,
    errors: &mut Vec<VerifyError>,
) {
    if let Some(first_method_index) = *enumerator_member_index {
        errors.push(VerifyError::DuplicateClassEnumeratorMember {
            class_index,
            method_index,
            first_method_index,
            name: method.name.clone(),
        });
    } else {
        *enumerator_member_index = Some(method_index);
    }
    if !matches!(
        method.kind,
        ProjectMemberKind::PropertyGet | ProjectMemberKind::Method
    ) {
        errors.push(VerifyError::BadClassEnumeratorMemberKind {
            class_index,
            method_index,
            name: method.name.clone(),
            kind: method.kind,
        });
    }
    if let Some(dispid) = method.dispid
        && dispid != -4
    {
        errors.push(VerifyError::BadClassEnumeratorDispid {
            class_index,
            method_index,
            name: method.name.clone(),
            kind: method.kind,
            dispid,
        });
    }
    let Some(func) = func else {
        return;
    };
    if !func_has_hidden_me_receiver(func) {
        return;
    }
    let visible_params = func.param_count.saturating_sub(1);
    if visible_params != 0 {
        errors.push(VerifyError::BadClassEnumeratorVisibleParams {
            class_index,
            method_index,
            proc: method.proc.0,
            visible_params,
            param_count: func.param_count,
        });
    }
}

fn verify_class_property_setter_value_param(
    class_index: usize,
    method_index: usize,
    proc: usize,
    member_kind: ProjectMemberKind,
    func: &CalcFunc,
    errors: &mut Vec<VerifyError>,
) {
    let visible_params = func.param_count.saturating_sub(1);
    let Some(value_index) = func.param_count.checked_sub(1) else {
        errors.push(VerifyError::BadClassPropertySetterValueParam {
            class_index,
            method_index,
            proc,
            member_kind,
            visible_params,
            param_count: func.param_count,
            locals: func.locals.len(),
        });
        return;
    };
    if value_index == 0 {
        errors.push(VerifyError::BadClassPropertySetterValueParam {
            class_index,
            method_index,
            proc,
            member_kind,
            visible_params,
            param_count: func.param_count,
            locals: func.locals.len(),
        });
        return;
    }
    let Some(value_local) = func.locals.get(value_index) else {
        errors.push(VerifyError::BadClassPropertySetterValueParam {
            class_index,
            method_index,
            proc,
            member_kind,
            visible_params,
            param_count: func.param_count,
            locals: func.locals.len(),
        });
        return;
    };
    let Some(value_param) = &value_local.param else {
        errors.push(VerifyError::BadClassPropertySetterValueParam {
            class_index,
            method_index,
            proc,
            member_kind,
            visible_params,
            param_count: func.param_count,
            locals: func.locals.len(),
        });
        return;
    };
    if value_param.by_ref {
        errors.push(VerifyError::BadClassPropertySetterValueByRef {
            class_index,
            method_index,
            proc,
            member_kind,
            param_index: value_index,
            name: value_local.name.clone(),
        });
    }
}

fn func_has_hidden_me_receiver(func: &CalcFunc) -> bool {
    if func.param_count == 0 {
        return false;
    }
    func.locals
        .first()
        .is_some_and(|local| local.param.is_some() && local.name.eq_ignore_ascii_case("Me"))
}

fn class_member_kind_matches_proc_kind(
    member_kind: ProjectMemberKind,
    proc_kind: ProcedureKind,
) -> bool {
    match member_kind {
        ProjectMemberKind::Method => {
            matches!(proc_kind, ProcedureKind::Sub | ProcedureKind::Function)
        }
        ProjectMemberKind::PropertyGet => proc_kind == ProcedureKind::PropertyGet,
        ProjectMemberKind::PropertyLet => proc_kind == ProcedureKind::PropertyLet,
        ProjectMemberKind::PropertySet => proc_kind == ProcedureKind::PropertySet,
    }
}

/// Check a `ComCallEarly`'s [`ComMethodRef`] resolves: the interface index is in
/// range, the entry is a COM (not project) interface, and the member index is in range.
fn check_com_call_early(
    fi: usize,
    bi: usize,
    ii: usize,
    method: ComMethodRef,
    com_interfaces: &[ComInterface],
    errors: &mut Vec<VerifyError>,
) {
    let Some(iface) = com_interfaces.get(method.iface.0) else {
        errors.push(VerifyError::BadComIfaceRef {
            func: fi,
            block: bi,
            inst: ii,
            iface: method.iface.0,
            interfaces: com_interfaces.len(),
        });
        return;
    };
    let Some(members) = iface.com_members() else {
        errors.push(VerifyError::ComCallEarlyOnProjectIface {
            func: fi,
            block: bi,
            inst: ii,
            iface: method.iface.0,
        });
        return;
    };
    if method.member >= members.len() {
        errors.push(VerifyError::BadComMemberRef {
            func: fi,
            block: bi,
            inst: ii,
            iface: method.iface.0,
            member: method.member,
            members: members.len(),
        });
    }
}

fn verify_func(program: &CalcProgram, fi: usize, func: &CalcFunc, errors: &mut Vec<VerifyError>) {
    let blocks = func.blocks.len();
    let locals = func.locals.len();
    let temps = func.temps.len();
    let funcs = program.funcs.len();
    let globals = program.globals.len();
    let imports = program.imports.len();
    let classes = program.classes.len();
    let com_interfaces = program.com_interfaces.as_slice();
    let local_tys = func
        .locals
        .iter()
        .map(|local| local.ty.clone())
        .collect::<Vec<_>>();
    let global_tys = program
        .globals
        .iter()
        .map(|global| global.ty.clone())
        .collect::<Vec<_>>();

    if func.entry.0 >= blocks {
        errors.push(VerifyError::BadEntry {
            func: fi,
            entry: func.entry.0,
            blocks,
        });
    }
    if func.param_count > locals {
        errors.push(VerifyError::BadParamCount {
            func: fi,
            param_count: func.param_count,
            locals,
        });
    }
    for (local, entry) in func.locals.iter().enumerate().take(func.param_count) {
        if entry.param.is_none() {
            errors.push(VerifyError::ParamWithoutMetadata { func: fi, local });
        }
    }
    verify_inst_metadata(program, fi, func, errors);
    if let Some(ret) = func.return_local
        && ret.0 >= locals
    {
        errors.push(VerifyError::BadReturnLocal {
            func: fi,
            local: ret.0,
            locals,
        });
    }
    let escape_facts = escape_facts(func);
    for (local_idx, (local, expected)) in func.locals.iter().zip(escape_facts.locals).enumerate() {
        if local.escaped != expected {
            errors.push(VerifyError::BadEscapedLocal {
                func: fi,
                local: local_idx,
                expected,
                actual: local.escaped,
            });
        }
    }

    for (bi, block) in func.blocks.iter().enumerate() {
        if block.id.0 != bi {
            errors.push(VerifyError::BlockIdMismatch {
                func: fi,
                position: bi,
                id: block.id.0,
            });
        }
        for succ in terminator_successors(&block.terminator) {
            if succ.0 >= blocks {
                errors.push(VerifyError::BadSuccessor {
                    func: fi,
                    block: bi,
                    target: succ.0,
                    blocks,
                });
            }
        }
        if let Some(ft) = block.fault_target
            && ft.0 >= blocks
        {
            errors.push(VerifyError::BadFaultTarget {
                func: fi,
                block: bi,
                target: ft.0,
                blocks,
            });
        }
        for (ii, inst) in block.instrs.iter().enumerate() {
            if inst.is_fallible() && block.fault_target.is_none() {
                errors.push(VerifyError::MissingFaultTarget {
                    func: fi,
                    block: bi,
                    inst: ii,
                });
            }
            verify_inst_refs(
                fi,
                bi,
                ii,
                inst,
                funcs,
                imports,
                classes,
                com_interfaces,
                blocks,
                errors,
            );
            verify_inst_places(fi, bi, ii, inst, locals, globals, temps, errors);
            verify_assign_representation(
                VerifyAssignContext {
                    func_index: fi,
                    block_index: bi,
                    inst_index: ii,
                    local_tys: &local_tys,
                    global_tys: &global_tys,
                    func,
                },
                inst,
                errors,
            );
        }
        for op in terminator_operands(&block.terminator) {
            check_operand(fi, bi, None, op, locals, globals, temps, errors);
        }
        // A fallible terminator (`Raise`/`Resume*`/`GoSubReturn`) likewise needs a fault
        // pad so the raised error can reach the enclosing statement's `On Error` handler.
        if block.terminator.is_fallible() && block.fault_target.is_none() {
            errors.push(VerifyError::MissingFaultTargetForTerminator {
                func: fi,
                block: bi,
            });
        }
    }
}

/// Checks what instructions name in the program's external calls and record layouts.
fn verify_inst_metadata(
    program: &CalcProgram,
    fi: usize,
    func: &CalcFunc,
    errors: &mut Vec<VerifyError>,
) {
    let record_fields = |place: &CalcPlace| {
        let ty = match *place {
            CalcPlace::Local(id) => func.locals.get(id.0).map(|local| &local.ty),
            CalcPlace::Global(id) => program.globals.get(id.0).map(|global| &global.ty),
            CalcPlace::Temp(id) => func.temps.get(id.0),
        };
        match ty {
            Some(CalcTy::Record(id)) => program.record_layouts.get(id.0).map(|r| r.len()),
            _ => None,
        }
    };
    for (bi, block) in func.blocks.iter().enumerate() {
        for (ii, inst) in block.instrs.iter().enumerate() {
            let (record, index) = match inst {
                CalcInst::CallNative {
                    callee: CalcNativeCallee::Declare { descriptor_id, .. },
                    ..
                } => {
                    if !program
                        .external_calls
                        .iter()
                        .any(|call| call.descriptor_id == *descriptor_id)
                    {
                        errors.push(VerifyError::BadDeclareRef {
                            func: fi,
                            block: bi,
                            inst: ii,
                            descriptor_id: *descriptor_id,
                        });
                    }
                    continue;
                }
                CalcInst::RecordGet {
                    record: CalcOperand::Use(record),
                    index,
                    ..
                }
                | CalcInst::RecordArrayGet {
                    record: CalcOperand::Use(record),
                    index,
                    ..
                }
                | CalcInst::RecordSet { record, index, .. }
                | CalcInst::RecordArraySet { record, index, .. } => (record, *index),
                _ => continue,
            };
            if let Some(fields) = record_fields(record).filter(|fields| index >= *fields) {
                errors.push(VerifyError::BadRecordField {
                    func: fi,
                    block: bi,
                    inst: ii,
                    index,
                    fields,
                });
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn verify_inst_refs(
    fi: usize,
    bi: usize,
    ii: usize,
    inst: &CalcInst,
    funcs: usize,
    imports: usize,
    classes: usize,
    com_interfaces: &[ComInterface],
    blocks: usize,
    errors: &mut Vec<VerifyError>,
) {
    match inst {
        CalcInst::CallProc { proc, .. } | CalcInst::LoadProcRef { proc, .. } if proc.0 >= funcs => {
            errors.push(VerifyError::BadProcRef {
                func: fi,
                block: bi,
                inst: ii,
                proc: proc.0,
                funcs,
            })
        }
        CalcInst::CallExtern { import, .. }
        | CalcInst::NewExtern { import, .. }
        | CalcInst::PredeclaredExtern { import, .. }
        | CalcInst::PredeclaredExternSet { import, .. }
        | CalcInst::ExternGlobalGet { import, .. }
        | CalcInst::ExternGlobalSet { import, .. }
        | CalcInst::AddrOf {
            base: CalcAddrBase::ExternGlobal(import),
            ..
        }
        | CalcInst::MakeRef {
            base: CalcAddrBase::ExternGlobal(import),
            ..
        } if import.0 >= imports => errors.push(VerifyError::BadImportRef {
            func: fi,
            block: bi,
            inst: ii,
            import: import.0,
            imports,
        }),
        CalcInst::NewObject { class, .. }
        | CalcInst::Predeclared { class, .. }
        | CalcInst::PredeclaredSet { class, .. }
            if class.0 >= classes =>
        {
            errors.push(VerifyError::BadClassRef {
                func: fi,
                block: bi,
                inst: ii,
                class: class.0,
                classes,
            })
        }
        CalcInst::SetErrorHandler(ErrorHandler::GotoLabel(target)) if target.0 >= blocks => errors
            .push(VerifyError::BadLabelTarget {
                func: fi,
                block: bi,
                inst: ii,
                target: target.0,
                blocks,
            }),
        CalcInst::AsNew {
            binding: CalcAsNew::ExternClass { import },
            ..
        } if import.0 >= imports => errors.push(VerifyError::BadImportRef {
            func: fi,
            block: bi,
            inst: ii,
            import: import.0,
            imports,
        }),
        CalcInst::AsNew {
            binding: CalcAsNew::ProjectClass { class },
            ..
        } if class.0 >= classes => errors.push(VerifyError::BadClassRef {
            func: fi,
            block: bi,
            inst: ii,
            class: class.0,
            classes,
        }),
        CalcInst::ComCallEarly { method, .. } => {
            check_com_call_early(fi, bi, ii, *method, com_interfaces, errors);
        }
        _ => {}
    }
}

struct VerifyAssignContext<'a> {
    func_index: usize,
    block_index: usize,
    inst_index: usize,
    local_tys: &'a [CalcTy],
    global_tys: &'a [CalcTy],
    func: &'a CalcFunc,
}

fn verify_assign_representation(
    context: VerifyAssignContext<'_>,
    inst: &CalcInst,
    errors: &mut Vec<VerifyError>,
) {
    let CalcInst::Assign { dst, value } = inst else {
        return;
    };
    if matches!(value, CalcOperand::Const(crate::value::CalcConst::Empty)) {
        return;
    }
    let Some(dst_ty) = place_ty(
        dst,
        context.local_tys,
        context.global_tys,
        &context.func.temps,
    ) else {
        return;
    };
    let Some(src_ty) = operand_ty(
        value,
        context.local_tys,
        context.global_tys,
        &context.func.temps,
    ) else {
        return;
    };
    if !assign_repr_preserving(&dst_ty, &src_ty) {
        errors.push(VerifyError::BadAssignRepresentation {
            func: context.func_index,
            block: context.block_index,
            inst: context.inst_index,
            dst: dst_ty,
            src: src_ty,
        });
    }
}

#[allow(clippy::too_many_arguments)]
fn verify_inst_places(
    fi: usize,
    bi: usize,
    ii: usize,
    inst: &CalcInst,
    locals: usize,
    globals: usize,
    temps: usize,
    errors: &mut Vec<VerifyError>,
) {
    let site = Some(ii);
    match inst {
        CalcInst::AsNew { place, .. } => {
            check_place(fi, bi, site, place, locals, globals, temps, errors);
        }
        CalcInst::Assign { dst, value } => {
            check_place(fi, bi, site, dst, locals, globals, temps, errors);
            check_operand(fi, bi, site, value, locals, globals, temps, errors);
        }
        CalcInst::Box { dst, src, .. }
        | CalcInst::Unbox { dst, src, .. }
        | CalcInst::Coerce { dst, src, .. }
        | CalcInst::Truthy { dst, src }
        | CalcInst::Neg { dst, src, .. }
        | CalcInst::Not { dst, src }
        | CalcInst::TypeOfIs {
            dst, object: src, ..
        } => {
            check_place(fi, bi, site, dst, locals, globals, temps, errors);
            check_operand(fi, bi, site, src, locals, globals, temps, errors);
        }
        CalcInst::AddrOf {
            dst, base, path, ..
        }
        | CalcInst::MakeRef { dst, base, path } => {
            check_place(fi, bi, site, dst, locals, globals, temps, errors);
            match base {
                CalcAddrBase::Place(place) => {
                    check_place(fi, bi, site, place, locals, globals, temps, errors);
                }
                CalcAddrBase::ObjectField { object, .. } => {
                    check_operand(fi, bi, site, object, locals, globals, temps, errors);
                }
                CalcAddrBase::ExternGlobal(_) => {}
            }
            for step in path {
                if let CalcAddrStep::Index(indices) = step {
                    for index in indices {
                        check_operand(fi, bi, site, index, locals, globals, temps, errors);
                    }
                }
            }
        }
        CalcInst::ReleaseRef { src } | CalcInst::ForEachEnd { iter: src } => {
            check_place(fi, bi, site, src, locals, globals, temps, errors);
        }
        CalcInst::ValidateAssignment { src, .. }
        | CalcInst::PredeclaredSet { value: src, .. }
        | CalcInst::PredeclaredExternSet { value: src, .. }
        | CalcInst::ExternGlobalSet { value: src, .. }
        | CalcInst::AddRef { object: src }
        | CalcInst::Release { object: src, .. }
        | CalcInst::ErrFieldSet { src, .. } => {
            check_operand(fi, bi, site, src, locals, globals, temps, errors);
        }
        CalcInst::LoadProcRef { dst, .. }
        | CalcInst::NewObject { dst, .. }
        | CalcInst::NewExtern { dst, .. }
        | CalcInst::Predeclared { dst, .. }
        | CalcInst::PredeclaredExtern { dst, .. }
        | CalcInst::ExternGlobalGet { dst, .. }
        | CalcInst::NewRecord { dst, .. }
        | CalcInst::ErrFieldGet { dst, .. }
        | CalcInst::ErlGet { dst }
        | CalcInst::WithEventsNextOwner { dst } => {
            check_place(fi, bi, site, dst, locals, globals, temps, errors);
        }
        CalcInst::VariantChanged {
            dst,
            current,
            original,
        } => {
            check_place(fi, bi, site, dst, locals, globals, temps, errors);
            check_operand(fi, bi, site, current, locals, globals, temps, errors);
            check_operand(fi, bi, site, original, locals, globals, temps, errors);
        }
        CalcInst::Arith { dst, lhs, rhs, .. }
        | CalcInst::Div { dst, lhs, rhs }
        | CalcInst::Pow { dst, lhs, rhs }
        | CalcInst::Concat { dst, lhs, rhs }
        | CalcInst::Compare { dst, lhs, rhs, .. }
        | CalcInst::CompareObjectIs { dst, lhs, rhs }
        | CalcInst::Logical { dst, lhs, rhs, .. } => {
            check_place(fi, bi, site, dst, locals, globals, temps, errors);
            check_operand(fi, bi, site, lhs, locals, globals, temps, errors);
            check_operand(fi, bi, site, rhs, locals, globals, temps, errors);
        }
        CalcInst::RaiseNumber { number } => {
            check_operand(fi, bi, site, number, locals, globals, temps, errors);
        }
        CalcInst::Real {
            dst,
            steps,
            operands,
            failed,
            ..
        } => {
            check_place(fi, bi, site, dst, locals, globals, temps, errors);
            check_opt_place(fi, bi, site, failed, locals, globals, temps, errors);
            for operand in operands {
                check_operand(fi, bi, site, operand, locals, globals, temps, errors);
            }
            if !real_steps_balance(steps, operands.len()) {
                errors.push(VerifyError::BadRealExpression {
                    func: fi,
                    block: bi,
                    inst: ii,
                });
            }
        }
        CalcInst::CallProc { dst, args, .. }
        | CalcInst::CallProcRef { dst, args, .. }
        | CalcInst::CallExtern { dst, args, .. } => {
            check_opt_place(fi, bi, site, dst, locals, globals, temps, errors);
            for arg in args {
                check_arg(fi, bi, site, arg, locals, globals, temps, errors);
            }
            if let CalcInst::CallProcRef { target, .. } = inst {
                check_operand(fi, bi, site, target, locals, globals, temps, errors);
            }
        }
        CalcInst::CallNative { dst, args, .. } => {
            check_opt_place(fi, bi, site, dst, locals, globals, temps, errors);
            for arg in args {
                check_call_arg(fi, bi, site, arg, locals, globals, temps, errors);
            }
        }
        CalcInst::CallByName {
            dst,
            object,
            name,
            calltype,
            args,
        } => {
            check_opt_place(fi, bi, site, dst, locals, globals, temps, errors);
            check_operand(fi, bi, site, object, locals, globals, temps, errors);
            check_operand(fi, bi, site, name, locals, globals, temps, errors);
            check_operand(fi, bi, site, calltype, locals, globals, temps, errors);
            for arg in args {
                check_call_arg(fi, bi, site, arg, locals, globals, temps, errors);
            }
        }
        CalcInst::ComCallEarly {
            dst, recv, args, ..
        }
        | CalcInst::ComCallLate {
            dst, recv, args, ..
        } => {
            check_opt_place(fi, bi, site, dst, locals, globals, temps, errors);
            check_operand(fi, bi, site, recv, locals, globals, temps, errors);
            for arg in args {
                check_call_arg(fi, bi, site, arg, locals, globals, temps, errors);
            }
        }
        CalcInst::FieldGet { dst, object, .. } => {
            check_place(fi, bi, site, dst, locals, globals, temps, errors);
            check_operand(fi, bi, site, object, locals, globals, temps, errors);
        }
        CalcInst::FieldSet { object, value, .. } => {
            check_operand(fi, bi, site, object, locals, globals, temps, errors);
            check_operand(fi, bi, site, value, locals, globals, temps, errors);
        }
        CalcInst::RecordGet { dst, record, .. } | CalcInst::RecordArrayGet { dst, record, .. } => {
            check_place(fi, bi, site, dst, locals, globals, temps, errors);
            check_operand(fi, bi, site, record, locals, globals, temps, errors);
            if let CalcInst::RecordArrayGet { indices, .. } = inst {
                check_operands(fi, bi, site, indices, locals, globals, temps, errors);
            }
        }
        CalcInst::RecordSet { record, value, .. }
        | CalcInst::RecordLSet { record, value }
        | CalcInst::RecordArraySet { record, value, .. } => {
            check_place(fi, bi, site, record, locals, globals, temps, errors);
            check_operand(fi, bi, site, value, locals, globals, temps, errors);
            if let CalcInst::RecordArraySet { indices, .. } = inst {
                check_operands(fi, bi, site, indices, locals, globals, temps, errors);
            }
        }
        CalcInst::ArrayLiteral {
            dst,
            values,
            aliases,
            ..
        } => {
            check_place(fi, bi, site, dst, locals, globals, temps, errors);
            check_operands(fi, bi, site, values, locals, globals, temps, errors);
            for place in aliases.iter().flatten() {
                check_place(fi, bi, site, place, locals, globals, temps, errors);
            }
        }
        CalcInst::ArrayAppend { dst, array, item } => {
            check_place(fi, bi, site, dst, locals, globals, temps, errors);
            check_operand(fi, bi, site, array, locals, globals, temps, errors);
            check_operand(fi, bi, site, item, locals, globals, temps, errors);
        }
        CalcInst::ArrayRedim {
            dst,
            upper_bounds,
            lower_bounds,
            ..
        } => {
            check_place(fi, bi, site, dst, locals, globals, temps, errors);
            check_operands(fi, bi, site, upper_bounds, locals, globals, temps, errors);
            check_operands(fi, bi, site, lower_bounds, locals, globals, temps, errors);
        }
        CalcInst::ArrayGet {
            dst,
            array,
            indices,
        } => {
            check_place(fi, bi, site, dst, locals, globals, temps, errors);
            check_operand(fi, bi, site, array, locals, globals, temps, errors);
            check_operands(fi, bi, site, indices, locals, globals, temps, errors);
        }
        CalcInst::ArraySet {
            array,
            indices,
            value,
        } => {
            check_place(fi, bi, site, array, locals, globals, temps, errors);
            check_operands(fi, bi, site, indices, locals, globals, temps, errors);
            check_operand(fi, bi, site, value, locals, globals, temps, errors);
        }
        CalcInst::FieldArrayGet {
            dst,
            object,
            indices,
            ..
        } => {
            check_place(fi, bi, site, dst, locals, globals, temps, errors);
            check_operand(fi, bi, site, object, locals, globals, temps, errors);
            check_operands(fi, bi, site, indices, locals, globals, temps, errors);
        }
        CalcInst::FieldArraySet {
            object,
            indices,
            value,
            ..
        } => {
            check_operand(fi, bi, site, object, locals, globals, temps, errors);
            check_operands(fi, bi, site, indices, locals, globals, temps, errors);
            check_operand(fi, bi, site, value, locals, globals, temps, errors);
        }
        CalcInst::ArrayErase { array, .. } => {
            check_place(fi, bi, site, array, locals, globals, temps, errors);
        }
        CalcInst::Bound {
            dst,
            array,
            dimension,
            ..
        } => {
            check_place(fi, bi, site, dst, locals, globals, temps, errors);
            check_operand(fi, bi, site, array, locals, globals, temps, errors);
            if let Some(dimension) = dimension {
                check_operand(fi, bi, site, dimension, locals, globals, temps, errors);
            }
        }
        CalcInst::ForEachInit { iter, source } => {
            check_place(fi, bi, site, iter, locals, globals, temps, errors);
            check_operand(fi, bi, site, source, locals, globals, temps, errors);
        }
        CalcInst::ForEachNext {
            iter,
            item,
            has_value,
        } => {
            check_place(fi, bi, site, iter, locals, globals, temps, errors);
            check_place(fi, bi, site, item, locals, globals, temps, errors);
            check_place(fi, bi, site, has_value, locals, globals, temps, errors);
        }
        CalcInst::WithEventsGet { dst, owner, .. }
        | CalcInst::WithEventsClearOwner { dst, owner }
        | CalcInst::WithEventsFirstOwner {
            dst, source: owner, ..
        } => {
            check_place(fi, bi, site, dst, locals, globals, temps, errors);
            check_operand(fi, bi, site, owner, locals, globals, temps, errors);
        }
        CalcInst::WithEventsSet {
            dst, owner, value, ..
        } => {
            check_place(fi, bi, site, dst, locals, globals, temps, errors);
            check_operand(fi, bi, site, owner, locals, globals, temps, errors);
            check_operand(fi, bi, site, value, locals, globals, temps, errors);
        }
        CalcInst::RaiseEvent { source, args, .. } => {
            check_operand(fi, bi, site, source, locals, globals, temps, errors);
            for arg in args {
                check_arg(fi, bi, site, arg, locals, globals, temps, errors);
            }
        }
        CalcInst::StmtBoundary {
            clear_temps_from, ..
        } => {
            if *clear_temps_from > temps {
                errors.push(VerifyError::BadStmtBoundaryTemp {
                    func: fi,
                    block: bi,
                    inst: ii,
                    clear_temps_from: *clear_temps_from,
                    temps,
                });
            }
        }
        CalcInst::SetErrorHandler(_)
        | CalcInst::ClearErr
        | CalcInst::ClearErrOnExit
        | CalcInst::SetLineNumber { .. }
        | CalcInst::DrainTerminations => {}
    }
}

#[allow(clippy::too_many_arguments)]
fn check_arg(
    fi: usize,
    bi: usize,
    site: Option<usize>,
    arg: &CalcArg,
    locals: usize,
    globals: usize,
    temps: usize,
    errors: &mut Vec<VerifyError>,
) {
    match arg {
        CalcArg::ByVal(value) => check_operand(fi, bi, site, value, locals, globals, temps, errors),
        CalcArg::ByRef(place) => check_place(fi, bi, site, place, locals, globals, temps, errors),
        CalcArg::Omitted => {}
    }
}

#[allow(clippy::too_many_arguments)]
fn check_call_arg(
    fi: usize,
    bi: usize,
    site: Option<usize>,
    arg: &CalcCallArg,
    locals: usize,
    globals: usize,
    temps: usize,
    errors: &mut Vec<VerifyError>,
) {
    match arg {
        CalcCallArg::Operand(value) | CalcCallArg::ByValOverride(value) => {
            check_operand(fi, bi, site, value, locals, globals, temps, errors)
        }
        CalcCallArg::Named { value, by_ref, .. } => {
            check_operand(fi, bi, site, value, locals, globals, temps, errors);
            if let Some(place) = by_ref {
                check_place(fi, bi, site, place, locals, globals, temps, errors);
            }
        }
        CalcCallArg::ByRef(place) => {
            check_place(fi, bi, site, place, locals, globals, temps, errors)
        }
        CalcCallArg::Omitted | CalcCallArg::Const(_) => {}
    }
}

#[allow(clippy::too_many_arguments)]
fn check_operands(
    fi: usize,
    bi: usize,
    site: Option<usize>,
    operands: &[CalcOperand],
    locals: usize,
    globals: usize,
    temps: usize,
    errors: &mut Vec<VerifyError>,
) {
    for operand in operands {
        check_operand(fi, bi, site, operand, locals, globals, temps, errors);
    }
}

#[allow(clippy::too_many_arguments)]
fn check_operand(
    fi: usize,
    bi: usize,
    site: Option<usize>,
    operand: &CalcOperand,
    locals: usize,
    globals: usize,
    temps: usize,
    errors: &mut Vec<VerifyError>,
) {
    if let CalcOperand::Use(place) = operand {
        check_place(fi, bi, site, place, locals, globals, temps, errors);
    }
}

#[allow(clippy::too_many_arguments)]
fn check_opt_place(
    fi: usize,
    bi: usize,
    site: Option<usize>,
    place: &Option<CalcPlace>,
    locals: usize,
    globals: usize,
    temps: usize,
    errors: &mut Vec<VerifyError>,
) {
    if let Some(place) = place {
        check_place(fi, bi, site, place, locals, globals, temps, errors);
    }
}

#[allow(clippy::too_many_arguments)]
fn check_place(
    fi: usize,
    bi: usize,
    site: Option<usize>,
    place: &CalcPlace,
    locals: usize,
    globals: usize,
    temps: usize,
    errors: &mut Vec<VerifyError>,
) {
    match place {
        CalcPlace::Local(local) if local.0 >= locals => errors.push(VerifyError::BadLocalRef {
            func: fi,
            block: bi,
            inst: site,
            local: local.0,
            locals,
        }),
        CalcPlace::Global(global) if global.0 >= globals => {
            errors.push(VerifyError::BadGlobalRef {
                func: fi,
                block: bi,
                inst: site,
                global: global.0,
                globals,
            })
        }
        CalcPlace::Temp(temp) if temp.0 >= temps => errors.push(VerifyError::BadTempRef {
            func: fi,
            block: bi,
            inst: site,
            temp: temp.0,
            temps,
        }),
        _ => {}
    }
}
