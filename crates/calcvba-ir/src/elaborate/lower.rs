//! The Core IR → CalcVBA IR elaboration: structured tree to typed basic-block CFG.
//!
//! This is the spine of the pass. It builds the CFG (mirroring the proven `linearize`
//! lowering, but emitting blocks + terminators instead of flat labelled ops), recovers
//! each binding's [`OxTy`] from the type the binder recorded on the Core IR
//! ([`crate::elaborate::lower_var_type_with_longptr_width`]), and marks statement boundaries.
//!
//! # Coverage
//!
//! The whole **procedural core**: scalars, all control flow, the full error/control
//! model (`On Error` `Resume Next`/`GoTo h`/`GoTo 0`, `Resume`/`Resume Next`/`Resume
//! <label>`, `Err.Raise`/`Error <n>`, `GoSub`/`Return`, `GoTo`/labels), `With`,
//! `For Each`, arrays (literal/`LBound`/`UBound`/`ReDim`/`Erase`/element access), UDT
//! records, the pointer helpers / `Err` fields / `AddressOf`, and **every call kind**
//! (`VbaProc`, base-library/`Declare` native calls, cross-bundle `ExternProc`,
//! `CallByName`, and both COM paths — see below).
//!
//! The **object surface**: `New`/predeclared (extern) instances, object field get/set,
//! `WithEvents` sink get/set, `RaiseEvent`, and `TypeOf … Is`. The project class table
//! is projected from the Core IR, and a declared project-class type name resolves a
//! local to a typed `Object(Class(_))`.
//!
//! **Typed COM**: an early-bound call ([`coreir::CoreCallee::EarlyCom`]) interns its
//! resolved member descriptor into the typed interface table ([`OxProgram::com_interfaces`])
//! and lowers to a descriptor-keyed [`OxInst::ComCallEarly`]; a late-bound call
//! ([`coreir::CoreCallee::LateDispatch`]) lowers to the dynamic by-name
//! [`OxInst::ComCallLate`]. Compiler-retained declared interface snapshots also
//! resolve receiver/storage types to `Object(ComIface(_))` independently of calls.
//! A type without such an authoritative snapshot remains explicitly untyped.
//!
//! # Fault model (per-statement landing pads)
//!
//! Each VBA statement is lowered to its own start block (so it is a block-precise
//! `Resume` re-entry target) plus a **landing pad** block; the statement's fallible
//! instructions transfer to that pad via `fault_target`. The pad is an
//! [`OxTerminator::FaultDispatch`] `{ resume, resume_next }` that records the resume
//! target and dispatches on the runtime error mode (propagate / `Resume Next` / active
//! handler). `On Error GoTo <label>` sets the runtime handler via
//! [`OxInst::SetErrorHandler`]; `<label>` blocks are pre-assigned so forward `GoTo`s
//! resolve. Statements with no fallible instruction carry no fault edge (their pad is
//! then an unreachable block — collapsing those is a noted later optimization; the M1
//! gate is round-trip + verifier, not execution). Box/Unbox insertion at typed↔Variant
//! boundaries, the fault-status-carrying return, and the `Class_Terminate` drain are
//! deferred to the typed-execution (vm3) work.

use std::collections::HashMap;

use calcvba_bundle::coreir::{
    self, CoreArg, CoreAsNew, CoreBinOp, CoreClass, CoreConst, CoreLongPtrWidth, CoreProc,
    CoreProgram, CoreStmt, CoreUnOp, CoreValue, ErrField, ErrorOp, LabelId as CoreLabelId,
};
use calcvba_bundle::{
    ArrayElementType, AssignmentIntent, AssignmentTargetKind, NumericCoerceTarget, NumericMode,
    ProjectMemberKind, VarTypeRef,
};

use calcvba_com::{TypeLibInterfaceMetadata, TypeLibMemberInvokeKind, TypeLibMemberMetadata};

mod real;

use crate::analysis::apply_escape_analysis;
use crate::com::{ComInterface, ComMethodRef};
use crate::elaborate::{
    NameResolver, ResolvedTypeName, lower_declared_var_type_with_longptr_width,
};
use crate::ids::{BlockId, FuncId, GlobalId, ImportId, LocalId, TempId};
use crate::inst::{CalcAsNew, CalcBlock, CalcInst, CalcTerminator, ErrorHandler};
use crate::passes::normalize_assigns;
use crate::program::{
    CalcClass, CalcClassAsNewField, CalcClassField, CalcClassMethod, CalcFunc, CalcGlobal,
    CalcLocal, CalcParamInfo, CalcProgram, FuncLines,
};
use crate::source_map::{FuncSource, HeldBlock, HeldKind, SourceMap, SourceStatement};
use crate::ty::{ArrayShape, CalcTy, ClassId, IfaceId, ObjClass, RecordLayoutId};
use crate::value::{
    ArithOp, CalcAddrBase, CalcAddrStep, CalcArg, CalcCallArg, CalcCoerceTarget, CalcConst,
    CalcNativeCallee, CalcOperand, CalcPlace, CmpOp, LogicalOp,
};

/// A failure to elaborate Core IR into CalcVBA IR.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ElaborateError {
    /// A Core IR construct the elaboration spine does not yet handle. Honest and
    /// explicit — a program using it fails to elaborate rather than mis-lowering.
    Unimplemented { what: &'static str },
    /// A structurally invalid input (should not occur for well-formed binder output).
    Malformed(String),
}

impl std::fmt::Display for ElaborateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ElaborateError::Unimplemented { what } => {
                write!(f, "elaboration not yet implemented for: {what}")
            }
            ElaborateError::Malformed(m) => write!(f, "malformed Core IR: {m}"),
        }
    }
}

impl std::error::Error for ElaborateError {}

type Result<T> = std::result::Result<T, ElaborateError>;

/// Elaborate a whole compilation unit. The resolver that classifies declared type
/// names into typed identities is built from the program itself (its project-class
/// table), so callers supply only the program.
pub fn elaborate(program: &CoreProgram) -> Result<CalcProgram> {
    elaborate_with(program, &ElaborateOptions::default())
}

/// How [`elaborate_with`] lowers what a backend cannot run yet.
#[derive(Debug, Clone)]
pub struct ElaborateOptions {
    /// Pass array elements and UDT fields ByRef as `VT_BYREF` references (`MakeRef`), as VBA
    /// does. The native lane has no reference cells until step 10 of the VARIANT-layout
    /// programme, so native builds turn this off and keep copy-in and copy-out.
    pub byref_references: bool,
}

impl Default for ElaborateOptions {
    fn default() -> Self {
        Self {
            byref_references: true,
        }
    }
}

/// [`elaborate`] with explicit [`ElaborateOptions`].
pub fn elaborate_with(program: &CoreProgram, options: &ElaborateOptions) -> Result<CalcProgram> {
    elaborate_with_source_map(program, options).map(|(program, _)| program)
}

/// Elaborate a debug compilation: the program, plus its [`SourceMap`] when the binder recorded
/// one (`calcvba_bind::bind_program_with_source_map`). The program is the same as
/// [`elaborate_with`] lowers from an ordinary compilation of the same source.
pub fn elaborate_with_source_map(
    program: &CoreProgram,
    options: &ElaborateOptions,
) -> Result<(CalcProgram, Option<SourceMap>)> {
    elaborate_with_source_map_keeping_interfaces(program, options, &[])
}

/// [`elaborate_with_source_map`] keeping `kept`, the interface table of an earlier compilation
/// of the same project (debugger input, `calcvba_bind::frame_code`): each of its interfaces
/// keeps its [`IfaceId`] and each member its [`ComMethodRef`], and an interface or member only
/// this compilation uses comes after them ([`crate::com::extends_interfaces`]). Typed COM calls
/// are numbered by first use, so otherwise a library member only the input names would
/// renumber the project's own.
pub fn elaborate_with_source_map_keeping_interfaces(
    program: &CoreProgram,
    options: &ElaborateOptions,
    kept: &[ComInterface],
) -> Result<(CalcProgram, Option<SourceMap>)> {
    // Declared interface identities and members are retained first (after the kept ones).
    // Early-bound calls then reuse/intern descriptors in that same table and name each member
    // by a stable ComMethodRef, including memberless object-only procedures.
    let mut com = ComInterner::new(kept, &program.object_interfaces);
    let mut resolver = ProgramResolver::new(program, com.declared(&program.object_interfaces));
    resolver.byref_references = options.byref_references;

    let globals = program
        .globals
        .iter()
        .map(|g| CalcGlobal {
            name: g.name.clone(),
            ty: lower_declared_var_type_with_longptr_width(
                &g.ty,
                &resolver,
                program.long_ptr_width,
            ),
            array_element: g.array_element.clone(),
        })
        .collect::<Vec<_>>();
    let global_tys = globals
        .iter()
        .map(|global| global.ty.clone())
        .collect::<Vec<_>>();
    let class_typed_globals = program
        .globals
        .iter()
        .map(|g| is_class_typed_object(&g.ty))
        .collect::<Vec<_>>();

    let proc_return_types: Vec<Option<CalcTy>> = program
        .procs
        .iter()
        .map(|proc| proc_return_ty(proc, &resolver, program.long_ptr_width))
        .collect();
    let proc_params: Vec<Vec<ProcParam>> = program
        .procs
        .iter()
        .map(|proc| {
            proc.params
                .iter()
                .map(|p| ProcParam {
                    by_ref: p.by_ref && !p.variadic,
                    variant: lower_declared_var_type_with_longptr_width(
                        &p.ty,
                        &resolver,
                        program.long_ptr_width,
                    ) == CalcTy::Variant,
                    object: match &p.ty {
                        VarTypeRef::Object(name) if is_class_typed_object(&p.ty) => {
                            Some(name.clone())
                        }
                        _ => None,
                    },
                })
                .collect()
        })
        .collect();

    let mut funcs = Vec::with_capacity(program.procs.len());
    let mut func_sources = Vec::with_capacity(program.procs.len());
    for proc in &program.procs {
        let (func, source) = elaborate_proc(
            proc,
            &resolver,
            &global_tys,
            program.long_ptr_width,
            &proc_return_types,
            &proc_params,
            &class_typed_globals,
            &mut com,
            &program.external_calls,
        )?;
        funcs.push(func);
        func_sources.push(source);
    }

    let classes = program
        .classes
        .iter()
        .map(|class| lower_class(class, &resolver, program.long_ptr_width))
        .collect();

    let mut ox_program = CalcProgram {
        funcs,
        globals,
        classes,
        record_layouts: resolver.record_layouts.clone(),
        record_names: resolver.record_names.clone(),
        com_interfaces: com.interfaces,
        // Resolve the entry the same way `linearize`'s `select_entry` does, so vm3/JIT
        // run the same proc vm2 runs (and expose the same entry frame): the recorded
        // entry, else a case-insensitive `Main`, else the first proc (`None` only for a
        // proc-less unit). Keeps `OxProgram.entry` the single source of truth.
        entry: program
            .entry
            .map(|p| FuncId(p.0))
            .or_else(|| {
                program
                    .procs
                    .iter()
                    .position(|p| p.name.eq_ignore_ascii_case("main"))
                    .map(FuncId)
            })
            .or_else(|| (!program.procs.is_empty()).then_some(FuncId(0))),
        global_initializer: program.global_initializer.map(|p| FuncId(p.0)),
        unit_name: program.unit_name.clone(),
        // Stable, name-keyed metadata is reused verbatim.
        event_routes: program.event_routes.clone(),
        external_calls: program.external_calls.clone(),
        com_class_exports: program.com_class_exports.clone(),
        exports: program.exports.clone(),
        imports: program.imports.clone(),
        // The project's settings, which a compiled image's builder fills in.
        codepage: None,
        mac_dialect: false,
    };
    retype_compound_byref_temps(&mut ox_program);
    normalize_assigns(&mut ox_program);
    let fingerprint = program
        .source_map
        .as_ref()
        .map(|_| crate::source_map::ProgramFingerprint::of(&ox_program));
    let source_map = program.source_map.as_ref().map(|core| SourceMap {
        program: fingerprint,
        unit_name: program.unit_name.clone(),
        modules: core.modules.clone(),
        funcs: core
            .procs
            .iter()
            .zip(func_sources)
            .map(|(proc, (statements, block_statement, held_blocks))| {
                proc.clone().map(|proc| FuncSource {
                    proc,
                    statements,
                    block_statement,
                    held_blocks,
                })
            })
            .collect(),
        module_variables: core.module_variables.clone(),
        records: core.records.clone(),
    });
    Ok((ox_program, source_map))
}

/// A function's source statements, the statement of each block, and its `For`, `For Each`
/// and `With` blocks.
type FuncStatements = (Vec<SourceStatement>, Vec<Option<u32>>, Vec<HeldBlock>);

/// A compound ByRef argument (`vs(i).Z`, `t.N`) is copied into a temp typed `Variant` (a record
/// field has no static scalar type at that point). When the callee declares the parameter with a
/// scalar type, type the temp (and its change-detection snapshot) by the parameter, so a backend
/// that needs the exact type for a ByRef alias finds it. The copy-in and copy-out assignments
/// then convert through `Unbox` and `Box` in [`normalize_assigns`].
fn retype_compound_byref_temps(program: &mut CalcProgram) {
    use crate::value::{CalcArg, CalcOperand, CalcPlace};
    let param_tys: Vec<Option<Vec<CalcTy>>> = program
        .funcs
        .iter()
        .map(|func| {
            let params: Vec<&crate::program::CalcLocal> =
                func.locals.iter().filter(|l| l.param.is_some()).collect();
            // Only plain procedures: every parameter is one local, no ParamArray.
            if params
                .iter()
                .any(|l| l.param.as_ref().is_some_and(|p| p.variadic))
            {
                return None;
            }
            Some(params.iter().map(|l| l.ty.clone()).collect())
        })
        .collect();
    let scalar = |ty: &CalcTy| {
        matches!(
            ty,
            CalcTy::Bool
                | CalcTy::Byte
                | CalcTy::Integer
                | CalcTy::Long
                | CalcTy::LongLong
                | CalcTy::Single
                | CalcTy::Double
                | CalcTy::Currency
                | CalcTy::Date
                | CalcTy::Str
        )
    };
    for func in &mut program.funcs {
        let mut retype: Vec<(usize, CalcTy)> = Vec::new();
        for block in &func.blocks {
            for inst in &block.instrs {
                let CalcInst::CallProc { proc, args, .. } = inst else {
                    continue;
                };
                let Some(Some(params)) = param_tys.get(proc.0) else {
                    continue;
                };
                if params.len() != args.len() {
                    continue;
                }
                for (arg, ty) in args.iter().zip(params) {
                    let CalcArg::ByRef(CalcPlace::Temp(t)) = arg else {
                        continue;
                    };
                    let temp_ty = func.temps.get(t.0);
                    let retype_scalar = scalar(ty) && temp_ty == Some(&CalcTy::Variant);
                    let retype_record = match (ty, temp_ty) {
                        (CalcTy::Record(param_id), Some(CalcTy::Record(temp_id)))
                            if param_id != temp_id =>
                        {
                            program.record_layouts.get(param_id.0)
                                == program.record_layouts.get(temp_id.0)
                        }
                        _ => false,
                    };
                    if retype_scalar || retype_record {
                        retype.push((t.0, ty.clone()));
                    }
                }
            }
        }
        for (temp, ty) in retype {
            func.temps[temp] = ty.clone();
            // The change-detection snapshot copied from it.
            for block in &func.blocks {
                for inst in &block.instrs {
                    if let CalcInst::Assign {
                        dst: CalcPlace::Temp(orig),
                        value: CalcOperand::Use(CalcPlace::Temp(src)),
                    } = inst
                        && src.0 == temp
                    {
                        let orig = orig.0;
                        func.temps[orig] = ty.clone();
                    }
                }
            }
        }
    }
}

fn proc_return_ty(
    proc: &CoreProc,
    resolver: &impl NameResolver,
    long_ptr_width: CoreLongPtrWidth,
) -> Option<CalcTy> {
    let ret = proc.return_local?;
    let local_index = ret.0.checked_sub(proc.params.len())?;
    proc.locals.get(local_index).map(|local| {
        lower_declared_var_type_with_longptr_width(&local.ty, resolver, long_ptr_width)
    })
}

/// Lower a Core IR project class to its CalcVBA IR form (the index is its [`ClassId`]; the
/// lifecycle hooks and late-bound member table map across 1:1).
fn lower_class(
    c: &CoreClass,
    resolver: &impl NameResolver,
    long_ptr_width: CoreLongPtrWidth,
) -> CalcClass {
    CalcClass {
        name: c.name.clone(),
        runtime_type_name: c.runtime_type_name.clone(),
        predeclared: c.predeclared,
        initialize: c.initialize.map(|p| FuncId(p.0)),
        terminate: c.terminate.map(|p| FuncId(p.0)),
        fields: c
            .fields
            .iter()
            .map(|field| CalcClassField {
                externally_visible: field.externally_visible,
                name: field.name.clone(),
                token: field.token,
                ty: lower_declared_var_type_with_longptr_width(&field.ty, resolver, long_ptr_width),
                array_element: field.array_element.clone(),
                dispid: field.dispid,
                get_vtable_slot: field.get_vtable_slot,
                put_vtable_slot: field.put_vtable_slot,
                putref_vtable_slot: field.putref_vtable_slot,
            })
            .collect(),
        methods: c
            .methods
            .iter()
            .map(|m| CalcClassMethod {
                externally_visible: m.externally_visible,
                name: m.name.clone(),
                kind: m.kind,
                proc: FuncId(m.proc.0),
                dispid: m.dispid,
                vtable_slot: m.vtable_slot,
                is_default_member: m.is_default_member,
                is_enumerator_member: m.is_enumerator_member,
            })
            .collect(),
        events: c
            .events
            .iter()
            .map(|e| crate::program::CalcClassEvent {
                name: e.name.clone(),
                event_id: e.event_id,
                callback_arity: e.callback_arity,
                externally_visible: e.externally_visible,
            })
            .collect(),
        as_new_fields: c
            .as_new_fields
            .iter()
            .map(|field| CalcClassAsNewField {
                field: field.field,
                binding: lower_as_new(&field.binding),
            })
            .collect(),
        implements: c.implements.clone(),
    }
}

fn lower_as_new(binding: &CoreAsNew) -> CalcAsNew {
    match binding {
        CoreAsNew::ProjectClass { class } => CalcAsNew::ProjectClass {
            class: ClassId(class.0),
        },
        CoreAsNew::ExternClass { import } => CalcAsNew::ExternClass {
            import: ImportId(*import),
        },
        CoreAsNew::ComClass { prog_id } => CalcAsNew::ComClass {
            prog_id: prog_id.clone(),
        },
    }
}

/// A [`NameResolver`] built from a [`CoreProgram`]: a declared type name that matches a
/// project class (case-insensitively, by full name) is a typed `Class` instance;
/// UDT records resolve to descriptor-backed [`OxTy::Record`] identities harvested from
/// declarations and record initializers. Declared COM interfaces resolve from
/// retained provider metadata. Other unresolved names stay conservative
/// [`ResolvedTypeName::Untyped`] values (a cross-project-qualified class name
/// like `Lib.Widget` is correctly *not* a class of this unit and stays untyped here,
/// dispatched through the cross-bundle import path).
struct ProgramResolver {
    classes: HashMap<String, ClassId>,
    records: HashMap<String, RecordLayoutId>,
    record_layouts: Vec<Vec<ArrayElementType>>,
    record_names: Vec<String>,
    com_interfaces: HashMap<String, IfaceId>,
    /// Each class field's declared type, by class and field token.
    class_field_types: HashMap<(ClassId, i32), CalcTy>,
    /// See [`ElaborateOptions::byref_references`].
    byref_references: bool,
    /// How a call of each import stands in the order of its statement.
    import_orders: Vec<real::CallOrder>,
    class_methods: Vec<real::ClassMethod>,
}

impl ProgramResolver {
    /// `com_interfaces`: each declared interface's folded name and its place in the table.
    fn new(program: &CoreProgram, com_interfaces: HashMap<String, IfaceId>) -> Self {
        let classes = program
            .classes
            .iter()
            .enumerate()
            .map(|(i, c)| (c.name.to_ascii_lowercase(), ClassId(i)))
            .collect();
        let mut this = Self {
            byref_references: true,
            import_orders: program.imports.iter().map(real::import_order).collect(),
            class_methods: real::class_methods(program),
            class_field_types: HashMap::new(),
            classes,
            records: HashMap::new(),
            record_layouts: Vec::new(),
            record_names: Vec::new(),
            com_interfaces,
        };
        for (name, fields) in &program.record_types {
            let display = program.record_display_names.get(name).map(String::as_str);
            this.intern_record_layout(name, display, fields.clone());
        }
        for global in &program.globals {
            this.harvest_record_layout_from_decl(&global.ty, global.array_element.as_ref());
        }
        for class in &program.classes {
            for field in &class.fields {
                this.harvest_record_layout_from_decl(&field.ty, field.array_element.as_ref());
            }
        }
        for proc in &program.procs {
            for local in &proc.locals {
                this.harvest_record_layout_from_decl(&local.ty, local.array_element.as_ref());
            }
            this.harvest_record_layouts(&proc.body);
        }
        // Intern any remaining anonymous nested record layouts only AFTER all named UDTs have
        // claimed their slots, so shape lookups match a named UDT rather than an anonymous copy.
        let existing_layouts = this.record_layouts.clone();
        for fields in &existing_layouts {
            for field in fields {
                this.intern_nested_record_layout(field);
            }
        }
        this.class_field_types = program
            .classes
            .iter()
            .enumerate()
            .flat_map(|(id, class)| class.fields.iter().map(move |field| (ClassId(id), field)))
            .map(|(class, field)| {
                let ty = lower_declared_var_type_with_longptr_width(
                    &field.ty,
                    &this,
                    program.long_ptr_width,
                );
                ((class, field.token), ty)
            })
            .collect();
        this
    }

    fn harvest_record_layouts(&mut self, stmts: &[CoreStmt]) {
        for stmt in stmts {
            self.harvest_record_layout(stmt);
        }
    }

    fn harvest_record_layout(&mut self, stmt: &CoreStmt) {
        match stmt {
            CoreStmt::Assign {
                value: CoreValue::NewRecord { fields },
                target_type_name,
                ..
            } => {
                self.intern_record_layout(target_type_name, None, fields.clone());
            }
            CoreStmt::If { arms, else_body } => {
                for arm in arms {
                    self.harvest_record_layouts(&arm.body);
                }
                self.harvest_record_layouts(else_body);
            }
            CoreStmt::DoLoop { body, .. }
            | CoreStmt::ForRange { body, .. }
            | CoreStmt::ForEach { body, .. }
            | CoreStmt::With { body, .. } => self.harvest_record_layouts(body),
            CoreStmt::Select {
                cases, case_else, ..
            } => {
                for case in cases {
                    self.harvest_record_layouts(&case.body);
                }
                self.harvest_record_layouts(case_else);
            }
            _ => {}
        }
    }

    fn harvest_record_layout_from_decl(
        &mut self,
        ty: &VarTypeRef,
        array_element: Option<&ArrayElementType>,
    ) {
        let Some(array_element) = array_element else {
            return;
        };
        match ty {
            VarTypeRef::Array(element) | VarTypeRef::FixedArray { element, .. } => {
                self.harvest_record_layout_from_array_element_ty(element, array_element);
            }
            _ => {}
        }
    }

    fn harvest_record_layout_from_array_element_ty(
        &mut self,
        ty: &VarTypeRef,
        array_element: &ArrayElementType,
    ) {
        let ArrayElementType::Record(fields) = array_element else {
            return;
        };
        if let Some(name) = record_decl_type_name(ty) {
            self.intern_record_layout(name, None, fields.clone());
        }
    }

    fn intern_record_layout(
        &mut self,
        name: &str,
        display_name: Option<&str>,
        fields: Vec<ArrayElementType>,
    ) {
        if name.is_empty() {
            return;
        }
        let folded = name.to_ascii_lowercase();
        if self.records.contains_key(&folded) {
            return;
        }
        // Keep distinct named UDTs in distinct `RecordLayoutId` slots even when their field
        // shapes match, so nominal COM `IRecordInfo` GUIDs and names stay distinct.
        let id = RecordLayoutId(self.record_layouts.len());
        self.record_layouts.push(fields.clone());
        let label = display_name
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| name.rsplit('.').next().unwrap_or(name))
            .to_string();
        self.record_names.push(label);
        self.records.insert(folded, id);
    }

    fn intern_nested_record_layout(&mut self, field: &ArrayElementType) {
        match field {
            ArrayElementType::Record(fields) => {
                if !self.record_layouts.contains(fields) {
                    self.record_layouts.push(fields.clone());
                    self.record_names.push(String::new());
                }
                for field in fields {
                    self.intern_nested_record_layout(field);
                }
            }
            ArrayElementType::FixedArray { element, .. } => {
                self.intern_nested_record_layout(element)
            }
            _ => {}
        }
    }
}

/// An object variable declared as a class or interface (`As Collection`, `As Class1`, a typelib
/// interface): VBA holds that interface, not `IDispatch`, so a ByRef Variant parameter gets a
/// temporary. `As Object` holds `IDispatch` itself.
fn is_class_typed_object(ty: &VarTypeRef) -> bool {
    matches!(ty, VarTypeRef::Object(name) if !name.eq_ignore_ascii_case("object"))
}

fn record_decl_type_name(ty: &VarTypeRef) -> Option<&str> {
    match ty {
        VarTypeRef::Udt(name) | VarTypeRef::Object(name) => Some(name.as_str()),
        _ => None,
    }
}

impl NameResolver for ProgramResolver {
    fn resolve_type_name(&self, name: &str) -> ResolvedTypeName {
        let folded = name.to_ascii_lowercase();
        match self.classes.get(&folded) {
            Some(&id) => ResolvedTypeName::Class(id),
            None => match self.records.get(&folded) {
                Some(&id) => ResolvedTypeName::Record(id),
                None => self
                    .com_interfaces
                    .get(&folded)
                    .map_or(ResolvedTypeName::Untyped, |id| {
                        ResolvedTypeName::ComIface(*id)
                    }),
            },
        }
    }
}

/// Builds the program's typed COM interface table ([`OxProgram::com_interfaces`]) as
/// early-bound calls are lowered, seeded with retained declared interfaces.
/// Every call's resolved member descriptor is interned within its receiver
/// interface so each member has one stable ComMethodRef, whether first retained
/// through a declaration or encountered at a call site.
/// Interfaces are grouped by the declared receiver type name (case-insensitively, e.g.
/// `Excel.Range`); a member is identified within its interface by its dispid + accessor,
/// so a get and a put that share a dispid are distinct entries. (Grouping by the
/// per-member `interface_iid` and reconciling alias names is a later refinement; the
/// per-member IID is preserved on each descriptor regardless.) Whether it is called as a dual
/// member also counts: the binder calls an application object's own instance by DISPID and a
/// variable of the same class through the vtable.
#[derive(Default)]
struct ComInterner {
    interfaces: Vec<ComInterface>,
    iface_of: HashMap<String, usize>,
    method_of: HashMap<(String, i32, TypeLibMemberInvokeKind, bool), ComMethodRef>,
}

impl ComInterner {
    /// The table `kept` (empty for an ordinary compilation), then each `declared` interface
    /// `kept` does not have: a kept interface stays as it was, its members in their places.
    fn new(kept: &[ComInterface], declared: &[TypeLibInterfaceMetadata]) -> Self {
        let mut this = Self::default();
        for interface in kept {
            this.push(interface.clone());
        }
        for interface in declared {
            let name = interface.name.to_ascii_lowercase();
            if this
                .iface_of
                .get(&name)
                .is_some_and(|&index| index < kept.len())
            {
                continue;
            }
            this.push(ComInterface::Com(interface.clone()));
        }
        this
    }

    fn push(&mut self, interface: ComInterface) {
        let index = self.interfaces.len();
        if let ComInterface::Com(meta) = &interface {
            let name = meta.name.to_ascii_lowercase();
            for (member, descriptor) in meta.members.iter().enumerate() {
                self.method_of.insert(
                    (
                        name.clone(),
                        descriptor.token,
                        descriptor.invoke_kind,
                        descriptor.is_dual,
                    ),
                    ComMethodRef {
                        iface: IfaceId(index),
                        member,
                    },
                );
            }
            self.iface_of.insert(name, index);
        }
        self.interfaces.push(interface);
    }

    /// Each of `declared`'s folded names and its place in the table.
    fn declared(&self, declared: &[TypeLibInterfaceMetadata]) -> HashMap<String, IfaceId> {
        declared
            .iter()
            .filter_map(|interface| {
                let name = interface.name.to_ascii_lowercase();
                let index = *self.iface_of.get(&name)?;
                Some((name, IfaceId(index)))
            })
            .collect()
    }
    fn intern(&mut self, interface_name: &str, member: &TypeLibMemberMetadata) -> ComMethodRef {
        let folded = interface_name.to_ascii_lowercase();
        let key = (
            folded.clone(),
            member.token,
            member.invoke_kind,
            member.is_dual,
        );
        if let Some(&existing) = self.method_of.get(&key) {
            return existing;
        }
        let iface = *self.iface_of.entry(folded).or_insert_with(|| {
            let idx = self.interfaces.len();
            self.interfaces
                .push(ComInterface::Com(TypeLibInterfaceMetadata {
                    name: interface_name.to_string(),
                    iid: member.interface_iid,
                    members: Vec::new(),
                }));
            idx
        });
        let member_pos = match &mut self.interfaces[iface] {
            ComInterface::Com(meta) => {
                let pos = meta.members.len();
                meta.members.push(member.clone());
                pos
            }
            // The interner only ever creates `Com` entries.
            ComInterface::Project(_) => unreachable!("interner builds only COM interfaces"),
        };
        let mref = ComMethodRef {
            iface: IfaceId(iface),
            member: member_pos,
        };
        self.method_of.insert(key, mref);
        mref
    }
}

