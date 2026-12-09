//! Debugger input compiled in the scope of a paused procedure: an Immediate-window line or a
//! watch expression, ready for `Vm3::debug_execute`.
//!
//! The input is compiled as the first statements of a copy of the paused procedure, followed by
//! the procedure's `Exit`. The copy keeps the procedure's header and declarations, so names
//! resolve as they do at the stop: parameters, locals, `Me`, the function result, Statics,
//! module variables and every procedure of the project. The whole project is bound again with
//! only that procedure's text changed; the copy is accepted only if everything else came out
//! identical to the linked program, and it is appended to that program as a new function. Its
//! variables are matched to the paused frame's by name.
//!
//! While no VBA runs (the VBE's design mode), [`compile_in_project`] compiles the input as the
//! body of a procedure in a module of its own, added to the project: it sees what the project
//! makes public, and no module's Private members.

use calcvba_bundle::ProcedureKind;
use calcvba_ir::com::extends_interfaces;
use calcvba_ir::elaborate::{ElaborateOptions, elaborate_with_source_map_keeping_interfaces};
use calcvba_ir::source_map::{
    FrameCode, SourceMap, SourceRevision, SourceSlot, SourceVariable, SourceVariableKind,
};
use calcvba_ir::{CalcProgram, FuncId};
use calcvba_symbol::manifest::{ModuleAttributes, ModuleKind, ModuleUnit, SymbolProjectManifest};
use calcvba_symbol::provider::TypeLibResolver;
use calcvba_syntax::SyntaxKind;

use crate::{BindError, LocatedBindError, bind_program_with_source_map_keeping_imports};

