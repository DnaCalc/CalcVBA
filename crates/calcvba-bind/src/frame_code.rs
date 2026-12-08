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

use calcvba_bundle::ProcedureKind;
use calcvba_ir::elaborate::{ElaborateOptions, elaborate_with_source_map};
use calcvba_ir::source_map::{
    FrameCode, SourceMap, SourceRevision, SourceSlot, SourceVariable, SourceVariableKind,
};
use calcvba_ir::{CalcProgram, FuncId};
use calcvba_symbol::manifest::SymbolProjectManifest;
use calcvba_symbol::provider::TypeLibResolver;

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
    /// `text[at..at + len]` is `input[from..from + len]`, the input's own text; the trimmed input
    /// starts at `input[start]`.
    at: usize,
    start: usize,
    from: usize,
    len: usize,
}

impl Statements {
    /// The input offset for `offset` in the procedure from where `text` starts. The copy
    /// differs from the compiled procedure only by the input, so an error anywhere after it is
    /// the input's: one in the text the input stands for (`Debug.Print`, the watch's
    /// assignment) is placed at the input's start, one after it at its end.
    fn input_offset(&self, offset: usize) -> usize {
        match offset.checked_sub(self.at) {
            Some(within) => self.from + within.min(self.len),
            None => self.start,
        }
    }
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
    let (prefix, from, suffix) = match input {
        FrameInput::Immediate(_) => {
            if text.starts_with('?') {
                ("Debug.Print ".to_string(), 1, "")
            } else if text.len() >= 5
                && text[..5].eq_ignore_ascii_case("print")
                && text[5..]
                    .chars()
                    .next()
                    .is_none_or(|c| !c.is_alphanumeric() && c != '_')
            {
                ("Debug.Print".to_string(), 5, "")
            } else {
                (String::new(), 0, "")
            }
        }
        FrameInput::Watch(_) => (
            format!("Dim {WATCH_VALUE} As Variant: {WATCH_VALUE} = VBA.Array("),
            0,
            ")",
        ),
    };
    let own = &text[from..];
    Ok(Statements {
        text: format!("{prefix}{own}{suffix}"),
        at: prefix.len(),
        start: lead,
        from: lead + from,
        len: own.len(),
    })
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
    let (mut program, copy_map) = elaborate_with_source_map(&core, options)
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
    if program != *linked {
        return Err(unsupported(
            "the input needs more of the project to change than its procedure",
        ));
    }
    program.imports.extend(added_imports);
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
