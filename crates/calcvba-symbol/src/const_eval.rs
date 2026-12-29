//! Compile-time `Const` / `Enum`-member value evaluation — part of the **published
//! type system**, not the binder.
//!
//! A constant's value is metadata a project publishes (like a typelib's enum/const
//! values), so it is folded here, where the surface is built, and read uniformly by
//! both the project's own binder and any referrer. Relocated from `calcvba-bind`
//! (`expr.rs`/`ids.rs`/`date.rs`) and re-expressed against the `SymbolTable` (the
//! `ResolutionEnvironment` does not exist yet when the surface is synthesized): name
//! references resolve through the scope chain, published project surfaces, and
//! the same library providers the binder uses.

use std::collections::{HashMap, HashSet};

use calcvba_bundle::coreir::{CoreBinOp, CoreConst};
use calcvba_bundle::{ProjectMemberKind, StringCompareMode};
use calcvba_runtime::CurrencyValue;
use calcvba_runtime::extended::Extended;
use calcvba_syntax::{SyntaxKind, SyntaxNode};

use crate::binding::DispatchRoute;
use crate::cond_comp::{ConditionalCompilationPointerWidth, ConditionalCompilationTarget};
use crate::model::{
    ScopeId, ScopeKind, SymbolId, SymbolImpl, SymbolKind, SymbolModelError, SymbolNamespace,
    SymbolTable, Visibility,
};
use crate::provider::Provider;
use crate::providers::vba_library;
use crate::scanner::{first_identifier_token, normalize_identifier_token, parameter_name_token};
use crate::signature::{BuiltinType, SignatureId, VarTypeRef};

#[derive(Debug, Clone)]
pub struct ExternalConstProject {
    pub visible_from_project: ScopeId,
    pub project_name: String,
    pub consts: Vec<ExternalConstValue>,
}

#[derive(Debug, Clone)]
pub struct ExternalConstValue {
    pub name: String,
    pub enum_name: Option<String>,
    pub value: CoreConst,
}

#[derive(Debug, Clone, Default)]
pub struct FoldedOptionalDefaults {
    /// Existing same-project call path: logical procedure/property symbol + parameter index.
    pub by_proc: HashMap<(SymbolId, usize), CoreConst>,
    /// Property Let/Set accessors, which share their logical property symbol with Get.
    pub by_put_proc: HashMap<(SymbolId, usize), CoreConst>,
    /// Export-surface path: concrete procedure/accessor signature + parameter index.
    pub by_signature: HashMap<(SignatureId, usize), CoreConst>,
}

/// Project surfaces and imported library constants visible during folding.
#[derive(Clone, Copy, Default)]
pub(crate) struct ExternalConstants<'a> {
    pub(crate) projects: &'a [ExternalConstProject],
    pub(crate) libraries: &'a [std::sync::Arc<dyn Provider>],
    pub(crate) library_enums: &'a [String],
    pub(crate) library_scope: Option<ScopeId>,
}

impl ExternalConstants<'_> {
    fn library_constant(
        self,
        symbols: &SymbolTable,
        scope: ScopeId,
        parts: &[&str],
    ) -> Option<CoreConst> {
        if self.libraries.is_empty()
            || self.library_scope != current_project_scope(symbols, scope)
            || (parts.len() > 1 && module_qualifier_shadowed(symbols, scope, parts[0]))
        {
            return None;
        }
        for provider in self.libraries {
            let binding = match parts {
                [name] => {
                    if provider.has_ambiguous_unqualified_name(name) {
                        return None;
                    }
                    provider.resolve(name)
                }
                _ => provider.resolve_qualified(parts),
            };
            if let Some(binding) = binding {
                return match binding.route {
                    DispatchRoute::ConstValue(value) => Some(value),
                    _ => None,
                };
            }
        }
        None
    }

    fn is_library_enum(self, symbols: &SymbolTable, scope: ScopeId, name: &str) -> bool {
        self.library_scope == current_project_scope(symbols, scope)
            && self
                .library_enums
                .iter()
                .any(|ty| ty.eq_ignore_ascii_case(name))
    }
}

