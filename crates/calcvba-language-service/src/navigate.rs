//! Go to definition, find references and hover.

use calcvba_symbol::model::fold_identifier;
use calcvba_syntax::SyntaxKind;

pub use crate::resolve::NameKind;
use crate::resolve::{Resolved, Resolver, Target, walk_with_path};
use crate::syntax::{header_text, name_text, token_range};
use crate::text::TextRange;
use crate::workspace::{ModuleId, ProjectId, Solution};

/// A range in a module.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Location {
    pub module: ModuleId,
    pub range: TextRange,
}

/// What a name under the caret is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hover {
    /// The name the hover is for.
    pub range: TextRange,
    pub kind: NameKind,
    /// The declaration as written (its first logical line), or the library
    /// member's name.
    pub text: String,
}

impl Solution {
    /// The declaration of the name at `offset`. A module's declaration is the
    /// start of the module.
    pub fn definition(&self, module: ModuleId, offset: u32) -> Option<Location> {
        let (_, resolved) = self.resolve_at(module, offset)?;
        match resolved.target {
            Target::Site { module, range } => Some(Location { module, range }),
            Target::External(_) => None,
        }
    }

    /// Every use of the name at `offset` in the workspace, in module and
    /// text order; with `include_declaration`, its declaration too.
    pub fn references(
        &self,
        module: ModuleId,
        offset: u32,
        include_declaration: bool,
    ) -> Vec<Location> {
        let Some((name, resolved)) = self.resolve_at(module, offset) else {
            return Vec::new();
        };
        self.references_to(&name, &resolved.target, include_declaration)
    }

    /// Every name spelled `name` that resolves to `target`, in module and
    /// text order; with `include_declaration`, the declaration too.
    pub(crate) fn references_to(
        &self,
        name: &str,
        target: &Target,
        include_declaration: bool,
    ) -> Vec<Location> {
        let mut out = Vec::new();
        let folded = fold_identifier(name);
        for project in self.projects() {
            out.extend(self.uses_in_project(project, &folded, target));
        }
        if let Target::Site { module, range } = *target {
            let declaration = Location { module, range };
            out.retain(|l| *l != declaration);
            if include_declaration && !range.is_empty() {
                out.push(declaration);
            }
        }
        out.sort();
        out.dedup();
        out
    }

    /// The kind and declaration of the name at `offset`.
    pub fn hover(&self, module: ModuleId, offset: u32) -> Option<Hover> {
        let project = self.module_project(module)?;
        let analysis = self.analysis(project);
        let resolver = Resolver::new(self, &analysis)?;
        let view = resolver.view(module)?;
        let (token, path) = resolver.name_at(&view, offset)?;
        let resolved = resolver.resolve_name(&view, token, &path)?;
        let text = match &resolved.target {
            Target::Site { module, range } => self
                .declaration_text(*module, *range)
                .unwrap_or_else(|| name_text(&token).to_string()),
            Target::External(_) => name_text(&token).to_string(),
        };
        Some(Hover {
            range: token_range(token),
            kind: resolved.kind,
            text,
        })
    }

    /// The name at `offset` and what it resolves to.
    pub(crate) fn resolve_at(&self, module: ModuleId, offset: u32) -> Option<(String, Resolved)> {
        let project = self.module_project(module)?;
        let analysis = self.analysis(project);
        let resolver = Resolver::new(self, &analysis)?;
        let view = resolver.view(module)?;
        let (token, path) = resolver.name_at(&view, offset)?;
        let resolved = resolver.resolve_name(&view, token, &path)?;
        Some((name_text(&token).to_string(), resolved))
    }

    /// The names spelled `folded` in `project`'s own modules that resolve to
    /// `target`.
    fn uses_in_project(&self, project: ProjectId, folded: &str, target: &Target) -> Vec<Location> {
        let analysis = self.analysis(project);
        let Some(resolver) = Resolver::new(self, &analysis) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for view in resolver.views() {
            if self.module_project(view.module) != Some(project) {
                continue;
            }
            let mut candidates = Vec::new();
            walk_with_path(view.root, &mut Vec::new(), &mut |token, path| {
                if crate::resolve::is_name(token) && fold_identifier(name_text(&token)) == folded {
                    candidates.push((token, path.to_vec()));
                }
            });
            for (token, path) in candidates {
                if resolver
                    .resolve_name(&view, token, &path)
                    .is_some_and(|r| r.target == *target)
                {
                    out.push(Location {
                        module: view.module,
                        range: token_range(token),
                    });
                }
            }
        }
        out
    }

    /// The declaration whose name is at `range`, as written: a procedure's or
    /// block's header line, or a variable, constant, parameter, field or
    /// member with its declaring keyword.
    pub(crate) fn declaration_text(&self, module: ModuleId, range: TextRange) -> Option<String> {
        if range.is_empty() {
            let kind = match self.module_kind(module)? {
                calcvba_symbol::manifest::ModuleKind::Procedural => "Module",
                _ => "Class",
            };
            return Some(format!("{kind} {}", self.module_name(module)?));
        }
        let parse = self.module_parse(module)?;
        let mut found = None;
        walk_with_path(parse.parse.syntax(), &mut Vec::new(), &mut |token, path| {
            if found.is_none() && token.offset == range.start {
                found = Some(path.to_vec());
            }
        });
        let path = found?;
        let node = *path.last()?;
        Some(match node.kind() {
            SyntaxKind::VarDeclarator => {
                let statement = path.iter().rev().nth(1)?;
                let keyword = statement
                    .child_tokens()
                    .into_iter()
                    .filter(|t| !t.kind.is_trivia())
                    .take_while(|t| t.kind.is_keyword())
                    .map(|t| t.text)
                    .collect::<Vec<_>>()
                    .join(" ");
                let declarator = header_text(node);
                if keyword.is_empty() {
                    declarator
                } else {
                    format!("{keyword} {declarator}")
                }
            }
            SyntaxKind::LabelStmt => node.text().trim().to_string(),
            _ => header_text(node),
        })
    }
}
