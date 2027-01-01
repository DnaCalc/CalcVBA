//! Symbols: what names refer to, with ids that stay the same across edits.
//!
//! A symbol is the binder's: each name is linked to the symbol the compiler
//! binds it to. A symbol's id is its kind and the
//! binder's key, the folded declaration path: the project, module,
//! procedure and `Type`/`Enum` that contain the declaration, then its own
//! name (`variable:vbaproject.module1.main.total`). A library member is
//! keyed by its library or type and its name (`library_function:vba.msgbox`),
//! a member called late-bound by `*.` and its name. The id does not depend
//! on where the declaration is in the text, so it survives edits that keep
//! the declaration's name and container. Ids are compared
//! case-insensitively.

use calcvba_bind::SemanticSymbol;
use calcvba_symbol::model::fold_identifier;
use calcvba_symbol::signature::VarTypeRef;
use calcvba_syntax::SyntaxKind;

use crate::bound::{key_of_id, symbol_id};
use crate::navigate::{Location, NameKind};
use crate::resolve::{Resolver, is_name, is_proc_decl, walk_with_path};
use crate::syntax::name_text;
use crate::text::TextRange;
use crate::workspace::{ModuleId, ProjectId, Solution};

/// A declared thing that names refer to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Symbol {
    /// `<kind>:<qualified name>`, stable across edits that keep the
    /// declaration's name, kind and place.
    pub id: String,
    /// The open project that declares it, or that it is; `None` for a
    /// library's symbol. An id names a project by its name alone, so the
    /// two together name the symbol among projects of one name.
    pub project: Option<ProjectId>,
    /// The name as declared.
    pub name: String,
    pub kind: NameKind,
    /// The qualified name of what contains the declaration
    /// (`VBAProject.Module1.Main`); `None` for a project or a bare library name.
    pub container: Option<String>,
    /// Where the declared name is; `None` for library members. A module's
    /// declaration is the empty range at its start.
    pub declaration: Option<Location>,
    /// The declared type (`Variant` when none is written), or a function's or
    /// property's result type.
    pub type_name: Option<String>,
    /// The declaration as written: its header line, or for a variable its
    /// declaring keyword and declarator.
    pub declaration_text: Option<String>,
}

impl NameKind {
    /// The kind as symbol ids and the service protocol spell it.
    pub fn as_str(self) -> &'static str {
        match self {
            NameKind::Project => "project",
            NameKind::Module => "module",
            NameKind::Class => "class",
            NameKind::Type => "type",
            NameKind::Enum => "enum",
            NameKind::EnumMember => "enum_member",
            NameKind::Sub => "sub",
            NameKind::Function => "function",
            NameKind::Property => "property",
            NameKind::Event => "event",
            NameKind::Declare => "declare",
            NameKind::Field => "field",
            NameKind::Variable => "variable",
            NameKind::Parameter => "parameter",
            NameKind::Const => "const",
            NameKind::Label => "label",
            NameKind::LibraryFunction => "library_function",
            NameKind::LibraryObject => "library_object",
            NameKind::LibraryConst => "library_const",
            NameKind::Library => "library",
        }
    }

    /// The kind spelled `text` (as [`NameKind::as_str`] spells it).
    pub fn parse(text: &str) -> Option<NameKind> {
        ALL_KINDS
            .iter()
            .copied()
            .find(|k| k.as_str().eq_ignore_ascii_case(text))
    }
}

const ALL_KINDS: &[NameKind] = &[
    NameKind::Project,
    NameKind::Module,
    NameKind::Class,
    NameKind::Type,
    NameKind::Enum,
    NameKind::EnumMember,
    NameKind::Sub,
    NameKind::Function,
    NameKind::Property,
    NameKind::Event,
    NameKind::Declare,
    NameKind::Field,
    NameKind::Variable,
    NameKind::Parameter,
    NameKind::Const,
    NameKind::Label,
    NameKind::LibraryFunction,
    NameKind::LibraryObject,
    NameKind::LibraryConst,
    NameKind::Library,
];

