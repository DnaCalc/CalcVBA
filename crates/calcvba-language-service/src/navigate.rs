//! Go to definition, find references and hover.

use calcvba_syntax::SyntaxKind;

pub use crate::resolve::NameKind;
use crate::resolve::walk_with_path;
use crate::syntax::header_text;
use crate::text::TextRange;
use crate::workspace::{ModuleId, Solution};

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
    /// The declaration as written (its first logical line), a type-library
    /// member's declaration from its descriptor, or a library member's name.
    pub text: String,
}

impl Solution {
    /// The declaration of the name at `offset`. A module's declaration is the
    /// start of the module.
    pub fn definition(&self, module: ModuleId, offset: u32) -> Option<Location> {
        let bound = self.bound_at(module, offset)?;
        self.bound_declaration(bound.project, &bound.symbol)
    }

    /// Every use of the name at `offset`, in module and text order: in the
    /// project that declares it and those that reference that project, or
    /// for a library's name in every open project. With
    /// `include_declaration`, its declaration too.
    pub fn references(
        &self,
        module: ModuleId,
        offset: u32,
        include_declaration: bool,
    ) -> Vec<Location> {
        let Some(bound) = self.bound_at(module, offset) else {
            return Vec::new();
        };
        let mut out = self.bound_references(bound.project, &bound.symbol.key);
        if let Some(declaration) = self.bound_declaration(bound.project, &bound.symbol) {
            out.retain(|l| *l != declaration);
            if include_declaration && !declaration.range.is_empty() {
                out.push(declaration);
            }
        }
        out.sort();
        out.dedup();
        out
    }

    /// The kind and declaration of the name at `offset`.
    pub fn hover(&self, module: ModuleId, offset: u32) -> Option<Hover> {
        if let Some((range, text)) = self.library_member_at(module, offset) {
            return Some(Hover {
                range,
                kind: NameKind::LibraryFunction,
                text,
            });
        }
        let bound = self.bound_at(module, offset)?;
        let written = || {
            let text = self.module_text(module)?;
            let name = text.get(bound.range.start as usize..bound.range.end as usize)?;
            Some(
                name.trim_start_matches('[')
                    .trim_end_matches(']')
                    .to_string(),
            )
        };
        let library = || {
            (bound.symbol.kind == calcvba_bind::SemanticSymbolKind::Library)
                .then(|| Some(format!("Library {}", written()?)))?
        };
        let text = self
            .bound_declaration(bound.project, &bound.symbol)
            .and_then(|d| self.declaration_text(d.module, d.range))
            .or_else(library)
            .or_else(written)
            .unwrap_or_else(|| bound.symbol.name.clone());
        Some(Hover {
            range: bound.range,
            kind: self.bound_kind(bound.project, &bound.symbol),
            text,
        })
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