/// Fold every `Const` and `Enum` member reachable from the given module roots into
/// a `SymbolId → value` map. Module- *and* proc-level consts are included (the
/// binder reads proc-level consts too). Unresolvable dependencies are absent so a
/// referrer/binder reading the missing value reports through its normal route;
/// values that fold but cannot be coerced to their VBA compile-time carrier reject
/// here. One call per resolution environment covers the active project + every
/// referenced project, since all are scanned into the one `SymbolTable`.
pub fn fold_const_values(
    symbols: &SymbolTable,
    module_roots: &[(ScopeId, SyntaxNode<'_>)],
    target: ConditionalCompilationTarget,
    external_projects: &[ExternalConstProject],
) -> Result<HashMap<SymbolId, CoreConst>, SymbolModelError> {
    fold_const_values_with_enum_policy(
        symbols,
        module_roots,
        target,
        ExternalConstants {
            projects: external_projects,
            ..ExternalConstants::default()
        },
        EnumInitializerPolicy::RejectInvalid,
        &mut InvalidConsts::default(),
    )
}

/// [`fold_const_values`], noting each constant that folds but cannot be
/// coerced in `invalid`.
pub(crate) fn fold_const_values_noting(
    symbols: &SymbolTable,
    module_roots: &[(ScopeId, SyntaxNode<'_>)],
    target: ConditionalCompilationTarget,
    external: ExternalConstants<'_>,
    invalid: &mut InvalidConsts,
) -> Result<HashMap<SymbolId, CoreConst>, SymbolModelError> {
    fold_const_values_with_enum_policy(
        symbols,
        module_roots,
        target,
        external,
        EnumInitializerPolicy::RejectInvalid,
        invalid,
    )
}

pub(crate) fn fold_const_values_deferring_enum_diagnostics(
    symbols: &SymbolTable,
    module_roots: &[(ScopeId, SyntaxNode<'_>)],
    target: ConditionalCompilationTarget,
    external: ExternalConstants<'_>,
    invalid: &mut InvalidConsts,
) -> Result<HashMap<SymbolId, CoreConst>, SymbolModelError> {
    fold_const_values_with_enum_policy(
        symbols,
        module_roots,
        target,
        external,
        EnumInitializerPolicy::DeferInvalid,
        invalid,
    )
}

/// Constants whose value folds but cannot be coerced to their type (an
/// `Integer` constant of 70000, an `Enum` member past `Long`). Without
/// `collect` the first stops the fold; with it each is noted once, in the
/// order met, and left unfolded, as an unresolved constant is.
#[derive(Debug, Default)]
pub(crate) struct InvalidConsts {
    pub(crate) collect: bool,
    /// The constants rejected; without `collect`, the one that stopped the fold.
    pub(crate) found: Vec<SymbolId>,
}

impl InvalidConsts {
    fn reject(&mut self, symbols: &SymbolTable, sym: SymbolId) -> Result<(), SymbolModelError> {
        if !self.found.contains(&sym) {
            self.found.push(sym);
        }
        if self.collect {
            return Ok(());
        }
        Err(SymbolModelError::InvalidConstValue {
            name: const_symbol_name(symbols, sym),
        })
    }
}

#[derive(Debug, Clone, Copy)]
enum EnumInitializerPolicy {
    DeferInvalid,
    RejectInvalid,
}

fn fold_const_values_with_enum_policy(
    symbols: &SymbolTable,
    module_roots: &[(ScopeId, SyntaxNode<'_>)],
    target: ConditionalCompilationTarget,
    external: ExternalConstants<'_>,
    enum_policy: EnumInitializerPolicy,
    invalid: &mut InvalidConsts,
) -> Result<HashMap<SymbolId, CoreConst>, SymbolModelError> {
    // The string comparison/`Like` regime is the declaring module's `Option Compare`.
    let module_modes: HashMap<ScopeId, StringCompareMode> = module_roots
        .iter()
        .map(|(scope, root)| (*scope, module_compare_mode(*root)))
        .collect();
    // 1) Collect plain `Const` declarators (module- and proc-level).
    let mut pending: Vec<(ScopeId, SymbolId, SyntaxNode<'_>)> = Vec::new();
    let mut const_syms: HashSet<SymbolId> = HashSet::new();
    for (module_scope, root) in module_roots {
        collect_consts(symbols, *module_scope, *root, &mut pending, &mut const_syms);
    }
    // 2) Fold them by fixed point (forward + cross-const references).
    let mut values = HashMap::new();
    resolve_const_worklist(
        symbols,
        &pending,
        &const_syms,
        &module_modes,
        target,
        external,
        &mut values,
        invalid,
    )?;
    // 3) Fold `Enum` members (sequential auto-increment, reading earlier values). A member may
    // name a member or `Const` of a module declared later (VbaRegex's `PSF_NONE =
    // RegexNumericConstants.LONG_MIN`): fold to a fixed point first, deferring what is not yet
    // available, then make the final pass under the requested policy.
    loop {
        let before = values.len();
        for (module_scope, root) in module_roots {
            let mode = module_modes
                .get(module_scope)
                .copied()
                .unwrap_or(StringCompareMode::Binary);
            fold_enums(
                symbols,
                *module_scope,
                *root,
                &mut values,
                external,
                mode,
                EnumInitializerPolicy::DeferInvalid,
                invalid,
            )?;
        }
        resolve_const_worklist(
            symbols,
            &pending,
            &const_syms,
            &module_modes,
            target,
            external,
            &mut values,
            invalid,
        )?;
        if values.len() == before {
            break;
        }
    }
    for (module_scope, root) in module_roots {
        let mode = module_modes
            .get(module_scope)
            .copied()
            .unwrap_or(StringCompareMode::Binary);
        fold_enums(
            symbols,
            *module_scope,
            *root,
            &mut values,
            external,
            mode,
            enum_policy,
            invalid,
        )?;
    }
    // 4) Retry `Const` entries that referenced enum members now available as
    // compile-time `Long` constants.
    resolve_const_worklist(
        symbols,
        &pending,
        &const_syms,
        &module_modes,
        target,
        external,
        &mut values,
        invalid,
    )?;
    Ok(values)
}

/// A module's `Option Compare` mode (`Text` → case-insensitive string ops; default
/// `Binary`). Mirrors the binder's `module_compare_mode` so const-folded string
/// comparisons/`Like` match run-time behaviour.
fn module_compare_mode(module: SyntaxNode<'_>) -> StringCompareMode {
    for node in module.child_nodes() {
        if node.kind() != SyntaxKind::OptionStmt {
            continue;
        }
        let toks = node.child_tokens();
        let is_compare = toks.iter().any(|t| t.kind == SyntaxKind::KwCompare);
        let is_text = toks
            .iter()
            .any(|t| t.kind == SyntaxKind::Ident && t.text.eq_ignore_ascii_case("Text"));
        if is_compare && is_text {
            return StringCompareMode::Text;
        }
    }
    StringCompareMode::Binary
}

/// The `Option Compare` mode in effect for `scope` — its module's mode (a proc scope
/// inherits its module's).
fn mode_for_scope(
    symbols: &SymbolTable,
    scope: ScopeId,
    module_modes: &HashMap<ScopeId, StringCompareMode>,
) -> StringCompareMode {
    let mut cur = Some(scope);
    while let Some(s) = cur {
        if let Some(m) = module_modes.get(&s) {
            return *m;
        }
        cur = symbols
            .scopes()
            .iter()
            .find(|sc| sc.id == s)
            .and_then(|sc| sc.parent);
    }
    StringCompareMode::Binary
}

/// Fold every `Optional` parameter's **default expression** to a constant. VBA
/// Optional defaults are constant expressions (they may reference module/global
/// `Const`s), so they fold here in the published type system, after
/// `fold_const_values`. A parameter with no default, or one that does not fold, is
/// simply absent (the binder supplies the declared-type zero / `Missing`).
pub fn fold_optional_defaults(
    symbols: &SymbolTable,
    module_roots: &[(ScopeId, SyntaxNode<'_>)],
    values: &HashMap<SymbolId, CoreConst>,
    external_projects: &[ExternalConstProject],
    target: ConditionalCompilationTarget,
) -> Result<FoldedOptionalDefaults, SymbolModelError> {
    let mut found = Vec::new();
    fold_optional_defaults_located(
        symbols,
        module_roots,
        values,
        ExternalConstants {
            projects: external_projects,
            ..ExternalConstants::default()
        },
        target,
        false,
        &mut found,
    )
    .map_err(|(_, error, _)| error)
}

/// An error and where: the index of its module in `module_roots` and the
/// range of the default it rejects.
pub(crate) type RootError = (usize, SymbolModelError, Option<(u32, u32)>);

/// [`fold_optional_defaults`]; with `collect`, a default that is no
/// constant (or does not fit its parameter) is recorded in `errors` and left
/// out, as if the parameter had none.
pub(crate) fn fold_optional_defaults_located(
    symbols: &SymbolTable,
    module_roots: &[(ScopeId, SyntaxNode<'_>)],
    values: &HashMap<SymbolId, CoreConst>,
    external: ExternalConstants<'_>,
    target: ConditionalCompilationTarget,
    collect: bool,
    errors: &mut Vec<RootError>,
) -> Result<FoldedOptionalDefaults, RootError> {
    let module_modes: HashMap<ScopeId, StringCompareMode> = module_roots
        .iter()
        .map(|(scope, root)| (*scope, module_compare_mode(*root)))
        .collect();
    let mut out = FoldedOptionalDefaults::default();
    for (index, (module_scope, root)) in module_roots.iter().enumerate() {
        let mode = mode_for_scope(symbols, *module_scope, &module_modes);
        let mut found = crate::scanner::ScanErrors {
            collect,
            ..crate::scanner::ScanErrors::default()
        };
        OptionalDefaultFoldContext {
            symbols,
            module_scope: *module_scope,
            values,
            external,
            mode,
            target,
        }
        .collect(*root, &mut out, &mut found)
        .map_err(|error| (index, error, found.failed_at))?;
        errors.extend(
            found
                .errors
                .into_iter()
                .map(|(error, range)| (index, error, range)),
        );
    }
    Ok(out)
}

struct OptionalDefaultFoldContext<'a> {
    symbols: &'a SymbolTable,
    module_scope: ScopeId,
    values: &'a HashMap<SymbolId, CoreConst>,
    external: ExternalConstants<'a>,
    mode: StringCompareMode,
    target: ConditionalCompilationTarget,
}

impl OptionalDefaultFoldContext<'_> {
    fn collect(
        &self,
        node: SyntaxNode<'_>,
        out: &mut FoldedOptionalDefaults,
        found: &mut crate::scanner::ScanErrors,
    ) -> Result<(), SymbolModelError> {
        if matches!(
            node.kind(),
            SyntaxKind::SubDecl | SyntaxKind::FunctionDecl | SyntaxKind::PropertyDecl
        ) && let Some(name) = node.proc_name_token()
            && let Ok(Some(proc_sym)) =
                self.symbols
                    .find_in_scope(self.module_scope, SymbolNamespace::Procedure, name.text)
            && let Some(param_list) = node.param_list()
        {
            let proc_scope = proc_scope_of_decl(self.symbols, self.module_scope, node, name.text);
            let signature_id = node_signature_id(self.symbols, proc_sym, node);
            for (i, param) in param_list.params().iter().enumerate() {
                if let Some(def) = param.param_default().and_then(|d| d.first_expr_child()) {
                    let parameter = parameter_name_token(*param)
                        .map(|t| t.text.to_string())
                        .unwrap_or_else(|| format!("arg{}", i + 1));
                    let evaluated = match optional_keyword_default(def) {
                        Some(keyword) => ConstEval::Value(keyword),
                        None => eval_const_expr(
                            self.symbols,
                            self.module_scope,
                            def,
                            self.values,
                            self.external,
                            self.mode,
                        ),
                    };
                    let coerced = match evaluated {
                        ConstEval::Value(c) => coerce_param_default_value(
                            self.symbols,
                            proc_scope,
                            *param,
                            c,
                            self.target,
                            self.external,
                        ),
                        ConstEval::Pending | ConstEval::Unresolvable => None,
                    };
                    let Some(default) = coerced else {
                        found.reject(
                            SymbolModelError::InvalidOptionalDefault {
                                procedure: name.text.to_string(),
                                parameter,
                            },
                            def.significant_range(),
                        )?;
                        continue;
                    };
                    if matches!(
                        property_accessor_kind(node),
                        Some(ProjectMemberKind::PropertyLet | ProjectMemberKind::PropertySet)
                    ) {
                        out.by_put_proc.insert((proc_sym, i), default.clone());
                    } else {
                        out.by_proc.insert((proc_sym, i), default.clone());
                    }
                    if let Some(signature_id) = signature_id {
                        out.by_signature.insert((signature_id, i), default);
                    }
                }
            }
        }
        for child in node.child_nodes_with(&[
            SyntaxKind::SubDecl,
            SyntaxKind::FunctionDecl,
            SyntaxKind::PropertyDecl,
        ]) {
            self.collect(child, out, found)?;
        }
        Ok(())
    }
}

/// `Empty` and `Null` as an Optional default. Excel 16.0.20625.20142 (VBE Debug > Compile, then
/// Application.Run, 2026-12-01) compiles `Optional v As Variant = Empty` and `= Null` (an omitted
/// argument then has TypeName "Empty" / "Null") and `Optional n As Long = Empty` (an omitted
/// argument is 0). They are not constants elsewhere, so only an Optional default folds them.
fn optional_keyword_default(node: SyntaxNode<'_>) -> Option<CoreConst> {
    if node.kind() != SyntaxKind::LiteralExpr {
        return None;
    }
    match node.first_significant_token()?.kind {
        SyntaxKind::KwEmpty => Some(CoreConst::Empty),
        SyntaxKind::KwNull => Some(CoreConst::Null),
        _ => None,
    }
}

fn node_signature_id(
    symbols: &SymbolTable,
    proc_sym: SymbolId,
    node: SyntaxNode<'_>,
) -> Option<SignatureId> {
    match symbols.symbol(proc_sym).map(|s| &s.imp) {
        Some(SymbolImpl::Signature(sig)) => Some(*sig),
        Some(SymbolImpl::Property(group)) => match property_accessor_kind(node) {
            Some(ProjectMemberKind::PropertyGet) => group.get,
            Some(ProjectMemberKind::PropertyLet) => group.let_,
            Some(ProjectMemberKind::PropertySet) => group.set,
            _ => None,
        },
        _ => None,
    }
}

fn property_accessor_kind(node: SyntaxNode<'_>) -> Option<ProjectMemberKind> {
    if node.kind() != SyntaxKind::PropertyDecl {
        return None;
    }
    let tokens = node.child_tokens();
    if tokens.iter().any(|t| t.kind == SyntaxKind::KwLet) {
        Some(ProjectMemberKind::PropertyLet)
    } else if tokens.iter().any(|t| t.kind == SyntaxKind::KwSet) {
        Some(ProjectMemberKind::PropertySet)
    } else {
        Some(ProjectMemberKind::PropertyGet)
    }
}

/// Walk for `ConstStmt`s under `scope`; proc bodies open their own `Procedure`
/// scope, so recurse into proc decls with that scope. (Mirrors the binder's two
/// collection sites in one walk — block scoping is flattened to the proc scope.)
fn collect_consts<'a>(
    symbols: &SymbolTable,
    scope: ScopeId,
    node: SyntaxNode<'a>,
    pending: &mut Vec<(ScopeId, SymbolId, SyntaxNode<'a>)>,
    const_syms: &mut HashSet<SymbolId>,
) {
    if node.kind() == SyntaxKind::ConstStmt {
        for declarator in node.declarators() {
            let Some(name) = declarator.declarator_name() else {
                continue;
            };
            let Some(init) = declarator.first_expr_child() else {
                continue;
            };
            if let Ok(Some(sym)) = symbols.find_in_scope(scope, SymbolNamespace::Local, name.text) {
                const_syms.insert(sym);
                pending.push((scope, sym, init));
            }
        }
    }
    for child in node.child_nodes_with(&[SyntaxKind::ConstStmt]) {
        let child_scope = match child.kind() {
            SyntaxKind::SubDecl | SyntaxKind::FunctionDecl | SyntaxKind::PropertyDecl => child
                .proc_name_token()
                .and_then(|t| proc_scope_of_decl(symbols, scope, child, t.text))
                .unwrap_or(scope),
            _ => scope,
        };
        collect_consts(symbols, child_scope, child, pending, const_syms);
    }
}

/// The values of the array bounds and string lengths in a module's `Type` blocks that name
/// constants. The rest of the module is resolved by [`named_string_lengths`] and, for the bounds
/// of variables, when the array is made.
pub(crate) fn named_type_sizes(
    symbols: &SymbolTable,
    module_scope: ScopeId,
    root: SyntaxNode<'_>,
    values: &HashMap<SymbolId, CoreConst>,
    external: ExternalConstants<'_>,
) -> crate::scanner::NamedSizes {
    let mut sizes = crate::scanner::NamedSizes::new();
    for field in root
        .children_of(SyntaxKind::TypeBlock)
        .iter()
        .flat_map(|block| block.type_fields())
    {
        let bounds = field
            .array_bounds()
            .map(|bounds| bounds.children_of(SyntaxKind::Bound))
            .unwrap_or_default();
        let bounds = bounds.iter().flat_map(|bound| bound.expr_children());
        for expr in bounds.chain(field.fixed_string_length()) {
            if fold_const_literal(expr).is_none()
                && let Some(size) = named_size(symbols, module_scope, expr, values, external)
            {
                sizes.insert(expr.text_range().0, size);
            }
        }
    }
    sizes
}

fn named_size(
    symbols: &SymbolTable,
    scope: ScopeId,
    expr: SyntaxNode<'_>,
    values: &HashMap<SymbolId, CoreConst>,
    external: ExternalConstants<'_>,
) -> Option<i32> {
    match eval_const_expr(
        symbols,
        scope,
        expr,
        values,
        external,
        StringCompareMode::Binary,
    ) {
        ConstEval::Value(value) => crate::scanner::size_from_const(value),
        _ => None,
    }
}

/// The variables declared `As String * N`, alone or as an array, whose length names a constant,
/// with the length's text and value.
pub(crate) fn named_string_lengths(
    symbols: &SymbolTable,
    scope: ScopeId,
    node: SyntaxNode<'_>,
    values: &HashMap<SymbolId, CoreConst>,
    external: ExternalConstants<'_>,
    found: &mut Vec<(SymbolId, String, i32)>,
) {
    let declared: Vec<(&str, SyntaxNode<'_>)> = match node.kind() {
        SyntaxKind::DimStmt => node
            .declarators()
            .into_iter()
            .filter_map(|declarator| {
                let length = crate::scanner::named_string_length(declarator)?;
                Some((declarator.declarator_name()?.text, length))
            })
            .collect(),
        SyntaxKind::ReDimStmt => crate::scanner::redim_string_lengths(node),
        _ => Vec::new(),
    };
    for (name, length) in declared {
        let name = normalize_identifier_text(name);
        // A variable declared at the top of a module is one of its members.
        let symbol = [SymbolNamespace::Local, SymbolNamespace::Member]
            .into_iter()
            .find_map(|space| symbols.find_in_scope(scope, space, name).ok().flatten());
        if let Some(symbol) = symbol
            && let Some(size) = named_size(symbols, scope, length, values, external)
        {
            found.push((symbol, length.text(), size));
        }
    }
    for child in node.child_nodes_with(&[SyntaxKind::DimStmt, SyntaxKind::ReDimStmt]) {
        let child_scope = match child.kind() {
            SyntaxKind::SubDecl | SyntaxKind::FunctionDecl | SyntaxKind::PropertyDecl => child
                .proc_name_token()
                .and_then(|t| proc_scope_of_decl(symbols, scope, child, t.text))
                .unwrap_or(scope),
            _ => scope,
        };
        named_string_lengths(symbols, child_scope, child, values, external, found);
    }
}

/// The `Procedure` scope of the declaration `node` under `module_scope`. A Property accessor's
/// scope is named `"{name} {Get|Let|Set}"` by the scanner, so each accessor has its own.
fn proc_scope_of_decl(
    symbols: &SymbolTable,
    module_scope: ScopeId,
    node: SyntaxNode<'_>,
    name: &str,
) -> Option<ScopeId> {
    match property_accessor_kind(node) {
        Some(kind) => {
            let label = match kind {
                ProjectMemberKind::PropertyLet => "Let",
                ProjectMemberKind::PropertySet => "Set",
                _ => "Get",
            };
            proc_scope_under(
                symbols,
                module_scope,
                &format!("{} {label}", normalize_identifier_text(name)),
            )
        }
        None => proc_scope_under(symbols, module_scope, name),
    }
}

/// The `Procedure` scope under `module_scope` whose name folds to `name` — for
/// resolving proc-level const declarators in the right scope.
fn proc_scope_under(symbols: &SymbolTable, module_scope: ScopeId, name: &str) -> Option<ScopeId> {
    let folded = crate::model::fold_identifier(normalize_identifier_text(name));
    symbols.scopes().iter().find_map(|s| {
        if s.parent != Some(module_scope) || s.kind != crate::model::ScopeKind::Procedure {
            return None;
        }
        let n = s.name.and_then(|id| symbols.name(id))?;
        (n.folded == folded).then_some(s.id)
    })
}

fn coerce_param_default_value(
    symbols: &SymbolTable,
    proc_scope: Option<ScopeId>,
    param: SyntaxNode<'_>,
    value: CoreConst,
    target: ConditionalCompilationTarget,
    external: ExternalConstants<'_>,
) -> Option<CoreConst> {
    let Some(scope) = proc_scope else {
        return Some(value);
    };
    let Some(name) = parameter_name_token(param) else {
        return Some(value);
    };
    let Ok(Some(sym)) = symbols.find_in_scope(scope, SymbolNamespace::Parameter, name.text) else {
        return Some(value);
    };
    coerce_declared_param_default_value(symbols, scope, sym, value, target, external)
}

fn coerce_declared_param_default_value(
    symbols: &SymbolTable,
    scope: ScopeId,
    sym: SymbolId,
    value: CoreConst,
    target: ConditionalCompilationTarget,
    external: ExternalConstants<'_>,
) -> Option<CoreConst> {
    let Some(symbol) = symbols.symbol(sym) else {
        return Some(value);
    };
    let SymbolImpl::DeclaredType(ty) = &symbol.imp else {
        return Some(value);
    };
    // An `Enum` is carried as `Object(name)`: test it first, because the object rule below folds a
    // zero default to `Nothing` (a `Long` enum member `= 0` then raised error 91 when omitted).
    if let VarTypeRef::Object(name) = ty
        && (is_declared_enum_type(symbols, scope, name)
            || external.is_library_enum(symbols, scope, name))
    {
        return coerce_const_to_declared_type(
            value,
            &VarTypeRef::Builtin(BuiltinType::Long),
            target,
        );
    }
    // `Empty` converts to the declared type's zero value (0, False, "", Nothing).
    if value == CoreConst::Empty && *ty != VarTypeRef::Variant {
        let zero = match ty {
            VarTypeRef::FixedString(_) | VarTypeRef::Builtin(BuiltinType::String) => {
                CoreConst::Str(String::new())
            }
            _ => CoreConst::I32(0),
        };
        return coerce_const_to_declared_type(zero, ty, target);
    }
    coerce_const_to_declared_type(value, ty, target)
}

fn is_declared_enum_type(symbols: &SymbolTable, scope: ScopeId, name: &str) -> bool {
    let parts: Vec<&str> = name
        .split('.')
        .map(normalize_identifier_text)
        .filter(|part| !part.is_empty())
        .collect();
    match parts.as_slice() {
        [type_name] => symbols
            .resolve_in_scope_chain(scope, SymbolNamespace::Type, type_name)
            .ok()
            .flatten()
            .is_some_and(|sym| symbol_is_enum(symbols, sym)),
        [module_name, type_name] => {
            let Some(module_scope) = enclosing_module_scope(symbols, scope) else {
                return false;
            };
            let Some(project_scope) = symbols.scope(module_scope).ok().and_then(|s| s.parent)
            else {
                return false;
            };
            sibling_module_scope(symbols, project_scope, module_name)
                .and_then(|module_scope| {
                    symbols
                        .find_in_scope(module_scope, SymbolNamespace::Type, type_name)
                        .ok()
                        .flatten()
                })
                .is_some_and(|sym| symbol_is_enum(symbols, sym))
        }
        [project_name, module_name, type_name] => {
            let Some(module_scope) = enclosing_module_scope(symbols, scope) else {
                return false;
            };
            let Some(project_scope) = symbols.scope(module_scope).ok().and_then(|s| s.parent)
            else {
                return false;
            };
            if !scope_name_matches(symbols, project_scope, project_name) {
                return false;
            }
            sibling_module_scope(symbols, project_scope, module_name)
                .and_then(|module_scope| {
                    symbols
                        .find_in_scope(module_scope, SymbolNamespace::Type, type_name)
                        .ok()
                        .flatten()
                })
                .is_some_and(|sym| symbol_is_enum(symbols, sym))
        }
        _ => false,
    }
}

fn symbol_is_enum(symbols: &SymbolTable, sym: SymbolId) -> bool {
    symbols
        .symbol(sym)
        .is_some_and(|symbol| symbol.kind == SymbolKind::Enum)
}

/// Fold `Enum` members in source order: a member with an explicit initializer takes
/// that folded value (and resets the running counter); an implicit member is
/// `previous + 1` (first implicit = 0). Enum members are `Long` → `CoreConst::I32`.
#[allow(clippy::too_many_arguments)]
fn fold_enums(
    symbols: &SymbolTable,
    module_scope: ScopeId,
    node: SyntaxNode<'_>,
    values: &mut HashMap<SymbolId, CoreConst>,
    external: ExternalConstants<'_>,
    mode: StringCompareMode,
    enum_policy: EnumInitializerPolicy,
    invalid: &mut InvalidConsts,
) -> Result<(), SymbolModelError> {
    if node.kind() == SyntaxKind::EnumBlock
        && let Some(enum_name) = first_identifier_token(node)
    {
        let enum_name = normalize_identifier_token(enum_name.text);
        let mut next = 0i32;
        for member in node.enum_members() {
            let Some(name_tok) = member.declarator_name() else {
                continue;
            };
            // A hidden member (`[_opMin]`) is declared without its brackets.
            let Some(sym) = symbols.enum_member_in_scope(
                module_scope,
                enum_name,
                normalize_identifier_token(name_tok.text),
            ) else {
                continue;
            };
            // Editor recovery may retain a later, rejected declaration of this member.
            if symbols
                .symbol(sym)
                .and_then(|symbol| symbol.provenance.span)
                .is_some_and(|span| span.start != name_tok.offset)
            {
                continue;
            }
            let value = match member.first_expr_child() {
                Some(init) => {
                    match eval_const_expr(symbols, module_scope, init, values, external, mode) {
                        ConstEval::Value(c) => match as_i32(&c) {
                            Some(value) => value,
                            None => match enum_policy {
                                EnumInitializerPolicy::DeferInvalid => break,
                                EnumInitializerPolicy::RejectInvalid => {
                                    invalid.reject(symbols, sym)?;
                                    break;
                                }
                            },
                        },
                        ConstEval::Pending | ConstEval::Unresolvable => match enum_policy {
                            EnumInitializerPolicy::DeferInvalid => break,
                            EnumInitializerPolicy::RejectInvalid => {
                                invalid.reject(symbols, sym)?;
                                break;
                            }
                        },
                    }
                }
                None => next,
            };
            values.insert(sym, CoreConst::I32(value));
            next = value.wrapping_add(1);
        }
    }
    for child in node.child_nodes_with(&[SyntaxKind::EnumBlock]) {
        fold_enums(
            symbols,
            module_scope,
            child,
            values,
            external,
            mode,
            enum_policy,
            invalid,
        )?;
    }
    Ok(())
}

fn as_i32(c: &CoreConst) -> Option<i32> {
    match c {
        CoreConst::I16(n) => Some(i32::from(*n)),
        CoreConst::I32(n) => Some(*n),
        // An `Enum` member is a `Long`. Radix Long bit-pattern literals such as
        // `&HFFFFFFFF` are already folded as signed `I32`; LongLong carriers are
        // valid only when their numeric value still fits a VBA Long.
        CoreConst::I64(n) => i32::try_from(*n).ok(),
        CoreConst::Bool(b) => Some(if *b { -1 } else { 0 }),
        // A non-integer initializer is coerced to Long with banker's rounding (Excel:
        // `A = 1.5` gives 2, `2.5` gives 2).
        CoreConst::F64(bits) => f64_to_i32_ties_even(f64::from_bits(*bits)),
        CoreConst::F32(bits) => f64_to_i32_ties_even(f64::from(f32::from_bits(*bits))),
        CoreConst::Currency(scaled) => {
            let whole = scaled.div_euclid(10_000);
            let frac = scaled.rem_euclid(10_000);
            let rounded = match frac.cmp(&5_000) {
                std::cmp::Ordering::Less => whole,
                std::cmp::Ordering::Greater => whole + 1,
                std::cmp::Ordering::Equal => whole + (whole & 1),
            };
            i32::try_from(rounded).ok()
        }
        _ => None,
    }
}

fn f64_to_i32_ties_even(v: f64) -> Option<i32> {
    let r = v.round_ties_even();
    (r.is_finite() && r >= f64::from(i32::MIN) && r <= f64::from(i32::MAX)).then_some(r as i32)
}

/// Result of folding one `Const` initializer: a value, a not-yet-resolved
/// dependency (`Pending`, retried by the worklist), or unresolvable (dropped).
enum ConstEval {
    Value(CoreConst),
    Pending,
    Unresolvable,
}

/// Fixed point: resolve consts whose dependencies are known, retry the rest, stop
/// when a pass makes no progress (a cycle / unresolvable ref — those are simply
/// left absent). Distinguishing `Pending` from `Unresolvable` stops an overflow
/// being misread as a cycle.
#[allow(clippy::too_many_arguments)]
fn resolve_const_worklist(
    symbols: &SymbolTable,
    pending: &[(ScopeId, SymbolId, SyntaxNode<'_>)],
    const_syms: &HashSet<SymbolId>,
    module_modes: &HashMap<ScopeId, StringCompareMode>,
    target: ConditionalCompilationTarget,
    external: ExternalConstants<'_>,
    values: &mut HashMap<SymbolId, CoreConst>,
    invalid: &mut InvalidConsts,
) -> Result<(), SymbolModelError> {
    let mut remaining = pending.to_vec();
    loop {
        let mut progress = false;
        let mut still = Vec::new();
        for (scope, sym, init) in remaining {
            if values.contains_key(&sym) {
                continue;
            }
            let mode = mode_for_scope(symbols, scope, module_modes);
            match eval_const_expr_syms(symbols, scope, init, values, const_syms, external, mode) {
                ConstEval::Value(v) => {
                    let Some(v) = coerce_declared_const_value(symbols, sym, v, target) else {
                        invalid.reject(symbols, sym)?;
                        continue;
                    };
                    values.insert(sym, v);
                    progress = true;
                }
                ConstEval::Pending => still.push((scope, sym, init)),
                ConstEval::Unresolvable => {} // dropped → absent
            }
        }
        if still.is_empty() || !progress {
            return Ok(());
        }
        remaining = still;
    }
}

pub(crate) fn const_symbol_name(symbols: &SymbolTable, sym: SymbolId) -> String {
    symbols
        .symbol(sym)
        .and_then(|symbol| symbols.name(symbol.name))
        .map(|name| name.first_spelling.clone())
        .unwrap_or_else(|| format!("{sym:?}"))
}

fn coerce_declared_const_value(
    symbols: &SymbolTable,
    sym: SymbolId,
    value: CoreConst,
    target: ConditionalCompilationTarget,
) -> Option<CoreConst> {
    let Some(symbol) = symbols.symbol(sym) else {
        return Some(value);
    };
    let SymbolImpl::DeclaredType(ty) = &symbol.imp else {
        return Some(value);
    };
    coerce_const_to_declared_type(value, ty, target)
}

pub(crate) fn coerce_const_to_declared_type(
    value: CoreConst,
    ty: &VarTypeRef,
    target: ConditionalCompilationTarget,
) -> Option<CoreConst> {
    match ty {
        VarTypeRef::Variant => Some(value),
        // `Const s As String = vbNullString` keeps the null BSTR.
        VarTypeRef::Builtin(BuiltinType::String) if value == CoreConst::NullStr => Some(value),
        VarTypeRef::FixedString(_) | VarTypeRef::Builtin(BuiltinType::String) => {
            const_to_string(&value).map(CoreConst::Str)
        }
        VarTypeRef::Builtin(BuiltinType::Boolean) => const_to_bool(&value).map(CoreConst::Bool),
        VarTypeRef::Builtin(BuiltinType::Byte) => {
            let n = const_to_i64(&value)?;
            (0..=255).contains(&n).then_some(CoreConst::I32(n as i32))
        }
        VarTypeRef::Builtin(BuiltinType::Integer) => {
            let n = const_to_i64(&value)?;
            (i64::from(i16::MIN)..=i64::from(i16::MAX))
                .contains(&n)
                .then_some(CoreConst::I16(n as i16))
        }
        VarTypeRef::Builtin(BuiltinType::Long) => {
            let n = const_to_i64(&value)?;
            i32::try_from(n).ok().map(CoreConst::I32)
        }
        VarTypeRef::Builtin(BuiltinType::LongLong) => const_to_i64(&value).map(CoreConst::I64),
        VarTypeRef::Builtin(BuiltinType::LongPtr)
            if target.pointer_width == ConditionalCompilationPointerWidth::Bits32 =>
        {
            let n = const_to_i64(&value)?;
            i32::try_from(n).ok().map(CoreConst::I32)
        }
        VarTypeRef::Builtin(BuiltinType::LongPtr) => const_to_i64(&value).map(CoreConst::I64),
        VarTypeRef::Builtin(BuiltinType::Single) => {
            let n = const_to_f64(&value)?;
            (n.is_finite() && n.abs() <= f64::from(f32::MAX))
                .then_some(CoreConst::F32((n as f32).to_bits()))
        }
        VarTypeRef::Builtin(BuiltinType::Double) => {
            let n = const_to_f64(&value)?;
            n.is_finite().then_some(CoreConst::F64(n.to_bits()))
        }
        VarTypeRef::Builtin(BuiltinType::Currency) => {
            const_to_currency_scaled(&value).map(CoreConst::Currency)
        }
        VarTypeRef::Builtin(BuiltinType::Date) => const_to_date_bits(&value).map(CoreConst::Date),
        VarTypeRef::Object(_) => match value {
            CoreConst::Nothing => Some(CoreConst::Nothing),
            CoreConst::I16(0) | CoreConst::I32(0) | CoreConst::I64(0) => Some(CoreConst::Nothing),
            _ => None,
        },
        VarTypeRef::Udt(_) | VarTypeRef::Array(_) | VarTypeRef::FixedArray { .. } => None,
    }
}

/// Evaluate against the worklist's `const_syms` (a name that is a yet-unfolded
/// project const → `Pending`).
fn eval_const_expr_syms(
    symbols: &SymbolTable,
    scope: ScopeId,
    node: SyntaxNode<'_>,
    values: &HashMap<SymbolId, CoreConst>,
    const_syms: &HashSet<SymbolId>,
    external: ExternalConstants<'_>,
    mode: StringCompareMode,
) -> ConstEval {
    eval_inner(
        symbols,
        scope,
        node,
        values,
        Some(const_syms),
        external,
        mode,
    )
}

/// Evaluate with no pending set (enum initializers/defaults, read after consts are
/// folded), optionally allowing exported referenced-project constants.
fn eval_const_expr(
    symbols: &SymbolTable,
    scope: ScopeId,
    node: SyntaxNode<'_>,
    values: &HashMap<SymbolId, CoreConst>,
    external: ExternalConstants<'_>,
    mode: StringCompareMode,
) -> ConstEval {
    eval_inner(symbols, scope, node, values, None, external, mode)
}

fn eval_inner(
    symbols: &SymbolTable,
    scope: ScopeId,
    node: SyntaxNode<'_>,
    values: &HashMap<SymbolId, CoreConst>,
    const_syms: Option<&HashSet<SymbolId>>,
    external: ExternalConstants<'_>,
    mode: StringCompareMode,
) -> ConstEval {
    let mut wide = None;
    eval_wide(
        symbols, scope, node, values, const_syms, external, mode, &mut wide,
    )
}

/// [`eval_inner`], with the 64-bit value of a floating operation left in `wide`: like any typed
/// expression, a constant one is rounded only where it ends.
#[allow(clippy::too_many_arguments)]
fn eval_wide(
    symbols: &SymbolTable,
    scope: ScopeId,
    node: SyntaxNode<'_>,
    values: &HashMap<SymbolId, CoreConst>,
    const_syms: Option<&HashSet<SymbolId>>,
    external: ExternalConstants<'_>,
    mode: StringCompareMode,
    wide: &mut Option<Extended>,
) -> ConstEval {
    match node.kind() {
        SyntaxKind::LiteralExpr => match fold_const_literal(node) {
            Some(c) => ConstEval::Value(c),
            None => ConstEval::Unresolvable,
        },
        SyntaxKind::ParenExpr => match node.paren_inner() {
            Some(inner) => eval_wide(
                symbols, scope, inner, values, const_syms, external, mode, wide,
            ),
            None => ConstEval::Unresolvable,
        },
        SyntaxKind::UnaryExpr => {
            let Some(operand) = node.unary_operand() else {
                return ConstEval::Unresolvable;
            };
            let inner = match eval_wide(
                symbols, scope, operand, values, const_syms, external, mode, wide,
            ) {
                ConstEval::Value(c) => c,
                other => return other,
            };
            match node.unary_op_token().map(|t| t.kind) {
                Some(SyntaxKind::Plus) => ConstEval::Value(inner),
                Some(SyntaxKind::Minus) => {
                    *wide = wide.map(|value| -value);
                    opt(negate_const(inner))
                }
                Some(SyntaxKind::KwNot) => {
                    *wide = None;
                    opt(not_const(inner))
                }
                _ => ConstEval::Unresolvable,
            }
        }
        SyntaxKind::IdentExpr => {
            let Some(tok) = node.ident_name_token() else {
                return ConstEval::Unresolvable;
            };
            // A project const in scope; else a public project enum member; else a
            // `vb*` library constant.
            if let Ok(Some(sym)) =
                symbols.resolve_in_scope_chain(scope, SymbolNamespace::Local, tok.text)
            {
                match eval_resolved_const(sym, values, const_syms) {
                    ConstEval::Unresolvable => {}
                    resolved => return resolved,
                }
            }
            if let Some(sym) = resolve_project_enum_member_by_name(symbols, scope, tok.text) {
                match eval_resolved_const(sym, values, const_syms) {
                    ConstEval::Unresolvable => {}
                    resolved => return resolved,
                }
            }
            if let Some(value) =
                resolve_external_const_by_name(symbols, scope, external.projects, tok.text)
            {
                return ConstEval::Value(value);
            }
            opt(vba_library::library_constant(tok.text)
                .or_else(|| external.library_constant(symbols, scope, &[tok.text])))
        }
        SyntaxKind::MemberExpr => {
            if let Some(sym) = resolve_qualified_const_symbol(symbols, scope, node) {
                return eval_resolved_const(sym, values, const_syms);
            }
            let Some(parts) = qualified_ident_parts(node) else {
                return ConstEval::Unresolvable;
            };
            if let Some(value) =
                resolve_external_qualified_const(symbols, scope, external.projects, &parts)
            {
                return ConstEval::Value(value);
            }
            // `VBA.vbTextCompare` (or `VBA.VbCompareMethod.vbTextCompare`): a library constant
            // named through its library, unless a project module of that name shadows it.
            if let [library, .., member] = parts.as_slice()
                && parts.len() <= 3
                && library.eq_ignore_ascii_case("VBA")
                && !module_qualifier_shadowed(symbols, scope, library)
                && let Some(value) = vba_library::library_constant(member)
            {
                return ConstEval::Value(value);
            }
            opt(external.library_constant(symbols, scope, &parts))
        }
        SyntaxKind::BinaryExpr => {
            let (Some(op_tok), Some(lhs_n), Some(rhs_n)) =
                (node.binary_op_token(), node.binary_lhs(), node.binary_rhs())
            else {
                return ConstEval::Unresolvable;
            };
            let Some(op) = core_binop(op_tok.kind) else {
                return ConstEval::Unresolvable;
            };
            let (mut left, mut right) = (None, None);
            match (
                eval_wide(
                    symbols, scope, lhs_n, values, const_syms, external, mode, &mut left,
                ),
                eval_wide(
                    symbols, scope, rhs_n, values, const_syms, external, mode, &mut right,
                ),
            ) {
                (ConstEval::Pending, _) | (_, ConstEval::Pending) => ConstEval::Pending,
                (ConstEval::Value(l), ConstEval::Value(r)) => {
                    let folded = fold_const_binary(op, &l, &r, mode);
                    if !matches!(folded, Some(CoreConst::F64(_))) {
                        return opt(folded);
                    }
                    let (Some(left), Some(right)) = (
                        left.or_else(|| extended_const(&l)),
                        right.or_else(|| extended_const(&r)),
                    ) else {
                        return opt(folded);
                    };
                    let value = match op {
                        CoreBinOp::Add => left + right,
                        CoreBinOp::Sub => left - right,
                        CoreBinOp::Mul => left * right,
                        CoreBinOp::Div => left / right,
                        _ => return opt(folded),
                    };
                    let rounded = value.to_f64();
                    if !rounded.is_finite() {
                        return ConstEval::Unresolvable;
                    }
                    *wide = Some(value);
                    ConstEval::Value(f64_const(rounded))
                }
                _ => ConstEval::Unresolvable,
            }
        }
        _ => ConstEval::Unresolvable,
    }
}

/// A numeric constant as a typed floating operation reads it.
fn extended_const(value: &CoreConst) -> Option<Extended> {
    Some(match value {
        CoreConst::Currency(scaled) => Extended::from_currency(*scaled),
        value => match const_num(value)? {
            ConstNum::Int(n) => Extended::from_i64(n),
            ConstNum::Float(n) => Extended::from_f64(n),
        },
    })
}

fn eval_resolved_const(
    sym: SymbolId,
    values: &HashMap<SymbolId, CoreConst>,
    const_syms: Option<&HashSet<SymbolId>>,
) -> ConstEval {
    if let Some(v) = values.get(&sym) {
        return ConstEval::Value(v.clone());
    }
    if const_syms.is_some_and(|s| s.contains(&sym)) {
        return ConstEval::Pending;
    }
    ConstEval::Unresolvable
}

fn resolve_external_const_by_name(
    symbols: &SymbolTable,
    scope: ScopeId,
    external_projects: &[ExternalConstProject],
    member_name: &str,
) -> Option<CoreConst> {
    let project_scope = current_project_scope(symbols, scope)?;
    let member_folded = crate::model::fold_identifier(normalize_identifier_text(member_name));
    for project in external_projects
        .iter()
        .filter(|project| project.visible_from_project == project_scope)
    {
        let mut matches = project
            .consts
            .iter()
            .filter(|constant| crate::model::fold_identifier(&constant.name) == member_folded);
        let Some(first) = matches.next() else {
            continue;
        };
        if matches.next().is_some() {
            return None;
        }
        return Some(first.value.clone());
    }
    None
}

fn resolve_external_qualified_const(
    symbols: &SymbolTable,
    scope: ScopeId,
    external_projects: &[ExternalConstProject],
    parts: &[&str],
) -> Option<CoreConst> {
    match parts {
        [owner, member] if !module_qualifier_shadowed(symbols, scope, owner) => {
            resolve_external_enum_member(symbols, scope, external_projects, None, owner, member)
        }
        [project, owner, member] => resolve_external_enum_member(
            symbols,
            scope,
            external_projects,
            Some(*project),
            owner,
            member,
        ),
        _ => None,
    }
}

fn resolve_external_enum_member(
    symbols: &SymbolTable,
    scope: ScopeId,
    external_projects: &[ExternalConstProject],
    project_name: Option<&str>,
    enum_name: &str,
    member_name: &str,
) -> Option<CoreConst> {
    let project_scope = current_project_scope(symbols, scope)?;
    let enum_folded = crate::model::fold_identifier(normalize_identifier_text(enum_name));
    let member_folded = crate::model::fold_identifier(normalize_identifier_text(member_name));
    let project_folded =
        project_name.map(|name| crate::model::fold_identifier(normalize_identifier_text(name)));

    for project in external_projects
        .iter()
        .filter(|project| project.visible_from_project == project_scope)
    {
        if let Some(project_folded) = &project_folded
            && crate::model::fold_identifier(&project.project_name) != *project_folded
        {
            continue;
        }
        let mut matches = project.consts.iter().filter(|constant| {
            crate::model::fold_identifier(&constant.name) == member_folded
                && constant
                    .enum_name
                    .as_deref()
                    .is_some_and(|name| crate::model::fold_identifier(name) == enum_folded)
        });
        let Some(first) = matches.next() else {
            if project_folded.is_some() {
                return None;
            }
            continue;
        };
        if matches.next().is_some() {
            return None;
        }
        return Some(first.value.clone());
    }
    None
}

fn current_project_scope(symbols: &SymbolTable, scope: ScopeId) -> Option<ScopeId> {
    let module_scope = enclosing_module_scope(symbols, scope)?;
    symbols.scope(module_scope).ok()?.parent
}

/// Resolve `Module.Const` / `Project.Module.Const` in a constant expression.
///
/// The provider chain is not available while constants are folded, so this mirrors
/// the active-project qualified-member rule against the symbol table: the module
/// qualifier is looked up among siblings of the declaring module's project scope,
/// preserving VBA visibility (Private constants are module-local).
/// Referenced projects fold in their own parent scope; cross-project publication
/// still flows through export surfaces after this pass.
fn resolve_qualified_const_symbol(
    symbols: &SymbolTable,
    scope: ScopeId,
    node: SyntaxNode<'_>,
) -> Option<SymbolId> {
    let parts = qualified_ident_parts(node)?;
    let module_scope = enclosing_module_scope(symbols, scope)?;
    let project_scope = symbols.scope(module_scope).ok()?.parent?;
    if let [enum_name, member_name] = parts.as_slice()
        && !module_qualifier_shadowed(symbols, scope, enum_name)
        && let Some(sym) =
            project_enum_member_symbol(symbols, project_scope, module_scope, enum_name, member_name)
    {
        return Some(sym);
    }
    if let [project_name, enum_name, member_name] = parts.as_slice()
        && scope_name_matches(symbols, project_scope, project_name)
        && let Some(sym) =
            project_enum_member_symbol(symbols, project_scope, module_scope, enum_name, member_name)
    {
        return Some(sym);
    }

    let (module_name, member_name) = match parts.as_slice() {
        [module_name, member_name] if !module_qualifier_shadowed(symbols, scope, module_name) => {
            (*module_name, *member_name)
        }
        [project_name, module_name, member_name]
            if scope_name_matches(symbols, project_scope, project_name) =>
        {
            (*module_name, *member_name)
        }
        _ => return None,
    };
    let target_module = sibling_module_scope(symbols, project_scope, module_name)?;
    let sym = symbols
        .find_in_scope(target_module, SymbolNamespace::Local, member_name)
        .ok()
        .flatten()?;
    qualified_const_visible(symbols, module_scope, target_module, sym).then_some(sym)
}

fn qualified_const_visible(
    symbols: &SymbolTable,
    declaring_module: ScopeId,
    target_module: ScopeId,
    sym: SymbolId,
) -> bool {
    let Some(symbol) = symbols.symbol(sym) else {
        return false;
    };
    if !matches!(symbol.kind, SymbolKind::Const | SymbolKind::EnumMember) {
        return false;
    }
    target_module == declaring_module || symbol.visibility == Some(Visibility::Public)
}

fn project_enum_member_symbol(
    symbols: &SymbolTable,
    project_scope: ScopeId,
    declaring_module: ScopeId,
    enum_name: &str,
    member_name: &str,
) -> Option<SymbolId> {
    let mut matches = Vec::new();
    for module_scope in module_scopes_under(symbols, project_scope) {
        if !enum_type_visible(symbols, module_scope, declaring_module, enum_name) {
            continue;
        }
        if let Some(sym) = symbols.enum_member_in_scope(module_scope, enum_name, member_name)
            && enum_member_visible(symbols, module_scope, declaring_module, sym)
        {
            matches.push(sym);
        }
    }
    unique_symbol(matches)
}

fn resolve_project_enum_member_by_name(
    symbols: &SymbolTable,
    scope: ScopeId,
    member_name: &str,
) -> Option<SymbolId> {
    let declaring_module = enclosing_module_scope(symbols, scope)?;
    let project_scope = symbols.scope(declaring_module).ok()?.parent?;
    let mut matches = Vec::new();
    for module_scope in module_scopes_under(symbols, project_scope) {
        if module_scope == declaring_module {
            continue;
        }
        let Some(sym) = symbols
            .find_in_scope(module_scope, SymbolNamespace::Local, member_name)
            .ok()
            .flatten()
        else {
            continue;
        };
        let Some(symbol) = symbols.symbol(sym) else {
            continue;
        };
        // A sibling module's `Public Const` is visible by its bare name just like a public
        // enum member.
        if matches!(symbol.kind, SymbolKind::EnumMember | SymbolKind::Const)
            && symbol.visibility == Some(Visibility::Public)
        {
            matches.push(sym);
        }
    }
    unique_symbol(matches)
}

fn enum_type_visible(
    symbols: &SymbolTable,
    module_scope: ScopeId,
    declaring_module: ScopeId,
    enum_name: &str,
) -> bool {
    let Some(sym) = symbols
        .find_in_scope(module_scope, SymbolNamespace::Type, enum_name)
        .ok()
        .flatten()
    else {
        return false;
    };
    symbols.symbol(sym).is_some_and(|symbol| {
        symbol.kind == SymbolKind::Enum
            && (module_scope == declaring_module || symbol.visibility == Some(Visibility::Public))
    })
}

fn enum_member_visible(
    symbols: &SymbolTable,
    module_scope: ScopeId,
    declaring_module: ScopeId,
    sym: SymbolId,
) -> bool {
    symbols.symbol(sym).is_some_and(|symbol| {
        symbol.kind == SymbolKind::EnumMember
            && (module_scope == declaring_module || symbol.visibility == Some(Visibility::Public))
    })
}

fn module_scopes_under(
    symbols: &SymbolTable,
    project_scope: ScopeId,
) -> impl Iterator<Item = ScopeId> + '_ {
    symbols.scopes().iter().filter_map(move |scope| {
        (scope.kind == ScopeKind::Module && scope.parent == Some(project_scope)).then_some(scope.id)
    })
}

fn unique_symbol(matches: Vec<SymbolId>) -> Option<SymbolId> {
    match matches.as_slice() {
        [sym] => Some(*sym),
        _ => None,
    }
}

fn module_qualifier_shadowed(symbols: &SymbolTable, scope: ScopeId, name: &str) -> bool {
    [SymbolNamespace::Local, SymbolNamespace::Parameter]
        .iter()
        .any(|namespace| {
            symbols
                .resolve_in_scope_chain(scope, *namespace, name)
                .ok()
                .flatten()
                .is_some()
        })
}

fn qualified_ident_parts(node: SyntaxNode<'_>) -> Option<Vec<&str>> {
    let mut parts = Vec::new();
    collect_qualified_ident_parts(node, &mut parts).then_some(parts)
}

fn collect_qualified_ident_parts<'a>(node: SyntaxNode<'a>, parts: &mut Vec<&'a str>) -> bool {
    match node.kind() {
        SyntaxKind::IdentExpr => {
            let Some(tok) = node.ident_name_token() else {
                return false;
            };
            parts.push(normalize_identifier_text(tok.text));
            true
        }
        SyntaxKind::MemberExpr => {
            if node.member_has_leading_dot() || node.member_is_bang() {
                return false;
            }
            let (Some(receiver), Some(member)) = (node.member_receiver(), node.member_name_token())
            else {
                return false;
            };
            if !collect_qualified_ident_parts(receiver, parts) {
                return false;
            }
            parts.push(normalize_identifier_text(member.text));
            true
        }
        _ => false,
    }
}

fn enclosing_module_scope(symbols: &SymbolTable, scope: ScopeId) -> Option<ScopeId> {
    let mut current = Some(scope);
    while let Some(scope_id) = current {
        let scope = symbols.scope(scope_id).ok()?;
        if scope.kind == ScopeKind::Module {
            return Some(scope_id);
        }
        current = scope.parent;
    }
    None
}

fn scope_name_matches(symbols: &SymbolTable, scope: ScopeId, name: &str) -> bool {
    let Some(scope_name) = symbols
        .scope(scope)
        .ok()
        .and_then(|s| s.name)
        .and_then(|id| symbols.name(id))
    else {
        return false;
    };
    scope_name.folded == crate::model::fold_identifier(name)
}

fn sibling_module_scope(
    symbols: &SymbolTable,
    project_scope: ScopeId,
    module_name: &str,
) -> Option<ScopeId> {
    let target = crate::model::fold_identifier(module_name);
    symbols.scopes().iter().find_map(|scope| {
        if scope.kind != ScopeKind::Module || scope.parent != Some(project_scope) {
            return None;
        }
        let name = scope.name.and_then(|id| symbols.name(id))?;
        (name.folded == target).then_some(scope.id)
    })
}

fn normalize_identifier_text(text: &str) -> &str {
    text.strip_prefix('[')
        .and_then(|v| v.strip_suffix(']'))
        .unwrap_or(text)
}

fn opt(c: Option<CoreConst>) -> ConstEval {
    match c {
        Some(c) => ConstEval::Value(c),
        None => ConstEval::Unresolvable,
    }
}

/// Fold a literal/sign/paren initializer to a value.
pub(crate) fn fold_const_literal(node: SyntaxNode<'_>) -> Option<CoreConst> {
    match node.kind() {
        SyntaxKind::LiteralExpr => {
            let tok = node.first_significant_token()?;
            match tok.kind {
                SyntaxKind::IntLiteral => parse_int(tok.text),
                SyntaxKind::HexLiteral => parse_radix(tok.text, 16),
                SyntaxKind::OctLiteral => parse_radix(tok.text, 8),
                SyntaxKind::FloatLiteral => CoreConst::from_float_literal(tok.text),
                SyntaxKind::StringLiteral => Some(CoreConst::Str(unquote(tok.text))),
                SyntaxKind::KwTrue => Some(CoreConst::Bool(true)),
                SyntaxKind::KwFalse => Some(CoreConst::Bool(false)),
                SyntaxKind::KwNothing => Some(CoreConst::Nothing),
                SyntaxKind::DateLiteral => {
                    date::parse_date_literal_serial_bits(tok.text).map(CoreConst::Date)
                }
                _ => None,
            }
        }
        SyntaxKind::ParenExpr => fold_const_literal(node.paren_inner()?),
        SyntaxKind::UnaryExpr => {
            let inner = fold_const_literal(node.unary_operand()?)?;
            match node.unary_op_token()?.kind {
                SyntaxKind::Plus => Some(inner),
                SyntaxKind::Minus => negate_const(inner),
                _ => None,
            }
        }
        _ => None,
    }
}

fn parse_int(text: &str) -> Option<CoreConst> {
    CoreConst::from_int_literal(text)
}

fn parse_radix(text: &str, radix: u32) -> Option<CoreConst> {
    // Width-based two's-complement sign + optional `%`/`&`/`^` type character,
    // shared with the binder (MS-VBAL §3.3.2).
    CoreConst::from_vba_radix(text, radix)
}

fn unquote(text: &str) -> String {
    let inner = text.strip_prefix('"').unwrap_or(text);
    let inner = inner.strip_suffix('"').unwrap_or(inner);
    inner.replace("\"\"", "\"")
}

pub(crate) fn negate_const(c: CoreConst) -> Option<CoreConst> {
    Some(match c {
        CoreConst::I16(n) => CoreConst::I16(n.checked_neg()?),
        CoreConst::I32(n) => CoreConst::I32(n.checked_neg()?),
        CoreConst::I64(n) => CoreConst::I64(n.checked_neg()?),
        CoreConst::F64(bits) => CoreConst::F64((-f64::from_bits(bits)).to_bits()),
        CoreConst::F32(bits) => CoreConst::F32((-f32::from_bits(bits)).to_bits()),
        CoreConst::Currency(scaled) => CoreConst::Currency(scaled.checked_neg()?),
        CoreConst::Date(bits) => CoreConst::Date((-f64::from_bits(bits)).to_bits()),
        // `-True` is the Integer 1 (True is -1), `-False` is 0.
        CoreConst::Bool(b) => CoreConst::I16(i16::from(b)),
        _ => return None,
    })
}

pub(crate) fn not_const(c: CoreConst) -> Option<CoreConst> {
    Some(match c {
        CoreConst::Bool(b) => CoreConst::Bool(!b),
        CoreConst::I16(n) => CoreConst::I16(!n),
        CoreConst::I32(n) => CoreConst::I32(!n),
        CoreConst::I64(n) => CoreConst::I64(!n),
        _ => return None,
    })
}

enum ConstNum {
    Int(i64),
    Float(f64),
}

fn const_num(c: &CoreConst) -> Option<ConstNum> {
    Some(match c {
        // Empty coerces to numeric 0 (VBA: `Empty = 0` is True). This matters for
        // conditional compilation, where an undefined `#If` constant is `Empty`
        // (`cond_comp`), so `#If UndefinedConst = 0` must take the True branch.
        CoreConst::Empty => ConstNum::Int(0),
        CoreConst::I16(n) => ConstNum::Int(i64::from(*n)),
        CoreConst::I32(n) => ConstNum::Int(i64::from(*n)),
        CoreConst::I64(n) => ConstNum::Int(*n),
        CoreConst::Bool(b) => ConstNum::Int(if *b { -1 } else { 0 }),
        CoreConst::F64(bits) => ConstNum::Float(f64::from_bits(*bits)),
        CoreConst::F32(bits) => ConstNum::Float(f64::from(f32::from_bits(*bits))),
        CoreConst::Currency(scaled) => ConstNum::Float(*scaled as f64 / 10_000.0),
        CoreConst::Date(bits) => ConstNum::Float(f64::from_bits(*bits)),
        _ => return None,
    })
}

fn const_to_f64(c: &CoreConst) -> Option<f64> {
    if let CoreConst::Str(s) = c {
        let n = s.trim().parse::<f64>().ok()?;
        return n.is_finite().then_some(n);
    }
    Some(match const_num(c)? {
        ConstNum::Int(n) => n as f64,
        ConstNum::Float(n) => n,
    })
}

fn const_to_bool(c: &CoreConst) -> Option<bool> {
    match c {
        CoreConst::Bool(b) => Some(*b),
        CoreConst::Str(s) => match s.trim().to_ascii_lowercase().as_str() {
            "true" => Some(true),
            "false" => Some(false),
            _ => const_to_f64(c).map(|n| n != 0.0),
        },
        _ => const_to_f64(c).map(|n| n != 0.0),
    }
}

fn const_to_date_bits(c: &CoreConst) -> Option<u64> {
    match c {
        CoreConst::Date(bits) => Some(*bits),
        CoreConst::Str(s) => date::parse_date_text_serial_bits(s).or_else(|| {
            let n = const_to_f64(c)?;
            n.is_finite().then_some(n.to_bits())
        }),
        _ => {
            let n = const_to_f64(c)?;
            n.is_finite().then_some(n.to_bits())
        }
    }
}

fn const_to_currency_scaled(c: &CoreConst) -> Option<i64> {
    let n = const_to_f64(c)?;
    let scaled = (n * 10_000.0).round_ties_even();
    (scaled.is_finite() && scaled >= i64::MIN as f64 && scaled <= i64::MAX as f64)
        .then_some(scaled as i64)
}

fn const_to_i64(c: &CoreConst) -> Option<i64> {
    match c {
        CoreConst::I16(n) => Some(i64::from(*n)),
        CoreConst::I32(n) => Some(i64::from(*n)),
        CoreConst::I64(n) => Some(*n),
        CoreConst::Str(s) => {
            if let Ok(n) = s.trim().parse::<i64>() {
                return Some(n);
            }
            let n = const_to_f64(c)?;
            if !n.is_finite() || n.abs() >= 9.223_372_036_854_775e18 {
                return None;
            }
            Some(n.round_ties_even() as i64)
        }
        _ => {
            let n = const_to_f64(c)?;
            if !n.is_finite() || n.abs() >= 9.223_372_036_854_775e18 {
                return None;
            }
            Some(n.round_ties_even() as i64)
        }
    }
}

fn int_const(n: i64) -> CoreConst {
    match i32::try_from(n) {
        Ok(v) => CoreConst::I32(v),
        Err(_) => CoreConst::I64(n),
    }
}

fn f64_const(v: f64) -> CoreConst {
    CoreConst::F64(v.to_bits())
}

fn const_to_string(c: &CoreConst) -> Option<String> {
    Some(match c {
        CoreConst::Str(s) => s.clone(),
        CoreConst::NullStr => String::new(),
        CoreConst::I16(n) => n.to_string(),
        CoreConst::I32(n) => n.to_string(),
        CoreConst::I64(n) => n.to_string(),
        CoreConst::Bool(b) => {
            if *b {
                "True".into()
            } else {
                "False".into()
            }
        }
        CoreConst::F64(bits) => f64::from_bits(*bits).to_string(),
        CoreConst::F32(bits) => f32::from_bits(*bits).to_string(),
        CoreConst::Currency(scaled) => CurrencyValue::from_scaled_i64(*scaled).to_string(),
        CoreConst::Date(bits) => f64::from_bits(*bits).to_string(),
        _ => return None,
    })
}

fn bool_as_relational_i64(value: bool) -> i64 {
    if value { -1 } else { 0 }
}

fn fold_relational_i64(op: CoreBinOp, lhs: i64, rhs: i64) -> Option<CoreConst> {
    use CoreBinOp::*;
    Some(CoreConst::Bool(match op {
        Eq => lhs == rhs,
        Ne => lhs != rhs,
        Lt => lhs < rhs,
        Le => lhs <= rhs,
        Gt => lhs > rhs,
        Ge => lhs >= rhs,
        _ => return None,
    }))
}

fn fold_relational_f64(op: CoreBinOp, lhs: f64, rhs: f64) -> Option<CoreConst> {
    use CoreBinOp::*;
    Some(CoreConst::Bool(match op {
        Eq => lhs == rhs,
        Ne => lhs != rhs,
        Lt => lhs < rhs,
        Le => lhs <= rhs,
        Gt => lhs > rhs,
        Ge => lhs >= rhs,
        _ => return None,
    }))
}

fn ordered_string_scalar_pair<T: Copy>(
    string_value: T,
    scalar_value: T,
    string_is_left: bool,
) -> (T, T) {
    if string_is_left {
        (string_value, scalar_value)
    } else {
        (scalar_value, string_value)
    }
}

fn fold_string_scalar_relational(
    op: CoreBinOp,
    string: &str,
    scalar: &CoreConst,
    string_is_left: bool,
) -> Option<CoreConst> {
    let string_const = CoreConst::Str(string.to_string());
    match scalar {
        CoreConst::Bool(value) => {
            let string_value = bool_as_relational_i64(const_to_bool(&string_const)?);
            let scalar_value = bool_as_relational_i64(*value);
            let (lhs, rhs) = ordered_string_scalar_pair(string_value, scalar_value, string_is_left);
            fold_relational_i64(op, lhs, rhs)
        }
        CoreConst::I16(value) => {
            let string_value = const_to_i64(&string_const)?;
            let scalar_value = i64::from(*value);
            let (lhs, rhs) = ordered_string_scalar_pair(string_value, scalar_value, string_is_left);
            fold_relational_i64(op, lhs, rhs)
        }
        CoreConst::I32(value) => {
            let string_value = const_to_i64(&string_const)?;
            let scalar_value = i64::from(*value);
            let (lhs, rhs) = ordered_string_scalar_pair(string_value, scalar_value, string_is_left);
            fold_relational_i64(op, lhs, rhs)
        }
        CoreConst::I64(value) => {
            let string_value = const_to_i64(&string_const)?;
            let (lhs, rhs) = ordered_string_scalar_pair(string_value, *value, string_is_left);
            fold_relational_i64(op, lhs, rhs)
        }
        CoreConst::Currency(value) => {
            let string_value = const_to_currency_scaled(&string_const)?;
            let (lhs, rhs) = ordered_string_scalar_pair(string_value, *value, string_is_left);
            fold_relational_i64(op, lhs, rhs)
        }
        CoreConst::F32(bits) => {
            let string_value = const_to_f64(&string_const)?;
            let scalar_value = f64::from(f32::from_bits(*bits));
            let (lhs, rhs) = ordered_string_scalar_pair(string_value, scalar_value, string_is_left);
            fold_relational_f64(op, lhs, rhs)
        }
        CoreConst::F64(bits) => {
            let string_value = const_to_f64(&string_const)?;
            let scalar_value = f64::from_bits(*bits);
            let (lhs, rhs) = ordered_string_scalar_pair(string_value, scalar_value, string_is_left);
            fold_relational_f64(op, lhs, rhs)
        }
        CoreConst::Date(bits) => {
            let string_value = f64::from_bits(const_to_date_bits(&string_const)?);
            let scalar_value = f64::from_bits(*bits);
            let (lhs, rhs) = ordered_string_scalar_pair(string_value, scalar_value, string_is_left);
            fold_relational_f64(op, lhs, rhs)
        }
        _ => None,
    }
}

fn fold_mixed_string_scalar_relational(
    op: CoreBinOp,
    lhs: &CoreConst,
    rhs: &CoreConst,
) -> Option<CoreConst> {
    match (lhs, rhs) {
        (CoreConst::Str(string), scalar) => fold_string_scalar_relational(op, string, scalar, true),
        (scalar, CoreConst::Str(string)) => {
            fold_string_scalar_relational(op, string, scalar, false)
        }
        _ => None,
    }
}

pub(crate) fn fold_const_binary(
    op: CoreBinOp,
    lhs: &CoreConst,
    rhs: &CoreConst,
    mode: StringCompareMode,
) -> Option<CoreConst> {
    use CoreBinOp::*;
    // `vbNullString` is `""` in every operation; only its storage is null.
    let empty = CoreConst::Str(String::new());
    let lhs = if *lhs == CoreConst::NullStr {
        &empty
    } else {
        lhs
    };
    let rhs = if *rhs == CoreConst::NullStr {
        &empty
    } else {
        rhs
    };
    if matches!(op, Concat) {
        return Some(CoreConst::Str(
            const_to_string(lhs)? + &const_to_string(rhs)?,
        ));
    }
    // `+` on two strings concatenates, as `&` does.
    if let (Add, CoreConst::Str(ls), CoreConst::Str(rs)) = (op, lhs, rhs) {
        return Some(CoreConst::Str(format!("{ls}{rs}")));
    }
    // String relational / `Like`: when both operands are strings, compare them under
    // the module's `Option Compare` (Text → case-insensitive) rather than numerically.
    if let (CoreConst::Str(ls), CoreConst::Str(rs)) = (lhs, rhs)
        && let Some(b) = fold_string_relational(op, ls, rs, mode)
    {
        return Some(CoreConst::Bool(b));
    }
    if let Some(value) = fold_mixed_string_scalar_relational(op, lhs, rhs) {
        return Some(value);
    }
    // Two Boolean operands under a logical operator stay Boolean — VBA's logical
    // vs bitwise distinction is by operand type (`True And True` is Boolean True,
    // not Long -1). Mirrors the binder's non-const `result_type_with`.
    if let (CoreConst::Bool(lb), CoreConst::Bool(rb)) = (lhs, rhs) {
        let logical = match op {
            And => Some(*lb && *rb),
            Or => Some(*lb || *rb),
            Xor => Some(*lb ^ *rb),
            Eqv => Some(*lb == *rb),
            Imp => Some(!*lb || *rb),
            _ => None,
        };
        if let Some(b) = logical {
            return Some(CoreConst::Bool(b));
        }
    }
    let (l, r) = (const_num(lhs)?, const_num(rhs)?);
    let both_int = matches!((&l, &r), (ConstNum::Int(_), ConstNum::Int(_)));
    // Round non-integer operands to Long with banker's rounding (round-half-to-even),
    // matching the runtime `arith::int` conversion the `\`/`Mod`/bitwise ops use — a
    // plain `round()` (half-away-from-zero) folds `4.5 \ 1` to 5 where vm3 gives 4.
    let li = match &l {
        ConstNum::Int(v) => *v,
        ConstNum::Float(v) => v.round_ties_even() as i64,
    };
    let ri = match &r {
        ConstNum::Int(v) => *v,
        ConstNum::Float(v) => v.round_ties_even() as i64,
    };
    let lf = match &l {
        ConstNum::Int(v) => *v as f64,
        ConstNum::Float(v) => *v,
    };
    let rf = match &r {
        ConstNum::Int(v) => *v as f64,
        ConstNum::Float(v) => *v,
    };
    let bool_const = |b: bool| CoreConst::Bool(b);
    Some(match op {
        Add if both_int => int_const(li.checked_add(ri)?),
        Sub if both_int => int_const(li.checked_sub(ri)?),
        Mul if both_int => int_const(li.checked_mul(ri)?),
        // A float result that overflows to Infinity is not a constant (VBA: Overflow).
        Add | Sub | Mul => {
            let v = match op {
                Add => lf + rf,
                Sub => lf - rf,
                _ => lf * rf,
            };
            if v.is_finite() {
                f64_const(v)
            } else {
                return None;
            }
        }
        // Division / exponentiation that is not finite (e.g. `1# / 0#` → ±Inf,
        // an overflowing `Pow`) is not a resolvable constant — drop it rather
        // than fold to Infinity, matching the typed-Double coercion path.
        Div => {
            let q = lf / rf;
            if q.is_finite() {
                f64_const(q)
            } else {
                return None;
            }
        }
        IntDiv => int_const(li.checked_div(ri)?),
        Mod => int_const(li.checked_rem(ri)?),
        Pow => {
            let p = calcvba_runtime::pow::pow(lf, rf);
            if p.is_finite() {
                f64_const(p)
            } else {
                return None;
            }
        }
        And => int_const(li & ri),
        Or => int_const(li | ri),
        Xor => int_const(li ^ ri),
        Eqv => int_const(!(li ^ ri)),
        Imp => int_const(!li | ri),
        Eq if both_int => bool_const(li == ri),
        Ne if both_int => bool_const(li != ri),
        Lt if both_int => bool_const(li < ri),
        Le if both_int => bool_const(li <= ri),
        Gt if both_int => bool_const(li > ri),
        Ge if both_int => bool_const(li >= ri),
        Eq => bool_const(lf == rf),
        Ne => bool_const(lf != rf),
        Lt => bool_const(lf < rf),
        Le => bool_const(lf <= rf),
        Gt => bool_const(lf > rf),
        Ge => bool_const(lf >= rf),
        Concat | Is | Like => return None,
    })
}

/// Fold a relational / `Like` operator on two string operands under `Option Compare`
/// (`Text` → case-insensitive). Returns `None` for non-relational operators.
fn fold_string_relational(
    op: CoreBinOp,
    lhs: &str,
    rhs: &str,
    mode: StringCompareMode,
) -> Option<bool> {
    let norm = |s: &str| match mode {
        StringCompareMode::Text => s.to_lowercase(),
        StringCompareMode::Binary => s.to_string(),
    };
    let (l, r) = (norm(lhs), norm(rhs));
    use CoreBinOp::*;
    Some(match op {
        Eq => l == r,
        Ne => l != r,
        Lt => l < r,
        Le => l <= r,
        Gt => l > r,
        Ge => l >= r,
        Like => like_match(
            &l.chars().collect::<Vec<_>>(),
            &r.chars().collect::<Vec<_>>(),
        )?,
        _ => return None,
    })
}

/// VBA `Like` pattern match: `?` any char, `*` any run, `#` any digit, `[chars]`/`[!chars]`
/// charlists with `a-z` ranges. `[]` matches the empty string and a `]` cannot sit inside a group
/// (Excel, spec-pass `likeEmptyBr`). `None` for a pattern VBA rejects with error 93 (an unclosed
/// `[`, a descending range) or one not folded here (`[!]`), which is then left to the runtime.
/// Case is already normalised by the caller.
fn like_match(s: &[char], p: &[char]) -> Option<bool> {
    let tokens = like_tokens(p)?;
    Some(like_tokens_match(s, &tokens))
}

enum LikeTok {
    Star,
    Any,
    Digit,
    Empty,
    Lit(char),
    Set(bool, Vec<(char, char)>),
}

fn like_tokens(p: &[char]) -> Option<Vec<LikeTok>> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < p.len() {
        out.push(match p[i] {
            '*' => LikeTok::Star,
            '?' => LikeTok::Any,
            '#' => LikeTok::Digit,
            '[' => {
                let close = i + 1 + p[i + 1..].iter().position(|&c| c == ']')?;
                let body = &p[i + 1..close];
                i = close;
                if body.is_empty() {
                    LikeTok::Empty
                } else {
                    let (negate, rest) = match body.split_first() {
                        Some((&'!', rest)) => (true, rest),
                        _ => (false, body),
                    };
                    if rest.is_empty() {
                        return None;
                    }
                    let mut ranges = Vec::new();
                    let mut k = 0;
                    while k < rest.len() {
                        if k + 2 < rest.len() && rest[k + 1] == '-' {
                            if rest[k] > rest[k + 2] {
                                return None;
                            }
                            ranges.push((rest[k], rest[k + 2]));
                            k += 3;
                        } else {
                            ranges.push((rest[k], rest[k]));
                            k += 1;
                        }
                    }
                    LikeTok::Set(negate, ranges)
                }
            }
            c => LikeTok::Lit(c),
        });
        i += 1;
    }
    Some(out)
}

fn like_tokens_match(s: &[char], p: &[LikeTok]) -> bool {
    let Some((first, rest)) = p.split_first() else {
        return s.is_empty();
    };
    let one = |ok: bool| ok && like_tokens_match(&s[1..], rest);
    match first {
        LikeTok::Star => (0..=s.len()).any(|i| like_tokens_match(&s[i..], rest)),
        LikeTok::Empty => like_tokens_match(s, rest),
        _ if s.is_empty() => false,
        LikeTok::Any => one(true),
        LikeTok::Digit => one(s[0].is_ascii_digit()),
        LikeTok::Lit(c) => one(s[0] == *c),
        LikeTok::Set(negate, ranges) => {
            one(ranges.iter().any(|&(lo, hi)| lo <= s[0] && s[0] <= hi) != *negate)
        }
    }
}

pub(crate) fn core_binop(kind: SyntaxKind) -> Option<CoreBinOp> {
    Some(match kind {
        SyntaxKind::Plus => CoreBinOp::Add,
        SyntaxKind::Minus => CoreBinOp::Sub,
        SyntaxKind::Star => CoreBinOp::Mul,
        SyntaxKind::Slash => CoreBinOp::Div,
        SyntaxKind::Backslash => CoreBinOp::IntDiv,
        SyntaxKind::Caret => CoreBinOp::Pow,
        SyntaxKind::Ampersand => CoreBinOp::Concat,
        SyntaxKind::Eq => CoreBinOp::Eq,
        SyntaxKind::LtGt => CoreBinOp::Ne,
        SyntaxKind::Lt => CoreBinOp::Lt,
        SyntaxKind::LtEq => CoreBinOp::Le,
        SyntaxKind::Gt => CoreBinOp::Gt,
        SyntaxKind::GtEq => CoreBinOp::Ge,
        SyntaxKind::KwMod => CoreBinOp::Mod,
        SyntaxKind::KwAnd => CoreBinOp::And,
        SyntaxKind::KwOr => CoreBinOp::Or,
        SyntaxKind::KwXor => CoreBinOp::Xor,
        SyntaxKind::KwEqv => CoreBinOp::Eqv,
        SyntaxKind::KwImp => CoreBinOp::Imp,
        SyntaxKind::KwIs => CoreBinOp::Is,
        SyntaxKind::KwLike => CoreBinOp::Like,
        _ => return None,
    })
}

/// Compatibility path for date-literal parsing. The canonical implementation now
/// lives in `calcvba-runtime` so compile-time constants and VM Date coercion share
/// the same deterministic parser.
pub mod date {
    pub use calcvba_runtime::date::{parse_date_literal_serial_bits, parse_date_text_serial_bits};
}

#[cfg(test)]
mod tests {
    use super::*;

    fn i32c(n: i32) -> CoreConst {
        CoreConst::I32(n)
    }
    fn f64c(v: f64) -> CoreConst {
        CoreConst::F64(v.to_bits())
    }
    fn boolc(b: bool) -> CoreConst {
        CoreConst::Bool(b)
    }
    fn fold(op: CoreBinOp, l: CoreConst, r: CoreConst) -> Option<CoreConst> {
        fold_const_binary(op, &l, &r, StringCompareMode::Binary)
    }

    #[test]
    fn intdiv_mod_use_bankers_rounding_on_float_operands() {
        // round_ties_even (matching the runtime): 4.5 -> 4, 2.5 -> 2, not 5 / 3.
        assert_eq!(fold(CoreBinOp::IntDiv, f64c(4.5), i32c(1)), Some(i32c(4)));
        assert_eq!(fold(CoreBinOp::IntDiv, f64c(2.5), i32c(1)), Some(i32c(2)));
        assert_eq!(fold(CoreBinOp::Mod, f64c(4.5), i32c(2)), Some(i32c(0)));
    }

    #[test]
    fn logical_ops_on_two_booleans_stay_boolean() {
        assert_eq!(
            fold(CoreBinOp::And, boolc(true), boolc(true)),
            Some(boolc(true))
        );
        assert_eq!(
            fold(CoreBinOp::And, boolc(true), boolc(false)),
            Some(boolc(false))
        );
        assert_eq!(
            fold(CoreBinOp::Or, boolc(false), boolc(true)),
            Some(boolc(true))
        );
        assert_eq!(
            fold(CoreBinOp::Xor, boolc(true), boolc(true)),
            Some(boolc(false))
        );
        assert_eq!(
            fold(CoreBinOp::Imp, boolc(true), boolc(false)),
            Some(boolc(false))
        );
        // A bitwise op on non-Boolean operands is still an integer (Long).
        assert_eq!(fold(CoreBinOp::And, i32c(6), i32c(3)), Some(i32c(2)));
    }

    #[test]
    fn division_by_zero_is_unresolvable_not_infinity() {
        assert_eq!(fold(CoreBinOp::Div, f64c(1.0), f64c(0.0)), None);
        assert_eq!(fold(CoreBinOp::Div, f64c(-1.0), f64c(0.0)), None);
        // A finite division still folds.
        assert_eq!(fold(CoreBinOp::Div, f64c(6.0), f64c(2.0)), Some(f64c(3.0)));
    }

    #[test]
    fn empty_coerces_to_zero_for_numeric_comparison() {
        // `Empty = 0` is True — undefined `#If` constants fold to Empty.
        assert_eq!(
            fold(CoreBinOp::Eq, CoreConst::Empty, i32c(0)),
            Some(boolc(true))
        );
        assert_eq!(
            fold(CoreBinOp::Ne, CoreConst::Empty, i32c(0)),
            Some(boolc(false))
        );
        assert_eq!(
            fold(CoreBinOp::Gt, i32c(5), CoreConst::Empty),
            Some(boolc(true))
        );
    }
}
