//! Source facts for debug compilations: statement spans, procedure spans and the variables
//! each procedure can see by name.

use calcvba_bundle::source::{
    CoreSourceMap, ProcSource, SourceModule, SourceRecord, SourceSlot, SourceSpan, SourceVariable,
    SourceVariableKind,
};
use calcvba_bundle::vartype::VarTypeRef;
use calcvba_symbol::manifest::{ModuleKind, SymbolProjectManifest};
use calcvba_symbol::model::{SymbolImpl, SymbolKind};
use calcvba_symbol::provider::ResolutionEnvironment;
use calcvba_syntax::{SyntaxElement, SyntaxKind, SyntaxNode};

use crate::ids::{IdAllocator, ProcInfo};
use crate::proc::BoundProcBody;
use crate::semantic::TextMap;

/// The span of a statement as a debugger shows it: its significant tokens up to the end of
/// its first line. A block statement (`If … Then`, `For …`, `Select Case …`, `With …`) stops
/// before its body; a line continuation keeps the statement going.
pub(crate) fn statement_span(node: SyntaxNode<'_>) -> Option<(u32, u32)> {
    let mut range = None;
    header_tokens(node, &mut range);
    range
}

/// Extend `range` over `node`'s significant tokens until a body or line end; `true` once
/// stopped.
fn header_tokens(node: SyntaxNode<'_>, range: &mut Option<(u32, u32)>) -> bool {
    for child in node.children() {
        match child {
            SyntaxElement::Token(token) => {
                // A `:` ends the statement (`Sub F(): x = 1: End Sub`).
                if matches!(token.kind, SyntaxKind::Newline | SyntaxKind::Colon) {
                    return true;
                }
                if token.kind.is_trivia() {
                    continue;
                }
                let end = token.offset + token.text.len() as u32;
                let start = range.map_or(token.offset, |(start, _)| start);
                *range = Some((start, end));
            }
            SyntaxElement::Node(child) => {
                if matches!(
                    child.kind(),
                    SyntaxKind::Block | SyntaxKind::CaseClause | SyntaxKind::DefaultCaseClause
                ) {
                    return true;
                }
                if header_tokens(child, range) {
                    return true;
                }
            }
        }
    }
    false
}

/// Where the VBE's highlight of each statement of `block` starts, parallel to
/// `block.statements()`: a statement after a `:` on its line starts at that colon, and one after
/// a label on its line starts at the label (`10  y = 8`); `None` for any other statement.
pub(crate) fn statement_leads(block: SyntaxNode<'_>, first: Option<u32>) -> Vec<Option<u32>> {
    let mut leads = Vec::new();
    let mut lead = first;
    for child in block.children() {
        match child {
            SyntaxElement::Token(token) => match token.kind {
                SyntaxKind::Newline => lead = None,
                SyntaxKind::Colon => lead = lead.or(Some(token.offset)),
                _ => {}
            },
            SyntaxElement::Node(node) => {
                if node.kind().is_trivia() || node.kind() == SyntaxKind::Block {
                    continue;
                }
                leads.push(lead);
                lead = match node.kind() {
                    SyntaxKind::LabelStmt => {
                        lead.or_else(|| node.first_significant_token().map(|t| t.offset))
                    }
                    _ => None,
                };
            }
        }
    }
    leads
}

/// The `:` after a procedure's declaration on its line, before its body (`Sub F(): x = 1`).
pub(crate) fn header_colon(decl: SyntaxNode<'_>) -> Option<u32> {
    for child in decl.children() {
        match child {
            SyntaxElement::Token(token) if token.kind == SyntaxKind::Colon => {
                return Some(token.offset);
            }
            SyntaxElement::Token(token) if token.kind == SyntaxKind::Newline => return None,
            SyntaxElement::Node(node) if node.kind() == SyntaxKind::Block => {
                return node.children().into_iter().find_map(|child| match child {
                    SyntaxElement::Token(token) if token.kind == SyntaxKind::Colon => {
                        Some(Some(token.offset))
                    }
                    SyntaxElement::Token(token) if token.kind.is_trivia() => None,
                    _ => Some(None),
                })?;
            }
            _ => {}
        }
    }
    None
}

