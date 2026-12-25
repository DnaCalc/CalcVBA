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

use calcvba_bundle::ProjectMemberKind;
use calcvba_com::{ComInterfaceIid, TypeLibMemberMetadata};
use calcvba_diagnostics::SourceSpan;
use calcvba_symbol::ResolutionEnvironment;
use calcvba_symbol::binding::{Binding, DispatchRoute};
use calcvba_symbol::manifest::SymbolProjectManifest;
use calcvba_symbol::model::{ScopeId, SymbolId, SymbolImpl, SymbolKind, fold_identifier};
use calcvba_symbol::portability::Mode;
use calcvba_symbol::signature::VarTypeRef;
use calcvba_symbol::{
    LocatedSymbolError, SymbolModelError, TypeLibResolver, build_resolution_environment_located,
};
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

    /// The key [`analyze_program`] gives symbol `id` of `env`. Keys follow
    /// names, not ids, so any environment built from the same manifest gives
    /// the same key.
    pub fn of_symbol(env: &ResolutionEnvironment, id: SymbolId) -> SymbolKey {
        KeyMaker { env }.symbol(id)
    }

    /// The key of what resolving `name` (as written) gave: the symbol's key,
    /// or the path key of a library or type-library member the symbol table
    /// does not hold (`vba.interaction.msgbox`); `None` when `binding` names
    /// nothing a key can follow.
    pub fn of_binding(
        env: &ResolutionEnvironment,
        binding: &Binding,
        name: &str,
    ) -> Option<SymbolKey> {
        LinkTarget::of_binding(binding, name).map(|target| KeyMaker { env }.target(&target))
    }

    /// The key of field `field` (as written) of the user-defined type `udt`.
    pub fn of_udt_field(env: &ResolutionEnvironment, udt: &str, field: &str) -> SymbolKey {
        KeyMaker { env }.target(&LinkTarget::UdtField {
            udt: udt.to_string(),
            field: fold_identifier(crate::unbracket_identifier(field)),
        })
    }
}

impl std::fmt::Display for SymbolKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// A place in a module's text: the project the module belongs to (the
/// analyzed project or one it references), the module by the name the
/// compiler scanned it under, and a byte span.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceLocation {
    pub project: String,
    pub module: String,
    pub span: SourceSpan,
}

impl SourceLocation {
    fn is_in(&self, project: &str, module: &str) -> bool {
        self.project.eq_ignore_ascii_case(project) && self.module.eq_ignore_ascii_case(module)
    }

    fn contains(&self, project: &str, module: &str, offset: u32) -> bool {
        self.is_in(project, module) && self.span.start <= offset && offset <= self.span.end
    }

    fn order(&self) -> (String, String, u32, u32) {
        (
            fold_identifier(&self.project),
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
    /// A member called by name at run time on an `Object` or `Variant`
    /// value: every such use of one name shares the key `*.name`.
    LateBound,
    /// A project, named as the qualifier of one of its members (`Lib` in
    /// `Lib.Util.F`).
    Project,
    /// A referenced library, named as the qualifier of one of its names
    /// (`Excel` in `Excel.Range`); its key is its name. A project of the same
    /// name comes first, and is then what the qualifier names.
    Library,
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

/// One early-bound Automation call selected by the binder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemanticComCall {
    /// The selector token, or the receiver token for an omitted selector.
    pub location: SourceLocation,
    /// The declared receiver type used to resolve the member.
    pub interface_name: String,
    /// The COM identity of the interface that defines the member, when available.
    pub interface_iid: Option<ComInterfaceIid>,
    pub member_name: String,
    pub dispid: i32,
    pub kind: ProjectMemberKind,
    /// The binder selected a default member without an explicit selector.
    pub implicit_default: bool,
}

/// An implicit default member reached through object dispatch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemanticDefaultDispatch {
    pub location: SourceLocation,
    pub kind: ProjectMemberKind,
    /// The bound member, or `None` if the object selects it at run time.
    pub member: Option<SymbolKey>,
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
    /// are not references. A referenced project's procedure bodies are not
    /// bound here (its own analysis binds them); its declarations are among
    /// the symbols.
    pub references: Vec<SymbolReference>,
    /// The type of every expression the binder bound, in module and text
    /// order.
    pub expression_types: Vec<ExpressionType>,
    /// Resolved early-bound Automation calls in module and text order. An
    /// implicit default access may share its token with another bound call.
    pub com_calls: Vec<SemanticComCall>,
    /// Default accesses through object dispatch, in module and text order.
    pub default_dispatches: Vec<SemanticDefaultDispatch>,
    by_key: HashMap<SymbolKey, usize>,
}

impl SemanticModel {
    /// The symbol with this key.
    pub fn symbol(&self, key: &SymbolKey) -> Option<&SemanticSymbol> {
        self.by_key.get(key).map(|&index| &self.symbols[index])
    }

