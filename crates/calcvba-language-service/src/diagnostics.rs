//! Diagnostics: the compiler's own, located in module text.
//!
//! A project's compile error is the error the compiler returns when the host
//! loads the project (the binder on the same manifest, through
//! `calcvba_bind::bind_program_located`, which also names the module and span
//! the error was raised at), converted by the compiler's own `to_diagnostic`. The
//! compiler stops at its first error, as the VBE's Debug > Compile does.
//! Every module that fails to parse is reported, each with the diagnostic the
//! compiler gives when that module is the first to fail: its first parse
//! error, noting how many more the parser recovered from.

use calcvba_bind::{BindError, LocatedBindError};
use calcvba_diagnostics::Diagnostic;
use calcvba_symbol::SymbolModelError;
use calcvba_symbol::manifest::{ProjectKind, ProjectReference};
use calcvba_syntax::SyntaxKind;

use crate::text::TextRange;
use crate::workspace::{ModuleId, ProjectId, Solution};

const UNAVAILABLE_TYPE_LIBRARY: &str = "BIND-E-TYPE-LIBRARY-UNAVAILABLE";

/// A compiler diagnostic and where an editor marks it.
#[derive(Debug, Clone, PartialEq)]
pub struct WorkspaceDiagnostic {
    /// The module the diagnostic belongs to, when the compiler locates it.
    pub module: Option<ModuleId>,
    /// The marked text: the token at the compiler's offset, or the
    /// compiler's span. `None` when the compiler gives no position.
    pub range: Option<TextRange>,
    /// The compiler's diagnostic, unchanged.
    pub diagnostic: Diagnostic,
}

impl Solution {
    /// Every diagnostic of `project`, for an editor: the compiler's own
    /// error first, then the syntax and compile errors the binder's
    /// error-tolerant analysis finds in the rest of the project.
    pub fn diagnostics(&self, project: ProjectId) -> Vec<WorkspaceDiagnostic> {
        self.collect_diagnostics(project, true)
    }

    /// What Debug > Compile reports for `project`: syntax errors in each
    /// module, then the compiler's first compile error once the project
    /// parses. The compile stops at its first error.
    pub fn compile_diagnostics(&self, project: ProjectId) -> Vec<WorkspaceDiagnostic> {
        self.collect_diagnostics(project, false)
    }

    /// What a host reports when it compiles `project` to run it: each
    /// project of its [`Solution::project_closure`] in load order, referenced
    /// projects first, as [`Self::compile_diagnostics`] reports it, up to
    /// the first project that fails.
    pub fn closure_compile_diagnostics(&self, project: ProjectId) -> Vec<WorkspaceDiagnostic> {
        let run = self.as_run(project);
        let mut out = Vec::new();
        for unit in run.project_closure(project) {
            let diagnostics = run.compile_diagnostics(unit);
            let failed = diagnostics
                .iter()
                .any(|d| d.diagnostic.severity == calcvba_diagnostics::DiagnosticSeverity::Error);
            out.extend(diagnostics);
            if failed {
                break;
            }
        }
        out
    }

