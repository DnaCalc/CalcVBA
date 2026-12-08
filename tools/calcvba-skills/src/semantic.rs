//! The binder's semantic model of each project
//! (`calcvba_bind::analyze_program`): every name the compiler binds, linked to
//! a symbol with a stable key. References, call hierarchies and rename read
//! uses from here, so they agree with what the compiler compiles.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use calcvba_bind::{SemanticModel, SemanticSymbol, SemanticSymbolKind, SourceLocation};
use calcvba_language_service::{Location, ModuleId, ProjectId, TextRange};
use calcvba_symbol::CatalogTypeLibResolver;
use calcvba_symbol::model::{SymbolKind, fold_identifier};
use calcvba_symbol::signature::VarTypeRef;

use crate::session::Session;

/// Each project's model, made when first asked for and dropped when a module
/// text changes.
#[derive(Default)]
pub struct ModelCache(RefCell<BTreeMap<ProjectId, Rc<SemanticModel>>>);

impl ModelCache {
    pub fn clear(&self) {
        self.0.borrow_mut().clear();
    }
}

impl Session {
    /// The binder's model of `project` as its modules are now.
    pub(crate) fn model(&self, project: ProjectId) -> Rc<SemanticModel> {
        if let Some(model) = self.models.0.borrow().get(&project) {
            return model.clone();
        }
        let model = Rc::new(calcvba_bind::analyze_program(
            &self.ws.compiler_manifest(project),
            &CatalogTypeLibResolver,
            self.ws.portability_mode(project),
        ));
        self.models.0.borrow_mut().insert(project, model.clone());
        model
    }
}

/// The symbol named at `offset` of `module`: what a bound name there refers
/// to, or what is declared there.
pub(crate) fn symbol_at(
    session: &Session,
    module: ModuleId,
    offset: u32,
) -> Option<SemanticSymbol> {
    let project = session.ws.module_project(module)?;
    let name = session.ws.module_name(module)?;
    session
        .model(project)
        .symbol_at(session.ws.project_name(project), name, offset)
        .cloned()
}

/// The symbol of a module (`project.module`).
pub(crate) fn module_symbol(session: &Session, module: ModuleId) -> Option<SemanticSymbol> {
    let project = session.ws.module_project(module)?;
    let key = format!(
        "{}.{}",
        fold_identifier(session.ws.project_name(project)),
        fold_identifier(session.ws.module_name(module)?)
    );
    session
        .model(project)
        .symbols
        .iter()
        .find(|s| s.key.as_str() == key)
        .cloned()
}

/// The module a module's symbol (`project.module`) stands for.
pub(crate) fn module_of(session: &Session, symbol: &SemanticSymbol) -> Option<ModuleId> {
    if !matches!(
        symbol.kind,
        SemanticSymbolKind::Declared(SymbolKind::Module | SymbolKind::Class)
    ) || symbol.key.as_str().split('.').count() != 2
    {
        return None;
    }
    let project = project_of_key(session, symbol.key.as_str())?;
    own_module(session, project, &symbol.name)
}

/// What a symbol is, a module by its module kind (`module`, `class`, ...).
pub(crate) fn kind_of(session: &Session, symbol: &SemanticSymbol) -> &'static str {
    match module_of(session, symbol) {
        Some(module) => session.module_kind_name(module),
        None => kind_name(symbol),
    }
}

/// The workspace project a key's declaration path starts with.
fn project_of_key(session: &Session, key: &str) -> Option<ProjectId> {
    let first = key.split('.').next()?;
    session
        .projects
        .iter()
        .copied()
        .find(|p| fold_identifier(session.ws.project_name(*p)) == first)
}

/// Where a symbol is declared in the workspace's source, if it is.
pub(crate) fn declaration(session: &Session, symbol: &SemanticSymbol) -> Option<Location> {
    let declared = symbol.declaration.as_ref()?;
    Some(Location {
        module: location_module(session, declared)?,
        range: TextRange::new(declared.span.start, declared.span.end),
    })
}

/// Every bound use of the symbol with `key` in the workspace's projects, in
/// module and text order. An implicit variable's first use is its
/// declaration, and is a use too.
pub(crate) fn uses(session: &Session, symbol: &SemanticSymbol) -> Vec<Location> {
    let mut out = BTreeSet::new();
    for &project in &session.projects {
        let model = session.model(project);
        for reference in model.references_to(&symbol.key) {
            if let Some(module) = location_module(session, &reference.location) {
                let span = reference.location.span;
                out.insert(Location {
                    module,
                    range: TextRange::new(span.start, span.end),
                });
            }
        }
    }
    if symbol.kind == SemanticSymbolKind::ImplicitVariable
        && let Some(location) = declaration(session, symbol)
    {
        out.insert(location);
    }
    out.into_iter().collect()
}