impl Solution {
    /// The name at `offset` (its range) and the symbol it refers to.
    pub fn symbol_at(&self, module: ModuleId, offset: u32) -> Option<(TextRange, Symbol)> {
        let bound = self.bound_at(module, offset)?;
        Some((bound.range, self.symbol_of(bound.project, &bound.symbol)))
    }

    /// Every declaration in `module`, in text order: its procedures,
    /// variables, constants, parameters, labels, Types and their fields,
    /// Enums and their members, events and Declares, and the implicit
    /// locals (declared by their first use). A declaration the compiler
    /// rejects declares nothing; the others are listed all the same.
    pub fn declared_symbols(&self, module: ModuleId) -> Vec<Symbol> {
        let Some(project) = self.module_project(module) else {
            return Vec::new();
        };
        let analysis = self.analysis(project);
        // Not the environment's name alone: a rejected declaration leaves a
        // project without the strict environment, but not without its symbols.
        let scanned = self.scanned_module_name(module);
        let project_name = self.project_name(project);
        let mut declared: Vec<_> = analysis
            .semantic(self)
            .symbols
            .iter()
            .filter(|s| {
                s.declaration.as_ref().is_some_and(|d| {
                    d.project.eq_ignore_ascii_case(project_name)
                        && d.module.eq_ignore_ascii_case(&scanned)
                        && d.span.start < d.span.end
                })
            })
            .collect();
        declared.sort_by_key(|s| s.declaration.as_ref().map(|d| d.span.start));
        declared
            .into_iter()
            .map(|s| self.symbol_of(project, s))
            .collect()
    }

    /// The declarations named `name` in every open project, in project and
    /// module order; projects and modules of that name too.
    pub fn find_symbols(&self, name: &str) -> Vec<Symbol> {
        let mut out = Vec::new();
        for project in self.projects() {
            if self.project_name(project).eq_ignore_ascii_case(name) {
                out.push(self.project_symbol(project));
            }
            for module in self.modules(project) {
                if self
                    .module_name(module)
                    .is_some_and(|m| m.eq_ignore_ascii_case(name))
                    && let Some(symbol) = self.module_symbol(module)
                {
                    out.push(symbol);
                }
                out.extend(
                    self.declared_symbols(module)
                        .into_iter()
                        .filter(|s| s.name.eq_ignore_ascii_case(name)),
                );
            }
        }
        out
    }

    /// The symbol with id `id` in this snapshot. An id is the symbol's kind
    /// and its key (`function:vbaproject.module1.twice`), compared
    /// case-insensitively; the kind may be left out. A library member no
    /// name binds to here is made from its id.
    pub fn symbol_by_id(&self, id: &str) -> Option<Symbol> {
        let key = key_of_id(id);
        if let Some((project, symbol)) = self.bound_symbol(&key) {
            return Some(self.symbol_of(project, &symbol));
        }
        self.unbound_symbol(id, &key, |name| self.project_by_name(name))
    }

    /// The symbol with id `id` as `project` means it: the names of projects
    /// in ids are those of `project` and the projects it references, directly
    /// or not.
    pub fn symbol_by_id_in(&self, project: ProjectId, id: &str) -> Option<Symbol> {
        let key = key_of_id(id);
        let owner = self.visible_project(project, key.split('.').next()?);
        for project in std::iter::once(project).chain(owner) {
            if let Some(symbol) = self.bound_symbol_in(project, &key) {
                return Some(self.symbol_of(project, &symbol));
            }
        }
        self.unbound_symbol(id, &key, |name| self.visible_project(project, name))
    }

    /// The open projects that the project name `id` starts with can mean:
    /// none for a library's symbol, several when their names are equal.
    pub fn symbol_id_projects(&self, id: &str) -> Vec<ProjectId> {
        let key = key_of_id(id);
        self.projects_by_name(key.split('.').next().unwrap_or_default())
    }

