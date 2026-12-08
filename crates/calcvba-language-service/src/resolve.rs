//! Name resolution for editor queries, over the compiler's resolution
//! environment: the scope chain the binder resolves names through, the
//! providers it asks for members, and the declarations the scanner recorded.
//!
//! Every name resolves to a [`Target`]: the declaration site of a source
//! declaration (its module and the range of its declared name), or a member
//! of a library the project references, which has no source.

use std::collections::HashMap;

use calcvba_bundle::ProjectMemberKind;
use calcvba_symbol::ResolutionContext;
use calcvba_symbol::ResolutionEnvironment;
use calcvba_symbol::model::{
    ScopeId, ScopeKind, SymbolId, SymbolImpl, SymbolKind, SymbolNamespace, fold_identifier,
};
use calcvba_symbol::signature::VarTypeRef;
use calcvba_syntax::{SyntaxKind, SyntaxNode, SyntaxToken};

use crate::analysis::ProjectAnalysis;
use crate::syntax::{name_text, token_range, visit_tokens};
use crate::text::TextRange;
use crate::workspace::{ModuleId, Solution};

/// What a name refers to.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum Target {
    /// A source declaration: its module and the range of the declared name.
    /// A module itself is declared at the empty range at its start.
    Site { module: ModuleId, range: TextRange },
    /// A library member, by its qualified name.
    External(ExternalName),
}

/// A library member's qualified name as the library spells it (`VBA.MsgBox`,
/// `TestDispatch.Ping`); compared case-insensitively.
#[derive(Debug, Clone)]
pub(crate) struct ExternalName(pub(crate) String);

impl PartialEq for ExternalName {
    fn eq(&self, other: &Self) -> bool {
        self.0.eq_ignore_ascii_case(&other.0)
    }
}

impl Eq for ExternalName {}

impl std::hash::Hash for ExternalName {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        fold_identifier(&self.0).hash(state);
    }
}

impl ExternalName {
    /// A name the VBA library or a type library resolves bare: `VBA.` and
    /// the library's spelling for the VBA library's own names.
    pub(crate) fn bare(name: &str) -> Self {
        match vba_library_spelling(name) {
            Some(spelled) => Self(format!("VBA.{spelled}")),
            None => Self(name.to_string()),
        }
    }

    /// `member` of an object of type `type_name`.
    pub(crate) fn member(type_name: &str, member: &str) -> Self {
        let member = VBA_LIBRARY_MEMBERS
            .iter()
            .find(|m| m.eq_ignore_ascii_case(member))
            .copied()
            .unwrap_or(member);
        Self(format!("{type_name}.{member}"))
    }
}

/// The VBA library's spelling of one of its function, object or class names.
pub(crate) fn vba_library_spelling(name: &str) -> Option<&'static str> {
    use calcvba_symbol::catalog::{ALL_INTRINSICS, intrinsic_entry};
    ALL_INTRINSICS
        .iter()
        .flat_map(|id| intrinsic_entry(*id).names.iter().copied())
        .chain(["Debug", "Err", "Collection"])
        .find(|n| n.eq_ignore_ascii_case(name))
}

/// Member names of the VBA library's objects, as the Object Browser spells them.
pub(crate) const VBA_LIBRARY_MEMBERS: &[&str] = &[
    "Add",
    "Assert",
    "Clear",
    "Count",
    "Description",
    "Execute",
    "FirstIndex",
    "Global",
    "HelpContext",
    "HelpFile",
    "IgnoreCase",
    "Item",
    "LastDllError",
    "Length",
    "MultiLine",
    "Number",
    "Pattern",
    "Print",
    "Raise",
    "Remove",
    "Replace",
    "Source",
    "SubMatches",
    "Test",
    "Value",
];

/// A resolved name: its target, what kind of thing it is, and its type.
#[derive(Debug, Clone)]
pub(crate) struct Resolved {
    pub(crate) target: Target,
    pub(crate) kind: NameKind,
    pub(crate) ty: Option<VarTypeRef>,
}

/// The kind of a resolved name, for hover, completion and semantic tokens.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NameKind {
    Project,
    Module,
    Class,
    Type,
    Enum,
    EnumMember,
    Sub,
    Function,
    Property,
    Event,
    Declare,
    Field,
    Variable,
    Parameter,
    Const,
    Label,
    LibraryFunction,
    LibraryObject,
    LibraryConst,
}

