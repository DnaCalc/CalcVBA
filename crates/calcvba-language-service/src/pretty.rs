//! Pretty listing, as the VBE does it to the lines it takes in.
//!
//! The VBE pretty-lists every line it is given: a line typed into a code
//! pane, and text given through `CodeModule.AddFromString`, `InsertLines` or
//! `ReplaceLine` alike. What it does, as observed in Excel 365's VBE (build
//! 20625, 2026-12-09, lane vbe1; the recorded cases are this crate's tests in
//! `tests/it/pretty.rs`):
//!
//! - A keyword takes its own case (`dim` -> `Dim`, `#end if` -> `#End If`)
//!   and `endif` becomes `End If`.
//! - Spaces go where it puts them: around a binary operator (`x=x-1` ->
//!   `x = x - 1`), after `,`, `;` and a `:` that ends a statement; none after
//!   `(` or around `.`, and none before `(` after a name or before `)`, `,`,
//!   `;` or `:`. A run of spaces after a declaration's keyword becomes one
//!   (`dim  counter` -> `Dim counter`); a run before a later token keeps that
//!   token's column (`counter   as long` keeps `As` where it was).
//! - Indentation is kept, and the lines keep their text otherwise.
//!
//! Spacing the VBE was not seen to change is left as written: a space is
//! inserted only where it was seen to insert one, and removed only where it
//! was seen to remove one.
//!
//! One spelling per name, across the project: a name declared on the lines
//! (by `Dim`, `Const`, a procedure, a parameter, a `Type` or `Enum`, a field,
//! a member or a label) gives that spelling to every use of the name in the
//! project, also where the name means something else. Any other name takes
//! the spelling the project already has for it (its declaration's, else the
//! VBA library's, else its uses'), and a name new to the project keeps its
//! own.

use std::collections::{BTreeSet, HashMap, HashSet};

use calcvba_symbol::model::fold_identifier;
use calcvba_syntax::{SyntaxKind, SyntaxNode};

use crate::rename::TextEdit;
use crate::text::TextRange;
use crate::workspace::{ModuleId, Solution};

impl Solution {
    /// The edits that pretty-list the lines of `module` that `ranges` touch
    /// (each extended over its line continuations), as the VBE does to lines
    /// it takes in: on those lines and, for a name they declare, across the
    /// module's project. Lines between the ranges are not listed. A file
    /// another project includes too has one text, so the edits to it are
    /// made in each module read from it that has the text edited (cvr1
    /// 15:29 finding 7). Ranges are this snapshot's; none when nothing
    /// changes.
    pub fn pretty_list(&self, module: ModuleId, ranges: &[TextRange]) -> Vec<TextEdit> {
        let (Some(text), Some(project)) = (self.module_text(module), self.module_project(module))
        else {
            return Vec::new();
        };
        let regions = regions(text, ranges);
        if regions.is_empty() {
            return Vec::new();
        }
        let in_regions = |range: TextRange| regions.iter().any(|r| r.contains_range(range));
        let modules = self.modules(project);
        let declared: HashMap<ModuleId, HashSet<u32>> = modules
            .iter()
            .map(|m| (*m, self.declaration_offsets(*m)))
            .collect();

        // What the project spells each name as, apart from these lines: its
        // own and its modules' names, the referenced libraries' names, then
        // its declarations and uses.
        let mut existing = Spellings::default();
        for name in std::iter::once(self.project_name(project))
            .chain(modules.iter().filter_map(|m| self.module_name(*m)))
        {
            existing.library(name);
        }
        if let Ok(env) = &self.analysis(project).env {
            for name in env.library_spellings() {
                existing.library(&name);
            }
        }
        for m in &modules {
            let Some(module_text) = self.module_text(*m) else {
                continue;
            };
            for name in names(module_text, 0, &declared[m]) {
                if *m != module || !in_regions(name.range) {
                    existing.note(&name);
                }
            }
        }

        // These lines' names, in order: a declaration sets its name's spelling,
        // a name new to the project keeps the spelling it first has.
        let mut here = Spellings::default();
        let mut recased = HashSet::new();
        for region in &regions {
            let lines = &text[region.start as usize..region.end as usize];
            for name in names(lines, region.start, &declared[&module]) {
                if name.declared {
                    recased.insert(name.folded.clone());
                    here.note(&name);
                } else if existing.spelling(&name.folded, false).is_none()
                    && library_spelling(&name.text).is_none()
                {
                    here.note(&name);
                }
            }
        }
        let spell = |folded: &str, member: bool| -> Option<(bool, String)> {
            here.declared(folded)
                .map(|s| (true, s))
                .or_else(|| existing.spelling(folded, member))
                .or_else(|| here.spelling(folded, member))
        };

        let mut edits = Vec::new();
        for region in &regions {
            let lines = &text[region.start as usize..region.end as usize];
            edits.extend(
                list_lines(lines, &spell)
                    .into_iter()
                    .map(|(range, new_text)| TextEdit {
                        module,
                        range: TextRange::new(range.start + region.start, range.end + region.start),
                        new_text,
                    }),
            );
        }

        // A declaration on these lines re-cases its name everywhere.
        for m in &modules {
            let Some(module_text) = self.module_text(*m) else {
                continue;
            };
            for name in names(module_text, 0, &declared[m]) {
                if !recased.contains(&name.folded) || (*m == module && in_regions(name.range)) {
                    continue;
                }
                if let Some(spelling) = here.declared(&name.folded)
                    && spelling != name.text
                {
                    edits.push(TextEdit {
                        module: *m,
                        range: name.range,
                        new_text: spelling,
                    });
                }
            }
        }
        self.link_edits(&mut edits);
        edits.sort();
        edits
    }

