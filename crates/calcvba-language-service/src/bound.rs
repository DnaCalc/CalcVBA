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

use std::sync::Arc;

use calcvba_bind::{SemanticModel, SemanticSymbol, SemanticSymbolKind, SourceLocation, SymbolKey};
use calcvba_symbol::manifest::ModuleKind;
use calcvba_symbol::model::{SymbolKind, fold_identifier};

use crate::navigate::{Location, NameKind};
use crate::text::TextRange;
use crate::workspace::{ModuleId, ProjectId, Solution};

/// A name at a position and the symbol it binds to.
pub(crate) struct Bound {
    /// The project whose code the name is in, which gives the symbol's key its meaning.
    pub(crate) project: ProjectId,
    /// The name's text range.
    pub(crate) range: TextRange,
    pub(crate) symbol: SemanticSymbol,
}

impl Solution {
    /// The binder's error-tolerant model shared by queries on this snapshot.
    pub fn semantic_model(&self, project: ProjectId) -> Arc<SemanticModel> {
        Arc::clone(self.analysis(project).semantic(self))
    }

    /// The name at `offset` of `module` and the symbol it binds to: a bound
    /// use, or a declaration. A caret at either end of a name is on it; one
    /// between two names is on the one it starts.
    pub(crate) fn bound_at(&self, module: ModuleId, offset: u32) -> Option<Bound> {
        let project = self.module_project(module)?;
        let analysis = self.analysis(project);
        let scanned = self.scanned_module_name(module);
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
            project,
            range,
            symbol: model.symbol(key)?.clone(),
        })
    }

    /// The symbol whose key is spelled `key`, from the first project's
    /// analysis that has it, and that project.
    pub(crate) fn bound_symbol(&self, key: &str) -> Option<(ProjectId, SemanticSymbol)> {
        self.projects()
            .into_iter()
            .find_map(|project| Some((project, self.bound_symbol_in(project, key)?)))
    }

    /// The symbol whose key is spelled `key` in `project`'s own analysis.
    pub(crate) fn bound_symbol_in(&self, project: ProjectId, key: &str) -> Option<SemanticSymbol> {
        self.analysis(project)
            .semantic(self)
            .symbols
            .iter()
            .find(|s| s.key.as_str() == key)
            .cloned()
    }

    /// Whether `project`'s model has the symbol `key`, or the model of the
    /// project that declares it.
    pub(crate) fn has_bound_symbol(&self, project: ProjectId, key: &SymbolKey) -> bool {
        let has = |project| self.analysis(project).semantic(self).symbol(key).is_some();
        has(project) || self.key_owner(project, key).is_some_and(has)
    }

    /// The open project that declares the symbol `key` of `project`'s
    /// analysis. A key starts with its project's name, which means one
    /// project in `project` and may mean another elsewhere. `None` for a
    /// library's symbol and for a name called at run time.
    pub(crate) fn key_owner(&self, project: ProjectId, key: &SymbolKey) -> Option<ProjectId> {
        let key = key.as_str();
        self.visible_project(project, key.split_once('.').map_or(key, |(owner, _)| owner))
    }

    /// Every bound use of the symbol `key` of `project`'s analysis (not its
    /// declaration), in module and text order: in the project that declares
    /// it and the projects that reference that one, or for a library's
    /// symbol in every open project. Each project's own modules answer from
    /// that project's analysis.
    pub(crate) fn bound_references(&self, project: ProjectId, key: &SymbolKey) -> Vec<Location> {
        let owner = self.key_owner(project, key);
        let mut out = Vec::new();
        for project in self.projects() {
            if self.key_owner(project, key) != owner {
                continue;
            }
            let analysis = self.analysis(project);
            for reference in analysis.semantic(self).references_to(key) {
                // A referenced project's bodies are bound by its own analysis.
                if reference
                    .location
                    .project
                    .eq_ignore_ascii_case(self.project_name(project))
                    && let Some(location) = self.location_of(project, &reference.location)
                {
                    out.push(location);
                }
            }
        }
        out.sort();
        out.dedup();
        out
    }

    /// Where `symbol` of `project`'s analysis is declared: its declared
    /// name, or for a module the empty range at its start. `None` for a
    /// library member.
    pub(crate) fn bound_declaration(
        &self,
        project: ProjectId,
        symbol: &SemanticSymbol,
    ) -> Option<Location> {
        if let Some(declaration) = &symbol.declaration {
            return self.location_of(project, declaration);
        }
        match symbol.kind {
            SemanticSymbolKind::Declared(SymbolKind::Module | SymbolKind::Class) => {
                let mut path = symbol.key.as_str().split('.');
                let owner = self.visible_project(project, path.next()?)?;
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

    /// What kind of thing `symbol` of `project`'s analysis is, as the
    /// language service names kinds.
    pub(crate) fn bound_kind(&self, project: ProjectId, symbol: &SemanticSymbol) -> NameKind {
        match symbol.kind {
            SemanticSymbolKind::Declared(kind) => match kind {
                SymbolKind::Project => NameKind::Project,
                SymbolKind::Module => {
                    let is_class = self
                        .bound_declaration(project, symbol)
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
            SemanticSymbolKind::Library => NameKind::Library,
            SemanticSymbolKind::ImplicitVariable => NameKind::Variable,
            SemanticSymbolKind::Label => NameKind::Label,
            SemanticSymbolKind::UdtField => NameKind::Field,
            SemanticSymbolKind::External | SemanticSymbolKind::LateBound => {
                NameKind::LibraryFunction
            }
        }
    }

    /// The workspace place of a location in `project`'s model.
    pub(crate) fn location_of(
        &self,
        project: ProjectId,
        location: &SourceLocation,
    ) -> Option<Location> {
        let project = self.visible_project(project, &location.project)?;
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
            .or_else(|| {
                let parse = self.module_parse(module)?;
                calcvba_symbol::scanner::source_module_attributes(parse.parse.syntax()).vb_name
            })
            .or_else(|| {
                let name = &self.module_state(module).ok()?.attributes.vb_name;
                (!name.is_empty()).then(|| name.clone())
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

/// The type of the expression (or declared name) at a position.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypeInfo {
    /// The expression, or the name.
    pub range: TextRange,
    /// The type as VBA writes it (`Long`, `Counter`, `String()`).
    pub type_name: String,
}

impl Solution {
    /// The type the compiler gave the innermost expression at `offset`, or
    /// for a declared name its declared type.
    pub fn type_at(&self, module: ModuleId, offset: u32) -> Option<TypeInfo> {
        let project = self.module_project(module)?;
        let analysis = self.analysis(project);
        let scanned = self.scanned_module_name(module);
        let project_name = self.project_name(project);
        let model = analysis.semantic(self);
        let innermost = model
            .expression_types
            .iter()
            .filter(|t| {
                t.location.project.eq_ignore_ascii_case(project_name)
                    && t.location.module.eq_ignore_ascii_case(&scanned)
                    && t.location.span.start <= offset
                    && offset < t.location.span.end
            })
            .min_by_key(|t| t.location.span.end - t.location.span.start);
        if let Some(typed) = innermost {
            return Some(TypeInfo {
                range: TextRange::new(typed.location.span.start, typed.location.span.end),
                type_name: self.type_text(Some(module), &typed.ty),
            });
        }
        let bound = self.bound_at(module, offset)?;
        let ty = bound.symbol.ty.as_ref()?;
        Some(TypeInfo {
            range: bound.range,
            type_name: self.type_text(Some(module), ty),
        })
    }
}