/// The text after a block statement's body, which the VBE stops on: `End If`, `Next i`,
/// `Loop`, `Loop Until c`, `Wend`, `End Select`, `End With`. `None` for a single-line `If`.
pub(crate) fn tail_span(node: SyntaxNode<'_>) -> Option<(u32, u32)> {
    let children = node.children();
    let body = children.iter().rposition(|child| {
        matches!(child, SyntaxElement::Node(n) if matches!(
            n.kind(),
            SyntaxKind::Block
                | SyntaxKind::ElseIfClause
                | SyntaxKind::ElseClause
                | SyntaxKind::CaseClause
                | SyntaxKind::DefaultCaseClause
        ))
    })?;
    let mut range: Option<(u32, u32)> = None;
    let colon = match &children[body] {
        SyntaxElement::Node(body) => trailing_colon(*body),
        SyntaxElement::Token(_) => None,
    };
    for child in &children[body + 1..] {
        let (start, end) = match child {
            SyntaxElement::Node(child) => match child.significant_range() {
                Some(range) => range,
                None => continue,
            },
            SyntaxElement::Token(token) if token.kind == SyntaxKind::Newline => break,
            SyntaxElement::Token(token) if token.kind.is_trivia() => continue,
            SyntaxElement::Token(token) => (token.offset, token.offset + token.text.len() as u32),
        };
        range = Some(range.map_or((start, end), |(first, _)| (first, end)));
    }
    range.map(|(start, end)| (colon.unwrap_or(start), end))
}

/// The `:` that ends `node` on the line of the text after it (`…: Next`, `…: End Sub`): the
/// VBE's highlight of that text starts there.
fn trailing_colon(node: SyntaxNode<'_>) -> Option<u32> {
    for child in node.children().into_iter().rev() {
        match child {
            SyntaxElement::Token(token) if token.kind == SyntaxKind::Colon => {
                return Some(token.offset);
            }
            SyntaxElement::Token(token)
                if token.kind != SyntaxKind::Newline && token.kind.is_trivia() => {}
            SyntaxElement::Token(_) => return None,
            SyntaxElement::Node(node) => {
                return match node.kind() {
                    SyntaxKind::Block
                    | SyntaxKind::ElseIfClause
                    | SyntaxKind::ElseClause
                    | SyntaxKind::CaseClause
                    | SyntaxKind::DefaultCaseClause => trailing_colon(node),
                    _ => None,
                };
            }
        }
    }
    None
}

/// The `End Sub`/`End Function`/`End Property` after a procedure's body.
pub(crate) fn end_span(decl: SyntaxNode<'_>) -> Option<(u32, u32)> {
    let mut after_body = false;
    let mut range: Option<(u32, u32)> = None;
    for child in decl.children() {
        match child {
            SyntaxElement::Node(node) if node.kind() == SyntaxKind::Block => after_body = true,
            SyntaxElement::Token(token) if after_body && !token.kind.is_trivia() => {
                let end = token.offset + token.text.len() as u32;
                let start = range.map_or(token.offset, |(start, _)| start);
                range = Some((start, end));
            }
            _ => {}
        }
    }
    let colon = decl.body_block().and_then(trailing_colon);
    range.map(|(start, end)| (colon.unwrap_or(start), end))
}