    /// Add to `edits` the same edits in each other module read from an
    /// edited module's file, when it has the edited module's text.
    fn link_edits(&self, edits: &mut Vec<TextEdit>) {
        let edited: BTreeSet<ModuleId> = edits.iter().map(|edit| edit.module).collect();
        for module in edited {
            for other in self.linked_modules(module) {
                if self.module_text(other) != self.module_text(module) {
                    continue;
                }
                let linked: Vec<TextEdit> = edits
                    .iter()
                    .filter(|edit| edit.module == module)
                    .map(|edit| TextEdit {
                        module: other,
                        ..edit.clone()
                    })
                    .collect();
                edits.extend(linked);
            }
        }
    }

    /// This solution with [`pretty_list`](Self::pretty_list)'s edits made,
    /// and the edits.
    pub fn with_pretty_listing(
        &self,
        module: ModuleId,
        ranges: &[TextRange],
    ) -> (Solution, Vec<TextEdit>) {
        let edits = self.pretty_list(module, ranges);
        if edits.is_empty() {
            return (self.clone(), edits);
        }
        (self.with_edits(&edits), edits)
    }

    /// Where `module` declares a name: the offset of each declared name.
    fn declaration_offsets(&self, module: ModuleId) -> HashSet<u32> {
        let mut out = HashSet::new();
        if let Some(parse) = self.module_parse(module) {
            declaration_names(parse.parse.syntax(), &mut out);
        }
        out
    }
}

