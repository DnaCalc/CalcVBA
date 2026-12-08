//! The workspace: projects, their modules and references, and edits.
//!
//! A project is held in the compiler's own input shape
//! ([`SymbolProjectManifest`]) with its module texts kept separately so an
//! edit replaces one module. Each query builds the compiler's input from the
//! current texts, so the language service always analyses exactly what the
//! compiler would compile. A module's parse and line index are rebuilt only
//! when its text changes; the project analysis (the compiler's resolution
//! environment) is rebuilt lazily on the first query after any edit.

use std::cell::{OnceCell, RefCell};
use std::path::Path;
use std::rc::Rc;

use calcvba_symbol::cond_comp;
use calcvba_symbol::manifest::{
    ModuleAttributes, ModuleKind, ModuleUnit, ProjectReference, ReferencedProjectManifest,
    SymbolProjectManifest,
};
use calcvba_symbol::model::fold_identifier;
use calcvba_symbol::portability::Mode;
use calcvba_symbol::{CatalogTypeLibResolver, TypeLibResolver};
use calcvba_syntax::Parse;

use crate::analysis::ProjectAnalysis;
use crate::text::LineIndex;

/// A project in the workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ProjectId(pub(crate) u32);

/// A module in the workspace; stable across edits of its text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ModuleId(pub(crate) u32);

/// Errors from workspace operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkspaceError {
    DuplicateProject(String),
    DuplicateModule(String),
    UnknownModule,
    Load(String),
}

