//! Binder errors.

use calcvba_diagnostics::{
    Diagnostic, DiagnosticCause, DiagnosticPhase, DiagnosticSource, SourceSpan,
};
use calcvba_symbol::SymbolModelError;

/// Where the binder raised an error: the module, by the name the compiler
/// scanned it under, and the byte span of the innermost statement or
/// expression it was binding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BindErrorSite {
    pub module: String,
    pub span: SourceSpan,
}

/// A [`BindError`] with the place the binder raised it, when it was binding
/// a statement or expression of a module.
#[derive(Debug)]
pub struct LocatedBindError {
    pub error: BindError,
    pub site: Option<BindErrorSite>,
}

impl From<BindError> for LocatedBindError {
    fn from(error: BindError) -> Self {
        Self { error, site: None }
    }
}

impl std::fmt::Display for LocatedBindError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.error.fmt(f)
    }
}

impl std::error::Error for LocatedBindError {}

impl LocatedBindError {
    /// The error's diagnostic with its module and span as the source, when it
    /// has a site and the diagnostic does not already name one.
    pub fn to_diagnostic(&self) -> Diagnostic {
        let diagnostic = self.error.to_diagnostic();
        match &self.site {
            Some(site) if diagnostic.source.is_none() => diagnostic
                .with_source(DiagnosticSource::module(site.module.clone()).with_span(site.span)),
            _ => diagnostic,
        }
    }
}

