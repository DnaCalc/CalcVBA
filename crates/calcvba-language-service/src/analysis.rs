//! One project's analysis: the compiler's resolution environment and its
//! compile result, built from the workspace's current texts.

use std::sync::{Arc, OnceLock};

use calcvba_bind::{BindError, LocatedBindError, SemanticModel};
use calcvba_symbol::cond_comp;
use calcvba_symbol::manifest::SymbolProjectManifest;
use calcvba_symbol::{ResolutionEnvironment, SymbolModelError};

use crate::text::TextRange;
use crate::workspace::{ModuleId, ProjectId, Solution};

pub(crate) struct ProjectAnalysis {
    pub(crate) project: ProjectId,
    /// The compiler's input for this project.
    pub(crate) manifest: SymbolProjectManifest,
    /// The resolution environment the binder binds against.
    pub(crate) env: Result<ResolutionEnvironment, SymbolModelError>,
    /// `env.all_modules()` index → the workspace module it was parsed from.
    pub(crate) env_modules: Vec<Option<ModuleId>>,
    compile: OnceLock<Option<CompileFailure>>,
    semantic: OnceLock<Arc<SemanticModel>>,
}

/// The compiler's first compile error for a project, and where it is.
#[derive(Debug)]
pub(crate) struct CompileFailure {
    pub(crate) error: LocatedBindError,
    pub(crate) module: Option<ModuleId>,
    pub(crate) range: Option<TextRange>,
}

impl ProjectAnalysis {
    pub(crate) fn build(ws: &Solution, project: ProjectId) -> Self {
        let manifest = ws.compiler_manifest(project);
        // Environment-based queries need a resolvable tree while editing.
        // The binder's tolerant analysis recovers from the original text.
        let repaired = repaired_manifest(&manifest);
        let effective = calcvba_symbol::scripting::with_builtin_scripting(
            &repaired,
            ws.typelibs().dictionary_source(),
        );
        let env = calcvba_symbol::build_resolution_environment(&effective, ws.typelibs());
        let mut env_modules = Vec::new();
        if let Ok(env) = &env {
            // Active modules come first, in the manifest's (the workspace's) order.
            let active = ws.modules(project);
            for (index, module) in env.all_modules().enumerate() {
                env_modules.push(if module.is_active {
                    active.get(index).copied()
                } else {
                    None
                });
            }
        }
        // Referenced projects' modules come after the active ones, in reference
        // order; map each to its workspace module where that project is open.
        let mut analysis = Self {
            project,
            manifest,
            env,
            env_modules,
            compile: OnceLock::new(),
            semantic: OnceLock::new(),
        };
        analysis.map_referenced_modules(ws);
        analysis
    }

    fn map_referenced_modules(&mut self, ws: &Solution) {
        let Ok(env) = &self.env else {
            return;
        };
        let active = env.modules().count();
        let mut index = active;
        for referenced in &self.manifest.reference_projects {
            let source = ws.project_by_name(&referenced.project_name);
            for module in &referenced.modules {
                if index >= self.env_modules.len() {
                    return;
                }
                self.env_modules[index] =
                    source.and_then(|project| ws.module_by_name(project, &module.module_name));
                index += 1;
            }
        }
    }

    /// The compiler's compile result for the current texts: the same binding
    /// the host does when it loads the project, with the error's place.
    pub(crate) fn compile(&self, ws: &Solution) -> Option<&CompileFailure> {
        self.compile
            .get_or_init(|| {
                let error = calcvba_bind::bind_program_located(
                    &self.manifest,
                    ws.typelibs(),
                    ws.portability_mode(self.project),
                )
                .err()?;
                let (module, range) = self.locate(ws, &error);
                Some(CompileFailure {
                    error,
                    module,
                    range,
                })
            })
            .as_ref()
    }

    /// The binder's error-tolerant analysis of the original project text.
    pub(crate) fn semantic(&self, ws: &Solution) -> &SemanticModel {
        self.semantic_model(ws)
    }

    /// [`Self::semantic`], shared.
    pub(crate) fn semantic_model(&self, ws: &Solution) -> &Arc<SemanticModel> {
        self.semantic.get_or_init(|| {
            Arc::new(calcvba_bind::analyze_program(
                &self.manifest,
                ws.typelibs(),
                ws.portability_mode(self.project),
            ))
        })
    }