/// `project`'s own module called `name`.
fn own_module(session: &Session, project: ProjectId, name: &str) -> Option<ModuleId> {
    session
        .ws
        .module_by_name(project, name)
        .filter(|m| session.ws.module_project(*m) == Some(project))
}

/// The workspace module a semantic location is in.
pub(crate) fn location_module(session: &Session, location: &SourceLocation) -> Option<ModuleId> {
    let project = session.projects.iter().copied().find(|p| {
        session
            .ws
            .project_name(*p)
            .eq_ignore_ascii_case(&location.project)
    })?;
    own_module(session, project, &location.module)
}

/// Whether a symbol is a value (variable, constant, field, parameter) or a
/// label: nothing a call can name.
pub(crate) fn is_value(symbol: &SemanticSymbol) -> bool {
    match symbol.kind {
        SemanticSymbolKind::Declared(kind) => matches!(
            kind,
            SymbolKind::Field
                | SymbolKind::WithEventsField
                | SymbolKind::Parameter
                | SymbolKind::Local
                | SymbolKind::StaticLocal
                | SymbolKind::Const
                | SymbolKind::EnumMember
                | SymbolKind::LibraryConst
        ),
        SemanticSymbolKind::ImplicitVariable
        | SemanticSymbolKind::Label
        | SemanticSymbolKind::UdtField => true,
        SemanticSymbolKind::External
        | SemanticSymbolKind::LateBound
        | SemanticSymbolKind::Project => false,
    }
}

/// Whether a symbol is a type or a container of members.
pub(crate) fn is_type(symbol: &SemanticSymbol) -> bool {
    matches!(
        symbol.kind,
        SemanticSymbolKind::Project
            | SemanticSymbolKind::Declared(
                SymbolKind::Project
                    | SymbolKind::Module
                    | SymbolKind::Class
                    | SymbolKind::Type
                    | SymbolKind::Enum
                    | SymbolKind::PredeclaredObject
            )
    )
}

pub(crate) fn kind_name(symbol: &SemanticSymbol) -> &'static str {
    match symbol.kind {
        SemanticSymbolKind::Declared(kind) => match kind {
            SymbolKind::Project => "project",
            SymbolKind::Module => "module",
            SymbolKind::Class => "class",
            SymbolKind::Type => "type",
            SymbolKind::Enum => "enum",
            SymbolKind::EnumMember => "enum_member",
            SymbolKind::Procedure => "sub",
            SymbolKind::Function => "function",
            SymbolKind::Property => "property",
            SymbolKind::Event => "event",
            SymbolKind::Field | SymbolKind::WithEventsField => "field",
            SymbolKind::Parameter => "parameter",
            SymbolKind::Local | SymbolKind::StaticLocal => "local",
            SymbolKind::Const => "const",
            SymbolKind::LibraryConst => "library_const",
            SymbolKind::LibraryProc | SymbolKind::StructuralIntrinsic => "library_function",
            SymbolKind::PredeclaredObject => "library_object",
            SymbolKind::ComMember => "library_member",
            SymbolKind::ComEvent => "library_event",
        },
        SemanticSymbolKind::ImplicitVariable => "implicit_variable",
        SemanticSymbolKind::Label => "label",
        SemanticSymbolKind::UdtField => "type_field",
        SemanticSymbolKind::External => "library_member",
        SemanticSymbolKind::LateBound => "late_bound",
        SemanticSymbolKind::Project => "project",
    }
}

/// A declared type as VBA writes it: a class, type or enum of the
/// workspace by its declared name, a library class as the binder folds it.
pub(crate) fn type_name(session: &Session, ty: &VarTypeRef) -> String {
    match ty {
        VarTypeRef::Builtin(builtin) => format!("{builtin:?}"),
        VarTypeRef::Object(name) | VarTypeRef::Udt(name) => session
            .projects
            .iter()
            .find_map(|p| {
                session
                    .model(*p)
                    .symbols
                    .iter()
                    .find(|s| is_type(s) && s.name.eq_ignore_ascii_case(name))
                    .map(|s| s.name.clone())
            })
            .unwrap_or_else(|| name.clone()),
        VarTypeRef::Variant => "Variant".to_string(),
        VarTypeRef::Array(element) | VarTypeRef::FixedArray { element, .. } => {
            format!("{}()", type_name(session, element))
        }
        VarTypeRef::FixedString(len) => format!("String * {len}"),
    }
}