/// The lines of `new` that are not lines of `old`: each run of lines a line
/// diff finds inserted or changed, as a range in `new` (line breaks not
/// included). None when `new` only lost lines.
pub fn changed_ranges(old: &str, new: &str) -> Vec<TextRange> {
    let old_lines = line_spans(old);
    let new_lines = line_spans(new);
    let head = old_lines
        .iter()
        .zip(&new_lines)
        .take_while(|(a, b)| a.1 == b.1)
        .count();
    let tail = old_lines[head..]
        .iter()
        .rev()
        .zip(new_lines[head..].iter().rev())
        .take_while(|(a, b)| a.1 == b.1)
        .count();
    let a: Vec<&str> = old_lines[head..old_lines.len() - tail]
        .iter()
        .map(|l| l.1)
        .collect();
    let b = &new_lines[head..new_lines.len() - tail];
    let kept = common_lines(&a, &b.iter().map(|l| l.1).collect::<Vec<_>>());
    let mut out: Vec<TextRange> = Vec::new();
    let mut previous_changed = false;
    for (line, kept) in b.iter().zip(kept) {
        let range = TextRange::new(line.0 as u32, (line.0 + line.1.len()) as u32);
        match out.last_mut() {
            Some(last) if previous_changed && !kept => {
                *last = TextRange::new(last.start, range.end);
            }
            _ if !kept => out.push(range),
            _ => {}
        }
        previous_changed = !kept;
    }
    out
}

/// Each line of `text`: its start and its content without the line break
/// (CRLF, CR or LF); text that ends in a break ends in an empty line.
fn line_spans(text: &str) -> Vec<(usize, &str)> {
    use calcvba_syntax::lines::{line_end, next_line_start};
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut start = 0;
    loop {
        let end = line_end(bytes, start);
        out.push((start, &text[start..end]));
        if end == text.len() {
            return out;
        }
        start = next_line_start(bytes, end);
    }
}

/// For each line of `b`, whether a longest common subsequence of `a` and
/// `b` keeps it. Past a size where that costs too much, none.
fn common_lines(a: &[&str], b: &[&str]) -> Vec<bool> {
    const MAX_CELLS: usize = 4_000_000;
    let mut kept = vec![false; b.len()];
    if a.is_empty() || b.is_empty() || (a.len() + 1) * (b.len() + 1) > MAX_CELLS {
        return kept;
    }
    let width = b.len() + 1;
    // lcs[i * width + j]: the longest common subsequence of a[i..], b[j..].
    let mut lcs = vec![0u32; (a.len() + 1) * width];
    for i in (0..a.len()).rev() {
        for j in (0..b.len()).rev() {
            lcs[i * width + j] = if a[i] == b[j] {
                lcs[(i + 1) * width + j + 1] + 1
            } else {
                lcs[(i + 1) * width + j].max(lcs[i * width + j + 1])
            };
        }
    }
    let (mut i, mut j) = (0, 0);
    while i < a.len() && j < b.len() {
        if a[i] == b[j] {
            kept[j] = true;
            i += 1;
            j += 1;
        } else if lcs[(i + 1) * width + j] >= lcs[i * width + j + 1] {
            i += 1;
        } else {
            j += 1;
        }
    }
    kept
}

/// The logical lines `ranges` touch, in order, overlapping ones joined.
fn regions(text: &str, ranges: &[TextRange]) -> Vec<TextRange> {
    let mut lines: Vec<TextRange> = ranges.iter().map(|r| logical_lines(text, *r)).collect();
    lines.sort_by_key(|r| r.start);
    let mut out: Vec<TextRange> = Vec::new();
    for range in lines {
        match out.last_mut() {
            Some(last) if range.start <= last.end => {
                *last = TextRange::new(last.start, last.end.max(range.end));
            }
            _ => out.push(range),
        }
    }
    out
}

/// The whole lines `range` touches, extended over line continuations, up to
/// the last line's break. A range that ends at a line's start does not
/// take that line.
fn logical_lines(text: &str, range: TextRange) -> TextRange {
    use calcvba_syntax::lines::{line_end, line_start, next_line_start, previous_line_start};
    let bytes = text.as_bytes();
    let continues = |end: usize| text[..end].trim_end_matches([' ', '\t']).ends_with(" _");
    let mut start = line_start(bytes, range.start as usize);
    while let Some(previous) = previous_line_start(bytes, start) {
        if continues(line_end(bytes, previous)) {
            start = previous;
        } else {
            break;
        }
    }
    let mut last = (range.end as usize).min(text.len()).max(start);
    if range.end > range.start && last > start && matches!(bytes[last - 1], b'\r' | b'\n') {
        last -= 1;
    }
    let mut end = line_end(bytes, line_start(bytes, last));
    while continues(end) && end < text.len() {
        let next = next_line_start(bytes, end);
        if next >= text.len() {
            end = text.len();
            break;
        }
        end = line_end(bytes, next);
    }
    TextRange::new(start as u32, end as u32)
}

