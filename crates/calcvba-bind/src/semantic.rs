//! The semantic model: an error-tolerant binding of a whole project for
//! editors and tools.
//!
//! [`analyze_program`] binds a project exactly as the compiler does, except
//! that a compile error does not stop it: the error is recorded with its
//! module and span, the statement (or declaration) that raised it is left out
//! and binding goes on with the next one. The first error recorded is the
//! error an ordinary compile ([`crate::bind_program_located`]) returns, at the
//! same place; the ordinary compile paths do not collect and are unchanged.
//!
//! While it binds, the analysis records what each name resolved to and the
//! type of each expression. The binder resolves a name by the text of its
//! token (a slice of the syntax tree's own text), so each resolution is
//! traced back to the token by the address of that text; names the binder
//! builds itself (qualified paths, suffixed library names) are linked to
//! their tokens explicitly. Every symbol has a [`SymbolKey`]: its folded
//! declaration path, the same in every analysis of the same declarations.

use std::cell::RefCell;
use std::collections::HashMap;

use calcvba_diagnostics::SourceSpan;
use calcvba_symbol::ResolutionEnvironment;
use calcvba_symbol::binding::{Binding, DispatchRoute};
use calcvba_symbol::manifest::SymbolProjectManifest;
use calcvba_symbol::model::{ScopeId, SymbolId, SymbolImpl, SymbolKind, fold_identifier};
use calcvba_symbol::portability::Mode;
use calcvba_symbol::signature::VarTypeRef;
use calcvba_symbol::{SymbolModelError, TypeLibResolver, build_resolution_environment};
use calcvba_syntax::{SyntaxElement, SyntaxNode, SyntaxToken};

use crate::error::{BindError, BindErrorSite, LocatedBindError};
use crate::{ErrorSites, bind_one_with};

/// A symbol's identity across analyses: its declaration path, folded, with
/// segments separated by `.` (`vbaproject.module1.main.total`). A property
/// accessor's own parameters and locals sit under `name get`/`name let`/
/// `name set`; a label is its procedure's path and `name:`. A member of a
/// library or type library is keyed by its library type and name.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SymbolKey(String);

impl SymbolKey {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for SymbolKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// A place in a module's text: the module by the name the compiler scanned it
/// under, and a byte span.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceLocation {
    pub module: String,
    pub span: SourceSpan,
}

impl SourceLocation {
    fn contains(&self, module: &str, offset: u32) -> bool {
        self.module.eq_ignore_ascii_case(module)
            && self.span.start <= offset
            && offset <= self.span.end
    }

    fn order(&self) -> (String, u32, u32) {
        (
            fold_identifier(&self.module),
            self.span.start,
            self.span.end,
        )
    }
}

/// What kind of thing a symbol is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SemanticSymbolKind {
    /// A symbol of the compiler's symbol table: a source declaration or a
    /// library member it holds.
    Declared(SymbolKind),
    /// A variable a procedure declares by using it (no `Option Explicit`).
    ImplicitVariable,
    /// A line label.
    Label,
    /// A field of a user-defined `Type`.
    UdtField,
    /// A member reached through a library or type library the compiler does
    /// not hold as a symbol.
    External,
}

/// A symbol of the project or of what it references.
#[derive(Debug, Clone)]
pub struct SemanticSymbol {
    pub key: SymbolKey,
    /// The name as first written.
    pub name: String,
    pub kind: SemanticSymbolKind,
    /// The declared name in source; for an implicit variable its first use.
    /// `None` for a library member.
    pub declaration: Option<SourceLocation>,
    /// A variable's, constant's or parameter's declared type, or a function's
    /// or property's value type.
    pub ty: Option<VarTypeRef>,
}

/// A use of a symbol: the name token and the symbol it binds to.
#[derive(Debug, Clone)]
pub struct SymbolReference {
    pub location: SourceLocation,
    pub symbol: SymbolKey,
}

/// The type the binder gave an expression.
#[derive(Debug, Clone)]
pub struct ExpressionType {
    pub location: SourceLocation,
    pub ty: VarTypeRef,
}

/// One project's semantic model.
#[derive(Debug, Default)]
pub struct SemanticModel {
    /// Every compile error, in the order the compiler meets them: project
    /// order of modules, then text order within each procedure.
    pub errors: Vec<LocatedBindError>,
    /// Every symbol declared in the project's modules (and in referenced
    /// projects' modules), then every other symbol a name binds to.
    pub symbols: Vec<SemanticSymbol>,
    /// Every name the binder bound, in module and text order. Declarations
    /// are not references.
    pub references: Vec<SymbolReference>,
    /// The type of every expression the binder bound, in module and text
    /// order.
    pub expression_types: Vec<ExpressionType>,
    by_key: HashMap<SymbolKey, usize>,
}

