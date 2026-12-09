//! Source maps of debug compilations: each source statement's breakable CalcVBA IR location.
//!
//! A debug compilation (`calcvba_bind::bind_program_with_source_map`, then
//! [`crate::elaborate::elaborate_with_source_map`]) records, per function, the statements in
//! source order with the block that begins each one (its `StmtBoundary`), and the statement
//! each block belongs to (for an ancestor frame's call site). Compiler-generated code — hidden
//! initializers, landing pads, the epilogue, prologue allocations — has no statement and is
//! not breakable. Spans are keyed to the module's exact source revision.

use serde::{Deserialize, Serialize};

pub use calcvba_bundle::source::{
    ProcSource, SourceModule, SourcePosition, SourceRecord, SourceRevision, SourceSlot, SourceSpan,
    SourceVariable, SourceVariableKind, StatementKind,
};

use crate::ids::{BlockId, FuncId};
use crate::program::CalcProgram;

/// Which compilation a [`SourceMap`] describes: an FNV-1a hash of the program's serialized
/// form. A map's block, local and global numbers mean something only in its own program.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ProgramFingerprint(pub u64);

impl ProgramFingerprint {
    pub fn of(program: &CalcProgram) -> Self {
        struct Fnv(u64);
        impl std::io::Write for Fnv {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                for byte in bytes {
                    self.0 ^= u64::from(*byte);
                    self.0 = self.0.wrapping_mul(0x0000_0100_0000_01b3);
                }
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let mut hash = Fnv(0xcbf2_9ce4_8422_2325);
        serde_json::to_writer(&mut hash, program).expect("a program serializes");
        Self(hash.0)
    }
}

/// One executable source statement and the block whose `StmtBoundary` begins it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceStatement {
    pub span: SourceSpan,
    pub entry: BlockId,
    #[serde(default)]
    pub kind: StatementKind,
    /// Inside a `For`, `For Each` or `With` (its body or its `Next`/`End With` line): the
    /// frame holds the loop's or the receiver's state in compiler temporaries while the
    /// statement runs, so an edit cannot move the stop into other code here.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub held: bool,
}

/// What holds state for the statements inside it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum HeldKind {
    For,
    ForEach,
    With,
}

/// A `For`, `For Each` or `With` statement: while its body runs, the frame holds the loop's
/// or the receiver's state in compiler temporaries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeldBlock {
    pub kind: HeldKind,
    /// The statement that starts it (an index into [`FuncSource::statements`]).
    pub statement: u32,
    /// The statements inside it, its `Next` or `End With` line included, are
    /// `statement + 1 .. end`.
    pub end: u32,
    /// The temporaries holding its state: `temps.0 .. temps.1`, given values before its
    /// body runs.
    pub temps: (u32, u32),
}

impl HeldBlock {
    /// Whether statement `statement` is inside the block.
    pub fn holds(&self, statement: u32) -> bool {
        statement > self.statement && statement < self.end
    }
}

/// A function's source facts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FuncSource {
    pub proc: ProcSource,
    /// Statements in source order.
    pub statements: Vec<SourceStatement>,
    /// Parallel to the function's blocks: the statement whose code the block holds.
    pub block_statement: Vec<Option<u32>>,
    /// The `For`, `For Each` and `With` statements, each before those inside it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub held_blocks: Vec<HeldBlock>,
}

impl FuncSource {
    pub fn module(&self) -> u32 {
        self.proc.header.module
    }

    /// The statement whose breakable entry is `block`.
    pub fn statement_entered_at(&self, block: BlockId) -> Option<u32> {
        let statement = self.statement_of_block(block)?;
        (self.statements.get(statement as usize)?.entry == block).then_some(statement)
    }

    /// The statement whose code `block` holds.
    pub fn statement_of_block(&self, block: BlockId) -> Option<u32> {
        self.block_statement.get(block.0).copied().flatten()
    }

    /// The `For`, `For Each` and `With` blocks statement `statement` is inside, the outermost
    /// first.
    pub fn held_around(&self, statement: u32) -> Vec<HeldBlock> {
        self.held_blocks
            .iter()
            .filter(|block| block.holds(statement))
            .copied()
            .collect()
    }
}

