//! Rename a declaration and every use of it, from the binder's semantic
//! model: the sites are the declaration, every name the compiler binds to it
//! (a `For` counter and the name after `Next` included) and, for a member of
//! a module, the `Attribute Name.VB_...` lines that name it. Before the
//! edits are returned the renamed texts are bound again in a copy of the
//! snapshot, and the rename is refused when the new name does not parse,
//! adds a compile error, or changes what any name in the workspace binds to.
//!
//! This is the one rename: calcvba-service's `edit.rename` (an IDE) and
//! vbacli's `edit.rename_symbol` (agents, which add the file transaction)
//! both answer from it.

use std::collections::{BTreeMap, BTreeSet};

use calcvba_bind::{SemanticSymbol, SemanticSymbolKind};
use calcvba_symbol::model::fold_identifier;

use crate::diagnostics::WorkspaceDiagnostic;
use crate::navigate::Location;
use crate::text::TextRange;
use crate::workspace::{ModuleId, ProjectId, Solution};

/// A replacement of `range` in `module` by `new_text`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct TextEdit {
    pub module: ModuleId,
    pub range: TextRange,
    pub new_text: String,
}

/// A checked rename: its edits and what they rename.
#[derive(Debug, Clone, PartialEq)]
pub struct RenamePlan {
    /// Every site, in module and text order.
    pub edits: Vec<TextEdit>,
    /// The renamed symbol's key (its folded declaration path).
    pub key: String,
    pub old_name: String,
    /// The symbol's key after the rename.
    pub new_key: String,
    /// Calls of a member of the old name on an `Object` or `Variant` value,
    /// made by name at run time: they may mean the renamed member and are
    /// not renamed.
    pub late_bound: Vec<Location>,
}

/// Why a rename was refused.
#[derive(Debug, Clone, PartialEq)]
pub enum RenameError {
    /// No source declaration is under the caret (a library member, a module,
    /// or no name at all).
    NotRenamable,
    /// The new name is not a valid VBA identifier, or does not parse as this
    /// name (a keyword).
    InvalidName(String),
    /// The renamed code would bind a name to something else, or the new
    /// name is already declared in the scope.
    Conflict(String),
    /// The renamed projects would have compile errors they do not have now.
    BreaksCompile {
        message: String,
        /// The errors, placed in the renamed texts.
        new_errors: Vec<WorkspaceDiagnostic>,
        /// The rename's edits, which make the renamed texts.
        edits: Vec<TextEdit>,
    },
}

impl std::fmt::Display for RenameError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RenameError::NotRenamable => f.write_str("this name cannot be renamed"),
            RenameError::InvalidName(reason) => f.write_str(reason),
            RenameError::Conflict(reason) => f.write_str(reason),
            RenameError::BreaksCompile { message, .. } => f.write_str(message),
        }
    }
}

impl std::error::Error for RenameError {}

impl Solution {
    /// The range of the renamable name at `offset`: a name of a declaration
    /// in the workspace's source.
    pub fn prepare_rename(&self, module: ModuleId, offset: u32) -> Result<Location, RenameError> {
        let bound = self
            .bound_at(module, offset)
            .ok_or(RenameError::NotRenamable)?;
        match self.bound_declaration(bound.project, &bound.symbol) {
            Some(declaration) if !declaration.range.is_empty() => Ok(Location {
                module,
                range: bound.range,
            }),
            _ => Err(RenameError::NotRenamable),
        }
    }

    /// The edits that rename the declaration at `offset`, and all its uses,
    /// to `new_name`.
    pub fn rename(
        &self,
        module: ModuleId,
        offset: u32,
        new_name: &str,
    ) -> Result<Vec<TextEdit>, RenameError> {
        self.rename_plan(module, offset, new_name)
            .map(|plan| plan.edits)
    }