impl SemanticModel {
    /// The symbol with this key.
    pub fn symbol(&self, key: &SymbolKey) -> Option<&SemanticSymbol> {
        self.by_key.get(key).map(|&index| &self.symbols[index])
    }

    /// The symbol named at `offset` of `module`: the symbol a bound name
    /// there refers to, or the symbol declared there. An offset at either end
    /// of a name is on it.
    pub fn symbol_at(&self, module: &str, offset: u32) -> Option<&SemanticSymbol> {
        let reference = self
            .references
            .iter()
            .find(|r| r.location.contains(module, offset));
        if let Some(reference) = reference {
            return self.symbol(&reference.symbol);
        }
        self.symbols.iter().find(|s| {
            s.declaration
                .as_ref()
                .is_some_and(|d| d.contains(module, offset) && d.span.start < d.span.end)
                && s.kind != SemanticSymbolKind::ImplicitVariable
        })
    }

    /// Every use of the symbol, in module and text order (not its declaration).
    pub fn references_to<'m>(
        &'m self,
        key: &'m SymbolKey,
    ) -> impl Iterator<Item = &'m SymbolReference> + 'm {
        self.references.iter().filter(move |r| r.symbol == *key)
    }

    /// The type of the expression spanning exactly `start..end` in `module`.
    pub fn expression_type(&self, module: &str, start: u32, end: u32) -> Option<&VarTypeRef> {
        self.expression_types
            .iter()
            .find(|t| {
                t.location.module.eq_ignore_ascii_case(module)
                    && t.location.span.start == start
                    && t.location.span.end == end
            })
            .map(|t| &t.ty)
    }
}

/// Bind `manifest`'s project, collecting every compile error instead of
/// stopping at the first, and record what every name binds to.
///
/// An error building the resolution environment (a module that does not
/// parse, a duplicate declaration) stops the analysis there, as it stops the
/// compiler, and is the only error reported.
pub fn analyze_program(
    manifest: &SymbolProjectManifest,
    typelibs: &dyn TypeLibResolver,
    mode: Mode,
) -> SemanticModel {
    let manifest =
        &*calcvba_symbol::scripting::with_builtin_scripting(manifest, typelibs.dictionary_source());
    let env = match build_resolution_environment(manifest, typelibs) {
        Ok(env) => env,
        Err(error) => {
            return SemanticModel {
                errors: vec![symbol_model_error(error)],
                ..SemanticModel::default()
            };
        }
    };
    let sites = ErrorSites::default();
    let collector = Collector::default();
    if let Err(error) = bind_one_with(&env, manifest, mode, &sites, false, Some(&collector)) {
        let site = sites.take(&error);
        collector.push(LocatedBindError { error, site });
    }
    collector.finish(&env)
}

/// A symbol-model error, placed at its first parse error when it has one.
pub(crate) fn symbol_model_error(error: SymbolModelError) -> LocatedBindError {
    let site = match &error {
        SymbolModelError::Parse { module, errors, .. } => {
            errors.first().map(|first| BindErrorSite {
                module: module.clone(),
                span: SourceSpan::point(first.offset),
            })
        }
        _ => None,
    };
    LocatedBindError {
        error: BindError::Symbol(error),
        site,
    }
}

/// What a name was bound to, before it has a key.
#[derive(Debug, Clone)]
pub(crate) enum LinkTarget {
    Symbol(SymbolId),
    /// The procedure whose scope this is (a function's name used as its
    /// result inside it).
    Procedure(ScopeId),
    /// A variable a procedure declares by using it; the folded name.
    Implicit {
        scope: ScopeId,
        name: String,
    },
    /// A label of a procedure; the folded name.
    Label {
        scope: ScopeId,
        name: String,
    },
    /// A field of a user-defined type: the UDT as the binder names it, and
    /// the folded field name.
    UdtField {
        udt: String,
        field: String,
    },
    /// A member the symbol table does not hold, by its unfolded path.
    External(String),
}