/// A statement of one function.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct StatementRef {
    pub func: FuncId,
    pub statement: u32,
}

/// A source location resolved to a breakable statement.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoundStatement {
    pub at: StatementRef,
    pub span: SourceSpan,
    pub entry: BlockId,
    pub start: SourcePosition,
    pub end: SourcePosition,
}

/// Why a source location has no breakable statement.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum UnboundReason {
    /// The compilation has no module of that name.
    UnknownModule,
    /// The module was compiled from a different source text.
    RevisionMismatch { compiled: SourceRevision },
    /// The line is not in the module.
    LineOutOfRange { lines: u32 },
    /// Conditional compilation removed the line (an `#If` directive or an inactive branch).
    InactiveCode,
    /// The line holds no executable statement (a declaration, comment, label or blank).
    NoExecutableStatement,
}

/// Where a source breakpoint request lands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SourceResolution {
    Bound(BoundStatement),
    Unbound(UnboundReason),
}

/// The source map of one compiled program (one project unit).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SourceMap {
    /// The program the map was elaborated with.
    #[serde(default)]
    pub program: Option<ProgramFingerprint>,
    pub unit_name: String,
    pub modules: Vec<SourceModule>,
    /// Parallel to the program's functions; `None` for compiler-generated ones.
    pub funcs: Vec<Option<FuncSource>>,
    /// Module-level variables of standard modules, with their module.
    pub module_variables: Vec<(u32, SourceVariable)>,
    /// The user-defined types of every module.
    #[serde(default)]
    pub records: Vec<SourceRecord>,
}

impl SourceMap {
    /// Whether this map was elaborated with `program` (a recompiled program numbers its blocks,
    /// locals and globals anew).
    pub fn describes(&self, program: &CalcProgram) -> bool {
        self.program == Some(ProgramFingerprint::of(program))
    }

    /// The module named `name` (VBA names compare without case).
    pub fn module_index(&self, name: &str) -> Option<u32> {
        self.modules
            .iter()
            .position(|module| module.name.eq_ignore_ascii_case(name))
            .map(|index| index as u32)
    }

    pub fn func(&self, func: FuncId) -> Option<&FuncSource> {
        self.funcs.get(func.0)?.as_ref()
    }

    pub fn statement(&self, at: StatementRef) -> Option<&SourceStatement> {
        self.func(at.func)?.statements.get(at.statement as usize)
    }

    /// The statement whose breakable entry is `block` of `func`.
    pub fn statement_entered_at(&self, func: FuncId, block: BlockId) -> Option<StatementRef> {
        let statement = self.func(func)?.statement_entered_at(block)?;
        Some(StatementRef { func, statement })
    }

    /// The statement whose code `block` of `func` holds (a call site in an ancestor frame).
    pub fn statement_of_block(&self, func: FuncId, block: BlockId) -> Option<StatementRef> {
        let statement = self.func(func)?.statement_of_block(block)?;
        Some(StatementRef { func, statement })
    }

    /// Start and end positions of `span`.
    pub fn positions(&self, span: SourceSpan) -> Option<(SourcePosition, SourcePosition)> {
        let module = self.modules.get(span.module as usize)?;
        Some((module.position(span.start), module.position(span.end)))
    }

    /// Every statement of `module`, in source order (not the stop entries inside a
    /// `Debug.Assert`).
    pub fn module_statements(&self, module: u32) -> Vec<StatementRef> {
        let mut statements: Vec<(u32, StatementRef)> = Vec::new();
        for (index, func) in self.funcs.iter().enumerate() {
            let Some(func) = func else { continue };
            if func.module() != module {
                continue;
            }
            for (statement, entry) in func.statements.iter().enumerate() {
                // An assert's stop entry is inside its `Debug.Assert` statement.
                if entry.kind == StatementKind::Assert {
                    continue;
                }
                statements.push((
                    entry.span.start,
                    StatementRef {
                        func: FuncId(index),
                        statement: statement as u32,
                    },
                ));
            }
        }
        statements.sort_by_key(|(start, _)| *start);
        statements.into_iter().map(|(_, at)| at).collect()
    }