impl std::fmt::Display for WorkspaceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            WorkspaceError::DuplicateProject(name) => {
                write!(f, "a project named `{name}` is already open")
            }
            WorkspaceError::DuplicateModule(name) => {
                write!(f, "the project already has a module named `{name}`")
            }
            WorkspaceError::UnknownModule => f.write_str("unknown module"),
            WorkspaceError::Load(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for WorkspaceError {}

pub(crate) struct Project {
    /// The compiler input with `modules` emptied: module texts live in
    /// [`Module`]s and are put back by [`Workspace::compiler_manifest`].
    pub(crate) manifest: SymbolProjectManifest,
    pub(crate) modules: Vec<ModuleId>,
    pub(crate) analysis: RefCell<Option<Rc<ProjectAnalysis>>>,
}

#[derive(Clone)]
pub(crate) struct Module {
    pub(crate) project: ProjectId,
    pub(crate) name: String,
    pub(crate) kind: ModuleKind,
    pub(crate) attributes: ModuleAttributes,
    pub(crate) text: String,
    pub(crate) version: i32,
    pub(crate) line_index: OnceCell<Rc<LineIndex>>,
    pub(crate) parse: OnceCell<Rc<ModuleParse>>,
}

/// One module's parse, as the compiler parses it: conditional compilation
/// first (inactive lines become spaces, so offsets stay those of the text),
/// then the lossless parser. A directive error leaves the raw text parsed.
pub struct ModuleParse {
    pub parse: Parse,
    /// The text the parser saw.
    pub source: String,
    /// The conditional-compilation error, when the directives are unbalanced.
    pub directive_error: Option<String>,
}

/// A set of open projects.
pub struct Workspace {
    typelibs: Rc<dyn TypeLibResolver>,
    mode: Option<Mode>,
    pub(crate) projects: Vec<Project>,
    pub(crate) modules: Vec<Option<Module>>,
}

impl Default for Workspace {
    fn default() -> Self {
        Self::new()
    }
}

impl Workspace {
    /// A workspace resolving type libraries through the built-in catalogue,
    /// compiling each project in the portability mode the host selects for it
    /// (`Mode::for_project`).
    pub fn new() -> Self {
        Self::with_type_libraries(Box::new(CatalogTypeLibResolver))
    }

    pub fn with_type_libraries(typelibs: Box<dyn TypeLibResolver>) -> Self {
        Self {
            typelibs: Rc::from(typelibs),
            mode: None,
            projects: Vec::new(),
            modules: Vec::new(),
        }
    }

    /// Compile every project in `mode`, or in the host's choice for it (`None`).
    pub fn set_portability_mode(&mut self, mode: Option<Mode>) {
        self.mode = mode;
        self.invalidate();
    }

    /// The portability mode `project` compiles in.
    pub fn portability_mode(&self, project: ProjectId) -> Mode {
        self.mode
            .unwrap_or_else(|| Mode::for_project(&self.projects[project.0 as usize].manifest))
    }

    pub(crate) fn typelibs(&self) -> &dyn TypeLibResolver {
        &*self.typelibs
    }

    /// Open a project from the compiler's manifest. Add referenced projects
    /// first (the order `calcvba_project::load_project_closure` returns), so a
    /// referrer sees their current texts.
    pub fn add_project(
        &mut self,
        mut manifest: SymbolProjectManifest,
    ) -> Result<ProjectId, WorkspaceError> {
        if self.project_by_name(&manifest.project_name).is_some() {
            return Err(WorkspaceError::DuplicateProject(manifest.project_name));
        }
        let id = ProjectId(self.projects.len() as u32);
        let units = std::mem::take(&mut manifest.modules);
        self.projects.push(Project {
            manifest,
            modules: Vec::new(),
            analysis: RefCell::new(None),
        });
        for unit in units {
            self.add_module_unit(id, unit)?;
        }
        self.invalidate();
        Ok(id)
    }

    /// Open a `.basproj` (or `.vbp`) and its referenced projects. Returns the
    /// projects in load order; the requested project is last.
    pub fn load_project_file(&mut self, path: &Path) -> Result<Vec<ProjectId>, WorkspaceError> {
        let closure = calcvba_project::load_project_closure(path)
            .map_err(|error| WorkspaceError::Load(error.to_string()))?;
        let mut ids = Vec::new();
        for manifest in closure {
            match self.project_by_name(&manifest.project_name) {
                Some(existing) => ids.push(existing),
                None => ids.push(self.add_project(manifest)?),
            }
        }
        Ok(ids)
    }

    /// Add a module to a project.
    pub fn add_module(
        &mut self,
        project: ProjectId,
        name: &str,
        kind: ModuleKind,
        text: &str,
    ) -> Result<ModuleId, WorkspaceError> {
        let id = self.add_module_unit(
            project,
            ModuleUnit {
                module_name: name.to_string(),
                module_kind: kind,
                attributes: ModuleAttributes::named(name),
                source: text.to_string(),
            },
        )?;
        self.invalidate();
        Ok(id)
    }

    fn add_module_unit(
        &mut self,
        project: ProjectId,
        unit: ModuleUnit,
    ) -> Result<ModuleId, WorkspaceError> {
        if self.module_by_name(project, &unit.module_name).is_some() {
            return Err(WorkspaceError::DuplicateModule(unit.module_name));
        }
        let id = ModuleId(self.modules.len() as u32);
        self.modules.push(Some(Module {
            project,
            name: unit.module_name,
            kind: unit.module_kind,
            attributes: unit.attributes,
            text: unit.source,
            version: 0,
            line_index: OnceCell::new(),
            parse: OnceCell::new(),
        }));
        self.projects[project.0 as usize].modules.push(id);
        Ok(id)
    }

    /// Remove a module from its project.
    pub fn remove_module(&mut self, module: ModuleId) -> Result<(), WorkspaceError> {
        let removed = self
            .modules
            .get_mut(module.0 as usize)
            .and_then(Option::take)
            .ok_or(WorkspaceError::UnknownModule)?;
        self.projects[removed.project.0 as usize]
            .modules
            .retain(|id| *id != module);
        self.invalidate();
        Ok(())
    }

    /// Replace a module's whole text.
    pub fn set_module_text(
        &mut self,
        module: ModuleId,
        text: &str,
        version: i32,
    ) -> Result<(), WorkspaceError> {
        let state = self.module_mut(module)?;
        state.text = text.to_string();
        state.version = version;
        state.line_index = OnceCell::new();
        state.parse = OnceCell::new();
        self.invalidate();
        Ok(())
    }

    /// Replace the bytes `start..end` of a module's text.
    pub fn edit_module_text(
        &mut self,
        module: ModuleId,
        range: crate::text::TextRange,
        replacement: &str,
        version: i32,
    ) -> Result<(), WorkspaceError> {
        let mut text = self.module_state(module)?.text.clone();
        let start = (range.start as usize).min(text.len());
        let end = (range.end as usize).clamp(start, text.len());
        text.replace_range(start..end, replacement);
        self.set_module_text(module, &text, version)
    }

    pub fn projects(&self) -> Vec<ProjectId> {
        (0..self.projects.len() as u32).map(ProjectId).collect()
    }

    pub fn project_name(&self, project: ProjectId) -> &str {
        &self.projects[project.0 as usize].manifest.project_name
    }

    pub fn project_by_name(&self, name: &str) -> Option<ProjectId> {
        let folded = fold_identifier(name);
        self.projects
            .iter()
            .position(|p| fold_identifier(&p.manifest.project_name) == folded)
            .map(|i| ProjectId(i as u32))
    }

    pub fn modules(&self, project: ProjectId) -> Vec<ModuleId> {
        self.projects[project.0 as usize].modules.clone()
    }

    pub fn module_by_name(&self, project: ProjectId, name: &str) -> Option<ModuleId> {
        let folded = fold_identifier(name);
        self.projects[project.0 as usize]
            .modules
            .iter()
            .copied()
            .find(|id| {
                self.module_state(*id)
                    .is_ok_and(|m| fold_identifier(&m.name) == folded)
            })
    }

    pub fn module_project(&self, module: ModuleId) -> Option<ProjectId> {
        self.module_state(module).ok().map(|m| m.project)
    }

    pub fn module_name(&self, module: ModuleId) -> Option<&str> {
        self.module_state(module).ok().map(|m| m.name.as_str())
    }

    pub fn module_kind(&self, module: ModuleId) -> Option<ModuleKind> {
        self.module_state(module).ok().map(|m| m.kind)
    }

    pub fn module_text(&self, module: ModuleId) -> Option<&str> {
        self.module_state(module).ok().map(|m| m.text.as_str())
    }

    pub fn module_version(&self, module: ModuleId) -> Option<i32> {
        self.module_state(module).ok().map(|m| m.version)
    }

    /// The module's line index for its current text.
    pub fn line_index(&self, module: ModuleId) -> Option<Rc<LineIndex>> {
        let state = self.module_state(module).ok()?;
        Some(
            state
                .line_index
                .get_or_init(|| Rc::new(LineIndex::new(&state.text)))
                .clone(),
        )
    }

    /// The module's parse as the compiler makes it, with the project's
    /// conditional-compilation constants applied.
    pub fn module_parse(&self, module: ModuleId) -> Option<Rc<ModuleParse>> {
        let state = self.module_state(module).ok()?;
        let manifest = &self.projects[state.project.0 as usize].manifest;
        Some(
            state
                .parse
                .get_or_init(|| {
                    let constants = cond_comp::base_cc_constants_for_target(
                        &manifest.conditional_constants,
                        manifest.conditional_compilation_target,
                    );
                    let (source, directive_error) =
                        match cond_comp::preprocess(&state.text, &constants) {
                            Ok(source) => (source, None),
                            Err(error) => (state.text.clone(), Some(error)),
                        };
                    Rc::new(ModuleParse {
                        parse: calcvba_syntax::parse(&source),
                        source,
                        directive_error,
                    })
                })
                .clone(),
        )
    }

    /// The manifest the compiler compiles for `project`: its modules with their
    /// current texts, and each referenced workspace project's current public
    /// modules (the modules a referrer binds against, as the project loader
    /// supplies them).
    pub fn compiler_manifest(&self, project: ProjectId) -> SymbolProjectManifest {
        let state = &self.projects[project.0 as usize];
        let mut manifest = state.manifest.clone();
        manifest.modules = state
            .modules
            .iter()
            .filter_map(|id| self.module_state(*id).ok())
            .map(Module::unit)
            .collect();
        for referenced in &mut manifest.reference_projects {
            if let Some(source) = self.project_by_name(&referenced.project_name) {
                *referenced = self.reference_surface(source);
            }
        }
        for reference in &state.manifest.references {
            if let ProjectReference::Project {
                referenced_project_name,
            } = reference
                && !manifest
                    .reference_projects
                    .iter()
                    .any(|r| r.project_name.eq_ignore_ascii_case(referenced_project_name))
                && let Some(source) = self.project_by_name(referenced_project_name)
            {
                manifest
                    .reference_projects
                    .push(self.reference_surface(source));
            }
        }
        manifest
    }

    fn reference_surface(&self, project: ProjectId) -> ReferencedProjectManifest {
        let state = &self.projects[project.0 as usize];
        ReferencedProjectManifest {
            project_name: state.manifest.project_name.clone(),
            project_kind: calcvba_symbol::manifest::ProjectKind::Library,
            modules: state
                .modules
                .iter()
                .filter_map(|id| self.module_state(*id).ok())
                .filter(|m| m.attributes.vb_exposed || m.kind == ModuleKind::Procedural)
                .map(Module::unit)
                .collect(),
            conditional_constants: state.manifest.conditional_constants.clone(),
            conditional_compilation_target: Some(state.manifest.conditional_compilation_target),
        }
    }

    /// A copy of the workspace with `edits` applied, for checking what an
    /// edit would do. Project and module ids are the same as in `self`.
    pub(crate) fn fork_with_edits(&self, edits: &[crate::rename::TextEdit]) -> Workspace {
        let mut fork = Workspace {
            typelibs: self.typelibs.clone(),
            mode: self.mode,
            projects: self
                .projects
                .iter()
                .map(|p| Project {
                    manifest: p.manifest.clone(),
                    modules: p.modules.clone(),
                    analysis: RefCell::new(None),
                })
                .collect(),
            modules: self.modules.clone(),
        };
        for (module, text) in crate::rename::apply_edits(self, edits) {
            let _ = fork.set_module_text(module, &text, self.module_version(module).unwrap_or(0));
        }
        fork
    }

    pub(crate) fn module_state(&self, module: ModuleId) -> Result<&Module, WorkspaceError> {
        self.modules
            .get(module.0 as usize)
            .and_then(Option::as_ref)
            .ok_or(WorkspaceError::UnknownModule)
    }

    fn module_mut(&mut self, module: ModuleId) -> Result<&mut Module, WorkspaceError> {
        self.modules
            .get_mut(module.0 as usize)
            .and_then(Option::as_mut)
            .ok_or(WorkspaceError::UnknownModule)
    }

    /// Drop every project analysis. Edits in one project change what its
    /// referrers bind against, so all are rebuilt on their next query.
    fn invalidate(&mut self) {
        for project in &self.projects {
            project.analysis.borrow_mut().take();
        }
    }

    /// The project's analysis for the current texts.
    pub(crate) fn analysis(&self, project: ProjectId) -> Rc<ProjectAnalysis> {
        let state = &self.projects[project.0 as usize];
        if let Some(analysis) = state.analysis.borrow().as_ref() {
            return analysis.clone();
        }
        let analysis = Rc::new(ProjectAnalysis::build(self, project));
        *state.analysis.borrow_mut() = Some(analysis.clone());
        analysis
    }
}

impl Module {
    fn unit(&self) -> ModuleUnit {
        ModuleUnit {
            module_name: self.name.clone(),
            module_kind: self.kind,
            attributes: self.attributes.clone(),
            source: self.text.clone(),
        }
    }
}
