//! One project's analysis: the compiler's resolution environment and its
//! compile result, built from the workspace's current texts.

use std::cell::OnceCell;

use calcvba_bind::BindError;
use calcvba_symbol::manifest::SymbolProjectManifest;
use calcvba_symbol::{ResolutionEnvironment, SymbolModelError};

use crate::text::TextRange;
use crate::workspace::{ModuleId, ProjectId, Workspace};

pub(crate) struct ProjectAnalysis {
    pub(crate) project: ProjectId,
    /// The compiler's input for this project.
    pub(crate) manifest: SymbolProjectManifest,
    /// The resolution environment the binder binds against.
    pub(crate) env: Result<ResolutionEnvironment, SymbolModelError>,
    /// `env.all_modules()` index → the workspace module it was parsed from.
    pub(crate) env_modules: Vec<Option<ModuleId>>,
    compile: OnceCell<Option<CompileFailure>>,
}

/// The compiler's first compile error for a project, and where it is.
#[derive(Debug)]
pub(crate) struct CompileFailure {
    pub(crate) error: BindError,
    pub(crate) module: Option<ModuleId>,
    pub(crate) range: Option<TextRange>,
}

impl ProjectAnalysis {
    pub(crate) fn build(ws: &Workspace, project: ProjectId) -> Self {
        let manifest = ws.compiler_manifest(project);
        let effective = calcvba_symbol::scripting::with_builtin_scripting(
            &manifest,
            ws.typelibs().dictionary_source(),
        );
        let env = calcvba_symbol::build_resolution_environment(&effective, ws.typelibs());
        let env_modules = match &env {
            Ok(env) => env
                .all_modules()
                .map(|m| {
                    if m.is_active {
                        ws.module_by_name(project, m.module_name)
                    } else {
                        None
                    }
                })
                .collect(),
            Err(_) => Vec::new(),
        };
        // Referenced projects' modules come after the active ones, in reference
        // order; map each to its workspace module where that project is open.
        let mut analysis = Self {
            project,
            manifest,
            env,
            env_modules,
            compile: OnceCell::new(),
        };
        analysis.map_referenced_modules(ws);
        analysis
    }

    fn map_referenced_modules(&mut self, ws: &Workspace) {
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

    /// The compiler's compile result for the current texts: the same call the
    /// host makes when it loads the project.
    pub(crate) fn compile(&self, ws: &Workspace) -> Option<&CompileFailure> {
        self.compile
            .get_or_init(|| {
                let error = calcvba_bind::bind_program_with_portability(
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

    fn locate(&self, ws: &Workspace, error: &BindError) -> (Option<ModuleId>, Option<TextRange>) {
        match error {
            BindError::Symbol(SymbolModelError::Parse { module, errors, .. }) => {
                let module = ws.module_by_name(self.project, module);
                let range = errors.first().map(|e| TextRange::new(e.offset, e.offset));
                (module, range)
            }
            // A directive error names no module: the compiler stops at the
            // first module, in project order, whose directives fail.
            BindError::Symbol(SymbolModelError::Syntax(_)) => {
                let module = ws.modules(self.project).into_iter().find(|m| {
                    ws.module_parse(*m)
                        .is_some_and(|p| p.directive_error.is_some())
                });
                (module, None)
            }
            _ => (None, None),
        }
    }
}