/// One name in a text: an identifier, or a keyword a declaration uses as a
/// name or that names a member.
struct Name {
    range: TextRange,
    text: String,
    folded: String,
    declared: bool,
}

/// The names in `text` (whose first byte is at `base` in its module), given
/// the module offsets where names are declared.
fn names(text: &str, base: u32, declared: &HashSet<u32>) -> Vec<Name> {
    let mut out = Vec::new();
    let mut offset = base;
    let mut after_dot = false;
    for (kind, token) in calcvba_syntax::lexer::tokenize(text) {
        let start = offset;
        offset += token.len() as u32;
        if matches!(
            kind,
            SyntaxKind::Whitespace | SyntaxKind::LineContinuation | SyntaxKind::Eof
        ) {
            continue;
        }
        let is_declared = declared.contains(&start);
        let name_like = kind == SyntaxKind::Ident
            || (kind.is_contextual_name_keyword() && (is_declared || after_dot));
        if name_like && !token.eq_ignore_ascii_case("endif") {
            out.push(Name {
                range: TextRange::new(start, offset),
                text: token.to_string(),
                folded: fold_identifier(token),
                declared: is_declared,
            });
        }
        after_dot = matches!(kind, SyntaxKind::Dot | SyntaxKind::Bang);
    }
    out
}

/// The offsets of the names `node` declares.
fn declaration_names(node: SyntaxNode<'_>, out: &mut HashSet<u32>) {
    let name = match node.kind() {
        SyntaxKind::SubDecl
        | SyntaxKind::FunctionDecl
        | SyntaxKind::PropertyDecl
        | SyntaxKind::DeclareStmt => node.proc_name_token(),
        SyntaxKind::VarDeclarator | SyntaxKind::TypeField | SyntaxKind::EnumMember => {
            node.declarator_name()
        }
        SyntaxKind::Param => node.child_tokens().into_iter().find(|t| {
            matches!(t.kind, SyntaxKind::Ident | SyntaxKind::BracketedIdent)
                || t.kind.is_contextual_name_keyword()
        }),
        SyntaxKind::TypeBlock
        | SyntaxKind::EnumBlock
        | SyntaxKind::EventDecl
        | SyntaxKind::LabelStmt => node
            .child_tokens()
            .into_iter()
            .find(|t| matches!(t.kind, SyntaxKind::Ident | SyntaxKind::BracketedIdent)),
        _ => None,
    };
    if let Some(name) = name {
        out.insert(name.offset);
    }
    for child in node.child_nodes() {
        declaration_names(child, out);
    }
}

/// Where a spelling comes from, weakest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Source {
    Used,
    Library,
    Declared,
}

/// One spelling per folded name, the strongest seen first.
#[derive(Default)]
struct Spellings {
    names: HashMap<String, (Source, String)>,
}

impl Spellings {
    fn note(&mut self, name: &Name) {
        let source = if name.declared {
            Source::Declared
        } else {
            Source::Used
        };
        self.set(&name.folded, source, &name.text);
    }

    fn library(&mut self, name: &str) {
        self.set(&fold_identifier(name), Source::Library, name);
    }

    /// A declaration replaces any spelling; otherwise the first of the
    /// strongest source stays.
    fn set(&mut self, folded: &str, source: Source, text: &str) {
        match self.names.get(folded) {
            Some((held, _)) if *held > source => {}
            Some((held, _)) if *held == source && source != Source::Declared => {}
            _ => {
                self.names
                    .insert(folded.to_string(), (source, text.to_string()));
            }
        }
    }

