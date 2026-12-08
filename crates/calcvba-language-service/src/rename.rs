//! Rename a declaration and every use of it.
//!
//! The edits are every reference of the declaration under the caret. Before
//! returning them, the rename is applied to a copy of the workspace and
//! checked there: every edited name must still resolve to the renamed
//! declaration, no other name may start resolving to it, and a project that
//! compiled must still compile. A rename that fails a check is refused with
//! the reason.

use std::collections::BTreeMap;

use calcvba_symbol::model::fold_identifier;

use crate::navigate::Location;
use crate::text::TextRange;
use crate::workspace::{ModuleId, Solution};

/// A replacement of `range` in `module` by `new_text`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct TextEdit {
    pub module: ModuleId,
    pub range: TextRange,
    pub new_text: String,
}

/// Why a rename was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RenameError {
    /// No source declaration is under the caret (a library member, a module,
    /// or no name at all).
    NotRenamable,
    /// The new name is not a valid VBA identifier.
    InvalidName(String),
    /// The renamed code would mean something else or no longer compile.
    Conflict(String),
}

impl std::fmt::Display for RenameError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RenameError::NotRenamable => f.write_str("this name cannot be renamed"),
            RenameError::InvalidName(reason) => f.write_str(reason),
            RenameError::Conflict(reason) => f.write_str(reason),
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
        match self.bound_declaration(&bound.symbol) {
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
        validate_identifier(new_name)?;
        let bound = self
            .bound_at(module, offset)
            .ok_or(RenameError::NotRenamable)?;
        let old_name = bound.symbol.name.clone();
        let Some(Location {
            module: decl_module,
            range: decl_range,
        }) = self.bound_declaration(&bound.symbol)
        else {
            return Err(RenameError::NotRenamable);
        };
        if decl_range.is_empty() {
            return Err(RenameError::NotRenamable);
        }
        let locations = self.references(module, offset, true);
        let mut edits: Vec<TextEdit> = locations
            .iter()
            .map(|l| TextEdit {
                module: l.module,
                range: l.range,
                new_text: self.spelled_like(l, new_name),
            })
            .collect();
        edits.sort();
        if fold_identifier(&old_name) == fold_identifier(new_name) {
            return Ok(edits);
        }
        self.check_rename(&edits, decl_module, decl_range, new_name)?;
        Ok(edits)
    }

    /// `new_name`, bracketed where the original name was.
    fn spelled_like(&self, location: &Location, new_name: &str) -> String {
        let bracketed = self
            .module_text(location.module)
            .and_then(|t| t.get(location.range.start as usize..location.range.end as usize))
            .is_some_and(|t| t.starts_with('['));
        if bracketed {
            format!("[{new_name}]")
        } else {
            new_name.to_string()
        }
    }

    fn check_rename(
        &self,
        edits: &[TextEdit],
        decl_module: ModuleId,
        decl_range: TextRange,
        new_name: &str,
    ) -> Result<(), RenameError> {
        let fork = self.with_edits(edits);
        for module in edits.iter().map(|e| e.module) {
            let parsed = |ws: &Solution| {
                ws.module_parse(module)
                    .map(|p| p.parse.errors().first().map(|e| e.message.clone()))
            };
            if let (Some(None), Some(Some(message))) = (parsed(self), parsed(&fork)) {
                return Err(RenameError::Conflict(format!(
                    "`{new_name}` cannot be used as this name: {message}"
                )));
            }
        }
        let moved = |module: ModuleId, range: TextRange| -> Location {
            let mut shift: i64 = 0;
            for edit in edits.iter().filter(|e| e.module == module) {
                if edit.range.end <= range.start {
                    shift += edit.new_text.len() as i64 - edit.range.len() as i64;
                }
            }
            let start = (range.start as i64 + shift) as u32;
            let len = edits
                .iter()
                .find(|e| e.module == module && e.range == range)
                .map(|e| e.new_text.len() as u32)
                .unwrap_or(range.len());
            Location {
                module,
                range: TextRange::new(start, start + len),
            }
        };
        let declaration = moved(decl_module, decl_range);
        let expected: Vec<Location> = {
            let mut v: Vec<Location> = edits.iter().map(|e| moved(e.module, e.range)).collect();
            v.sort();
            v
        };
        let found = fork.references(declaration.module, declaration.range.start, true);
        if found != expected {
            let captured = found.iter().find(|l| !expected.contains(l));
            let lost = expected.iter().find(|l| !found.contains(l));
            let place = |l: &Location| {
                let line = fork
                    .line_index(l.module)
                    .map(|i| i.position(l.range.start).line + 1)
                    .unwrap_or(0);
                format!("{} line {line}", fork.module_name(l.module).unwrap_or("?"))
            };
            let reason = match (captured, lost) {
                (Some(l), _) => format!(
                    "`{new_name}` at {} would then refer to the renamed declaration",
                    place(l)
                ),
                (None, Some(l)) => format!(
                    "`{new_name}` at {} would refer to another declaration",
                    place(l)
                ),
                (None, None) => format!("`{new_name}` would change what names refer to"),
            };
            return Err(RenameError::Conflict(reason));
        }
        // No project may gain a compile error.
        for project in self.projects() {
            let before: Vec<String> = self
                .diagnostics(project)
                .into_iter()
                .map(|d| d.diagnostic.message)
                .collect();
            let after = fork.diagnostics(project);
            if after.len() > before.len() {
                let mut known = before;
                let message = after
                    .iter()
                    .map(|d| &d.diagnostic.message)
                    .find(|m| match known.iter().position(|k| k == *m) {
                        Some(at) => {
                            known.remove(at);
                            false
                        }
                        None => true,
                    })
                    .cloned()
                    .unwrap_or_default();
                return Err(RenameError::Conflict(format!(
                    "project {} would no longer compile: {message}",
                    self.project_name(project)
                )));
            }
        }
        Ok(())
    }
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

/// A VBA identifier: a letter, then letters, digits and underscores, at most
/// 255 characters. Whether a keyword may be used as the name is left to the
/// parser: the rename is refused when an edited module no longer parses.
fn validate_identifier(name: &str) -> Result<(), RenameError> {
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
    Ok(())
}