/// Debugger input for [`compile_in_frame`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameInput<'a> {
    /// One Immediate-window line: statements (`:`-separated), or `?`/`Print` and a print list.
    Immediate(&'a str),
    /// A watch expression; its value comes back from `Vm3::debug_execute`.
    Watch(&'a str),
}

/// A compile error in debugger input.
#[derive(Debug)]
pub struct InputCompileError {
    /// The compiler's message, with no module or position in it.
    pub message: String,
    /// Byte offset in the input text where the compiler placed the error (an error the input
    /// leaves to a later line is at the input's end), when the compiler placed it.
    pub offset: Option<usize>,
    /// The binder's error, placed in the procedure copy the input was compiled in.
    pub error: Box<LocatedBindError>,
}

impl std::fmt::Display for InputCompileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

/// Why debugger input did not compile.
#[derive(Debug)]
pub enum FrameCompileError {
    /// The input is not valid in the paused procedure (the VBE reports a compile error).
    Compile(InputCompileError),
    /// The input cannot be compiled here (several lines, a procedure without source, input
    /// that needs more than its own procedure to change, ...).
    Unsupported(String),
}

impl std::fmt::Display for FrameCompileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Compile(error) => write!(f, "compile error: {error}"),
            Self::Unsupported(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for FrameCompileError {}

/// The local a watch's value goes to.
const WATCH_VALUE: &str = "CalcVbaWatchValue";

fn unsupported(message: impl Into<String>) -> FrameCompileError {
    FrameCompileError::Unsupported(message.into())
}

/// The statements debugger input stands for inside the procedure.
struct Statements {
    text: String,
    /// The input's statements start at `text[at]`.
    at: usize,
    /// The trimmed input starts at `input[start]` and ends at `input[end]`.
    start: usize,
    end: usize,
    /// The parts of `text[at..]` taken from the input: `(offset there, input offset, length,
    /// copied)`. A part that is not copied stands for the input text at its input offset
    /// (`Debug.Print ` for a `?`).
    parts: Vec<(usize, usize, usize, bool)>,
}

impl Statements {
    /// The input offset for `offset` in the procedure from where `text` starts. The copy
    /// differs from the compiled procedure only by the input, so an error anywhere after it is
    /// the input's: one in the text the input stands for (`Debug.Print`, the watch's
    /// assignment) is placed at the input's start, one after it at its end.
    fn input_offset(&self, offset: usize) -> usize {
        let Some(within) = offset.checked_sub(self.at) else {
            return self.start;
        };
        for &(from, input, len, copied) in &self.parts {
            if within < from + len {
                return if copied {
                    input + within.saturating_sub(from)
                } else {
                    input
                };
            }
        }
        self.end
    }
}

/// An Immediate-window line the VBE refuses ("Invalid in Immediate pane", RUN-ON-WINDOWS
/// Q7b): a statement that declares a variable, or `Debug.Assert`. The offset of the statement.
fn invalid_in_immediate_pane(tokens: &[(SyntaxKind, &str, usize)]) -> Option<usize> {
    let significant: Vec<&(SyntaxKind, &str, usize)> = tokens
        .iter()
        .filter(|(kind, _, _)| !kind.is_trivia())
        .collect();
    let mut statement_start = true;
    for (index, &&(kind, text, offset)) in significant.iter().enumerate() {
        if statement_start {
            let assert = text.eq_ignore_ascii_case("debug")
                && significant
                    .get(index + 1)
                    .is_some_and(|t| t.0 == SyntaxKind::Dot)
                && significant
                    .get(index + 2)
                    .is_some_and(|t| t.1.eq_ignore_ascii_case("assert"));
            if kind == SyntaxKind::KwDim || assert {
                return Some(offset);
            }
        }
        statement_start = matches!(
            kind,
            SyntaxKind::Colon | SyntaxKind::KwThen | SyntaxKind::KwElse
        );
    }
    None
}

/// The parts of an Immediate line: a `?`, or `Print` not followed by `#`, where a statement
/// starts becomes `Debug.Print`; the rest is copied.
fn immediate_parts(
    tokens: &[(SyntaxKind, &str, usize)],
    text: &str,
) -> (String, Vec<(usize, usize, usize, bool)>) {
    let significant: Vec<&(SyntaxKind, &str, usize)> = tokens
        .iter()
        .filter(|(kind, _, _)| !kind.is_trivia())
        .collect();
    let mut out = String::new();
    let mut parts = Vec::new();
    let mut copied_from = 0;
    let mut statement_start = true;
    for (index, &&(kind, token, offset)) in significant.iter().enumerate() {
        let print = statement_start
            && (token == "?"
                || (kind == SyntaxKind::KwPrint
                    && significant
                        .get(index + 1)
                        .is_none_or(|next| next.0 != SyntaxKind::Hash)));
        if print {
            if offset > copied_from {
                parts.push((out.len(), copied_from, offset - copied_from, true));
                out.push_str(&text[copied_from..offset]);
            }
            let replacement = "Debug.Print ";
            parts.push((out.len(), offset, replacement.len(), false));
            out.push_str(replacement);
            copied_from = offset + token.len();
        }
        statement_start = matches!(
            kind,
            SyntaxKind::Colon | SyntaxKind::KwThen | SyntaxKind::KwElse
        );
    }
    if text.len() > copied_from {
        parts.push((out.len(), copied_from, text.len() - copied_from, true));
        out.push_str(&text[copied_from..]);
    }
    (out, parts)
}

fn input_statements(input: FrameInput<'_>) -> Result<Statements, FrameCompileError> {
    let raw = match input {
        FrameInput::Immediate(text) | FrameInput::Watch(text) => text,
    };
    if raw.contains(['\r', '\n']) {
        return Err(unsupported("debugger input is a single line"));
    }
    let text = raw.trim();
    if text.is_empty() {
        return Err(unsupported("no input"));
    }
    let lead = raw.len() - raw.trim_start().len();
    let shift = |parts: Vec<(usize, usize, usize, bool)>| {
        parts
            .into_iter()
            .map(|(from, input, len, copied)| (from, input + lead, len, copied))
            .collect()
    };
    match input {
        FrameInput::Immediate(_) => {
            let mut offset = 0;
            let tokens: Vec<(SyntaxKind, &str, usize)> = calcvba_syntax::lexer::tokenize(text)
                .into_iter()
                .map(|(kind, token)| {
                    offset += token.len();
                    (kind, token, offset - token.len())
                })
                .collect();
            if let Some(at) = invalid_in_immediate_pane(&tokens) {
                return Err(FrameCompileError::Compile(InputCompileError {
                    message: BindError::InvalidInImmediatePane.to_string(),
                    offset: Some(lead + at),
                    error: Box::new(BindError::InvalidInImmediatePane.into()),
                }));
            }
            let (own, parts) = immediate_parts(&tokens, text);
            Ok(Statements {
                text: own,
                at: 0,
                start: lead,
                end: lead + text.len(),
                parts: shift(parts),
            })
        }
        FrameInput::Watch(_) => {
            let prefix = format!("Dim {WATCH_VALUE} As Variant: {WATCH_VALUE} = VBA.Array(");
            Ok(Statements {
                text: format!("{prefix}{text})"),
                at: prefix.len(),
                start: lead,
                end: lead + text.len(),
                parts: shift(vec![(0, 0, text.len(), true)]),
            })
        }
    }
}

/// `source` with its `Option Explicit` line blanked (same length, so offsets keep): the VBE
/// does not apply it to Immediate-window input (RUN-ON-WINDOWS Q7a), whose undeclared names
/// are implicit Empty variables.
fn without_option_explicit(source: &str) -> String {
    let mut out = String::with_capacity(source.len());
    for line in calcvba_syntax::lines::split_inclusive(source) {
        let body = line.trim_end_matches(['\r', '\n']);
        let words: Vec<&str> = body.split_whitespace().collect();
        let explicit = words.len() >= 2
            && words[0].eq_ignore_ascii_case("option")
            && words[1].eq_ignore_ascii_case("explicit")
            && words.get(2).is_none_or(|word| word.starts_with('\''));
        if explicit {
            out.extend(std::iter::repeat_n(' ', body.len()));
            out.push_str(&line[body.len()..]);
        } else {
            out.push_str(line);
        }
    }
    out
}

/// `located`, from binding the copy whose input statements start at byte `start` of the
/// paused procedure's module (named either of `unit_names`), as an error in the input.
fn input_compile_error(
    located: LocatedBindError,
    unit_names: [&str; 2],
    start: usize,
    statements: &Statements,
) -> FrameCompileError {
    use calcvba_symbol::SymbolModelError;
    let message = match &located.error {
        BindError::Symbol(SymbolModelError::Parse { errors, .. }) if !errors.is_empty() => {
            errors[0].message.clone()
        }
        BindError::Parse { message, .. } => message.clone(),
        error => error.to_string(),
    };
    let offset = located
        .site
        .as_ref()
        .filter(|site| {
            unit_names
                .iter()
                .any(|name| site.module.eq_ignore_ascii_case(name))
        })
        .and_then(|site| (site.span.start as usize).checked_sub(start))
        .map(|offset| statements.input_offset(offset));
    FrameCompileError::Compile(InputCompileError {
        message,
        offset,
        error: Box::new(located),
    })
}

/// The interface table of `program`, the input's compilation, which must extend `linked`'s
/// (library interfaces and members only the input uses come after the project's); `program`
/// is left with `linked`'s table, to compare the rest.
fn linked_interfaces(
    program: &mut CalcProgram,
    linked: &CalcProgram,
) -> Result<Vec<calcvba_ir::ComInterface>, FrameCompileError> {
    let interfaces = std::mem::replace(&mut program.com_interfaces, linked.com_interfaces.clone());
    if !extends_interfaces(&interfaces, &linked.com_interfaces) {
        return Err(unsupported(
            "the input's compilation changed the project's library interfaces",
        ));
    }
    Ok(interfaces)
}

fn local_variables(variables: &[SourceVariable]) -> impl Iterator<Item = (&SourceVariable, usize)> {
    variables.iter().filter_map(|variable| match variable.slot {
        SourceSlot::Local(local) => Some((variable, local)),
        SourceSlot::Global(_) => None,
    })
}

/// Compile `input` in the scope of procedure `func` of `linked`, the program a debug
/// compilation of `manifest` produced (`bind_program_with_source_map`, then
/// `elaborate_with_source_map` with `options`) with `map` its source map. In a project with
/// references (`bind_projects_with_source_map`), `manifest` is the paused project's own, which
/// carries its referenced projects' source, and `linked` its program.
pub fn compile_in_frame(
    manifest: &SymbolProjectManifest,
    typelibs: &dyn TypeLibResolver,
    linked: &CalcProgram,
    map: &SourceMap,
    func: FuncId,
    input: FrameInput<'_>,
    options: &ElaborateOptions,
) -> Result<FrameCode, FrameCompileError> {
    let statements = input_statements(input)?;
    let source = map
        .func(func)
        .ok_or_else(|| unsupported("the procedure has no source"))?;
    let paused = linked
        .funcs
        .get(func.0)
        .ok_or_else(|| unsupported("function index out of range"))?;
    let module = map
        .modules
        .get(source.module() as usize)
        .ok_or_else(|| unsupported("the procedure's module is not in the source map"))?;
    // The source map lists the project's modules in manifest order; a source
    // `Attribute VB_Name` can give one another name. The revision check below confirms the pair.
    let unit = source.module() as usize;
    let text = &manifest
        .modules
        .get(unit)
        .ok_or_else(|| unsupported(format!("module {} is not in the project", module.name)))?
        .source;
    if SourceRevision::of(text) != module.revision {
        return Err(unsupported(format!(
            "module {} changed since it was compiled",
            module.name
        )));
    }
    let exit = match paused.kind {
        ProcedureKind::Sub => "Exit Sub",
        ProcedureKind::Function => "Exit Function",
        ProcedureKind::PropertyGet | ProcedureKind::PropertyLet | ProcedureKind::PropertySet => {
            "Exit Property"
        }
    };
    let at = source.proc.header.end as usize;
    let mut copy = manifest.clone();
    let text = match input {
        FrameInput::Immediate(_) => without_option_explicit(text),
        FrameInput::Watch(_) => text.clone(),
    };
    copy.modules[unit].source = format!(
        "{}\r\n{}\r\n{exit}{}",
        &text[..at],
        statements.text,
        &text[at..]
    );
    // Imports are numbered by first use: keep the linked program's numbering, so a library
    // call only the input makes appends one instead of shifting every later procedure's.
    let core = bind_program_with_source_map_keeping_imports(&copy, typelibs, &linked.imports)
        .map_err(|error| {
            // A parse error names the module as the manifest does; a binding error as it was
            // scanned (a source `Attribute VB_Name` wins), as the source map does.
            let names = [
                module.name.as_str(),
                copy.modules[unit].module_name.as_str(),
            ];
            input_compile_error(error, names, at + 2, &statements)
        })?;
    // Typed library calls are numbered by first use too: keep the linked program's interface
    // table, so a member only the input calls comes after the project's own.
    let (mut program, copy_map) =
        elaborate_with_source_map_keeping_interfaces(&core, options, &linked.com_interfaces)
            .map_err(|error| unsupported(format!("the input does not elaborate: {error}")))?;
    let copy_map = copy_map.ok_or_else(|| unsupported("no source map for the input"))?;
    let copy_source = copy_map
        .func(func)
        .ok_or_else(|| unsupported("the input's procedure has no source"))?;
    let entry = copy_source
        .statements
        .first()
        .map(|statement| statement.entry)
        .ok_or_else(|| unsupported("the input has no statement"))?;
    if program.funcs.len() != linked.funcs.len() {
        return Err(unsupported("the input changes the project's procedures"));
    }
    let code = std::mem::replace(&mut program.funcs[func.0], paused.clone());
    if program.imports.len() < linked.imports.len() {
        return Err(unsupported("the input's compilation lost imports"));
    }
    let added_imports = program.imports.split_off(linked.imports.len());
    let interfaces = linked_interfaces(&mut program, linked)?;
    if program != *linked {
        return Err(unsupported(
            "the input needs more of the project to change than its procedure",
        ));
    }
    program.imports.extend(added_imports);
    program.com_interfaces = interfaces;
    let mut aliases = Vec::new();
    let mut value = None;
    for (variable, local) in local_variables(&copy_source.proc.variables) {
        if variable.kind == SourceVariableKind::Local && variable.name == WATCH_VALUE {
            value = Some(local);
            continue;
        }
        if let Some((_, paused_local)) = local_variables(&source.proc.variables)
            .find(|(v, _)| v.kind == variable.kind && v.name.eq_ignore_ascii_case(&variable.name))
        {
            aliases.push((local, paused_local));
        }
    }
    if matches!(input, FrameInput::Watch(_)) && value.is_none() {
        return Err(unsupported("the watch has no value local"));
    }
    program.funcs.push(code);
    Ok(FrameCode {
        func: FuncId(program.funcs.len() - 1),
        program,
        entry,
        aliases,
        value,
    })
}

/// The module and procedure [`compile_in_project`] compiles input in: the Call Stack's
/// `[<Debug Window>]`.
const DEBUG_WINDOW: &str = "CalcVbaDebugWindow";

/// Compile `input` for no procedure in the project of `linked` (as for [`compile_in_frame`]),
/// for `Vm3::debug_execute_idle` while no VBA runs: the VBE's Immediate window and Watches in
/// design mode (RUN-ON-WINDOWS Q7, Q7f). The input sees the project's Public procedures,
/// variables and constants; a module's Private variable, whichever module's pane is active, and
/// a procedure's Static are implicit Empty variables of the input (`? counter` prints an empty
/// line, `? Twice(2)` prints 4). The input is compiled as the body of a Private procedure in a
/// standard module added to the project; the procedure is appended to `linked`, and nothing
/// else of the project may change.
pub fn compile_in_project(
    manifest: &SymbolProjectManifest,
    typelibs: &dyn TypeLibResolver,
    linked: &CalcProgram,
    input: FrameInput<'_>,
    options: &ElaborateOptions,
) -> Result<FrameCode, FrameCompileError> {
    let statements = input_statements(input)?;
    if manifest
        .modules
        .iter()
        .any(|module| module.module_name.eq_ignore_ascii_case(DEBUG_WINDOW))
    {
        return Err(unsupported(format!(
            "the project has a module named {DEBUG_WINDOW}"
        )));
    }
    let header = format!("Private Sub {DEBUG_WINDOW}()");
    let mut copy = manifest.clone();
    copy.modules.push(ModuleUnit {
        module_name: DEBUG_WINDOW.into(),
        module_kind: ModuleKind::Procedural,
        attributes: ModuleAttributes::named(DEBUG_WINDOW),
        source: format!("{header}\r\n{}\r\nEnd Sub\r\n", statements.text),
    });
    let core = bind_program_with_source_map_keeping_imports(&copy, typelibs, &linked.imports)
        .map_err(|error| {
            input_compile_error(
                error,
                [DEBUG_WINDOW, DEBUG_WINDOW],
                header.len() + 2,
                &statements,
            )
        })?;
    let (mut program, copy_map) =
        elaborate_with_source_map_keeping_interfaces(&core, options, &linked.com_interfaces)
            .map_err(|error| unsupported(format!("the input does not elaborate: {error}")))?;
    let copy_map = copy_map.ok_or_else(|| unsupported("no source map for the input"))?;
    // The project's procedures keep their ids; the input's comes after them, before the
    // global initializer the compiler puts last.
    let at = program
        .funcs
        .iter()
        .position(|func| func.name.eq_ignore_ascii_case(DEBUG_WINDOW))
        .filter(|_| program.funcs.len() == linked.funcs.len() + 1)
        .ok_or_else(|| unsupported("the input changes the project's procedures"))?;
    let source = copy_map
        .func(FuncId(at))
        .ok_or_else(|| unsupported("the input's procedure has no source"))?;
    let value = local_variables(&source.proc.variables)
        .find(|(variable, _)| {
            variable.kind == SourceVariableKind::Local && variable.name == WATCH_VALUE
        })
        .map(|(_, local)| local);
    if matches!(input, FrameInput::Watch(_)) && value.is_none() {
        return Err(unsupported("the watch has no value local"));
    }
    let code = program.funcs.remove(at);
    if let Some(initializer) = program.global_initializer.as_mut()
        && initializer.0 > at
    {
        initializer.0 -= 1;
    }
    if program.imports.len() < linked.imports.len() {
        return Err(unsupported("the input's compilation lost imports"));
    }
    let added_imports = program.imports.split_off(linked.imports.len());
    let interfaces = linked_interfaces(&mut program, linked)?;
    if program != *linked {
        return Err(unsupported(
            "the input needs more of the project to change than its own procedure",
        ));
    }
    program.imports.extend(added_imports);
    program.com_interfaces = interfaces;
    // A procedure of its own runs from its entry, prologue included.
    let entry = code.entry;
    program.funcs.push(code);
    let func = FuncId(program.funcs.len() - 1);
    Ok(FrameCode {
        func,
        program,
        entry,
        aliases: Vec::new(),
        value,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Only the `Option Explicit` line is blanked, whichever line breaks the
    /// module uses (CRLF, CR, LF); a CR-only module was blanked whole.
    #[test]
    fn option_explicit_alone_is_blanked_at_any_line_break() {
        for eol in ["\r\n", "\n", "\r"] {
            let source = ["Option Explicit", "Sub A()", "    x = 1", "End Sub", ""].join(eol);
            let want = [
                " ".repeat(15).as_str(),
                "Sub A()",
                "    x = 1",
                "End Sub",
                "",
            ]
            .join(eol);
            assert_eq!(without_option_explicit(&source), want, "{eol:?}");
        }
    }
}