    /// The project, module or library member with id `id` and key `key`,
    /// which no project's model has.
    fn unbound_symbol(
        &self,
        id: &str,
        key: &str,
        project_named: impl Fn(&str) -> Option<ProjectId>,
    ) -> Option<Symbol> {
        let mut parts = key.split('.');
        let first = parts.next()?;
        if let Some(project) = project_named(first) {
            let Some(module_name) = parts.next() else {
                return Some(self.project_symbol(project));
            };
            if parts.next().is_none() {
                let module = self.modules(project).into_iter().find(|m| {
                    self.scanned_module_name(*m)
                        .eq_ignore_ascii_case(module_name)
                })?;
                return self.module_symbol(module);
            }
            return None;
        }
        let kind = id.split_once(':').and_then(|(k, _)| NameKind::parse(k))?;
        matches!(
            kind,
            NameKind::LibraryFunction
                | NameKind::LibraryObject
                | NameKind::LibraryConst
                | NameKind::Library
        )
        .then(|| {
            let qualified = id.split_once(':').map_or(id, |(_, q)| q);
            let (container, name) = match qualified.rsplit_once('.') {
                Some((container, name)) => (Some(container.to_string()), name.to_string()),
                None => (None, qualified.to_string()),
            };
            Symbol {
                id: format!("{}:{key}", kind.as_str()),
                project: None,
                name,
                kind,
                container,
                declaration: None,
                type_name: None,
                declaration_text: None,
            }
        })
    }

    /// Every use of `symbol`, in module and text order: in the project that
    /// declares it and those that reference that project, or for a library's
    /// symbol in every open project. With `include_declaration`, its
    /// declaration too.
    pub fn symbol_references(&self, symbol: &Symbol, include_declaration: bool) -> Vec<Location> {
        let key = key_of_id(&symbol.id);
        let bound = match symbol.project {
            // Not in the owner's analysis alone: a project is a symbol only
            // where a name is qualified by it.
            Some(owner) => self.projects().into_iter().find_map(|project| {
                let bound = self.bound_symbol_in(project, &key)?;
                (self.key_owner(project, &bound.key) == Some(owner)).then_some((project, bound))
            }),
            None => self.bound_symbol(&key),
        };
        let mut out = match bound {
            Some((project, bound)) => self.bound_references(project, &bound.key),
            None => Vec::new(),
        };
        if let Some(declaration) = symbol.declaration {
            out.retain(|l| *l != declaration);
            if include_declaration && !declaration.range.is_empty() {
                out.push(declaration);
            }
        }
        out.sort();
        out.dedup();
        out
    }

    fn project_symbol(&self, project: ProjectId) -> Symbol {
        let name = self.project_name(project).to_string();
        Symbol {
            id: format!("project:{}", fold_identifier(&name)),
            project: Some(project),
            name,
            kind: NameKind::Project,
            container: None,
            declaration: None,
            type_name: None,
            declaration_text: None,
        }
    }

    /// `module` itself, as a symbol.
    pub fn module_symbol(&self, module: ModuleId) -> Option<Symbol> {
        let project = self.module_project(module)?;
        let kind = match self.module_kind(module)? {
            calcvba_symbol::manifest::ModuleKind::Procedural => NameKind::Module,
            _ => NameKind::Class,
        };
        let name = self.scanned_module_name(module);
        let range = TextRange::new(0, 0);
        Some(Symbol {
            id: format!(
                "{}:{}.{}",
                kind.as_str(),
                fold_identifier(self.project_name(project)),
                fold_identifier(&name)
            ),
            project: Some(project),
            name,
            kind,
            container: Some(self.project_name(project).to_string()),
            declaration: Some(Location { module, range }),
            type_name: None,
            declaration_text: self.declaration_text(module, range),
        })
    }

