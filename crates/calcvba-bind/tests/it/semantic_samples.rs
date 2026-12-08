//! The semantic model over CalcVBA's sample projects: each analyzes without
//! errors, and every name written in them answers symbol-at-position, either
//! as a use the binder linked or as a declaration.

use std::path::{Path, PathBuf};

use calcvba_bind::{SemanticModel, analyze_program};
use calcvba_symbol::manifest::SymbolProjectManifest;
use calcvba_symbol::portability::Mode;
use calcvba_symbol::provider::CatalogTypeLibResolver;
use calcvba_syntax::{SyntaxElement, SyntaxKind, SyntaxNode, SyntaxToken};

fn sample_projects() -> Vec<PathBuf> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples");
    let mut found = Vec::new();
    let mut dirs = vec![root];
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(&dir).expect("examples").flatten() {
            let path = entry.path();
            if path.is_dir() {
                dirs.push(path);
            } else if path.extension().is_some_and(|e| e == "basproj") {
                found.push(path);
            }
        }
    }
    found.sort();
    found
}

fn entry_manifest(path: &Path) -> SymbolProjectManifest {
    calcvba_project::load_project_closure(path)
        .unwrap_or_else(|e| panic!("{}: {e}", path.display()))
        .pop()
        .expect("the entry project")
}

/// Built-in type names (`As Long`) and `PtrSafe`, which the lexer reads as
/// identifiers but name no symbol.
const NOT_SYMBOLS: &[&str] = &[
    "any", "boolean", "byte", "currency", "date", "decimal", "double", "integer", "long",
    "longlong", "longptr", "object", "single", "string", "variant", "ptrsafe",
];

/// The name tokens a reader could put the caret on: identifiers, outside
/// attribute and option lines, other than built-in type names.
fn names<'a>(node: SyntaxNode<'a>, out: &mut Vec<SyntaxToken<'a>>) {
    if matches!(
        node.kind(),
        SyntaxKind::AttributeStmt | SyntaxKind::OptionStmt
    ) {
        return;
    }
    for child in node.children() {
        match child {
            SyntaxElement::Token(token)
                if matches!(token.kind, SyntaxKind::Ident | SyntaxKind::BracketedIdent)
                    && !NOT_SYMBOLS.contains(&token.text.to_ascii_lowercase().as_str()) =>
            {
                out.push(token)
            }
            SyntaxElement::Node(child) => names(child, out),
            SyntaxElement::Token(_) => {}
        }
    }
}

fn unanswered(model: &SemanticModel, manifest: &SymbolProjectManifest) -> Vec<String> {
    let mut misses = Vec::new();
    for module in &manifest.modules {
        let parse = calcvba_syntax::parse(&module.source);
        let mut tokens = Vec::new();
        names(parse.syntax(), &mut tokens);
        for token in tokens {
            if model
                .symbol_at(&manifest.project_name, &module.module_name, token.offset)
                .is_none()
            {
                let line_start = module.source[..token.offset as usize]
                    .rfind('\n')
                    .map_or(0, |i| i + 1);
                let line_end = module.source[token.offset as usize..]
                    .find('\n')
                    .map_or(module.source.len(), |i| token.offset as usize + i);
                misses.push(format!(
                    "{} `{}` in `{}`",
                    module.module_name,
                    token.text,
                    module.source[line_start..line_end].trim()
                ));
            }
        }
    }
    misses
}

/// A name as compared: unbracketed, without a type-declaration character,
/// folded.
fn plain(name: &str) -> String {
    name.trim_start_matches('[')
        .trim_end_matches(']')
        .trim_end_matches(['$', '%', '&', '!', '#', '@', '^'])
        .to_ascii_lowercase()
}

/// References whose token does not spell the name of the symbol it links to.
fn misnamed(model: &SemanticModel, manifest: &SymbolProjectManifest) -> Vec<String> {
    let mut out = Vec::new();
    for reference in &model.references {
        let Some(module) = manifest.modules.iter().find(|m| {
            m.module_name
                .eq_ignore_ascii_case(&reference.location.module)
        }) else {
            out.push(format!("{:?}: no such module", reference.location));
            continue;
        };
        let span = reference.location.span;
        let text = &module.source[span.start as usize..span.end as usize];
        let symbol = model
            .symbol(&reference.symbol)
            .expect("a referenced symbol");
        if plain(text) != plain(&symbol.name) {
            out.push(format!(
                "{} `{text}` -> {} ({})",
                module.module_name, symbol.key, symbol.name
            ));
        }
    }
    out
}

#[test]
fn every_reference_in_the_sample_projects_spells_its_symbol() {
    let mut report = Vec::new();
    for path in sample_projects() {
        let manifest = entry_manifest(&path);
        let model = analyze_program(&manifest, &CatalogTypeLibResolver, Mode::Native);
        for miss in misnamed(&model, &manifest) {
            report.push(format!(
                "{}: {miss}",
                path.file_name().unwrap().to_string_lossy()
            ));
        }
    }
    assert!(report.is_empty(), "{}", report.join("\n"));
}

#[test]
fn every_name_in_the_sample_projects_answers_symbol_at() {
    let mut report = Vec::new();
    let mut total_misses = 0;
    for path in sample_projects() {
        let manifest = entry_manifest(&path);
        let model = analyze_program(&manifest, &CatalogTypeLibResolver, Mode::Native);
        assert!(
            model.errors.is_empty(),
            "{}: {:?}",
            path.display(),
            model.errors
        );
        let misses = unanswered(&model, &manifest);
        total_misses += misses.len();
        report.push(format!(
            "{}: {} references, {} symbols, {} unanswered:\n  {}",
            path.file_name().unwrap().to_string_lossy(),
            model.references.len(),
            model.symbols.len(),
            misses.len(),
            misses.join("\n  ")
        ));
    }
    eprintln!("{}", report.join("\n"));
    assert_eq!(total_misses, 0, "{}", report.join("\n"));
}