impl LinkTarget {
    /// The target of a resolved name, `name` as written.
    pub(crate) fn of_binding(binding: &Binding, name: &str) -> Option<Self> {
        if let Some(symbol) = binding.symbol {
            return Some(Self::Symbol(symbol));
        }
        let name = crate::unbracket_identifier(name);
        let path = match &binding.route {
            DispatchRoute::ExternMember {
                unit,
                owner,
                member,
                ..
            } => format!("{unit}.{owner}.{member}"),
            DispatchRoute::ComMember {
                interface_name,
                member_name,
                ..
            } => format!("{interface_name}.{member_name}"),
            DispatchRoute::AppObjectMember { type_name, .. } => format!("{type_name}.{name}"),
            DispatchRoute::ComObjectRoot { type_name, .. } => type_name.clone(),
            DispatchRoute::Native(_)
            | DispatchRoute::Structural(_)
            | DispatchRoute::SpecialForm(_)
            | DispatchRoute::ErrMember(_)
            | DispatchRoute::PredeclaredObject(_)
            | DispatchRoute::ConstValue(_) => format!("VBA.{name}"),
            DispatchRoute::Unresolved => return None,
            _ => name.to_string(),
        };
        Some(Self::External(path))
    }
}

/// A name the binder bound, by the address of its text, or a declaration
/// the binder met (a label definition).
struct Link {
    address: usize,
    target: LinkTarget,
    declaration: bool,
}

/// An expression's type, by the address of its first token's text.
struct TypeRecord {
    address: usize,
    start: u32,
    end: u32,
    ty: VarTypeRef,
}

/// What an analysis has collected so far.
#[derive(Default)]
pub(crate) struct Collector {
    errors: RefCell<Vec<LocatedBindError>>,
    links: RefCell<Vec<Link>>,
    types: RefCell<Vec<TypeRecord>>,
}

impl Collector {
    pub(crate) fn push(&self, error: LocatedBindError) {
        self.errors.borrow_mut().push(error);
    }

    /// Record that the name whose text is `name` (a slice of a token's text)
    /// binds to `target`. A later record for the same token replaces it.
    pub(crate) fn link(&self, name: &str, target: LinkTarget) {
        self.links.borrow_mut().push(Link {
            address: name.as_ptr() as usize,
            target,
            declaration: false,
        });
    }

    /// Record a declaration the symbol table does not hold (a label).
    pub(crate) fn declare(&self, token: SyntaxToken<'_>, target: LinkTarget) {
        self.links.borrow_mut().push(Link {
            address: token.text.as_ptr() as usize,
            target,
            declaration: true,
        });
    }

    /// Record the type of the expression `node`.
    pub(crate) fn expression_type(&self, node: SyntaxNode<'_>, ty: &VarTypeRef) {
        let Some((first, start, end)) = significant_range(node) else {
            return;
        };
        self.types.borrow_mut().push(TypeRecord {
            address: first.text.as_ptr() as usize,
            start,
            end,
            ty: ty.clone(),
        });
    }