/// Map a call-site member kind to the COM invoke kind (the inverse of the binder's
/// `member_kind_from_invoke`); `None` (an unkinded call) is a `Method`.
fn invoke_kind_from_member_kind(kind: Option<ProjectMemberKind>) -> TypeLibMemberInvokeKind {
    match kind {
        Some(ProjectMemberKind::PropertyGet) => TypeLibMemberInvokeKind::PropertyGet,
        Some(ProjectMemberKind::PropertyLet) => TypeLibMemberInvokeKind::PropertyPut,
        Some(ProjectMemberKind::PropertySet) => TypeLibMemberInvokeKind::PropertyPutRef,
        Some(ProjectMemberKind::Method) | None => TypeLibMemberInvokeKind::Method,
    }
}

#[allow(clippy::too_many_arguments)]
fn elaborate_proc(
    proc: &CoreProc,
    resolver: &ProgramResolver,
    global_tys: &[CalcTy],
    long_ptr_width: CoreLongPtrWidth,
    proc_return_types: &[Option<CalcTy>],
    proc_params: &[Vec<ProcParam>],
    class_typed_globals: &[bool],
    com: &mut ComInterner,
    external_calls: &[calcvba_bundle::ExternalCallDescriptor],
) -> Result<(CalcFunc, FuncStatements)> {
    let class_typed_locals = proc
        .params
        .iter()
        .map(|p| is_class_typed_object(&p.ty))
        .chain(proc.locals.iter().map(|l| is_class_typed_object(&l.ty)))
        .collect::<Vec<_>>();
    // The unified local index space is params first, then locals (the binder's
    // `LocalId` convention), so OxFunc.locals mirrors it 1:1.
    let mut locals: Vec<CalcLocal> = Vec::with_capacity(proc.params.len() + proc.locals.len());
    for p in &proc.params {
        locals.push(CalcLocal {
            name: p.name.clone(),
            ty: lower_declared_var_type_with_longptr_width(&p.ty, resolver, long_ptr_width),
            array_element: None,
            param: Some(CalcParamInfo {
                optional: p.optional,
                by_ref: p.by_ref,
                variadic: p.variadic,
                default: p.default.as_ref().map(lower_const),
            }),
            escaped: false,
        });
    }
    for l in &proc.locals {
        locals.push(CalcLocal {
            name: l.name.clone(),
            ty: lower_declared_var_type_with_longptr_width(&l.ty, resolver, long_ptr_width),
            array_element: l.array_element.clone(),
            param: None,
            escaped: false,
        });
    }

    // The binding types are recovered up front (the `locals` above, via the resolver);
    // the lowerer carries the COM interner so early-bound calls intern their members.
    let mut lo = Lowerer::new(LowererInputs {
        resolver,
        record_layouts: &resolver.record_layouts,
        class_field_types: &resolver.class_field_types,
        locals,
        param_count: proc.params.len(),
        label_lines: proc.label_lines.clone(),
        long_ptr_width,
        proc_return_types,
        proc_params,
        class_typed_locals,
        class_typed_globals,
        com,
        global_tys,
        record_ids: &resolver.records,
        external_calls,
    });
    // Pre-assign a block to every source label so forward references resolve.
    lo.assign_labels(&proc.body)?;
    lo.lower_block(&proc.body)?;
    let mut block_statement = std::mem::take(&mut lo.block_statement);
    let statements = std::mem::take(&mut lo.source_statements);
    let held_blocks = std::mem::take(&mut lo.held_blocks);
    let statement_lines = std::mem::take(&mut lo.statement_lines);
    let mut func = lo.finish_proc(proc)?;
    block_statement.resize(func.blocks.len(), None);
    if !proc.module.is_empty() {
        func.lines = FuncLines {
            module: proc.module.clone(),
            blocks: block_statement
                .iter()
                .map(|statement| {
                    statement
                        .and_then(|statement| statement_lines.get(statement as usize).copied())
                        .unwrap_or(0)
                })
                .collect(),
        };
    }
    Ok((func, (statements, block_statement, held_blocks)))
}

/// Loop context for `Exit Do`/`Exit For` targeting (the break block of the enclosing
/// loop, tagged with the loop kind for the nearest-matching-kind rule).
struct LoopCtx {
    is_for: bool,
    brk: BlockId,
}

/// The step of a `For Each` loop (see [`Lowerer::lower_for_each_step`]).
struct ForEachStep<'a> {
    iter: TempId,
    /// Temporaries for the item and for whether there is one.
    item_t: TempId,
    has_t: TempId,
    item: &'a coreir::CorePlace,
    /// The class the item must be.
    item_class: Option<&'a str>,
    exhausted: BlockId,
}

/// Whether `place` is an element of an array field of a class, or lies in one.
fn in_class_array(place: &coreir::CorePlace) -> bool {
    use coreir::CorePlace as Place;
    match place {
        Place::Index { array, .. } => {
            matches!(array.as_ref(), Place::Field { .. }) || in_class_array(array)
        }
        Place::RecordField { base, .. } => in_class_array(base),
        _ => false,
    }
}

/// What a place is declared as (see [`Lowerer::place_shape`]): a variable's type, or the
/// declared type of the array element or UDT field it reaches.
enum PlaceShape {
    Ty(CalcTy),
    Field(ArrayElementType),
}

/// A copy-out for a compound `ByRef` argument: the materialized `temp` (aliased ByRef for the
/// call) is stored back into the compound `place` it was copied from once the call returns —
/// but ONLY if it actually changed (`temp != original`), mirroring vm2's `VariantChanged`
/// guard so an unchanged compound `ByRef` param never clobbers an out-of-band mutation of the
/// same place (or needlessly re-runs a `WithEvents` (un)subscribe).
enum ArgWriteback {
    /// Copy-out of a compound place passed through a temporary.
    Copy {
        place: coreir::CorePlace,
        /// What the calls in `place` gave.
        held: Vec<(CalcOperand, CalcTy)>,
        temp: CalcPlace,
        /// The copied-in snapshot, captured at copy-in time; the write-back runs only when
        /// `temp != original`.
        original: CalcPlace,
    },
    /// Release of a `MakeRef` reference's array locks once the call has returned.
    Release(CalcPlace),
}

struct Lowerer<'a> {
    resolver: &'a ProgramResolver,
    /// Blocks indexed by [`BlockId`]; `None` = reserved but not yet finalized. Every
    /// reserved id is filled exactly once, so the final vector has `id == position`.
    blocks: Vec<Option<CalcBlock>>,
    /// The block currently being built.
    cur: BlockId,
    instrs: Vec<CalcInst>,
    /// The current statement's landing pad — the fault target for that statement's
    /// fallible instructions. Set per statement by [`Self::lower_block`]; a
    /// control-flow statement saves/restores it around its sub-bodies so its own
    /// condition/setup faults to *its* pad while body statements fault to theirs.
    cur_fault: BlockId,
    /// The single normal-return convergence block (`Return`): the target of `Exit Sub`
    /// and of fall-through past the body.
    epilogue: BlockId,
    locals: Vec<CalcLocal>,
    temps: Vec<CalcTy>,
    param_count: usize,
    next_temp: usize,
    /// How many `For`, `For Each` and `With` statements enclose the code being lowered.
    held_depth: usize,
    /// The `For`, `For Each` and `With` statements lowered so far.
    held_blocks: Vec<HeldBlock>,
    /// Those being lowered whose body has no statement yet: their state's temporaries end at
    /// the body's first statement.
    open_held: Vec<usize>,
    loops: Vec<LoopCtx>,
    /// Pre-assigned block per source label, so forward `GoTo` / `On Error GoTo` /
    /// `Resume <label>` / `GoSub` references resolve.
    labels: HashMap<CoreLabelId, BlockId>,
    has_error_handler: bool,
    /// Numeric line metadata parallel to Core label ids.
    label_lines: Vec<Option<i32>>,
    /// Each in-scope `With` receiver (by the binder's `With` id), which `WithTemp(id)`
    /// references read.
    with_receivers: HashMap<usize, WithReceiver>,
    /// The values of the current statement worked out ahead of their turn, by node.
    ready: HashMap<*const CoreValue, (CalcOperand, CalcTy)>,
    /// How many floating values wait for the one being lowered.
    waiting: usize,
    /// The error numbers of the statement's floating expressions, raised after its store.
    late_errors: Vec<CalcOperand>,
    /// The program-level typed-COM interface-table builder (shared across procs); an
    /// early-bound call interns its resolved member here and names it by a `ComMethodRef`.
    com: &'a mut ComInterner,
    global_tys: &'a [CalcTy],
    record_ids: &'a HashMap<String, RecordLayoutId>,
    record_layouts: &'a [Vec<ArrayElementType>],
    external_calls: &'a [calcvba_bundle::ExternalCallDescriptor],
    long_ptr_width: CoreLongPtrWidth,
    proc_return_types: &'a [Option<CalcTy>],
    proc_params: &'a [Vec<ProcParam>],
    /// Per local (params first) and per global: declared as a class or interface (`As
    /// Collection`, `As Class1`), not `As Object`.
    class_typed_locals: Vec<bool>,
    class_typed_globals: &'a [bool],
    class_field_types: &'a HashMap<(ClassId, i32), CalcTy>,
    /// Debug compilations: the source statements lowered so far, in source order.
    source_statements: Vec<SourceStatement>,
    /// The source statement whose code is being lowered.
    cur_statement: Option<u32>,
    /// Per finished block, the source statement it belongs to.
    block_statement: Vec<Option<u32>>,
    /// Parallel to `source_statements`: the line each starts on.
    statement_lines: Vec<u32>,
}

/// What a call needs to know of a project procedure's parameter.
struct ProcParam {
    by_ref: bool,
    /// A typed object variable passed to a `ByRef ... As Variant` parameter goes through a
    /// temporary, as VBA passes it.
    variant: bool,
    /// The class or interface of a typed object. An `Object` variable goes to such a `ByRef`
    /// parameter through a temporary of that type.
    object: Option<String>,
}

struct LowererInputs<'a> {
    resolver: &'a ProgramResolver,
    record_layouts: &'a [Vec<ArrayElementType>],
    class_field_types: &'a HashMap<(ClassId, i32), CalcTy>,
    locals: Vec<CalcLocal>,
    param_count: usize,
    label_lines: Vec<Option<i32>>,
    long_ptr_width: CoreLongPtrWidth,
    proc_return_types: &'a [Option<CalcTy>],
    proc_params: &'a [Vec<ProcParam>],
    class_typed_locals: Vec<bool>,
    class_typed_globals: &'a [bool],
    com: &'a mut ComInterner,
    global_tys: &'a [CalcTy],
    record_ids: &'a HashMap<String, RecordLayoutId>,
    external_calls: &'a [calcvba_bundle::ExternalCallDescriptor],
}

impl<'a> Lowerer<'a> {
    fn new(inputs: LowererInputs<'a>) -> Self {
        // Entry = block 0, epilogue = block 1; both reserved up front.
        let blocks = vec![None, None];
        Self {
            resolver: inputs.resolver,
            blocks,
            cur: BlockId(0),
            instrs: Vec::new(),
            // Until the first statement sets its pad, faults would land on the
            // epilogue; the prologue emits no fallible instruction, so this is unused.
            cur_fault: BlockId(1),
            epilogue: BlockId(1),
            locals: inputs.locals,
            temps: Vec::new(),
            param_count: inputs.param_count,
            next_temp: 0,
            held_depth: 0,
            held_blocks: Vec::new(),
            open_held: Vec::new(),
            loops: Vec::new(),
            labels: HashMap::new(),
            has_error_handler: false,
            label_lines: inputs.label_lines,
            with_receivers: HashMap::new(),
            ready: HashMap::new(),
            waiting: 0,
            late_errors: Vec::new(),
            com: inputs.com,
            global_tys: inputs.global_tys,
            record_ids: inputs.record_ids,
            record_layouts: inputs.record_layouts,
            external_calls: inputs.external_calls,
            long_ptr_width: inputs.long_ptr_width,
            proc_return_types: inputs.proc_return_types,
            proc_params: inputs.proc_params,
            class_typed_locals: inputs.class_typed_locals,
            class_typed_globals: inputs.class_typed_globals,
            class_field_types: inputs.class_field_types,
            source_statements: Vec::new(),
            statement_lines: Vec::new(),
            cur_statement: None,
            block_statement: Vec::new(),
        }
    }

    fn record_block_statement(&mut self, block: BlockId) {
        if self.cur_statement.is_none() && self.block_statement.len() <= block.0 {
            return;
        }
        if self.block_statement.len() <= block.0 {
            self.block_statement.resize(block.0 + 1, None);
        }
        self.block_statement[block.0] = self.cur_statement;
    }

    // ── Block / temp plumbing ────────────────────────────────────────────────

    fn reserve(&mut self) -> BlockId {
        let id = BlockId(self.blocks.len());
        self.blocks.push(None);
        id
    }

    fn long_ptr_ty(&self) -> CalcTy {
        match self.long_ptr_width {
            CoreLongPtrWidth::Bits32 => CalcTy::Long,
            CoreLongPtrWidth::Bits64 => CalcTy::LongLong,
        }
    }

    fn new_temp(&mut self, ty: CalcTy) -> TempId {
        let t = TempId(self.next_temp);
        self.temps.push(ty);
        self.next_temp += 1;
        t
    }

    /// True when `value` is statically a number, never a `String` or a `Variant` that may hold one.
    fn value_is_plainly_numeric(&self, value: &CoreValue) -> bool {
        match value {
            CoreValue::Const(c) => matches!(
                c,
                CoreConst::Bool(_)
                    | CoreConst::I16(_)
                    | CoreConst::I32(_)
                    | CoreConst::I64(_)
                    | CoreConst::F64(_)
                    | CoreConst::F32(_)
                    | CoreConst::Currency(_)
                    | CoreConst::Date(_)
            ),
            CoreValue::Load(place) => matches!(
                self.place_static_ty(place),
                Some(
                    CalcTy::Bool
                        | CalcTy::Byte
                        | CalcTy::Integer
                        | CalcTy::Long
                        | CalcTy::LongLong
                        | CalcTy::Single
                        | CalcTy::Double
                        | CalcTy::Currency
                        | CalcTy::Date
                        | CalcTy::Decimal
                )
            ),
            CoreValue::Coerce {
                to: coreir::CoerceTarget::Numeric(_),
                ..
            } => true,
            CoreValue::Binary { num, lhs, rhs, .. } => match num {
                NumericMode::Checked(_) => true,
                NumericMode::Widening => {
                    self.value_is_plainly_numeric(lhs) && self.value_is_plainly_numeric(rhs)
                }
            },
            _ => false,
        }
    }

    fn place_static_ty(&self, place: &coreir::CorePlace) -> Option<CalcTy> {
        match place {
            coreir::CorePlace::Local(l) => self.locals.get(l.0).map(|local| local.ty.clone()),
            coreir::CorePlace::Global(g) => self.global_tys.get(g.0).cloned(),
            coreir::CorePlace::GlobalExtern { ty, .. } => Some(self.extern_global_ty(ty)),
            _ => None,
        }
    }

    /// The type of a referenced project's `Public` module variable. An object variable
    /// holds a reference to an object of that project (or a library), so it is untyped
    /// here: its class table is the other program's, not this one's.
    fn extern_global_ty(&self, ty: &VarTypeRef) -> CalcTy {
        match lower_declared_var_type_with_longptr_width(ty, self.resolver, self.long_ptr_width) {
            CalcTy::Object(_) => CalcTy::Object(ObjClass::Untyped),
            other => other,
        }
    }

    fn record_ty_for_name(&self, name: &str) -> Option<CalcTy> {
        if name.is_empty() {
            return None;
        }
        self.record_ids
            .get(&name.to_ascii_lowercase())
            .map(|id| CalcTy::Record(*id))
    }

    fn record_field_result_ty(&self, receiver: &CalcTy, index: usize, array: bool) -> CalcTy {
        let CalcTy::Record(id) = receiver else {
            return CalcTy::Variant;
        };
        let Some(mut field) = self
            .record_layouts
            .get(id.0)
            .and_then(|fields| fields.get(index))
        else {
            return CalcTy::Variant;
        };
        if array {
            match field {
                ArrayElementType::FixedArray { element, .. }
                | ArrayElementType::DynamicArray(element) => field = element,
                _ => return CalcTy::Variant,
            }
        } else if let ArrayElementType::DynamicArray(element) = field {
            // A dynamic-array field holds a typed SAFEARRAY*, as in VBA.
            return CalcTy::Array(
                Box::new(self.ox_ty_for_array_element(element)),
                ArrayShape::Dynamic,
            );
        } else if matches!(
            field,
            ArrayElementType::Object | ArrayElementType::Interface(_)
        ) {
            // An object field holds an interface pointer: reading it yields an object reference.
            return CalcTy::Object(ObjClass::Untyped);
        }
        if let ArrayElementType::Record(fields) = field
            && let Some(index) = self
                .record_layouts
                .iter()
                .position(|layout| layout == fields)
        {
            return CalcTy::Record(RecordLayoutId(index));
        }
        CalcTy::Variant
    }

    /// The CalcVBA IR element type of an array built from `element`, as the runtime builds it: object
    /// elements are Variant arrays (dc-yqq0.6), UDT elements their interned record layout.
    fn ox_ty_for_array_element(&self, element: &ArrayElementType) -> CalcTy {
        match element {
            ArrayElementType::Integer => CalcTy::Integer,
            ArrayElementType::Long => CalcTy::Long,
            ArrayElementType::LongLong => CalcTy::LongLong,
            ArrayElementType::Byte => CalcTy::Byte,
            ArrayElementType::Single => CalcTy::Single,
            ArrayElementType::Double => CalcTy::Double,
            ArrayElementType::Currency => CalcTy::Currency,
            ArrayElementType::Date => CalcTy::Date,
            ArrayElementType::String | ArrayElementType::FixedString(_) => CalcTy::Str,
            ArrayElementType::Boolean => CalcTy::Bool,
            ArrayElementType::Record(fields) => self
                .record_layouts
                .iter()
                .position(|layout| layout == fields)
                .map_or(CalcTy::Variant, |index| {
                    CalcTy::Record(RecordLayoutId(index))
                }),
            ArrayElementType::Variant
            | ArrayElementType::Object
            | ArrayElementType::Interface(_)
            | ArrayElementType::DynamicArray(_)
            | ArrayElementType::FixedArray { .. } => CalcTy::Variant,
        }
    }

    fn expected_new_record_ty(
        &self,
        place: &coreir::CorePlace,
        target_type_name: &str,
    ) -> Option<CalcTy> {
        self.place_static_ty(place)
            .filter(|ty| matches!(ty, CalcTy::Record(_)))
            .or_else(|| self.record_ty_for_name(target_type_name))
    }

    fn lower_new_record_value(
        &mut self,
        fields: &[ArrayElementType],
        expected_ty: Option<&CalcTy>,
    ) -> (CalcOperand, CalcTy) {
        let ty = match expected_ty {
            Some(CalcTy::Record(id)) => CalcTy::Record(*id),
            _ => CalcTy::Variant,
        };
        let t = self.new_temp(ty.clone());
        self.emit(CalcInst::NewRecord {
            dst: CalcPlace::Temp(t),
            fields: fields.to_vec(),
        });
        (CalcOperand::temp(t), ty)
    }

    fn emit(&mut self, inst: CalcInst) {
        if !self.late_errors.is_empty() && real::is_call(&inst) {
            self.raise_late();
        }
        self.instrs.push(inst);
    }

    /// Finalize the current block with `term`, then continue building in `next`. A
    /// fault edge to the current statement's landing pad is attached only when the
    /// block actually contains a fallible instruction (so non-faulting blocks carry no
    /// spurious fault edge, and their pad — if unused — is a dead block).
    fn finish_to(&mut self, term: CalcTerminator, next: BlockId) {
        self.raise_late();
        let instrs = std::mem::take(&mut self.instrs);
        // A block needs a fault pad if it can raise: either a fallible instruction OR a
        // fallible terminator (`Raise`/`RaiseValue`). Without the terminator clause, a
        // bare `Err.Raise`/`Error n` statement (whose block holds only `StmtBoundary` and
        // the raise terminator) would carry no `fault_target`, so `On Error` could not
        // catch it.
        let fault_target = (instrs.iter().any(|i| i.is_fallible()) || term.is_fallible())
            .then_some(self.cur_fault);
        debug_assert!(self.blocks[self.cur.0].is_none(), "block finalized twice");
        self.record_block_statement(self.cur);
        self.blocks[self.cur.0] = Some(CalcBlock {
            id: self.cur,
            instrs,
            fault_target,
            terminator: term,
        });
        self.cur = next;
    }

    /// Fill a statement's landing pad: a [`OxTerminator::FaultDispatch`] seeded with the
    /// statement's own start (`resume`) and the following statement's start
    /// (`resume_next`).
    fn build_pad(&mut self, pad: BlockId, resume: BlockId, resume_next: BlockId) {
        debug_assert!(self.blocks[pad.0].is_none(), "pad finalized twice");
        self.record_block_statement(pad);
        self.blocks[pad.0] = Some(CalcBlock {
            id: pad,
            instrs: Vec::new(),
            fault_target: None,
            terminator: CalcTerminator::FaultDispatch {
                resume,
                resume_next,
            },
        });
    }