/// An error raised while binding the CST + resolution into Core IR.
#[derive(Debug, thiserror::Error)]
pub enum BindError {
    /// The symbol model failed to build (parse/resolution error).
    #[error("symbol model error: {0}")]
    Symbol(#[from] SymbolModelError),
    /// A module failed to parse (should be caught by the symbol build first).
    #[error("parse error in module {module}: {message}")]
    Parse { module: String, message: String },
    /// A name could not be resolved in the given context.
    #[error("unresolved name `{name}` ({context})")]
    Unresolved { name: String, context: String },
    /// VBA's compile diagnostic for an undeclared variable under an explicit
    /// declaration context, and for `ReDim Preserve` names that are not already
    /// declared.
    #[error("Variable not defined: {name}")]
    VariableNotDefined { name: String },
    /// A bare name resolved to multiple equally viable project-level candidates.
    #[error("ambiguous name detected: {name}")]
    AmbiguousName { name: String },
    /// A module namespace was used where VBA requires a variable or procedure.
    #[error("expected variable or procedure, not module: {name}")]
    ExpectedVariableOrProcedureNotModule { name: String },
    /// A statement-position call target did not resolve to any Sub or Function.
    #[error("Sub or Function not defined: {name}")]
    SubOrFunctionNotDefined { name: String },
    /// An assignment target/intent is invalid (e.g. `Set` on a scalar).
    #[error("invalid assignment: {0}")]
    InvalidAssignment(String),
    /// A property with no setter used as a target instead of a default member.
    #[error("Can't assign to read-only property")]
    ReadOnlyProperty,
    /// Set cannot replace the strongly typed object returned by a get-only property.
    #[error("Invalid use of property")]
    InvalidUseOfProperty,
    /// A VBA library function returning a scalar was used as a Let target.
    #[error("Function call on left-hand side of assignment must return Variant or Object")]
    FunctionAssignmentNeedsObject,
    /// A parameter declared as an array cannot be explicitly `ByVal` in VBA.
    #[error("Array argument must be ByRef")]
    ArrayArgumentMustBeByRef,
    /// A fixed-size array cannot be assigned as a whole-array lhs (`dst = src`).
    #[error("Can't assign to array")]
    CantAssignToArray,
    /// A ByRef argument l-value has a different declared type than its parameter.
    #[error("ByRef argument type mismatch: expected {expected}, got {actual}")]
    ByRefTypeMismatch { expected: String, actual: String },
    /// An actual argument cannot alias the declared array parameter.
    #[error("Type mismatch: array or user-defined type expected")]
    ByRefArrayTypeMismatch,
    /// VBA's generic compile-time type mismatch diagnostic.
    #[error("Type mismatch")]
    TypeMismatch,
    /// An object where VBA needs a value (`Debug.Assert Nothing`).
    #[error("Invalid use of object")]
    InvalidUseOfObject,
    /// A declaration or `Debug.Assert` typed in the Immediate window.
    #[error("Invalid in Immediate pane")]
    InvalidInImmediatePane,
    /// A typed non-string expression was used where VBA requires storage.
    #[error("Variable required - can't assign to this expression")]
    VariableRequired,
    /// A library intrinsic was used in a syntactic form VBA does not accept.
    #[error("Syntax error")]
    SyntaxError,
    /// `Me` in a module that has no instance: a standard module (Excel
    /// 16.0.20625.20174, VBE Debug > Compile, `Me` selected).
    #[error("Invalid use of Me keyword")]
    InvalidUseOfMe,
    /// A declared type nothing defines: a qualified `WithEvents` source type
    /// no project or library has (Excel 16.0.20625.20174, VBE Debug > Compile,
    /// `WithEvents name As Type` selected). `name` is the type as written.
    #[error("User-defined type not defined")]
    UserDefinedTypeNotDefined { name: String },
    /// `recv.name` where the receiver's type, or the qualifying module or
    /// library, has no member `name` the caller can see (Excel 16.0.20625.20174,
    /// VBE Debug > Compile: `Me.total` on a form's Private variable, `.total`
    /// selected; a class's Private member through a receiver in another module).
    #[error("Method or data member not found")]
    MethodOrDataMemberNotFound { name: String },
    /// A project `Type` value converted to or from a Variant, or passed where a Variant or a
    /// late-bound argument is expected. VBA keeps no `IRecordInfo` for a project's own Types, so
    /// it refuses every such conversion at compile time.
    #[error(
        "Only user-defined types defined in public object modules can be coerced to or from a variant or passed to late-bound functions"
    )]
    UdtVariantCoercion,
    /// VBA's compile diagnostic for non-Variant/non-Object `For Each` loop variables.
    #[error("For Each control variable must be Variant or Object")]
    ForEachControlVariableMustBeVariantOrObject,
    /// VBA's compile diagnostic when `For Each` iterates over a UDT or fixed-length String array.
    #[error("For Each may not be used on array of user-defined type or fixed-length strings")]
    ForEachOnUdtOrFixedStringArray,
    /// Too many arguments were supplied for a procedure/property call.
    #[error("Wrong number of arguments or invalid property assignment")]
    WrongNumberOfArgumentsOrInvalidPropertyAssignment,
    /// A required argument was omitted.
    #[error("Argument not optional: {parameter}")]
    ArgumentNotOptional { parameter: String },
    /// VBA's compile diagnostic for a named argument that is not present in the
    /// statically known target signature.
    #[error("Named argument not found: {name}")]
    NamedArgumentNotFound { name: String },
    /// An implicit index argument cannot use a name.
    #[error("Named arguments not allowed")]
    NamedArgumentsNotAllowed,
    /// Two actual arguments specify the same parameter of a project procedure.
    #[error("Named argument already specified")]
    NamedArgumentAlreadySpecified,
    /// A `RaiseEvent` argument list used syntax VBA does not allow for event
    /// firing.
    #[error("invalid RaiseEvent argument list: {reason}")]
    InvalidRaiseEventArgumentList { reason: String },
    /// A statement-only Sub was used where a value-producing expression is required.
    #[error("Expected Function or variable: {name}")]
    ExpectedFunctionOrVariable { name: String },
    /// A scalar expression or field was indexed where VBA requires an array.
    #[error("Expected array")]
    ExpectedArray { name: String },
    /// `LSet` was used on a target whose declared type is neither String nor UDT.
    #[error("LSet allowed only on strings and user-defined types")]
    LSetTargetType,
    /// `RSet` was used on a target whose declared type is not String.
    #[error("RSet allowed only on strings")]
    RSetTargetType,
    /// A line label is defined more than once within a single procedure — a VBA
    /// compile error ("Duplicate declaration in current scope"). Label scope is
    /// per-procedure, so the same name in a different procedure is fine.
    #[error("duplicate label `{name}` in current scope")]
    DuplicateLabel { name: String },
    /// A `GoTo`/`GoSub`/`On Error GoTo`/`Resume`/computed branch referenced a label
    /// that is not defined in the same procedure.
    #[error("Label not defined")]
    LabelNotDefined { name: String },
    /// The CST shape was not what the construct requires.
    #[error("malformed construct: {0}")]
    Malformed(String),
    /// A construct the binder does not yet lower.
    #[error("unsupported construct: {0}")]
    Unsupported(String),
}