    fn declared(&self, folded: &str) -> Option<String> {
        self.names
            .get(folded)
            .filter(|(source, _)| *source == Source::Declared)
            .map(|(_, text)| text.clone())
    }

    /// The spelling of a name, and whether a declaration gives it: a
    /// declaration's, else the library's or a keyword's, else a use's.
    fn spelling(&self, folded: &str, member: bool) -> Option<(bool, String)> {
        if let Some(declared) = self.declared(folded) {
            return Some((true, declared));
        }
        let held = self.names.get(folded);
        if let Some((Source::Library, text)) = held {
            return Some((false, text.clone()));
        }
        if let Some(library) = library_spelling(folded) {
            return Some((false, library.to_string()));
        }
        if !member && let Some(keyword) = keyword_name_spelling(folded) {
            return Some((false, keyword.to_string()));
        }
        held.map(|(_, text)| (false, text.clone()))
    }
}

/// A name's spelling in the VBA library: its functions, objects, classes,
/// constants and members, and the conditional compilation constants.
fn library_spelling(name: &str) -> Option<&'static str> {
    crate::resolve::vba_library_spelling(name)
        .or_else(|| {
            crate::resolve::VBA_LIBRARY_MEMBERS
                .iter()
                .copied()
                .find(|m| m.eq_ignore_ascii_case(name))
        })
        .or_else(|| {
            ["VBA6", "VBA7", "Win16", "Win32", "Win64", "Mac"]
                .into_iter()
                .find(|m| m.eq_ignore_ascii_case(name))
        })
}

/// Words the parser reads as identifiers that the VBA language reference
/// spells as keywords and that are never names: the built-in types and the
/// declaration modifiers.
pub(crate) fn reserved_identifier(name: &str) -> Option<&'static str> {
    [
        "Boolean", "Byte", "Currency", "Date", "Decimal", "Double", "Integer", "Long", "LongLong",
        "LongPtr", "Object", "PtrSafe", "Single", "String", "Variant",
    ]
    .into_iter()
    .find(|k| k.eq_ignore_ascii_case(name))
}

/// Words the VBA language reference spells as keywords that may also be
/// names: a name of the project spells them first.
fn keyword_name_spelling(name: &str) -> Option<&'static str> {
    [
        "Any", "Database", "Global", "Module", "Text", "Unlock", "Put", "Seek", "Width", "Spc",
        "Tab", "Len",
    ]
    .into_iter()
    .find(|k| k.eq_ignore_ascii_case(name))
}