    fn collect_diagnostics(&self, project: ProjectId, every: bool) -> Vec<WorkspaceDiagnostic> {
        let mut out = Vec::new();
        let analysis = self.analysis(project);
        // A broken source reference changes the VBE's unresolved-name error.
        // A project that never needs an unresolved name can still compile.
        let missing_project_reference = analysis.manifest.project_kind == ProjectKind::Host
            && analysis.manifest.references.iter().any(|reference| {
                let ProjectReference::Project {
                    referenced_project_name,
                } = reference
                else {
                    return false;
                };
                !analysis.manifest.reference_projects.iter().any(|project| {
                    project
                        .project_name
                        .eq_ignore_ascii_case(referenced_project_name)
                })
            });
        let unavailable = analysis
            .env
            .as_ref()
            .map(|env| env.unavailable_type_libraries())
            .unwrap_or_default();
        let failure = analysis.compile(self);
        let mut parse_clean = true;
        for module in self.modules(project) {
            let (Some(parse), Some(name)) = (self.module_parse(module), self.module_name(module))
            else {
                continue;
            };
            if let Some(error) = &parse.directive_error {
                parse_clean = false;
                let compiler_reports_this = failure.is_some_and(|f| {
                    f.module == Some(module)
                        && matches!(
                            f.error.error,
                            calcvba_bind::BindError::Symbol(SymbolModelError::Syntax(_))
                        )
                });
                if !compiler_reports_this {
                    out.push(WorkspaceDiagnostic {
                        module: Some(module),
                        range: parse.directive_error_range,
                        diagnostic: calcvba_bind::BindError::Symbol(SymbolModelError::Syntax(
                            error.clone(),
                        ))
                        .to_diagnostic(),
                    });
                }
                continue;
            }
            let errors = parse.parse.errors();
            let Some(first) = errors.first() else {
                continue;
            };
            parse_clean = false;
            let compiler_reports_this = failure.is_some_and(|f| {
                f.module == Some(module)
                    && matches!(
                        f.error.error,
                        calcvba_bind::BindError::Symbol(SymbolModelError::Parse { .. })
                    )
            });
            if !compiler_reports_this {
                // What the compiler reports for this module when it is the
                // first that fails to parse.
                let error = calcvba_bind::BindError::Symbol(SymbolModelError::Parse {
                    module: name.to_string(),
                    source_text: parse.source.clone(),
                    errors: errors.to_vec(),
                });
                out.push(WorkspaceDiagnostic {
                    module: Some(module),
                    range: Some(parse_error_range(self, module, first)),
                    diagnostic: error.to_diagnostic(),
                });
            }
        }
        // A parse error is marked where the VBE selects it (the whole line
        // that does not parse); any other error at a point marks its token.
        let marked = |module: Option<ModuleId>,
                      range: Option<TextRange>,
                      error: &calcvba_bind::BindError| match (module, range) {
            (Some(module), Some(range))
                if matches!(error, calcvba_bind::BindError::SyntaxError) =>
            {
                self.module_parse(module).map(|parse| {
                    let (start, end) =
                        calcvba_syntax::logical_line_span(&parse.source, range.start);
                    TextRange::new(start, end)
                })
            }
            (Some(module), Some(range)) if range.is_empty() => Some(match error {
                calcvba_bind::BindError::Symbol(SymbolModelError::Parse { errors, .. }) => {
                    errors.iter().find(|e| e.offset == range.start).map_or_else(
                        || token_range_at(self, module, range.start),
                        |e| parse_error_range(self, module, e),
                    )
                }
                _ => token_range_at(self, module, range.start),
            }),
            (_, range) => range,
        };
        let first = failure.map(|failure| WorkspaceDiagnostic {
            module: failure.module,
            range: marked(failure.module, failure.range, &failure.error.error),
            diagnostic: binding_diagnostic(&failure.error, unavailable, missing_project_reference),
        });
        if let Some(first) = &first {
            let is_syntax = failure.is_some_and(|f| {
                matches!(
                    f.error.error,
                    calcvba_bind::BindError::Symbol(
                        SymbolModelError::Parse { .. } | SymbolModelError::Syntax(_)
                    )
                )
            });
            // The compiler's syntax error is always reported; its compile
            // error only once every module parses, as the VBE compiles only
            // then.
            if is_syntax || parse_clean {
                out.insert(0, first.clone());
            }
        }
        if !every {
            return out;
        }
        // Report the additional broken lines from the tolerant binder. The
        // initial pass already placed each module's first syntax diagnostic;
        // the binder places every failing directive at its site.
        for error in &analysis.semantic(self).errors {
            let (module, range) = analysis.locate(self, error);
            let range = marked(module, range, &error.error);
            if matches!(
                error.error,
                calcvba_bind::BindError::Symbol(SymbolModelError::Parse { .. })
            ) && out.iter().any(|d| {
                d.module == module
                    && d.range == range
                    && d.diagnostic.code.as_str() == "SYN-E-PARSE"
            }) {
                continue;
            }
            let diagnostic = WorkspaceDiagnostic {
                module,
                range,
                diagnostic: binding_diagnostic(error, unavailable, missing_project_reference),
            };
            // A diagnostic already listed (the first directive error of a
            // module, the compiler's own error) is not listed again.
            let listed = |d: &WorkspaceDiagnostic| {
                d.diagnostic.code == diagnostic.diagnostic.code
                    && (diagnostic.diagnostic.code.as_str() == UNAVAILABLE_TYPE_LIBRARY
                        || (d.module == diagnostic.module
                            && d.range == diagnostic.range
                            && d.diagnostic.message == diagnostic.diagnostic.message))
            };
            if !first.iter().chain(&out).any(listed) {
                out.push(diagnostic);
            }
        }
        out
    }

