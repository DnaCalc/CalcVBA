//! Scope and member lookup for completion, over the compiler's resolution
//! environment: the scope chain the binder resolves names through, the
//! providers it asks for members, and the declarations the scanner recorded.
//! Completion asks what could be written at a position, which the binder's
//! semantic model (what each written name binds to) does not answer;
//! navigation, references, hover, rename and symbols answer from that model.

use calcvba_bind::SymbolKey;
use calcvba_bundle::ProjectMemberKind;
use calcvba_com::{ComInterfaceIid, OptionalParamDefault};
use calcvba_symbol::ResolutionContext;
use calcvba_symbol::ResolutionEnvironment;
use calcvba_symbol::binding::{Binding, DispatchRoute};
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
    /// Whether it has parameters. If not, arguments written after it index its value.
    pub(crate) takes_arguments: bool,
    /// The binder's key for what the name resolved to, when it has one.
    pub(crate) key: Option<SymbolKey>,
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
    /// A referenced library, where it qualifies a name (`Excel.Range`).
    Library,
}

/// The receiver a member is looked up on.
#[derive(Debug, Clone)]
pub(crate) enum Receiver {
    Value(VarTypeRef),
    Module(String),
    Project(String),
    /// A referenced library (`Excel` in `Excel.Range`).
    Library(String),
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
}

impl<'a> Resolver<'a> {
    pub(crate) fn new(ws: &'a Solution, analysis: &'a ProjectAnalysis) -> Option<Self> {
        let env = analysis.env.as_ref().ok()?;
        Some(Self { ws, analysis, env })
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

    fn resolved_symbol(&self, symbol: SymbolId, name: &str) -> Resolved {
        Resolved {
            target: self
                .symbol_target(symbol)
                .unwrap_or_else(|| Target::External(ExternalName::bare(name))),
            kind: self.kind_of(symbol),
            ty: self.type_of_symbol(symbol),
            takes_arguments: self.symbol_takes_arguments(symbol),
            key: Some(SymbolKey::of_symbol(self.env, symbol)),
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
            takes_arguments: false,
            key: None,
        })
    }

    /// `binding`, or for a member of a library's application object named without that object
    /// (`Range`, `Excel.Range`) the member as the object's type declares it.
    pub(crate) fn app_object_member(
        &self,
        scope: ScopeId,
        binding: Binding,
        name: &str,
    ) -> Binding {
        app_object_type(&binding)
            .and_then(|ty| self.env.resolve_member_from_scope(scope, &ty, name, None))
            .unwrap_or(binding)
    }

    /// The type of what `name` denotes when `binding`, not a source symbol, says what it is.
    fn type_of_binding(&self, scope: ScopeId, binding: &Binding, name: &str) -> Option<VarTypeRef> {
        match self.app_object_member(scope, binding.clone(), name).route {
            DispatchRoute::ComMember { member, .. } => {
                Some(calcvba_bind::com_member_return_type(&member))
            }
            DispatchRoute::ComObjectRoot { type_name, .. } => Some(VarTypeRef::Object(type_name)),
            DispatchRoute::ExternMember {
                declared_return_type,
                ..
            } => declared_return_type,
            _ => None,
        }
    }

    /// What `binding`, not a source symbol, says about `name`.
    fn resolved_external(
        &self,
        scope: ScopeId,
        binding: &Binding,
        name: &str,
        target: ExternalName,
    ) -> Resolved {
        Resolved {
            target: Target::External(target),
            kind: external_kind(&binding.route),
            ty: self.type_of_binding(scope, binding, name),
            takes_arguments: self.binding_takes_arguments(scope, binding, name),
            key: SymbolKey::of_binding(self.env, binding, name),
        }
    }

    fn binding_takes_arguments(&self, scope: ScopeId, binding: &Binding, name: &str) -> bool {
        if let Some(symbol) = binding.symbol {
            return self.symbol_takes_arguments(symbol);
        }
        match self.app_object_member(scope, binding.clone(), name).route {
            // The locale parameter is not one that code gives.
            DispatchRoute::ComMember { member, .. } => (0..member.parameter_types.len()).any(|i| {
                !matches!(
                    member.parameter_optional_defaults.get(i),
                    Some(OptionalParamDefault::Lcid)
                )
            }),
            DispatchRoute::ExternMember { param_names, .. } => !param_names.is_empty(),
            _ => false,
        }
    }

    fn symbol_takes_arguments(&self, symbol: SymbolId) -> bool {
        let signature = match self.env.symbols.symbol(symbol).map(|s| &s.imp) {
            Some(SymbolImpl::Signature(signature)) => Some(*signature),
            Some(SymbolImpl::Property(group)) => group.get,
            _ => None,
        };
        signature
            .and_then(|signature| self.env.signatures.get(signature))
            .is_some_and(|signature| !signature.params.is_empty())
    }

