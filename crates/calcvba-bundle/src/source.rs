//! Source identities for debug compilations.
//!
//! A debug compilation keeps, for each module it compiled, the exact source revision, its line
//! starts and the lines conditional compilation removed, plus each procedure's declaration span
//! and source-visible variables. The binder records them in [`CoreSourceMap`]; elaboration adds
//! the breakable CalcVBA IR locations (`calcvba_ir::source_map`). Spans are byte ranges in the
//! module source handed to the compiler; conditional compilation keeps those offsets.

use serde::{Deserialize, Serialize};

/// The identity of one module source text: FNV-1a (64-bit) over its bytes, with its length.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SourceRevision {
    pub hash: u64,
    pub len: u32,
}

impl SourceRevision {
    pub fn of(source: &str) -> Self {
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        for byte in source.as_bytes() {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        Self {
            hash,
            len: u32::try_from(source.len()).unwrap_or(u32::MAX),
        }
    }
}

/// A byte range `[start, end)` in module `module` (an index into the map's module table).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SourceSpan {
    pub module: u32,
    pub start: u32,
    pub end: u32,
}

/// What a debugger does at a source statement.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum StatementKind {
    /// An ordinary executable statement.
    #[default]
    Statement,
    /// `Stop`: suspends execution under a debugger and does nothing otherwise.
    Stop,
    /// Where a `Debug.Assert` whose condition is False suspends execution: an entry inside the
    /// `Debug.Assert` statement (same span), reached only when the condition is False. Not a
    /// statement of its own for breakpoints.
    Assert,
    /// A line the VBE stops on that does nothing itself: a procedure's declaration line on
    /// entry and its `End` line, `End If`, the taken `ElseIf`/`Else`/`Case` clause, `Next`,
    /// `Loop`, `Wend`, `End Select`, `End With`, and a pre-test loop's line before each test
    /// after the first (that entry has the loop statement's span).
    Line,
}

/// A debug compilation's marker for the source statement that follows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SourceMark {
    pub span: SourceSpan,
    /// The 1-based line the statement starts on.
    pub line: u32,
    pub kind: StatementKind,
}

/// A 1-based line and 1-based byte column.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SourcePosition {
    pub line: u32,
    pub column: u32,
}

/// One compiled module's source facts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceModule {
    pub name: String,
    pub revision: SourceRevision,
    /// Byte offset of the start of each line; `line_starts[0] == 0`.
    pub line_starts: Vec<u32>,
    /// 1-based lines that hold source text the active compilation does not see: `#If`
    /// directives and the lines of inactive conditional branches.
    pub inactive_lines: Vec<u32>,
    /// A class, document or form module (the VBE's Error Trapping options treat errors in
    /// class modules apart).
    #[serde(default)]
    pub class_module: bool,
}

impl SourceModule {
    /// Facts for `original` (the module text as written) compiled from `active` (the same text
    /// after conditional compilation blanked its directives and inactive branches).
    pub fn new(name: impl Into<String>, original: &str, active: &str) -> Self {
        let line_starts = line_starts(original);
        let mut inactive_lines = Vec::new();
        if original != active && original.len() == active.len() {
            for (index, &start) in line_starts.iter().enumerate() {
                let end = line_starts
                    .get(index + 1)
                    .map_or(original.len(), |&next| next as usize);
                let start = start as usize;
                let written = original.get(start..end).unwrap_or_default();
                let seen = active.get(start..end).unwrap_or_default();
                if !written.trim().is_empty() && seen.trim().is_empty() {
                    inactive_lines.push(index as u32 + 1);
                }
            }
        }
        Self {
            name: name.into(),
            revision: SourceRevision::of(original),
            line_starts,
            inactive_lines,
            class_module: false,
        }
    }

    pub fn line_count(&self) -> u32 {
        self.line_starts.len() as u32
    }

    /// The 1-based line holding byte `offset`.
    pub fn line_of(&self, offset: u32) -> u32 {
        match self.line_starts.binary_search(&offset) {
            Ok(index) => index as u32 + 1,
            Err(index) => index as u32,
        }
    }

    pub fn position(&self, offset: u32) -> SourcePosition {
        let line = self.line_of(offset);
        let start = self.line_starts[(line - 1) as usize];
        SourcePosition {
            line,
            column: offset - start + 1,
        }
    }