    pub(crate) fn locate(
        &self,
        ws: &Solution,
        located: &LocatedBindError,
    ) -> (Option<ModuleId>, Option<TextRange>) {
        if let Some(site) = &located.site {
            let module = self.module_named(ws, &site.module);
            return (module, Some(TextRange::new(site.span.start, site.span.end)));
        }
        match &located.error {
            BindError::Symbol(SymbolModelError::Parse { module, errors, .. }) => {
                let module = ws.module_by_name(self.project, module);
                let range = errors.first().map(|e| TextRange::new(e.offset, e.offset));
                (module, range)
            }
            // A directive error without a site: the compiler stops at the
            // first module, in project order, whose directives fail, at the
            // failing directive.
            BindError::Symbol(SymbolModelError::Syntax(_)) => ws
                .modules(self.project)
                .into_iter()
                .find_map(|m| {
                    let parse = ws.module_parse(m)?;
                    parse
                        .directive_error
                        .is_some()
                        .then_some((Some(m), parse.directive_error_range))
                })
                .unwrap_or((None, None)),
            _ => (None, None),
        }
    }

    /// The name the compiler scanned `module` under (its VB_Name).
    pub(crate) fn scanned_name(&self, module: ModuleId) -> Option<&str> {
        let env = self.env.as_ref().ok()?;
        env.all_modules()
            .zip(&self.env_modules)
            .find(|(_, id)| **id == Some(module))
            .map(|(m, _)| m.module_name)
    }

    /// The workspace module the compiler scanned under `name` (its VB_Name).
    pub(crate) fn module_named(&self, ws: &Solution, name: &str) -> Option<ModuleId> {
        let by_scan = self.env.as_ref().ok().and_then(|env| {
            env.all_modules()
                .zip(&self.env_modules)
                .find(|(m, _)| m.module_name.eq_ignore_ascii_case(name))
                .and_then(|(_, id)| *id)
        });
        by_scan.or_else(|| ws.module_by_name(self.project, name))
    }
}

/// `manifest` with the lines that fail to parse blanked in every module.
fn repaired_manifest(manifest: &SymbolProjectManifest) -> SymbolProjectManifest {
    let mut repaired = manifest.clone();
    let constants = cond_comp::base_cc_constants_for_target(
        &manifest.conditional_constants,
        manifest.conditional_compilation_target,
    );
    for module in &mut repaired.modules {
        module.source = repair_source(&module.source, &constants);
    }
    for referenced in &mut repaired.reference_projects {
        let constants = cond_comp::base_cc_constants_for_target(
            &referenced.conditional_constants,
            referenced
                .conditional_compilation_target
                .unwrap_or(manifest.conditional_compilation_target),
        );
        for module in &mut referenced.modules {
            module.source = repair_source(&module.source, &constants);
        }
    }
    repaired
}

/// `source` with each line holding a parse error replaced by spaces, until
/// it parses; offsets are unchanged. Directive lines are blanked when the
/// directives do not balance.
pub(crate) fn repair_source(source: &str, constants: &cond_comp::CcConstants) -> String {
    let mut bytes = source.as_bytes().to_vec();
    for _ in 0..64 {
        let text = String::from_utf8_lossy(&bytes).into_owned();
        let preprocessed = match cond_comp::preprocess(&text, constants) {
            Ok(preprocessed) => preprocessed,
            Err(_) => {
                blank_lines_where(&mut bytes, |line| line.trim_start().starts_with('#'));
                continue;
            }
        };
        let parse = calcvba_syntax::parse(&preprocessed);
        if parse.errors().is_empty() {
            return text;
        }
        let before = bytes.clone();
        for error in parse.errors() {
            blank_line_at(&mut bytes, error.offset as usize);
        }
        if bytes == before {
            break;
        }
    }
    // Still unparsable: keep only the line structure.
    bytes
        .iter()
        .map(|b| {
            if matches!(b, b'\r' | b'\n') {
                *b as char
            } else {
                ' '
            }
        })
        .collect()
}

fn blank_line_at(bytes: &mut [u8], offset: usize) {
    let offset = offset.min(bytes.len());
    let start = bytes[..offset]
        .iter()
        .rposition(|b| *b == b'\n')
        .map_or(0, |i| i + 1);
    let end = bytes[offset..]
        .iter()
        .position(|b| *b == b'\n')
        .map_or(bytes.len(), |i| offset + i);
    for b in &mut bytes[start..end] {
        if *b != b'\r' {
            *b = b' ';
        }
    }
}

fn blank_lines_where(bytes: &mut [u8], blank: impl Fn(&str) -> bool) {
    let mut start = 0;
    while start < bytes.len() {
        let end = bytes[start..]
            .iter()
            .position(|b| *b == b'\n')
            .map_or(bytes.len(), |i| start + i);
        if blank(&String::from_utf8_lossy(&bytes[start..end])) {
            for b in &mut bytes[start..end] {
                if *b != b'\r' {
                    *b = b' ';
                }
            }
        }
        start = end + 1;
    }
}