    /// The language service's view of a symbol of `project`'s model.
    pub(crate) fn symbol_of(&self, project: ProjectId, symbol: &SemanticSymbol) -> Symbol {
        let kind = self.bound_kind(project, symbol);
        let declaration = self.bound_declaration(project, symbol);
        if let Some(Location { module, range }) = declaration
            && range.is_empty()
            && let Some(module_symbol) = self.module_symbol(module)
        {
            return module_symbol;
        }
        let container = match declaration {
            Some(Location { module, range }) => {
                self.site_names(module, range).and_then(|(containers, _)| {
                    let project = self.module_project(module)?;
                    let mut container = format!(
                        "{}.{}",
                        self.project_name(project),
                        self.scanned_module_name(module)
                    );
                    for part in containers {
                        container.push('.');
                        container.push_str(&part);
                    }
                    Some(container)
                })
            }
            None => symbol
                .key
                .as_str()
                .rsplit_once('.')
                .map(|(container, _)| container.to_string()),
        };
        let type_name = match kind {
            NameKind::Project
            | NameKind::Library
            | NameKind::Module
            | NameKind::Class
            | NameKind::Type
            | NameKind::Enum
            | NameKind::Label
            | NameKind::Sub
            | NameKind::Event => None,
            _ if declaration.is_none() => None,
            _ => Some(symbol.ty.as_ref().map_or_else(
                || "Variant".to_string(),
                |ty| self.type_text(declaration.map(|d| d.module), ty),
            )),
        };
        Symbol {
            id: symbol_id(kind, &symbol.key),
            project: self.key_owner(project, &symbol.key),
            name: symbol.name.clone(),
            kind,
            container,
            declaration,
            type_name,
            declaration_text: declaration.and_then(|d| self.declaration_text(d.module, d.range)),
        }
    }

    /// `ty` as VBA writes it, with class and Type names spelled as declared
    /// in the project of `module`.
    pub(crate) fn type_text(&self, module: Option<ModuleId>, ty: &VarTypeRef) -> String {
        let analysis = module
            .and_then(|m| self.module_project(m))
            .map(|project| self.analysis(project));
        match analysis.as_deref().and_then(|a| Resolver::new(self, a)) {
            Some(resolver) => type_text(&resolver, ty),
            None => plain_type_text(ty),
        }
    }

    /// The names of the procedure and `Type`/`Enum` block around the name
    /// declared at `range`, and that name.
    fn site_names(&self, module: ModuleId, range: TextRange) -> Option<(Vec<String>, String)> {
        let parse = self.module_parse(module)?;
        let mut found = None;
        walk_with_path(parse.parse.syntax(), &mut Vec::new(), &mut |token, path| {
            if found.is_none() && token.offset == range.start && is_name(token) {
                let mut containers = Vec::new();
                for node in path {
                    let own = if is_proc_decl(node.kind()) {
                        node.proc_name_token()
                    } else if matches!(node.kind(), SyntaxKind::TypeBlock | SyntaxKind::EnumBlock) {
                        node.child_tokens().into_iter().find(|t| {
                            matches!(t.kind, SyntaxKind::Ident | SyntaxKind::BracketedIdent)
                        })
                    } else {
                        None
                    };
                    if let Some(own) = own
                        && own.offset != token.offset
                    {
                        containers.push(name_text(&own).to_string());
                    }
                }
                found = Some((containers, name_text(&token).to_string()));
            }
        });
        found
    }
}

/// A type as VBA writes it.
pub(crate) fn type_text(resolver: &Resolver<'_>, ty: &VarTypeRef) -> String {
    match ty {
        VarTypeRef::Builtin(builtin) => format!("{builtin:?}"),
        VarTypeRef::Object(name) | VarTypeRef::Udt(name) => resolver.type_display(name),
        VarTypeRef::Variant => "Variant".to_string(),
        VarTypeRef::Array(element) => format!("{}()", type_text(resolver, element)),
        VarTypeRef::FixedArray { element, .. } => format!("{}()", type_text(resolver, element)),
        VarTypeRef::FixedString(length) => format!("String * {length}"),
    }
}

/// A type as VBA writes it, names as the code wrote them.
fn plain_type_text(ty: &VarTypeRef) -> String {
    match ty {
        VarTypeRef::Builtin(builtin) => format!("{builtin:?}"),
        VarTypeRef::Object(name) | VarTypeRef::Udt(name) => name.clone(),
        VarTypeRef::Variant => "Variant".to_string(),
        VarTypeRef::Array(element) => format!("{}()", plain_type_text(element)),
        VarTypeRef::FixedArray { element, .. } => format!("{}()", plain_type_text(element)),
        VarTypeRef::FixedString(length) => format!("String * {length}"),
    }
}