    fn finish(self, env: &ResolutionEnvironment) -> SemanticModel {
        let index = TokenIndex::build(env);
        let mut model = SemanticModel {
            errors: self.errors.take(),
            ..SemanticModel::default()
        };
        let keys = KeyMaker { env };

        // Declared symbols: everything the scanner recorded with a source place.
        for symbol in env.symbols.symbols() {
            let (Some(module), Some(span)) = (
                symbol.provenance.module_name.as_ref(),
                symbol.provenance.span,
            ) else {
                continue;
            };
            model.add_symbol(SemanticSymbol {
                key: keys.symbol(symbol.id),
                name: keys.symbol_name(symbol.id),
                kind: SemanticSymbolKind::Declared(symbol.kind),
                declaration: Some(SourceLocation {
                    module: module.clone(),
                    span: SourceSpan::new(span.start, span.end),
                }),
                ty: keys.symbol_type(symbol.id),
            });
        }

        // Fields of user-defined types, under their Type's key.
        for cst in env.all_modules() {
            for block in cst
                .syntax
                .children_of(calcvba_syntax::SyntaxKind::TypeBlock)
            {
                let Some(type_token) = first_name_token(block) else {
                    continue;
                };
                let Some(type_key) = model
                    .symbols
                    .iter()
                    .find(|s| {
                        s.kind == SemanticSymbolKind::Declared(SymbolKind::Type)
                            && s.declaration.as_ref().is_some_and(|d| {
                                d.module == cst.module_name && d.span.start == type_token.offset
                            })
                    })
                    .map(|s| s.key.clone())
                else {
                    continue;
                };
                for field in block.type_fields() {
                    let Some(name) = field.declarator_name() else {
                        continue;
                    };
                    let written = crate::unbracket_identifier(name.text);
                    let (start, end) = name.range();
                    model.add_symbol(SemanticSymbol {
                        key: SymbolKey(format!("{type_key}.{}", fold_identifier(written))),
                        name: written.to_string(),
                        kind: SemanticSymbolKind::UdtField,
                        declaration: Some(SourceLocation {
                            module: cst.module_name.to_string(),
                            span: SourceSpan::new(start, end),
                        }),
                        ty: env
                            .udt_field(type_key.as_str(), written)
                            .map(|(_, ty)| ty.clone()),
                    });
                }
            }
        }

        // Type names in declarations and `New`, which the binder does not
        // resolve as names.
        for cst in env.modules() {
            link_type_names(env, cst.module_scope, cst.syntax, &self);
        }

        // Links, by token; a later link for a token replaces an earlier one.
        let mut by_token: HashMap<(usize, u32), (Link, u32)> = HashMap::new();
        for link in self.links.into_inner() {
            let Some((module, offset, len)) = index.locate(link.address) else {
                continue;
            };
            by_token.insert((module, offset), (link, len));
        }
        let mut links: Vec<_> = by_token.into_iter().collect();
        links.sort_by_key(|((module, offset), _)| (*module, *offset));
        for ((module, offset), (link, len)) in links {
            let location = SourceLocation {
                module: index.modules[module].clone(),
                span: SourceSpan::new(offset, offset + len),
            };
            let name = index.text(module, offset, len);
            let key = keys.target(&link.target);
            if model.symbol(&key).is_none() {
                let (kind, ty) = match &link.target {
                    LinkTarget::Symbol(id) => (
                        SemanticSymbolKind::Declared(
                            env.symbols
                                .symbol(*id)
                                .map_or(SymbolKind::Local, |s| s.kind),
                        ),
                        keys.symbol_type(*id),
                    ),
                    LinkTarget::Procedure(_) => continue,
                    LinkTarget::Implicit { .. } => (SemanticSymbolKind::ImplicitVariable, None),
                    LinkTarget::Label { .. } => (SemanticSymbolKind::Label, None),
                    LinkTarget::UdtField { udt, field } => (
                        SemanticSymbolKind::UdtField,
                        env.udt_field(udt, field).map(|(_, ty)| ty.clone()),
                    ),
                    LinkTarget::External(_) => (SemanticSymbolKind::External, None),
                };
                let declared_here =
                    link.declaration || matches!(link.target, LinkTarget::Implicit { .. });
                model.add_symbol(SemanticSymbol {
                    key: key.clone(),
                    name: match &link.target {
                        LinkTarget::Symbol(id) => keys.symbol_name(*id),
                        _ => crate::unbracket_identifier(&name).to_string(),
                    },
                    kind,
                    declaration: declared_here.then(|| location.clone()),
                    ty,
                });
            } else if link.declaration
                && let Some(&at) = model.by_key.get(&key)
            {
                model.symbols[at].declaration = Some(location.clone());
            }
            if !link.declaration {
                model.references.push(SymbolReference {
                    location,
                    symbol: key,
                });
            }
        }

        let mut types: HashMap<(usize, u32, u32), VarTypeRef> = HashMap::new();
        for record in self.types.into_inner() {
            if let Some((module, _, _)) = index.locate(record.address) {
                types.insert((module, record.start, record.end), record.ty);
            }
        }
        let mut types: Vec<_> = types.into_iter().collect();
        types.sort_by(|a, b| a.0.cmp(&b.0));
        model.expression_types = types
            .into_iter()
            .map(|((module, start, end), ty)| ExpressionType {
                location: SourceLocation {
                    module: index.modules[module].clone(),
                    span: SourceSpan::new(start, end),
                },
                ty,
            })
            .collect();
        // A declaration the binder resolves (a `Dim`'s own name, to find its
        // slot) is the declaration, not a use.
        let declarations: std::collections::HashSet<(String, u32, u32)> = model
            .symbols
            .iter()
            .filter(|s| s.kind != SemanticSymbolKind::ImplicitVariable)
            .filter_map(|s| s.declaration.as_ref().map(SourceLocation::order))
            .collect();
        model
            .references
            .retain(|reference| !declarations.contains(&reference.location.order()));
        model
            .references
            .sort_by_key(|reference| reference.location.order());
        model
            .expression_types
            .sort_by_key(|record| record.location.order());
        model
    }
}