pub(crate) fn proc_source(
    env: &ResolutionEnvironment,
    ids: &IdAllocator,
    info: &ProcInfo,
    decl: SyntaxNode<'_>,
    module: u32,
    bound: &BoundProcBody,
    own: &OwnTexts,
) -> ProcSource {
    let span = |(start, end): (u32, u32)| {
        let (start, end) = own.span(module, start, end);
        SourceSpan { module, start, end }
    };
    let (start, _) = decl.text_range();
    let header = statement_span(decl).unwrap_or((start, start));
    let header = span(header);
    let param_count = info.params.len();
    let local_name = |local: usize| {
        local
            .checked_sub(param_count)
            .and_then(|index| bound.locals.get(index))
            .map(|local| local.name.clone())
            .unwrap_or_default()
    };
    let local_type = |local: usize| {
        local
            .checked_sub(param_count)
            .and_then(|index| bound.locals.get(index))
            .and_then(|local| object_type(env, &local.ty))
    };
    let mut variables = Vec::new();
    for (index, param) in info.params.iter().enumerate() {
        let (name, kind) = if info.me_local.map(|local| local.0) == Some(index) {
            ("Me".to_string(), SourceVariableKind::Me)
        } else {
            (param.name.clone(), SourceVariableKind::Parameter)
        };
        variables.push(SourceVariable {
            name,
            kind,
            slot: SourceSlot::Local(index),
            object_type: object_type(env, &param.ty),
        });
    }
    let mut declared: Vec<usize> = info
        .local_of
        .values()
        .map(|local| local.0)
        .filter(|&local| local >= param_count && Some(local) != info.return_local.map(|l| l.0))
        .collect();
    declared.sort_unstable();
    declared.dedup();
    for local in declared {
        variables.push(SourceVariable {
            name: local_name(local),
            kind: SourceVariableKind::Local,
            slot: SourceSlot::Local(local),
            object_type: local_type(local),
        });
    }
    for local in &bound.implicit_locals {
        variables.push(SourceVariable {
            name: local_name(local.0),
            kind: SourceVariableKind::Implicit,
            slot: SourceSlot::Local(local.0),
            object_type: None,
        });
    }
    let symbols = &env.symbols;
    let mut statics: Vec<(usize, String, Option<String>)> = symbols
        .symbols_in_scope(info.proc_scope)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|id| {
            let symbol = symbols.symbol(id)?;
            if symbol.kind != SymbolKind::StaticLocal {
                return None;
            }
            let global = ids.global_of.get(&id)?;
            let name = symbols.name(symbol.name)?.first_spelling.clone();
            Some((global.0, name, declared_object_type(env, &symbol.imp)))
        })
        .collect();
    statics.sort();
    for (global, name, object_type) in statics {
        variables.push(SourceVariable {
            name,
            kind: SourceVariableKind::Static,
            slot: SourceSlot::Global(global),
            object_type,
        });
    }
    if let Some(result) = info.return_local {
        variables.push(SourceVariable {
            name: info.name.clone(),
            kind: SourceVariableKind::Result,
            slot: SourceSlot::Local(result.0),
            object_type: local_type(result.0),
        });
    }
    ProcSource {
        header,
        end: end_span(decl).map(span),
        variables,
    }
}

/// In a debug compilation, each module's text as written and the map from the text the
/// compiler bound back to it, for the modules the compiler rewrote (its built-in Scripting
/// support replaces `CreateObject` calls), by module index.
#[derive(Default)]
pub(crate) struct OwnTexts(Vec<Option<(String, TextMap)>>);

impl OwnTexts {
    /// `bound` is the project the compiler bound (`env` was built from it), `own` the project
    /// as written.
    pub(crate) fn new(
        env: &ResolutionEnvironment,
        bound: &SymbolProjectManifest,
        own: &SymbolProjectManifest,
    ) -> Self {
        Self(
            env.modules()
                .map(|module| {
                    let bound = bound.modules.get(module.source_index)?;
                    let own = own.modules.get(module.source_index)?;
                    if !own.module_name.eq_ignore_ascii_case(&bound.module_name) {
                        return None;
                    }
                    let map = TextMap::between(&own.source, &bound.source)?;
                    Some((own.source.clone(), map))
                })
                .collect(),
        )
    }

    /// The written-text span of `start..end` in the bound text of module `module`.
    pub(crate) fn span(&self, module: u32, start: u32, end: u32) -> (u32, u32) {
        match self.0.get(module as usize) {
            Some(Some((_, map))) => map.span(start, end),
            _ => (start, end),
        }
    }

    pub(crate) fn text(&self, module: usize) -> Option<&str> {
        self.0.get(module)?.as_ref().map(|(text, _)| text.as_str())
    }
}

