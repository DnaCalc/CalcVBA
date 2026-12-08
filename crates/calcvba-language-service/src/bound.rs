//! Names as the compiler binds them.
//!
//! Each project's analysis holds the binder's error-tolerant semantic model
//! (`calcvba_bind::analyze_program`): every name the binder bound, linked to
//! the symbol it binds to, and every symbol with its declaration. A symbol is
//! identified by its [`SymbolKey`], its folded declaration path, which is the
//! same in every analysis of the same declarations: in later snapshots, and
//! in the analysis of each project that references the declaring one.
//! Navigation, references, hover, rename, symbols and classification all
//! answer from these models, so they see exactly what the compiler binds.

use calcvba_bind::{SemanticSymbol, SemanticSymbolKind, SourceLocation, SymbolKey};
use calcvba_symbol::manifest::ModuleKind;
use calcvba_symbol::model::{SymbolKind, fold_identifier};

use crate::navigate::{Location, NameKind};
use crate::text::TextRange;
use crate::workspace::{ModuleId, ProjectId, Solution};

/// A name at a position and the symbol it binds to.
pub(crate) struct Bound {
    /// The name's text range.
    pub(crate) range: TextRange,
    pub(crate) symbol: SemanticSymbol,
}

impl Solution {
    /// The name at `offset` of `module` and the symbol it binds to: a bound
    /// use, or a declaration. A caret at either end of a name is on it; one
    /// between two names is on the one it starts.
    pub(crate) fn bound_at(&self, module: ModuleId, offset: u32) -> Option<Bound> {
        let project = self.module_project(module)?;
        let analysis = self.analysis(project);
        let scanned = analysis.scanned_name(module)?.to_string();
        let model = analysis.semantic(self);
        let project_name = self.project_name(project);
        let on = |location: &SourceLocation| {
            location.project.eq_ignore_ascii_case(project_name)
                && location.module.eq_ignore_ascii_case(&scanned)
                && location.span.start <= offset
                && offset <= location.span.end
                && location.span.start < location.span.end
        };
        let mut found: Option<(TextRange, &SymbolKey)> = None;
        let candidates = model
            .references
            .iter()
            .map(|r| (&r.location, &r.symbol))
            .chain(model.symbols.iter().filter_map(|s| {
                (s.kind != SemanticSymbolKind::ImplicitVariable)
                    .then_some(())
                    .and(s.declaration.as_ref())
                    .map(|d| (d, &s.key))
            }));
        for (location, key) in candidates {
            if on(location) {
                let range = TextRange::new(location.span.start, location.span.end);
                if found.is_none() || range.start == offset {
                    found = Some((range, key));
                }
            }
        }
        let (range, key) = found?;
        Some(Bound {
            range,
            symbol: model.symbol(key)?.clone(),
        })
    }

    /// The symbol whose key is spelled `key`, from the first project's
    /// analysis that has it.
    pub(crate) fn bound_symbol(&self, key: &str) -> Option<(ProjectId, SemanticSymbol)> {
        self.projects().into_iter().find_map(|project| {
            let analysis = self.analysis(project);
            let symbol = analysis
                .semantic(self)
                .symbols
                .iter()
                .find(|s| s.key.as_str() == key)?
                .clone();
            Some((project, symbol))
        })
    }

    /// Every bound use of the symbol `key` in the workspace (not its
    /// declaration), in module and text order. Each project's own modules
    /// answer from that project's analysis.
    pub(crate) fn bound_references(&self, key: &SymbolKey) -> Vec<Location> {
        let mut out = Vec::new();
        for project in self.projects() {
            let analysis = self.analysis(project);
            for reference in analysis.semantic(self).references_to(key) {
                // A referenced project's bodies are bound by its own analysis.
                if reference
                    .location
                    .project
                    .eq_ignore_ascii_case(self.project_name(project))
                    && let Some(location) = self.location_of(&reference.location)
                {
                    out.push(location);
                }
            }
        }
        if let Some((_, symbol)) = self.bound_symbol(key.as_str())
            && symbol.kind == SemanticSymbolKind::Declared(SymbolKind::Parameter)
        {
            out.extend(self.named_argument_uses(key));
        }
        out.sort();
        out.dedup();
        out
    }

    /// The `name` of each `name:=` argument passed for the parameter `key`.
    ///
    /// Interim, until the binder links named arguments to their parameters
    /// (bnd1, dc-jz14k.8): an argument list's callee is the name just before
    /// it, and the argument names the parameter when that name binds to the
    /// procedure the parameter is declared under.
    fn named_argument_uses(&self, key: &SymbolKey) -> Vec<Location> {
        let Some((procedure, parameter)) = key.as_str().rsplit_once('.') else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for project in self.projects() {
            let analysis = self.analysis(project);
            let model = analysis.semantic(self);
            for module in self.modules(project) {
                let (Some(parse), Some(scanned)) =
                    (self.module_parse(module), analysis.scanned_name(module))
                else {
                    continue;
                };
                let mut names: Vec<calcvba_syntax::SyntaxToken<'_>> = Vec::new();
                let mut lists = Vec::new();
                collect_arg_lists(parse.parse.syntax(), &mut names, &mut lists);
                for (callee, list) in lists {
                    let binds_procedure = model.references.iter().any(|r| {
                        r.location.module.eq_ignore_ascii_case(scanned)
                            && r.location
                                .project
                                .eq_ignore_ascii_case(self.project_name(project))
                            && r.location.span.start == callee
                            && r.symbol.as_str() == procedure
                    });
                    if !binds_procedure {
                        continue;
                    }
                    for item in list.arg_items() {
                        if let calcvba_syntax::red::ArgItem::Named { name, .. } = item
                            && fold_identifier(crate::syntax::name_text(&name)) == parameter
                        {
                            out.push(Location {
                                module,
                                range: crate::syntax::token_range(name),
                            });
                        }
                    }
                }
            }
        }
        out
    }