impl SemanticModel {
    fn add_symbol(&mut self, symbol: SemanticSymbol) {
        if self.by_key.contains_key(&symbol.key) {
            return;
        }
        self.by_key.insert(symbol.key.clone(), self.symbols.len());
        self.symbols.push(symbol);
    }
}

/// The first name token directly under `node` (a `Type` block's name).
fn first_name_token(node: SyntaxNode<'_>) -> Option<SyntaxToken<'_>> {
    node.child_tokens().into_iter().find(|t| {
        matches!(
            t.kind,
            calcvba_syntax::SyntaxKind::Ident | calcvba_syntax::SyntaxKind::BracketedIdent
        )
    })
}

/// The names VBA's built-in types are written with, which name no symbol.
const BUILTIN_TYPE_NAMES: &[&str] = &[
    "any", "boolean", "byte", "currency", "date", "decimal", "double", "integer", "long",
    "longlong", "longptr", "object", "single", "string", "variant",
];

/// Link each name of every `As` type and `New` class under `node` to the
/// class, module, Type, Enum or project it names.
fn link_type_names(
    env: &ResolutionEnvironment,
    scope: ScopeId,
    node: SyntaxNode<'_>,
    collector: &Collector,
) {
    use calcvba_syntax::SyntaxKind;
    for child in node.child_nodes() {
        if matches!(child.kind(), SyntaxKind::TypeRef | SyntaxKind::NewExpr) {
            let names: Vec<SyntaxToken<'_>> = child
                .child_tokens()
                .into_iter()
                .filter(|t| {
                    matches!(t.kind, SyntaxKind::Ident | SyntaxKind::BracketedIdent)
                        || (t.kind.is_keyword()
                            && !matches!(t.kind, SyntaxKind::KwNew | SyntaxKind::KwAs))
                })
                .collect();
            for end in 1..=names.len() {
                let parts: Vec<&str> = names[..end]
                    .iter()
                    .map(|t| crate::unbracket_identifier(t.text))
                    .collect();
                if end == 1 && BUILTIN_TYPE_NAMES.contains(&fold_identifier(parts[0]).as_str()) {
                    break;
                }
                let binding = if end == 1 {
                    env.resolve(&calcvba_symbol::ResolutionContext::at(scope), parts[0])
                } else {
                    env.resolve_qualified(&parts)
                };
                let Some(binding) = binding else {
                    continue;
                };
                let names_a_type = binding
                    .symbol
                    .and_then(|id| env.symbols.symbol(id))
                    .is_some_and(|symbol| {
                        matches!(
                            symbol.kind,
                            SymbolKind::Class
                                | SymbolKind::Module
                                | SymbolKind::Type
                                | SymbolKind::Enum
                                | SymbolKind::Project
                        )
                    });
                if names_a_type
                    && let Some(target) = LinkTarget::of_binding(&binding, names[end - 1].text)
                {
                    collector.link(names[end - 1].text, target);
                }
            }
        }
        link_type_names(env, scope, child, collector);
    }
}

/// The first and last significant tokens' range of `node`, and its first token.
fn significant_range<'a>(node: SyntaxNode<'a>) -> Option<(SyntaxToken<'a>, u32, u32)> {
    let first = node.first_token()?;
    let last = last_significant_token(node)?;
    Some((first, first.offset, last.offset + last.text.len() as u32))
}

fn last_significant_token(node: SyntaxNode<'_>) -> Option<SyntaxToken<'_>> {
    for child in node.children().into_iter().rev() {
        match child {
            SyntaxElement::Token(token) if !token.kind.is_trivia() && !token.text.is_empty() => {
                return Some(token);
            }
            SyntaxElement::Node(child) => {
                if let Some(token) = last_significant_token(child) {
                    return Some(token);
                }
            }
            SyntaxElement::Token(_) => {}
        }
    }
    None
}

/// Every token of every module the environment holds, by the address of its
/// text.
struct TokenIndex<'e> {
    modules: Vec<String>,
    roots: Vec<SyntaxNode<'e>>,
    /// (text start address, text length, module, offset), by address.
    tokens: Vec<(usize, u32, usize, u32)>,
}

impl<'e> TokenIndex<'e> {
    fn build(env: &'e ResolutionEnvironment) -> Self {
        let mut index = Self {
            modules: Vec::new(),
            roots: Vec::new(),
            tokens: Vec::new(),
        };
        for (module, cst) in env.all_modules().enumerate() {
            index.modules.push(cst.module_name.to_string());
            index.roots.push(cst.syntax);
            collect_tokens(cst.syntax, module, &mut index.tokens);
        }
        index.tokens.sort_unstable_by_key(|t| t.0);
        index
    }

