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

use crate::{BindError, bind_program_with_source_map_keeping_imports};

/// Debugger input for [`compile_in_frame`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameInput<'a> {
    /// One Immediate-window line: statements (`:`-separated), or `?`/`Print` and a print list.
    Immediate(&'a str),
    /// A watch expression; its value comes back from `Vm3::debug_execute`.
    Watch(&'a str),
}

/// Why debugger input did not compile.
#[derive(Debug)]
pub enum FrameCompileError {
    /// The input is not valid in the paused procedure (the VBE reports a compile error).
    Compile(BindError),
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

/// The statements `input` stands for inside the procedure.
fn input_statements(input: FrameInput<'_>) -> Result<String, FrameCompileError> {
    let text = match input {
        FrameInput::Immediate(text) | FrameInput::Watch(text) => text,
    };
    if text.contains(['\r', '\n']) {
        return Err(unsupported("debugger input is a single line"));
    }
    let text = text.trim();
    if text.is_empty() {
        return Err(unsupported("no input"));
    }
    Ok(match input {
        FrameInput::Immediate(_) => {
            if let Some(rest) = text.strip_prefix('?') {
                format!("Debug.Print {rest}")
            } else if text.len() >= 5
                && text[..5].eq_ignore_ascii_case("print")
                && text[5..]
                    .chars()
                    .next()
                    .is_none_or(|c| !c.is_alphanumeric() && c != '_')
            {
                format!("Debug.Print{}", &text[5..])
            } else {
                text.to_string()
            }
        }
        FrameInput::Watch(_) => {
            format!("Dim {WATCH_VALUE} As Variant: {WATCH_VALUE} = VBA.Array({text})")
        }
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
/// `elaborate_with_source_map` with `options`) with `map` its source map.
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
    let unit = manifest
        .modules
        .iter()
        .position(|unit| unit.module_name.eq_ignore_ascii_case(&module.name))
        .ok_or_else(|| unsupported(format!("module {} is not in the project", module.name)))?;
    let text = &manifest.modules[unit].source;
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
    copy.modules[unit].source = format!("{}\r\n{statements}\r\n{exit}{}", &text[..at], &text[at..]);
    // Imports are numbered by first use: keep the linked program's numbering, so a library
    // call only the input makes appends one instead of shifting every later procedure's.
    let core = bind_program_with_source_map_keeping_imports(&copy, typelibs, &linked.imports)
        .map_err(FrameCompileError::Compile)?;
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