/// The VBA language reference's spelling of a keyword.
fn keyword_spelling(kind: SyntaxKind) -> Option<&'static str> {
    use SyntaxKind::*;
    Some(match kind {
        KwSub => "Sub",
        KwFunction => "Function",
        KwEnd => "End",
        KwIf => "If",
        KwThen => "Then",
        KwElse => "Else",
        KwElseIf => "ElseIf",
        KwFor => "For",
        KwTo => "To",
        KwStep => "Step",
        KwNext => "Next",
        KwDo => "Do",
        KwLoop => "Loop",
        KwWhile => "While",
        KwWend => "Wend",
        KwUntil => "Until",
        KwSelect => "Select",
        KwCase => "Case",
        KwWith => "With",
        KwDim => "Dim",
        KwConst => "Const",
        KwPublic => "Public",
        KwPrivate => "Private",
        KwStatic => "Static",
        KwFriend => "Friend",
        KwGlobal => "Global",
        KwSet => "Set",
        KwLet => "Let",
        KwLSet => "LSet",
        KwRSet => "RSet",
        KwAs => "As",
        KwNew => "New",
        KwNothing => "Nothing",
        KwByRef => "ByRef",
        KwByVal => "ByVal",
        KwOptional => "Optional",
        KwParamArray => "ParamArray",
        KwProperty => "Property",
        KwGet => "Get",
        KwDeclare => "Declare",
        KwLib => "Lib",
        KwAlias => "Alias",
        KwType => "Type",
        KwEnum => "Enum",
        KwEvent => "Event",
        KwRaiseEvent => "RaiseEvent",
        KwWithEvents => "WithEvents",
        KwImplements => "Implements",
        KwGoTo => "GoTo",
        KwGoSub => "GoSub",
        KwReturn => "Return",
        KwCall => "Call",
        KwExit => "Exit",
        KwOn => "On",
        KwError => "Error",
        KwResume => "Resume",
        KwErase => "Erase",
        KwReDim => "ReDim",
        KwPreserve => "Preserve",
        KwOption => "Option",
        KwExplicit => "Explicit",
        KwBase => "Base",
        KwCompare => "Compare",
        KwAttribute => "Attribute",
        KwMe => "Me",
        KwTrue => "True",
        KwFalse => "False",
        KwEmpty => "Empty",
        KwNull => "Null",
        KwNot => "Not",
        KwAnd => "And",
        KwOr => "Or",
        KwXor => "Xor",
        KwMod => "Mod",
        KwLike => "Like",
        KwIs => "Is",
        KwTypeOf => "TypeOf",
        KwAddressOf => "AddressOf",
        KwImp => "Imp",
        KwEqv => "Eqv",
        KwDebug => "Debug",
        KwStop => "Stop",
        KwEach => "Each",
        KwIn => "In",
        KwPrint => "Print",
        KwOpen => "Open",
        KwClose => "Close",
        KwInput => "Input",
        KwOutput => "Output",
        KwAppend => "Append",
        KwBinary => "Binary",
        KwRandom => "Random",
        KwAccess => "Access",
        KwRead => "Read",
        KwWrite => "Write",
        KwLock => "Lock",
        KwShared => "Shared",
        KwLine => "Line",
        KwName => "Name",
        _ => return None,
    })
}

fn is_binary_operator(kind: SyntaxKind) -> bool {
    use SyntaxKind::*;
    matches!(
        kind,
        Plus | Minus
            | Star
            | Slash
            | Backslash
            | Caret
            | Ampersand
            | Eq
            | Lt
            | Gt
            | LtEq
            | GtEq
            | LtGt
    )
}

fn is_literal(kind: SyntaxKind) -> bool {
    use SyntaxKind::*;
    matches!(
        kind,
        IntLiteral | FloatLiteral | HexLiteral | OctLiteral | StringLiteral | DateLiteral
    )
}

fn is_word(kind: SyntaxKind) -> bool {
    matches!(kind, SyntaxKind::Ident | SyntaxKind::BracketedIdent)
        || kind.is_keyword()
        || is_literal(kind)
}

/// Whether a token ends an operand, so that `-` after it subtracts and `(`
/// after it indexes or calls. A keyword that may be a name (`Print`, `Name`)
/// is one only as a member name.
fn ends_operand(previous: Previous) -> bool {
    use SyntaxKind::*;
    matches!(
        previous.kind,
        Ident
            | BracketedIdent
            | TypeSuffix
            | RParen
            | KwMe
            | KwTrue
            | KwFalse
            | KwNothing
            | KwEmpty
            | KwNull
    ) || is_literal(previous.kind)
        || (previous.kind.is_contextual_name_keyword() && previous.member)
}

/// The space the VBE puts between two tokens of a statement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Space {
    /// None: a space written there is left (it was not seen to remove one).
    None,
    /// One space: inserted where there is none.
    One,
    /// Not observed: as written.
    AsWritten,
}

#[derive(Debug, Clone, Copy)]
struct Previous {
    kind: SyntaxKind,
    unary: bool,
    /// The statement's first token.
    first: bool,
    /// A name after `.` or `!`.
    member: bool,
}

