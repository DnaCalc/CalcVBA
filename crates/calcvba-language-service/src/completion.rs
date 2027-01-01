//! Completion: the names that can be written at a position.
//!
//! After `receiver.` the members of the receiver's type; after `As` or `New`
//! the types; elsewhere every name visible from the scope. Candidates come
//! from the compiler's symbol table, the VBA library catalogue and the
//! referenced type libraries, and each is kept only when the compiler's own
//! resolution, from that scope, finds that very declaration: visibility and
//! shadowing are the compiler's.

use std::collections::BTreeMap;

use calcvba_symbol::ResolutionContext;
use calcvba_symbol::catalog::{ALL_INTRINSICS, intrinsic_entry};
use calcvba_symbol::model::{
    ScopeId, ScopeKind, SymbolId, SymbolKind, Visibility, fold_identifier,
};
use calcvba_symbol::signature::VarTypeRef;
use calcvba_syntax::SyntaxNode;

use crate::bound::symbol_id;
use crate::libraries::{Libraries, library_references};
use crate::resolve::{
    ModuleView, NameKind, Receiver, Resolved, Resolver, Target, VBA_LIBRARY_MEMBERS,
    app_object_type,
};
use crate::workspace::{ModuleId, ProjectId, Solution};
use calcvba_bind::SymbolKey;

/// One completion candidate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompletionItem {
    pub label: String,
    pub kind: NameKind,
    /// The id navigation gives what the item names (`symbol_by_id`,
    /// `symbol_at`), when the binder's model has one for it.
    pub symbol_id: Option<String>,
}

/// What the text before the caret asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Request {
    /// Members of the expression before the `.` (empty inside `With`).
    Member(String),
    /// A type after `As` or `New`.
    Type,
    /// Any name in scope.
    Scope,
}

impl Solution {
    /// The names that can be written at `offset`, sorted case-insensitively.
    /// Nothing inside a string or a comment.
    pub fn completions(&self, module: ModuleId, offset: u32) -> Vec<CompletionItem> {
        self.completions_from(module, offset, None)
    }

    /// [`Self::completions`], and where any name in scope is asked for, after
    /// those the names of the referenced libraries and of the members of
    /// their application objects (`Excel`, `Range`), sorted too. `libraries`
    /// says which members are hidden: they are left out until it has read the
    /// library.
    pub fn completions_with_libraries(
        &self,
        module: ModuleId,
        offset: u32,
        libraries: &Libraries,
    ) -> Vec<CompletionItem> {
        self.completions_from(module, offset, Some(libraries))
    }

    fn completions_from(
        &self,
        module: ModuleId,
        offset: u32,
        libraries: Option<&Libraries>,
    ) -> Vec<CompletionItem> {
        let Some(text) = self.module_text(module) else {
            return Vec::new();
        };
        let Some(request) = request_at(text, offset as usize) else {
            return Vec::new();
        };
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
        let path = path_at(view.root, offset);
        let mut items = BTreeMap::new();
        let mut from_libraries = BTreeMap::new();
        match request {
            Request::Member(receiver) => {
                member_items(&resolver, &view, &path, &receiver, &mut items)
            }
            Request::Type => type_items(&resolver, &mut items),
            Request::Scope => {
                scope_items(&resolver, &view, &path, &mut items);
                if let Some(libraries) = libraries {
                    let scope = resolver.scope_of(&view, &path);
                    from_libraries = library_items(&resolver, scope, libraries, &items);
                }
            }
        }
        items
            .into_values()
            .chain(from_libraries.into_values())
            .collect()
    }
}

