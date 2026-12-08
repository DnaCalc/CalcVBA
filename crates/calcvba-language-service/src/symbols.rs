//! Symbols: what names refer to, with ids that stay the same across edits.
//!
//! A symbol's id is `<kind>:<qualified name>`: the project, module, procedure
//! and `Type`/`Enum` names that contain the declaration, then its own name,
//! as declared (`variable:VBAProject.Module1.Main.total`). A library member
//! is `<kind>:<library>.<name>` (`library_function:VBA.MsgBox`), or
//! `<kind>:<type>.<member>` for a member of an object type
//! (`library_function:TestDispatch.Ping`). Ids are compared
//! case-insensitively.

use calcvba_symbol::signature::VarTypeRef;
use calcvba_syntax::{SyntaxKind, SyntaxNode, SyntaxToken};

use crate::navigate::{Location, NameKind};
use crate::resolve::{
    ExternalName, Resolved, Resolver, Target, is_name, is_proc_decl, walk_with_path,
};
use crate::syntax::{name_text, token_range};
use crate::text::TextRange;
use crate::workspace::{ModuleId, Solution};

/// A declared thing that names refer to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Symbol {
    /// `<kind>:<qualified name>`, stable across edits that keep the
    /// declaration's name, kind and place.
    pub id: String,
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
];

impl Solution {
    /// The name at `offset` (its range) and the symbol it refers to.
    pub fn symbol_at(&self, module: ModuleId, offset: u32) -> Option<(TextRange, Symbol)> {
        let project = self.module_project(module)?;
        let analysis = self.analysis(project);
        let resolver = Resolver::new(self, &analysis)?;
        let view = resolver.view(module)?;
        let (token, path) = resolver.name_at(&view, offset)?;
        let resolved = resolver.resolve_name(&view, token, &path)?;
        let symbol = self.symbol_of(&resolver, &resolved)?;
        Some((token_range(token), symbol))
    }