    /// The checked rename of the name at `offset` to `new_name`.
    pub fn rename_plan(
        &self,
        module: ModuleId,
        offset: u32,
        new_name: &str,
    ) -> Result<RenamePlan, RenameError> {
        let bound = self
            .bound_at(module, offset)
            .ok_or(RenameError::NotRenamable)?;
        self.plan_rename(bound.project, &bound.symbol, new_name)
    }

    /// The checked rename of the symbol whose key is `key` to `new_name`.
    pub fn rename_symbol(&self, key: &str, new_name: &str) -> Result<RenamePlan, RenameError> {
        let (project, symbol) = self.bound_symbol(key).ok_or(RenameError::NotRenamable)?;
        self.plan_rename(project, &symbol, new_name)
    }

    /// The checked rename of the symbol whose key is `key` in `project`'s
    /// analysis to `new_name`.
    pub fn rename_symbol_in(
        &self,
        project: ProjectId,
        key: &str,
        new_name: &str,
    ) -> Result<RenamePlan, RenameError> {
        let symbol = self
            .bound_symbol_in(project, key)
            .ok_or(RenameError::NotRenamable)?;
        self.plan_rename(project, &symbol, new_name)
    }

    fn plan_rename(
        &self,
        project: ProjectId,
        symbol: &SemanticSymbol,
        new_name: &str,
    ) -> Result<RenamePlan, RenameError> {
        validate_identifier(new_name)?;
        if symbol.kind == SemanticSymbolKind::Project {
            return Err(RenameError::NotRenamable);
        }
        // A module (its declaration is the empty range at its start) is
        // renamed through the workspace's module operation.
        let declaration = self
            .bound_declaration(project, symbol)
            .filter(|d| !d.range.is_empty())
            .ok_or(RenameError::NotRenamable)?;
        let owner = self
            .module_project(declaration.module)
            .ok_or(RenameError::NotRenamable)?;
        let key = symbol.key.as_str().to_string();
        let mut sites: BTreeSet<Location> = self
            .bound_references(project, &symbol.key)
            .into_iter()
            .collect();
        sites.insert(declaration);
        let mut ranges: BTreeSet<(ModuleId, TextRange)> = sites
            .iter()
            .map(|l| (l.module, self.name_part(l)))
            .collect();
        // A module-level member: three segments, project.module.member.
        if key.split('.').count() == 3 {
            for range in self.attribute_sites(declaration.module, &symbol.name) {
                ranges.insert((declaration.module, range));
            }
        }
        self.link_sites(&mut ranges)?;
        let edits: Vec<TextEdit> = ranges
            .into_iter()
            .map(|(module, range)| TextEdit {
                module,
                range,
                new_text: new_name.to_string(),
            })
            .collect();
        let new_key = match key.rsplit_once('.') {
            Some((parent, last)) => {
                let colon = if last.ends_with(':') { ":" } else { "" };
                format!("{parent}.{}{colon}", fold_identifier(new_name))
            }
            None => fold_identifier(new_name),
        };
        let plan = RenamePlan {
            edits,
            key,
            old_name: symbol.name.clone(),
            new_key,
            late_bound: self.late_bound_uses(&symbol.name),
        };
        if plan.new_key == plan.key {
            // The same name, spelled another way.
            return Ok(plan);
        }
        if let Some(existing) = self.bound_symbol_in(owner, &plan.new_key) {
            let at = self
                .bound_declaration(owner, &existing)
                .filter(|d| !d.range.is_empty())
                .map(|d| self.place(d.module, d.range.start))
                .unwrap_or_else(|| "a library".to_string());
            return Err(RenameError::Conflict(format!(
                "`{new_name}` is already declared in this scope ({at})"
            )));
        }
        self.check_rename(owner, &plan, new_name)?;
        Ok(plan)
    }