    /// Where `symbol` is declared: its declared
    /// name, or for a module the empty range at its start. `None` for a
    /// library member.
    pub(crate) fn bound_declaration(&self, symbol: &SemanticSymbol) -> Option<Location> {
        if let Some(declaration) = &symbol.declaration {
            return self.location_of(declaration);
        }
        match symbol.kind {
            SemanticSymbolKind::Declared(SymbolKind::Module | SymbolKind::Class) => {
                let mut path = symbol.key.as_str().split('.');
                let owner = self.project_by_name(path.next()?)?;
                let name = path.next()?;
                if path.next().is_some() {
                    return None;
                }
                let module = self
                    .modules(owner)
                    .into_iter()
                    .find(|m| self.scanned_module_name(*m).eq_ignore_ascii_case(name))?;
                Some(Location {
                    module,
                    range: TextRange::new(0, 0),
                })
            }
            _ => None,
        }
    }

    /// What kind of thing `symbol` is, as the language service names kinds.
    pub(crate) fn bound_kind(&self, symbol: &SemanticSymbol) -> NameKind {
        match symbol.kind {
            SemanticSymbolKind::Declared(kind) => match kind {
                SymbolKind::Project => NameKind::Project,
                SymbolKind::Module => {
                    let is_class = self
                        .bound_declaration(symbol)
                        .and_then(|l| self.module_kind(l.module))
                        .is_some_and(|k| k != ModuleKind::Procedural);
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
                SymbolKind::PredeclaredObject => NameKind::LibraryObject,
                SymbolKind::LibraryProc
                | SymbolKind::StructuralIntrinsic
                | SymbolKind::ComMember => {
                    if symbol.declaration.is_some() {
                        NameKind::Declare
                    } else {
                        NameKind::LibraryFunction
                    }
                }
            },
            SemanticSymbolKind::Project => NameKind::Project,
            SemanticSymbolKind::ImplicitVariable => NameKind::Variable,
            SemanticSymbolKind::Label => NameKind::Label,
            SemanticSymbolKind::UdtField => NameKind::Field,
            SemanticSymbolKind::External | SemanticSymbolKind::LateBound => {
                NameKind::LibraryFunction
            }
        }
    }

    /// The workspace place of a model location.
    pub(crate) fn location_of(&self, location: &SourceLocation) -> Option<Location> {
        let project = self.project_by_name(&location.project)?;
        let module = self.modules(project).into_iter().find(|m| {
            self.scanned_module_name(*m)
                .eq_ignore_ascii_case(&location.module)
        })?;
        Some(Location {
            module,
            range: TextRange::new(location.span.start, location.span.end),
        })
    }

    /// The name the compiler gives `module`: its `VB_Name`.
    pub(crate) fn scanned_module_name(&self, module: ModuleId) -> String {
        self.module_project(module)
            .and_then(|project| {
                self.analysis(project)
                    .scanned_name(module)
                    .map(str::to_string)
            })
            .or_else(|| self.module_name(module).map(str::to_string))
            .unwrap_or_default()
    }
}

/// A symbol id: the kind as the protocol spells it, and the binder's key.
pub(crate) fn symbol_id(kind: NameKind, key: &SymbolKey) -> String {
    format!("{}:{}", kind.as_str(), key.as_str())
}

/// The key a symbol id names: the text after the kind, folded. The kind is
/// optional and not checked, so an id still finds its symbol after an edit
/// changes the kind (a `Sub` made a `Function`).
pub(crate) fn key_of_id(id: &str) -> String {
    let qualified = match id.split_once(':') {
        Some((kind, rest)) if NameKind::parse(kind).is_some() => rest,
        _ => id,
    };
    fold_identifier(qualified)
}

/// Each `ArgList` under `node` with the offset of the name token just
/// before it (its callee). `names` holds the name tokens met so far.
fn collect_arg_lists<'a>(
    node: calcvba_syntax::SyntaxNode<'a>,
    names: &mut Vec<calcvba_syntax::SyntaxToken<'a>>,
    out: &mut Vec<(u32, calcvba_syntax::SyntaxNode<'a>)>,
) {
    use calcvba_syntax::{SyntaxElement, SyntaxKind};
    for child in node.children() {
        match child {
            SyntaxElement::Token(token) => {
                if matches!(token.kind, SyntaxKind::Ident | SyntaxKind::BracketedIdent) {
                    names.push(token);
                }
            }
            SyntaxElement::Node(child) => {
                if child.kind() == SyntaxKind::ArgList
                    && let Some(callee) = names.last()
                {
                    out.push((callee.offset, child));
                }
                collect_arg_lists(child, names, out);
            }
        }
    }
}