pub(crate) fn program_source_map(
    env: &ResolutionEnvironment,
    manifest: &SymbolProjectManifest,
    ids: &IdAllocator,
    mut procs: Vec<Option<ProcSource>>,
    proc_count: usize,
    own: &OwnTexts,
) -> CoreSourceMap {
    procs.resize(proc_count, None);
    let symbols = &env.symbols;
    let mut modules = Vec::new();
    let mut module_variables = Vec::new();
    let mut records = Vec::new();
    for (index, module) in env.modules().enumerate() {
        for node in module.syntax.child_nodes() {
            if node.kind() != SyntaxKind::TypeBlock {
                continue;
            }
            let Some(name) = node.name_token() else {
                continue;
            };
            let fields = node
                .child_nodes()
                .into_iter()
                .filter(|field| field.kind() == SyntaxKind::TypeField)
                .map(|field| {
                    field
                        .declarator_name()
                        .map(|token| identifier_text(token.text))
                        .unwrap_or_default()
                })
                .collect();
            records.push(SourceRecord {
                module: index as u32,
                name: identifier_text(name.text),
                fields,
            });
        }
        let active = module.syntax.text();
        // The manifest unit by position: a source `Attribute VB_Name` can rename the module.
        let original = manifest
            .modules
            .get(module.source_index)
            .map_or(active.as_str(), |unit| unit.source.as_str());
        let mut source_module = SourceModule::new(module.module_name, original, &active);
        // A module the compiler rewrote keeps its lines (the text map needs them), so its
        // inactive lines stand; the revision and line starts are the written text's.
        if let Some(written) = own.text(index) {
            let written = SourceModule::new(module.module_name, written, written);
            source_module.revision = written.revision;
            source_module.line_starts = written.line_starts;
        }
        source_module.class_module = matches!(
            module.module_kind,
            ModuleKind::Class | ModuleKind::Document | ModuleKind::Form
        );
        modules.push(source_module);
        if module.module_kind != ModuleKind::Procedural {
            continue;
        }
        let mut globals: Vec<(usize, String, Option<String>)> = symbols
            .symbols_in_scope(module.module_scope)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|id| {
                let global = ids.global_of.get(&id)?;
                let symbol = symbols.symbol(id)?;
                Some((
                    global.0,
                    symbols.name(symbol.name)?.first_spelling.clone(),
                    declared_object_type(env, &symbol.imp),
                ))
            })
            .collect();
        globals.sort();
        for (global, name, object_type) in globals {
            module_variables.push((
                index as u32,
                SourceVariable {
                    name,
                    kind: SourceVariableKind::Module,
                    slot: SourceSlot::Global(global),
                    object_type,
                },
            ));
        }
    }
    CoreSourceMap {
        modules,
        procs,
        module_variables,
        records,
    }
}

/// An object type as VBA spells it (the binder's type names are folded): a project class's
/// name, a library or referenced project's class as it publishes it, else the last part of
/// the name as written. `None` for a type that is no object or an array of objects.
fn object_type(env: &ResolutionEnvironment, ty: &VarTypeRef) -> Option<String> {
    match ty {
        VarTypeRef::Object(folded) => {
            let name = folded.rsplit('.').next().unwrap_or(folded);
            if name == "object" {
                return Some("Object".into());
            }
            let symbols = &env.symbols;
            let spelled = symbols
                .lookup_name(name)
                .and_then(|id| symbols.name(id))
                .map(|name| name.first_spelling.clone())
                .or_else(|| {
                    env.resolve_extern_class_identity(folded)
                        .map(|(_, class)| class)
                });
            Some(spelled.unwrap_or_else(|| name.to_string()))
        }
        VarTypeRef::Array(element) | VarTypeRef::FixedArray { element, .. } => {
            object_type(env, element).map(|element| format!("{element}()"))
        }
        _ => None,
    }
}

fn declared_object_type(env: &ResolutionEnvironment, imp: &SymbolImpl) -> Option<String> {
    match imp {
        SymbolImpl::DeclaredType(ty) => object_type(env, ty),
        _ => None,
    }
}

/// A name as declared, without the brackets of a bracketed identifier.
fn identifier_text(text: &str) -> String {
    text.strip_prefix('[')
        .and_then(|inner| inner.strip_suffix(']'))
        .unwrap_or(text)
        .to_string()
}