    /// The sites in each other module read from a file a site is in (a file
    /// two projects include, cvr1 12:19 finding 1): the file has one text,
    /// so the rename edits it in every project that includes it, and
    /// `check_rename` checks the rename in each. A linked module holding
    /// other text than the one edited refuses the rename.
    fn link_sites(&self, ranges: &mut BTreeSet<(ModuleId, TextRange)>) -> Result<(), RenameError> {
        let edited: BTreeSet<ModuleId> = ranges.iter().map(|(module, _)| *module).collect();
        for module in edited {
            for other in self.linked_modules(module) {
                if self.module_text(other) != self.module_text(module) {
                    return Err(RenameError::Conflict(format!(
                        "the rename edits the file of {}, which {} also reads with other text: \
                         give the two the same text first",
                        self.qualified_name(module),
                        self.qualified_name(other)
                    )));
                }
                let sites: Vec<TextRange> = ranges
                    .iter()
                    .filter(|(m, _)| *m == module)
                    .map(|(_, range)| *range)
                    .collect();
                ranges.extend(sites.into_iter().map(|range| (other, range)));
            }
        }
        Ok(())
    }

    /// `Project.Module`.
    fn qualified_name(&self, module: ModuleId) -> String {
        let project = self
            .module_project(module)
            .map(|p| self.project_name(p))
            .unwrap_or("?");
        format!("{project}.{}", self.module_name(module).unwrap_or("?"))
    }

    /// The name within a bound token: past a `[` and before a `]` or a
    /// type-declaration character.
    fn name_part(&self, location: &Location) -> TextRange {
        let text = self.module_text(location.module).unwrap_or("");
        let token = text
            .get(location.range.start as usize..location.range.end as usize)
            .unwrap_or("");
        let bracketed = token.starts_with('[');
        let lead = u32::from(bracketed);
        let rest = &token[lead as usize..];
        let len = if bracketed {
            rest.find(']')
        } else {
            rest.find(|c: char| !(c.is_alphanumeric() || c == '_'))
        }
        .unwrap_or(rest.len()) as u32;
        TextRange::new(
            location.range.start + lead,
            location.range.start + lead + len,
        )
    }

    /// The names in `Attribute <name>.VB_...` lines of `module` (they name a
    /// module-level member inside its procedure or after its declaration).
    fn attribute_sites(&self, module: ModuleId, name: &str) -> Vec<TextRange> {
        let text = self.module_text(module).unwrap_or("");
        let mut out = Vec::new();
        let mut start = 0;
        for line in calcvba_syntax::lines::split_inclusive(text) {
            let trimmed = line.trim_start_matches([' ', '\t']);
            let lead = line.len() - trimmed.len();
            let rest = trimmed
                .get(..9)
                .filter(|word| word.eq_ignore_ascii_case("Attribute"))
                .map(|_| &trimmed[9..]);
            if let Some(rest) = rest {
                let after = rest.trim_start_matches([' ', '\t']);
                let at = start + lead + 9 + (rest.len() - after.len());
                let named = after
                    .get(..name.len())
                    .is_some_and(|n| n.eq_ignore_ascii_case(name));
                let suffix = after
                    .get(name.len()..name.len() + 4)
                    .is_some_and(|s| s.eq_ignore_ascii_case(".VB_"));
                if rest.len() > after.len() && named && suffix {
                    out.push(TextRange::new(at as u32, (at + name.len()) as u32));
                }
            }
            start += line.len();
        }
        out
    }