    /// Every declaration in `module`, in text order: its procedures,
    /// variables, constants, parameters, labels, Types and their fields,
    /// Enums and their members, events and Declares, and the implicit
    /// locals (declared by their first use).
    pub fn declared_symbols(&self, module: ModuleId) -> Vec<Symbol> {
        let Some(project) = self.module_project(module) else {
            return Vec::new();
        };
        let analysis = self.analysis(project);
        let Some(resolver) = Resolver::new(self, &analysis) else {
            return Vec::new();
        };
        let Some(view) = resolver.view(module) else {
            return Vec::new();
        };
        let mut names: Vec<(SyntaxToken<'_>, Vec<SyntaxNode<'_>>)> = Vec::new();
        walk_with_path(view.root, &mut Vec::new(), &mut |token, path| {
            if is_name(token) && token.kind != SyntaxKind::KwMe {
                names.push((token, path.to_vec()));
            }
        });
        let mut out: Vec<Symbol> = Vec::new();
        for (token, path) in names {
            let Some(resolved) = resolver.resolve_name(&view, token, &path) else {
                continue;
            };
            let declared_here = matches!(
                resolved.target,
                Target::Site { module: m, range } if m == module && range == token_range(token)
            );
            if !declared_here {
                continue;
            }
            if let Some(symbol) = self.symbol_of(&resolver, &resolved)
                && !out.iter().any(|s| s.id.eq_ignore_ascii_case(&symbol.id))
            {
                out.push(symbol);
            }
        }
        out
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

    /// The symbol with id `id` in this snapshot. A library member's symbol is
    /// made from its id.
    pub fn symbol_by_id(&self, id: &str) -> Option<Symbol> {
        let (kind, qualified) = id.split_once(':')?;
        let kind = NameKind::parse(kind)?;
        if matches!(
            kind,
            NameKind::LibraryFunction | NameKind::LibraryObject | NameKind::LibraryConst
        ) {
            return Some(external_symbol(kind, &ExternalName(qualified.to_string())));
        }
        let mut parts = qualified.split('.');
        let project = self.project_by_name(parts.next()?)?;
        let Some(module_name) = parts.next() else {
            return (kind == NameKind::Project).then(|| self.project_symbol(project));
        };
        let module = self.module_by_name(project, module_name)?;
        if parts.next().is_none() && matches!(kind, NameKind::Module | NameKind::Class) {
            return self.module_symbol(module);
        }
        self.declared_symbols(module)
            .into_iter()
            .find(|s| s.id.eq_ignore_ascii_case(id))
    }

    /// Every use of `symbol` in the workspace, in module and text order; with
    /// `include_declaration`, its declaration too.
    pub fn symbol_references(&self, symbol: &Symbol, include_declaration: bool) -> Vec<Location> {
        let target = match symbol.declaration {
            Some(Location { module, range }) => Target::Site { module, range },
            None => {
                let qualified = symbol.id.split_once(':').map_or("", |(_, q)| q);
                Target::External(ExternalName(qualified.to_string()))
            }
        };
        self.references_to(&symbol.name, &target, include_declaration)
    }

    fn project_symbol(&self, project: crate::workspace::ProjectId) -> Symbol {
        let name = self.project_name(project).to_string();
        Symbol {
            id: format!("project:{name}"),
            name,
            kind: NameKind::Project,
            container: None,
            declaration: None,
            type_name: None,
            declaration_text: None,
        }
    }

    fn module_symbol(&self, module: ModuleId) -> Option<Symbol> {
        let project = self.module_project(module)?;
        let analysis = self.analysis(project);
        let resolver = Resolver::new(self, &analysis)?;
        let resolved = Resolved {
            target: Target::Site {
                module,
                range: TextRange::new(0, 0),
            },
            kind: match self.module_kind(module)? {
                calcvba_symbol::manifest::ModuleKind::Procedural => NameKind::Module,
                _ => NameKind::Class,
            },
            ty: None,
        };
        self.symbol_of(&resolver, &resolved)
    }

    /// The symbol a resolved name refers to.
    pub(crate) fn symbol_of(&self, resolver: &Resolver<'_>, resolved: &Resolved) -> Option<Symbol> {
        let (module, range) = match &resolved.target {
            Target::Site { module, range } => (*module, *range),
            Target::External(name) => return Some(external_symbol(resolved.kind, name)),
        };
        let project = self.module_project(module)?;
        let module_name = self.module_name(module)?;
        let (container, name) = if range.is_empty() {
            (
                self.project_name(project).to_string(),
                module_name.to_string(),
            )
        } else {
            let (containers, name) = self.site_names(module, range)?;
            let mut container = format!("{}.{}", self.project_name(project), module_name);
            for part in containers {
                container.push('.');
                container.push_str(&part);
            }
            (container, name)
        };
        let type_name = match resolved.kind {
            NameKind::Project
            | NameKind::Module
            | NameKind::Class
            | NameKind::Type
            | NameKind::Enum
            | NameKind::Label
            | NameKind::Sub
            | NameKind::Event => None,
            _ => Some(
                resolved
                    .ty
                    .as_ref()
                    .map_or_else(|| "Variant".to_string(), |ty| type_text(resolver, ty)),
            ),
        };
        Some(Symbol {
            id: format!("{}:{container}.{name}", resolved.kind.as_str()),
            name,
            kind: resolved.kind,
            container: Some(container),
            declaration: Some(Location { module, range }),
            type_name,
            declaration_text: self.declaration_text(module, range),
        })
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

fn external_symbol(kind: NameKind, name: &ExternalName) -> Symbol {
    let (container, short) = match name.0.rsplit_once('.') {
        Some((container, short)) => (Some(container.to_string()), short.to_string()),
        None => (None, name.0.clone()),
    };
    Symbol {
        id: format!("{}:{}", kind.as_str(), name.0),
        name: short,
        kind,
        container,
        declaration: None,
        type_name: None,
        declaration_text: None,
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