/// The receiver a member is looked up on.
#[derive(Debug, Clone)]
pub(crate) enum Receiver {
    Value(VarTypeRef),
    Module(String),
    Project(String),
    Enum(SymbolId),
}

/// One module as the compiler's environment holds it.
#[derive(Clone, Copy)]
pub(crate) struct ModuleView<'a> {
    pub(crate) module: ModuleId,
    pub(crate) name: &'a str,
    pub(crate) scope: ScopeId,
    pub(crate) root: SyntaxNode<'a>,
    pub(crate) is_class: bool,
}

pub(crate) struct Resolver<'a> {
    pub(crate) ws: &'a Solution,
    pub(crate) analysis: &'a ProjectAnalysis,
    pub(crate) env: &'a ResolutionEnvironment,
    /// (folded scanned module name, declared-name offset) → symbol.
    declared: HashMap<(String, u32), SymbolId>,
}

impl<'a> Resolver<'a> {
    pub(crate) fn new(ws: &'a Solution, analysis: &'a ProjectAnalysis) -> Option<Self> {
        let env = analysis.env.as_ref().ok()?;
        let mut declared = HashMap::new();
        for symbol in env.symbols.symbols() {
            if let (Some(module), Some(span)) =
                (&symbol.provenance.module_name, symbol.provenance.span)
            {
                declared
                    .entry((fold_identifier(module), span.start))
                    .or_insert(symbol.id);
            }
        }
        Some(Self {
            ws,
            analysis,
            env,
            declared,
        })
    }