    /// Calls by name at run time (on `Object` or `Variant` values) of a
    /// member called `name`.
    fn late_bound_uses(&self, name: &str) -> Vec<Location> {
        let key = format!("*.{}", fold_identifier(name));
        let mut out = Vec::new();
        for project in self.projects() {
            let model = self.semantic_model(project);
            for reference in &model.references {
                if reference.symbol.as_str() == key
                    && reference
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

    /// Every name the binder bound in the workspace's own modules: the
    /// symbol at each name's start.
    fn bound_names(&self) -> BTreeMap<(ModuleId, u32), BoundName> {
        let mut out = BTreeMap::new();
        for project in self.projects() {
            let model = self.semantic_model(project);
            for reference in &model.references {
                if reference
                    .location
                    .project
                    .eq_ignore_ascii_case(self.project_name(project))
                    && let Some(location) = self.location_of(project, &reference.location)
                {
                    out.insert(
                        (location.module, reference.location.span.start),
                        BoundName {
                            owner: self.key_owner(project, &reference.symbol),
                            key: reference.symbol.as_str().to_string(),
                        },
                    );
                }
            }
        }
        out
    }

    /// `Module:line:column` of an offset, 1-based.
    fn place(&self, module: ModuleId, offset: u32) -> String {
        let (line, column) = self
            .line_index(module)
            .map(|index| index.position(offset))
            .map_or((0, 0), |p| (p.line + 1, p.character + 1));
        format!(
            "{}:{line}:{column}",
            self.module_name(module).unwrap_or("?")
        )
    }

    /// The renamed workspace, bound again: refuse when a name no longer
    /// parses, a compile error is added or any name binds to something else.
    fn check_rename(
        &self,
        owner: ProjectId,
        plan: &RenamePlan,
        new_name: &str,
    ) -> Result<(), RenameError> {
        let edits = &plan.edits;
        let fork = self.with_edits(edits);
        let edited: BTreeSet<ModuleId> = edits.iter().map(|e| e.module).collect();
        for module in &edited {
            let errors = |ws: &Solution| {
                ws.module_parse(*module)
                    .map(|p| {
                        p.parse
                            .errors()
                            .iter()
                            .map(|e| e.message.clone())
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default()
            };
            let after = errors(&fork);
            if after.len() > errors(self).len() {
                return Err(RenameError::InvalidName(format!(
                    "`{new_name}` cannot be used as this name: {}",
                    after.first().cloned().unwrap_or_default()
                )));
            }
        }
        let all = |ws: &Solution| -> Vec<WorkspaceDiagnostic> {
            ws.projects()
                .into_iter()
                .flat_map(|p| ws.diagnostics(p))
                .collect()
        };
        let added = introduced(&all(self), &all(&fork));
        if let Some(first) = added.first() {
            let at = match (first.module, first.range) {
                (Some(module), Some(range)) => format!(" ({})", fork.place(module, range.start)),
                (Some(module), None) => format!(" ({})", fork.module_name(module).unwrap_or("?")),
                _ => String::new(),
            };
            return Err(RenameError::BreaksCompile {
                message: format!(
                    "the project would no longer compile: {}{at}",
                    first.diagnostic.message
                ),
                new_errors: added,
                edits: edits.clone(),
            });
        }
        let moved = |module: ModuleId, offset: u32| -> u32 {
            let mut shift: i64 = 0;
            for edit in edits.iter().filter(|e| e.module == module) {
                if edit.range.end <= offset {
                    shift += edit.new_text.len() as i64 - i64::from(edit.range.len());
                }
            }
            (i64::from(offset) + shift) as u32
        };
        let names_after = fork.bound_names();
        let expected: BTreeMap<(ModuleId, u32), BoundName> = self
            .bound_names()
            .into_iter()
            .map(|((module, offset), mut name)| {
                // Another project of the owner's name keeps its names.
                if name.owner == Some(owner) {
                    name.key = renamed_key(&name.key, &plan.key, &plan.new_key);
                }
                ((module, moved(module, offset)), name)
            })
            .collect();
        for ((module, offset), name) in &expected {
            match names_after.get(&(*module, *offset)) {
                Some(found) if found == name => {}
                found => {
                    return Err(RenameError::Conflict(format!(
                        "`{new_name}` at {} would bind to {} instead of {}",
                        fork.place(*module, *offset),
                        found.map_or("nothing", |found| found.key.as_str()),
                        name.key
                    )));
                }
            }
        }
        if let Some(((module, offset), name)) = names_after
            .iter()
            .find(|(at, _)| !expected.contains_key(at))
        {
            return Err(RenameError::Conflict(format!(
                "a name at {} would start binding to {}",
                fork.place(*module, *offset),
                name.key
            )));
        }
        Ok(())
    }
}

/// What a name of the code binds to.
#[derive(PartialEq, Eq)]
struct BoundName {
    /// The open project that declares it; `None` for a library's name.
    owner: Option<ProjectId>,
    key: String,
}

/// A key after the rename: the renamed symbol's own key and the keys under
/// it (its parameters and locals, a property accessor's scope).
fn renamed_key(key: &str, old: &str, new: &str) -> String {
    if key == old {
        return new.to_string();
    }
    for separator in ['.', ' '] {
        if let Some(rest) = key.strip_prefix(old)
            && rest.starts_with(separator)
        {
            return format!("{new}{rest}");
        }
    }
    key.to_string()
}

/// The compile errors in `after` that `before` did not have, matched by
/// code and message (positions move with the edit). Both lists are every
/// error the binder finds, so an error already in the project does not hide
/// one the edit adds further on.
fn introduced(
    before: &[WorkspaceDiagnostic],
    after: &[WorkspaceDiagnostic],
) -> Vec<WorkspaceDiagnostic> {
    use calcvba_diagnostics::DiagnosticSeverity;
    let key = |d: &WorkspaceDiagnostic| (d.diagnostic.code.clone(), d.diagnostic.message.clone());
    let mut remaining: Vec<_> = before
        .iter()
        .filter(|d| d.diagnostic.severity == DiagnosticSeverity::Error)
        .map(key)
        .collect();
    let mut out = Vec::new();
    for d in after
        .iter()
        .filter(|d| d.diagnostic.severity == DiagnosticSeverity::Error)
    {
        let k = key(d);
        match remaining.iter().position(|r| *r == k) {
            Some(at) => {
                remaining.remove(at);
            }
            None => out.push(d.clone()),
        }
    }
    out
}

/// The texts of the modules `edits` change, with the edits applied.
pub(crate) fn apply_edits(ws: &Solution, edits: &[TextEdit]) -> BTreeMap<ModuleId, String> {
    let mut by_module: BTreeMap<ModuleId, Vec<&TextEdit>> = BTreeMap::new();
    for edit in edits {
        by_module.entry(edit.module).or_default().push(edit);
    }
    let mut out = BTreeMap::new();
    for (module, mut module_edits) in by_module {
        let Some(text) = ws.module_text(module) else {
            continue;
        };
        let mut text = text.to_string();
        module_edits.sort_by_key(|e| std::cmp::Reverse(e.range.start));
        for edit in module_edits {
            let start = (edit.range.start as usize).min(text.len());
            let end = (edit.range.end as usize).clamp(start, text.len());
            text.replace_range(start..end, &edit.new_text);
        }
        out.insert(module, text);
    }
    out
}

/// A VBA identifier for a rename, with the parser's contextual keywords
/// still available where the grammar permits them.
pub fn validate_identifier(name: &str) -> Result<(), RenameError> {
    let mut chars = name.chars();
    let valid_start = chars.next().is_some_and(char::is_alphabetic);
    let valid_rest = chars.all(|c| c.is_alphanumeric() || c == '_');
    if !valid_start || !valid_rest {
        return Err(RenameError::InvalidName(format!(
            "`{name}` is not a valid identifier"
        )));
    }
    if name.chars().count() > 255 {
        return Err(RenameError::InvalidName(
            "an identifier has at most 255 characters".to_string(),
        ));
    }
    let folded = fold_identifier(name);
    if crate::pretty::reserved_identifier(name).is_some()
        || matches!(folded.as_str(), "endif" | "rem")
        || calcvba_syntax::keyword_kind(&folded)
            .is_some_and(|kind| !kind.is_contextual_name_keyword())
    {
        return Err(RenameError::InvalidName(format!(
            "`{name}` is a reserved VBA word"
        )));
    }
    Ok(())
}