    /// What `ty(index)` is: the type of the default member of `ty`.
    fn indexed_type(&self, scope: ScopeId, ty: VarTypeRef) -> Option<VarTypeRef> {
        let Some(binding) = self.env.resolve_default_member_from_scope(scope, &ty) else {
            return Some(ty);
        };
        if let Some(symbol) = binding.symbol {
            return self.type_of_symbol(symbol);
        }
        // Excel declares the default member of Range as Variant, since without an index it is the
        // cell's value. With one (`Cells(1, 1)`) it is always a Range, so its members are offered,
        // which the declaration alone would not allow.
        if let DispatchRoute::ComMember { member, .. } = &binding.route
            && member.interface_iid == ComInterfaceIid::parse(EXCEL_RANGE)
        {
            return Some(ty);
        }
        self.type_of_binding(scope, &binding, "")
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
                    && matches!(binding.route, DispatchRoute::PredeclaredObject(_))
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
                if let Some(binding) = self.env.resolve(&ResolutionContext::at(scope), name)
                    && let Some(ty) = self.type_of_binding(scope, &binding, name)
                {
                    return Some(Receiver::Value(ty));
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
                self.env
                    .is_library_name(name)
                    .then(|| Receiver::Library(name.to_string()))
            }
            SyntaxKind::MemberExpr => {
                let (member, name) = self.member_of(view, node, path)?;
                self.member_receiver(member, name)
            }
            SyntaxKind::IndexExpr | SyntaxKind::CallExpr => {
                let base = node.index_base().or_else(|| node.first_expr_child())?;
                // Whether the arguments are those of `base` (`Range("A1")`) or an index into its
                // value (`Worksheets(1)`).
                let (receiver, own_arguments) = match base.kind() {
                    SyntaxKind::MemberExpr => {
                        let (member, name) = self.member_of(view, base, path)?;
                        let own = member.takes_arguments;
                        (self.member_receiver(member, name)?, own)
                    }
                    SyntaxKind::IdentExpr => {
                        let token = base.ident_name_token()?;
                        let name = name_text(&token);
                        let own = self
                            .env
                            .resolve(&ResolutionContext::at(scope), name)
                            .is_some_and(|b| self.binding_takes_arguments(scope, &b, name));
                        (self.receiver_of(view, base, path)?, own)
                    }
                    _ => (self.receiver_of(view, base, path)?, false),
                };
                match receiver {
                    Receiver::Value(VarTypeRef::Array(element))
                    | Receiver::Value(VarTypeRef::FixedArray { element, .. }) => {
                        Some(Receiver::Value(*element))
                    }
                    Receiver::Value(ty @ VarTypeRef::Object(_))
                        if !own_arguments
                            && node
                                .index_arg_list()
                                .is_some_and(|list| !list.arg_items().is_empty()) =>
                    {
                        self.indexed_type(scope, ty).map(Receiver::Value)
                    }
                    other => Some(other),
                }
            }
            SyntaxKind::ParenExpr => self.receiver_of(view, node.paren_inner()?, path),
            SyntaxKind::NewExpr => Some(Receiver::Value(VarTypeRef::Object(node.new_type_name()?))),
            _ => None,
        }
    }

    /// The member a `MemberExpr` names, and its name as written.
    fn member_of(
        &self,
        view: &ModuleView<'a>,
        node: SyntaxNode<'a>,
        path: &[SyntaxNode<'a>],
    ) -> Option<(Resolved, &'a str)> {
        let receiver = match node.member_receiver() {
            Some(inner) => self.receiver_of(view, inner, path)?,
            None => self.with_receiver(view, path)?,
        };
        let name = name_text(&node.member_name_token()?);
        let member = self.resolve_member(self.scope_of(view, path), &receiver, name)?;
        Some((member, name))
    }

    /// `member`, written `name`, as a receiver.
    fn member_receiver(&self, member: Resolved, name: &str) -> Option<Receiver> {
        match member.kind {
            NameKind::Module => Some(Receiver::Module(name.to_string())),
            NameKind::Enum => match &member.target {
                Target::Site { .. } => self.enum_symbol_named(name).map(Receiver::Enum),
                Target::External(_) => None,
            },
            _ => member.ty.map(Receiver::Value),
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
        // The With's own object is resolved where the With stands: a
        // leading `.` in it is a member of the enclosing With's object.
        self.receiver_of(view, object, &path[..index])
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
                    None => self.resolved_external(scope, &binding, name, ExternalName::bare(name)),
                })
            }
            Receiver::Library(library) => {
                let binding = self.env.resolve_qualified(&[library.as_str(), name])?;
                Some(self.resolved_external(scope, &binding, name, ExternalName::bare(name)))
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
                            DispatchRoute::ComMember { member_name, .. } => member_name.as_str(),
                            _ => name,
                        };
                        let target = ExternalName::member(&self.type_display(type_name), member);
                        self.resolved_external(scope, &binding, name, target)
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
                            takes_arguments: false,
                            key: Some(SymbolKey::of_udt_field(self.env, type_name, field)),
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
}

/// The interface id of Excel's Range.
const EXCEL_RANGE: &str = "{00020846-0000-0000-C000-000000000046}";

/// The type of the application object whose member `binding` is, named without the object.
pub(crate) fn app_object_type(binding: &Binding) -> Option<VarTypeRef> {
    match &binding.route {
        DispatchRoute::AppObjectMember { type_name, .. } => {
            Some(VarTypeRef::Object(type_name.clone()))
        }
        _ => None,
    }
}

fn external_kind(route: &DispatchRoute) -> NameKind {
    match route {
        DispatchRoute::ConstValue(_) | DispatchRoute::Value => NameKind::LibraryConst,
        DispatchRoute::PredeclaredObject(_) => NameKind::LibraryObject,
        _ => NameKind::LibraryFunction,
    }
}

pub(crate) fn find_in_scope_any(
    env: &ResolutionEnvironment,
    scope: ScopeId,
    name: &str,
) -> Option<SymbolId> {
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

fn first_name(node: SyntaxNode<'_>) -> Option<SyntaxToken<'_>> {
    node.child_tokens()
        .into_iter()
        .find(|t| matches!(t.kind, SyntaxKind::Ident | SyntaxKind::BracketedIdent))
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