    /// The environment's view of a workspace module.
    pub(crate) fn view(&self, module: ModuleId) -> Option<ModuleView<'a>> {
        self.env
            .all_modules()
            .zip(&self.analysis.env_modules)
            .find(|(_, id)| **id == Some(module))
            .map(|(m, _)| ModuleView {
                module,
                name: m.module_name,
                scope: m.module_scope,
                root: m.syntax,
                is_class: matches!(
                    m.module_kind,
                    calcvba_symbol::manifest::ModuleKind::Class
                        | calcvba_symbol::manifest::ModuleKind::Document
                        | calcvba_symbol::manifest::ModuleKind::Form
                ),
            })
    }

    /// Every module of the environment that is open in the workspace.
    pub(crate) fn views(&self) -> Vec<ModuleView<'a>> {
        self.analysis
            .env_modules
            .iter()
            .flatten()
            .filter_map(|id| self.view(*id))
            .collect()
    }

    /// The name token at `offset` and the nodes from the root down to it.
    pub(crate) fn name_at(
        &self,
        view: &ModuleView<'a>,
        offset: u32,
    ) -> Option<(SyntaxToken<'a>, Vec<SyntaxNode<'a>>)> {
        let mut found: Option<(SyntaxToken<'a>, Vec<SyntaxNode<'a>>)> = None;
        walk_with_path(view.root, &mut Vec::new(), &mut |token, path| {
            let range = token_range(token);
            if is_name(token) && range.touches(offset) {
                // Prefer the token the caret is inside over one it ends.
                if found.is_none() || range.start == offset {
                    found = Some((token, path.to_vec()));
                }
            }
        });
        found
    }

    /// The procedure scope of the procedure declaration `decl` in `view`.
    pub(crate) fn proc_scope(&self, view: &ModuleView<'a>, decl: SyntaxNode<'a>) -> ScopeId {
        let index = view
            .root
            .child_nodes()
            .into_iter()
            .filter(|n| is_proc_decl(n.kind()) && n.proc_name_token().is_some())
            .position(|n| n.text_range() == decl.text_range());
        let scopes: Vec<ScopeId> = self
            .env
            .symbols
            .scopes()
            .iter()
            .filter(|s| s.kind == ScopeKind::Procedure && s.parent == Some(view.scope))
            .map(|s| s.id)
            .collect();
        index
            .and_then(|i| scopes.get(i).copied())
            .unwrap_or(view.scope)
    }

    /// The innermost scope around `path`.
    pub(crate) fn scope_of(&self, view: &ModuleView<'a>, path: &[SyntaxNode<'a>]) -> ScopeId {
        path.iter()
            .rev()
            .find(|n| is_proc_decl(n.kind()))
            .map(|decl| self.proc_scope(view, *decl))
            .unwrap_or(view.scope)
    }

    /// Resolve the name `token`, found under `path`, in `view`.
    pub(crate) fn resolve_name(
        &self,
        view: &ModuleView<'a>,
        token: SyntaxToken<'a>,
        path: &[SyntaxNode<'a>],
    ) -> Option<Resolved> {
        let parent = *path.last()?;
        let here = Target::Site {
            module: view.module,
            range: token_range(token),
        };
        let declared_here = |kind| {
            Some(Resolved {
                target: here.clone(),
                kind,
                ty: self.declared_type_at(view, token),
            })
        };
        match parent.kind() {
            SyntaxKind::SubDecl | SyntaxKind::FunctionDecl | SyntaxKind::PropertyDecl
                if same_token(parent.proc_name_token(), token) =>
            {
                // A property's later accessors share the symbol its first declared.
                let symbol = self
                    .declared_symbol(view.name, token.offset)
                    .or_else(|| find_in_scope_any(self.env, view.scope, name_text(&token)));
                let kind = symbol.map(|s| self.kind_of(s)).unwrap_or(NameKind::Sub);
                Some(Resolved {
                    target: symbol.and_then(|s| self.symbol_target(s)).unwrap_or(here),
                    kind,
                    ty: symbol.and_then(|s| self.type_of_symbol(s)),
                })
            }
            SyntaxKind::VarDeclarator if same_token(parent.declarator_name(), token) => {
                let kind = match path.iter().rev().nth(1).map(|n| n.kind()) {
                    Some(SyntaxKind::ConstStmt) => NameKind::Const,
                    _ if path.iter().any(|n| is_proc_decl(n.kind())) => NameKind::Variable,
                    _ => NameKind::Field,
                };
                declared_here(kind)
            }
            SyntaxKind::TypeField if same_token(parent.declarator_name(), token) => {
                declared_here(NameKind::Field)
            }
            SyntaxKind::EnumMember if same_token(parent.declarator_name(), token) => {
                declared_here(NameKind::EnumMember)
            }
            SyntaxKind::Param if same_token(param_name(parent), token) => {
                declared_here(NameKind::Parameter)
            }
            SyntaxKind::TypeBlock if same_token(first_name(parent), token) => {
                declared_here(NameKind::Type)
            }
            SyntaxKind::EnumBlock if same_token(first_name(parent), token) => {
                declared_here(NameKind::Enum)
            }
            SyntaxKind::EventDecl if same_token(first_name(parent), token) => {
                declared_here(NameKind::Event)
            }
            SyntaxKind::DeclareStmt if same_token(declare_name(parent), token) => {
                declared_here(NameKind::Declare)
            }
            SyntaxKind::LabelStmt => Some(Resolved {
                target: here,
                kind: NameKind::Label,
                ty: None,
            }),
            SyntaxKind::LabelRef => {
                let decl = path.iter().rev().find(|n| is_proc_decl(n.kind()))?;
                let label = find_label(*decl, name_text(&token))?;
                Some(Resolved {
                    target: Target::Site {
                        module: view.module,
                        range: token_range(label),
                    },
                    kind: NameKind::Label,
                    ty: None,
                })
            }
            SyntaxKind::IdentExpr => self.resolve_simple(view, token, path),
            SyntaxKind::MemberExpr if same_token(parent.member_name_token(), token) => {
                let scope = self.scope_of(view, path);
                let receiver = match parent.member_receiver() {
                    Some(receiver) => self.receiver_of(view, receiver, &path[..path.len()])?,
                    None => self.with_receiver(view, path)?,
                };
                self.resolve_member(scope, &receiver, name_text(&token))
            }
            SyntaxKind::TypeRef | SyntaxKind::NewExpr | SyntaxKind::ImplementsStmt => {
                self.resolve_type_name(view, token, parent)
            }
            SyntaxKind::ArgList => self.resolve_named_argument(view, token, path),
            _ => None,
        }
    }

    /// The parameter a named argument (`name:=value`) names, when the callee
    /// is a procedure of the source.
    fn resolve_named_argument(
        &self,
        view: &ModuleView<'a>,
        token: SyntaxToken<'a>,
        path: &[SyntaxNode<'a>],
    ) -> Option<Resolved> {
        let args = *path.last()?;
        let named = args.arg_items().into_iter().any(|item| {
            matches!(item, calcvba_syntax::red::ArgItem::Named { name, .. } if name.offset == token.offset)
        });
        if !named || path.len() < 2 {
            return None;
        }
        let call = path[path.len() - 2];
        let callee = match call.kind() {
            SyntaxKind::CallStmt => call.call_callee()?,
            SyntaxKind::IndexExpr | SyntaxKind::CallExpr => call.index_base()?,
            _ => return None,
        };
        let callee_token = match callee.kind() {
            SyntaxKind::IdentExpr => callee.ident_name_token()?,
            SyntaxKind::MemberExpr => callee.member_name_token()?,
            _ => return None,
        };
        let mut callee_path = path[..path.len() - 1].to_vec();
        callee_path.push(callee);
        let Target::Site { module, range } =
            self.resolve_name(view, callee_token, &callee_path)?.target
        else {
            return None;
        };
        let target_view = self.view(module)?;
        let decl = target_view.root.child_nodes().into_iter().find(|n| {
            is_proc_decl(n.kind()) && n.proc_name_token().is_some_and(|t| t.offset == range.start)
        })?;
        let param = decl
            .param_list()?
            .params()
            .into_iter()
            .filter_map(param_name)
            .find(|p| name_text(p).eq_ignore_ascii_case(name_text(&token)))?;
        Some(Resolved {
            target: Target::Site {
                module,
                range: token_range(param),
            },
            kind: NameKind::Parameter,
            ty: self.declared_type_at(&target_view, param),
        })
    }

    /// A bare name in an expression or statement.
    fn resolve_simple(
        &self,
        view: &ModuleView<'a>,
        token: SyntaxToken<'a>,
        path: &[SyntaxNode<'a>],
    ) -> Option<Resolved> {
        let name = name_text(&token);
        if token.kind == SyntaxKind::KwMe || name.eq_ignore_ascii_case("me") {
            return view.is_class.then(|| Resolved {
                target: Target::Site {
                    module: view.module,
                    range: TextRange::new(0, 0),
                },
                kind: NameKind::Class,
                ty: Some(VarTypeRef::Object(view.name.to_string())),
            });
        }
        let scope = self.scope_of(view, path);
        if let Some(binding) = self.env.resolve(&ResolutionContext::at(scope), name) {
            if let Some(symbol) = binding.symbol {
                return Some(self.resolved_symbol(symbol, name));
            }
            return Some(Resolved {
                target: Target::External(ExternalName::bare(name)),
                kind: external_kind(&binding.route),
                ty: None,
            });
        }
        if let Some(module) = self.module_target(name) {
            return Some(module);
        }
        // An undeclared name in a procedure is an implicit local, declared by
        // its first use.
        let decl = path.iter().rev().find(|n| is_proc_decl(n.kind()))?;
        let first = first_use(*decl, name)?;
        Some(Resolved {
            target: Target::Site {
                module: view.module,
                range: token_range(first),
            },
            kind: NameKind::Variable,
            ty: Some(VarTypeRef::Variant),
        })
    }

    fn resolved_symbol(&self, symbol: SymbolId, name: &str) -> Resolved {
        Resolved {
            target: self
                .symbol_target(symbol)
                .unwrap_or_else(|| Target::External(ExternalName::bare(name))),
            kind: self.kind_of(symbol),
            ty: self.type_of_symbol(symbol),
        }
    }

    /// A module (standard or class) named `name`, in this project or a
    /// referenced one.
    fn module_target(&self, name: &str) -> Option<Resolved> {
        let view = self
            .views()
            .into_iter()
            .find(|v| v.name.eq_ignore_ascii_case(name))?;
        Some(Resolved {
            target: Target::Site {
                module: view.module,
                range: TextRange::new(0, 0),
            },
            kind: if view.is_class {
                NameKind::Class
            } else {
                NameKind::Module
            },
            ty: view
                .is_class
                .then(|| VarTypeRef::Object(view.name.to_string())),
        })
    }

    /// The receiver an expression denotes.
    pub(crate) fn receiver_of(
        &self,
        view: &ModuleView<'a>,
        node: SyntaxNode<'a>,
        path: &[SyntaxNode<'a>],
    ) -> Option<Receiver> {
        let scope = self.scope_of(view, path);
        match node.kind() {
            SyntaxKind::IdentExpr => {
                let token = node.ident_name_token()?;
                let name = name_text(&token);
                if node.ident_is_me() {
                    return view
                        .is_class
                        .then(|| Receiver::Value(VarTypeRef::Object(view.name.to_string())));
                }
                if let Some(binding) = self.env.resolve(&ResolutionContext::at(scope), name)
                    && binding.symbol.is_none()
                    && matches!(
                        binding.route,
                        calcvba_symbol::DispatchRoute::PredeclaredObject(_)
                    )
                {
                    return Some(Receiver::Value(VarTypeRef::Object(name.to_string())));
                }
                if let Some(binding) = self.env.resolve(&ResolutionContext::at(scope), name)
                    && let Some(symbol) = binding.symbol
                {
                    let sym = self.env.symbols.symbol(symbol)?;
                    return match sym.kind {
                        SymbolKind::Module => Some(Receiver::Module(name.to_string())),
                        SymbolKind::Project => Some(Receiver::Project(name.to_string())),
                        SymbolKind::Enum => Some(Receiver::Enum(symbol)),
                        _ => self.type_of_symbol(symbol).map(Receiver::Value),
                    };
                }
                if let Some(view) = self
                    .views()
                    .into_iter()
                    .find(|v| v.name.eq_ignore_ascii_case(name))
                {
                    return Some(if view.is_class {
                        Receiver::Value(VarTypeRef::Object(view.name.to_string()))
                    } else {
                        Receiver::Module(view.name.to_string())
                    });
                }
                if self.env.is_project_name(name) {
                    return Some(Receiver::Project(name.to_string()));
                }
                None
            }
            SyntaxKind::MemberExpr => {
                let token = node.member_name_token()?;
                let receiver = match node.member_receiver() {
                    Some(inner) => self.receiver_of(view, inner, path)?,
                    None => self.with_receiver(view, path)?,
                };
                let resolved = self.resolve_member(scope, &receiver, name_text(&token))?;
                match resolved.kind {
                    NameKind::Module => Some(Receiver::Module(name_text(&token).to_string())),
                    NameKind::Enum => match &resolved.target {
                        Target::Site { .. } => self
                            .enum_symbol_named(name_text(&token))
                            .map(Receiver::Enum),
                        Target::External(_) => None,
                    },
                    _ => resolved.ty.map(Receiver::Value),
                }
            }
            SyntaxKind::IndexExpr | SyntaxKind::CallExpr => {
                let base = node.index_base().or_else(|| node.first_expr_child())?;
                match self.receiver_of(view, base, path)? {
                    Receiver::Value(VarTypeRef::Array(element))
                    | Receiver::Value(VarTypeRef::FixedArray { element, .. }) => {
                        Some(Receiver::Value(*element))
                    }
                    other => Some(other),
                }
            }
            SyntaxKind::ParenExpr => self.receiver_of(view, node.paren_inner()?, path),
            SyntaxKind::NewExpr => Some(Receiver::Value(VarTypeRef::Object(node.new_type_name()?))),
            _ => None,
        }
    }

    /// The object of the innermost `With` block around `path`.
    pub(crate) fn with_receiver(
        &self,
        view: &ModuleView<'a>,
        path: &[SyntaxNode<'a>],
    ) -> Option<Receiver> {
        let (index, with) = path
            .iter()
            .enumerate()
            .rev()
            .find(|(_, n)| n.kind() == SyntaxKind::WithStmt)?;
        let object = with.condition_expr()?;
        self.receiver_of(view, object, &path[..=index])
    }

    /// `receiver.name`.
    pub(crate) fn resolve_member(
        &self,
        scope: ScopeId,
        receiver: &Receiver,
        name: &str,
    ) -> Option<Resolved> {
        match receiver {
            Receiver::Module(module) => {
                let module_scope = self.env.module_scope(module)?;
                let symbol = find_in_scope_any(self.env, module_scope, name)?;
                Some(self.resolved_symbol(symbol, name))
            }
            Receiver::Project(project) => {
                if let Some(module) = self.module_target(name) {
                    return Some(module);
                }
                let binding = self
                    .env
                    .resolve_qualified(&[project.as_str(), name])
                    .or_else(|| self.env.resolve(&ResolutionContext::at(scope), name))?;
                Some(match binding.symbol {
                    Some(symbol) => self.resolved_symbol(symbol, name),
                    None => Resolved {
                        target: Target::External(ExternalName::bare(name)),
                        kind: external_kind(&binding.route),
                        ty: None,
                    },
                })
            }
            Receiver::Enum(enum_symbol) => {
                let symbol = self.env.symbols.symbol(*enum_symbol)?;
                let member = self
                    .env
                    .symbols
                    .find_in_scope(symbol.scope, SymbolNamespace::Local, name)
                    .ok()
                    .flatten()?;
                Some(self.resolved_symbol(member, name))
            }
            Receiver::Value(VarTypeRef::Udt(type_name)) => self.udt_field(type_name, name),
            Receiver::Value(VarTypeRef::Object(type_name)) if self.env.is_udt(type_name) => {
                self.udt_field(type_name, name)
            }
            Receiver::Value(ty @ VarTypeRef::Object(type_name)) => {
                // A read finds a Get or a method; a write-only property is
                // found by its Let or Set.
                let binding = [
                    None,
                    Some(ProjectMemberKind::PropertyLet),
                    Some(ProjectMemberKind::PropertySet),
                ]
                .into_iter()
                .find_map(|want| self.env.resolve_member_from_scope(scope, ty, name, want))?;
                Some(match binding.symbol {
                    Some(symbol) => self.resolved_symbol(symbol, name),
                    None => {
                        let member = match &binding.route {
                            calcvba_symbol::DispatchRoute::ComMember { member_name, .. } => {
                                member_name.as_str()
                            }
                            _ => name,
                        };
                        Resolved {
                            target: Target::External(ExternalName::member(
                                &self.type_display(type_name),
                                member,
                            )),
                            kind: external_kind(&binding.route),
                            ty: None,
                        }
                    }
                })
            }
            Receiver::Value(_) => None,
        }
    }

    /// A field of a user-defined type, located in its `Type` block.
    fn udt_field(&self, type_name: &str, field: &str) -> Option<Resolved> {
        let ty = self
            .env
            .udt_field(type_name, field)
            .map(|(_, ty)| ty.clone());
        let display = self.env.udt_display_name(type_name).unwrap_or(type_name);
        let short = display.rsplit('.').next().unwrap_or(display);
        for view in self.views() {
            for block in view.root.children_of(SyntaxKind::TypeBlock) {
                if !first_name(block).is_some_and(|t| name_text(&t).eq_ignore_ascii_case(short)) {
                    continue;
                }
                for member in block.type_fields() {
                    if let Some(token) = member.declarator_name()
                        && name_text(&token).eq_ignore_ascii_case(field)
                    {
                        return Some(Resolved {
                            target: Target::Site {
                                module: view.module,
                                range: token_range(token),
                            },
                            kind: NameKind::Field,
                            ty,
                        });
                    }
                }
            }
        }
        None
    }

    fn enum_symbol_named(&self, name: &str) -> Option<SymbolId> {
        let folded = fold_identifier(name);
        self.env.symbols.symbols().iter().find_map(|s| {
            (s.kind == SymbolKind::Enum
                && self
                    .env
                    .symbols
                    .name(s.name)
                    .is_some_and(|n| n.folded == folded))
            .then_some(s.id)
        })
    }

    /// A name in a type position: `As T`, `New T`, `Implements T`.
    fn resolve_type_name(
        &self,
        view: &ModuleView<'a>,
        token: SyntaxToken<'a>,
        _parent: SyntaxNode<'a>,
    ) -> Option<Resolved> {
        let name = name_text(&token);
        if let Some(module) = self.module_target(name) {
            return Some(module);
        }
        let mut scope = Some(view.scope);
        while let Some(id) = scope {
            if let Ok(Some(symbol)) =
                self.env
                    .symbols
                    .find_in_scope(id, SymbolNamespace::Type, name)
            {
                return Some(self.resolved_symbol(symbol, name));
            }
            scope = self.env.symbols.scope(id).ok().and_then(|s| s.parent);
        }
        let folded = fold_identifier(name);
        // A public Type or Enum of another module of the project.
        if let Some(symbol) = self.env.symbols.symbols().iter().find(|s| {
            matches!(s.kind, SymbolKind::Type | SymbolKind::Enum)
                && self
                    .env
                    .symbols
                    .name(s.name)
                    .is_some_and(|n| n.folded == folded)
        }) {
            return Some(self.resolved_symbol(symbol.id, name));
        }
        if self.env.is_known_object_type(name) || self.env.resolve_coclass(name).is_some() {
            return Some(Resolved {
                target: Target::External(ExternalName::bare(name)),
                kind: NameKind::LibraryObject,
                ty: Some(VarTypeRef::Object(name.to_string())),
            });
        }
        None
    }

    /// A type name as declared: a class's or Type's own spelling, the VBA
    /// library's for its classes, else as the code wrote it.
    pub(crate) fn type_display(&self, type_name: &str) -> String {
        if let Some(view) = self
            .views()
            .into_iter()
            .find(|v| v.name.eq_ignore_ascii_case(type_name))
        {
            return view.name.to_string();
        }
        if let Some(display) = self.env.udt_display_name(type_name) {
            return display.to_string();
        }
        if let Some(spelled) = vba_library_spelling(type_name) {
            return spelled.to_string();
        }
        if let Some(interface) = self.env.object_interface(type_name) {
            return interface.name;
        }
        type_name.to_string()
    }

    pub(crate) fn declared_symbol(&self, module: &str, offset: u32) -> Option<SymbolId> {
        self.declared
            .get(&(fold_identifier(module), offset))
            .copied()
    }

    /// The declaration site of a symbol the scanner recorded.
    pub(crate) fn symbol_target(&self, symbol: SymbolId) -> Option<Target> {
        let symbol = self.env.symbols.symbol(symbol)?;
        let module_name = symbol.provenance.module_name.as_deref()?;
        let module = self.analysis.module_named(self.ws, module_name)?;
        let range = match symbol.provenance.span {
            Some(span) => TextRange::new(span.start, span.end),
            None => TextRange::new(0, 0),
        };
        Some(Target::Site { module, range })
    }

    pub(crate) fn kind_of(&self, symbol: SymbolId) -> NameKind {
        let Some(symbol) = self.env.symbols.symbol(symbol) else {
            return NameKind::Variable;
        };
        match symbol.kind {
            SymbolKind::Project => NameKind::Project,
            SymbolKind::Module => {
                let name = self.env.symbols.name(symbol.name);
                let is_class = name.is_some_and(|name| {
                    self.env.all_modules().any(|m| {
                        fold_identifier(m.module_name) == name.folded
                            && matches!(
                                m.module_kind,
                                calcvba_symbol::manifest::ModuleKind::Class
                                    | calcvba_symbol::manifest::ModuleKind::Document
                                    | calcvba_symbol::manifest::ModuleKind::Form
                            )
                    })
                });
                if is_class {
                    NameKind::Class
                } else {
                    NameKind::Module
                }
            }
            SymbolKind::Class => NameKind::Class,
            SymbolKind::Type => NameKind::Type,
            SymbolKind::Enum => NameKind::Enum,
            SymbolKind::EnumMember => NameKind::EnumMember,
            SymbolKind::Procedure => NameKind::Sub,
            SymbolKind::Function => NameKind::Function,
            SymbolKind::Property => NameKind::Property,
            SymbolKind::Event | SymbolKind::ComEvent => NameKind::Event,
            SymbolKind::Field | SymbolKind::WithEventsField => NameKind::Field,
            SymbolKind::Parameter => NameKind::Parameter,
            SymbolKind::Local | SymbolKind::StaticLocal => NameKind::Variable,
            SymbolKind::Const => NameKind::Const,
            SymbolKind::LibraryConst => NameKind::LibraryConst,
            SymbolKind::LibraryProc | SymbolKind::StructuralIntrinsic | SymbolKind::ComMember => {
                if matches!(symbol.imp, SymbolImpl::Declare(_)) {
                    NameKind::Declare
                } else {
                    NameKind::LibraryFunction
                }
            }
            SymbolKind::PredeclaredObject => NameKind::LibraryObject,
        }
    }

    /// A symbol's value type: its declared type, or a function's or
    /// property's result type.
    pub(crate) fn type_of_symbol(&self, symbol: SymbolId) -> Option<VarTypeRef> {
        let symbol = self.env.symbols.symbol(symbol)?;
        match &symbol.imp {
            SymbolImpl::DeclaredType(ty) => Some(ty.clone()),
            SymbolImpl::Signature(sig) => self.env.signatures.get(*sig)?.return_type.clone(),
            SymbolImpl::Property(group) => {
                if let Some(get) = group.get {
                    return self.env.signatures.get(get)?.return_type.clone();
                }
                let setter = group.let_.or(group.set)?;
                self.env
                    .signatures
                    .get(setter)?
                    .params
                    .last()
                    .map(|p| p.ty.clone())
            }
            _ => None,
        }
    }

    fn declared_type_at(
        &self,
        view: &ModuleView<'a>,
        token: SyntaxToken<'a>,
    ) -> Option<VarTypeRef> {
        self.declared_symbol(view.name, token.offset)
            .and_then(|s| self.type_of_symbol(s))
    }
}

fn external_kind(route: &calcvba_symbol::DispatchRoute) -> NameKind {
    use calcvba_symbol::DispatchRoute;
    match route {
        DispatchRoute::ConstValue(_) | DispatchRoute::Value => NameKind::LibraryConst,
        DispatchRoute::PredeclaredObject(_) => NameKind::LibraryObject,
        _ => NameKind::LibraryFunction,
    }
}

fn find_in_scope_any(env: &ResolutionEnvironment, scope: ScopeId, name: &str) -> Option<SymbolId> {
    [
        SymbolNamespace::Local,
        SymbolNamespace::Procedure,
        SymbolNamespace::Member,
        SymbolNamespace::Type,
    ]
    .iter()
    .find_map(|ns| env.symbols.find_in_scope(scope, *ns, name).ok().flatten())
}

pub(crate) fn is_proc_decl(kind: SyntaxKind) -> bool {
    matches!(
        kind,
        SyntaxKind::SubDecl | SyntaxKind::FunctionDecl | SyntaxKind::PropertyDecl
    )
}

/// Whether a token can be a name: an identifier, a bracketed identifier or
/// `Me`.
pub(crate) fn is_name(token: SyntaxToken<'_>) -> bool {
    matches!(
        token.kind,
        SyntaxKind::Ident | SyntaxKind::BracketedIdent | SyntaxKind::KwMe
    )
}

fn same_token(a: Option<SyntaxToken<'_>>, b: SyntaxToken<'_>) -> bool {
    a.is_some_and(|a| a.offset == b.offset)
}

fn first_name(node: SyntaxNode<'_>) -> Option<SyntaxToken<'_>> {
    node.child_tokens()
        .into_iter()
        .find(|t| matches!(t.kind, SyntaxKind::Ident | SyntaxKind::BracketedIdent))
}

fn param_name(node: SyntaxNode<'_>) -> Option<SyntaxToken<'_>> {
    first_name(node)
}

pub(crate) fn declare_name(node: SyntaxNode<'_>) -> Option<SyntaxToken<'_>> {
    let mut tokens = node
        .child_tokens()
        .into_iter()
        .filter(|t| !t.kind.is_trivia());
    tokens.find(|t| matches!(t.kind, SyntaxKind::KwSub | SyntaxKind::KwFunction))?;
    tokens.next()
}

/// The label `name` defined in procedure `decl`.
fn find_label<'a>(decl: SyntaxNode<'a>, name: &str) -> Option<SyntaxToken<'a>> {
    let mut found = None;
    walk_with_path(decl, &mut Vec::new(), &mut |token, path| {
        if found.is_none()
            && path
                .last()
                .is_some_and(|n| n.kind() == SyntaxKind::LabelStmt)
            && !token.kind.is_trivia()
            && token.kind != SyntaxKind::Colon
            && token.text.eq_ignore_ascii_case(name)
        {
            found = Some(token);
        }
    });
    found
}

/// The first use of the bare name `name` in procedure `decl`.
fn first_use<'a>(decl: SyntaxNode<'a>, name: &str) -> Option<SyntaxToken<'a>> {
    let mut found = None;
    walk_with_path(decl, &mut Vec::new(), &mut |token, path| {
        if found.is_none()
            && is_name(token)
            && path
                .last()
                .is_some_and(|n| n.kind() == SyntaxKind::IdentExpr)
            && name_text(&token).eq_ignore_ascii_case(name)
        {
            found = Some(token);
        }
    });
    found
}

/// Visit every token under `node` with the nodes from `node` down to it.
pub(crate) fn walk_with_path<'a>(
    node: SyntaxNode<'a>,
    path: &mut Vec<SyntaxNode<'a>>,
    f: &mut impl FnMut(SyntaxToken<'a>, &[SyntaxNode<'a>]),
) {
    path.push(node);
    for child in node.children() {
        match child {
            calcvba_syntax::SyntaxElement::Token(token) => f(token, path),
            calcvba_syntax::SyntaxElement::Node(child) => walk_with_path(child, path, f),
        }
    }
    path.pop();
}

/// Every name token of `node`.
#[allow(dead_code)]
pub(crate) fn name_tokens(node: SyntaxNode<'_>) -> Vec<SyntaxToken<'_>> {
    let mut out = Vec::new();
    visit_tokens(node, &mut |t| {
        if is_name(t) {
            out.push(t)
        }
    });
    out
}