    /// Pre-assign a block to every source label *defined* in `body` (recursively), so
    /// forward references resolve. Runs before lowering. A label defined twice is
    /// malformed (a VBA compile error), so it is rejected here rather than silently
    /// overwriting a block during lowering.
    fn assign_labels(&mut self, body: &[CoreStmt]) -> Result<()> {
        for stmt in body {
            match stmt {
                CoreStmt::Error(ErrorOp::OnErrorGotoLabel(_)) => self.has_error_handler = true,
                CoreStmt::Label(id) => {
                    if self.labels.contains_key(id) {
                        return Err(ElaborateError::Malformed(format!(
                            "label {id:?} defined more than once"
                        )));
                    }
                    let b = self.reserve();
                    self.labels.insert(*id, b);
                }
                CoreStmt::If { arms, else_body } => {
                    for arm in arms {
                        self.assign_labels(&arm.body)?;
                    }
                    self.assign_labels(else_body)?;
                }
                CoreStmt::DoLoop { body, .. }
                | CoreStmt::ForRange { body, .. }
                | CoreStmt::ForEach { body, .. }
                | CoreStmt::With { body, .. } => self.assign_labels(body)?,
                CoreStmt::Select {
                    cases, case_else, ..
                } => {
                    for c in cases {
                        self.assign_labels(&c.body)?;
                    }
                    self.assign_labels(case_else)?;
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn label_block(&self, id: &CoreLabelId) -> Result<BlockId> {
        self.labels.get(id).copied().ok_or_else(|| {
            ElaborateError::Malformed(format!("reference to undefined label {id:?}"))
        })
    }

    /// The start block of `stmt`: a labelled statement starts at its pre-assigned label
    /// block (so `GoTo` reaches it); any other statement gets a fresh block.
    fn stmt_start_block(&mut self, stmt: &CoreStmt) -> BlockId {
        match stmt {
            CoreStmt::Label(id) => match self.labels.get(id) {
                Some(&b) => b,
                None => self.reserve(),
            },
            _ => self.reserve(),
        }
    }

    fn finish_proc(mut self, proc: &CoreProc) -> Result<CalcFunc> {
        // The body's final continuation falls through to the epilogue.
        let epilogue = self.epilogue;
        self.finish_to(CalcTerminator::Jump(epilogue), epilogue);
        // Build the epilogue: a bare Return (the `Class_Terminate` drain + the
        // fault-status-carrying return are the vm3 work).
        debug_assert!(self.blocks[epilogue.0].is_none());
        self.blocks[epilogue.0] = Some(CalcBlock {
            id: epilogue,
            instrs: Vec::new(),
            fault_target: None,
            terminator: CalcTerminator::Return,
        });

        let blocks = self
            .blocks
            .into_iter()
            .map(|b| b.ok_or_else(|| ElaborateError::Malformed("unfilled reserved block".into())))
            .collect::<Result<Vec<_>>>()?;

        let mut func = CalcFunc {
            name: proc.name.clone(),
            kind: proc.kind,
            locals: self.locals,
            temps: self.temps,
            param_count: self.param_count,
            return_local: proc.return_local.map(|l| LocalId(l.0)),
            blocks,
            entry: BlockId(0),
            lines: FuncLines::default(),
        };
        apply_escape_analysis(&mut func);
        Ok(func)
    }

    // ── Statements ───────────────────────────────────────────────────────────

    /// Lower a statement list. Each statement gets its own start block (a block-precise
    /// `Resume` target) and landing pad; statements chain into the next's start. After
    /// the call, `cur` is the continuation block following the last statement.
    fn lower_block(&mut self, stmts: &[CoreStmt]) -> Result<()> {
        // A debug compilation's `Source` markers name the span of the statement after them;
        // they are not statements, so indices and blocks match an ordinary compilation.
        let mut spans = Vec::new();
        let mut pending = None;
        let mut real: Vec<&CoreStmt> = Vec::with_capacity(stmts.len());
        for stmt in stmts {
            if let CoreStmt::Source(mark) = stmt {
                pending = Some(*mark);
            } else {
                spans.push(pending.take());
                real.push(stmt);
            }
        }
        let stmts = real.as_slice();
        if stmts.is_empty() {
            return Ok(());
        }
        let outer_statement = self.cur_statement;
        // Enter the first statement's start block.
        let first = self.stmt_start_block(stmts[0]);
        self.finish_to(CalcTerminator::Jump(first), first);
        let mut prev_stmt_temp_floor = None;
        for (i, &stmt) in stmts.iter().enumerate() {
            if let Some(mark) = spans[i] {
                // The first statement inside a `For`, `For Each` or `With`: its state's
                // temporaries have their values.
                for open in self.open_held.drain(..) {
                    self.held_blocks[open].temps.1 = self.next_temp as u32;
                }
                self.cur_statement = Some(self.source_statements.len() as u32);
                self.statement_lines.push(mark.line);
                self.source_statements.push(SourceStatement {
                    span: mark.span,
                    entry: self.cur,
                    kind: mark.kind,
                    held: self.held_depth > 0,
                });
            }
            let stmt_temp_floor = self.next_temp;
            let s_start = self.cur;
            let pad = self.reserve();
            let s_next = match stmts.get(i + 1) {
                Some(&next) => self.stmt_start_block(next),
                None => self.reserve(),
            };
            self.cur_fault = pad;
            let clear_temps_from = prev_stmt_temp_floor.unwrap_or(stmt_temp_floor);
            self.emit(CalcInst::StmtBoundary {
                stmt: i as u32,
                clear_temps_from,
            });
            self.lower_stmt(stmt, s_next)?;
            self.build_pad(pad, s_start, s_next);
            prev_stmt_temp_floor = Some(stmt_temp_floor);
        }
        self.cur_statement = outer_statement;
        Ok(())
    }

    /// Lower one statement so that control ends at `s_next` (the following statement's
    /// start block, or the enclosing continuation).
    fn lower_stmt(&mut self, stmt: &CoreStmt, s_next: BlockId) -> Result<()> {
        let held = match stmt {
            CoreStmt::ForRange { .. } => Some(HeldKind::For),
            CoreStmt::ForEach { .. } => Some(HeldKind::ForEach),
            CoreStmt::With { .. } => Some(HeldKind::With),
            _ => None,
        };
        let Some(kind) = held else {
            return self.lower_stmt_inner(stmt, s_next);
        };
        let index = self.held_blocks.len();
        let floor = self.next_temp as u32;
        // The statement's own entry is the one just recorded.
        if let Some(statement) = self
            .cur_statement
            .filter(|&statement| statement as usize + 1 == self.source_statements.len())
        {
            self.held_blocks.push(HeldBlock {
                kind,
                statement,
                end: statement + 1,
                temps: (floor, floor),
            });
            self.open_held.push(index);
        }
        self.held_depth += 1;
        let lowered = self.lower_stmt_inner(stmt, s_next);
        self.held_depth -= 1;
        if let Some(block) = self.held_blocks.get_mut(index) {
            block.end = self.source_statements.len() as u32;
            if let Some(open) = self.open_held.iter().position(|&open| open == index) {
                // No statement inside: its temporaries are all it made.
                self.open_held.remove(open);
                block.temps.1 = self.next_temp as u32;
            }
        }
        lowered
    }

    fn lower_stmt_inner(&mut self, stmt: &CoreStmt, s_next: BlockId) -> Result<()> {
        match stmt {
            CoreStmt::Source(_) => Err(ElaborateError::Malformed(
                "a source marker outside a statement list".into(),
            )),
            CoreStmt::AsNew { place, binding } => {
                let place = self.simple_place(place)?;
                self.emit(CalcInst::AsNew {
                    place,
                    binding: lower_as_new(binding),
                });
                self.finish_to(CalcTerminator::Jump(s_next), s_next);
                Ok(())
            }
            CoreStmt::Assign {
                place,
                value,
                intent,
                target_kind,
                target_name,
                target_type_name,
            } => {
                self.run_early_calls(Some(place), value)?;
                if let CoreValue::Coerce {
                    value: real,
                    to: coreir::CoerceTarget::Numeric(to),
                } = value
                    && matches!(**real, CoreValue::Real { .. })
                    && self.place_static_ty(place) == Some(numeric_coerce_type(*to))
                    && Self::is_simple_place(place)
                {
                    let dst = self.simple_place(place)?;
                    self.lower_real(real, Some(dst), *to, false)?;
                    self.finish_to(CalcTerminator::Jump(s_next), s_next);
                    return Ok(());
                }
                if *intent != AssignmentIntent::Set
                    && *target_kind != AssignmentTargetKind::Object
                    && matches!(self.place_static_ty(place), Some(CalcTy::Double))
                {
                    let inner = match value {
                        CoreValue::Coerce {
                            value: inner,
                            to: coreir::CoerceTarget::Numeric(NumericCoerceTarget::Double),
                        } => inner.as_ref(),
                        other => other,
                    };
                    if let CoreValue::Binary {
                        op: op @ (CoreBinOp::Add | CoreBinOp::Sub | CoreBinOp::Mul | CoreBinOp::Div),
                        lhs,
                        rhs,
                        num,
                        ..
                    } = inner
                        // `+` concatenates two strings (or two string Variants), so the numeric
                        // fast path needs operands that are known to be numbers.
                        && (*op != CoreBinOp::Add
                            || (self.value_is_plainly_numeric(lhs)
                                && self.value_is_plainly_numeric(rhs)))
                        && (*op == CoreBinOp::Div
                            || matches!(
                                *num,
                                NumericMode::Widening
                                    | NumericMode::Checked(NumericCoerceTarget::Double)
                            ))
                    {
                        let [(l, l_ty), (r, r_ty)] = self.lower_operand_pair(lhs, rhs)?;
                        // A Variant can hold Null, which only the store refuses (error 94).
                        if l_ty.is_variant() || r_ty.is_variant() {
                            let result = self.new_temp(CalcTy::Variant);
                            let dst = CalcPlace::Temp(result);
                            self.emit(match arith_op(*op) {
                                Some(op) => CalcInst::Arith {
                                    dst,
                                    op,
                                    lhs: l,
                                    rhs: r,
                                    mode: NumericMode::Widening,
                                },
                                None => CalcInst::Div {
                                    dst,
                                    lhs: l,
                                    rhs: r,
                                },
                            });
                            self.store_to_place(place, CalcOperand::temp(result))?;
                            self.finish_to(CalcTerminator::Jump(s_next), s_next);
                            return Ok(());
                        }
                        let dst = self.simple_place(place)?;
                        if *op == CoreBinOp::Div {
                            self.emit(CalcInst::Div {
                                dst,
                                lhs: l,
                                rhs: r,
                            });
                        } else {
                            let aop = arith_op(*op).expect("arith op");
                            self.emit(CalcInst::Arith {
                                dst,
                                op: aop,
                                lhs: l,
                                rhs: r,
                                mode: NumericMode::Checked(NumericCoerceTarget::Double),
                            });
                        }
                        self.finish_to(CalcTerminator::Jump(s_next), s_next);
                        return Ok(());
                    }
                }
                let expected_ty = self.expected_new_record_ty(place, target_type_name.as_str());
                let (src, src_ty) = match value {
                    CoreValue::NewRecord { fields } => {
                        self.lower_new_record_value(fields, expected_ty.as_ref())
                    }
                    CoreValue::Coerce {
                        value: real,
                        to: coreir::CoerceTarget::Numeric(to),
                    } if matches!(**real, CoreValue::Real { .. })
                        && is_floating_ty(&numeric_coerce_type(*to))
                        && self.place_ty(place) == Some(numeric_coerce_type(*to)) =>
                    {
                        self.lower_real_for_store(real, *to)?
                    }
                    _ => self.lower_value(value)?,
                };
                let (src, src_ty) = match place {
                    coreir::CorePlace::Index { indices, .. } => {
                        self.read_before(value, (src, src_ty), indices)
                    }
                    _ => (src, src_ty),
                };
                // A `Set` or object-typed assignment carries a run-time legality check
                // (e.g. error 424 "Object required"), matching the linearize lowering.
                if *intent == AssignmentIntent::Set
                    || *target_kind == AssignmentTargetKind::Object
                    || matches!(src_ty, CalcTy::Object(_))
                {
                    self.emit(CalcInst::ValidateAssignment {
                        src: src.clone(),
                        intent: *intent,
                        target_kind: *target_kind,
                        target_name: target_name.clone(),
                        target_type_name: target_type_name.clone(),
                    });
                }
                // An explicit `Let` into an Object target never completes: the check above always
                // raises 91 (Variant/Object source) or 424, so no store is emitted. This keeps
                // verified CalcVBA IR free of Integer/String-into-Object copies that no backend runs.
                if !(*intent == AssignmentIntent::Let
                    && *target_kind == AssignmentTargetKind::Object)
                {
                    self.store_to_place(place, src)?;
                }
                self.finish_to(CalcTerminator::Jump(s_next), s_next);
                Ok(())
            }
            CoreStmt::LSetRecord { place, value } => {
                let (src, _) = self.lower_whole_value(value)?;
                self.lset_record_to_place(place, src)?;
                self.finish_to(CalcTerminator::Jump(s_next), s_next);
                Ok(())
            }
            CoreStmt::Eval(value) => {
                self.run_early_calls(None, value)?;
                // Evaluate for effect; the result (if any) is discarded. A call in
                // statement position is lowered with no result destination.
                match value {
                    CoreValue::Call { callee, args } => {
                        self.lower_call_into(None, callee, args)?;
                    }
                    other => {
                        let _ = self.lower_value(other)?;
                    }
                }
                self.finish_to(CalcTerminator::Jump(s_next), s_next);
                Ok(())
            }
            CoreStmt::If { arms, else_body } => self.lower_if(arms, else_body, s_next),
            CoreStmt::DoLoop {
                condition,
                until,
                post_check,
                body,
            } => self.lower_do_loop(condition, *until, *post_check, body, s_next),
            CoreStmt::ForRange {
                var,
                start,
                end,
                step,
                body,
            } => self.lower_for_range(var, start, end, step.as_ref(), body, s_next),
            CoreStmt::Select {
                selector,
                cases,
                case_else,
                compare_mode,
            } => self.lower_select(selector, cases, case_else, *compare_mode, s_next),
            CoreStmt::Exit(kind) => {
                let target = self.exit_target(*kind)?;
                if self.has_error_handler && matches!(kind, coreir::ExitKind::Proc) {
                    self.emit(CalcInst::ClearErrOnExit);
                }
                self.finish_to(CalcTerminator::Jump(target), s_next);
                Ok(())
            }
            CoreStmt::Label(id) => {
                // The label's start block IS this statement's start (resolved by
                // `stmt_start_block`); it simply falls through to the next statement.
                if let Some(Some(line)) = self.label_lines.get(id.0) {
                    self.emit(CalcInst::SetLineNumber { line: *line });
                }
                self.finish_to(CalcTerminator::Jump(s_next), s_next);
                Ok(())
            }
            CoreStmt::Goto(id) => {
                let target = self.label_block(id)?;
                self.finish_to(CalcTerminator::Jump(target), s_next);
                Ok(())
            }
            CoreStmt::GoSub(id) => {
                let target = self.label_block(id)?;
                // `Return` from the subroutine resumes at the statement after this GoSub.
                self.finish_to(
                    CalcTerminator::GoSub {
                        target,
                        ret: s_next,
                    },
                    s_next,
                );
                Ok(())
            }
            CoreStmt::ComputedGoto {
                selector,
                targets,
                is_gosub,
            } => self.lower_computed_goto(selector, targets, *is_gosub, s_next),
            CoreStmt::GoSubReturn => {
                self.finish_to(CalcTerminator::GoSubReturn, s_next);
                Ok(())
            }
            CoreStmt::End => {
                self.finish_to(CalcTerminator::Halt, s_next);
                Ok(())
            }
            CoreStmt::Error(op) => self.lower_error(op, s_next),
            CoreStmt::ReDim {
                explicit_element,
                array,
                bounds,
                element_type,
                preserve,
                fixed,
            } => {
                let mut upper_bounds = Vec::with_capacity(bounds.len());
                let mut lower_bounds = Vec::with_capacity(bounds.len());
                for b in bounds {
                    upper_bounds.push(self.lower_array_bound(&b.upper)?);
                    lower_bounds.push(self.lower_array_bound(&b.lower)?);
                }
                // A simple target is resized in place; a COMPOUND target (e.g. a member
                // array `ReDim b.arr(n)`) builds the new array into a temp, which is then
                // written back into the nested base (materialize-and-write-back).
                // A dynamic-array field or an array held in a Variant element is resized
                // through a reference to it, as VBA resizes it in place: the array's own lock
                // (an element of it passed ByRef) then raises error 10.
                // A class's own array too, so `ReDim Preserve` need not copy it out and back.
                let reference = self.array_reference(array, true, false)?;
                let compound = reference.is_none() && !Self::is_simple_place(array);
                let dst = if let Some(reference) = reference {
                    reference
                } else if compound {
                    // `Preserve` needs the base's current array as the temp's starting
                    // value; a plain `ReDim` overwrites it, but seeding the temp keeps the
                    // redim's element type / preserve logic uniform with the simple path.
                    let (cur, arr_ty) = self.lower_place_load(array)?;
                    let t = self.new_temp(arr_ty);
                    self.emit(CalcInst::Assign {
                        dst: CalcPlace::Temp(t),
                        value: cur,
                    });
                    CalcPlace::Temp(t)
                } else {
                    self.simple_place(array)?
                };
                self.emit(CalcInst::ArrayRedim {
                    explicit_element: *explicit_element,
                    dst,
                    upper_bounds,
                    lower_bounds,
                    element: element_type.clone(),
                    preserve: *preserve,
                    fixed: *fixed,
                });
                if compound {
                    self.store_to_place(array, CalcOperand::Use(dst))?;
                }
                if reference.is_some() {
                    self.emit(CalcInst::ReleaseRef { src: dst });
                }
                self.finish_to(CalcTerminator::Jump(s_next), s_next);
                Ok(())
            }
            CoreStmt::Erase {
                array,
                element_type,
            } => {
                // A simple target is erased in place; a COMPOUND target (e.g. a member
                // array `Erase b.arr`) materializes the base's current array into a temp,
                // erases that, then writes it back into the nested base — the same
                // materialize-and-write-back the ReDim arm uses, preserving the
                // element-type-aware erase for both dynamic and fixed member arrays.
                let reference = self.array_reference(array, true, false)?;
                let compound = reference.is_none() && !Self::is_simple_place(array);
                let arr = if let Some(reference) = reference {
                    reference
                } else if compound {
                    let (cur, arr_ty) = self.lower_place_load(array)?;
                    let t = self.new_temp(arr_ty);
                    self.emit(CalcInst::Assign {
                        dst: CalcPlace::Temp(t),
                        value: cur,
                    });
                    CalcPlace::Temp(t)
                } else {
                    self.simple_place(array)?
                };
                self.emit(CalcInst::ArrayErase {
                    array: arr,
                    element: element_type.clone(),
                });
                if compound {
                    self.store_to_place(array, CalcOperand::Use(arr))?;
                }
                if reference.is_some() {
                    self.emit(CalcInst::ReleaseRef { src: arr });
                }
                self.finish_to(CalcTerminator::Jump(s_next), s_next);
                Ok(())
            }
            CoreStmt::With { id, receiver, body } => {
                // A record is found once and stays where it is: the body reaches it through its
                // place. Any other receiver is evaluated once into a temp.
                let held = if let CoreValue::Load(place) = receiver
                    && self.find_record(place)?
                {
                    WithReceiver::Record(place.clone())
                } else {
                    let (recv, recv_ty) = self.lower_whole_value(receiver)?;
                    let t = self.new_temp(recv_ty);
                    self.emit(CalcInst::Assign {
                        dst: CalcPlace::Temp(t),
                        value: recv,
                    });
                    WithReceiver::Temp(t)
                };
                let prev = self.with_receivers.insert(*id, held);
                self.lower_block(body)?;
                self.finish_to(CalcTerminator::Jump(s_next), s_next);
                // Restore any shadowed outer `With` binding.
                match prev {
                    Some(p) => {
                        self.with_receivers.insert(*id, p);
                    }
                    None => {
                        self.with_receivers.remove(id);
                    }
                }
                Ok(())
            }
            CoreStmt::ForEach {
                item,
                item_class,
                source,
                body,
            } => {
                let start = self.cur;
                let for_pad = self.cur_fault;
                // A dynamic-array field is iterated through a reference to it, so the loop
                // walks and locks the field's own array (VBA's loop over the live array).
                let src = match source {
                    CoreValue::Load(place) => self
                        .array_reference(place, false, false)?
                        .map(CalcOperand::Use),
                    _ => None,
                };
                let src = match src {
                    Some(src) => src,
                    None => self.lower_whole_value(source)?.0,
                };
                let iter = self.new_temp(CalcTy::Variant);
                self.start_loop_state(iter);
                self.emit(CalcInst::ForEachInit {
                    iter: CalcPlace::Temp(iter),
                    source: src,
                });
                let head = self.reserve();
                let body_blk = self.reserve();
                let exhausted_blk = self.reserve();
                let item_t = self.new_temp(CalcTy::Variant);
                let has_t = self.new_temp(CalcTy::Bool);
                let next = ForEachStep {
                    iter,
                    item_t,
                    has_t,
                    item,
                    item_class: item_class.as_deref(),
                    exhausted: exhausted_blk,
                };
                // The first item is bound by the `For Each` statement, and after an error there
                // `Resume Next` goes on in the body; each later one is bound by `Next`, and
                // goes on after the loop (Excel, portable-host-cpa1 c7b-xml).
                let first_pad = item_class.is_some().then(|| self.reserve());
                let (first, pad) = match first_pad {
                    Some(pad) => (self.reserve(), pad),
                    None => (head, for_pad),
                };
                self.finish_to(CalcTerminator::Jump(first), first);
                self.lower_for_each_step(&next, pad)?;
                self.finish_to(CalcTerminator::Jump(body_blk), body_blk);
                // `Exit For` and running out both end at `exit_blk`, which releases the loop's
                // lock; a `GoTo` out of the body does not pass it.
                let exit_blk = self.reserve();
                self.loops.push(LoopCtx {
                    is_for: true,
                    brk: exit_blk,
                });
                self.lower_block(body)?;
                self.loops.pop();
                if let Some(first_pad) = first_pad {
                    self.finish_to(CalcTerminator::Jump(head), head);
                    self.lower_for_each_step(&next, for_pad)?;
                    self.finish_to(CalcTerminator::Jump(body_blk), exhausted_blk);
                    self.build_pad(first_pad, start, body_blk);
                } else {
                    self.finish_to(CalcTerminator::Jump(head), exhausted_blk);
                }
                self.cur_fault = for_pad;
                let exhausted = if matches!(self.place_static_ty(item), Some(CalcTy::Object(_))) {
                    CalcConst::Nothing
                } else {
                    CalcConst::Empty
                };
                self.store_to_place(item, CalcOperand::Const(exhausted))?;
                self.finish_to(CalcTerminator::Jump(exit_blk), exit_blk);
                self.cur_fault = for_pad;
                self.emit(CalcInst::ForEachEnd {
                    iter: CalcPlace::Temp(iter),
                });
                self.finish_to(CalcTerminator::Jump(s_next), s_next);
                Ok(())
            }
            CoreStmt::RaiseEvent {
                source,
                event,
                args,
            } => {
                let (src, _) = self.lower_value(source)?;
                let (event_args, writebacks) = self.lower_proc_args(args)?;
                self.emit(CalcInst::RaiseEvent {
                    source: src,
                    event: *event,
                    args: event_args,
                });
                self.emit_arg_writebacks(writebacks)?;
                self.finish_to(CalcTerminator::Jump(s_next), s_next);
                Ok(())
            }
        }
    }

    /// In the current block: take the loop's next item and bind it to the control variable,
    /// leaving for `step.exhausted` when there is none. A failure faults to `pad`.
    fn lower_for_each_step(&mut self, step: &ForEachStep<'_>, pad: BlockId) -> Result<()> {
        self.cur_fault = pad;
        self.emit(CalcInst::ForEachNext {
            iter: CalcPlace::Temp(step.iter),
            item: CalcPlace::Temp(step.item_t),
            has_value: CalcPlace::Temp(step.has_t),
        });
        let bind = self.reserve();
        self.finish_to(
            CalcTerminator::Branch {
                cond: CalcOperand::temp(step.has_t),
                then_blk: bind,
                else_blk: step.exhausted,
            },
            bind,
        );
        self.cur_fault = pad;
        let value = match step.item_class {
            None => CalcOperand::temp(step.item_t),
            Some(class) => {
                let object_t = self.new_temp(CalcTy::Object(ObjClass::Untyped));
                self.emit(CalcInst::Assign {
                    dst: CalcPlace::Temp(object_t),
                    value: CalcOperand::temp(step.item_t),
                });
                self.emit(CalcInst::ValidateAssignment {
                    src: CalcOperand::temp(object_t),
                    intent: AssignmentIntent::Set,
                    target_kind: AssignmentTargetKind::Object,
                    target_name: String::new(),
                    target_type_name: class.to_string(),
                });
                CalcOperand::temp(object_t)
            }
        };
        self.store_to_place(step.item, value)
    }

    fn lower_error(&mut self, op: &ErrorOp, s_next: BlockId) -> Result<()> {
        match op {
            ErrorOp::OnErrorResumeNext => {
                self.emit(CalcInst::SetErrorHandler(ErrorHandler::ResumeNext));
                self.finish_to(CalcTerminator::Jump(s_next), s_next);
            }
            ErrorOp::OnErrorGoto0 => {
                self.emit(CalcInst::SetErrorHandler(ErrorHandler::Goto0));
                self.finish_to(CalcTerminator::Jump(s_next), s_next);
            }
            ErrorOp::OnErrorGotoMinus1 => {
                self.emit(CalcInst::SetErrorHandler(ErrorHandler::GotoMinus1));
                self.finish_to(CalcTerminator::Jump(s_next), s_next);
            }
            ErrorOp::OnErrorGotoLabel(id) => {
                let h = self.label_block(id)?;
                self.emit(CalcInst::SetErrorHandler(ErrorHandler::GotoLabel(h)));
                self.finish_to(CalcTerminator::Jump(s_next), s_next);
            }
            ErrorOp::ClearErr => {
                self.emit(CalcInst::ClearErr);
                self.finish_to(CalcTerminator::Jump(s_next), s_next);
            }
            ErrorOp::ResumeNext => self.finish_to(CalcTerminator::ResumeNext, s_next),
            ErrorOp::Resume => self.finish_to(CalcTerminator::Resume, s_next),
            ErrorOp::ResumeLabel(id) => {
                let b = self.label_block(id)?;
                self.finish_to(CalcTerminator::ResumeLabel(b), s_next);
            }
            ErrorOp::Raise {
                number,
                source,
                description,
                help_file,
                help_context,
                inherit,
            } => {
                // Evaluate Number, Source, Description, HelpFile, and HelpContext
                // left-to-right, then raise through the statement fault pad.
                let (num_op, _) = self.lower_value(number)?;
                let src_op = match source {
                    Some(s) => Some(self.lower_value(s)?.0),
                    None => None,
                };
                let desc_op = match description {
                    Some(d) => Some(self.lower_value(d)?.0),
                    None => None,
                };
                let help_file_op = match help_file {
                    Some(h) => Some(self.lower_value(h)?.0),
                    None => None,
                };
                let help_context_op = match help_context {
                    Some(h) => Some(self.lower_value(h)?.0),
                    None => None,
                };
                self.finish_to(
                    CalcTerminator::Raise {
                        number: num_op,
                        source: src_op,
                        description: desc_op,
                        help_file: help_file_op,
                        help_context: help_context_op,
                        inherit: *inherit,
                    },
                    s_next,
                );
            }
            ErrorOp::SetErrField { field, value } => {
                let (src, _) = self.lower_value(value)?;
                self.emit(CalcInst::ErrFieldSet { field: *field, src });
                self.finish_to(CalcTerminator::Jump(s_next), s_next);
            }
        }
        Ok(())
    }

    /// The break target of an `Exit` statement: the epilogue for `Exit Sub`/`Function`,
    /// else the enclosing loop's break block.
    fn exit_target(&self, kind: coreir::ExitKind) -> Result<BlockId> {
        match kind {
            coreir::ExitKind::Proc => Ok(self.epilogue),
            coreir::ExitKind::For => self.loop_break(true),
            coreir::ExitKind::Do => self.loop_break(false),
        }
    }

    /// Reduce a conditional operand to a **pre-computed Boolean** for a
    /// [`OxTerminator::Branch`] (its documented invariant) by emitting a fallible
    /// [`OxInst::Truthy`] (the `is_truthy` rule a conditional uses).
    ///
    /// This is emitted **unconditionally** — a statically-`Bool` operand is *not*
    /// guaranteed to be a runtime Boolean-tagged value, so the static type cannot be
    /// trusted: an unassigned `Dim b As Boolean` reads as `Empty`, `Not b` of an Empty
    /// `Boolean` is a `Long`, and a `Variant` comparison / `CBool(Null)` is `Null` — all
    /// of which the strict `Branch.as_bool` would otherwise reject. `Truthy` normalizes
    /// every case to a real Boolean (or, for a non-coercible `If "abc"`, faults through
    /// the enclosing statement's pad — *not* out of the pure terminator). The redundant
    /// `Truthy` on an already-Boolean comparison result is idempotent and cheap.
    fn truthy_cond(&mut self, cond: CalcOperand) -> CalcOperand {
        let t = self.new_temp(CalcTy::Bool);
        self.emit(CalcInst::Truthy {
            dst: CalcPlace::Temp(t),
            src: cond,
        });
        CalcOperand::temp(t)
    }

    fn lower_if(
        &mut self,
        arms: &[coreir::CoreIfArm],
        else_body: &[CoreStmt],
        end: BlockId,
    ) -> Result<()> {
        // Every condition (`If`/`ElseIf`) belongs to the If statement, so it faults to
        // the If's pad; the arm bodies are separate statements with their own pads.
        let if_pad = self.cur_fault;
        for arm in arms {
            self.cur_fault = if_pad;
            self.run_early_calls(None, &arm.condition)?;
            let (cond, cond_ty) =
                self.lower_value_to(&arm.condition, NumericCoerceTarget::Boolean)?;
            // A String condition reads as CBool does (Excel: with s1 As String, `If s1` is
            // True for "True" and 5 for vbNullString, as CBool(s1) is).
            let cond = if matches!(cond_ty, CalcTy::Str | CalcTy::FixedStr(_)) {
                let t = self.new_temp(CalcTy::Bool);
                self.emit(CalcInst::Coerce {
                    dst: CalcPlace::Temp(t),
                    src: cond,
                    target: CalcCoerceTarget::Numeric(calcvba_bundle::NumericCoerceTarget::Boolean),
                });
                CalcOperand::temp(t)
            } else {
                cond
            };
            let cond = self.truthy_cond(cond);
            let then_blk = self.reserve();
            let next_blk = self.reserve();
            self.finish_to(
                CalcTerminator::Branch {
                    cond,
                    then_blk,
                    else_blk: next_blk,
                },
                then_blk,
            );
            self.lower_block(&arm.body)?;
            self.finish_to(CalcTerminator::Jump(end), next_blk);
        }
        // `cur` is the final `next_blk` (the `Else` position).
        self.lower_block(else_body)?;
        self.finish_to(CalcTerminator::Jump(end), end);
        Ok(())
    }

    fn lower_do_loop(
        &mut self,
        condition: &CoreValue,
        until: bool,
        post_check: bool,
        body: &[CoreStmt],
        after: BlockId,
    ) -> Result<()> {
        // The loop's condition belongs to the loop statement (faults to its pad).
        let loop_pad = self.cur_fault;
        let body_blk = self.reserve();

        if post_check {
            // `Do … Loop While/Until`: run the body, then test.
            self.finish_to(CalcTerminator::Jump(body_blk), body_blk);
            self.loops.push(LoopCtx {
                is_for: false,
                brk: after,
            });
            self.lower_block(body)?;
            self.loops.pop();
            self.cur_fault = loop_pad;
            let cond = self.lower_loop_condition(condition, until)?;
            self.finish_to(
                CalcTerminator::Branch {
                    cond,
                    then_blk: body_blk,
                    else_blk: after,
                },
                after,
            );
        } else {
            // `Do While/Until … Loop`: test at the top.
            let head = self.reserve();
            self.finish_to(CalcTerminator::Jump(head), head);
            self.cur_fault = loop_pad;
            let cond = self.lower_loop_condition(condition, until)?;
            self.finish_to(
                CalcTerminator::Branch {
                    cond,
                    then_blk: body_blk,
                    else_blk: after,
                },
                body_blk,
            );
            self.loops.push(LoopCtx {
                is_for: false,
                brk: after,
            });
            self.lower_block(body)?;
            self.loops.pop();
            self.finish_to(CalcTerminator::Jump(head), after);
        }
        Ok(())
    }

    /// Lower a loop continuation condition, negating it for `Until`, and reduce it to a
    /// pre-computed Boolean for the loop's `Branch` (see [`Self::truthy_cond`]). The
    /// `Not` (for `Until`) mirrors the legacy lowering and is applied before the
    /// truthiness coercion, so vm3's branch-taken value is `is_truthy(<continuation>)` —
    /// matching vm2's `JumpIfZero` truthiness on the same continuation operand.
    fn lower_loop_condition(&mut self, condition: &CoreValue, until: bool) -> Result<CalcOperand> {
        self.run_early_calls(None, condition)?;
        let (cond, cond_ty) = self.lower_value_to(condition, NumericCoerceTarget::Boolean)?;
        let cond = if until {
            let not_ty = not_result_type(&cond_ty);
            let t = self.new_temp(not_ty);
            self.emit(CalcInst::Not {
                dst: CalcPlace::Temp(t),
                src: cond,
            });
            CalcOperand::temp(t)
        } else {
            cond
        };
        Ok(self.truthy_cond(cond))
    }

    /// Only the loop state survives an edit. Scratch values used to compute
    /// the bounds or source may differ in number and type in the new header.
    fn start_loop_state(&mut self, first: TempId) {
        if let Some(&open) = self.open_held.last()
            && Some(self.held_blocks[open].statement) == self.cur_statement
        {
            self.held_blocks[open].temps.0 = first.0 as u32;
        }
    }

    fn lower_for_range(
        &mut self,
        var: &coreir::CorePlace,
        start: &CoreValue,
        end: &CoreValue,
        step: Option<&CoreValue>,
        body: &[CoreStmt],
        after: BlockId,
    ) -> Result<()> {
        // The For header (bounds, step, counter test and increment) belongs to the For
        // statement, so all of it faults to the For's pad; the body statements have
        // their own pads. `cur_fault` is already the For's pad on entry.
        let for_pad = self.cur_fault;
        // A local or global counter is addressed directly; a compound one (a class field, a
        // record member) is re-read before each test and stored back after each write.
        let simple_counter = Self::is_simple_place(var);
        let var_place = if simple_counter {
            Some(self.simple_place(var)?)
        } else {
            None
        };
        let (var_op, counter_ty) = self.lower_place_load(var)?;
        // A fixed-integer counter OVERFLOWS at the increment when it would pass the
        // type's max (`For i As Integer = ... To 32767` raises Err 6 after the body
        // runs for 32767). A `Variant` counter promotes instead (Integer→Long), and
        // float counters effectively never hit their bound — both keep widening.
        let step_mode = match &counter_ty {
            CalcTy::Byte => NumericMode::Checked(NumericCoerceTarget::Byte),
            CalcTy::Integer => NumericMode::Checked(NumericCoerceTarget::Integer),
            CalcTy::Long => NumericMode::Checked(NumericCoerceTarget::Long),
            CalcTy::LongLong => NumericMode::Checked(NumericCoerceTarget::LongLong),
            _ => NumericMode::Widening,
        };

        // VBA evaluates the start, limit and step, and only then assigns the counter:
        // `i = 10: For i = 1 To i + 2` runs the limit with i = 10.
        let (start_op, start_ty) = self.lower_whole_value(start)?;
        let start_t = self.new_temp(start_ty.clone());
        self.emit(CalcInst::Assign {
            dst: CalcPlace::Temp(start_t),
            value: start_op,
        });
        // limit and step are evaluated once into temps.
        let (end_op, mut end_ty) = self.lower_whole_value(end)?;
        let (step_op, mut step_ty) = match step {
            Some(s) => self.lower_whole_value(s)?,
            None => (CalcOperand::Const(CalcConst::I16(1)), CalcTy::Integer),
        };
        // A Variant counter takes numeric bounds: a numeric-string bound is converted
        // (`"abc"` is 13), and a Variant bound is checked the same way (a Null is 94).
        let end_op = self.checked_for_bound(&counter_ty, end_op, &mut end_ty);
        let step_op = self.checked_for_bound(&counter_ty, step_op, &mut step_ty);
        let limit = self.new_temp(end_ty.clone());
        self.start_loop_state(limit);
        self.emit(CalcInst::Assign {
            dst: CalcPlace::Temp(limit),
            value: end_op,
        });
        let step_t = self.new_temp(step_ty.clone());
        self.emit(CalcInst::Assign {
            dst: CalcPlace::Temp(step_t),
            value: step_op,
        });
        // A Variant counter takes the widest type of its start, limit and step.
        let mut start_op = CalcOperand::temp(start_t);
        let mut widest_ty = counter_ty.clone();
        if counter_ty.is_variant()
            && let (Some(a), Some(b), Some(c)) = (
                for_numeric_rank(&start_ty),
                for_numeric_rank(&end_ty),
                for_numeric_rank(&step_ty),
            )
        {
            let (widest, target) = for_numeric_widest(a.max(b).max(c));
            if a < b.max(c) {
                start_op = self.converted(start_op, target).0;
            }
            widest_ty = widest;
        }
        // A body that carries a label can be entered by a GoTo that skips this header. The
        // limit and step temporaries are then still 0 and `Next` leaves the loop; the
        // `ran` flag marks that the header executed.
        let ran = if body_has_label(body) {
            let ran = self.new_temp(CalcTy::Bool);
            self.emit(CalcInst::Assign {
                dst: CalcPlace::Temp(ran),
                value: CalcOperand::Const(CalcConst::Bool(true)),
            });
            Some(ran)
        } else {
            None
        };
        match &var_place {
            Some(place) => self.emit(CalcInst::Assign {
                dst: *place,
                value: start_op,
            }),
            None => self.store_to_place(var, start_op)?,
        }

        // step >= 0 ? (fixed at entry — the step sign never changes)
        let nonneg = self.new_temp(compare_result_type(&step_ty, &CalcTy::Long));
        self.emit(CalcInst::Compare {
            coercion: calcvba_bundle::ComparisonCoercion::Strict,
            dst: CalcPlace::Temp(nonneg),
            op: CmpOp::Ge,
            lhs: CalcOperand::temp(step_t),
            rhs: CalcOperand::Const(CalcConst::I32(0)),
            mode: calcvba_bundle::StringCompareMode::Binary,
        });

        let head = self.reserve();
        let asc = self.reserve();
        let desc = self.reserve();
        let test = self.reserve();
        let body_blk = self.reserve();
        let step_blk = self.reserve();

        self.finish_to(CalcTerminator::Jump(head), head);
        // head: branch on step sign to the matching comparison. The compare can be Null
        // (a `Step <Null>`), so coerce to a Boolean for the Branch invariant.
        let nonneg_b = self.truthy_cond(CalcOperand::temp(nonneg));
        self.finish_to(
            CalcTerminator::Branch {
                cond: nonneg_b.clone(),
                then_blk: asc,
                else_blk: desc,
            },
            asc,
        );
        // ascending: counter <= limit
        let cond_t = self.new_temp(compare_result_type(&counter_ty, &end_ty));
        let asc_lhs = self.reload_for_counter(var, &var_op, simple_counter)?;
        self.emit(CalcInst::Compare {
            coercion: calcvba_bundle::ComparisonCoercion::Strict,
            dst: CalcPlace::Temp(cond_t),
            op: CmpOp::Le,
            lhs: asc_lhs,
            rhs: CalcOperand::temp(limit),
            mode: calcvba_bundle::StringCompareMode::Binary,
        });
        self.finish_to(CalcTerminator::Jump(test), desc);
        // descending: counter >= limit (writes the same cond temp)
        let desc_lhs = self.reload_for_counter(var, &var_op, simple_counter)?;
        self.emit(CalcInst::Compare {
            coercion: calcvba_bundle::ComparisonCoercion::Strict,
            dst: CalcPlace::Temp(cond_t),
            op: CmpOp::Ge,
            lhs: desc_lhs,
            rhs: CalcOperand::temp(limit),
            mode: calcvba_bundle::StringCompareMode::Binary,
        });
        self.finish_to(CalcTerminator::Jump(test), test);
        // test: continue into the body or exit. The counter compare can be Null (a Null
        // For bound), so coerce to a Boolean for the Branch invariant (matches vm2's
        // is_truthy loop-exit).
        let cond_b = self.truthy_cond(CalcOperand::temp(cond_t));
        self.finish_to(
            CalcTerminator::Branch {
                cond: cond_b,
                then_blk: body_blk,
                else_blk: after,
            },
            body_blk,
        );
        self.loops.push(LoopCtx {
            is_for: true,
            brk: after,
        });
        self.lower_block(body)?;
        self.loops.pop();
        self.finish_to(CalcTerminator::Jump(step_blk), step_blk);
        // step: counter = counter + step. A fixed-integer counter uses Checked so
        // passing the type max raises Overflow (6); a Variant/float counter widens.
        // Belongs to the For statement, so restore its pad after the body.
        self.cur_fault = for_pad;
        if let Some(ran) = ran {
            let go = self.reserve();
            let cond = self.truthy_cond(CalcOperand::temp(ran));
            self.finish_to(
                CalcTerminator::Branch {
                    cond,
                    then_blk: go,
                    else_blk: after,
                },
                go,
            );
        }
        let step_lhs = self.reload_for_counter(var, &var_op, simple_counter)?;
        // A floating counter's sum is compared with the limit before it is rounded.
        let beyond = self.floating_next(
            &step_lhs,
            &counter_ty,
            &widest_ty,
            [
                (CalcOperand::temp(step_t), step_ty.clone()),
                (CalcOperand::temp(limit), end_ty),
            ],
        );
        if let Some(to) = float_target(&counter_ty) {
            let next = match &var_place {
                Some(place) => *place,
                None => CalcPlace::Temp(self.new_temp(counter_ty.clone())),
            };
            self.emit_sum(next, to, (step_lhs, &counter_ty), (step_t, &step_ty));
            if var_place.is_none() {
                self.store_to_place(var, CalcOperand::Use(next))?;
            }
            return self.finish_next(beyond, nonneg_b, cond_t, [head, test, after]);
        }
        match &var_place {
            Some(place) => self.emit(CalcInst::Arith {
                dst: *place,
                op: ArithOp::Add,
                lhs: step_lhs,
                rhs: CalcOperand::temp(step_t),
                mode: step_mode,
            }),
            None => {
                let next = self.new_temp(counter_ty.clone());
                self.emit(CalcInst::Arith {
                    dst: CalcPlace::Temp(next),
                    op: ArithOp::Add,
                    lhs: step_lhs,
                    rhs: CalcOperand::temp(step_t),
                    mode: step_mode,
                });
                self.store_to_place(var, CalcOperand::temp(next))?;
            }
        }
        self.finish_next(beyond, nonneg_b, cond_t, [head, test, after])
    }

    /// End a `Next`: test the counter again, or `beyond` ([`Self::floating_next`]) instead.
    fn finish_next(
        &mut self,
        beyond: Option<CalcOperand>,
        nonneg_b: CalcOperand,
        cond_t: TempId,
        [head, test, after]: [BlockId; 3],
    ) -> Result<()> {
        if let Some(beyond) = beyond {
            let up = self.reserve();
            let down = self.reserve();
            self.finish_to(
                CalcTerminator::Branch {
                    cond: nonneg_b,
                    then_blk: up,
                    else_blk: down,
                },
                up,
            );
            for (op, next) in [(CmpOp::Le, down), (CmpOp::Ge, after)] {
                self.emit(CalcInst::Compare {
                    coercion: calcvba_bundle::ComparisonCoercion::Strict,
                    dst: CalcPlace::Temp(cond_t),
                    op,
                    lhs: beyond.clone(),
                    rhs: CalcOperand::Const(CalcConst::I16(0)),
                    mode: calcvba_bundle::StringCompareMode::Binary,
                });
                self.finish_to(CalcTerminator::Jump(test), next);
            }
            return Ok(());
        }
        self.finish_to(CalcTerminator::Jump(head), after);
        Ok(())
    }

    /// The counter's current value for a `For` test or increment: the place itself when it is
    /// a local or global, else a fresh read of the compound place (the body may have changed it).
    fn reload_for_counter(
        &mut self,
        var: &coreir::CorePlace,
        var_op: &CalcOperand,
        simple: bool,
    ) -> Result<CalcOperand> {
        if simple {
            Ok(var_op.clone())
        } else {
            Ok(self.lower_place_load(var)?.0)
        }
    }

    /// A `For` limit or step bound for a `Variant` counter, checked as a number: a String
    /// is converted to a Double, and a Variant is converted into a scratch Double so a Null
    /// (94) or non-numeric value (13) raises. Other counters were coerced by the binder.
    fn checked_for_bound(
        &mut self,
        counter_ty: &CalcTy,
        bound: CalcOperand,
        bound_ty: &mut CalcTy,
    ) -> CalcOperand {
        if !counter_ty.is_variant()
            || !matches!(
                bound_ty,
                CalcTy::Str | CalcTy::FixedStr(_) | CalcTy::Variant
            )
        {
            return bound;
        }
        let number = self.new_temp(CalcTy::Double);
        self.emit(CalcInst::Coerce {
            dst: CalcPlace::Temp(number),
            src: bound.clone(),
            target: CalcCoerceTarget::Numeric(calcvba_bundle::NumericCoerceTarget::Double),
        });
        if bound_ty.is_variant() {
            return bound;
        }
        *bound_ty = CalcTy::Double;
        CalcOperand::temp(number)
    }

    fn lower_select(
        &mut self,
        selector: &CoreValue,
        cases: &[coreir::CoreCaseBlock],
        case_else: &[CoreStmt],
        compare_mode: calcvba_bundle::StringCompareMode,
        end: BlockId,
    ) -> Result<()> {
        // The selector and every case's clause comparisons belong to the Select
        // statement (fault to its pad); the case bodies have their own pads.
        let select_pad = self.cur_fault;
        self.run_early_calls(None, selector)?;
        let (sel, sel_ty) = self.lower_compared(selector, true)?;
        // Evaluate the selector once into a temp so each case can compare against it.
        let sel_t = self.new_temp(sel_ty.clone());
        self.emit(CalcInst::Assign {
            dst: CalcPlace::Temp(sel_t),
            value: sel,
        });
        let sel_op = CalcOperand::temp(sel_t);

        for block in cases {
            self.cur_fault = select_pad;
            // The clauses of a Case are tried in order and stop at the first match, so a
            // later clause's expression is not evaluated. Each clause result can be Null
            // (a Null selector), so coerce it to a Boolean for the Branch invariant (a
            // Null match is then falsy, moving on to the next clause / case / Case Else).
            let body_blk = self.reserve();
            let next_blk = self.reserve();
            if block.clauses.is_empty() {
                self.finish_to(CalcTerminator::Jump(next_blk), body_blk);
            }
            for (i, clause) in block.clauses.iter().enumerate() {
                self.cur_fault = select_pad;
                let matched = self.lower_case_clause(&sel_op, &sel_ty, clause, compare_mode)?;
                let matched = self.truthy_cond(matched);
                let last = i + 1 == block.clauses.len();
                let else_blk = if last { next_blk } else { self.reserve() };
                self.finish_to(
                    CalcTerminator::Branch {
                        cond: matched,
                        then_blk: body_blk,
                        else_blk,
                    },
                    if last { body_blk } else { else_blk },
                );
            }
            self.lower_block(&block.body)?;
            self.finish_to(CalcTerminator::Jump(end), next_blk);
        }
        self.cur_fault = select_pad;
        self.lower_block(case_else)?;
        self.finish_to(CalcTerminator::Jump(end), end);
        Ok(())
    }

    /// `On <selector> GoTo/GoSub L1, L2, …` — a 1-based computed branch lowered to a
    /// chain of equality `Branch`es (the Select-Case shape; no new terminator). The
    /// selector is evaluated once (coerced to `Long`, as VBA rounds it); `targets[k-1]`
    /// is taken when `selector == k`; `0`/out-of-range falls through to `end`, while a
    /// negative selector raises error 5. For `GoSub`, a taken target returns to `end`
    /// (the statement after `On … GoSub`).
    fn lower_computed_goto(
        &mut self,
        selector: &CoreValue,
        targets: &[CoreLabelId],
        is_gosub: bool,
        end: BlockId,
    ) -> Result<()> {
        let pad = self.cur_fault;
        let (sel_raw, _) = self.lower_whole_value(selector)?;
        // Evaluate once into a temp, coerced to Long (VBA rounds the selector; a
        // non-numeric selector faults to this statement's pad — error 13).
        // The selector is an Integer, so 40000 overflows (6); a negative one or one
        // above 255 is error 5, and 0 or past the list falls through.
        let sel_t = self.new_temp(CalcTy::Integer);
        self.emit(CalcInst::Coerce {
            dst: CalcPlace::Temp(sel_t),
            src: sel_raw,
            target: CalcCoerceTarget::Numeric(calcvba_bundle::NumericCoerceTarget::Integer),
        });
        let sel_op = CalcOperand::temp(sel_t);

        let neg_t = self.new_temp(CalcTy::Bool);
        self.emit(CalcInst::Compare {
            coercion: calcvba_bundle::ComparisonCoercion::Strict,
            dst: CalcPlace::Temp(neg_t),
            op: CmpOp::Lt,
            lhs: sel_op.clone(),
            rhs: CalcOperand::Const(CalcConst::I32(0)),
            mode: calcvba_bundle::StringCompareMode::Binary,
        });
        let negative = self.truthy_cond(CalcOperand::temp(neg_t));
        let raise_negative = self.reserve();
        let high_check = self.reserve();
        let first_selector_check = self.reserve();
        self.finish_to(
            CalcTerminator::Branch {
                cond: negative,
                then_blk: raise_negative,
                else_blk: high_check,
            },
            high_check,
        );
        let high_t = self.new_temp(CalcTy::Bool);
        self.emit(CalcInst::Compare {
            coercion: calcvba_bundle::ComparisonCoercion::Strict,
            dst: CalcPlace::Temp(high_t),
            op: CmpOp::Gt,
            lhs: sel_op.clone(),
            rhs: CalcOperand::Const(CalcConst::I32(255)),
            mode: calcvba_bundle::StringCompareMode::Binary,
        });
        let too_high = self.truthy_cond(CalcOperand::temp(high_t));
        self.finish_to(
            CalcTerminator::Branch {
                cond: too_high,
                then_blk: raise_negative,
                else_blk: first_selector_check,
            },
            raise_negative,
        );
        self.finish_to(
            CalcTerminator::Raise {
                number: CalcOperand::Const(CalcConst::I32(5)),
                source: None,
                description: None,
                help_file: None,
                help_context: None,
                inherit: false,
            },
            first_selector_check,
        );

        for (i, label) in targets.iter().enumerate() {
            self.cur_fault = pad;
            let k = (i + 1) as i32;
            let cmp_t = self.new_temp(CalcTy::Bool);
            self.emit(CalcInst::Compare {
                coercion: calcvba_bundle::ComparisonCoercion::Strict,
                dst: CalcPlace::Temp(cmp_t),
                op: CmpOp::Eq,
                lhs: sel_op.clone(),
                rhs: CalcOperand::Const(CalcConst::I32(k)),
                mode: calcvba_bundle::StringCompareMode::Binary,
            });
            let matched = self.truthy_cond(CalcOperand::temp(cmp_t));
            let target_block = self.label_block(label)?;
            let next_blk = self.reserve();
            if is_gosub {
                let gosub_blk = self.reserve();
                self.finish_to(
                    CalcTerminator::Branch {
                        cond: matched,
                        then_blk: gosub_blk,
                        else_blk: next_blk,
                    },
                    gosub_blk,
                );
                // A taken `GoSub` returns to the statement after `On … GoSub`.
                self.finish_to(
                    CalcTerminator::GoSub {
                        target: target_block,
                        ret: end,
                    },
                    next_blk,
                );
            } else {
                self.finish_to(
                    CalcTerminator::Branch {
                        cond: matched,
                        then_blk: target_block,
                        else_blk: next_blk,
                    },
                    next_blk,
                );
            }
        }
        // No target matched (0 / out-of-range) — fall through to the next statement.
        self.finish_to(CalcTerminator::Jump(end), end);
        Ok(())
    }

    /// The operands of a comparison, `=` or a `Case`. Office converts a declared String when
    /// the other side is declared numeric (`Dim c As String` ... `Case 48 To 57`): against a
    /// Boolean or a Date to that type (Excel: `s = True` with s = "True", and
    /// `s = #1/1/2000#` with s = "1/1/2000", are True), against any other number to Double.
    /// The coercion can fail, so text that is no number is error 13.
    fn compared_operands(
        &mut self,
        mut lhs: CalcOperand,
        lhs_ty: &CalcTy,
        mut rhs: CalcOperand,
        rhs_ty: &CalcTy,
    ) -> (CalcOperand, CalcOperand) {
        let (text, other) = if is_text_ty(lhs_ty) && is_number_ty(rhs_ty) {
            (&mut lhs, rhs_ty)
        } else if is_number_ty(lhs_ty) && is_text_ty(rhs_ty) {
            (&mut rhs, lhs_ty)
        } else {
            return (lhs, rhs);
        };
        let (ty, target) = match other {
            CalcTy::Bool => (CalcTy::Bool, calcvba_bundle::NumericCoerceTarget::Boolean),
            CalcTy::Date => (CalcTy::Date, calcvba_bundle::NumericCoerceTarget::Date),
            _ => (CalcTy::Double, calcvba_bundle::NumericCoerceTarget::Double),
        };
        let converted = self.new_temp(ty);
        self.emit(CalcInst::Coerce {
            dst: CalcPlace::Temp(converted),
            src: text.clone(),
            target: CalcCoerceTarget::Numeric(target),
        });
        *text = CalcOperand::temp(converted);
        (lhs, rhs)
    }

    /// One comparison of a `Case` with the selector, by the rules of the same operator in an
    /// expression.
    fn compare_case(
        &mut self,
        op: CmpOp,
        (sel, sel_ty): (&CalcOperand, &CalcTy),
        (val, val_ty): (CalcOperand, CalcTy),
        mode: calcvba_bundle::StringCompareMode,
    ) -> CalcOperand {
        let (lhs, rhs) = self.compared_operands(sel.clone(), sel_ty, val, &val_ty);
        let matched = self.new_temp(CalcTy::Variant);
        self.emit(CalcInst::Compare {
            coercion: comparison_coercion(sel_ty, &val_ty, false),
            dst: CalcPlace::Temp(matched),
            op,
            lhs,
            rhs,
            mode,
        });
        CalcOperand::temp(matched)
    }

    /// Lower one clause of a `Case` to a single Boolean-ish operand.
    fn lower_case_clause(
        &mut self,
        sel: &CalcOperand,
        sel_ty: &CalcTy,
        clause: &coreir::CaseClause,
        mode: calcvba_bundle::StringCompareMode,
    ) -> Result<CalcOperand> {
        match clause {
            coreir::CaseClause::Value(v) => {
                let val = self.lower_case_value(v, sel_ty)?;
                Ok(self.compare_case(CmpOp::Eq, (sel, sel_ty), val, mode))
            }
            coreir::CaseClause::Range { lo, hi } => {
                let lo = self.lower_case_value(lo, sel_ty)?;
                let ge = self.compare_case(CmpOp::Ge, (sel, sel_ty), lo, mode);
                let hi = self.lower_case_value(hi, sel_ty)?;
                let le = self.compare_case(CmpOp::Le, (sel, sel_ty), hi, mode);
                let both = self.new_temp(CalcTy::Variant);
                self.emit(CalcInst::Logical {
                    dst: CalcPlace::Temp(both),
                    op: LogicalOp::And,
                    lhs: ge,
                    rhs: le,
                });
                Ok(CalcOperand::temp(both))
            }
            coreir::CaseClause::Is { op, value } => {
                let val = self.lower_case_value(value, sel_ty)?;
                let cmp = bin_cmp(*op).ok_or(ElaborateError::Malformed(
                    "Case Is with a non-comparison operator".into(),
                ))?;
                Ok(self.compare_case(cmp, (sel, sel_ty), val, mode))
            }
        }
    }

    fn lower_case_value(
        &mut self,
        value: &CoreValue,
        sel_ty: &CalcTy,
    ) -> Result<(CalcOperand, CalcTy)> {
        self.run_early_calls(None, value)?;
        let (value, ty) = self.lower_compared(value, is_number_ty(sel_ty))?;
        // A Variant takes the type that the selector is declared with: with `Select Case True` a 1 is
        // True, and with an Integer a date is error 6 (Excel 16.0.20729).
        let Some(target) = numeric_target(sel_ty).filter(|_| ty == CalcTy::Variant) else {
            return Ok((value, ty));
        };
        let converted = self.new_temp(sel_ty.clone());
        self.emit(CalcInst::Coerce {
            dst: CalcPlace::Temp(converted),
            src: value,
            target: CalcCoerceTarget::Numeric(target),
        });
        Ok((CalcOperand::temp(converted), sel_ty.clone()))
    }

    /// The break target for `Exit For`/`Exit Do`: the nearest loop of the matching
    /// kind, else the innermost loop (mirrors `linearize`'s rule).
    fn loop_break(&self, want_for: bool) -> Result<BlockId> {
        self.loops
            .iter()
            .rev()
            .find(|l| l.is_for == want_for)
            .or_else(|| self.loops.last())
            .map(|l| l.brk)
            .ok_or(ElaborateError::Malformed("Exit outside any loop".into()))
    }

    // ── Values ───────────────────────────────────────────────────────────────

    /// Lower an expression, emitting its instructions and returning `(operand, type)`.
    /// [`CoreValue::LetValue`]: `IsObject(v)`, then either the late default-member get of `v`
    /// (no arguments) or `v` itself.
    fn lower_let_value(&mut self, inner: &CoreValue) -> Result<(CalcOperand, CalcTy)> {
        let (src, _) = self.lower_value(inner)?;
        let value = self.new_temp(CalcTy::Variant);
        self.emit(CalcInst::Assign {
            dst: CalcPlace::Temp(value),
            value: src,
        });
        let is_object = self.new_temp(CalcTy::Variant);
        self.emit(CalcInst::CallNative {
            dst: Some(CalcPlace::Temp(is_object)),
            callee: CalcNativeCallee::Builtin(calcvba_bundle::NativeImplId::IsObject),
            args: vec![CalcCallArg::Operand(CalcOperand::temp(value))],
        });
        let cond = self.truthy_cond(CalcOperand::temp(is_object));
        let result = self.new_temp(CalcTy::Variant);
        let object_blk = self.reserve();
        let other_blk = self.reserve();
        let done = self.reserve();
        self.finish_to(
            CalcTerminator::Branch {
                cond,
                then_blk: object_blk,
                else_blk: other_blk,
            },
            object_blk,
        );
        self.emit(CalcInst::ComCallLate {
            dst: Some(CalcPlace::Temp(result)),
            recv: CalcOperand::temp(value),
            name: String::new(),
            default_member: true,
            invoke_kind: invoke_kind_from_member_kind(Some(ProjectMemberKind::PropertyGet)),
            args: Vec::new(),
        });
        self.finish_to(CalcTerminator::Jump(done), other_blk);
        self.emit(CalcInst::Assign {
            dst: CalcPlace::Temp(result),
            value: CalcOperand::temp(value),
        });
        self.finish_to(CalcTerminator::Jump(done), done);
        Ok((CalcOperand::temp(result), CalcTy::Variant))
    }

    fn lower_value(&mut self, value: &CoreValue) -> Result<(CalcOperand, CalcTy)> {
        if !self.ready.is_empty()
            && let Some(ready) = self.ready.get(&std::ptr::from_ref(value))
        {
            return Ok(ready.clone());
        }
        match value {
            CoreValue::Real { ty, .. } => self.lower_real(value, None, *ty, false),
            CoreValue::Const(c) => Ok((CalcOperand::Const(lower_const(c)), const_type(c))),
            CoreValue::Load(place) => self.lower_place_load(place),
            CoreValue::Unary { op, expr, num } => self.lower_unary(*op, expr, *num),
            CoreValue::Binary {
                op,
                lhs,
                rhs,
                mode,
                num,
            } => self.lower_binary(*op, lhs, rhs, *mode, *num),
            CoreValue::Coerce { value, to } => self.lower_coerce(value, to),
            CoreValue::LetValue(inner) => self.lower_let_value(inner),
            CoreValue::Call { callee, args } => self.lower_call(callee, args),
            CoreValue::WithTemp(id) => {
                let held = self.with_receivers.get(id).cloned().ok_or_else(|| {
                    ElaborateError::Malformed(format!("unbound With receiver temp {id}"))
                })?;
                match held {
                    WithReceiver::Temp(t) => {
                        let ty = self.temps.get(t.0).cloned().unwrap_or(CalcTy::Variant);
                        Ok((CalcOperand::temp(t), ty))
                    }
                    WithReceiver::Record(place) => self.lower_place_load(&place),
                }
            }
            CoreValue::Ptr { kind, operand } => {
                let (base, path) = match operand {
                    coreir::CorePtrOperand::Place(place) => self.lower_addr_place(place)?,
                    coreir::CorePtrOperand::Value(value) => {
                        // An r-value lives in a statement temporary of its own type, as
                        // VBA passes one to `VarPtr(ByRef Ptr As Any)`.
                        let (src, ty) = self.lower_value(value)?;
                        let held = self.new_temp(ty);
                        self.emit(CalcInst::Assign {
                            dst: CalcPlace::Temp(held),
                            value: src,
                        });
                        (CalcAddrBase::Place(CalcPlace::Temp(held)), Vec::new())
                    }
                };
                let ty = self.long_ptr_ty();
                let t = self.new_temp(ty.clone());
                self.emit(CalcInst::AddrOf {
                    dst: CalcPlace::Temp(t),
                    kind: *kind,
                    base,
                    path,
                });
                // VarPtr/StrPtr/ObjPtr yield a pointer-width integer.
                Ok((CalcOperand::temp(t), ty))
            }
            CoreValue::ErrField(field) => {
                let ty = match field {
                    ErrField::Number | ErrField::HelpContext | ErrField::LastDllError => {
                        CalcTy::Long
                    }
                    ErrField::Description | ErrField::Source | ErrField::HelpFile => CalcTy::Str,
                };
                let t = self.new_temp(ty.clone());
                self.emit(CalcInst::ErrFieldGet {
                    dst: CalcPlace::Temp(t),
                    field: *field,
                });
                Ok((CalcOperand::temp(t), ty))
            }
            CoreValue::Erl => {
                let t = self.new_temp(CalcTy::Long);
                self.emit(CalcInst::ErlGet {
                    dst: CalcPlace::Temp(t),
                });
                Ok((CalcOperand::temp(t), CalcTy::Long))
            }
            CoreValue::AddressOf(proc) => {
                let t = self.new_temp(CalcTy::ProcRef);
                self.emit(CalcInst::LoadProcRef {
                    dst: CalcPlace::Temp(t),
                    proc: FuncId(proc.0),
                });
                Ok((CalcOperand::temp(t), CalcTy::ProcRef))
            }
            // `New <Class>` — a fresh instance of a project class; its value is a typed
            // object reference (the binder's `New`s on the active project carry a
            // resolved `ClassId`). `Class_Initialize` runs at construction (fallible).
            CoreValue::New(class) => {
                let class = ClassId(class.0);
                let ty = CalcTy::Object(ObjClass::Class(class));
                let t = self.new_temp(ty.clone());
                self.emit(CalcInst::NewObject {
                    dst: CalcPlace::Temp(t),
                    class,
                });
                Ok((CalcOperand::temp(t), ty))
            }
            // `New <referenced class>` — an instance of a class in another bundle. Its
            // class table is unavailable here, so the receiver is an untyped reference
            // (dispatched late / cross-bundle).
            CoreValue::NewExtern { import } => {
                let ty = CalcTy::Object(ObjClass::Untyped);
                let t = self.new_temp(ty.clone());
                self.emit(CalcInst::NewExtern {
                    dst: CalcPlace::Temp(t),
                    import: ImportId(*import),
                });
                Ok((CalcOperand::temp(t), ty))
            }
            CoreValue::TypeOfIs { object, type_name } => {
                let (obj, _) = self.lower_value(object)?;
                let t = self.new_temp(CalcTy::Bool);
                self.emit(CalcInst::TypeOfIs {
                    dst: CalcPlace::Temp(t),
                    object: obj,
                    type_name: type_name.clone(),
                });
                Ok((CalcOperand::temp(t), CalcTy::Bool))
            }
            CoreValue::ArrayLiteral {
                elems,
                lower_bound,
                aliases,
            } => {
                let (op, writebacks) = self.lower_array_literal(elems, *lower_bound, aliases)?;
                if !writebacks.is_empty() {
                    return Err(ElaborateError::Malformed(
                        "ParamArray compound alias escaped its call boundary".into(),
                    ));
                }
                // `Array(…)` yields a dynamic Variant array based at `Option Base`.
                Ok((
                    op,
                    CalcTy::Array(Box::new(CalcTy::Variant), ArrayShape::Dynamic),
                ))
            }
            CoreValue::Bound {
                which,
                array,
                dimension,
            } => {
                // The bounds of a UDT field's or a class's own array are read where it is.
                let reference = match array.as_ref() {
                    CoreValue::Load(place)
                        if !real::place_has_call(place)
                            && !dimension
                                .as_ref()
                                .is_some_and(|value| real::has_call(value)) =>
                    {
                        self.array_reference(place, true, true)?
                    }
                    _ => None,
                };
                let arr = match reference {
                    Some(reference) => CalcOperand::Use(reference),
                    None => self.lower_value(array)?.0,
                };
                let dim = match dimension {
                    Some(d) => Some(self.lower_value(d)?.0),
                    None => None,
                };
                let t = self.new_temp(CalcTy::Long);
                self.emit(CalcInst::Bound {
                    dst: CalcPlace::Temp(t),
                    which: *which,
                    array: arr,
                    dimension: dim,
                });
                if let Some(reference) = reference {
                    self.emit(CalcInst::ReleaseRef { src: reference });
                }
                Ok((CalcOperand::temp(t), CalcTy::Long))
            }
            CoreValue::Index { array, indices } => {
                let indices = self.lower_indices(indices)?;
                let (array, ty) = self.lower_value(array)?;
                let ty = match ty {
                    CalcTy::Array(element, _) => *element,
                    _ => CalcTy::Variant,
                };
                let temp = self.new_temp(ty.clone());
                self.emit(CalcInst::ArrayGet {
                    dst: CalcPlace::Temp(temp),
                    array,
                    indices,
                });
                Ok((CalcOperand::temp(temp), ty))
            }
            CoreValue::RecordFieldOf { record, index } => {
                let (rec, receiver_ty) = self.lower_value(record)?;
                let ty = self.record_field_result_ty(&receiver_ty, *index, false);
                let t = self.new_temp(ty.clone());
                self.emit(CalcInst::RecordGet {
                    dst: CalcPlace::Temp(t),
                    record: rec,
                    index: *index,
                });
                Ok((CalcOperand::temp(t), ty))
            }
            CoreValue::NewRecord { fields } => Ok(self.lower_new_record_value(fields, None)),
            // A `VB_PredeclaredId` class → its lazily-created global singleton instance.
            CoreValue::Predeclared { class } => {
                let class = ClassId(class.0);
                let ty = CalcTy::Object(ObjClass::Class(class));
                let t = self.new_temp(ty.clone());
                self.emit(CalcInst::Predeclared {
                    dst: CalcPlace::Temp(t),
                    class,
                });
                Ok((CalcOperand::temp(t), ty))
            }
            CoreValue::PredeclaredExtern { import } => {
                let ty = CalcTy::Object(ObjClass::Untyped);
                let t = self.new_temp(ty.clone());
                self.emit(CalcInst::PredeclaredExtern {
                    dst: CalcPlace::Temp(t),
                    import: ImportId(*import),
                });
                Ok((CalcOperand::temp(t), ty))
            }
        }
    }

    fn lower_unary(
        &mut self,
        op: CoreUnOp,
        expr: &CoreValue,
        num: NumericMode,
    ) -> Result<(CalcOperand, CalcTy)> {
        let (src, src_ty) = self.lower_value(expr)?;
        let ty = match op {
            CoreUnOp::Negate => numeric_result_type(num),
            CoreUnOp::Not => not_result_type(&src_ty),
        };
        let t = self.new_temp(ty.clone());
        let inst = match op {
            CoreUnOp::Negate => CalcInst::Neg {
                dst: CalcPlace::Temp(t),
                src,
                mode: num,
            },
            // `Not` is logical on a Boolean (→ Boolean) and bitwise otherwise: a
            // non-integer operand is coerced to an integer, so the result is `Long`
            // (matching the binder), never the operand's own type — and `Variant` stays
            // `Variant` (a `Not Null` is `Null`).
            CoreUnOp::Not => CalcInst::Not {
                dst: CalcPlace::Temp(t),
                src,
            },
        };
        self.emit(inst);
        Ok((CalcOperand::temp(t), ty))
    }

    fn lower_binary(
        &mut self,
        op: CoreBinOp,
        lhs: &CoreValue,
        rhs: &CoreValue,
        mode: calcvba_bundle::StringCompareMode,
        num: NumericMode,
    ) -> Result<(CalcOperand, CalcTy)> {
        let [(mut l, l_ty), (mut r, r_ty)] = if op == CoreBinOp::Pow || bin_cmp(op).is_some() {
            let Some(pair) = self.lower_waiting_pair(op, lhs, rhs)? else {
                return Ok(self.too_deep(false));
            };
            pair
        } else {
            self.lower_operand_pair(lhs, rhs)?
        };
        let floating = is_floating_ty(&l_ty) && is_floating_ty(&r_ty);
        if self.waiting + 2 > calcvba_bundle::REAL_DEPTH
            && (op == CoreBinOp::Pow || (bin_cmp(op).is_some() && floating))
        {
            return Ok(self.too_deep(true));
        }
        let ty = match op {
            CoreBinOp::Add
            | CoreBinOp::Sub
            | CoreBinOp::Mul
            | CoreBinOp::IntDiv
            | CoreBinOp::Mod => numeric_result_type(num),
            // A Variant operand can make the quotient a Single, a Decimal or Null.
            CoreBinOp::Div if l_ty.is_variant() || r_ty.is_variant() => CalcTy::Variant,
            CoreBinOp::Div | CoreBinOp::Pow => CalcTy::Double,
            CoreBinOp::Concat => CalcTy::Str,
            CoreBinOp::Eq
            | CoreBinOp::Ne
            | CoreBinOp::Lt
            | CoreBinOp::Le
            | CoreBinOp::Gt
            | CoreBinOp::Ge => compare_result_type(&l_ty, &r_ty),
            CoreBinOp::And | CoreBinOp::Or | CoreBinOp::Xor | CoreBinOp::Eqv | CoreBinOp::Imp => {
                logical_result_type(&l_ty, &r_ty)
            }
            CoreBinOp::Is => CalcTy::Bool,
            CoreBinOp::Like => CalcTy::Variant,
        };
        let t = self.new_temp(ty.clone());
        let dst = CalcPlace::Temp(t);

        match op {
            CoreBinOp::Add
            | CoreBinOp::Sub
            | CoreBinOp::Mul
            | CoreBinOp::IntDiv
            | CoreBinOp::Mod => {
                let aop = arith_op(op).expect("arith op");
                self.emit(CalcInst::Arith {
                    dst,
                    op: aop,
                    lhs: l,
                    rhs: r,
                    mode: num,
                });
            }
            CoreBinOp::Div => {
                self.emit(CalcInst::Div {
                    dst,
                    lhs: l,
                    rhs: r,
                });
            }
            CoreBinOp::Pow => {
                self.emit(CalcInst::Pow {
                    dst,
                    lhs: l,
                    rhs: r,
                });
            }
            CoreBinOp::Concat => {
                self.emit(CalcInst::Concat {
                    dst,
                    lhs: l,
                    rhs: r,
                });
            }
            CoreBinOp::Eq
            | CoreBinOp::Ne
            | CoreBinOp::Lt
            | CoreBinOp::Le
            | CoreBinOp::Gt
            | CoreBinOp::Ge => {
                (l, r) = self.compared_operands(l, &l_ty, r, &r_ty);
                let cop = bin_cmp(op).expect("cmp op");
                // A UDT or class field declared numeric loads as a Variant, but two of them
                // compare as numbers do (two Doubles holding a NaN raise Overflow), where two
                // Variants holding a NaN are equal (arith::compare_declared).
                let declared_numbers = self.is_declared_number(lhs) && self.is_declared_number(rhs);
                self.emit(CalcInst::Compare {
                    coercion: comparison_coercion(&l_ty, &r_ty, declared_numbers),
                    dst,
                    op: cop,
                    lhs: l,
                    rhs: r,
                    mode,
                });
            }
            CoreBinOp::And | CoreBinOp::Or | CoreBinOp::Xor | CoreBinOp::Eqv | CoreBinOp::Imp => {
                let lop = logical_op(op).expect("logical op");
                self.emit(CalcInst::Logical {
                    dst,
                    op: lop,
                    lhs: l,
                    rhs: r,
                });
            }
            CoreBinOp::Is => {
                self.emit(CalcInst::CompareObjectIs {
                    dst,
                    lhs: l,
                    rhs: r,
                });
            }
            CoreBinOp::Like => {
                // vm2 routes `a Like b` to the bespoke native `Like` builtin with a trailing
                // compare-mode flag (Text=1, Binary=0); mirror that so vm3 runs it through
                // the same `calcvba_lib` body as every other native builtin.
                let mode_flag = match mode {
                    calcvba_bundle::StringCompareMode::Text => 1,
                    calcvba_bundle::StringCompareMode::Binary => 0,
                };
                self.emit(CalcInst::CallNative {
                    dst: Some(dst),
                    callee: CalcNativeCallee::Builtin(calcvba_bundle::NativeImplId::Like),
                    args: vec![
                        CalcCallArg::Operand(l),
                        CalcCallArg::Operand(r),
                        CalcCallArg::Const(mode_flag),
                    ],
                });
            }
        };
        Ok((CalcOperand::temp(t), ty))
    }

    /// A `ReDim` bound as a Long operand. A Variant-carried bound (a record field read,
    /// `ReDim .items(.count)`) is converted as VBA converts a subscript.
    fn lower_array_bound(&mut self, value: &CoreValue) -> Result<CalcOperand> {
        self.run_early_calls(None, value)?;
        let (operand, ty) = self.lower_value_to(value, NumericCoerceTarget::Long)?;
        if matches!(
            ty,
            CalcTy::Long | CalcTy::Integer | CalcTy::Byte | CalcTy::Bool
        ) {
            return Ok(operand);
        }
        let t = self.new_temp(CalcTy::Long);
        self.emit(CalcInst::Coerce {
            dst: CalcPlace::Temp(t),
            src: operand,
            target: crate::value::CalcCoerceTarget::Numeric(
                calcvba_bundle::NumericCoerceTarget::Long,
            ),
        });
        Ok(CalcOperand::temp(t))
    }

    fn lower_coerce(
        &mut self,
        value: &CoreValue,
        to: &coreir::CoerceTarget,
    ) -> Result<(CalcOperand, CalcTy)> {
        use crate::value::CalcCoerceTarget;
        if let (CoreValue::Real { .. }, coreir::CoerceTarget::Numeric(to)) = (value, to) {
            return self.lower_real(value, None, *to, false);
        }
        let (src, _) = self.lower_value(value)?;
        let (target, ty) = match to {
            coreir::CoerceTarget::Numeric(n) => {
                (CalcCoerceTarget::Numeric(*n), numeric_coerce_type(*n))
            }
            coreir::CoerceTarget::String => (CalcCoerceTarget::Str, CalcTy::Str),
            coreir::CoerceTarget::FixedString(len) => (
                CalcCoerceTarget::FixedStr(*len as u32),
                CalcTy::FixedStr(*len as u32),
            ),
            // An implicit Variant widening keeps the value; CalcVBA IR models it as the
            // identity-typed ImplicitVariant coercion.
            coreir::CoerceTarget::ImplicitVariant(_) => {
                (CalcCoerceTarget::ImplicitVariant, CalcTy::Variant)
            }
        };
        let t = self.new_temp(ty.clone());
        self.emit(CalcInst::Coerce {
            dst: CalcPlace::Temp(t),
            src,
            target,
        });
        Ok((CalcOperand::temp(t), ty))
    }

    /// Lower a call as an expression: emit it with a fresh result temp and return that
    /// temp. Project procedures and Declare UDT returns preserve their declared
    /// types; other external and dynamic results use Variant carriers.
    fn lower_call(
        &mut self,
        callee: &coreir::CoreCallee,
        args: &[CoreArg],
    ) -> Result<(CalcOperand, CalcTy)> {
        let ty = match callee {
            coreir::CoreCallee::LateDispatch {
                return_type: Some(ty),
                ..
            } => lower_declared_var_type_with_longptr_width(ty, self.resolver, self.long_ptr_width),
            coreir::CoreCallee::VbaProc { proc } => self
                .proc_return_types
                .get(proc.0)
                .and_then(Clone::clone)
                .unwrap_or(CalcTy::Variant),
            coreir::CoreCallee::Declare { descriptor_id, .. } => self
                .external_calls
                .iter()
                .find(|d| d.descriptor_id == *descriptor_id)
                .and_then(|d| d.return_record_name.as_ref())
                .and_then(|name| {
                    self.record_ids
                        .iter()
                        .find(|(candidate, _)| candidate.eq_ignore_ascii_case(name))
                })
                .map(|(_, id)| CalcTy::Record(*id))
                .unwrap_or(CalcTy::Variant),
            _ => CalcTy::Variant,
        };
        let t = self.new_temp(ty.clone());
        self.lower_call_into(Some(CalcPlace::Temp(t)), callee, args)?;
        Ok((CalcOperand::temp(t), ty))
    }

    /// Emit a call writing its result to `dst` (`None` in statement position, so a
    /// `Sub` / discarded result allocates no temp).
    fn lower_call_into(
        &mut self,
        dst: Option<CalcPlace>,
        callee: &coreir::CoreCallee,
        args: &[CoreArg],
    ) -> Result<()> {
        match callee {
            coreir::CoreCallee::VbaProc { proc } => {
                let (args, writebacks) = self.lower_proc_args_to(args, Some(proc.0))?;
                self.emit(CalcInst::CallProc {
                    dst,
                    proc: FuncId(proc.0),
                    args,
                });
                self.emit_arg_writebacks(writebacks)?;
            }
            coreir::CoreCallee::Native(id) => {
                let (args, writebacks) = self.lower_call_args(args)?;
                self.emit(CalcInst::CallNative {
                    dst,
                    callee: CalcNativeCallee::Builtin(*id),
                    args,
                });
                self.emit_arg_writebacks(writebacks)?;
            }
            coreir::CoreCallee::Declare { descriptor_id } => {
                let (args, arg_writebacks) = self.lower_call_args(args)?;
                self.emit(CalcInst::CallNative {
                    dst,
                    callee: CalcNativeCallee::Declare {
                        descriptor_id: *descriptor_id,
                    },
                    args,
                });
                self.emit_arg_writebacks(arg_writebacks)?;
            }
            coreir::CoreCallee::ExternProc { import } => {
                let (args, writebacks) = self.lower_proc_args(args)?;
                self.emit(CalcInst::CallExtern {
                    dst,
                    import: ImportId(*import),
                    args,
                });
                self.emit_arg_writebacks(writebacks)?;
            }
            coreir::CoreCallee::DynamicByName => {
                // args = [object, name, calltype, forwarded args…].
                let [obj, name, calltype, rest @ ..] = args else {
                    return Err(ElaborateError::Malformed(
                        "CallByName needs object, name, and calltype operands".into(),
                    ));
                };
                let object = self.lower_arg_value(obj)?;
                let name = self.lower_arg_value(name)?;
                let calltype = self.lower_arg_value(calltype)?;
                let (args, writebacks) = self.lower_call_args(rest)?;
                self.emit(CalcInst::CallByName {
                    dst,
                    object,
                    name,
                    calltype,
                    args,
                });
                self.emit_arg_writebacks(writebacks)?;
            }
            // Early-bound, descriptor-typed COM dispatch: intern the resolved member
            // into the typed interface table and name it by a stable `ComMethodRef`.
            coreir::CoreCallee::EarlyCom {
                kind,
                interface_name,
                member,
                ..
            } => {
                let (recv, args, writebacks) =
                    self.lower_com_receiver_and_args(args, Some(member))?;
                let method = self.com.intern(interface_name, member);
                self.emit(CalcInst::ComCallEarly {
                    dst,
                    method,
                    invoke_kind: invoke_kind_from_member_kind(*kind),
                    recv,
                    args,
                });
                self.emit_arg_writebacks(writebacks)?;
            }
            // Late-bound, by-name COM dispatch (the one dynamic COM path) — Variant args.
            coreir::CoreCallee::LateDispatch {
                name,
                kind,
                default_member,
                ..
            } => {
                let (recv, args, writebacks) = if self.is_project_method(callee, args) {
                    // The arguments from the last to the first, then the object.
                    let (method_args, writebacks) = self.lower_call_args_to(
                        &args[1..],
                        Some(self.callee_params(callee, args).unwrap_or(&[])),
                    )?;
                    (self.lower_arg_value(&args[0])?, method_args, writebacks)
                } else {
                    self.lower_com_receiver_and_args(args, None)?
                };
                self.emit(CalcInst::ComCallLate {
                    dst,
                    recv,
                    name: name.clone(),
                    default_member: *default_member,
                    invoke_kind: invoke_kind_from_member_kind(*kind),
                    args,
                });
                self.emit_arg_writebacks(writebacks)?;
            }
        }
        Ok(())
    }

    /// Split a COM call's argument list into its receiver (`args[0]`, the typed
    /// interface pointer) and the lowered method arguments (`args[1..]`), plus the copy-out
    /// write-backs for any compound `ByRef` method argument. The binder always emits the
    /// receiver as the first argument of an `EarlyCom`/`LateDispatch`.
    fn lower_com_receiver_and_args(
        &mut self,
        args: &[CoreArg],
        member: Option<&calcvba_com::TypeLibMemberMetadata>,
    ) -> Result<(CalcOperand, Vec<CalcCallArg>, Vec<ArgWriteback>)> {
        let (recv_arg, rest) = args.split_first().ok_or_else(|| {
            ElaborateError::Malformed("COM dispatch requires a receiver argument".into())
        })?;
        let indices = member.map(calcvba_com::typed_slots::plan::visible_indices);
        let named_typed_call = member
            .zip(indices.as_ref())
            .filter(|_| rest.iter().any(|arg| matches!(arg, CoreArg::Named { .. })));
        let mut recv = self.lower_arg_value(recv_arg)?;
        if named_typed_call.is_some() {
            self.capture_com_operand(&mut recv);
        }
        let mut method_args = Vec::with_capacity(rest.len());
        let mut occupied = named_typed_call.map(|(_, indices)| vec![false; indices.len()]);
        let mut writebacks = Vec::new();
        for (source_position, arg) in rest.iter().enumerate() {
            let position = if let (Some((member, indices)), CoreArg::Named { name, .. }) =
                (named_typed_call, arg)
            {
                indices
                    .iter()
                    .position(|&i| {
                        member
                            .parameter_names
                            .get(i)
                            .is_some_and(|p| p.eq_ignore_ascii_case(name))
                    })
                    .ok_or_else(|| {
                        ElaborateError::Malformed(format!("unknown COM argument {name}"))
                    })?
            } else {
                source_position
            };
            let (mut lowered, pending) = self.lower_call_args(std::slice::from_ref(arg))?;
            let mut arg = lowered
                .pop()
                .expect("one source argument lowers to one argument");
            if named_typed_call.is_some() {
                arg = match arg {
                    CalcCallArg::Named {
                        by_ref: Some(place),
                        ..
                    } => CalcCallArg::ByRef(place),
                    CalcCallArg::Named {
                        value,
                        by_ref: None,
                        ..
                    } => CalcCallArg::Operand(value),
                    arg => arg,
                };
            }
            let variant = member
                .zip(indices.as_ref())
                .and_then(|(member, indices)| member.parameter_types.get(*indices.get(position)?))
                == Some(&calcvba_com::TypeLibParamType::Variant);
            if (variant || named_typed_call.is_some())
                && let CalcCallArg::Operand(value) = &mut arg
            {
                // Capture each ByVal before evaluating later arguments. Assignment
                // boxing retains object identity without reading a default member;
                // ByRef places continue to alias their original storage.
                self.capture_com_operand(value);
            }
            if let Some(slots) = &mut occupied {
                let slot = slots.get_mut(position).ok_or_else(|| {
                    ElaborateError::Malformed("COM argument position is out of bounds".into())
                })?;
                if std::mem::replace(slot, true) {
                    // This argument has run, but it does not participate in the call.
                    writebacks.extend(
                        pending
                            .into_iter()
                            .filter(|wb| matches!(wb, ArgWriteback::Release(_))),
                    );
                    continue;
                }
                method_args
                    .resize_with(method_args.len().max(position + 1), || CalcCallArg::Omitted);
                method_args[position] = arg;
            } else {
                method_args.push(arg);
            }
            writebacks.extend(pending);
        }
        Ok((recv, method_args, writebacks))
    }

    fn capture_com_operand(&mut self, value: &mut CalcOperand) {
        let temp = CalcPlace::Temp(self.new_temp(CalcTy::Variant));
        self.emit(CalcInst::Assign {
            dst: temp,
            value: value.clone(),
        });
        *value = CalcOperand::Use(temp);
    }

    /// Resolve a `ByRef` argument place into an addressable `OxPlace`.
    ///
    /// A simple base (local/global) aliases directly — no copy. A COMPOUND place
    /// (`Field`/`Index`/`RecordField`/`WithEvents`) has no directly addressable slot, so
    /// mirror vm2's linearize: copy the place's current value into a fresh temp, alias the
    /// temp ByRef, and record a write-back that stores the (possibly-mutated) temp back to
    /// the place after the call. Returns the place to alias plus an optional write-back.
    fn lower_byref_place(
        &mut self,
        place: &coreir::CorePlace,
    ) -> Result<(CalcPlace, Option<ArgWriteback>)> {
        if Self::is_simple_place(place) {
            if let Some(PlaceShape::Ty(CalcTy::FixedStr(_))) = self.place_shape(place, false) {
                // The callee writes a String of any length: it gets one, and what it leaves is
                // stored at the variable's length (Excel 16.0.20625, dc-titv0).
                let (temp, writeback) = self.copy_in_place_as(place, Some(CalcTy::Str))?;
                return Ok((temp, Some(writeback)));
            }
            Ok((self.simple_place(place)?, None))
        } else if matches!(place, coreir::CorePlace::Field { .. })
            && !real::place_has_call(place)
            && let Some(own) = self.array_reference(place, true, false)?
        {
            // A class's own array: only its own procedures can name it (an array is never a
            // Public member), so it is passed as any array variable is.
            Ok((own, Some(ArgWriteback::Release(own))))
        } else if self.resolver.byref_references
            && let Some(ty) = self.byref_reference_ty(place)
        {
            // An array element or UDT field passed ByRef is referred to, as in VBA: the
            // callee reads and writes the storage itself (no copy, no write-back).
            let (base, path) = self.lower_addr_place(place)?;
            let t = self.new_temp(ty);
            self.emit(CalcInst::MakeRef {
                dst: CalcPlace::Temp(t),
                base,
                path,
            });
            Ok((
                CalcPlace::Temp(t),
                Some(ArgWriteback::Release(CalcPlace::Temp(t))),
            ))
        } else {
            // The copy has the place's type, so that the callee converts what it assigns to that
            // type, as it does through a reference.
            let ty = match self.fixed_length(place) {
                Some(_) => Some(CalcTy::Str),
                None => match self.place_shape(place, true) {
                    // A class's own variable has no reference form yet.
                    Some(PlaceShape::Ty(ty))
                        if matches!(place, coreir::CorePlace::Field { .. }) =>
                    {
                        Some(ty)
                    }
                    _ => self.byref_reference_ty(place),
                },
            };
            let ty =
                ty.filter(|ty| ty.is_byref_variant_reference() && !matches!(ty, CalcTy::Array(..)));
            let (temp, writeback) = self.copy_in_place_as(place, ty)?;
            Ok((temp, Some(writeback)))
        }
    }

    /// The length of the fixed-length string that `place` is.
    fn fixed_length(&self, place: &coreir::CorePlace) -> Option<u32> {
        match self.place_shape(place, true)? {
            PlaceShape::Ty(CalcTy::FixedStr(len)) => Some(len),
            PlaceShape::Field(ArrayElementType::FixedString(len)) => u32::try_from(len).ok(),
            _ => None,
        }
    }

    /// Copy the place's current value into a fresh temp (the aliased ByRef slot), and a
    /// SECOND `original` snapshot temp captured at copy-in, so the post-call write-back can be
    /// change-gated (vm2's `Op::Copy` of `tmp` into `original`).
    fn copy_in_place(&mut self, place: &coreir::CorePlace) -> Result<(CalcPlace, ArgWriteback)> {
        self.copy_in_place_as(place, None)
    }

    /// [`Self::copy_in_place`] into temporaries of the type `ty`, by default the place's own.
    fn copy_in_place_as(
        &mut self,
        place: &coreir::CorePlace,
        ty: Option<CalcTy>,
    ) -> Result<(CalcPlace, ArgWriteback)> {
        let held = self.hold_argument_place(place)?;
        let (value, value_ty) = self.lower_place_load(place)?;
        let value_ty = ty.unwrap_or(value_ty);
        let t = self.new_temp(value_ty.clone());
        self.emit(CalcInst::Assign {
            dst: CalcPlace::Temp(t),
            value,
        });
        let orig = self.new_temp(value_ty);
        self.emit(CalcInst::Assign {
            dst: CalcPlace::Temp(orig),
            value: CalcOperand::Use(CalcPlace::Temp(t)),
        });
        Ok((
            CalcPlace::Temp(t),
            ArgWriteback::Copy {
                place: place.clone(),
                held,
                temp: CalcPlace::Temp(t),
                original: CalcPlace::Temp(orig),
            },
        ))
    }

    /// A local or global declared as a class or interface type (not `Object` or Variant).
    fn is_class_typed_object_variable(&self, place: &coreir::CorePlace) -> bool {
        match place {
            coreir::CorePlace::Local(l) => self.class_typed_locals.get(l.0).copied(),
            coreir::CorePlace::Global(g) => self.class_typed_globals.get(g.0).copied(),
            _ => None,
        }
        .unwrap_or(false)
    }

    /// An `Object` variable handed to a `ByRef` parameter of a class or interface: the object
    /// as that type, error 13 where it is another one, and afterwards the variable holds what
    /// the parameter held (Excel 16.0.20729: `Dim held As Object` for `ByRef s As Worksheet`).
    /// `None` for any other pair.
    fn copy_in_object(
        &mut self,
        place: &coreir::CorePlace,
        param: Option<&ProcParam>,
    ) -> Result<Option<(CalcPlace, ArgWriteback)>> {
        let Some(class) = param
            .filter(|param| param.by_ref)
            .and_then(|param| param.object.as_ref())
        else {
            return Ok(None);
        };
        if self.is_class_typed_object_variable(place)
            || self.place_ty(place) != Some(CalcTy::Object(ObjClass::Untyped))
        {
            return Ok(None);
        }
        let (temp, writeback) = self.copy_in_place(place)?;
        self.emit(CalcInst::ValidateAssignment {
            src: CalcOperand::Use(temp),
            intent: AssignmentIntent::Set,
            target_kind: AssignmentTargetKind::Object,
            target_name: String::new(),
            target_type_name: class.clone(),
        });
        Ok(Some((temp, writeback)))
    }

    fn lower_byval_arg(&mut self, value: &CoreValue) -> Result<(CalcOperand, Vec<ArgWriteback>)> {
        match value {
            CoreValue::ArrayLiteral {
                elems,
                lower_bound,
                aliases,
            } if aliases.iter().any(Option::is_some) => {
                self.lower_array_literal(elems, *lower_bound, aliases)
            }
            _ => Ok((self.lower_value(value)?.0, Vec::new())),
        }
    }

    /// Lower arguments for a compiled VBA / cross-bundle procedure call (`OxArg`), plus the
    /// copy-out write-backs for any compound `ByRef` argument (see [`Self::lower_byref_place`]).
    fn lower_proc_args(&mut self, args: &[CoreArg]) -> Result<(Vec<CalcArg>, Vec<ArgWriteback>)> {
        self.lower_proc_args_to(args, None)
    }

    /// [`Self::lower_proc_args`] for a call to project procedure `callee`: a class-typed object
    /// variable passed to a `ByRef` Variant parameter goes through a temporary holding the
    /// same object, copied back after the call, as VBA passes it (Excel: the parameter is
    /// `VT_BYREF | VT_DISPATCH` pointing at a temporary that holds `ObjPtr(o)`).
    fn lower_proc_args_to(
        &mut self,
        args: &[CoreArg],
        callee: Option<usize>,
    ) -> Result<(Vec<CalcArg>, Vec<ArgWriteback>)> {
        let mut out = Vec::with_capacity(args.len());
        let mut writebacks = Vec::new();
        let mut copied: Vec<(&coreir::CorePlace, CalcPlace)> = Vec::new();
        // A project procedure's arguments are worked out from the last to the first, as in Excel.
        let mut order: Vec<_> = args.iter().enumerate().collect();
        if callee.is_some() {
            order.reverse();
        }
        for (index, arg) in order {
            let param = callee
                .and_then(|proc| self.proc_params.get(proc))
                .and_then(|params| params.get(index));
            let variant_param = param.is_some_and(|param| param.by_ref && param.variant);
            if let CoreArg::ByRef(place) = arg
                && let Some((p, wb)) = self.copy_in_object(place, param)?
            {
                writebacks.push(wb);
                out.push(CalcArg::ByRef(p));
                continue;
            }
            if variant_param
                && self.resolver.byref_references
                && let CoreArg::ByRef(place) = arg
                && self.is_class_typed_object_variable(place)
            {
                let (p, wb) = self.copy_in_place(place)?;
                writebacks.push(wb);
                out.push(CalcArg::ByRef(p));
                continue;
            }
            out.push(match arg {
                CoreArg::ByVal(v) | CoreArg::ByValOverride(v) => {
                    let (value, wb) = self.lower_byval_arg(v)?;
                    writebacks.extend(wb);
                    CalcArg::ByVal(value)
                }
                CoreArg::ByRef(place)
                | CoreArg::Named {
                    by_ref: Some(place),
                    ..
                } => {
                    // One element or field passed twice is one variable (Excel 16.0.20729), so it
                    // has one copy where a copy stands for it. A fixed-length string has two.
                    let twice = copied.iter().find(|(other, _)| *other == place);
                    if let Some((_, copy)) = twice {
                        CalcArg::ByRef(*copy)
                    } else {
                        let (p, wb) = self.lower_byref_place(place)?;
                        if matches!(wb, Some(ArgWriteback::Copy { .. }))
                            && self.fixed_length(place).is_none()
                            && !real::place_has_call(place)
                        {
                            copied.push((place, p));
                        }
                        writebacks.extend(wb);
                        CalcArg::ByRef(p)
                    }
                }
                CoreArg::Omitted => CalcArg::Omitted,
                // A named argument to a project proc lowers to a positional value (the
                // binder has already resolved the position).
                CoreArg::Named { value, .. } => CalcArg::ByVal(self.lower_value(value)?.0),
            });
        }
        if callee.is_some() {
            out.reverse();
            writebacks.reverse();
        }
        Ok((out, writebacks))
    }

    /// Lower arguments for a native / late-bound call (`OxCallArg`, which keeps named
    /// arguments and ByRef copy-out distinct), plus the copy-out write-backs for any compound
    /// `ByRef` argument (see [`Self::lower_byref_place`]).
    fn lower_call_args(
        &mut self,
        args: &[CoreArg],
    ) -> Result<(Vec<CalcCallArg>, Vec<ArgWriteback>)> {
        self.lower_call_args_to(args, None)
    }

    /// [`Self::lower_call_args`]; with the parameters of a class member of the project they are
    /// worked out from the last to the first.
    fn lower_call_args_to(
        &mut self,
        args: &[CoreArg],
        params: Option<&'a [ProcParam]>,
    ) -> Result<(Vec<CalcCallArg>, Vec<ArgWriteback>)> {
        let mut out = Vec::with_capacity(args.len());
        let mut writebacks = Vec::new();
        let mut order: Vec<_> = args.iter().enumerate().collect();
        if params.is_some() {
            order.reverse();
        }
        for (index, arg) in order {
            if let CoreArg::ByRef(place) = arg
                && let Some((p, wb)) =
                    self.copy_in_object(place, params.and_then(|params| params.get(index)))?
            {
                writebacks.push(wb);
                out.push(CalcCallArg::ByRef(p));
                continue;
            }
            out.push(match arg {
                CoreArg::ByVal(v) => {
                    let (value, wb) = self.lower_byval_arg(v)?;
                    writebacks.extend(wb);
                    CalcCallArg::Operand(value)
                }
                CoreArg::ByValOverride(v) => {
                    let (value, wb) = self.lower_byval_arg(v)?;
                    writebacks.extend(wb);
                    CalcCallArg::ByValOverride(value)
                }
                CoreArg::ByRef(place) => {
                    let (p, wb) = self.lower_byref_place(place)?;
                    writebacks.extend(wb);
                    CalcCallArg::ByRef(p)
                }
                CoreArg::Omitted => CalcCallArg::Omitted,
                CoreArg::Named {
                    name,
                    by_ref: Some(place),
                    ..
                } => {
                    let (p, wb) = self.lower_byref_place(place)?;
                    writebacks.extend(wb);
                    CalcCallArg::Named {
                        name: name.clone(),
                        value: CalcOperand::Use(p),
                        by_ref: Some(p),
                    }
                }
                CoreArg::Named {
                    name,
                    value,
                    by_ref: None,
                } => CalcCallArg::Named {
                    name: name.clone(),
                    value: self.lower_value(value)?.0,
                    by_ref: None,
                },
            });
        }
        if params.is_some() {
            out.reverse();
            writebacks.reverse();
        }
        Ok((out, writebacks))
    }

    /// Emit the copy-out write-backs recorded by [`Self::lower_proc_args`] /
    /// [`Self::lower_call_args`]: store each materialized `ByRef` temp back into the compound
    /// place it was copied from, after the call has run — but ONLY when the value actually
    /// changed (`temp != original`), mirroring vm2's `VariantChanged` + `JumpIfZero` guard.
    /// The guard is a per-write-back block split: a `VariantChanged` test, a `Branch` to a
    /// store-block when changed (else straight to the merge), then a merge continuation.
    fn emit_arg_writebacks(&mut self, writebacks: Vec<ArgWriteback>) -> Result<()> {
        for wb in writebacks {
            let (place, held, temp, original) = match wb {
                ArgWriteback::Copy {
                    place,
                    held,
                    temp,
                    original,
                } => (place, held, temp, original),
                ArgWriteback::Release(src) => {
                    self.emit(CalcInst::ReleaseRef { src });
                    continue;
                }
            };
            let changed = self.new_temp(CalcTy::Bool);
            self.emit(CalcInst::VariantChanged {
                dst: CalcPlace::Temp(changed),
                current: CalcOperand::Use(temp),
                original: CalcOperand::Use(original),
            });
            let store_blk = self.reserve();
            let merge_blk = self.reserve();
            // `Branch` reads a pre-computed Boolean (`changed`); the store runs only when true.
            self.finish_to(
                CalcTerminator::Branch {
                    cond: CalcOperand::Use(CalcPlace::Temp(changed)),
                    then_blk: store_blk,
                    else_blk: merge_blk,
                },
                store_blk,
            );
            let mut value = CalcOperand::Use(temp);
            if let Some(len) = self.fixed_length(&place) {
                let fixed = self.new_temp(CalcTy::FixedStr(len));
                self.emit(CalcInst::Coerce {
                    dst: CalcPlace::Temp(fixed),
                    src: value,
                    target: crate::value::CalcCoerceTarget::FixedStr(len),
                });
                value = CalcOperand::temp(fixed);
            }
            self.store_to_copy(&place, held, value)?;
            self.finish_to(CalcTerminator::Jump(merge_blk), merge_blk);
        }
        Ok(())
    }

    /// Lower a call argument that must be a plain value operand (the object/name/
    /// calltype operands of `CallByName`).
    fn lower_arg_value(&mut self, arg: &CoreArg) -> Result<CalcOperand> {
        match arg {
            CoreArg::ByVal(v) | CoreArg::ByValOverride(v) => Ok(self.lower_value(v)?.0),
            CoreArg::ByRef(place) => Ok(self.lower_place_load(place)?.0),
            CoreArg::Omitted | CoreArg::Named { .. } => Err(ElaborateError::Malformed(
                "expected a positional value operand".into(),
            )),
        }
    }

    fn lower_array_literal(
        &mut self,
        elems: &[CoreValue],
        lower_bound: i32,
        aliases: &[Option<coreir::CorePlace>],
    ) -> Result<(CalcOperand, Vec<ArgWriteback>)> {
        let mut ops = Vec::with_capacity(elems.len());
        for v in elems {
            ops.push(self.lower_value(v)?.0);
        }
        let mut lowered_aliases = Vec::with_capacity(aliases.len());
        let mut writebacks = Vec::new();
        for alias in aliases {
            match alias {
                Some(place) => {
                    let (lowered, writeback) = self.lower_byref_place(place)?;
                    lowered_aliases.push(Some(lowered));
                    writebacks.extend(writeback);
                }
                None => lowered_aliases.push(None),
            }
        }
        let t = self.new_temp(CalcTy::Array(
            Box::new(CalcTy::Variant),
            ArrayShape::Dynamic,
        ));
        self.emit(CalcInst::ArrayLiteral {
            dst: CalcPlace::Temp(t),
            values: ops,
            aliases: lowered_aliases,
            lower_bound,
        });
        Ok((CalcOperand::temp(t), writebacks))
    }

    // ── Places ───────────────────────────────────────────────────────────────

    /// Read a place into an operand, returning `(operand, type)`. Array-element and
    /// UDT-field reads recurse on their base (so nested reads like `m(j)(i)` and
    /// `p.q.x` work), then index/project it.
    fn lower_place_load(&mut self, place: &coreir::CorePlace) -> Result<(CalcOperand, CalcTy)> {
        if let Some((reference, ty)) = self.nested_reference(place, false)? {
            let t = self.new_temp(ty.clone());
            let (dst, src) = (CalcPlace::Temp(t), CalcOperand::Use(reference));
            self.emit(match numeric_target(&ty) {
                Some(target) => CalcInst::Coerce {
                    dst,
                    src,
                    target: CalcCoerceTarget::Numeric(target),
                },
                None => CalcInst::Assign { dst, value: src },
            });
            self.emit(CalcInst::ReleaseRef { src: reference });
            return Ok((CalcOperand::temp(t), ty));
        }
        match place {
            coreir::CorePlace::Local(l) => {
                let ty = self
                    .locals
                    .get(l.0)
                    .ok_or_else(|| {
                        ElaborateError::Malformed(format!("local index {} out of range", l.0))
                    })?
                    .ty
                    .clone();
                Ok((CalcOperand::local(LocalId(l.0)), ty))
            }
            coreir::CorePlace::Global(g) => {
                let ty = self.global_tys.get(g.0).cloned().ok_or_else(|| {
                    ElaborateError::Malformed(format!("global index {} out of range", g.0))
                })?;
                Ok((CalcOperand::Use(CalcPlace::Global(GlobalId(g.0))), ty))
            }
            coreir::CorePlace::Index { array, indices } => {
                // Fuse `obj.field(i…)`: read one element of the field-held array IN PLACE
                // (vm3 `FieldArrayGet`) rather than `FieldGet` (which clones the whole
                // field array into a temp) followed by `ArrayGet`. Keeps element access
                // into a class-instance-field array O(1) instead of O(N) per access.
                if let coreir::CorePlace::Field { object, field } = array.as_ref() {
                    let obj = self.lower_value(object)?.0;
                    let indices = self.lower_indices(indices)?;
                    let t = self.new_temp(CalcTy::Variant);
                    self.emit(CalcInst::FieldArrayGet {
                        dst: CalcPlace::Temp(t),
                        object: obj,
                        field: *field,
                        indices,
                    });
                    return Ok((CalcOperand::temp(t), CalcTy::Variant));
                }
                // Fuse `rec.field(i…)`: read one element from the inline fixed-array
                // record field without materializing the entire field as a temporary
                // SAFEARRAY on every access.
                if let coreir::CorePlace::RecordField { base, index } = array.as_ref() {
                    let (rec, receiver_ty) = self.lower_place_load(base)?;
                    let indices = self.lower_record_array_indices(indices)?;
                    let ty = self.record_field_result_ty(&receiver_ty, *index, true);
                    let t = self.new_temp(ty.clone());
                    self.emit(CalcInst::RecordArrayGet {
                        dst: CalcPlace::Temp(t),
                        record: rec,
                        index: *index,
                        indices,
                    });
                    return Ok((CalcOperand::temp(t), ty));
                }
                let (arr, arr_ty) = self.lower_place_load(array)?;
                let indices = self.lower_indices(indices)?;
                // Recover the element type from the array's static type when known.
                let elem_ty = match arr_ty {
                    CalcTy::Array(elem, _) => *elem,
                    _ => CalcTy::Variant,
                };
                let t = self.new_temp(elem_ty.clone());
                self.emit(CalcInst::ArrayGet {
                    dst: CalcPlace::Temp(t),
                    array: arr,
                    indices,
                });
                Ok((CalcOperand::temp(t), elem_ty))
            }
            coreir::CorePlace::RecordField { base, index } => {
                let (rec, receiver_ty) = self.lower_place_load(base)?;
                let ty = self.record_field_result_ty(&receiver_ty, *index, false);
                let t = self.new_temp(ty.clone());
                self.emit(CalcInst::RecordGet {
                    dst: CalcPlace::Temp(t),
                    record: rec,
                    index: *index,
                });
                Ok((CalcOperand::temp(t), ty))
            }
            coreir::CorePlace::Field { object, field } => {
                let (obj, object_type) = self.lower_value(object)?;
                let ty = if let CalcTy::Object(ObjClass::Class(class)) = object_type {
                    self.class_field_types
                        .get(&(class, *field))
                        .filter(|ty| matches!(ty, CalcTy::Object(_)))
                        .cloned()
                        .unwrap_or(CalcTy::Variant)
                } else {
                    CalcTy::Variant
                };
                let t = self.new_temp(ty.clone());
                self.emit(CalcInst::FieldGet {
                    dst: CalcPlace::Temp(t),
                    object: obj,
                    field: *field,
                });
                // Declared object fields retain their exact nominal carrier.
                // Other field families keep their existing Variant value route.
                Ok((CalcOperand::temp(t), ty))
            }
            coreir::CorePlace::WithEvents { owner, binding } => {
                let own = self.lower_value(owner)?.0;
                let ty = CalcTy::Object(ObjClass::Untyped);
                let t = self.new_temp(ty.clone());
                self.emit(CalcInst::WithEventsGet {
                    dst: CalcPlace::Temp(t),
                    owner: own,
                    binding: *binding,
                });
                // The sink holds an object reference.
                Ok((CalcOperand::temp(t), ty))
            }
            coreir::CorePlace::Predeclared { class } => {
                let class = ClassId(class.0);
                let ty = CalcTy::Object(ObjClass::Class(class));
                let t = self.new_temp(ty.clone());
                self.emit(CalcInst::Predeclared {
                    dst: CalcPlace::Temp(t),
                    class,
                });
                Ok((CalcOperand::temp(t), ty))
            }
            coreir::CorePlace::PredeclaredExtern { import } => {
                let ty = CalcTy::Object(ObjClass::Untyped);
                let t = self.new_temp(ty.clone());
                self.emit(CalcInst::PredeclaredExtern {
                    dst: CalcPlace::Temp(t),
                    import: ImportId(*import),
                });
                Ok((CalcOperand::temp(t), ty))
            }
            coreir::CorePlace::GlobalExtern { import, ty } => {
                // The value is read into a Variant cell (the other program's global is one);
                // a scalar or String variable is then assigned to a temp of its own type, so
                // the read keeps the variable's static type.
                let ty = self.extern_global_ty(ty);
                let held = matches!(ty, CalcTy::Variant | CalcTy::Object(_) | CalcTy::Array(..));
                let cell = self.new_temp(if held { ty.clone() } else { CalcTy::Variant });
                self.emit(CalcInst::ExternGlobalGet {
                    dst: CalcPlace::Temp(cell),
                    import: ImportId(*import),
                });
                if held {
                    return Ok((CalcOperand::temp(cell), ty));
                }
                let t = self.new_temp(ty.clone());
                self.emit(CalcInst::Assign {
                    dst: CalcPlace::Temp(t),
                    value: CalcOperand::temp(cell),
                });
                Ok((CalcOperand::temp(t), ty))
            }
        }
    }

    /// Store `value` into `place`. Simple variables become an `Assign`; array elements
    /// and UDT fields become a dedicated `ArraySet`/`RecordSet` on their base place.
    ///
    /// A one-level base (`arr(i) =`, `b.field =` where `arr`/`b` is a local or global) is
    /// the array/record place directly — vm3's `ArraySet`/`RecordSet` reads it, mutates
    /// the element, and writes the (alias-resolved) value back in place.
    ///
    /// A COMPOUND base — a nested mutable base such as `b.arr(i) =` (member array) or
    /// `o.x.y =` (nested UDT) — has no directly addressable `OxPlace`. Under VBA value
    /// semantics (UDT member arrays / fields are owned, not aliased) this is exactly
    /// materialize-and-write-back: read the base into a fresh temp, run the
    /// `ArraySet`/`RecordSet` against that temp, then **recursively store the mutated temp
    /// back into the base**. The recursion threads the write-back up through any depth of
    /// `Field`/`Index`/`RecordField` nesting.
    fn store_to_place(&mut self, place: &coreir::CorePlace, value: CalcOperand) -> Result<()> {
        if let Some((reference, _)) = self.nested_reference(place, true)? {
            self.emit(CalcInst::Assign {
                dst: reference,
                value,
            });
            self.emit(CalcInst::ReleaseRef { src: reference });
            return Ok(());
        }
        match place {
            coreir::CorePlace::Local(_) | coreir::CorePlace::Global(_) => {
                let dst = self.simple_place(place)?;
                self.emit(CalcInst::Assign { dst, value });
            }
            coreir::CorePlace::Index { array, indices } => {
                // Fuse `obj.field(i…) = v`: mutate one element of the field-held array
                // IN PLACE (vm3 `FieldArraySet`) instead of materialising and writing the
                // whole field array back per access — O(1) field-array element writes.
                if let coreir::CorePlace::Field { object, field } = array.as_ref() {
                    let obj = self.lower_value(object)?.0;
                    let indices = self.lower_indices(indices)?;
                    self.emit(CalcInst::FieldArraySet {
                        object: obj,
                        field: *field,
                        indices,
                        value,
                    });
                    return Ok(());
                }
                // Fuse `rec.field(i…) = v`: mutate the single inline fixed-array
                // element instead of materializing the whole field array and writing
                // it back. Compound record bases still use the existing materialize,
                // mutate, recursive-writeback path through `mutable_base_place`.
                if let coreir::CorePlace::RecordField { base, index } = array.as_ref() {
                    let indices = self.lower_record_array_indices(indices)?;
                    let (rec, compound) = self.mutable_base_place(base)?;
                    self.emit(CalcInst::RecordArraySet {
                        record: rec,
                        index: *index,
                        indices,
                        value,
                    });
                    if compound {
                        self.store_to_place(base, CalcOperand::Use(rec))?;
                    }
                    return Ok(());
                }
                let indices = self.lower_indices(indices)?;
                let (arr, compound) = self.mutable_base_place(array)?;
                self.emit(CalcInst::ArraySet {
                    array: arr,
                    indices,
                    value,
                });
                // A compound base was materialized into a temp; write the mutated array
                // back into the nested base it came from.
                if compound {
                    self.store_to_place(array, CalcOperand::Use(arr))?;
                }
            }
            coreir::CorePlace::RecordField { base, index } => {
                let (rec, compound) = self.mutable_base_place(base)?;
                self.emit(CalcInst::RecordSet {
                    record: rec,
                    index: *index,
                    value,
                });
                // A compound base was materialized into a temp; write the mutated record
                // back into the nested base it came from.
                if compound {
                    self.store_to_place(base, CalcOperand::Use(rec))?;
                }
            }
            coreir::CorePlace::Field { object, field } => {
                let obj = self.lower_value(object)?.0;
                self.emit(CalcInst::FieldSet {
                    object: obj,
                    field: *field,
                    value,
                });
            }
            coreir::CorePlace::WithEvents { owner, binding } => {
                let own = self.lower_value(owner)?.0;
                // The sink store yields the previously-bound sink (released by the
                // assignment); a fresh temp receives it.
                let dst = self.new_temp(CalcTy::Object(ObjClass::Untyped));
                self.emit(CalcInst::WithEventsSet {
                    dst: CalcPlace::Temp(dst),
                    owner: own,
                    binding: *binding,
                    value,
                });
            }
            coreir::CorePlace::Predeclared { class } => {
                self.emit(CalcInst::PredeclaredSet {
                    class: ClassId(class.0),
                    value,
                });
            }
            coreir::CorePlace::PredeclaredExtern { import } => {
                self.emit(CalcInst::PredeclaredExternSet {
                    import: ImportId(*import),
                    value,
                });
            }
            coreir::CorePlace::GlobalExtern { import, .. } => {
                self.emit(CalcInst::ExternGlobalSet {
                    import: ImportId(*import),
                    value,
                });
            }
        }
        Ok(())
    }

    fn lset_record_to_place(
        &mut self,
        place: &coreir::CorePlace,
        value: CalcOperand,
    ) -> Result<()> {
        let (record, compound) = self.mutable_base_place(place)?;
        self.emit(CalcInst::RecordLSet { record, value });
        if compound {
            self.store_to_place(place, CalcOperand::Use(record))?;
        }
        Ok(())
    }

    /// Subscripts of a record-field array access (`rec.f(i)`): the fused record-array
    /// instructions take Long subscripts, so a subscript that was read out of a record
    /// field (`rCtx.Buses(rVoices(i).busID)`, carried as a Variant) is coerced to Long.
    /// The subscripts of an array inside a record. Its accesses take whole numbers only, so any other type is converted
    /// here, as `lower_indices` leaves it to the array accesses.
    fn lower_record_array_indices(&mut self, indices: &[CoreValue]) -> Result<Vec<CalcOperand>> {
        let mut out = Vec::with_capacity(indices.len());
        for (n, i) in indices.iter().enumerate() {
            let (op, ty) = self.lower_value_to(i, NumericCoerceTarget::Long)?;
            if matches!(
                ty,
                CalcTy::Byte | CalcTy::Integer | CalcTy::Long | CalcTy::Bool
            ) {
                out.push(self.read_before(i, (op, ty), &indices[n + 1..]).0);
            } else {
                let t = self.new_temp(CalcTy::Long);
                self.emit(CalcInst::Coerce {
                    dst: CalcPlace::Temp(t),
                    src: op,
                    target: CalcCoerceTarget::Numeric(calcvba_bundle::NumericCoerceTarget::Long),
                });
                out.push(CalcOperand::temp(t));
            }
        }
        Ok(out)
    }

    fn lower_indices(&mut self, indices: &[CoreValue]) -> Result<Vec<CalcOperand>> {
        let mut out = Vec::with_capacity(indices.len());
        for (n, i) in indices.iter().enumerate() {
            let index = self.lower_value_to(i, NumericCoerceTarget::Long)?;
            out.push(self.read_before(i, index, &indices[n + 1..]).0);
        }
        Ok(out)
    }

    /// The base and path of the storage a pointer helper addresses: the variable or
    /// class field it starts from, then the element and UDT-field steps into it.
    fn lower_addr_place(
        &mut self,
        place: &coreir::CorePlace,
    ) -> Result<(CalcAddrBase, Vec<CalcAddrStep>)> {
        match place {
            coreir::CorePlace::Local(l) => Ok((
                CalcAddrBase::Place(CalcPlace::Local(LocalId(l.0))),
                Vec::new(),
            )),
            coreir::CorePlace::Global(g) => Ok((
                CalcAddrBase::Place(CalcPlace::Global(GlobalId(g.0))),
                Vec::new(),
            )),
            coreir::CorePlace::Field { object, field } => {
                let object = self.lower_value(object)?.0;
                Ok((
                    CalcAddrBase::ObjectField {
                        object,
                        field: *field,
                    },
                    Vec::new(),
                ))
            }
            coreir::CorePlace::Index { array, indices } => {
                let (base, mut path) = self.lower_addr_place(array)?;
                path.push(CalcAddrStep::Index(self.lower_indices(indices)?));
                Ok((base, path))
            }
            coreir::CorePlace::RecordField { base, index } => {
                let (base, mut path) = self.lower_addr_place(base)?;
                path.push(CalcAddrStep::Field(*index));
                Ok((base, path))
            }
            coreir::CorePlace::GlobalExtern { import, .. } => {
                Ok((CalcAddrBase::ExternGlobal(ImportId(*import)), Vec::new()))
            }
            coreir::CorePlace::WithEvents { .. }
            | coreir::CorePlace::Predeclared { .. }
            | coreir::CorePlace::PredeclaredExtern { .. } => {
                Err(unimpl("pointer helper over a non-addressable place"))
            }
        }
    }

    /// What `place` is declared as: a variable's type, or the element or UDT field it reaches;
    /// with `class_fields`, also through the fields of an object variable's class. `None` where
    /// the declaration is not known here.
    fn place_shape(&self, place: &coreir::CorePlace, class_fields: bool) -> Option<PlaceShape> {
        use PlaceShape as Shape;
        Some(match place {
            coreir::CorePlace::Local(l) => Shape::Ty(self.locals.get(l.0)?.ty.clone()),
            coreir::CorePlace::Global(g) => Shape::Ty(self.global_tys.get(g.0)?.clone()),
            coreir::CorePlace::GlobalExtern { ty, .. } => Shape::Ty(self.extern_global_ty(ty)),
            coreir::CorePlace::Index { array, .. } => {
                match self.place_shape(array, class_fields)? {
                    Shape::Ty(CalcTy::Array(element, _)) => Shape::Ty(*element),
                    Shape::Ty(CalcTy::Variant) => Shape::Ty(CalcTy::Variant),
                    Shape::Field(
                        ArrayElementType::FixedArray { element, .. }
                        | ArrayElementType::DynamicArray(element),
                    ) => Shape::Field(*element),
                    _ => return None,
                }
            }
            coreir::CorePlace::RecordField { base, index } => {
                match self.place_shape(base, class_fields)? {
                    Shape::Ty(CalcTy::Record(id)) => {
                        Shape::Field(self.record_layouts.get(id.0)?.get(*index)?.clone())
                    }
                    Shape::Field(ArrayElementType::Record(fields)) => {
                        Shape::Field(fields.get(*index)?.clone())
                    }
                    _ => return None,
                }
            }
            coreir::CorePlace::Field { object, field } if class_fields => {
                let CoreValue::Load(object) = object.as_ref() else {
                    return None;
                };
                let Shape::Ty(CalcTy::Object(ObjClass::Class(class))) =
                    self.place_shape(object, true)?
                else {
                    return None;
                };
                Shape::Ty(self.class_field_types.get(&(class, *field))?.clone())
            }
            _ => return None,
        })
    }

    /// Find the record at `place`, or raise the error of that, without copying it: `false`, with
    /// nothing emitted, when `place` is no such record or that needs a copy.
    fn find_record(&mut self, place: &coreir::CorePlace) -> Result<bool> {
        fn has_reference(field: &ArrayElementType) -> bool {
            match field {
                ArrayElementType::Record(_)
                | ArrayElementType::FixedArray { .. }
                | ArrayElementType::FixedString(_) => false,
                ArrayElementType::DynamicArray(element) => {
                    !matches!(element.as_ref(), ArrayElementType::DynamicArray(_))
                        && has_reference(element)
                }
                _ => true,
            }
        }
        // A reference to one of its fields finds the record.
        let field = match self.place_shape(place, true) {
            Some(PlaceShape::Ty(CalcTy::Record(id))) => self
                .record_layouts
                .get(id.0)
                .and_then(|fields| fields.iter().position(has_reference)),
            Some(PlaceShape::Field(ArrayElementType::Record(fields))) => {
                fields.iter().position(has_reference)
            }
            _ => None,
        };
        let Some(field) = field else {
            return Ok(false);
        };
        if !self.resolver.byref_references || real::place_has_call(place) {
            return Ok(false);
        }
        let (base, mut path) = self.lower_addr_place(place)?;
        path.push(CalcAddrStep::Field(field));
        let t = CalcPlace::Temp(self.new_temp(CalcTy::Variant));
        self.emit(CalcInst::MakeRef { dst: t, base, path });
        self.emit(CalcInst::ReleaseRef { src: t });
        Ok(true)
    }

    /// `value` reads a variable, element, UDT field or class field declared with a numeric type.
    fn is_declared_number(&self, value: &CoreValue) -> bool {
        let CoreValue::Load(place) = value else {
            return false;
        };
        match self.place_shape(place, true) {
            Some(PlaceShape::Ty(ty)) => is_number_ty(&ty),
            Some(PlaceShape::Field(element)) => {
                is_number_ty(&self.ox_ty_for_array_element(&element))
            }
            None => false,
        }
    }

    /// The type of the element or UDT field `place` names when it can be passed ByRef as a
    /// `VT_BYREF` reference or a view of a record: a scalar, String, object, Variant or record
    /// element or field, or a dynamic-array field, reached from a variable through elements and
    /// UDT fields. `None` for anything else (a fixed-array field, a fixed-length string, a class
    /// field), which keeps copy-in and copy-out.
    fn byref_reference_ty(&self, place: &coreir::CorePlace) -> Option<CalcTy> {
        use PlaceShape as Shape;
        // An element of a class's own array stays where it is while the reference locks the array.
        match self.place_shape(place, in_class_array(place))? {
            Shape::Ty(CalcTy::FixedStr(_) | CalcTy::Array(_, ArrayShape::Fixed { .. })) => None,
            Shape::Ty(ty) => Some(ty),
            Shape::Field(
                ArrayElementType::FixedArray { .. } | ArrayElementType::FixedString(_),
            ) => None,
            Shape::Field(element @ ArrayElementType::Record(_)) => {
                Some(self.ox_ty_for_array_element(&element))
                    .filter(|ty| matches!(ty, CalcTy::Record(_)))
            }
            Shape::Field(ArrayElementType::DynamicArray(element)) => {
                (!matches!(*element, ArrayElementType::Record(_))).then(|| {
                    CalcTy::Array(
                        Box::new(self.ox_ty_for_array_element(&element)),
                        ArrayShape::Dynamic,
                    )
                })
            }
            Shape::Field(ArrayElementType::Object | ArrayElementType::Interface(_)) => {
                Some(CalcTy::Object(ObjClass::Untyped))
            }
            Shape::Field(element) => Some(self.ox_ty_for_array_element(&element)),
        }
    }

    /// For a compound `ReDim`/`Erase` target that is an array a reference can reach (a
    /// dynamic-array UDT field, an element holding an array or, with `class_fields`, a class's
    /// own dynamic array), a statement temporary holding that reference; `None` for a simple
    /// place or anything that keeps copy and write-back. With `records` a class's own array of
    /// records or of fixed-length strings counts too: enough to read its bounds.
    fn array_reference(
        &mut self,
        place: &coreir::CorePlace,
        class_fields: bool,
        records: bool,
    ) -> Result<Option<CalcPlace>> {
        if Self::is_simple_place(place) || !self.resolver.byref_references {
            return Ok(None);
        }
        let own_array = || match self.place_shape(place, class_fields)? {
            PlaceShape::Ty(CalcTy::Array(element, ArrayShape::Dynamic))
                if matches!(place, coreir::CorePlace::Field { .. })
                    && (records
                        || !matches!(*element, CalcTy::Record(_) | CalcTy::FixedStr(_))) =>
            {
                Some(CalcTy::Array(element, ArrayShape::Dynamic))
            }
            _ => None,
        };
        let Some(ty) = self
            .byref_reference_ty(place)
            .or_else(own_array)
            .filter(|ty| matches!(ty, CalcTy::Array(..)))
        else {
            return Ok(None);
        };
        let (base, path) = self.lower_addr_place(place)?;
        let t = CalcPlace::Temp(self.new_temp(ty));
        self.emit(CalcInst::MakeRef { dst: t, base, path });
        Ok(Some(t))
    }

    /// A reference to a number, String or Variant that lies deeper in records and arrays than
    /// the record and array instructions reach, and its type. Without one each access copies the
    /// record around it, with every array in it. The reference is held as a Variant, and an
    /// assignment to one replaces its target only for a declared type, so a Variant to `write`
    /// gives none.
    fn nested_reference(
        &mut self,
        place: &coreir::CorePlace,
        write: bool,
    ) -> Result<Option<(CalcPlace, CalcTy)>> {
        use coreir::CorePlace as Place;
        let copies = match place {
            Place::Index { array, .. } => match array.as_ref() {
                Place::RecordField { base, .. } => !Self::is_simple_place(base),
                _ => false,
            },
            Place::RecordField { base, .. } => match base.as_ref() {
                Place::Index { array, .. } => !Self::is_simple_place(array),
                base => !Self::is_simple_place(base),
            },
            _ => false,
        };
        if !copies || !self.resolver.byref_references || !self.reads_in_order(place) {
            return Ok(None);
        }
        let ty = match self.place_shape(place, true) {
            Some(PlaceShape::Ty(ty)) => ty,
            Some(PlaceShape::Field(
                ArrayElementType::Record(_)
                | ArrayElementType::FixedArray { .. }
                | ArrayElementType::DynamicArray(_)
                | ArrayElementType::FixedString(_),
            ))
            | None => return Ok(None),
            Some(PlaceShape::Field(element)) => self.ox_ty_for_array_element(&element),
        };
        let reads = matches!(ty, CalcTy::Variant) && !write;
        if numeric_target(&ty).is_none() && !matches!(ty, CalcTy::Str) && !reads {
            return Ok(None);
        }
        let (base, path) = self.lower_addr_place(place)?;
        let t = CalcPlace::Temp(self.new_temp(CalcTy::Variant));
        self.emit(CalcInst::MakeRef { dst: t, base, path });
        Ok(Some((t, ty)))
    }

    /// Whether the subscripts of `place` can all be evaluated before the first element is found:
    /// only those of its first step may fail or do anything.
    fn reads_in_order(&self, place: &coreir::CorePlace) -> bool {
        use coreir::CorePlace as Place;
        fn first(place: &coreir::CorePlace) -> bool {
            match place {
                Place::Index { .. } => false,
                Place::RecordField { base, .. } => first(base),
                _ => true,
            }
        }
        match place {
            Place::Local(_) | Place::Global(_) => true,
            Place::Field { object, .. } => matches!(
                object.as_ref(),
                CoreValue::Load(Place::Local(l))
                    if self.locals.get(l.0).is_some_and(|local| local.name.eq_ignore_ascii_case("me"))
            ),
            Place::RecordField { base, .. } => self.reads_in_order(base),
            Place::Index { array, indices } => {
                self.reads_in_order(array)
                    && (first(array) || indices.iter().all(|index| self.is_quiet(index)))
            }
            _ => false,
        }
    }

    /// Whether reading `value` does nothing else and cannot fail, but for an overflow: a
    /// constant, or a number in a variable or in a field of a record variable, and sums,
    /// products and bit operations of these.
    fn is_quiet(&self, value: &CoreValue) -> bool {
        fn is_variable(place: &coreir::CorePlace) -> bool {
            match place {
                coreir::CorePlace::Local(_) | coreir::CorePlace::Global(_) => true,
                coreir::CorePlace::RecordField { base, .. } => is_variable(base),
                _ => false,
            }
        }
        match value {
            CoreValue::Const(CoreConst::I16(_) | CoreConst::I32(_)) => true,
            CoreValue::Load(place) => {
                is_variable(place)
                    && match self.place_shape(place, false) {
                        Some(PlaceShape::Ty(ty)) => is_index_ty(&ty),
                        Some(PlaceShape::Field(element)) => {
                            is_index_ty(&self.ox_ty_for_array_element(&element))
                        }
                        None => false,
                    }
            }
            CoreValue::LetValue(inner)
            | CoreValue::Coerce {
                value: inner,
                to: coreir::CoerceTarget::Numeric(NumericCoerceTarget::Long),
            } => self.is_quiet(inner),
            CoreValue::Binary {
                op: CoreBinOp::Add | CoreBinOp::Sub | CoreBinOp::Mul,
                lhs,
                rhs,
                num: NumericMode::Checked(_),
                ..
            }
            | CoreValue::Binary {
                op: CoreBinOp::And | CoreBinOp::Or | CoreBinOp::Xor,
                lhs,
                rhs,
                ..
            } => self.is_quiet(lhs) && self.is_quiet(rhs),
            _ => false,
        }
    }

    /// A simple (directly addressable) place: a local or a global.
    fn simple_place(&self, place: &coreir::CorePlace) -> Result<CalcPlace> {
        match place {
            coreir::CorePlace::Local(l) => Ok(CalcPlace::Local(LocalId(l.0))),
            coreir::CorePlace::Global(g) => Ok(CalcPlace::Global(GlobalId(g.0))),
            coreir::CorePlace::Field { .. }
            | coreir::CorePlace::Index { .. }
            | coreir::CorePlace::RecordField { .. }
            | coreir::CorePlace::WithEvents { .. }
            | coreir::CorePlace::Predeclared { .. }
            | coreir::CorePlace::PredeclaredExtern { .. }
            | coreir::CorePlace::GlobalExtern { .. } => Err(unimpl("compound place")),
        }
    }

    /// True for a directly addressable place (a local or a global) — the cases
    /// [`simple_place`](Self::simple_place) accepts.
    fn is_simple_place(place: &coreir::CorePlace) -> bool {
        matches!(
            place,
            coreir::CorePlace::Local(_) | coreir::CorePlace::Global(_)
        )
    }

    /// Resolve the mutable base of an in-place array/record op into an addressable
    /// [`OxPlace`]. Returns `(place, compound)`:
    ///
    /// * a SIMPLE base (local/global) → `(that place, false)`: the op mutates it directly.
    /// * a COMPOUND base (a nested mutable base, e.g. a member array `b.arr` or a nested
    ///   field `o.x`) → `(Temp, true)`: the base's current value is materialized into a
    ///   fresh temp via the value-read path, and the `true` tells the caller it must write
    ///   the mutated temp back into the base afterwards (via `store_to_place`). This is
    ///   value-semantically identical to in-place mutation for VBA UDT member arrays and
    ///   fields, which are owned aggregates.
    fn mutable_base_place(&mut self, base: &coreir::CorePlace) -> Result<(CalcPlace, bool)> {
        if Self::is_simple_place(base) {
            Ok((self.simple_place(base)?, false))
        } else {
            self.hold_place(base)?;
            let (value, value_ty) = self.lower_place_load(base)?;
            let t = self.new_temp(value_ty);
            self.emit(CalcInst::Assign {
                dst: CalcPlace::Temp(t),
                value,
            });
            Ok((CalcPlace::Temp(t), true))
        }
    }
}

// ── Free helpers ──────────────────────────────────────────────────────────────

fn unimpl(what: &'static str) -> ElaborateError {
    ElaborateError::Unimplemented { what }
}

fn lower_const(c: &CoreConst) -> CalcConst {
    match c {
        CoreConst::Empty => CalcConst::Empty,
        CoreConst::Null => CalcConst::Null,
        CoreConst::Nothing => CalcConst::Nothing,
        CoreConst::Bool(b) => CalcConst::Bool(*b),
        CoreConst::I16(n) => CalcConst::I16(*n),
        CoreConst::I32(n) => CalcConst::I32(*n),
        CoreConst::I64(n) => CalcConst::I64(*n),
        CoreConst::F64(bits) => CalcConst::F64(*bits),
        CoreConst::F32(bits) => CalcConst::F32(*bits),
        CoreConst::Currency(n) => CalcConst::Currency(*n),
        CoreConst::Date(bits) => CalcConst::Date(*bits),
        CoreConst::Str(s) => CalcConst::Str(s.clone()),
        CoreConst::NullStr => CalcConst::NullStr,
        CoreConst::Missing => CalcConst::Missing,
    }
}

fn const_type(c: &CoreConst) -> CalcTy {
    match c {
        // Empty / Null / Missing inhabit only Variant.
        CoreConst::Empty | CoreConst::Null | CoreConst::Missing => CalcTy::Variant,
        // `Nothing` is a null object reference.
        CoreConst::Nothing => CalcTy::Object(crate::ty::ObjClass::Untyped),
        CoreConst::Bool(_) => CalcTy::Bool,
        CoreConst::I16(_) => CalcTy::Integer,
        CoreConst::I32(_) => CalcTy::Long,
        CoreConst::I64(_) => CalcTy::LongLong,
        CoreConst::F64(_) => CalcTy::Double,
        CoreConst::F32(_) => CalcTy::Single,
        CoreConst::Currency(_) => CalcTy::Currency,
        CoreConst::Date(_) => CalcTy::Date,
        CoreConst::Str(_) | CoreConst::NullStr => CalcTy::Str,
    }
}

/// The result type of a `Checked`/`Widening` arithmetic regime: a `Checked(t)` result
/// is the typed `t`; a `Widening` result is data-dependent → `Variant`.
fn numeric_result_type(mode: NumericMode) -> CalcTy {
    match mode {
        NumericMode::Checked(t) => numeric_coerce_type(t),
        NumericMode::Widening => CalcTy::Variant,
    }
}

/// `Not` keeps a Boolean, Integer, Long or LongLong; a Byte answers a Byte, carried as a
/// Variant (the runtime's logic width gives the Byte); anything else is a Long.
fn not_result_type(src: &CalcTy) -> CalcTy {
    match src {
        CalcTy::Bool => CalcTy::Bool,
        CalcTy::Integer => CalcTy::Integer,
        CalcTy::LongLong => CalcTy::LongLong,
        CalcTy::Variant | CalcTy::Byte => CalcTy::Variant,
        _ => CalcTy::Long,
    }
}

fn logical_result_type(lhs: &CalcTy, rhs: &CalcTy) -> CalcTy {
    if lhs.is_variant() || rhs.is_variant() {
        CalcTy::Variant
    } else if matches!((lhs, rhs), (CalcTy::Bool, CalcTy::Bool)) {
        CalcTy::Bool
    } else if (matches!(lhs, CalcTy::LongLong) || matches!(rhs, CalcTy::LongLong))
        && is_fixed_integer_ty(lhs)
        && is_fixed_integer_ty(rhs)
    {
        CalcTy::LongLong
    } else if matches!(lhs, CalcTy::Long)
        && matches!(
            rhs,
            CalcTy::Byte | CalcTy::Long | CalcTy::Integer | CalcTy::Bool
        )
        || matches!(rhs, CalcTy::Long)
            && matches!(
                lhs,
                CalcTy::Byte | CalcTy::Long | CalcTy::Integer | CalcTy::Bool
            )
    {
        CalcTy::Long
    } else if matches!(lhs, CalcTy::Integer | CalcTy::Bool | CalcTy::Byte)
        && matches!(rhs, CalcTy::Integer | CalcTy::Bool | CalcTy::Byte)
        && !matches!((lhs, rhs), (CalcTy::Byte, CalcTy::Byte))
    {
        // Integer, Boolean and Byte operands answer an Integer (`True And CByte(3)` is 3).
        CalcTy::Integer
    } else {
        // Byte with Byte answers a Byte, carried as a Variant; other types follow the
        // runtime's logic width.
        CalcTy::Variant
    }
}

fn is_floating_ty(ty: &CalcTy) -> bool {
    float_target(ty).is_some()
}

fn float_target(ty: &CalcTy) -> Option<NumericCoerceTarget> {
    match ty {
        CalcTy::Double => Some(NumericCoerceTarget::Double),
        CalcTy::Single => Some(NumericCoerceTarget::Single),
        CalcTy::Date => Some(NumericCoerceTarget::Date),
        _ => None,
    }
}

/// A numeric type, with Boolean and Date.
fn is_text_ty(ty: &CalcTy) -> bool {
    matches!(ty, CalcTy::Str | CalcTy::FixedStr(_))
}

/// How the values of a comparison convert, by what its two sides are declared as.
/// `declared_numbers`: both are Variants that hold fields declared numeric.
fn comparison_coercion(
    lhs: &CalcTy,
    rhs: &CalcTy,
    declared_numbers: bool,
) -> calcvba_bundle::ComparisonCoercion {
    use calcvba_bundle::ComparisonCoercion as C;
    match (*lhs == CalcTy::Variant, *rhs == CalcTy::Variant) {
        (true, true) if !declared_numbers => C::Variant,
        (false, false) => C::Strict,
        _ if is_text_ty(lhs) || is_text_ty(rhs) => C::String,
        _ => C::Numeric,
    }
}

fn is_number_ty(ty: &CalcTy) -> bool {
    matches!(
        ty,
        CalcTy::Bool
            | CalcTy::Byte
            | CalcTy::Integer
            | CalcTy::Long
            | CalcTy::LongLong
            | CalcTy::Single
            | CalcTy::Double
            | CalcTy::Currency
            | CalcTy::Date
            | CalcTy::Decimal
    )
}

fn is_fixed_integer_ty(ty: &CalcTy) -> bool {
    matches!(
        ty,
        CalcTy::Byte | CalcTy::Integer | CalcTy::Long | CalcTy::LongLong
    )
}

/// What a `With` block's `.member`s belong to.
#[derive(Clone)]
enum WithReceiver {
    Temp(TempId),
    /// The place of a record.
    Record(coreir::CorePlace),
}

/// A number a Long always holds.
fn is_index_ty(ty: &CalcTy) -> bool {
    matches!(ty, CalcTy::Byte | CalcTy::Integer | CalcTy::Long)
}

fn numeric_target(ty: &CalcTy) -> Option<NumericCoerceTarget> {
    Some(match ty {
        CalcTy::Bool => NumericCoerceTarget::Boolean,
        CalcTy::Byte => NumericCoerceTarget::Byte,
        CalcTy::Integer => NumericCoerceTarget::Integer,
        CalcTy::Long => NumericCoerceTarget::Long,
        CalcTy::LongLong => NumericCoerceTarget::LongLong,
        CalcTy::Single => NumericCoerceTarget::Single,
        CalcTy::Double => NumericCoerceTarget::Double,
        CalcTy::Currency => NumericCoerceTarget::Currency,
        CalcTy::Date => NumericCoerceTarget::Date,
        _ => return None,
    })
}

/// Widening order of the numeric types a `Variant` For counter can take.
fn for_numeric_rank(ty: &CalcTy) -> Option<u8> {
    Some(match ty {
        CalcTy::Byte => 0,
        CalcTy::Integer => 1,
        CalcTy::Long => 2,
        CalcTy::LongLong => 3,
        CalcTy::Single => 4,
        CalcTy::Double => 5,
        _ => return None,
    })
}

fn for_numeric_widest(rank: u8) -> (CalcTy, calcvba_bundle::NumericCoerceTarget) {
    use calcvba_bundle::NumericCoerceTarget as N;
    match rank {
        0 => (CalcTy::Byte, N::Byte),
        1 => (CalcTy::Integer, N::Integer),
        2 => (CalcTy::Long, N::Long),
        3 => (CalcTy::LongLong, N::LongLong),
        4 => (CalcTy::Single, N::Single),
        _ => (CalcTy::Double, N::Double),
    }
}

/// Whether a loop body defines a label (so a GoTo can enter it past the header).
fn body_has_label(body: &[CoreStmt]) -> bool {
    body.iter().any(|stmt| match stmt {
        CoreStmt::Label(_) => true,
        CoreStmt::If { arms, else_body } => {
            arms.iter().any(|arm| body_has_label(&arm.body)) || body_has_label(else_body)
        }
        CoreStmt::DoLoop { body, .. }
        | CoreStmt::ForRange { body, .. }
        | CoreStmt::ForEach { body, .. }
        | CoreStmt::With { body, .. } => body_has_label(body),
        CoreStmt::Select {
            cases, case_else, ..
        } => cases.iter().any(|c| body_has_label(&c.body)) || body_has_label(case_else),
        _ => false,
    })
}

fn compare_result_type(lhs: &CalcTy, rhs: &CalcTy) -> CalcTy {
    if lhs.is_variant() || rhs.is_variant() {
        CalcTy::Variant
    } else {
        CalcTy::Bool
    }
}

fn numeric_coerce_type(t: calcvba_bundle::NumericCoerceTarget) -> CalcTy {
    use calcvba_bundle::NumericCoerceTarget as N;
    match t {
        N::Byte => CalcTy::Byte,
        N::Integer => CalcTy::Integer,
        N::Long => CalcTy::Long,
        N::LongLong => CalcTy::LongLong,
        N::Single => CalcTy::Single,
        N::Double => CalcTy::Double,
        N::Currency => CalcTy::Currency,
        N::Boolean => CalcTy::Bool,
        N::Date => CalcTy::Date,
    }
}

fn arith_op(op: CoreBinOp) -> Option<ArithOp> {
    Some(match op {
        CoreBinOp::Add => ArithOp::Add,
        CoreBinOp::Sub => ArithOp::Sub,
        CoreBinOp::Mul => ArithOp::Mul,
        CoreBinOp::IntDiv => ArithOp::IntDiv,
        CoreBinOp::Mod => ArithOp::Mod,
        _ => return None,
    })
}

fn bin_cmp(op: CoreBinOp) -> Option<CmpOp> {
    Some(match op {
        CoreBinOp::Eq => CmpOp::Eq,
        CoreBinOp::Ne => CmpOp::Ne,
        CoreBinOp::Lt => CmpOp::Lt,
        CoreBinOp::Le => CmpOp::Le,
        CoreBinOp::Gt => CmpOp::Gt,
        CoreBinOp::Ge => CmpOp::Ge,
        _ => return None,
    })
}

fn logical_op(op: CoreBinOp) -> Option<LogicalOp> {
    Some(match op {
        CoreBinOp::And => LogicalOp::And,
        CoreBinOp::Or => LogicalOp::Or,
        CoreBinOp::Xor => LogicalOp::Xor,
        CoreBinOp::Eqv => LogicalOp::Eqv,
        CoreBinOp::Imp => LogicalOp::Imp,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::verify::{VerifyError, verify_program};
    use calcvba_bundle::coreir::{
        BoundWhich, CoreBound, CoreCallee, CoreClassMethod, CoreGlobal, CoreIfArm, CoreLocal,
        CoreParam, CorePlace, ErrField, ErrorOp, LocalId as CoreLocalId, ProcId as CoreProcId,
        PtrKind,
    };
    use calcvba_bundle::{
        ArrayElementType, AssignmentIntent, AssignmentTargetKind, BuiltinType, FixedArrayBound,
        NativeImplId, NumericCoerceTarget, ProcedureKind, ProjectMemberKind, StringCompareMode,
        VarTypeRef,
    };

    fn long_local(name: &str) -> CoreLocal {
        CoreLocal {
            name: name.to_string(),
            ty: VarTypeRef::Builtin(BuiltinType::Long),
            array_element: None,
        }
    }

    fn variant_local(name: &str) -> CoreLocal {
        CoreLocal {
            name: name.to_string(),
            ty: VarTypeRef::Variant,
            array_element: None,
        }
    }

    /// A minimal typed COM member descriptor for the early-bound elaboration tests.
    fn com_member(
        name: &str,
        token: i32,
        invoke_kind: TypeLibMemberInvokeKind,
    ) -> TypeLibMemberMetadata {
        TypeLibMemberMetadata {
            name: name.into(),
            token,
            vtable_slot: Some(7),
            requires_argument: false,
            invoke_kind,
            parameter_names: Vec::new(),
            parameter_optional: Vec::new(),
            parameter_optional_defaults: Vec::new(),
            is_default_member: false,
            parameter_types: Vec::new(),
            parameter_wire_types: Vec::new(),
            parameter_iids: Vec::new(),
            return_type: None,
            return_wire_type: None,
            callconv_is_stdcall: true,
            is_dual: true,
            interface_iid: None,
            source_typekind: None,
            vtable_slot_bound: Some(16),
        }
    }

    /// All `ComMethodRef`s named by `ComCallEarly` instructions in the program.
    fn com_call_early_methods(oxp: &CalcProgram) -> Vec<ComMethodRef> {
        oxp.funcs
            .iter()
            .flat_map(|f| &f.blocks)
            .flat_map(|b| &b.instrs)
            .filter_map(|i| match i {
                CalcInst::ComCallEarly { method, .. } => Some(*method),
                _ => None,
            })
            .collect()
    }

    fn assign(place: CorePlace, value: CoreValue) -> CoreStmt {
        CoreStmt::Assign {
            place,
            value,
            intent: AssignmentIntent::Let,
            target_kind: AssignmentTargetKind::Scalar,
            target_name: String::new(),
            target_type_name: String::new(),
        }
    }

    fn sub(name: &str, locals: Vec<CoreLocal>, body: Vec<CoreStmt>) -> CoreProc {
        CoreProc {
            module: String::new(),
            name: name.to_string(),
            kind: ProcedureKind::Sub,
            params: Vec::new(),
            locals,
            return_local: None,
            label_lines: Vec::new(),
            body,
        }
    }

    fn program(proc: CoreProc) -> CoreProgram {
        CoreProgram {
            long_ptr_width: Default::default(),
            procs: vec![proc],
            unit_name: "T".to_string(),
            ..Default::default()
        }
    }

    /// `Sub Main(): n = (10 + 5) * 2 : If n > 0 Then n = 1 : For n = 1 To 10 : Next`.
    fn scalar_proc() -> CoreProc {
        let n = CorePlace::Local(CoreLocalId(0));
        let long = NumericMode::Checked(NumericCoerceTarget::Long);
        let bin = |op, l, r, num| CoreValue::Binary {
            op,
            lhs: Box::new(l),
            rhs: Box::new(r),
            mode: StringCompareMode::Binary,
            num,
        };
        let n_eq = assign(
            n.clone(),
            bin(
                CoreBinOp::Mul,
                bin(
                    CoreBinOp::Add,
                    CoreValue::Const(CoreConst::I32(10)),
                    CoreValue::Const(CoreConst::I32(5)),
                    long,
                ),
                CoreValue::Const(CoreConst::I32(2)),
                long,
            ),
        );
        let if_stmt = CoreStmt::If {
            arms: vec![CoreIfArm {
                condition: bin(
                    CoreBinOp::Gt,
                    CoreValue::Load(n.clone()),
                    CoreValue::Const(CoreConst::I32(0)),
                    NumericMode::Widening,
                ),
                body: vec![assign(n.clone(), CoreValue::Const(CoreConst::I32(1)))],
            }],
            else_body: Vec::new(),
        };
        let for_stmt = CoreStmt::ForRange {
            var: n.clone(),
            start: CoreValue::Const(CoreConst::I32(1)),
            end: CoreValue::Const(CoreConst::I32(10)),
            step: None,
            body: Vec::new(),
        };
        sub("Main", vec![long_local("n")], vec![n_eq, if_stmt, for_stmt])
    }

    #[test]
    fn scalar_proc_elaborates_verifies_and_round_trips() {
        let prog = program(scalar_proc());
        let oxp = elaborate(&prog).expect("elaborate");
        assert_eq!(
            verify_program(&oxp),
            Ok(()),
            "elaborated program must verify"
        );

        let json = serde_json::to_string(&oxp).expect("serialize");
        let back: CalcProgram = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(oxp, back, "elaborated program must round-trip");

        // The single function lowered to a real CFG (entry + the If/For blocks + the
        // shared exit), with the binder's `Long` type recovered onto the local.
        let f = &oxp.funcs[0];
        assert!(
            f.blocks.len() > 3,
            "expected a multi-block CFG, got {}",
            f.blocks.len()
        );
        assert_eq!(f.locals[0].ty, CalcTy::Long);
    }

    #[test]
    fn optional_param_metadata_elaborates_and_round_trips() {
        let proc = CoreProc {
            module: String::new(),
            name: "UseOptional".to_string(),
            kind: ProcedureKind::Sub,
            params: vec![CoreParam {
                default: None,
                name: "count".to_string(),
                ty: VarTypeRef::Builtin(BuiltinType::Long),
                optional: true,
                by_ref: true,
                variadic: false,
            }],
            locals: Vec::new(),
            return_local: None,
            label_lines: Vec::new(),
            body: Vec::new(),
        };

        let oxp = elaborate(&program(proc)).expect("elaborate optional param");
        verify_program(&oxp).expect("optional-param program verifies");
        let info = oxp.funcs[0].locals[0]
            .param
            .clone()
            .expect("first local should be param metadata");
        assert!(info.optional);
        assert!(info.by_ref);
        assert!(!info.variadic);

        let json = serde_json::to_string(&oxp).expect("serialize optional param");
        let back: CalcProgram = serde_json::from_str(&json).expect("deserialize optional param");
        assert_eq!(back.funcs[0].locals[0].param, Some(info));
    }

    #[test]
    fn select_and_do_loop_elaborate_and_verify() {
        let n = CorePlace::Local(CoreLocalId(0));
        let do_loop = CoreStmt::DoLoop {
            condition: CoreValue::Binary {
                op: CoreBinOp::Lt,
                lhs: Box::new(CoreValue::Load(n.clone())),
                rhs: Box::new(CoreValue::Const(CoreConst::I32(10))),
                mode: StringCompareMode::Binary,
                num: NumericMode::Widening,
            },
            until: false,
            post_check: false,
            body: vec![CoreStmt::Exit(coreir::ExitKind::Do)],
        };
        let select = CoreStmt::Select {
            selector: CoreValue::Load(n.clone()),
            cases: vec![coreir::CoreCaseBlock {
                clauses: vec![
                    coreir::CaseClause::Value(CoreValue::Const(CoreConst::I32(1))),
                    coreir::CaseClause::Range {
                        lo: CoreValue::Const(CoreConst::I32(2)),
                        hi: CoreValue::Const(CoreConst::I32(5)),
                    },
                ],
                body: vec![assign(n.clone(), CoreValue::Const(CoreConst::I32(0)))],
            }],
            case_else: Vec::new(),
            compare_mode: calcvba_bundle::StringCompareMode::Binary,
        };
        let prog = program(sub("Main", vec![long_local("n")], vec![do_loop, select]));
        let oxp = elaborate(&prog).expect("elaborate");
        assert_eq!(verify_program(&oxp), Ok(()));
    }

    #[test]
    fn every_conditional_gets_a_truthy_coercion() {
        // The Branch invariant: a conditional's `cond` must be a pre-computed Boolean,
        // and it is enforced UNCONDITIONALLY — a statically-Bool operand is not a
        // guaranteed runtime Boolean (an unassigned `Dim b As Boolean` is Empty, etc.),
        // so a `Truthy` is emitted before every conditional Branch, even a comparison.
        let n = || CorePlace::Local(CoreLocalId(0));
        let if_with = |cond| CoreStmt::If {
            arms: vec![CoreIfArm {
                condition: cond,
                body: vec![assign(n(), CoreValue::Const(CoreConst::I32(5)))],
            }],
            else_body: Vec::new(),
        };
        let has_truthy = |stmt| {
            let oxp = elaborate(&program(sub("Main", vec![long_local("n")], vec![stmt])))
                .expect("elaborate");
            assert_eq!(verify_program(&oxp), Ok(()));
            oxp.funcs[0]
                .blocks
                .iter()
                .flat_map(|b| &b.instrs)
                .any(|i| matches!(i, CalcInst::Truthy { .. }))
        };
        // A bare non-Boolean literal condition.
        assert!(
            has_truthy(if_with(CoreValue::Const(CoreConst::I32(1)))),
            "a non-Boolean If condition must get a Truthy coercion"
        );
        // A comparison condition (statically Bool, but can be a Null Variant at runtime)
        // is coerced too.
        let cmp = CoreValue::Binary {
            op: CoreBinOp::Gt,
            lhs: Box::new(CoreValue::Load(n())),
            rhs: Box::new(CoreValue::Const(CoreConst::I32(0))),
            mode: StringCompareMode::Binary,
            num: NumericMode::Widening,
        };
        assert!(
            has_truthy(if_with(cmp)),
            "a comparison condition is still coerced (its static Bool type is not a runtime guarantee)"
        );
    }

    #[test]
    fn late_bound_com_call_lowers_to_com_call_late() {
        // An untyped receiver `o.DoThing` (a `Property Let` write) lowers to a dynamic
        // by-name `ComCallLate`, its invoke kind recovered from the call-site kind.
        let prog = program(sub(
            "Main",
            vec![variant_local("o")],
            vec![CoreStmt::Eval(CoreValue::Call {
                callee: CoreCallee::LateDispatch {
                    name: "DoThing".to_string(),
                    kind: Some(ProjectMemberKind::PropertyLet),
                    default_member: false,
                    return_type: None,
                },
                args: vec![CoreArg::ByVal(CoreValue::Load(CorePlace::Local(
                    CoreLocalId(0),
                )))],
            })],
        ));
        let oxp = elaborate(&prog).expect("elaborate");
        assert_eq!(verify_program(&oxp), Ok(()));
        // No typed interface table is built for a purely late-bound program.
        assert!(oxp.com_interfaces.is_empty());
        let late = oxp.funcs[0]
            .blocks
            .iter()
            .flat_map(|b| &b.instrs)
            .find_map(|i| match i {
                CalcInst::ComCallLate {
                    name,
                    invoke_kind,
                    default_member,
                    ..
                } => Some((name.clone(), *invoke_kind, *default_member)),
                _ => None,
            })
            .expect("a ComCallLate");
        assert_eq!(late.0, "DoThing");
        assert_eq!(late.1, TypeLibMemberInvokeKind::PropertyPut);
        assert!(!late.2);
    }

    #[test]
    fn early_bound_com_call_lowers_typed_and_builds_the_interface_table() {
        // `Dim r As Excel.Range : x = r.Value` (read) and `r.Value = x` (write): two
        // early-bound dispatches whose resolved members (get + put share a dispid) are
        // interned as distinct entries of one interface; repeated reads reuse one entry.
        let getter = com_member("Value", 6, TypeLibMemberInvokeKind::PropertyGet);
        let setter = com_member("Value", 6, TypeLibMemberInvokeKind::PropertyPut);
        let r = || CorePlace::Local(CoreLocalId(0)); // Dim r As Excel.Range
        let x = || CorePlace::Local(CoreLocalId(1)); // Dim x
        let read = |g: &TypeLibMemberMetadata| CoreValue::Call {
            callee: CoreCallee::EarlyCom {
                name: "Value".into(),
                kind: Some(ProjectMemberKind::PropertyGet),
                interface_name: "Excel.Range".into(),
                member: Box::new(g.clone()),
            },
            args: vec![CoreArg::ByVal(CoreValue::Load(r()))],
        };
        let write = CoreValue::Call {
            callee: CoreCallee::EarlyCom {
                name: "Value".into(),
                kind: Some(ProjectMemberKind::PropertyLet),
                interface_name: "Excel.Range".into(),
                member: Box::new(setter),
            },
            args: vec![
                CoreArg::ByVal(CoreValue::Load(r())),
                CoreArg::ByVal(CoreValue::Load(x())),
            ],
        };
        let body = vec![
            assign(x(), read(&getter)), // x = r.Value
            assign(x(), read(&getter)), // x = r.Value (again — reuses the entry)
            CoreStmt::Eval(write),      // r.Value = x
        ];
        let locals = vec![
            CoreLocal {
                name: "r".into(),
                ty: VarTypeRef::Object("Excel.Range".into()),
                array_element: None,
            },
            variant_local("x"),
        ];
        let oxp = elaborate(&program(sub("Main", locals, body))).expect("elaborate");
        assert_eq!(verify_program(&oxp), Ok(()));
        // One interface (`Excel.Range`) holding the two distinct accessors of dispid 6.
        assert_eq!(oxp.com_interfaces.len(), 1);
        assert_eq!(oxp.com_interfaces[0].name(), "Excel.Range");
        assert_eq!(oxp.com_interfaces[0].com_members().unwrap().len(), 2);
        // Three early-bound calls; the two reads share one ComMethodRef, the write differs.
        let methods = com_call_early_methods(&oxp);
        assert_eq!(methods.len(), 3);
        assert_eq!(
            methods[0], methods[1],
            "repeated reads reuse one descriptor"
        );
        assert_ne!(
            methods[0], methods[2],
            "get and put are distinct descriptors"
        );
        // Each ComMethodRef resolves to its typed descriptor.
        let get_desc = oxp.com_method(methods[0]).expect("get descriptor");
        assert_eq!(get_desc.invoke_kind, TypeLibMemberInvokeKind::PropertyGet);
        let put_desc = oxp.com_method(methods[2]).expect("put descriptor");
        assert_eq!(put_desc.invoke_kind, TypeLibMemberInvokeKind::PropertyPut);
        assert_eq!(get_desc.token, 6);
        assert_eq!(put_desc.token, 6);
        // The whole typed-COM program round-trips structurally through JSON.
        let json = serde_json::to_string(&oxp).expect("serialize");
        let back: CalcProgram = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(oxp, back, "typed-COM OxProgram must round-trip");
    }

    /// Debugger input compiled in a copy of the first procedure (dc-k7ic2): it reads
    /// `Excel.Application.Ready`, which nothing else in the project names, and the project's own
    /// second procedure reads a typed `Excel.Range`'s `Value`. Kept, the linked table keeps every
    /// IfaceId and ComMethodRef, so the second procedure lowers as it was linked; an ordinary
    /// elaboration of the copy numbers the input's interface first.
    #[test]
    fn a_kept_interface_table_keeps_the_projects_numbering() {
        let interface = |name: &str| TypeLibInterfaceMetadata {
            name: name.into(),
            iid: None,
            members: Vec::new(),
        };
        let early = |interface: &str, member: &TypeLibMemberMetadata, receiver| CoreValue::Call {
            callee: CoreCallee::EarlyCom {
                name: member.name.clone(),
                kind: Some(ProjectMemberKind::PropertyGet),
                interface_name: interface.into(),
                member: Box::new(member.clone()),
            },
            args: vec![CoreArg::ByVal(CoreValue::Load(CorePlace::Local(
                CoreLocalId(receiver),
            )))],
        };
        let value = com_member("Value", 6, TypeLibMemberInvokeKind::PropertyGet);
        let ready = com_member("Ready", 0x78c, TypeLibMemberInvokeKind::PropertyGet);
        let typed = |name: &str, ty: &str| CoreLocal {
            name: name.into(),
            ty: VarTypeRef::Object(ty.into()),
            array_element: None,
        };
        let read_value = sub(
            "ReadA1",
            vec![typed("r", "Excel.Range"), variant_local("x")],
            vec![assign(
                CorePlace::Local(CoreLocalId(1)),
                early("Excel.Range", &value, 0),
            )],
        );
        let linked = CoreProgram {
            procs: vec![sub("Probe", Vec::new(), Vec::new()), read_value.clone()],
            object_interfaces: vec![interface("Excel.Range")],
            ..program(sub("Probe", Vec::new(), Vec::new()))
        };
        let linked = elaborate(&linked).expect("elaborate");
        let probe = sub(
            "Probe",
            vec![variant_local("v"), typed("app", "Excel.Application")],
            vec![assign(
                CorePlace::Local(CoreLocalId(0)),
                early("Excel.Application", &ready, 1),
            )],
        );
        // The copy's retained names gain `Excel.Application`, which sorts first.
        let copy = CoreProgram {
            procs: vec![probe, read_value],
            object_interfaces: vec![interface("Excel.Application"), interface("Excel.Range")],
            ..program(sub("Probe", Vec::new(), Vec::new()))
        };
        let (kept, _) = elaborate_with_source_map_keeping_interfaces(
            &copy,
            &ElaborateOptions::default(),
            &linked.com_interfaces,
        )
        .expect("elaborate the copy");
        assert_eq!(verify_program(&kept), Ok(()));
        assert_eq!(kept.funcs[1], linked.funcs[1]);
        assert!(crate::com::extends_interfaces(
            &kept.com_interfaces,
            &linked.com_interfaces
        ));
        let names: Vec<&str> = kept.com_interfaces.iter().map(|i| i.name()).collect();
        assert_eq!(names, ["Excel.Range", "Excel.Application"]);
        let ordinary = elaborate(&copy).expect("elaborate");
        assert_ne!(ordinary.funcs[1], linked.funcs[1]);
        assert!(!crate::com::extends_interfaces(
            &ordinary.com_interfaces,
            &linked.com_interfaces
        ));
    }

    #[test]
    fn object_constructs_elaborate_and_verify() {
        // One project class `Widget`, exercising `New`, a predeclared singleton,
        // object field get/set, `TypeOf … Is`, `WithEvents` sink get/set, and
        // `RaiseEvent` — the object surface of the de-erasure.
        let w = || CorePlace::Local(CoreLocalId(0)); // Dim w As Widget
        let r = || CorePlace::Local(CoreLocalId(1)); // Dim r
        let b = CorePlace::Local(CoreLocalId(2)); // Dim b As Boolean
        let field = |f: i32| CorePlace::Field {
            object: Box::new(CoreValue::Load(w())),
            field: f,
        };
        let sink = || CorePlace::WithEvents {
            owner: Box::new(CoreValue::Load(w())),
            binding: 0,
        };
        let body = vec![
            assign(w(), CoreValue::New(coreir::ClassId(0))), // Set w = New Widget
            assign(r(), CoreValue::Load(field(5))),          // r = w.Value (field get)
            assign(field(5), CoreValue::Load(r())),          // w.Value = r (field set)
            assign(
                b.clone(),
                CoreValue::TypeOfIs {
                    object: Box::new(CoreValue::Load(w())),
                    type_name: "Widget".to_string(),
                },
            ),
            assign(
                w(),
                CoreValue::Predeclared {
                    class: coreir::ClassId(0),
                },
            ),
            assign(sink(), CoreValue::Load(w())), // Set w.Sink = w (WithEvents set)
            assign(r(), CoreValue::Load(sink())), // r = w.Sink (WithEvents get)
            CoreStmt::RaiseEvent {
                source: CoreValue::Load(w()),
                event: 3,
                args: Vec::new(),
            },
        ];
        let locals = vec![
            CoreLocal {
                name: "w".into(),
                ty: VarTypeRef::Object("Widget".into()),
                array_element: None,
            },
            variant_local("r"),
            CoreLocal {
                name: "b".into(),
                ty: VarTypeRef::Builtin(BuiltinType::Boolean),
                array_element: None,
            },
        ];
        let prog = CoreProgram {
            long_ptr_width: Default::default(),
            procs: vec![
                sub("Main", locals, body),
                CoreProc {
                    module: String::new(),
                    name: "Value".into(),
                    kind: ProcedureKind::PropertyGet,
                    params: vec![CoreParam {
                        default: None,
                        name: "Me".into(),
                        ty: VarTypeRef::Variant,
                        optional: false,
                        by_ref: false,
                        variadic: false,
                    }],
                    locals: vec![variant_local("Value")],
                    return_local: Some(CoreLocalId(1)),
                    label_lines: Vec::new(),
                    body: Vec::new(),
                },
            ],
            classes: vec![CoreClass {
                name: "Widget".into(),
                runtime_type_name: None,
                predeclared: false,
                initialize: None,
                terminate: None,
                fields: Vec::new(),
                methods: vec![CoreClassMethod {
                    externally_visible: true,
                    name: "Value".into(),
                    kind: ProjectMemberKind::PropertyGet,
                    proc: CoreProcId(1),
                    dispid: None,
                    vtable_slot: None,
                    is_default_member: false,
                    is_enumerator_member: false,
                }],
                events: Vec::new(),
                as_new_fields: Vec::new(),
                implements: Vec::new(),
            }],
            unit_name: "T".into(),
            ..Default::default()
        };
        let oxp = elaborate(&prog).expect("elaborate");
        assert_eq!(verify_program(&oxp), Ok(()));
        // The class table is projected, and `w`'s declared type resolves to that class.
        assert_eq!(oxp.classes.len(), 1);
        assert_eq!(oxp.classes[0].name, "Widget");
        assert_eq!(oxp.classes[0].methods.len(), 1);
        assert_eq!(
            oxp.funcs[0].locals[0].ty,
            CalcTy::Object(ObjClass::Class(ClassId(0)))
        );
        // Round-trips structurally through JSON.
        let json = serde_json::to_string(&oxp).expect("serialize");
        let back: CalcProgram = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(oxp, back, "object-construct OxProgram must round-trip");
    }

    #[test]
    fn class_field_arrays_elaborate_to_fused_ops() {
        let obj = || CoreValue::Load(CorePlace::Local(CoreLocalId(0)));
        let field_array = || CorePlace::Field {
            object: Box::new(obj()),
            field: 7,
        };
        let field_array_1 = || CorePlace::Index {
            array: Box::new(field_array()),
            indices: vec![CoreValue::Const(CoreConst::I32(1))],
        };
        let body = vec![
            assign(field_array_1(), CoreValue::Const(CoreConst::I32(5))),
            assign(
                CorePlace::Local(CoreLocalId(1)),
                CoreValue::Load(field_array_1()),
            ),
        ];
        let locals = vec![
            CoreLocal {
                name: "w".into(),
                ty: VarTypeRef::Object("Widget".into()),
                array_element: None,
            },
            long_local("y"),
        ];
        let prog = program(sub("Main", locals, body));
        let oxp = elaborate(&prog).expect("elaborate");
        assert_eq!(verify_program(&oxp), Ok(()));

        let f = &oxp.funcs[0];
        let has = |pred: fn(&CalcInst) -> bool| f.blocks.iter().any(|b| b.instrs.iter().any(pred));
        assert!(
            has(|i| matches!(i, CalcInst::FieldArraySet { .. })),
            "expected FieldArraySet"
        );
        assert!(
            has(|i| matches!(i, CalcInst::FieldArrayGet { .. })),
            "expected FieldArrayGet"
        );
        assert!(
            !has(|i| matches!(i, CalcInst::FieldGet { .. })),
            "field-array element access must not materialize the whole field array"
        );
        assert!(
            !has(|i| matches!(i, CalcInst::ArraySet { .. } | CalcInst::ArrayGet { .. })),
            "field-array element access must lower to fused field-array ops"
        );
    }

    /// `On Error GoTo H : x = 1/0 : Exit Sub : H: Resume Next` exercises the full
    /// error model — `SetErrorHandler`, a faulting statement's `FaultDispatch` pad, a
    /// label block, `Exit Sub`, and a `Resume Next` terminator.
    #[test]
    fn error_handling_elaborates_and_verifies() {
        let n = CorePlace::Local(CoreLocalId(0));
        let div = CoreValue::Binary {
            op: CoreBinOp::Div,
            lhs: Box::new(CoreValue::Const(CoreConst::I32(1))),
            rhs: Box::new(CoreValue::Const(CoreConst::I32(0))),
            mode: StringCompareMode::Binary,
            num: NumericMode::Widening,
        };
        let body = vec![
            CoreStmt::Error(ErrorOp::OnErrorGotoLabel(coreir::LabelId(0))),
            assign(n.clone(), div),
            CoreStmt::Exit(coreir::ExitKind::Proc),
            CoreStmt::Label(coreir::LabelId(0)),
            CoreStmt::Error(ErrorOp::ResumeNext),
        ];
        let prog = program(sub("Main", vec![long_local("n")], body));
        let oxp = elaborate(&prog).expect("elaborate");
        assert_eq!(
            verify_program(&oxp),
            Ok(()),
            "error-handling program must verify"
        );

        // The handler-dispatch pad + Resume terminator are present.
        let f = &oxp.funcs[0];
        let has_fault_dispatch = f
            .blocks
            .iter()
            .any(|b| matches!(b.terminator, CalcTerminator::FaultDispatch { .. }));
        let has_resume_next = f
            .blocks
            .iter()
            .any(|b| matches!(b.terminator, CalcTerminator::ResumeNext));
        let has_set_handler = f.blocks.iter().any(|b| {
            b.instrs
                .iter()
                .any(|i| matches!(i, CalcInst::SetErrorHandler(ErrorHandler::GotoLabel(_))))
        });
        assert!(has_fault_dispatch, "expected a FaultDispatch landing pad");
        assert!(has_resume_next, "expected a Resume Next terminator");
        assert!(has_set_handler, "expected On Error GoTo to set the handler");
    }

    /// A block ending in a `Raise` terminator must carry a `fault_target` (the statement
    /// pad) so `On Error` can catch `Err.Raise`/`Error n` — `finish_to` previously set
    /// `fault_target` only for fallible *instructions*, leaving a bare raise statement's
    /// block with none (so a raised error could not reach the handler).
    #[test]
    fn raise_terminator_block_gets_a_fault_target() {
        let body = vec![
            CoreStmt::Error(ErrorOp::OnErrorGotoLabel(coreir::LabelId(0))),
            CoreStmt::Error(ErrorOp::Raise {
                number: coreir::CoreValue::Const(coreir::CoreConst::I32(5)),
                source: None,
                description: None,
                help_file: None,
                help_context: None,
                inherit: true,
            }),
            CoreStmt::Label(coreir::LabelId(0)),
            CoreStmt::Error(ErrorOp::ResumeNext),
        ];
        let oxp = elaborate(&program(sub("Main", Vec::new(), body))).expect("elaborate");
        assert_eq!(verify_program(&oxp), Ok(()), "raise program must verify");
        let raise_block = oxp.funcs[0]
            .blocks
            .iter()
            .find(|b| matches!(b.terminator, CalcTerminator::Raise { .. }))
            .expect("a Raise terminator block");
        assert!(
            raise_block.fault_target.is_some(),
            "a Raise terminator's block must carry a fault_target (the statement pad)"
        );
    }

    /// `GoTo`/labels and `GoSub`/`Return` lower to the corresponding terminators.
    #[test]
    fn goto_and_gosub_elaborate_and_verify() {
        let body = vec![
            CoreStmt::GoSub(coreir::LabelId(0)),
            CoreStmt::Goto(coreir::LabelId(1)),
            CoreStmt::Label(coreir::LabelId(0)),
            CoreStmt::GoSubReturn,
            CoreStmt::Label(coreir::LabelId(1)),
        ];
        let prog = program(sub("Main", Vec::new(), body));
        let oxp = elaborate(&prog).expect("elaborate");
        assert_eq!(verify_program(&oxp), Ok(()));

        let f = &oxp.funcs[0];
        assert!(
            f.blocks
                .iter()
                .any(|b| matches!(b.terminator, CalcTerminator::GoSub { .. })),
            "expected a GoSub terminator"
        );
        assert!(
            f.blocks
                .iter()
                .any(|b| matches!(b.terminator, CalcTerminator::GoSubReturn)),
            "expected a GoSubReturn terminator"
        );
        // Round-trips with the new terminators.
        let json = serde_json::to_string(&oxp).expect("serialize");
        let back: CalcProgram = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(oxp, back);
    }

    /// `ReDim a(1 To 10) : a(1) = 5 : x = a(1) : x = UBound(a) : Erase a` exercises the
    /// array op set (ReDim / ArraySet / ArrayGet / Bound / Erase), with the element
    /// type recovered from the array's declared type.
    #[test]
    fn arrays_elaborate_and_verify() {
        let a = || CorePlace::Local(CoreLocalId(0));
        let x = CorePlace::Local(CoreLocalId(1));
        let idx1 = || vec![CoreValue::Const(CoreConst::I32(1))];
        let body = vec![
            CoreStmt::ReDim {
                explicit_element: false,
                array: a(),
                bounds: vec![CoreBound {
                    upper: CoreValue::Const(CoreConst::I32(10)),
                    lower: CoreValue::Const(CoreConst::I32(1)),
                }],
                element_type: ArrayElementType::Long,
                preserve: false,
                fixed: false,
            },
            assign(
                CorePlace::Index {
                    array: Box::new(a()),
                    indices: idx1(),
                },
                CoreValue::Const(CoreConst::I32(5)),
            ),
            assign(
                x.clone(),
                CoreValue::Load(CorePlace::Index {
                    array: Box::new(a()),
                    indices: idx1(),
                }),
            ),
            assign(
                x.clone(),
                CoreValue::Bound {
                    which: BoundWhich::Upper,
                    array: Box::new(CoreValue::Load(a())),
                    dimension: None,
                },
            ),
            CoreStmt::Erase {
                array: a(),
                element_type: ArrayElementType::Long,
            },
        ];
        let locals = vec![
            CoreLocal {
                name: "a".to_string(),
                ty: VarTypeRef::Array(Box::new(VarTypeRef::Builtin(BuiltinType::Long))),
                array_element: Some(ArrayElementType::Long),
            },
            long_local("x"),
        ];
        let prog = program(sub("Main", locals, body));
        let oxp = elaborate(&prog).expect("elaborate");
        assert_eq!(verify_program(&oxp), Ok(()));

        let f = &oxp.funcs[0];
        let has = |pred: fn(&CalcInst) -> bool| f.blocks.iter().any(|b| b.instrs.iter().any(pred));
        assert!(
            has(|i| matches!(i, CalcInst::ArrayRedim { .. })),
            "expected ArrayRedim"
        );
        assert!(
            has(|i| matches!(i, CalcInst::ArraySet { .. })),
            "expected ArraySet"
        );
        assert!(
            has(|i| matches!(i, CalcInst::ArrayGet { .. })),
            "expected ArrayGet"
        );
        assert!(
            has(|i| matches!(i, CalcInst::Bound { .. })),
            "expected Bound"
        );
        assert!(
            has(|i| matches!(i, CalcInst::ArrayErase { .. })),
            "expected ArrayErase"
        );
        // The declared element type is recovered: `a` is an Array(Long).
        assert_eq!(
            f.locals[0].ty,
            CalcTy::Array(Box::new(CalcTy::Long), ArrayShape::Dynamic)
        );
    }

    #[test]
    fn fixed_array_declaration_records_static_rank() {
        let locals = vec![CoreLocal {
            name: "a".to_string(),
            ty: VarTypeRef::FixedArray {
                element: Box::new(VarTypeRef::Builtin(BuiltinType::Long)),
                bounds: vec![
                    FixedArrayBound { lower: 1, len: 3 },
                    FixedArrayBound { lower: 0, len: 4 },
                ],
            },
            array_element: Some(ArrayElementType::Long),
        }];
        let oxp = elaborate(&program(sub("Main", locals, Vec::new()))).expect("elaborate");
        assert_eq!(verify_program(&oxp), Ok(()));
        assert_eq!(
            oxp.funcs[0].locals[0].ty,
            CalcTy::Array(Box::new(CalcTy::Long), ArrayShape::Fixed { rank: 2 })
        );
    }

    #[test]
    fn new_record_assignments_use_record_layout_identity() {
        let fields = vec![
            ArrayElementType::Long,
            ArrayElementType::FixedArray {
                element: Box::new(ArrayElementType::Integer),
                bounds: vec![FixedArrayBound { lower: 1, len: 3 }],
            },
        ];
        let record_assign = |place: CorePlace, target_type_name: &str| CoreStmt::Assign {
            place,
            value: CoreValue::NewRecord {
                fields: fields.clone(),
            },
            intent: AssignmentIntent::Let,
            target_kind: AssignmentTargetKind::Scalar,
            target_name: "p".to_string(),
            target_type_name: target_type_name.to_string(),
        };
        let proc = CoreProc {
            module: String::new(),
            name: "Main".to_string(),
            kind: ProcedureKind::Sub,
            params: vec![CoreParam {
                default: None,
                name: "arg".to_string(),
                ty: VarTypeRef::Udt("MyType".to_string()),
                optional: false,
                by_ref: false,
                variadic: false,
            }],
            locals: vec![CoreLocal {
                name: "p".to_string(),
                ty: VarTypeRef::Udt("MyType".to_string()),
                array_element: None,
            }],
            return_local: None,
            label_lines: Vec::new(),
            body: vec![
                record_assign(CorePlace::Local(CoreLocalId(1)), "MyType"),
                record_assign(CorePlace::Global(coreir::GlobalId(0)), ""),
            ],
        };
        let prog = CoreProgram {
            globals: vec![CoreGlobal {
                name: "g".to_string(),
                ty: VarTypeRef::Udt("MyType".to_string()),
                array_element: None,
            }],
            procs: vec![proc],
            unit_name: "T".to_string(),
            ..Default::default()
        };
        let oxp = elaborate(&prog).expect("elaborate");
        assert_eq!(verify_program(&oxp), Ok(()));

        let record_ty = CalcTy::Record(RecordLayoutId(0));
        assert_eq!(oxp.record_layouts, vec![fields.clone()]);
        assert_eq!(oxp.globals[0].ty, record_ty);
        let f = &oxp.funcs[0];
        assert_eq!(f.locals[0].ty, record_ty);
        assert_eq!(f.locals[1].ty, record_ty);

        let new_record_tys = f
            .blocks
            .iter()
            .flat_map(|block| block.instrs.iter())
            .filter_map(|inst| match inst {
                CalcInst::NewRecord {
                    dst: CalcPlace::Temp(t),
                    ..
                } => Some(f.temps[t.0].clone()),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(new_record_tys, vec![record_ty.clone(), record_ty]);
    }

    /// `p.x = 1 : y = p.x` over a UDT value exercises RecordSet / RecordGet.
    #[test]
    fn records_elaborate_and_verify() {
        let p_x = || CorePlace::RecordField {
            base: Box::new(CorePlace::Local(CoreLocalId(0))),
            index: 0,
        };
        let body = vec![
            assign(p_x(), CoreValue::Const(CoreConst::I32(1))),
            assign(CorePlace::Local(CoreLocalId(1)), CoreValue::Load(p_x())),
        ];
        let locals = vec![
            CoreLocal {
                name: "p".to_string(),
                ty: VarTypeRef::Udt("mytype".to_string()),
                array_element: None,
            },
            long_local("y"),
        ];
        let prog = program(sub("Main", locals, body));
        let oxp = elaborate(&prog).expect("elaborate");
        assert_eq!(verify_program(&oxp), Ok(()));

        let f = &oxp.funcs[0];
        let has = |pred: fn(&CalcInst) -> bool| f.blocks.iter().any(|b| b.instrs.iter().any(pred));
        assert!(
            has(|i| matches!(i, CalcInst::RecordSet { .. })),
            "expected RecordSet"
        );
        assert!(
            has(|i| matches!(i, CalcInst::RecordGet { .. })),
            "expected RecordGet"
        );
    }

    #[test]
    fn record_array_fields_elaborate_to_fused_ops() {
        let p_arr = || CorePlace::RecordField {
            base: Box::new(CorePlace::Local(CoreLocalId(0))),
            index: 0,
        };
        let p_arr_1 = || CorePlace::Index {
            array: Box::new(p_arr()),
            indices: vec![CoreValue::Const(CoreConst::I32(1))],
        };
        let body = vec![
            assign(p_arr_1(), CoreValue::Const(CoreConst::I32(5))),
            assign(CorePlace::Local(CoreLocalId(1)), CoreValue::Load(p_arr_1())),
        ];
        let locals = vec![
            CoreLocal {
                name: "p".to_string(),
                ty: VarTypeRef::Udt("mytype".to_string()),
                array_element: None,
            },
            long_local("y"),
        ];
        let prog = program(sub("Main", locals, body));
        let oxp = elaborate(&prog).expect("elaborate");
        assert_eq!(verify_program(&oxp), Ok(()));

        let f = &oxp.funcs[0];
        let has = |pred: fn(&CalcInst) -> bool| f.blocks.iter().any(|b| b.instrs.iter().any(pred));
        assert!(
            has(|i| matches!(i, CalcInst::RecordArraySet { .. })),
            "expected RecordArraySet"
        );
        assert!(
            has(|i| matches!(i, CalcInst::RecordArrayGet { .. })),
            "expected RecordArrayGet"
        );
    }

    /// A base-library call lowers to `CallNative { Builtin }`.
    #[test]
    fn native_call_elaborates() {
        let call = CoreValue::Call {
            callee: CoreCallee::Native(NativeImplId::ALL[0]),
            args: vec![CoreArg::ByVal(CoreValue::Const(CoreConst::I32(1)))],
        };
        let prog = program(sub(
            "Main",
            vec![long_local("x")],
            vec![assign(CorePlace::Local(CoreLocalId(0)), call)],
        ));
        let oxp = elaborate(&prog).expect("elaborate");
        assert_eq!(verify_program(&oxp), Ok(()));
        assert!(
            oxp.funcs[0]
                .blocks
                .iter()
                .any(|b| b.instrs.iter().any(|i| matches!(
                    i,
                    CalcInst::CallNative {
                        callee: CalcNativeCallee::Builtin(_),
                        ..
                    }
                ))),
            "expected a CallNative(Builtin)"
        );
    }

    /// `With p : x = .<recv> : End With` and `For Each item In coll : x = item : Next`
    /// exercise the With-receiver temp and the For-Each iterator protocol.
    #[test]
    fn with_and_foreach_elaborate() {
        let x = || CorePlace::Local(CoreLocalId(0));
        let body = vec![
            CoreStmt::With {
                id: 0,
                receiver: CoreValue::Load(CorePlace::Local(CoreLocalId(1))),
                // A direct reference to the With receiver temp.
                body: vec![assign(x(), CoreValue::WithTemp(0))],
            },
            CoreStmt::ForEach {
                item: CorePlace::Local(CoreLocalId(3)),
                item_class: None,
                source: CoreValue::Load(CorePlace::Local(CoreLocalId(2))),
                body: vec![assign(
                    x(),
                    CoreValue::Load(CorePlace::Local(CoreLocalId(3))),
                )],
            },
        ];
        let locals = vec![
            long_local("x"),
            variant_local("p"),
            variant_local("coll"),
            variant_local("item"),
        ];
        let oxp = elaborate(&program(sub("Main", locals, body))).expect("elaborate");
        assert_eq!(verify_program(&oxp), Ok(()));
        let f = &oxp.funcs[0];
        let has = |pred: fn(&CalcInst) -> bool| f.blocks.iter().any(|b| b.instrs.iter().any(pred));
        assert!(
            has(|i| matches!(i, CalcInst::ForEachInit { .. })),
            "expected ForEachInit"
        );
        assert!(
            has(|i| matches!(i, CalcInst::ForEachNext { .. })),
            "expected ForEachNext"
        );
    }

    /// `p = VarPtr(x) : n = Err.Number : Err.Source = "s" : f = AddressOf Main`
    /// lower to Ptr / ErrFieldGet / ErrFieldSet / LoadProcRef.
    #[test]
    fn pointers_errfields_addressof_elaborate() {
        let body = vec![
            assign(
                CorePlace::Local(CoreLocalId(0)),
                CoreValue::Ptr {
                    kind: PtrKind::Var,
                    operand: coreir::CorePtrOperand::Place(CorePlace::Local(CoreLocalId(1))),
                },
            ),
            assign(
                CorePlace::Local(CoreLocalId(2)),
                CoreValue::ErrField(ErrField::Number),
            ),
            CoreStmt::Error(ErrorOp::SetErrField {
                field: ErrField::Source,
                value: CoreValue::Const(CoreConst::Str("s".into())),
            }),
            assign(
                CorePlace::Local(CoreLocalId(3)),
                CoreValue::AddressOf(CoreProcId(0)),
            ),
        ];
        let locals = vec![
            long_local("p"),
            long_local("x"),
            long_local("n"),
            variant_local("f"),
        ];
        let oxp = elaborate(&program(sub("Main", locals, body))).expect("elaborate");
        assert_eq!(verify_program(&oxp), Ok(()));
        let f = &oxp.funcs[0];
        let has = |pred: fn(&CalcInst) -> bool| f.blocks.iter().any(|b| b.instrs.iter().any(pred));
        assert!(
            has(|i| matches!(i, CalcInst::AddrOf { .. })),
            "expected AddrOf"
        );
        assert!(
            has(|i| matches!(i, CalcInst::ErrFieldGet { .. })),
            "expected ErrFieldGet"
        );
        assert!(
            has(|i| matches!(i, CalcInst::ErrFieldSet { .. })),
            "expected ErrFieldSet"
        );
        assert!(
            has(|i| matches!(i, CalcInst::LoadProcRef { .. })),
            "expected LoadProcRef"
        );
    }

    // ── Review-fix regressions ───────────────────────────────────────────────

    /// A `Set` / object-typed assignment emits the `ValidateAssignment` legality check.
    #[test]
    fn set_assignment_emits_validate() {
        let prog = program(sub(
            "Main",
            vec![variant_local("x")],
            vec![CoreStmt::Assign {
                place: CorePlace::Local(CoreLocalId(0)),
                value: CoreValue::Const(CoreConst::Nothing),
                intent: AssignmentIntent::Set,
                target_kind: AssignmentTargetKind::Object,
                target_name: "x".to_string(),
                target_type_name: "Object".to_string(),
            }],
        ));
        let oxp = elaborate(&prog).expect("elaborate");
        assert_eq!(verify_program(&oxp), Ok(()));
        assert!(
            oxp.funcs[0].blocks.iter().any(|b| b
                .instrs
                .iter()
                .any(|i| matches!(i, CalcInst::ValidateAssignment { .. }))),
            "Set assignment must emit ValidateAssignment"
        );
    }

    /// A `Let` assignment of a statically object-valued source (notably `Nothing`) into
    /// a Variant still needs the legality check so runtime error 91 can be caught by
    /// `On Error Resume Next` before the store overwrites the old value.
    #[test]
    fn let_variant_nothing_assignment_emits_validate() {
        let prog = program(sub(
            "Main",
            vec![variant_local("x")],
            vec![CoreStmt::Assign {
                place: CorePlace::Local(CoreLocalId(0)),
                value: CoreValue::Const(CoreConst::Nothing),
                intent: AssignmentIntent::Let,
                target_kind: AssignmentTargetKind::Variant,
                target_name: "x".to_string(),
                target_type_name: "Variant".to_string(),
            }],
        ));
        let oxp = elaborate(&prog).expect("elaborate");
        assert_eq!(verify_program(&oxp), Ok(()));
        assert!(
            oxp.funcs[0].blocks.iter().any(|b| b
                .instrs
                .iter()
                .any(|i| matches!(i, CalcInst::ValidateAssignment { .. }))),
            "Let Variant = Nothing must emit ValidateAssignment"
        );
    }

    /// A call in statement position is lowered with no result destination.
    #[test]
    fn statement_call_has_no_result_dst() {
        let prog = program(sub(
            "Main",
            Vec::new(),
            vec![CoreStmt::Eval(CoreValue::Call {
                callee: CoreCallee::VbaProc {
                    proc: CoreProcId(0),
                },
                args: Vec::new(),
            })],
        ));
        let oxp = elaborate(&prog).expect("elaborate");
        assert!(
            oxp.funcs[0].blocks.iter().any(|b| b
                .instrs
                .iter()
                .any(|i| matches!(i, CalcInst::CallProc { dst: None, .. }))),
            "a statement call must have no result destination"
        );
    }

    /// A duplicate label definition is rejected (not a debug-assert / silent overwrite).
    #[test]
    fn duplicate_label_is_rejected() {
        let prog = program(sub(
            "Main",
            Vec::new(),
            vec![
                CoreStmt::Label(coreir::LabelId(0)),
                CoreStmt::Label(coreir::LabelId(0)),
            ],
        ));
        let err = elaborate(&prog).expect_err("duplicate label");
        assert!(matches!(err, ElaborateError::Malformed(_)), "got {err:?}");
    }

    /// Reading an out-of-range local is a clean error, not a panic.
    #[test]
    fn out_of_range_local_read_is_rejected() {
        let prog = program(sub(
            "Main",
            vec![variant_local("x")],
            vec![assign(
                CorePlace::Local(CoreLocalId(0)),
                CoreValue::Load(CorePlace::Local(CoreLocalId(99))),
            )],
        ));
        let err = elaborate(&prog).expect_err("out-of-range local");
        assert!(matches!(err, ElaborateError::Malformed(_)), "got {err:?}");
    }

    /// The verifier range-checks an `AddressOf` (`LoadProcRef`) proc index.
    #[test]
    fn verifier_catches_out_of_range_addressof() {
        let prog = program(sub(
            "Main",
            vec![variant_local("f")],
            vec![assign(
                CorePlace::Local(CoreLocalId(0)),
                CoreValue::AddressOf(CoreProcId(99)),
            )],
        ));
        // Elaboration does not range-check proc ids; the verifier does.
        let oxp = elaborate(&prog).expect("elaborate");
        let errs = verify_program(&oxp).expect_err("dangling AddressOf proc");
        assert!(
            errs.iter()
                .any(|e| matches!(e, VerifyError::BadProcRef { proc: 99, .. })),
            "expected BadProcRef, got {errs:?}"
        );
    }
}
