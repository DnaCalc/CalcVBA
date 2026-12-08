//! Classification: each token's class for colouring, as the VBE colours
//! keywords, comments and the rest, with names refined to what they resolve
//! to (for semantic colouring and agents).

use std::collections::HashMap;

use calcvba_syntax::SyntaxKind;

use crate::navigate::NameKind;
use crate::resolve::{Resolver, is_name, walk_with_path};
use crate::syntax::{token_range, visit_tokens};
use crate::text::TextRange;
use crate::workspace::{ModuleId, Solution};

/// A token's class.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Classification {
    Keyword,
    /// A name that does not resolve (or not yet: an undeclared name).
    Identifier,
    Comment,
    String,
    Number,
    Date,
    Operator,
    Punctuation,
    /// A conditional-compilation directive line (`#If`, `#Const`, ...).
    Preprocessor,
    /// A line conditional compilation leaves out.
    Inactive,
    /// A name, by what it resolves to.
    Name(NameKind),
}

impl Classification {
    /// The class as the service protocol spells it.
    pub fn as_str(self) -> &'static str {
        match self {
            Classification::Keyword => "keyword",
            Classification::Identifier => "identifier",
            Classification::Comment => "comment",
            Classification::String => "string",
            Classification::Number => "number",
            Classification::Date => "date",
            Classification::Operator => "operator",
            Classification::Punctuation => "punctuation",
            Classification::Preprocessor => "preprocessor",
            Classification::Inactive => "inactive",
            Classification::Name(kind) => kind.as_str(),
        }
    }
}

/// A classified range of module text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClassifiedSpan {
    pub range: TextRange,
    pub class: Classification,
}

impl Solution {
    /// The classified tokens of `module` that overlap `range` (all when
    /// `None`), in text order. Whitespace and line breaks are not classified.
    pub fn classify(&self, module: ModuleId, range: Option<TextRange>) -> Vec<ClassifiedSpan> {
        let (Some(parse), Some(text)) = (self.module_parse(module), self.module_text(module))
        else {
            return Vec::new();
        };
        let names = self.name_kinds(module);
        let mut out = Vec::new();
        // Lines the preprocessor blanked: directives and inactive code.
        let mut blanked = Vec::new();
        let mut start = 0usize;
        for line in text.split_inclusive('\n') {
            let end = start + line.len();
            let content = line.trim_end_matches(['\r', '\n']);
            let seen = &parse.source[start..start + content.len()];
            if !content.trim().is_empty() && seen.trim().is_empty() {
                let class = if content.trim_start().starts_with('#') {
                    Classification::Preprocessor
                } else {
                    Classification::Inactive
                };
                let lead = content.len() - content.trim_start().len();
                blanked.push(ClassifiedSpan {
                    range: TextRange::new((start + lead) as u32, (start + content.len()) as u32),
                    class,
                });
            }
            start = end;
        }
        let mut blanked = blanked.into_iter().peekable();
        visit_tokens(parse.parse.syntax(), &mut |token| {
            let token_range = token_range(token);
            while let Some(span) = blanked.next_if(|s| s.range.start <= token_range.start) {
                out.push(span);
            }
            let class = match token.kind {
                SyntaxKind::Whitespace
                | SyntaxKind::Newline
                | SyntaxKind::LineContinuation
                | SyntaxKind::Eof => return,
                SyntaxKind::Comment => Classification::Comment,
                SyntaxKind::StringLiteral => Classification::String,
                SyntaxKind::DateLiteral => Classification::Date,
                SyntaxKind::IntLiteral
                | SyntaxKind::FloatLiteral
                | SyntaxKind::HexLiteral
                | SyntaxKind::OctLiteral => Classification::Number,
                SyntaxKind::Ident | SyntaxKind::BracketedIdent => names
                    .get(&token.offset)
                    .map_or(Classification::Identifier, |k| Classification::Name(*k)),
                SyntaxKind::KwMe => Classification::Keyword,
                kind if kind.is_keyword() => Classification::Keyword,
                kind if is_operator(kind) => Classification::Operator,
                _ if token.text.trim().is_empty() => return,
                _ => Classification::Punctuation,
            };
            out.push(ClassifiedSpan {
                range: token_range,
                class,
            });
        });
        out.extend(blanked);
        if let Some(range) = range {
            out.retain(|s| s.range.end > range.start && s.range.start < range.end);
        }
        out
    }

    /// Name token offset → what it resolves to, for the module's names.
    fn name_kinds(&self, module: ModuleId) -> HashMap<u32, NameKind> {
        let mut out = HashMap::new();
        let Some(project) = self.module_project(module) else {
            return out;
        };
        let analysis = self.analysis(project);
        let Some(resolver) = Resolver::new(self, &analysis) else {
            return out;
        };
        let Some(view) = resolver.view(module) else {
            return out;
        };
        let mut names = Vec::new();
        walk_with_path(view.root, &mut Vec::new(), &mut |token, path| {
            if is_name(token) && token.kind != SyntaxKind::KwMe {
                names.push((token, path.to_vec()));
            }
        });
        for (token, path) in names {
            if let Some(resolved) = resolver.resolve_name(&view, token, &path) {
                out.insert(token.offset, resolved.kind);
            }
        }
        out
    }
}

fn is_operator(kind: SyntaxKind) -> bool {
    matches!(
        kind,
        SyntaxKind::Plus
            | SyntaxKind::Minus
            | SyntaxKind::Star
            | SyntaxKind::Slash
            | SyntaxKind::Backslash
            | SyntaxKind::Caret
            | SyntaxKind::Ampersand
            | SyntaxKind::Eq
            | SyntaxKind::Lt
            | SyntaxKind::Gt
            | SyntaxKind::LtEq
            | SyntaxKind::GtEq
            | SyntaxKind::LtGt
    )
}
