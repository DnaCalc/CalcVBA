//! Public JIT error and outcome types.

use super::*;

/// Final `Err` state surfaced by the JIT backend without depending on `calcvba-engine`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct JitFinalErr {
    pub number: i32,
    pub source: String,
    pub description: String,
    pub last_dll_error: i32,
}

/// Observable result of a JIT run.
#[derive(Debug, Clone)]
pub struct JitOutcome {
    pub values: Vec<Variant>,
    pub err: JitFinalErr,
    pub raised: bool,
}

/// Something in a program the JIT does not compile, for a report. A program with one is not run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JitDecline {
    /// `None` when the refusal is about the program, not one procedure.
    pub procedure: Option<String>,
    /// The statement refused; `None` when the refusal is about the whole procedure.
    pub location: Option<calcvba_hal::outside::SourceLocation>,
    /// The refused instruction's name, the same wherever it occurs.
    pub construct: Option<String>,
    pub reason: String,
}

/// A procedure of the program and the module that declares it, empty for a program built without source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcedureName {
    pub module: String,
    pub name: String,
}

#[derive(Debug, Error)]
pub enum JitError {
    #[error("execution budget exhausted")]
    BudgetExceeded,
    #[error("jit: unsupported: {0}")]
    Unsupported(String),
    /// As [`Self::Unsupported`], in one procedure.
    #[error("jit: unsupported: {what}")]
    UnsupportedIn {
        procedure: Box<ProcedureName>,
        what: String,
    },
    #[error("jit compile: {0}")]
    Compile(String),
    #[error("{0}")]
    VbaCompile(String),
    #[error("jit runtime: {0}")]
    Runtime(String),
}

impl JitError {
    pub fn unsupported(what: impl Into<String>) -> Self {
        Self::Unsupported(what.into())
    }

    pub fn unsupported_message(&self) -> Option<&str> {
        match self {
            Self::Unsupported(what) | Self::UnsupportedIn { what, .. } => Some(what.as_str()),
            _ => None,
        }
    }
}