impl Solution {
    /// The members of the type named `type_name` as `project` sees it: a
    /// class's public members, a `Type`'s fields, an `Enum`'s members, a
    /// standard module's public members, or the members of a VBA library
    /// object or a referenced type library's interface, sorted
    /// case-insensitively. Empty for a built-in type; `None` for a name that
    /// is not a type.
    pub fn type_members(&self, project: ProjectId, type_name: &str) -> Option<Vec<CompletionItem>> {
        const BUILTIN: &[&str] = &[
            "Boolean", "Byte", "Currency", "Date", "Decimal", "Double", "Integer", "Long",
            "LongLong", "LongPtr", "Object", "Single", "String", "Variant",
        ];
        if BUILTIN.iter().any(|b| b.eq_ignore_ascii_case(type_name)) {
            return Some(Vec::new());
        }
        let analysis = self.analysis(project);
        let resolver = Resolver::new(self, &analysis)?;
        let env = resolver.env;
        let scope = resolver
            .views()
            .into_iter()
            .find(|v| self.module_project(v.module) == Some(project))?
            .scope;
        let folded = fold_identifier(type_name);
        let enum_symbol = env.symbols.symbols().iter().find(|s| {
            s.kind == SymbolKind::Enum
                && env.symbols.name(s.name).is_some_and(|n| n.folded == folded)
        });
        let module = resolver
            .views()
            .into_iter()
            .find(|v| v.name.eq_ignore_ascii_case(type_name));
        let receiver = if let Some(symbol) = enum_symbol {
            Receiver::Enum(symbol.id)
        } else if let Some(module) = module.filter(|m| !m.is_class) {
            Receiver::Module(module.name.to_string())
        } else if module.is_some()
            || env.is_udt(type_name)
            || env
                .member_names(&VarTypeRef::Object(type_name.to_string()))
                .is_some()
            || crate::resolve::vba_library_spelling(type_name).is_some()
        {
            Receiver::Value(VarTypeRef::Object(type_name.to_string()))
        } else {
            return None;
        };
        let mut items = BTreeMap::new();
        receiver_items(&resolver, None, scope, &receiver, &mut items);
        Some(items.into_values().collect())
    }
}

/// Decide the request from the text of the line before `offset`.
fn request_at(text: &str, offset: usize) -> Option<Request> {
    // An offset past the text or inside a character is stale: nothing.
    if !text.is_char_boundary(offset) {
        return None;
    }
    let line_start = calcvba_syntax::lines::line_start(text.as_bytes(), offset);
    let line = &text[line_start..offset];
    // A string or a comment.
    let mut in_string = false;
    for ch in line.chars() {
        match ch {
            '"' => in_string = !in_string,
            '\'' if !in_string => return None,
            _ => {}
        }
    }
    if in_string {
        return None;
    }
    let word_start = line
        .char_indices()
        .rev()
        .take_while(|(_, c)| c.is_alphanumeric() || *c == '_')
        .last()
        .map_or(line.len(), |(i, _)| i);
    let before = &line[..word_start];
    if let Some(receiver) = before
        .strip_suffix('.')
        .or_else(|| before.strip_suffix('!'))
    {
        return Some(Request::Member(receiver_text(receiver)));
    }
    let lower = before.trim_end().to_ascii_lowercase();
    let ends_with_word = |word: &str| {
        lower.ends_with(word)
            && lower[..lower.len() - word.len()]
                .chars()
                .last()
                .is_none_or(|c| !(c.is_alphanumeric() || c == '_'))
            && before.len() > before.trim_end().len()
    };
    if ends_with_word("as") || ends_with_word("new") {
        return Some(Request::Type);
    }
    Some(Request::Scope)
}

/// The expression ending at the end of `before`: names, dots and balanced
/// parentheses back to the first space or operator outside parentheses.
pub(crate) fn receiver_text(before: &str) -> String {
    let mut depth = 0usize;
    let mut start = before.len();
    for (i, ch) in before.char_indices().rev() {
        match ch {
            ')' => depth += 1,
            '(' if depth > 0 => depth -= 1,
            '(' => break,
            _ if depth > 0 => {}
            c if c.is_alphanumeric() || matches!(c, '_' | '.' | '!' | '[' | ']') => {}
            _ => break,
        }
        start = i;
    }
    before[start..].to_string()
}