impl BindError {
    pub fn to_diagnostic(&self) -> Diagnostic {
        match self {
            BindError::Symbol(err) => err.to_diagnostic().with_cause(DiagnosticCause {
                code: Some("BIND-E-SYMBOL-MODEL".into()),
                message: "binder could not build the resolution environment".to_string(),
            }),
            BindError::Parse { module, message } => Diagnostic::error(
                "BIND-E-PARSE",
                DiagnosticPhase::Bind,
                format!("parse error in module {module}: {message}"),
            ),
            BindError::Unresolved { name, context } => Diagnostic::error(
                "BIND-E-UNRESOLVED-NAME",
                DiagnosticPhase::Bind,
                format!("unresolved name `{name}` ({context})"),
            )
            .with_help("Check the declaration spelling, module visibility, and project references."),
            BindError::VariableNotDefined { name } => Diagnostic::error(
                "BIND-E-VARIABLE-NOT-DEFINED",
                DiagnosticPhase::Bind,
                format!("Variable not defined: {name}"),
            )
            .with_help(format!("Declare `{name}` before using it.")),
            BindError::AmbiguousName { name } => Diagnostic::error(
                "BIND-E-AMBIGUOUS-NAME",
                DiagnosticPhase::Bind,
                format!("Ambiguous name detected: {name}"),
            )
            .with_help(
                "Qualify the member with its module name, or rename one of the public declarations.",
            ),
            BindError::ExpectedVariableOrProcedureNotModule { name } => Diagnostic::error(
                "BIND-E-EXPECTED-VARIABLE-OR-PROCEDURE-NOT-MODULE",
                DiagnosticPhase::Bind,
                format!("expected variable or procedure, not module: {name}"),
            )
            .with_help("Use `Module.Member` qualification, or rename the colliding public member."),
            BindError::SubOrFunctionNotDefined { name } => Diagnostic::error(
                "BIND-E-SUB-OR-FUNCTION-NOT-DEFINED",
                DiagnosticPhase::Bind,
                "Sub or Function not defined",
            )
            .with_help(format!("Define `{name}` as a Sub or Function, or correct the call spelling.")),
            BindError::InvalidAssignment(message) => Diagnostic::error(
                "BIND-E-INVALID-ASSIGNMENT",
                DiagnosticPhase::Bind,
                format!("invalid assignment: {message}"),
            )
            .with_help("Check whether the target is assignable and whether Set/Let semantics match the value."),
            BindError::ReadOnlyProperty => Diagnostic::error(
                "BIND-E-INVALID-ASSIGNMENT",
                DiagnosticPhase::Bind,
                "Can't assign to read-only property",
            ),
            BindError::InvalidUseOfProperty => Diagnostic::error(
                "BIND-E-INVALID-ASSIGNMENT",
                DiagnosticPhase::Bind,
                "Invalid use of property",
            ),
            BindError::FunctionAssignmentNeedsObject => Diagnostic::error(
                "BIND-E-INVALID-ASSIGNMENT",
                DiagnosticPhase::Bind,
                self.to_string(),
            ),
            BindError::ArrayArgumentMustBeByRef => Diagnostic::error(
                "BIND-E-ARRAY-ARGUMENT-MUST-BYREF",
                DiagnosticPhase::Bind,
                "Array argument must be ByRef",
            )
            .with_help("Remove ByVal from the array parameter declaration."),
            BindError::CantAssignToArray => Diagnostic::error(
                "BIND-E-CANT-ASSIGN-TO-ARRAY",
                DiagnosticPhase::Bind,
                "Can't assign to array",
            )
            .with_help("Assign into a dynamic array target or copy elements individually."),
            BindError::ByRefTypeMismatch { expected, actual } => Diagnostic::error(
                "BIND-E-BYREF-TYPE-MISMATCH",
                DiagnosticPhase::Bind,
                format!("ByRef argument type mismatch: expected {expected}, got {actual}"),
            )
            .with_help(
                "Pass a variable with the exact declared type, or parenthesize the argument to pass a coerced temporary.",
            ),
            BindError::ByRefArrayTypeMismatch => Diagnostic::error(
                "BIND-E-BYREF-TYPE-MISMATCH",
                DiagnosticPhase::Bind,
                self.to_string(),
            )
            .with_help("Pass an array variable with the declared element type."),
            BindError::TypeMismatch => Diagnostic::error(
                "BIND-E-TYPE-MISMATCH",
                DiagnosticPhase::Bind,
                "Type mismatch",
            )
            .with_help("Use compatible declared types for this statement."),
            BindError::InvalidUseOfObject => Diagnostic::error(
                "BIND-E-INVALID-USE-OF-OBJECT",
                DiagnosticPhase::Bind,
                "Invalid use of object",
            )
            .with_help("Use a value here, not an object reference."),
            BindError::InvalidInImmediatePane => Diagnostic::error(
                "BIND-E-INVALID-IN-IMMEDIATE-PANE",
                DiagnosticPhase::Bind,
                "Invalid in Immediate pane",
            )
            .with_help("Declare variables and assert conditions in a procedure."),
            BindError::UdtVariantCoercion => Diagnostic::error(
                "BIND-E-UDT-VARIANT-COERCION",
                DiagnosticPhase::Bind,
                "Only user-defined types defined in public object modules can be coerced to or from a variant or passed to late-bound functions",
            )
            .with_help(
                "Pass or assign the UDT to a variable or parameter of the same Type, or copy its fields.",
            ),
            BindError::ForEachControlVariableMustBeVariantOrObject => Diagnostic::error(
                "BIND-E-FOREACH-CONTROL-VARIABLE-MUST-BE-VARIANT-OR-OBJECT",
                DiagnosticPhase::Bind,
                "For Each control variable must be Variant or Object",
            )
            .with_help(
                "Use a Variant loop variable for arrays, or a Variant/Object loop variable for collections.",
            ),
            BindError::ForEachOnUdtOrFixedStringArray => Diagnostic::error(
                "BIND-E-FOREACH-UDT-OR-FIXED-STRING-ARRAY",
                DiagnosticPhase::Bind,
                "For Each may not be used on array of user-defined type or fixed-length strings",
            )
            .with_help(
                "Use an indexed For loop over UDT or fixed-length String arrays, or use a dynamic String array.",
            ),
            BindError::WrongNumberOfArgumentsOrInvalidPropertyAssignment => Diagnostic::error(
                "BIND-E-WRONG-NUMBER-OF-ARGUMENTS",
                DiagnosticPhase::Bind,
                "Wrong number of arguments or invalid property assignment",
            )
            .with_help("Check the procedure signature and supplied argument list."),
            BindError::ArgumentNotOptional { parameter } => Diagnostic::error(
                "BIND-E-ARGUMENT-NOT-OPTIONAL",
                DiagnosticPhase::Bind,
                "Argument not optional",
            )
            .with_help(format!("Supply the required argument `{parameter}`, or mark it Optional.")),
            BindError::NamedArgumentNotFound { name } => Diagnostic::error(
                "BIND-E-NAMED-ARGUMENT-NOT-FOUND",
                DiagnosticPhase::Bind,
                format!("Named argument not found: {name}"),
            )
            .with_help("Use one of the parameter names declared by the target signature."),
            BindError::NamedArgumentsNotAllowed => Diagnostic::error(
                "BIND-E-NAMED-ARGUMENTS-NOT-ALLOWED",
                DiagnosticPhase::Bind,
                "Named arguments not allowed",
            ),
            BindError::NamedArgumentAlreadySpecified => Diagnostic::error(
                "BIND-E-NAMED-ARGUMENT-ALREADY-SPECIFIED",
                DiagnosticPhase::Bind,
                "Named argument already specified",
            ),
            BindError::InvalidRaiseEventArgumentList { reason } => Diagnostic::error(
                "BIND-E-INVALID-RAISEEVENT-ARGUMENT-LIST",
                DiagnosticPhase::Bind,
                format!("invalid RaiseEvent argument list: {reason}"),
            )
            .with_help(
                "Use `RaiseEvent Name(arg1, ...)` for events with arguments, and `RaiseEvent Name` for events without arguments.",
            ),
            BindError::ExpectedFunctionOrVariable { name } => Diagnostic::error(
                "BIND-E-EXPECTED-FUNCTION-OR-VARIABLE",
                DiagnosticPhase::Bind,
                format!("Expected Function or variable: {name}"),
            )
            .with_help("Use a Function or Property Get in value context, or call the Sub as a statement."),
            BindError::ExpectedArray { name } => Diagnostic::error(
                "BIND-E-EXPECTED-ARRAY",
                DiagnosticPhase::Bind,
                "Expected array",
            )
            .with_help(format!("`{name}` is not an array.")),
            BindError::LSetTargetType => Diagnostic::error(
                "BIND-E-LSET-TARGET-TYPE",
                DiagnosticPhase::Bind,
                "LSet allowed only on strings and user-defined types",
            )
            .with_help("Use LSet with a String target, or implement the UDT record-copy path."),
            BindError::RSetTargetType => Diagnostic::error(
                "BIND-E-RSET-TARGET-TYPE",
                DiagnosticPhase::Bind,
                "RSet allowed only on strings",
            )
            .with_help("Use RSet with a String target."),
            BindError::DuplicateLabel { name } => Diagnostic::error(
                "BIND-E-DUPLICATE-LABEL",
                DiagnosticPhase::Bind,
                format!("duplicate label `{name}` in current scope"),
            )
            .with_help("A line label must be unique within a procedure; rename or remove the duplicate."),
            BindError::LabelNotDefined { name } => Diagnostic::error(
                "BIND-E-LABEL-NOT-DEFINED",
                DiagnosticPhase::Bind,
                "Label not defined",
            )
            .with_help(format!("Define `{name}` in this procedure, or fix the branch target.")),
            BindError::VariableRequired => Diagnostic::error(
                "BIND-E-VARIABLE-REQUIRED",
                DiagnosticPhase::Bind,
                "Variable required - can't assign to this expression",
            ),
            BindError::SyntaxError => Diagnostic::error(
                "BIND-E-SYNTAX-ERROR",
                DiagnosticPhase::Bind,
                "Syntax error",
            ),
            BindError::InvalidUseOfMe => Diagnostic::error(
                "BIND-E-INVALID-USE-OF-ME",
                DiagnosticPhase::Bind,
                "Invalid use of Me keyword",
            )
            .with_help("`Me` names the instance of a class, form or document module."),
            BindError::MethodOrDataMemberNotFound { name } => Diagnostic::error(
                "BIND-E-METHOD-OR-DATA-MEMBER-NOT-FOUND",
                DiagnosticPhase::Bind,
                "Method or data member not found",
            )
            .with_help(format!(
                "`{name}` is not a member the receiver's type (or the qualifying module) exposes here; a Private member is reached by its bare name inside its own module."
            )),
            BindError::UserDefinedTypeNotDefined { name } => Diagnostic::error(
                "BIND-E-USER-DEFINED-TYPE-NOT-DEFINED",
                DiagnosticPhase::Bind,
                "User-defined type not defined",
            )
            .with_help(format!(
                "No project, reference or library defines `{name}`; check the spelling and the project references."
            )),
            BindError::Malformed(message) => Diagnostic::error(
                "BIND-E-MALFORMED-CONSTRUCT",
                DiagnosticPhase::Bind,
                format!("malformed construct: {message}"),
            ),
            BindError::Unsupported(message) => Diagnostic::error(
                "BIND-E-UNSUPPORTED-CONSTRUCT",
                DiagnosticPhase::Bind,
                format!("unsupported construct: {message}"),
            )
            .with_help("This construct is parsed but not yet lowered by the clean binder."),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::BindError;

    #[test]
    fn unresolved_name_has_stable_code() {
        let diagnostic = BindError::Unresolved {
            name: "Missing".to_string(),
            context: "expression".to_string(),
        }
        .to_diagnostic();
        assert_eq!(diagnostic.code.as_str(), "BIND-E-UNRESOLVED-NAME");
    }

    #[test]
    fn ambiguous_name_has_stable_code() {
        let diagnostic = BindError::AmbiguousName {
            name: "Dup".to_string(),
        }
        .to_diagnostic();
        assert_eq!(diagnostic.code.as_str(), "BIND-E-AMBIGUOUS-NAME");
        assert!(diagnostic.message.contains("Ambiguous name detected: Dup"));
    }

    #[test]
    fn module_as_value_has_stable_code() {
        let diagnostic = BindError::ExpectedVariableOrProcedureNotModule {
            name: "Clash".to_string(),
        }
        .to_diagnostic();
        assert_eq!(
            diagnostic.code.as_str(),
            "BIND-E-EXPECTED-VARIABLE-OR-PROCEDURE-NOT-MODULE"
        );
        assert!(
            diagnostic
                .message
                .contains("expected variable or procedure, not module: Clash")
        );
    }

    #[test]
    fn byref_type_mismatch_has_stable_code() {
        let diagnostic = BindError::ByRefTypeMismatch {
            expected: "Long".to_string(),
            actual: "Integer".to_string(),
        }
        .to_diagnostic();
        assert_eq!(diagnostic.code.as_str(), "BIND-E-BYREF-TYPE-MISMATCH");
        assert!(
            diagnostic
                .message
                .contains("ByRef argument type mismatch: expected Long, got Integer")
        );
    }

    #[test]
    fn wrong_number_of_arguments_has_stable_code() {
        let diagnostic =
            BindError::WrongNumberOfArgumentsOrInvalidPropertyAssignment.to_diagnostic();
        assert_eq!(diagnostic.code.as_str(), "BIND-E-WRONG-NUMBER-OF-ARGUMENTS");
        assert!(
            diagnostic
                .message
                .contains("Wrong number of arguments or invalid property assignment")
        );
    }

    #[test]
    fn argument_not_optional_has_stable_code() {
        let diagnostic = BindError::ArgumentNotOptional {
            parameter: "b".to_string(),
        }
        .to_diagnostic();
        assert_eq!(diagnostic.code.as_str(), "BIND-E-ARGUMENT-NOT-OPTIONAL");
        assert_eq!(diagnostic.message, "Argument not optional");
        assert!(diagnostic.help.unwrap().contains("`b`"));
    }

    #[test]
    fn named_argument_not_found_has_stable_code() {
        let diagnostic = BindError::NamedArgumentNotFound {
            name: "NotAParam".to_string(),
        }
        .to_diagnostic();
        assert_eq!(diagnostic.code.as_str(), "BIND-E-NAMED-ARGUMENT-NOT-FOUND");
        assert!(
            diagnostic
                .message
                .contains("Named argument not found: NotAParam")
        );
    }

    #[test]
    fn expected_function_or_variable_has_stable_code() {
        let diagnostic = BindError::ExpectedFunctionOrVariable {
            name: "DoIt".to_string(),
        }
        .to_diagnostic();
        assert_eq!(
            diagnostic.code.as_str(),
            "BIND-E-EXPECTED-FUNCTION-OR-VARIABLE"
        );
        assert!(
            diagnostic
                .message
                .contains("Expected Function or variable: DoIt")
        );
    }

    #[test]
    fn expected_array_has_vba_message() {
        let diagnostic = BindError::ExpectedArray {
            name: "s.Value".to_string(),
        }
        .to_diagnostic();
        assert_eq!(diagnostic.code.as_str(), "BIND-E-EXPECTED-ARRAY");
        assert_eq!(diagnostic.message, "Expected array");
    }
}
