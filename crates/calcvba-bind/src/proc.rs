//! Binding one procedure: stand up the per-proc `ProcLower` over the proc's
//! frame skeleton and walk its body block into `CoreStmt`s.

use std::collections::{HashMap, HashSet};

use calcvba_bundle::coreir::{
    CoreClass, CoreClassMethod, CoreLocal, CoreParam, CorePlace, CoreProc, CoreStmt, CoreValue,
    LocalId, ProcId,
};
use calcvba_bundle::{AssignmentIntent, AssignmentTargetKind, ProcedureKind, ProjectMemberKind};
use calcvba_symbol::manifest::ModuleKind;
use calcvba_symbol::model::{ScopeKind, SymbolImpl, SymbolKind, Visibility, fold_identifier};
use calcvba_symbol::signature::VarTypeRef;
use calcvba_syntax::{SyntaxKind, SyntaxNode};

use crate::error::BindError;
use crate::ids::{
    ProcInfo, module_compare_mode, module_default_type_rules, module_option_base,
    module_option_explicit,
};
use crate::{Lower, LowerContext, ProcLower};

impl<'a> Lower<'a> {
    fn lower_with(&'a self, info: LowerContext, locals: Vec<CoreLocal>) -> ProcLower<'a> {
        ProcLower {
            g: self,
            info,
            locals,
            implicit_local_of: HashMap::new(),
            with_stack: Vec::new(),
            loop_stack: Vec::new(),
            next_with_temp: 0,
            labels: HashMap::new(),
            label_order: Vec::new(),
            label_ref_spans: HashMap::new(),
            defined_labels: HashSet::new(),
            label_lines: Vec::new(),
            module: None,
            source_module: None,
            statement_span: None,
            then_part_end: None,
            block_lead: None,
            bound_ahead: None,
        }
    }

    pub(crate) fn proc_lower(&'a self, info: &ProcInfo) -> ProcLower<'a> {
        self.lower_with(LowerContext::from_proc(info), info.locals.clone())
    }

    /// Allocations for module-level **fixed-size array globals** (`Dim g(1 To 3)` at
    /// module scope), run once per VM session before user code. Each declaration is
    /// resolved in its declaring module's scope, so `Private` globals are visible
    /// exactly where VBA makes them visible. A dynamic `Dim g()` global is skipped.
    /// Only the active project's modules contribute.
    pub(crate) fn module_global_array_inits(&'a self) -> Result<Vec<CoreStmt>, BindError> {
        let mut out = Vec::new();
        for module in self.env.modules() {
            // Class-module declarations are per-instance *fields*, not bundle
            // globals: a `Private p As SomeUdt` resolves only through `Me` (a
            // `CorePlace::Field`), which a module initializer cannot reach
            // (`me_local = None`). Each class field's default record-init is
            // emitted per-instance into its `Class_Initialize` prologue instead
            // (see `class_field_record_inits`).
            if matches!(
                module.module_kind,
                ModuleKind::Class | ModuleKind::Document | ModuleKind::Form
            ) {
                continue;
            }
            let module_info = LowerContext::from_module(
                module.module_name,
                module.module_scope,
                module_compare_mode(module.syntax),
                module_option_base(module.syntax),
            );
            let mut pl = self.lower_with(module_info, Vec::new());
            self.sites.enter_module(Some(module.module_name));
            for node in module.syntax.child_nodes() {
                if node.kind() == SyntaxKind::DimStmt {
                    self.sites.clear();
                    match pl.bind_dim(node) {
                        Ok(stmts) => out.extend(stmts),
                        Err(error) => {
                            self.sites.note_node(node, &error);
                            self.tolerate(error)?;
                        }
                    }
                }
            }
            self.sites.enter_module(None);
        }
        Ok(out)
    }

    /// Allocate every procedure's `Static` array/record locals exactly once, at
    /// program entry. A proc's static declarators resolve to bundle globals, so
    /// the `ReDim`/record-init runs from the entry prologue but targets the
    /// persistent global; the per-call prologue skips them
    /// ([`ProcLower::bind_dim`]). Bound in each declaring proc's own lower
    /// context so its static symbols resolve. `decls` is in `ids.procs` order.
    pub(crate) fn static_local_inits(
        &'a self,
        decls: &[SyntaxNode<'a>],
        unavailable: &[bool],
    ) -> Result<Vec<CoreStmt>, BindError> {
        let mut out = Vec::new();
        for (index, ((info, decl), unavailable)) in self
            .ids
            .procs
            .iter()
            .zip(decls)
            .zip(unavailable)
            .enumerate()
        {
            if *unavailable {
                continue;
            }
            let Some(block) = decl.body_block() else {
                continue;
            };
            self.sites
                .enter_module(self.proc_modules.get(index).copied());
            let mut pl = self.proc_lower(info);
            if let Err(error) = walk_static_dims(&mut pl, block, &mut out) {
                self.tolerate_in_proc(*decl, error)?;
            }
            self.sites.enter_module(None);
        }
        Ok(out)
    }

    pub(crate) fn bind_proc_body(
        &'a self,
        info: &'a ProcInfo,
        decl: SyntaxNode<'a>,
        module: u32,
        source_module: Option<u32>,
    ) -> Result<BoundProcBody, BindError> {
        let mut pl = self.proc_lower(info);
        pl.module = Some(module);
        pl.source_module = source_module;
        // A debug compilation stops on the declaration line on entry and on the `End` line.
        let header = pl.line_stop(crate::source::statement_span(decl));
        let end = pl.line_stop(crate::source::end_span(decl));
        let body = match decl.body_block() {
            Some(block) => {
                // A class's `Class_Initialize` runs once per instance, before any
                // user code: prepend the default record-init of each per-instance
                // UDT-typed field (`Private m_Results As OcrResults`), resolved in
                // this member's frame (where `Me` exists), so the scalar UDT field
                // is a default record rather than `Empty`.
                let mut stmts = self.tolerated_in_proc(decl, pl.class_field_record_inits())?;
                // VBA hoists declarations: a fixed-size array `Dim` allocates once at
                // proc entry, before any statement (so a `Dim` in a loop or after its
                // first use still works), then the body runs.
                stmts.extend(self.tolerated_in_proc(decl, pl.function_return_default_init())?);
                stmts.extend(self.tolerated_in_proc(decl, pl.collect_fixed_array_inits(block))?);
                stmts.extend(header);
                pl.block_lead = crate::source::header_colon(decl);
                stmts.extend(pl.bind_block(block)?);
                stmts.extend(end);
                stmts
            }
            None => header.into_iter().chain(end).collect(),
        };
        if self.collector.is_some() {
            pl.collect_undefined_labels();
        } else {
            pl.validate_label_refs()?;
        }
        let mut implicit_locals: Vec<LocalId> = pl.implicit_local_of.values().copied().collect();
        implicit_locals.sort_by_key(|local| local.0);
        Ok(BoundProcBody {
            body,
            label_lines: pl.label_lines,
            locals: pl.locals,
            implicit_locals,
        })
    }

    /// A procedure prologue's statements, or none when an analysis recorded
    /// its error (see [`Lower::tolerate_in_proc`]).
    fn tolerated_in_proc(
        &self,
        decl: SyntaxNode<'_>,
        result: Result<Vec<CoreStmt>, BindError>,
    ) -> Result<Vec<CoreStmt>, BindError> {
        result.or_else(|error| self.tolerate_in_proc(decl, error).map(|()| Vec::new()))
    }

    pub(crate) fn attach_synthetic_class_initializers(
        &'a self,
        classes: &mut [CoreClass],
        procs: &mut Vec<CoreProc>,
    ) -> Result<(), BindError> {
        for module in self.env.modules() {
            let Some(display) = crate::ids::class_name_for(self.manifest, module.module_name)
            else {
                continue;
            };
            let Some(&class_id) = self.ids.class_of.get(&fold_identifier(&display)) else {
                continue;
            };
            let class = classes
                .get_mut(class_id.0)
                .ok_or_else(|| BindError::Malformed(format!("unknown class `{display}`")))?;
            if class.initialize.is_some() {
                continue;
            }
            let Some(proc) =
                self.synthetic_class_initialize_proc(module.module_scope, module.syntax, &display)?
            else {
                continue;
            };
            let proc_id = calcvba_bundle::coreir::ProcId(procs.len());
            procs.push(proc);
            class.initialize = Some(proc_id);
        }
        Ok(())
    }

    /// Give each `Public WithEvents` variable of a class the accessors that a late-bound caller
    /// finds it by: `Form.TextBox1` where `Form` is an Object. Its value is kept beside the
    /// instance's fields, with the event routes, so it can't be a field that is read directly.
    pub(crate) fn attach_event_variable_accessors(
        &self,
        classes: &mut [CoreClass],
        procs: &mut Vec<CoreProc>,
    ) -> Result<(), BindError> {
        for module in self.env.modules() {
            let Some(class) = crate::ids::class_name_for(self.manifest, module.module_name)
                .and_then(|name| self.ids.class_of.get(&fold_identifier(&name)).copied())
                .and_then(|id| classes.get_mut(id.0))
            else {
                continue;
            };
            let symbols = &self.env.symbols;
            for id in symbols.symbols_in_scope(module.module_scope)? {
                let (Some(symbol), Some(&binding)) =
                    (symbols.symbol(id), self.ids.withevents_binding_of.get(&id))
                else {
                    continue;
                };
                if symbol.visibility != Some(Visibility::Public) {
                    continue;
                }
                let name = symbols
                    .name(symbol.name)
                    .map(|name| name.first_spelling.clone())
                    .unwrap_or_default();
                let ty = match &symbol.imp {
                    SymbolImpl::DeclaredType(ty) => {
                        crate::ids::normalize_declared_type(self.env, ty.clone())
                    }
                    _ => VarTypeRef::Variant,
                };
                let dispid = class
                    .methods
                    .iter()
                    .filter_map(|method| method.dispid)
                    .chain(class.fields.iter().filter_map(|field| field.dispid))
                    .fold(0x6003_0000, |next, own| next.max(own.saturating_add(1)));
                let slot = class
                    .methods
                    .iter()
                    .filter_map(|method| method.vtable_slot)
                    .chain(class.fields.iter().flat_map(|field| {
                        [
                            field.get_vtable_slot,
                            field.put_vtable_slot,
                            field.putref_vtable_slot,
                        ]
                        .into_iter()
                        .flatten()
                    }))
                    .fold(7, |next: u16, own| next.max(own.saturating_add(1)));
                for (at, kind) in [
                    ProjectMemberKind::PropertyGet,
                    ProjectMemberKind::PropertySet,
                ]
                .into_iter()
                .enumerate()
                {
                    class.methods.push(CoreClassMethod {
                        externally_visible: true,
                        name: name.clone(),
                        kind,
                        proc: ProcId(procs.len()),
                        dispid: Some(dispid),
                        vtable_slot: Some(slot.saturating_add(at as u16)),
                        is_default_member: false,
                        is_enumerator_member: false,
                    });
                    procs.push(event_variable_accessor(&name, &ty, binding, kind));
                }
            }
        }
        Ok(())
    }

    fn synthetic_class_initialize_proc(
        &'a self,
        module_scope: calcvba_symbol::model::ScopeId,
        module_syntax: SyntaxNode<'a>,
        class_name: &str,
    ) -> Result<Option<CoreProc>, BindError> {
        let params = vec![CoreParam {
            default: None,
            name: "Me".to_string(),
            ty: VarTypeRef::Variant,
            optional: false,
            by_ref: false,
            variadic: false,
        }];
        let mut pl = self.lower_with(
            LowerContext::synthetic_class_initialize(
                module_scope,
                module_syntax,
                class_name,
                params.len(),
            ),
            Vec::new(),
        );
        let body = pl.class_field_record_inits()?;
        if body.is_empty() {
            return Ok(None);
        }
        Ok(Some(CoreProc {
            module: String::new(),
            name: "Class_Initialize".to_string(),
            kind: ProcedureKind::Sub,
            params,
            locals: pl.locals,
            return_local: None,
            label_lines: Vec::new(),
            body,
        }))
    }
}

/// The procedure that reads, or sets, the `WithEvents` variable `name` of its instance.
fn event_variable_accessor(
    name: &str,
    ty: &VarTypeRef,
    binding: i32,
    kind: ProjectMemberKind,
) -> CoreProc {
    let param = |name: &str, ty: VarTypeRef| CoreParam {
        default: None,
        name: name.to_string(),
        ty,
        optional: false,
        by_ref: false,
        variadic: false,
    };
    let variable = CorePlace::WithEvents {
        owner: Box::new(CoreValue::Load(CorePlace::Local(LocalId(0)))),
        binding,
    };
    let other = CorePlace::Local(LocalId(1));
    let reads = kind == ProjectMemberKind::PropertyGet;
    let (place, value) = if reads {
        (other, CoreValue::Load(variable))
    } else {
        (variable, CoreValue::Load(other))
    };
    let mut params = vec![param("Me", VarTypeRef::Variant)];
    let mut locals = Vec::new();
    if reads {
        locals.push(CoreLocal {
            name: name.to_string(),
            ty: ty.clone(),
            array_element: None,
        });
    } else {
        params.push(param("Value", ty.clone()));
    }
    CoreProc {
        module: String::new(),
        name: name.to_string(),
        kind: if reads {
            ProcedureKind::PropertyGet
        } else {
            ProcedureKind::PropertySet
        },
        params,
        locals,
        return_local: reads.then_some(LocalId(1)),
        label_lines: Vec::new(),
        body: vec![CoreStmt::Assign {
            place,
            value,
            intent: AssignmentIntent::Set,
            target_kind: AssignmentTargetKind::Object,
            target_name: name.to_string(),
            target_type_name: match ty {
                VarTypeRef::Object(class) => class.clone(),
                _ => "Object".to_string(),
            },
        }],
    }
}

pub(crate) struct BoundProcBody {
    pub body: Vec<CoreStmt>,
    pub label_lines: Vec<Option<i32>>,
    pub locals: Vec<CoreLocal>,
    /// Frame slots of variables used without a declaration, in slot order.
    pub implicit_locals: Vec<LocalId>,
}

impl<'a> ProcLower<'a> {
    pub(crate) fn unavailable_type_library_in(&self, node: SyntaxNode<'_>) -> Option<String> {
        self.portability_value_type(node)
            .and_then(|ty| self.g.env.unavailable_type_library_for(&ty))
            .or_else(|| {
                node.child_nodes()
                    .into_iter()
                    .find_map(|child| self.unavailable_type_library_in(child))
            })
    }

    fn portability_value_type(&self, node: SyntaxNode<'_>) -> Option<VarTypeRef> {
        let binding = match node.kind() {
            SyntaxKind::TypeRef | SyntaxKind::NewExpr => {
                return Some(calcvba_symbol::scanner::type_ref_node(node));
            }
            SyntaxKind::IdentExpr if node.ident_is_me() => {
                return self.info.class_name.clone().map(VarTypeRef::Object);
            }
            SyntaxKind::IdentExpr => self.resolve(node.ident_name_token()?.text)?,
            SyntaxKind::MemberExpr if !node.member_is_bang() => {
                let name = node.member_name_token()?.text;
                if let Some(binding) = self.qualified_namespace_member_binding(node, name) {
                    binding
                } else {
                    let receiver = self.portability_value_type(node.member_receiver()?)?;
                    if let VarTypeRef::Udt(udt) = &receiver {
                        let (_, field) = self.g.env.udt_field(udt, name)?;
                        return Some(field.clone());
                    }
                    self.resolve_member(&receiver, name, None)?
                }
            }
            SyntaxKind::IndexExpr => {
                return match self.portability_value_type(node.index_base()?)? {
                    VarTypeRef::Array(element) | VarTypeRef::FixedArray { element, .. } => {
                        Some(*element)
                    }
                    _ => None,
                };
            }
            _ => return None,
        };
        binding.symbol.map(|symbol| self.symbol_type(symbol))
    }

    /// The per-instance field allocations for this proc, when it is a class's
    /// `Class_Initialize`: one `NewRecord` (recursing into nested scalar-UDT
    /// subfields) per module-level UDT-typed instance field, and one `ReDim` per
    /// fixed-size array field. Empty for any other proc — including a class proc that
    /// is not `Class_Initialize`, and a class with neither kind of field.
    ///
    /// These are emitted here (not as bundle globals) because a class field is
    /// reached through `Me` (`CorePlace::Field`), which only exists inside a class
    /// member's frame. Fields are visited in symbol order (stable) and resolved by
    /// name in this member's context, so `place_by_name` returns the field place.
    fn class_field_record_inits(&mut self) -> Result<Vec<CoreStmt>, BindError> {
        // Only a class's `Class_Initialize` materializes instance fields.
        if self.info.class_name.is_none()
            || !fold_identifier(&self.info.name).eq("class_initialize")
        {
            return Ok(Vec::new());
        }
        // The class field symbols live in the module scope (the proc scope's parent).
        let Some(module_scope) = self.class_member_module_scope() else {
            return Ok(Vec::new());
        };
        // Collect (folded field name, declared type) for each module-level Field, so
        // the symbol-table borrow is released before binding (which borrows `self`).
        let fields: Vec<String> = self
            .g
            .env
            .symbols
            .symbols_in_scope(module_scope)
            .map_err(|e| BindError::Malformed(format!("{e:?}")))?
            .into_iter()
            .filter_map(|sym_id| {
                let sym = self.g.env.symbols.symbol(sym_id)?;
                if sym.kind != SymbolKind::Field {
                    return None;
                }
                let SymbolImpl::DeclaredType(ty) = &sym.imp else {
                    return None;
                };
                // Scalar UDT fields need a default record and fixed-length strings their
                // NULs; fixed-size array fields are allocated below, and dynamic ones by
                // `ReDim`.
                if !matches!(
                    self.g.resolve_udt_type(ty.clone()),
                    VarTypeRef::Udt(_) | VarTypeRef::FixedString(_)
                ) {
                    return None;
                }
                Some(self.g.env.symbols.name(sym.name)?.first_spelling.clone())
            })
            .collect();
        let mut out = Vec::new();
        for name in fields {
            out.extend(self.udt_record_init(&name)?);
            out.extend(self.default_value_init(&name)?);
        }
        let syntax = self
            .g
            .env
            .modules()
            .find(|module| module.module_scope == module_scope)
            .map(|module| module.syntax);
        for declaration in syntax.into_iter().flat_map(|syntax| syntax.child_nodes()) {
            if declaration.kind() == SyntaxKind::DimStmt {
                out.extend(self.fixed_array_inits(declaration)?);
            }
        }
        Ok(out)
    }

    fn class_member_module_scope(&self) -> Option<calcvba_symbol::model::ScopeId> {
        let scope = self
            .g
            .env
            .symbols
            .scopes()
            .iter()
            .find(|s| s.id == self.info.proc_scope)?;
        match scope.kind {
            ScopeKind::Procedure => scope.parent,
            ScopeKind::Module => Some(scope.id),
            _ => None,
        }
    }
}

impl LowerContext {
    fn synthetic_class_initialize(
        module_scope: calcvba_symbol::model::ScopeId,
        module_syntax: SyntaxNode<'_>,
        class_name: &str,
        param_count: usize,
    ) -> Self {
        Self {
            name: "Class_Initialize".to_string(),
            proc_scope: module_scope,
            local_of: HashMap::new(),
            param_count,
            param_array: None,
            return_local: None,
            return_type: VarTypeRef::Variant,
            class_name: Some(class_name.to_string()),
            me_local: Some(calcvba_bundle::coreir::LocalId(0)),
            compare_mode: module_compare_mode(module_syntax),
            option_base: module_option_base(module_syntax),
            option_explicit: module_option_explicit(module_syntax),
            default_types: module_default_type_rules(module_syntax),
        }
    }
}

/// Walk a proc body emitting the once-per-program allocation of each `Static`
/// array/record declarator (`ProcLower::bind_static_dim` filters to statics).
fn walk_static_dims<'a>(
    pl: &mut ProcLower<'a>,
    node: SyntaxNode<'a>,
    out: &mut Vec<CoreStmt>,
) -> Result<(), BindError> {
    if node.kind() == SyntaxKind::DimStmt {
        out.extend(pl.bind_static_dim(node)?);
    }
    for child in node.child_nodes_with(&[SyntaxKind::DimStmt]) {
        walk_static_dims(pl, child, out)?;
    }
    Ok(())
}