/// The nodes from `root` down to the innermost one holding `offset`.
pub(crate) fn path_at(root: SyntaxNode<'_>, offset: u32) -> Vec<SyntaxNode<'_>> {
    let mut path = vec![root];
    let mut current = root;
    while let Some(child) = current.child_nodes().into_iter().find(|child| {
        let (start, end) = child.text_range();
        start <= offset && offset < end
    }) {
        path.push(child);
        current = child;
    }
    path
}

fn add(
    items: &mut BTreeMap<String, CompletionItem>,
    label: &str,
    kind: NameKind,
    symbol_id: Option<String>,
) {
    items
        .entry(fold_identifier(label))
        .or_insert_with(|| CompletionItem {
            label: label.to_string(),
            kind,
            symbol_id,
        });
}

/// The id of what `resolved` names: a module's own id, a library member's
/// key, or a source symbol's key when a project's model has it.
fn resolved_id(resolver: &Resolver<'_>, resolved: &Resolved) -> Option<String> {
    if let Target::Site { module, range } = resolved.target
        && range.is_empty()
    {
        return resolver.ws.module_symbol(module).map(|s| s.id);
    }
    let key = resolved.key.as_ref()?;
    let library = matches!(resolved.target, Target::External(_));
    key_id(resolver, resolved.kind, key, library)
}

/// `key` as a symbol id of `kind`, when it names a library member or a
/// symbol of a project's model.
fn key_id(
    resolver: &Resolver<'_>,
    kind: NameKind,
    key: &SymbolKey,
    library: bool,
) -> Option<String> {
    (library || resolver.ws.has_bound_symbol(resolver.analysis.project, key))
        .then(|| symbol_id(kind, key))
}

fn symbol_label(resolver: &Resolver<'_>, symbol: SymbolId) -> Option<String> {
    let symbol = resolver.env.symbols.symbol(symbol)?;
    Some(
        resolver
            .env
            .symbols
            .name(symbol.name)?
            .first_spelling
            .clone(),
    )
}

/// Every name visible from the scope at `path`.
fn scope_items(
    resolver: &Resolver<'_>,
    view: &ModuleView<'_>,
    path: &[SyntaxNode<'_>],
    items: &mut BTreeMap<String, CompletionItem>,
) {
    let scope = resolver.scope_of(view, path);
    let context = ResolutionContext::at(scope);
    let env = resolver.env;
    // Source declarations: kept when the compiler resolves the name to them.
    for symbol in env.symbols.symbols() {
        if matches!(symbol.kind, SymbolKind::Project) {
            continue;
        }
        let Some(name) = env.symbols.name(symbol.name) else {
            continue;
        };
        let visible = env
            .resolve(&context, &name.first_spelling)
            .is_some_and(|binding| binding.symbol == Some(symbol.id));
        if visible {
            let kind = resolver.kind_of(symbol.id);
            let key = SymbolKey::of_symbol(env, symbol.id);
            let id = key_id(resolver, kind, &key, false);
            add(items, &name.first_spelling, kind, id);
        }
    }
    // Modules and classes of this and referenced projects.
    for other in resolver.views() {
        add(
            items,
            other.name,
            if other.is_class {
                NameKind::Class
            } else {
                NameKind::Module
            },
            resolver.ws.module_symbol(other.module).map(|s| s.id),
        );
    }
    // Library functions, objects and constants the compiler resolves by name.
    for name in library_names() {
        if items.contains_key(&fold_identifier(name)) {
            continue;
        }
        if let Some(binding) = env.resolve(&context, name)
            && binding.symbol.is_none()
        {
            let kind = library_kind(&binding.route);
            let id = SymbolKey::of_binding(env, &binding, name)
                .and_then(|key| key_id(resolver, kind, &key, true));
            add(items, name, kind, id);
        }
    }
    // Implicit locals already used in this procedure.
    if let Some(decl) = path
        .iter()
        .rev()
        .find(|n| crate::resolve::is_proc_decl(n.kind()))
    {
        crate::resolve::walk_with_path(*decl, &mut Vec::new(), &mut |token, token_path| {
            if crate::resolve::is_name(token)
                && token_path
                    .last()
                    .is_some_and(|n| n.kind() == calcvba_syntax::SyntaxKind::IdentExpr)
            {
                let name = crate::syntax::name_text(&token);
                if !items.contains_key(&fold_identifier(name))
                    && env.resolve(&context, name).is_none()
                {
                    // The model's implicit variable, from its use here.
                    let id = resolver
                        .ws
                        .bound_at(view.module, crate::syntax::token_range(token).start)
                        .map(|bound| resolver.ws.symbol_of(bound.project, &bound.symbol).id);
                    add(items, name, NameKind::Variable, id);
                }
            }
        });
    }
}

/// The names of the referenced libraries and of the members of their
/// application objects, without the names in `own`.
fn library_items(
    resolver: &Resolver<'_>,
    scope: ScopeId,
    libraries: &Libraries,
    own: &BTreeMap<String, CompletionItem>,
) -> BTreeMap<String, CompletionItem> {
    let env = resolver.env;
    let context = ResolutionContext::at(scope);
    let mut items = BTreeMap::new();
    for reference in library_references(&resolver.analysis.manifest) {
        let missing = env
            .unavailable_type_libraries()
            .iter()
            .any(|name| name.eq_ignore_ascii_case(&reference.name));
        if missing {
            continue;
        }
        if !own.contains_key(&fold_identifier(&reference.name))
            && !env.is_project_name(&reference.name)
        {
            add(&mut items, &reference.name, NameKind::Library, None);
        }
        for name in libraries
            .app_names(&reference, resolver.ws.typelibs())
            .iter()
        {
            // Kept only when the compiler takes the name for this member.
            if !own.contains_key(&fold_identifier(name))
                && let Some(binding) = env.resolve(&context, name)
                && app_object_type(&binding).is_some()
            {
                let kind = library_kind(&binding.route);
                let id = SymbolKey::of_binding(env, &binding, name)
                    .and_then(|key| key_id(resolver, kind, &key, true));
                add(&mut items, name, kind, id);
            }
        }
    }
    items
}

/// The members of the receiver written before the caret.
fn member_items(
    resolver: &Resolver<'_>,
    view: &ModuleView<'_>,
    path: &[SyntaxNode<'_>],
    receiver_text: &str,
    items: &mut BTreeMap<String, CompletionItem>,
) {
    let scope = resolver.scope_of(view, path);
    let receiver = if receiver_text.is_empty() {
        resolver.with_receiver(view, path)
    } else {
        let parse = calcvba_syntax::parse_expression(receiver_text);
        let Some(expr) = parse
            .syntax()
            .child_nodes()
            .into_iter()
            .find(|n| n.kind().is_expr())
        else {
            return;
        };
        resolver.receiver_of(view, expr, path)
    };
    let Some(receiver) = receiver else {
        return;
    };
    receiver_items(resolver, Some(view.scope), scope, &receiver, items);
}

/// The members `receiver` offers, resolved from `scope`; `own_module` is the
/// scope of the module the request is in (its private members are offered).
pub(crate) fn receiver_items(
    resolver: &Resolver<'_>,
    own_module: Option<calcvba_symbol::model::ScopeId>,
    scope: calcvba_symbol::model::ScopeId,
    receiver: &Receiver,
    items: &mut BTreeMap<String, CompletionItem>,
) {
    let env = resolver.env;
    let mut candidates: Vec<String> = Vec::new();
    match receiver {
        Receiver::Module(module) => {
            if let Some(module_scope) = env.module_scope(module) {
                for id in env
                    .symbols
                    .symbols_in_scope(module_scope)
                    .unwrap_or_default()
                {
                    // A private member is reachable only from its own module.
                    let private = env
                        .symbols
                        .symbol(id)
                        .is_some_and(|s| s.visibility == Some(Visibility::Private));
                    if !private || Some(module_scope) == own_module {
                        candidates.extend(symbol_label(resolver, id));
                    }
                }
            }
        }
        Receiver::Enum(symbol) => {
            if let Some(owner) = env.symbols.symbol(*symbol) {
                for id in env
                    .symbols
                    .symbols_in_scope(owner.scope)
                    .unwrap_or_default()
                {
                    if env
                        .symbols
                        .symbol(id)
                        .is_some_and(|s| s.kind == SymbolKind::EnumMember)
                    {
                        candidates.extend(symbol_label(resolver, id));
                    }
                }
            }
        }
        Receiver::Project(_) => {
            for other in resolver.views() {
                candidates.push(other.name.to_string());
            }
            for symbol in env.symbols.symbols() {
                if is_module_level_member(resolver, symbol.scope) {
                    candidates.extend(symbol_label(resolver, symbol.id));
                }
            }
        }
        Receiver::Value(VarTypeRef::Udt(name)) | Receiver::Value(VarTypeRef::Object(name))
            if env.is_udt(name) =>
        {
            if let Some(fields) = env.udt_field_list(name) {
                for (field, _) in fields {
                    candidates.push(udt_field_label(resolver, name, field));
                }
            }
        }
        Receiver::Value(VarTypeRef::Object(name)) => {
            if let Some(module_scope) = env.module_scope(name) {
                for id in env
                    .symbols
                    .symbols_in_scope(module_scope)
                    .unwrap_or_default()
                {
                    candidates.extend(symbol_label(resolver, id));
                }
            }
            // Members of a referenced type library's interface.
            if let Some(names) = env.member_names(&VarTypeRef::Object(name.clone())) {
                candidates.extend(names.into_iter().filter(|n| !n.starts_with('_')));
            }
            // The VBA library's objects (Collection, Err, Debug, RegExp and its
            // matches): candidates kept only when the compiler resolves them.
            candidates.extend(VBA_LIBRARY_MEMBERS.iter().map(|n| n.to_string()));
        }
        Receiver::Library(_) | Receiver::Value(_) => {}
    }
    for name in candidates {
        if let Some(resolved) = resolver.resolve_member(scope, receiver, &name)
            && member_is_reachable(&resolved, receiver)
        {
            let id = resolved_id(resolver, &resolved);
            add(items, &name, resolved.kind, id);
        }
    }
}

/// Whether a member resolved on a receiver is one the receiver offers, not a
/// private member reached through the receiver's module.
fn member_is_reachable(resolved: &Resolved, _receiver: &Receiver) -> bool {
    !matches!(
        resolved.kind,
        NameKind::Variable | NameKind::Parameter | NameKind::Label
    ) || matches!(resolved.target, Target::External(_))
}

fn is_module_level_member(resolver: &Resolver<'_>, scope: calcvba_symbol::model::ScopeId) -> bool {
    resolver
        .env
        .symbols
        .scope(scope)
        .is_ok_and(|s| s.kind == ScopeKind::Module)
}

/// The spelling of a UDT field as declared in its `Type` block.
fn udt_field_label(resolver: &Resolver<'_>, type_name: &str, folded_field: &str) -> String {
    let display = resolver
        .env
        .udt_display_name(type_name)
        .unwrap_or(type_name);
    let short = display.rsplit('.').next().unwrap_or(display);
    for view in resolver.views() {
        for block in view.root.children_of(calcvba_syntax::SyntaxKind::TypeBlock) {
            let named = block.child_tokens().into_iter().any(|t| {
                t.kind == calcvba_syntax::SyntaxKind::Ident && t.text.eq_ignore_ascii_case(short)
            });
            if !named {
                continue;
            }
            for field in block.type_fields() {
                if let Some(token) = field.declarator_name()
                    && fold_identifier(crate::syntax::name_text(&token)) == folded_field
                {
                    return crate::syntax::name_text(&token).to_string();
                }
            }
        }
    }
    folded_field.to_string()
}

/// Types for `As` and `New`: the built-in types, the project's classes,
/// Types and Enums, and the library classes.
fn type_items(resolver: &Resolver<'_>, items: &mut BTreeMap<String, CompletionItem>) {
    for builtin in [
        "Boolean", "Byte", "Currency", "Date", "Double", "Integer", "Long", "LongLong", "LongPtr",
        "Object", "Single", "String", "Variant",
    ] {
        add(items, builtin, NameKind::Type, None);
    }
    for view in resolver.views() {
        if view.is_class {
            let id = resolver.ws.module_symbol(view.module).map(|s| s.id);
            add(items, view.name, NameKind::Class, id);
        }
    }
    for symbol in resolver.env.symbols.symbols() {
        if matches!(symbol.kind, SymbolKind::Type | SymbolKind::Enum)
            && let Some(label) = symbol_label(resolver, symbol.id)
        {
            let kind = resolver.kind_of(symbol.id);
            let key = SymbolKey::of_symbol(resolver.env, symbol.id);
            add(items, &label, kind, key_id(resolver, kind, &key, false));
        }
    }
    add(items, "Collection", NameKind::LibraryObject, None);
}

/// The names of the VBA library's functions and predeclared objects.
fn library_names() -> Vec<&'static str> {
    let mut names: Vec<&'static str> = ALL_INTRINSICS
        .iter()
        .flat_map(|id| intrinsic_entry(*id).names.iter().copied())
        .collect();
    names.extend(["Debug", "Err"]);
    names
}

fn library_kind(route: &calcvba_symbol::DispatchRoute) -> NameKind {
    use calcvba_symbol::DispatchRoute;
    match route {
        DispatchRoute::ConstValue(_) | DispatchRoute::Value => NameKind::LibraryConst,
        DispatchRoute::PredeclaredObject(_) => NameKind::LibraryObject,
        _ => NameKind::LibraryFunction,
    }
}