    /// The module, token offset and token length of the token whose text
    /// holds `address`.
    fn locate(&self, address: usize) -> Option<(usize, u32, u32)> {
        let at = self.tokens.partition_point(|t| t.0 <= address);
        let &(start, len, module, offset) = self.tokens.get(at.checked_sub(1)?)?;
        (address < start + len as usize).then_some((module, offset, len))
    }

    fn text(&self, module: usize, offset: u32, len: u32) -> String {
        match self.roots[module].token_at_offset(offset + len / 2) {
            calcvba_syntax::red::TokenAtOffset::Single(token)
            | calcvba_syntax::red::TokenAtOffset::Between(token, _) => token.text.to_string(),
            calcvba_syntax::red::TokenAtOffset::None => String::new(),
        }
    }
}

fn collect_tokens(node: SyntaxNode<'_>, module: usize, out: &mut Vec<(usize, u32, usize, u32)>) {
    for child in node.children() {
        match child {
            SyntaxElement::Token(token) => {
                if !token.text.is_empty() && !token.kind.is_trivia() {
                    out.push((
                        token.text.as_ptr() as usize,
                        token.text.len() as u32,
                        module,
                        token.offset,
                    ));
                }
            }
            SyntaxElement::Node(child) => collect_tokens(child, module, out),
        }
    }
}

/// Keys from the environment's scopes and names.
struct KeyMaker<'e> {
    env: &'e ResolutionEnvironment,
}

impl KeyMaker<'_> {
    fn scope_path(&self, scope: ScopeId) -> Vec<String> {
        let mut path = Vec::new();
        let mut current = Some(scope);
        while let Some(id) = current {
            let Ok(scope) = self.env.symbols.scope(id) else {
                break;
            };
            if let Some(name) = scope.name.and_then(|n| self.env.symbols.name(n)) {
                path.push(name.folded.clone());
            }
            current = scope.parent;
        }
        path.reverse();
        path
    }

    fn symbol(&self, id: SymbolId) -> SymbolKey {
        let Some(symbol) = self.env.symbols.symbol(id) else {
            return SymbolKey(format!("#{}", id.0));
        };
        let mut path = self.scope_path(symbol.scope);
        if let Some(name) = self.env.symbols.name(symbol.name) {
            path.push(name.folded.clone());
        }
        SymbolKey(path.join("."))
    }

    fn symbol_name(&self, id: SymbolId) -> String {
        self.env
            .symbols
            .symbol(id)
            .and_then(|s| self.env.symbols.name(s.name))
            .map(|n| n.first_spelling.clone())
            .unwrap_or_default()
    }

    fn symbol_type(&self, id: SymbolId) -> Option<VarTypeRef> {
        match &self.env.symbols.symbol(id)?.imp {
            SymbolImpl::DeclaredType(ty) => Some(ty.clone()),
            SymbolImpl::Signature(signature) => {
                self.env.signatures.get(*signature)?.return_type.clone()
            }
            SymbolImpl::Property(group) => {
                let get = group.get?;
                self.env.signatures.get(get)?.return_type.clone()
            }
            _ => None,
        }
    }

    fn target(&self, target: &LinkTarget) -> SymbolKey {
        match target {
            LinkTarget::Symbol(id) => self.symbol(*id),
            LinkTarget::Procedure(scope) => {
                let mut path = self.scope_path(*scope);
                if let Some(last) = path.last_mut() {
                    for accessor in [" get", " let", " set"] {
                        if let Some(property) = last.strip_suffix(accessor) {
                            *last = property.to_string();
                        }
                    }
                }
                SymbolKey(path.join("."))
            }
            LinkTarget::Implicit { scope, name } => {
                let mut path = self.scope_path(*scope);
                path.push(name.clone());
                SymbolKey(path.join("."))
            }
            LinkTarget::Label { scope, name } => {
                let mut path = self.scope_path(*scope);
                path.push(format!("{name}:"));
                SymbolKey(path.join("."))
            }
            LinkTarget::UdtField { udt, field } => {
                let udt = self
                    .env
                    .canonical_udt_name(udt)
                    .map_or_else(|| fold_identifier(udt), str::to_string);
                SymbolKey(format!("{udt}.{field}"))
            }
            LinkTarget::External(path) => SymbolKey(fold_identifier(path)),
        }
    }
}