    pub fn is_inactive_line(&self, line: u32) -> bool {
        self.inactive_lines.binary_search(&line).is_ok()
    }
}

/// Byte offsets where each line starts. CR LF, LF and a lone CR each end a line.
pub fn line_starts(source: &str) -> Vec<u32> {
    let bytes = source.as_bytes();
    let mut starts = vec![0];
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'\r' if bytes.get(index + 1) == Some(&b'\n') => {
                index += 2;
                starts.push(index as u32);
            }
            b'\r' | b'\n' => {
                index += 1;
                starts.push(index as u32);
            }
            _ => index += 1,
        }
    }
    starts
}

/// What a source-visible variable is to the procedure that can see it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SourceVariableKind {
    Parameter,
    /// A declared procedure-level variable.
    Local,
    /// A variable used without a declaration (no `Option Explicit`).
    Implicit,
    /// A `Static` variable; its storage is a program global.
    Static,
    /// The Function or Property Get result variable, named after the procedure.
    Result,
    /// The class member's receiver.
    Me,
    /// A module-level variable.
    Module,
}

/// Where a source-visible variable is stored: a frame local (parameters first) or a program
/// global. The indices are the IR's `LocalId`/`GlobalId` numbers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SourceSlot {
    Local(usize),
    Global(usize),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceVariable {
    /// The name as first spelled in the source.
    pub name: String,
    pub kind: SourceVariableKind,
    pub slot: SourceSlot,
    /// An object variable's declared class as VBA spells it (`Collection`, `Range`), or an
    /// array's element class followed by `()`, which the IR's type names only for project
    /// classes. `None` for any other variable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub object_type: Option<String>,
}

/// A procedure's source facts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcSource {
    /// The declaration line (`Public Function F(x As Long) As Long`).
    pub header: SourceSpan,
    /// The closing `End Sub`/`End Function`/`End Property`.
    pub end: Option<SourceSpan>,
    /// Parameters, `Me`, locals, implicit locals, Statics and the result variable.
    pub variables: Vec<SourceVariable>,
}

/// A user-defined type (`Type … End Type`): its name and its elements' names in order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceRecord {
    pub module: u32,
    pub name: String,
    pub fields: Vec<String>,
}

/// The binder's half of a debug compilation's source map.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CoreSourceMap {
    pub modules: Vec<SourceModule>,
    /// Parallel to the program's procedures; `None` for compiler-generated ones.
    pub procs: Vec<Option<ProcSource>>,
    /// Module-level variables of standard modules (`SourceVariableKind::Module`), with the
    /// module each is declared in.
    pub module_variables: Vec<(u32, SourceVariable)>,
    /// The user-defined types of every module.
    #[serde(default)]
    pub records: Vec<SourceRecord>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_starts_follow_crlf_lf_and_cr() {
        assert_eq!(line_starts("a\r\nb\nc\rd"), vec![0, 3, 5, 7]);
        assert_eq!(line_starts(""), vec![0]);
        assert_eq!(line_starts("x\r\n"), vec![0, 3]);
    }

    #[test]
    fn module_positions_are_one_based() {
        let module = SourceModule::new("M", "ab\r\ncd", "ab\r\ncd");
        assert_eq!(module.position(0), SourcePosition { line: 1, column: 1 });
        assert_eq!(module.position(4), SourcePosition { line: 2, column: 1 });
        assert_eq!(module.position(5), SourcePosition { line: 2, column: 2 });
        assert_eq!(module.line_count(), 2);
    }

    #[test]
    fn blanked_lines_are_inactive() {
        let original = "#If X Then\r\na = 1\r\n#End If\r\nb = 2\r\n";
        let active = "          \r\n     \r\n       \r\nb = 2\r\n";
        let module = SourceModule::new("M", original, active);
        assert_eq!(module.inactive_lines, vec![1, 2, 3]);
        assert!(!module.is_inactive_line(4));
    }

    #[test]
    fn revision_changes_with_any_byte() {
        assert_ne!(SourceRevision::of("x = 1"), SourceRevision::of("x = 2"));
        assert_eq!(SourceRevision::of("x = 1"), SourceRevision::of("x = 1"));
    }
}