    /// The diagnostics located in `module`.
    pub fn module_diagnostics(&self, module: ModuleId) -> Vec<WorkspaceDiagnostic> {
        let Some(project) = self.module_project(module) else {
            return Vec::new();
        };
        self.diagnostics(project)
            .into_iter()
            .filter(|d| d.module == Some(module))
            .collect()
    }

    /// Why [`Self::declared_symbols`] may lack a declaration of `module`: the
    /// declarations the compiler rejects and the lines that do not parse, as
    /// [`Self::module_diagnostics`] reports them.
    pub fn declaration_errors(&self, module: ModuleId) -> Vec<WorkspaceDiagnostic> {
        let Some(project) = self.module_project(module) else {
            return Vec::new();
        };
        let analysis = self.analysis(project);
        let codes: Vec<_> = analysis
            .semantic(self)
            .errors
            .iter()
            .filter(|error| matches!(error.error, BindError::Symbol(_)))
            .map(|error| error.to_diagnostic().code)
            .collect();
        if codes.is_empty() {
            return Vec::new();
        }
        self.module_diagnostics(module)
            .into_iter()
            .filter(|d| codes.contains(&d.diagnostic.code))
            .collect()
    }
}

/// A failed lookup explicitly naming an unavailable reference depends on the
/// reference's metadata. Other unresolved names can still be source errors.
fn binding_diagnostic(
    error: &LocatedBindError,
    unavailable: &[String],
    missing_project_reference: bool,
) -> Diagnostic {
    let mut diagnostic = error.to_diagnostic();
    let name = match &error.error {
        BindError::VariableNotDefined { name }
        | BindError::SubOrFunctionNotDefined { name }
        | BindError::UserDefinedTypeNotDefined { name }
        | BindError::Unresolved { name, .. } => name,
        _ => return diagnostic,
    };
    if missing_project_reference {
        diagnostic.code = "BIND-E-PROJECT-REFERENCE-UNAVAILABLE".into();
        diagnostic.message = "Can't find project or library".into();
        diagnostic.help = None;
        return diagnostic;
    }
    let qualifier = name.split('.').next().unwrap_or(name);
    if unavailable
        .iter()
        .any(|name| name.eq_ignore_ascii_case(qualifier))
    {
        diagnostic.code = UNAVAILABLE_TYPE_LIBRARY.into();
        diagnostic.message = format!(
            "Referenced type library metadata is unavailable ({})",
            unavailable.join(", ")
        );
        diagnostic.help = None;
    }
    diagnostic
}

/// Where the VBE selects `error` in `module`: the whole line that does not
/// parse, or the token at an error with a message of its own.
fn parse_error_range(
    ws: &Solution,
    module: ModuleId,
    error: &calcvba_syntax::ParseError,
) -> TextRange {
    match (error.kind, ws.module_parse(module)) {
        (calcvba_syntax::ParseErrorKind::OwnSpan { end }, _) => TextRange::new(error.offset, end),
        (calcvba_syntax::ParseErrorKind::Line, Some(parse)) => {
            let (start, end) = error.vbe_span(&parse.source);
            TextRange::new(start, end)
        }
        _ => token_range_at(ws, module, error.offset),
    }
}

/// The non-trivia token starting at or covering `offset`, or an empty range
/// there when the offset is at a line break or the end of the text.
fn token_range_at(ws: &Solution, module: ModuleId, offset: u32) -> TextRange {
    let Some(parse) = ws.module_parse(module) else {
        return TextRange::new(offset, offset);
    };
    let mut found = None;
    crate::syntax::visit_tokens(parse.parse.syntax(), &mut |token| {
        let end = token.offset + token.text.len() as u32;
        if found.is_none()
            && token.offset <= offset
            && offset < end
            && !matches!(token.kind, SyntaxKind::Newline | SyntaxKind::Whitespace)
        {
            found = Some(TextRange::new(token.offset, end));
        }
    });
    found.unwrap_or(TextRange::new(offset, offset))
}