fn space_between(previous: Previous, next: SyntaxKind, next_unary: bool) -> Space {
    use SyntaxKind::*;
    let prev = previous.kind;
    if next == TypeSuffix || matches!(prev, Hash | LParen | Dot | Bang) {
        return Space::None;
    }
    if matches!(next, Comma | Semicolon | RParen | Colon) {
        return Space::None;
    }
    if next == ColonEq || prev == ColonEq {
        return Space::AsWritten;
    }
    if previous.unary {
        return Space::None;
    }
    if (is_binary_operator(next) && !next_unary) || is_binary_operator(prev) {
        return Space::One;
    }
    if matches!(prev, Comma | Semicolon | Colon) {
        return Space::One;
    }
    if matches!(next, Dot | Bang | LParen) {
        return if (ends_operand(previous) || prev.is_contextual_name_keyword())
            && !(next == LParen && is_literal(prev))
        {
            Space::None
        } else {
            Space::AsWritten
        };
    }
    if (is_word(prev) || prev == RParen || prev == TypeSuffix) && is_word(next) {
        return Space::One;
    }
    Space::AsWritten
}

/// Whether a run of spaces after `previous` becomes one: after the keyword
/// that starts a declaration.
fn collapses_after(previous: Previous) -> bool {
    use SyntaxKind::*;
    previous.first
        && matches!(
            previous.kind,
            KwDim | KwStatic | KwPublic | KwPrivate | KwConst
        )
}

/// A name's spelling, and whether a declaration gives it, from the folded
/// name and whether it names a member.
type Speller<'a> = dyn Fn(&str, bool) -> Option<(bool, String)> + 'a;