    fn bound(&self, at: StatementRef) -> Option<BoundStatement> {
        let statement = self.statement(at)?;
        let (start, end) = self.positions(statement.span)?;
        Some(BoundStatement {
            at,
            span: statement.span,
            entry: statement.entry,
            start,
            end,
        })
    }

    fn checked_module(&self, module: &str, revision: SourceRevision) -> Result<u32, UnboundReason> {
        let index = self
            .module_index(module)
            .ok_or(UnboundReason::UnknownModule)?;
        let compiled = self.modules[index as usize].revision;
        if compiled != revision {
            return Err(UnboundReason::RevisionMismatch { compiled });
        }
        Ok(index)
    }

    /// Resolve a line breakpoint: the first statement that starts on `line` (1-based), else
    /// the statement a line continuation carries onto it.
    pub fn resolve_line(
        &self,
        module: &str,
        revision: SourceRevision,
        line: u32,
    ) -> SourceResolution {
        let index = match self.checked_module(module, revision) {
            Ok(index) => index,
            Err(reason) => return SourceResolution::Unbound(reason),
        };
        let source = &self.modules[index as usize];
        if line == 0 || line > source.line_count() {
            return SourceResolution::Unbound(UnboundReason::LineOutOfRange {
                lines: source.line_count(),
            });
        }
        let statements = self.module_statements(index);
        let lines = |at: &StatementRef| {
            self.statement(*at).map(|statement| {
                (
                    source.line_of(statement.span.start),
                    source.line_of(statement.span.end),
                )
            })
        };
        let found = statements
            .iter()
            .find(|at| lines(at).is_some_and(|(first, _)| first == line))
            .or_else(|| {
                statements
                    .iter()
                    .rev()
                    .find(|at| lines(at).is_some_and(|(first, last)| first < line && line <= last))
            });
        match found.and_then(|at| self.bound(*at)) {
            Some(bound) => SourceResolution::Bound(bound),
            None if source.is_inactive_line(line) => {
                SourceResolution::Unbound(UnboundReason::InactiveCode)
            }
            None => SourceResolution::Unbound(UnboundReason::NoExecutableStatement),
        }
    }

    /// Resolve a statement breakpoint: the statement whose span holds byte `offset`, for a
    /// line with several statements.
    pub fn resolve_offset(
        &self,
        module: &str,
        revision: SourceRevision,
        offset: u32,
    ) -> SourceResolution {
        let index = match self.checked_module(module, revision) {
            Ok(index) => index,
            Err(reason) => return SourceResolution::Unbound(reason),
        };
        let source = &self.modules[index as usize];
        let found = self.module_statements(index).into_iter().rfind(|at| {
            self.statement(*at)
                .is_some_and(|s| s.span.start <= offset && offset < s.span.end)
        });
        match found.and_then(|at| self.bound(at)) {
            Some(bound) => SourceResolution::Bound(bound),
            None if source.is_inactive_line(source.line_of(offset)) => {
                SourceResolution::Unbound(UnboundReason::InactiveCode)
            }
            None => SourceResolution::Unbound(UnboundReason::NoExecutableStatement),
        }
    }
}

/// Debugger input (an Immediate-window line or a watch expression) compiled in the scope of a
/// paused procedure, ready to run against the paused frame.
///
/// `program` is the linked program with one function appended: a copy of the paused procedure
/// whose body starts with the input. Every other function, global, class and table is the
/// linked program's, so ids in the copy mean what they mean in the running code.
#[derive(Debug, Clone, PartialEq)]
pub struct FrameCode {
    pub program: crate::CalcProgram,
    /// The appended function (the last one).
    pub func: FuncId,
    /// Where the input's code starts: past the procedure's prologue, which would otherwise
    /// allocate the paused frame's fixed-size arrays again.
    pub entry: BlockId,
    /// `(copy's local, paused frame's local)` pairs naming the same variable: parameters,
    /// locals, `Me` and the function result.
    pub aliases: Vec<(usize, usize)>,
    /// For a watch expression: the copy's local that holds `VBA.Array(<expression>)`, a
    /// one-element array, so an object result is kept as the object rather than its default
    /// member's value.
    pub value: Option<usize>,
}