    /// The symbol named at `offset` of `project`'s `module`: the symbol a
    /// bound name there refers to, or the symbol declared there. An offset at
    /// either end of a name is on it.
    pub fn symbol_at(&self, project: &str, module: &str, offset: u32) -> Option<&SemanticSymbol> {
        let reference = self
            .references
            .iter()
            .find(|r| r.location.contains(project, module, offset));
        if let Some(reference) = reference {
            return self.symbol(&reference.symbol);
        }
        self.symbols.iter().find(|s| {
            s.declaration
                .as_ref()
                .is_some_and(|d| d.contains(project, module, offset) && d.span.start < d.span.end)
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

    /// The type of the expression spanning exactly `start..end` in
    /// `project`'s `module`.
    pub fn expression_type(
        &self,
        project: &str,
        module: &str,
        start: u32,
        end: u32,
    ) -> Option<&VarTypeRef> {
        self.expression_types
            .iter()
            .find(|t| {
                t.location.is_in(project, module)
                    && t.location.span.start == start
                    && t.location.span.end == end
            })
            .map(|t| &t.ty)
    }
}

/// Bind `manifest`'s project, collecting every compile error instead of
/// stopping at the first, and record what every name binds to.
///
/// A module that does not parse binds as far as its tree recovered: each
/// line that does not parse is reported once. Binding errors on that line
/// and malformed recovered trees are omitted. A declaration the compiler
/// rejects (a duplicate, a misplaced `WithEvents`) is reported at the
/// declaration and left out.
/// Errors come in the order the compiler meets them: each module's parse
/// and declaration errors, in project order, then the binder's.
pub fn analyze_program(
    manifest: &SymbolProjectManifest,
    typelibs: &dyn TypeLibResolver,
    mode: Mode,
) -> SemanticModel {
    let effective =
        calcvba_symbol::scripting::with_builtin_scripting(manifest, typelibs.dictionary_source());
    let maps = text_maps(manifest, &effective);
    let (env, env_errors) = build_resolution_environment_located(&effective, typelibs, true);
    let unparsed = UnparsedLines::of(&env_errors);
    let mut errors: Vec<LocatedBindError> = env_errors
        .into_iter()
        .flat_map(located_symbol_errors)
        .collect();
    let Some(env) = env else {
        let mut model = SemanticModel {
            errors,
            ..SemanticModel::default()
        };
        model.map_positions(&manifest.project_name, &maps);
        return model;
    };
    let sites = ErrorSites::default();
    let collector = Collector::default();
    if let Err(error) = bind_one_with(
        &env,
        &effective,
        mode,
        &sites,
        None,
        super::BindPass::Analyze(&collector),
    ) {
        let site = sites.take(&error);
        collector.push(LocatedBindError { error, site });
    }
    let mut model = collector.finish(&env);
    errors.extend(
        std::mem::take(&mut model.errors)
            .into_iter()
            .filter(|error| !unparsed.caused(error)),
    );
    model.errors = errors;
    model.map_positions(&manifest.project_name, &maps);
    model.retarget_rewritten(manifest, &env, &maps);
    model
}

/// A symbol-model error as the compile reports it: at its declaration, or
/// at a module's first parse error.
pub(crate) fn located_symbol_error(located: LocatedSymbolError) -> LocatedBindError {
    let site = match (&located.module, located.span) {
        (Some(module), Some((start, end))) => Some(BindErrorSite {
            module: module.clone(),
            span: SourceSpan::new(start, end),
        }),
        _ => None,
    };
    LocatedBindError {
        error: BindError::Symbol(located.error),
        site,
    }
}

/// A symbol-model error as the analysis reports it: a module that does not
/// parse as the compile reports it, then once more for each further line
/// with a parse error, at that line's first.
fn located_symbol_errors(located: LocatedSymbolError) -> Vec<LocatedBindError> {
    let SymbolModelError::Parse {
        module,
        source_text,
        errors,
    } = &located.error
    else {
        return vec![located_symbol_error(located)];
    };
    // A line is known by its start; lines end at CRLF, CR or LF.
    let line_of =
        |offset: u32| calcvba_syntax::lines::line_start(source_text.as_bytes(), offset as usize);
    let mut lines = std::collections::HashSet::new();
    let mut more = Vec::new();
    for (index, error) in errors.iter().enumerate() {
        if lines.insert(line_of(error.offset)) && index > 0 {
            more.push(LocatedBindError {
                error: BindError::Symbol(SymbolModelError::Parse {
                    module: module.clone(),
                    source_text: source_text.clone(),
                    errors: vec![error.clone()],
                }),
                site: Some(BindErrorSite {
                    module: module.clone(),
                    span: SourceSpan::point(error.offset),
                }),
            });
        }
    }
    let mut all = vec![located_symbol_error(located)];
    all.append(&mut more);
    all
}

/// The lines of each module that do not parse, by folded module name: the
/// text the compiler parsed and its parse errors' offsets.
struct UnparsedLines(HashMap<String, (String, Vec<u32>)>);

impl UnparsedLines {
    fn of(errors: &[LocatedSymbolError]) -> Self {
        let mut lines = HashMap::new();
        for located in errors {
            if let SymbolModelError::Parse {
                module,
                source_text,
                errors,
            } = &located.error
            {
                lines.insert(
                    fold_identifier(module),
                    (
                        source_text.clone(),
                        errors.iter().map(|error| error.offset).collect(),
                    ),
                );
            }
        }
        Self(lines)
    }

    /// Whether `error` is on a line with a parse error or reports a malformed
    /// tree in a module with parse errors.
    fn caused(&self, error: &LocatedBindError) -> bool {
        let Some(site) = &error.site else {
            return false;
        };
        let Some((text, offsets)) = self.0.get(&fold_identifier(&site.module)) else {
            return false;
        };
        if matches!(error.error, BindError::Malformed(_)) {
            return true;
        }
        let (start, end) = (site.span.start as usize, site.span.end as usize);
        // The physical lines the site spans; lines end at CRLF, CR or LF.
        let from = calcvba_syntax::lines::line_start(text.as_bytes(), start);
        let to = calcvba_syntax::lines::line_end(text.as_bytes(), end.max(start));
        offsets
            .iter()
            .any(|&offset| from <= offset as usize && offset as usize <= to)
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
    /// A member called by name at run time; the name as written.
    LateBound(String),
    /// The project whose scope this is.
    Project(ScopeId),
    /// A referenced library, by its name as written.
    Library(String),
}

impl LinkTarget {
    /// The library `name` (as written) names as a qualifier, unless a project
    /// has that name.
    pub(crate) fn of_library_qualifier(env: &ResolutionEnvironment, name: &str) -> Option<Self> {
        let name = crate::unbracket_identifier(name);
        let library = env.is_library_name(name) || name.eq_ignore_ascii_case("VBA");
        (library && !env.is_project_name(name)).then(|| Self::Library(name.to_string()))
    }

    /// The target of a resolved name, `name` as written.
    pub(crate) fn of_binding(binding: &Binding, name: &str) -> Option<Self> {
        if let Some(symbol) = binding.symbol {
            return Some(Self::Symbol(symbol));
        }
        if let Some(path) = &binding.constant_path {
            return Some(Self::External(path.clone()));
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
    /// Applies only to a token nothing else links (a late-bound call).
    weak: bool,
}

/// An expression's type, by the address of its first token's text.
struct TypeRecord {
    address: usize,
    start: u32,
    end: u32,
    ty: VarTypeRef,
}

pub(crate) enum ComCallSelector<'a> {
    Named(&'a str),
    Default { receiver: &'a str, name: &'a str },
}

impl<'a> ComCallSelector<'a> {
    pub(crate) fn name(&self) -> &'a str {
        match *self {
            Self::Named(name) | Self::Default { name, .. } => name,
        }
    }

    fn source(&self) -> &'a str {
        match *self {
            Self::Named(name) => name,
            Self::Default { receiver, .. } => receiver,
        }
    }
}

struct ComCallRecord {
    address: usize,
    interface_name: String,
    interface_iid: Option<ComInterfaceIid>,
    member_name: String,
    dispid: i32,
    kind: ProjectMemberKind,
    implicit_default: bool,
}

struct DefaultDispatchRecord {
    address: usize,
    kind: ProjectMemberKind,
    member: Option<LinkTarget>,
}

/// What an analysis has collected so far.
#[derive(Default)]
pub(crate) struct Collector {
    errors: RefCell<Vec<LocatedBindError>>,
    links: RefCell<Vec<Link>>,
    types: RefCell<Vec<TypeRecord>>,
    com_calls: RefCell<Vec<ComCallRecord>>,
    default_dispatches: RefCell<Vec<DefaultDispatchRecord>>,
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
            weak: false,
        });
    }

    /// Record that the name whose text is `name` is called late-bound, unless
    /// the binder links that token to a symbol.
    pub(crate) fn link_late_bound(&self, name: &str) {
        self.links.borrow_mut().push(Link {
            address: name.as_ptr() as usize,
            target: LinkTarget::LateBound(crate::unbracket_identifier(name).to_string()),
            declaration: false,
            weak: true,
        });
    }

    /// Record a declaration the symbol table does not hold (a label).
    pub(crate) fn declare(&self, token: SyntaxToken<'_>, target: LinkTarget) {
        self.links.borrow_mut().push(Link {
            address: token.text.as_ptr() as usize,
            target,
            declaration: true,
            weak: false,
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

    pub(crate) fn com_call(
        &self,
        selector: &ComCallSelector<'_>,
        kind: ProjectMemberKind,
        interface_name: &str,
        member: &TypeLibMemberMetadata,
    ) {
        self.com_calls.borrow_mut().push(ComCallRecord {
            address: selector.source().as_ptr() as usize,
            interface_name: interface_name.to_string(),
            interface_iid: member.interface_iid,
            member_name: member.name.clone(),
            dispid: member.token,
            kind,
            implicit_default: matches!(selector, ComCallSelector::Default { .. }),
        });
    }

    pub(crate) fn default_dispatch(
        &self,
        source: &str,
        kind: ProjectMemberKind,
        member: Option<LinkTarget>,
    ) {
        self.default_dispatches
            .borrow_mut()
            .push(DefaultDispatchRecord {
                address: source.as_ptr() as usize,
                kind,
                member,
            });
    }

    fn finish(self, env: &ResolutionEnvironment) -> SemanticModel {
        let index = TokenIndex::build(env);
        let keys = KeyMaker { env };
        let mut model = SemanticModel {
            errors: self.errors.take(),
            com_calls: com_calls(&index, self.com_calls.take()),
            default_dispatches: default_dispatches(&index, &keys, self.default_dispatches.take()),
            ..SemanticModel::default()
        };

        // Declared symbols: everything the scanner recorded with a source
        // place, in the module whose scope holds it.
        let modules: HashMap<ScopeId, (&str, &str)> = env
            .all_modules()
            .map(|cst| (cst.module_scope, (cst.project_name, cst.module_name)))
            .collect();
        for symbol in env.symbols.symbols() {
            let Some(span) = symbol.provenance.span else {
                continue;
            };
            let Some((project, module)) = keys.module_of(symbol.scope, &modules) else {
                continue;
            };
            model.add_symbol(SemanticSymbol {
                key: keys.symbol(symbol.id),
                name: keys.symbol_name(symbol.id),
                kind: SemanticSymbolKind::Declared(symbol.kind),
                declaration: Some(SourceLocation {
                    project: project.to_string(),
                    module: module.to_string(),
                    span: SourceSpan::new(span.start, span.end),
                }),
                ty: keys.symbol_type(symbol.id),
            });
        }

        // Parameters of Declare and Event declarations, which the scanner
        // does not declare, under their declaration's key.
        for cst in env.all_modules() {
            for node in cst.syntax.child_nodes() {
                let after = match node.kind() {
                    calcvba_syntax::SyntaxKind::DeclareStmt => &[
                        calcvba_syntax::SyntaxKind::KwSub,
                        calcvba_syntax::SyntaxKind::KwFunction,
                    ][..],
                    calcvba_syntax::SyntaxKind::EventDecl => {
                        &[calcvba_syntax::SyntaxKind::KwEvent][..]
                    }
                    _ => continue,
                };
                let Some(name) = name_after(node, after) else {
                    continue;
                };
                let Some(owner) = model
                    .declared_at(cst.project_name, cst.module_name, name.offset)
                    .map(|s| s.key.clone())
                else {
                    continue;
                };
                for param in node.param_list().map(|l| l.params()).unwrap_or_default() {
                    let Some(token) = name_after(param, &[]) else {
                        continue;
                    };
                    let written = crate::unbracket_identifier(token.text);
                    let (start, end) = token.range();
                    model.add_symbol(SemanticSymbol {
                        key: SymbolKey(format!("{owner}.{}", fold_identifier(written))),
                        name: written.to_string(),
                        kind: SemanticSymbolKind::Declared(SymbolKind::Parameter),
                        declaration: Some(SourceLocation {
                            project: cst.project_name.to_string(),
                            module: cst.module_name.to_string(),
                            span: SourceSpan::new(start, end),
                        }),
                        ty: Some(
                            param
                                .child_node(calcvba_syntax::SyntaxKind::TypeRef)
                                .map_or(VarTypeRef::Variant, |t| {
                                    calcvba_symbol::scanner::type_ref_node(t)
                                }),
                        ),
                    });
                }
            }
        }

        // A property's other accessors name it too.
        for cst in env.all_modules() {
            link_property_accessors(env, cst.module_name, cst.syntax, &self);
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
                                d.project == cst.project_name
                                    && d.module == cst.module_name
                                    && d.span.start == type_token.offset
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
                            project: cst.project_name.to_string(),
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
            if link.weak && by_token.contains_key(&(module, offset)) {
                continue;
            }
            by_token.insert((module, offset), (link, len));
        }
        let mut links: Vec<_> = by_token.into_iter().collect();
        links.sort_by_key(|((module, offset), _)| (*module, *offset));
        for ((module, offset), (link, len)) in links {
            let location = SourceLocation {
                project: index.modules[module].0.clone(),
                module: index.modules[module].1.clone(),
                span: SourceSpan::new(offset, offset + len),
            };
            let name = index.text(module, offset);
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
                    LinkTarget::LateBound(_) => (SemanticSymbolKind::LateBound, None),
                    LinkTarget::Project(_) => (SemanticSymbolKind::Project, None),
                    LinkTarget::Library(_) => (SemanticSymbolKind::Library, None),
                };
                let declared_here =
                    link.declaration || matches!(link.target, LinkTarget::Implicit { .. });
                model.add_symbol(SemanticSymbol {
                    key: key.clone(),
                    name: match &link.target {
                        LinkTarget::Symbol(id) => keys.symbol_name(*id),
                        LinkTarget::Project(scope) => keys.scope_name(*scope),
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

        // The name of a named argument (`x:=`), under its callee's key.
        let referenced: HashMap<(String, String, u32), SymbolKey> = model
            .references
            .iter()
            .map(|r| {
                let (project, module, start, _) = r.location.order();
                ((project, module, start), r.symbol.clone())
            })
            .collect();
        for cst in env.modules() {
            let place = NamedArgumentPlace {
                project: cst.project_name,
                module: cst.module_name,
                referenced: &referenced,
            };
            link_named_arguments(&mut model, &place, cst.syntax);
        }

        let mut types: HashMap<(usize, u32, u32), VarTypeRef> = HashMap::new();
        for record in self.types.into_inner() {
            if let Some((module, _, _)) = index.locate(record.address) {
                types.insert((module, record.start, record.end), record.ty);
            }
        }
        let mut types: Vec<_> = types.into_iter().collect();
        types.sort_by_key(|entry| entry.0);
        model.expression_types = types
            .into_iter()
            .map(|((module, start, end), ty)| ExpressionType {
                location: SourceLocation {
                    project: index.modules[module].0.clone(),
                    module: index.modules[module].1.clone(),
                    span: SourceSpan::new(start, end),
                },
                ty,
            })
            .collect();
        // A declaration the binder resolves (a `Dim`'s own name, to find its
        // slot) is the declaration, not a use.
        let declarations: std::collections::HashSet<(String, String, u32, u32)> = model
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

fn com_calls(index: &TokenIndex<'_>, records: Vec<ComCallRecord>) -> Vec<SemanticComCall> {
    let mut by_token = std::collections::BTreeMap::<_, Vec<SemanticComCall>>::new();
    for record in records {
        let Some((module, offset, len)) = index.locate(record.address) else {
            continue;
        };
        let call = SemanticComCall {
            location: SourceLocation {
                project: index.modules[module].0.clone(),
                module: index.modules[module].1.clone(),
                span: SourceSpan::new(offset, offset + len),
            },
            interface_name: record.interface_name,
            interface_iid: record.interface_iid,
            member_name: record.member_name,
            dispid: record.dispid,
            kind: record.kind,
            implicit_default: record.implicit_default,
        };
        let at_token = by_token.entry((module, offset)).or_default();
        if !at_token.contains(&call) {
            at_token.push(call);
        }
    }
    by_token.into_values().flatten().collect()
}

fn default_dispatches(
    index: &TokenIndex<'_>,
    keys: &KeyMaker<'_>,
    records: Vec<DefaultDispatchRecord>,
) -> Vec<SemanticDefaultDispatch> {
    let mut by_token = std::collections::BTreeMap::<_, Vec<SemanticDefaultDispatch>>::new();
    for record in records {
        let Some((module, offset, len)) = index.locate(record.address) else {
            continue;
        };
        let call = SemanticDefaultDispatch {
            location: SourceLocation {
                project: index.modules[module].0.clone(),
                module: index.modules[module].1.clone(),
                span: SourceSpan::new(offset, offset + len),
            },
            kind: record.kind,
            member: record.member.as_ref().map(|member| keys.target(member)),
        };
        let at_token = by_token.entry((module, offset)).or_default();
        if !at_token.contains(&call) {
            at_token.push(call);
        }
    }
    by_token.into_values().flatten().collect()
}

impl SemanticModel {
    /// The symbol declared at `offset` of `project`'s `module`.
    fn declared_at(&self, project: &str, module: &str, offset: u32) -> Option<&SemanticSymbol> {
        self.symbols.iter().find(|s| {
            s.declaration.as_ref().is_some_and(|d| {
                d.project == project && d.module == module && d.span.start == offset
            })
        })
    }

    fn add_symbol(&mut self, symbol: SemanticSymbol) {
        if self.by_key.contains_key(&symbol.key) {
            return;
        }
        self.by_key.insert(symbol.key.clone(), self.symbols.len());
        self.symbols.push(symbol);
    }
}

/// Link the name of each named argument under `node` to the parameter of
/// its callee: the symbol keyed `<callee key>.<name>`. A callee with no
/// declaration in source (a library, type library or late-bound member)
/// gets that parameter as an external symbol.
fn link_named_arguments(
    model: &mut SemanticModel,
    place: &NamedArgumentPlace<'_>,
    node: SyntaxNode<'_>,
) {
    use calcvba_syntax::SyntaxKind;
    let named = |args: &SyntaxNode<'_>| {
        args.arg_items()
            .into_iter()
            .any(|item| matches!(item, calcvba_syntax::red::ArgItem::Named { .. }))
    };
    if let Some(args) = node.child_node(SyntaxKind::ArgList).filter(named) {
        let callee = node
            .first_expr_child()
            .and_then(|callee| match callee.kind() {
                SyntaxKind::IdentExpr => first_name_token(callee),
                SyntaxKind::MemberExpr => callee.member_name_token(),
                _ => None,
            });
        let callee = callee.and_then(|token| {
            let at = (
                fold_identifier(place.project),
                fold_identifier(place.module),
                token.offset,
            );
            place.referenced.get(&at).cloned()
        });
        if let Some(callee) = callee {
            for item in args.arg_items() {
                let calcvba_syntax::red::ArgItem::Named { name, .. } = item else {
                    continue;
                };
                let written = crate::unbracket_identifier(name.text);
                let key = SymbolKey(format!("{callee}.{}", fold_identifier(written)));
                if model.symbol(&key).is_none() {
                    let in_source = model
                        .symbol(&callee)
                        .is_some_and(|s| s.declaration.is_some());
                    if in_source {
                        continue;
                    }
                    model.add_symbol(SemanticSymbol {
                        key: key.clone(),
                        name: written.to_string(),
                        kind: SemanticSymbolKind::External,
                        declaration: None,
                        ty: None,
                    });
                }
                let (start, end) = name.range();
                model.references.push(SymbolReference {
                    location: SourceLocation {
                        project: place.project.to_string(),
                        module: place.module.to_string(),
                        span: SourceSpan::new(start, end),
                    },
                    symbol: key,
                });
            }
        }
    }
    for child in node.child_nodes() {
        link_named_arguments(model, place, child);
    }
}

/// The module [`link_named_arguments`] walks, and each bound name's symbol
/// by (folded project, folded module, offset).
struct NamedArgumentPlace<'p> {
    project: &'p str,
    module: &'p str,
    referenced: &'p HashMap<(String, String, u32), SymbolKey>,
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
/// class, module, Type, Enum, project or library it names.
fn link_type_names(
    env: &ResolutionEnvironment,
    scope: ScopeId,
    node: SyntaxNode<'_>,
    collector: &Collector,
) {
    use calcvba_syntax::SyntaxKind;
    for child in node.child_nodes() {
        let type_node = match child.kind() {
            SyntaxKind::TypeRef | SyntaxKind::NewExpr => Some(child),
            SyntaxKind::BinaryExpr if child.is_typeof() => child.typeof_type(),
            _ => None,
        };
        if let Some(type_node) = type_node {
            let mut names: Vec<SyntaxToken<'_>> = Vec::new();
            collect_type_name_tokens(type_node, &mut names);
            for end in 1..=names.len() {
                let parts: Vec<&str> = names[..end]
                    .iter()
                    .map(|t| crate::unbracket_identifier(t.text))
                    .collect();
                if end == 1 && BUILTIN_TYPE_NAMES.contains(&fold_identifier(parts[0]).as_str()) {
                    break;
                }
                let binding = if end == 1 {
                    env.resolve_type_name(&calcvba_symbol::ResolutionContext::at(scope), parts[0])
                } else {
                    env.resolve_qualified(&parts)
                };
                let names_a_type = |binding: &Binding| match binding
                    .symbol
                    .and_then(|id| env.symbols.symbol(id))
                {
                    Some(symbol) => symbol.kind.names_a_type(),
                    None => matches!(binding.route, DispatchRoute::ComObjectRoot { .. }),
                };
                let name = names[end - 1].text;
                // `Excel` in `As Excel.Range`; a library also answers to its name as a type.
                let library = (end == 1 && names.len() > 1)
                    .then(|| LinkTarget::of_library_qualifier(env, name))
                    .flatten()
                    .filter(|_| binding.as_ref().is_none_or(|b| b.symbol.is_none()));
                if let Some(library) = library {
                    collector.link(name, library);
                    continue;
                }
                let target = match binding.filter(names_a_type) {
                    Some(binding) => LinkTarget::of_binding(&binding, name),
                    // A class of a library (`Collection`) or a creatable
                    // type-library coclass, as `New` finds it.
                    None if end == names.len() => {
                        let written = parts.join(".");
                        env.resolve_extern_coclass(&written)
                            .map(|(unit, class)| LinkTarget::External(format!("{unit}.{class}")))
                            .or_else(|| {
                                env.resolve_coclass(&written)
                                    .map(|_| LinkTarget::External(written.clone()))
                            })
                    }
                    None => None,
                };
                if let Some(target) = target {
                    collector.link(name, target);
                }
            }
        }
        link_type_names(env, scope, child, collector);
    }
}

/// The first name token directly under `node` after any of `after` (or
/// after nothing when `after` is empty).
fn name_after<'a>(
    node: SyntaxNode<'a>,
    after: &[calcvba_syntax::SyntaxKind],
) -> Option<SyntaxToken<'a>> {
    let mut seen = after.is_empty();
    node.child_tokens().into_iter().find(|t| {
        if after.contains(&t.kind) {
            seen = true;
            return false;
        }
        seen && matches!(
            t.kind,
            calcvba_syntax::SyntaxKind::Ident | calcvba_syntax::SyntaxKind::BracketedIdent
        )
    })
}

/// Link the name of each `Property Get/Let/Set` in `module` to its property
/// (the scanner declares the property at its first accessor).
fn link_property_accessors(
    env: &ResolutionEnvironment,
    module: &str,
    root: SyntaxNode<'_>,
    collector: &Collector,
) {
    for node in root.children_of(calcvba_syntax::SyntaxKind::PropertyDecl) {
        let Some(name) = node.proc_name_token() else {
            continue;
        };
        let folded = fold_identifier(crate::unbracket_identifier(name.text));
        let property = env.symbols.symbols().iter().find(|symbol| {
            symbol.kind == SymbolKind::Property
                && symbol
                    .provenance
                    .module_name
                    .as_deref()
                    .is_some_and(|m| m.eq_ignore_ascii_case(module))
                && env
                    .symbols
                    .name(symbol.name)
                    .is_some_and(|n| n.folded == folded)
        });
        if let Some(property) = property
            && property.provenance.span.map(|s| s.start) != Some(name.offset)
        {
            collector.link(name.text, LinkTarget::Symbol(property.id));
        }
    }
}

/// The names of a type written in `As`, `New` or `TypeOf … Is`, in order.
fn collect_type_name_tokens<'a>(node: SyntaxNode<'a>, out: &mut Vec<SyntaxToken<'a>>) {
    use calcvba_syntax::SyntaxKind;
    for child in node.children() {
        match child {
            SyntaxElement::Token(t)
                if matches!(t.kind, SyntaxKind::Ident | SyntaxKind::BracketedIdent)
                    || (t.kind.is_keyword()
                        && !matches!(t.kind, SyntaxKind::KwNew | SyntaxKind::KwAs)) =>
            {
                out.push(t)
            }
            SyntaxElement::Node(child) => collect_type_name_tokens(child, out),
            SyntaxElement::Token(_) => {}
        }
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
    /// Each module's project and name.
    modules: Vec<(String, String)>,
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
            index
                .modules
                .push((cst.project_name.to_string(), cst.module_name.to_string()));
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

    /// The text of the token at `offset` (its start) of `module`.
    fn text(&self, module: usize, offset: u32) -> String {
        use calcvba_syntax::red::TokenAtOffset;
        match self.roots[module].token_at_offset(offset) {
            TokenAtOffset::Single(token) => token.text.to_string(),
            // The offset is where the previous token ends and this one starts.
            TokenAtOffset::Between(left, right) => {
                if right.offset == offset { right } else { left }
                    .text
                    .to_string()
            }
            TokenAtOffset::None => String::new(),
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
    /// The project and module of the module scope that holds `scope`.
    fn module_of<'m>(
        &self,
        scope: ScopeId,
        modules: &HashMap<ScopeId, (&'m str, &'m str)>,
    ) -> Option<(&'m str, &'m str)> {
        let mut current = Some(scope);
        while let Some(id) = current {
            if let Some(&found) = modules.get(&id) {
                return Some(found);
            }
            current = self.env.symbols.scope(id).ok()?.parent;
        }
        None
    }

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

    /// A scope's name as first written.
    fn scope_name(&self, scope: ScopeId) -> String {
        let symbols = &self.env.symbols;
        symbols
            .scope(scope)
            .ok()
            .and_then(|s| s.name)
            .and_then(|n| symbols.name(n))
            .map(|n| n.first_spelling.clone())
            .unwrap_or_default()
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
            LinkTarget::LateBound(name) => SymbolKey(format!("*.{}", fold_identifier(name))),
            LinkTarget::Project(scope) => SymbolKey(self.scope_path(*scope).join(".")),
            LinkTarget::Library(name) => SymbolKey(fold_identifier(name)),
        }
    }
}

/// Maps positions in the text the compiler bound back to the module's own
/// text. The compiler binds some modules rewritten (built-in
/// `Scripting.Dictionary` uses); each rewrite replaces text within a line,
/// so the lines correspond and each changed line is aligned on its common
/// bytes. A position inside replaced text maps to the text it replaced.
pub(crate) struct TextMap {
    lines: Vec<LineMap>,
}

/// A bound line's start, the module line's start, and for a changed line the
/// module offset of each bound byte that was kept.
type LineMap = (u32, u32, Option<Vec<Option<u32>>>);

impl TextMap {
    /// The map from `bound` back to `own`, or `None` when they are the same
    /// text or their lines do not correspond.
    pub(crate) fn between(own: &str, bound: &str) -> Option<Self> {
        if own == bound {
            return None;
        }
        let own_lines: Vec<&str> = calcvba_syntax::lines::split_inclusive(own).collect();
        let bound_lines: Vec<&str> = calcvba_syntax::lines::split_inclusive(bound).collect();
        if own_lines.len() != bound_lines.len() {
            return None;
        }
        let (mut own_start, mut bound_start) = (0u32, 0u32);
        let mut lines = Vec::with_capacity(bound_lines.len());
        for (o, b) in own_lines.iter().zip(&bound_lines) {
            let kept = (o != b).then(|| align(o.as_bytes(), b.as_bytes(), own_start));
            lines.push((bound_start, own_start, kept));
            own_start += o.len() as u32;
            bound_start += b.len() as u32;
        }
        Some(Self { lines })
    }

    fn line(&self, offset: u32) -> &LineMap {
        let at = self.lines.partition_point(|(start, _, _)| *start <= offset);
        &self.lines[at.saturating_sub(1)]
    }

    /// The module position of the bound span `start..end`.
    pub(crate) fn span(&self, start: u32, end: u32) -> (u32, u32) {
        let (bound_start, own_start, kept) = self.line(start);
        let Some(kept) = kept else {
            let delta = |x: u32| x - bound_start + own_start;
            return (delta(start), delta(end));
        };
        let local = |x: u32| (x - bound_start) as usize;
        // A start inside replaced text maps to the start of what it replaced:
        // just after the last kept byte before it.
        let from = kept[..local(start).min(kept.len())]
            .iter()
            .rev()
            .find_map(|k| k.map(|k| k + 1))
            .unwrap_or(*own_start);
        let from = match kept.get(local(start)) {
            Some(Some(k)) => *k,
            _ => from,
        };
        // An end inside replaced text maps to the end of what it replaced:
        // the next kept byte after it.
        let to = if end > start {
            match kept.get(local(end) - 1) {
                Some(Some(k)) => k + 1,
                _ => kept[local(end).min(kept.len())..]
                    .iter()
                    .find_map(|k| *k)
                    .unwrap_or(from),
            }
        } else {
            from
        };
        (from, to.max(from))
    }
}

/// For each byte of `bound`, the module offset of the `own` byte it was kept
/// as: the longest common subsequence of the two lines (they differ only
/// where the rewrite replaced text). Lines too long to align keep only their
/// common prefix and suffix.
fn align(own: &[u8], bound: &[u8], own_start: u32) -> Vec<Option<u32>> {
    let mut kept = vec![None; bound.len()];
    let prefix = own.iter().zip(bound).take_while(|(a, b)| a == b).count();
    let suffix = own[prefix..]
        .iter()
        .rev()
        .zip(bound[prefix..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    for (i, slot) in kept.iter_mut().enumerate().take(prefix) {
        *slot = Some(own_start + i as u32);
    }
    for i in 0..suffix {
        kept[bound.len() - 1 - i] = Some(own_start + (own.len() - 1 - i) as u32);
    }
    let o = &own[prefix..own.len() - suffix];
    let b = &bound[prefix..bound.len() - suffix];
    if o.is_empty() || b.is_empty() || o.len() * b.len() > 1 << 20 {
        return kept;
    }
    // lcs[i][j]: the common subsequence length of o[i..] and b[j..].
    let width = b.len() + 1;
    let mut lcs = vec![0u16; (o.len() + 1) * width];
    for i in (0..o.len()).rev() {
        for j in (0..b.len()).rev() {
            lcs[i * width + j] = if o[i] == b[j] {
                lcs[(i + 1) * width + j + 1] + 1
            } else {
                lcs[(i + 1) * width + j].max(lcs[i * width + j + 1])
            };
        }
    }
    let (mut i, mut j) = (0, 0);
    while i < o.len() && j < b.len() {
        if o[i] == b[j] && lcs[i * width + j] == lcs[(i + 1) * width + j + 1] + 1 {
            kept[prefix + j] = Some(own_start + (prefix + i) as u32);
            i += 1;
            j += 1;
        } else if lcs[(i + 1) * width + j] >= lcs[i * width + j + 1] {
            i += 1;
        } else {
            j += 1;
        }
    }
    kept
}

/// The text maps of `effective`'s modules that the compiler bound rewritten
/// from `original`'s, by folded module name; a module `effective` added maps
/// to `None`.
pub(crate) fn text_maps(
    original: &SymbolProjectManifest,
    effective: &SymbolProjectManifest,
) -> HashMap<String, Option<TextMap>> {
    let mut maps = HashMap::new();
    if std::ptr::eq(original, effective) {
        return maps;
    }
    for module in &effective.modules {
        let own = original
            .modules
            .iter()
            .find(|m| m.module_name.eq_ignore_ascii_case(&module.module_name));
        match own {
            Some(own) => {
                if let Some(map) = TextMap::between(&own.source, &module.source) {
                    maps.insert(fold_identifier(&module.module_name), Some(map));
                }
            }
            None => {
                maps.insert(fold_identifier(&module.module_name), None);
            }
        }
    }
    maps
}

/// `location` in the module's own text; `false` in a module the compiler
/// added. Only `project`'s own modules are rewritten.
fn map_location(
    project: &str,
    maps: &HashMap<String, Option<TextMap>>,
    location: &mut SourceLocation,
) -> bool {
    if !location.project.eq_ignore_ascii_case(project) {
        return true;
    }
    match maps.get(&fold_identifier(&location.module)) {
        None => true,
        Some(None) => false,
        Some(Some(map)) => {
            let (start, end) = map.span(location.span.start, location.span.end);
            location.span = SourceSpan::new(start, end);
            true
        }
    }
}

/// An error site in the module's own text.
pub(crate) fn map_site(maps: &HashMap<String, Option<TextMap>>, site: &mut BindErrorSite) {
    if let Some(Some(map)) = maps.get(&fold_identifier(&site.module)) {
        let (start, end) = map.span(site.span.start, site.span.end);
        site.span = SourceSpan::new(start, end);
    }
}

impl SemanticModel {
    /// Point the names a rewrite replaced at what the module's own text
    /// says: the compiler binds a built-in `Scripting.Dictionary` through
    /// classes it adds, which the module's text never names.
    fn retarget_rewritten(
        &mut self,
        original: &SymbolProjectManifest,
        env: &ResolutionEnvironment,
        maps: &HashMap<String, Option<TextMap>>,
    ) {
        let added: Vec<String> = maps
            .iter()
            .filter(|(_, map)| map.is_none())
            .map(|(module, _)| module.clone())
            .collect();
        if added.is_empty() {
            return;
        }
        let in_added = |key: &SymbolKey| {
            key.as_str()
                .split('.')
                .nth(1)
                .is_some_and(|module| added.iter().any(|m| m == module))
        };
        for dispatch in &mut self.default_dispatches {
            if dispatch
                .location
                .project
                .eq_ignore_ascii_case(&original.project_name)
                && let Some(key) = &mut dispatch.member
                && in_added(key)
                && let Some(member) = key.as_str().split('.').nth(2)
            {
                *key = SymbolKey(format!("scripting.dictionary.{member}"));
            }
        }
        let create_object = env
            .symbols
            .symbols()
            .iter()
            .find(|s| {
                s.provenance.module_name.is_none()
                    && env
                        .symbols
                        .name(s.name)
                        .is_some_and(|n| n.folded == "createobject")
            })
            .map(|s| s.id);
        let keys = KeyMaker { env };
        let mut replaced = Vec::new();
        let mut kept = Vec::new();
        for reference in std::mem::take(&mut self.references) {
            if !in_added(&reference.symbol) {
                kept.push(reference);
                continue;
            }
            if !reference
                .location
                .project
                .eq_ignore_ascii_case(&original.project_name)
            {
                kept.push(reference);
                continue;
            }
            let Some(module) = original.modules.iter().find(|m| {
                m.module_name
                    .eq_ignore_ascii_case(&reference.location.module)
            }) else {
                continue;
            };
            let span = reference.location.span;
            let Some(text) = module.source.get(span.start as usize..span.end as usize) else {
                continue;
            };
            let at = |start: usize, len: usize| SourceLocation {
                project: reference.location.project.clone(),
                module: reference.location.module.clone(),
                span: SourceSpan::new(span.start + start as u32, span.start + (start + len) as u32),
            };
            if let Some(pos) = text.to_ascii_lowercase().find("createobject") {
                // `CreateObject("Scripting.Dictionary")`: the library function.
                let target = create_object.map_or_else(
                    || {
                        (
                            SymbolKey("vba.createobject".into()),
                            "CreateObject".into(),
                            None,
                        )
                    },
                    |id| (keys.symbol(id), keys.symbol_name(id), Some(id)),
                );
                replaced.push((at(pos, "createobject".len()), target));
            } else if let Some(member) = reference.symbol.as_str().split('.').nth(2) {
                // A member of the added class: the Dictionary's member.
                replaced.push((
                    reference.location.clone(),
                    (
                        SymbolKey(format!("scripting.dictionary.{member}")),
                        text.trim_matches(['[', ']']).to_string(),
                        None,
                    ),
                ));
            } else {
                // `Scripting.Dictionary`, or `Dictionary` with the reference.
                let mut offset = 0;
                for part in text.split('.') {
                    let name = part.trim_matches(['[', ']']);
                    let key = if name.eq_ignore_ascii_case("scripting") {
                        "scripting"
                    } else {
                        "scripting.dictionary"
                    };
                    replaced.push((
                        at(offset, part.len()),
                        (SymbolKey(key.into()), name.to_string(), None),
                    ));
                    offset += part.len() + 1;
                }
            }
        }
        for (location, (key, name, id)) in replaced {
            if kept.iter().any(|r| r.location == location) {
                continue;
            }
            let kind = match id.and_then(|id| env.symbols.symbol(id)) {
                Some(symbol) => SemanticSymbolKind::Declared(symbol.kind),
                None if key.as_str() == "scripting" => SemanticSymbolKind::Library,
                None => SemanticSymbolKind::External,
            };
            self.add_symbol(SemanticSymbol {
                key: key.clone(),
                name,
                kind,
                declaration: None,
                ty: None,
            });
            kept.push(SymbolReference {
                location,
                symbol: key,
            });
        }
        kept.sort_by_key(|reference| reference.location.order());
        self.references = kept;
    }

    /// Move every position into the modules' own texts.
    fn map_positions(&mut self, project: &str, maps: &HashMap<String, Option<TextMap>>) {
        if maps.is_empty() {
            return;
        }
        for error in &mut self.errors {
            if let Some(site) = &mut error.site {
                map_site(maps, site);
            }
        }
        for symbol in &mut self.symbols {
            if let Some(declaration) = &mut symbol.declaration
                && !map_location(project, maps, declaration)
            {
                symbol.declaration = None;
            }
        }
        self.references
            .retain_mut(|reference| map_location(project, maps, &mut reference.location));
        self.expression_types
            .retain_mut(|record| map_location(project, maps, &mut record.location));
        self.com_calls
            .retain_mut(|call| map_location(project, maps, &mut call.location));
        self.default_dispatches
            .retain_mut(|call| map_location(project, maps, &mut call.location));
    }
}

#[cfg(test)]
mod text_map_tests {
    use super::TextMap;

    /// The map from rewritten (bound) text back to the module aligns line by
    /// line, at CRLF, LF and CR alike: a CR-only module was one line too long
    /// to align, so a position between two rewrites lost its place.
    #[test]
    fn positions_between_rewrites_map_back_at_any_line_break() {
        for eol in ["\r\n", "\n", "\r"] {
            let filler: Vec<String> = (0..200).map(|i| format!("x{i} = {i}")).collect();
            let own = format!(
                "Dim a As Scripting.Dictionary{eol}{}{eol}Dim b As Scripting.Dictionary{eol}",
                filler.join(eol)
            );
            let bound = own.replace("Scripting.Dictionary", "DnaScriptingDictionary");
            let map = TextMap::between(&own, &bound).unwrap();
            let at = bound.find("x100 = 100").unwrap() as u32;
            let own_at = own.find("x100 = 100").unwrap() as u32;
            assert_eq!(map.span(at, at + 4), (own_at, own_at + 4), "{eol:?}");
        }
    }
}