/// The pretty-listed form of `lines` (whole lines), as edits of `lines`:
/// each a range of `lines` and its new text.
fn list_lines(lines: &str, spell: &Speller<'_>) -> Vec<(TextRange, String)> {
    let mut edits: Vec<(TextRange, String)> = Vec::new();
    let mut push = |start: usize, end: usize, original: &str, new_text: String| {
        if original == new_text {
            return;
        }
        match edits.last_mut() {
            Some((range, text)) if range.end as usize == start => {
                range.end = end as u32;
                text.push_str(&new_text);
            }
            _ => edits.push((TextRange::new(start as u32, end as u32), new_text)),
        }
    };
    let tokens = calcvba_syntax::lexer::tokenize(lines);
    let mut offset = 0usize;
    // Columns (in characters) in the original and in the listed text.
    let mut column = 0usize;
    let mut out_column = 0usize;
    let mut previous: Option<Previous> = None;
    let mut statement_start = true;
    let mut after_dot = false;
    // The whitespace since the last token: its start offset and text.
    let mut pending: Option<(usize, &str)> = None;
    // A line break, comment or continuation since the last token: the
    // whitespace before the next stays as written.
    let mut verbatim = true;
    // The space after a dropped `Global`, already listed.
    let mut skip_space = false;

    // A column starts again after a line break (CRLF, CR or LF).
    let advance = |column: &mut usize, text: &str| match text.rfind(['\r', '\n']) {
        Some(i) => *column = text[i + 1..].chars().count(),
        None => *column += text.chars().count(),
    };

    for (index, &(kind, text)) in tokens.iter().enumerate() {
        let start = offset;
        offset += text.len();
        if std::mem::take(&mut skip_space) {
            continue;
        }
        // Excel's VBE drops `Global` before a Type, an Enum, a procedure or a Declare as the
        // line is entered (dc-64fro, vbe2): `Global Sub GS()` lists as `Sub GS()`.
        if statement_start
            && kind == SyntaxKind::Ident
            && text.eq_ignore_ascii_case("global")
            && let Some(&(SyntaxKind::Whitespace, space)) = tokens.get(index + 1)
            && tokens.get(index + 2).is_some_and(|(next, _)| {
                matches!(
                    next,
                    SyntaxKind::KwType
                        | SyntaxKind::KwEnum
                        | SyntaxKind::KwSub
                        | SyntaxKind::KwFunction
                        | SyntaxKind::KwProperty
                        | SyntaxKind::KwDeclare
                )
            })
        {
            let end = offset + space.len();
            // The indentation before `Global` stays before the keyword after it.
            let (from, kept) = pending.take().unwrap_or((start, ""));
            push(from, end, &lines[from..end], kept.to_string());
            advance(&mut out_column, kept);
            advance(&mut column, text);
            advance(&mut column, space);
            skip_space = true;
            continue;
        }
        match kind {
            SyntaxKind::Whitespace => {
                pending = Some((start, text));
                advance(&mut column, text);
                continue;
            }
            SyntaxKind::Eof => break,
            SyntaxKind::Newline | SyntaxKind::Comment | SyntaxKind::LineContinuation => {
                if let Some((_, ws)) = pending.take() {
                    advance(&mut out_column, ws);
                }
                advance(&mut column, text);
                advance(&mut out_column, text);
                verbatim = true;
                if kind != SyntaxKind::LineContinuation {
                    previous = None;
                    statement_start = true;
                    after_dot = false;
                }
                continue;
            }
            _ => {}
        }
        let token_column = column;
        advance(&mut column, text);
        // A sign: `-` where no operand ends before it, or written as an
        // argument's (`Foo -1`, `Debug.Print -1`: a space after a name and
        // none after the sign).
        let unary = matches!(kind, SyntaxKind::Plus | SyntaxKind::Minus)
            && previous.is_none_or(|p| {
                p.unary
                    || !ends_operand(p)
                    || (pending.is_some()
                        && (matches!(p.kind, SyntaxKind::Ident | SyntaxKind::TypeSuffix)
                            || p.kind.is_contextual_name_keyword())
                        && tokens
                            .get(index + 1)
                            .is_some_and(|(next, _)| *next != SyntaxKind::Whitespace))
            });

        // The space before the token.
        let written = pending.take();
        let space = match (previous, verbatim) {
            (Some(p), false) => {
                let given = written.map_or("", |(_, ws)| ws);
                // A run of spaces keeps the column of the token after it.
                let keep_column = || {
                    if given.contains('\t') || given.len() <= 1 || token_column <= out_column {
                        given.to_string()
                    } else {
                        " ".repeat(token_column - out_column)
                    }
                };
                match space_between(p, kind, unary) {
                    Space::None if given.is_empty() => String::new(),
                    Space::One if given.is_empty() || given == " " => " ".to_string(),
                    Space::One if collapses_after(p) && !given.contains('\t') => " ".to_string(),
                    Space::AsWritten => given.to_string(),
                    Space::One | Space::None => keep_column(),
                }
            }
            _ => written.map_or(String::new(), |(_, ws)| ws.to_string()),
        };
        match written {
            Some((ws_start, ws)) => push(ws_start, start, ws, space.clone()),
            None if !space.is_empty() => push(start, start, "", space.clone()),
            None => {}
        }
        advance(&mut out_column, &space);

        // The token.
        let folded = fold_identifier(text);
        let member = after_dot;
        let new_text = if kind == SyntaxKind::Ident && !member && folded == "endif" {
            "End If".to_string()
        } else if kind == SyntaxKind::Ident {
            reserved_identifier(text)
                .filter(|_| !member)
                .map(str::to_string)
                .or_else(|| spell(&folded, member).map(|(_, s)| s))
                .unwrap_or_else(|| text.to_string())
        } else if kind.is_contextual_name_keyword() {
            // A keyword that may be a name: a declaration's spelling, a
            // member name's, else the keyword's.
            match spell(&folded, member) {
                Some((declared, spelling)) if declared || member => spelling,
                _ => keyword_spelling(kind).unwrap_or(text).to_string(),
            }
        } else if let Some(keyword) = keyword_spelling(kind) {
            keyword.to_string()
        } else {
            text.to_string()
        };
        advance(&mut out_column, &new_text);
        push(start, offset, text, new_text);

        previous = Some(Previous {
            kind,
            unary,
            first: statement_start,
            member,
        });
        statement_start = kind == SyntaxKind::Colon;
        after_dot = matches!(kind, SyntaxKind::Dot | SyntaxKind::Bang);
        verbatim = false;
    }
    edits
}
