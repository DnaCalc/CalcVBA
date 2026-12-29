//! calcvba-language-service: the VBA language service core.
//!
//! Shaped like Roslyn: a [`Workspace`] holds the current [`Solution`], an
//! immutable snapshot of the open projects (in the compiler's own input
//! shape) and their modules. Every query answers from the compiler over a
//! snapshot's module texts: diagnostics from the binder (every error of its
//! error-tolerant analysis, the first exactly as a compile gives it), and
//! names from its semantic model, which links each name to the symbol the
//! compiler binds it to under a stable key. Positions are byte offsets into
//! a module's text; [`LineIndex`] converts them to editor lines and UTF-16
//! columns.

mod analysis;
pub mod bound;
pub mod classify;
pub mod completion;
pub mod diagnostics;
pub mod document;
pub mod libraries;
pub mod navigate;
pub mod outline;
pub mod pretty;
pub mod rename;
mod resolve;
pub mod signature;
pub mod symbols;
mod syntax;
pub mod text;
pub mod type_libraries;
mod vba_library;
pub mod workspace;

pub use bound::TypeInfo;
pub use classify::{Classification, ClassifiedSpan};
pub use completion::CompletionItem;
pub use diagnostics::WorkspaceDiagnostic;
pub use document::{DocumentElement, DocumentNode, DocumentToken, DocumentTokenKind};
pub use navigate::{Hover, Location, NameKind};
pub use outline::{OutlineItem, OutlineKind};
pub use rename::{RenameError, RenamePlan, TextEdit};
pub use signature::{SignatureHelp, SignatureParameter};
pub use symbols::Symbol;
pub use text::{LineIndex, LineRange, Position, TextRange};
pub use workspace::{
    ExcludedKind, ExcludedLine, ModuleId, ModuleParse, NewReference, ProjectId,
    SharedTypeLibResolver, Solution, Workspace, WorkspaceError,
};

pub use calcvba_diagnostics::{Diagnostic, DiagnosticSeverity};
pub use calcvba_symbol::manifest::{ModuleKind, SymbolProjectManifest};

#[cfg(test)]
pub(crate) fn dump(node: calcvba_syntax::SyntaxNode<'_>, depth: usize, out: &mut String) {
    use calcvba_syntax::SyntaxElement;
    for child in node.children() {
        match child {
            SyntaxElement::Node(n) => {
                out.push_str(&format!(
                    "{}{:?} {:?}\n",
                    "  ".repeat(depth),
                    n.kind(),
                    n.text_range()
                ));
                dump(n, depth + 1, out);
            }
            SyntaxElement::Token(t) => {
                if !t.kind.is_trivia() {
                    out.push_str(&format!(
                        "{}{:?} {:?}\n",
                        "  ".repeat(depth),
                        t.kind,
                        t.text
                    ));
                }
            }
        }
    }
}

#[cfg(test)]
mod dump_tests {
    #[test]
    #[ignore]
    fn dump_cst() {
        let src = std::env::var("CST").unwrap_or_default();
        let parse = calcvba_syntax::parse(&src);
        let mut out = String::new();
        super::dump(parse.syntax(), 0, &mut out);
        println!("{out}");
        println!("{:?}", parse.errors());
    }
}
