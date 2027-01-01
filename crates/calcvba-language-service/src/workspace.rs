//! The workspace and its immutable solution snapshots.
//!
//! A [`Solution`] is an immutable snapshot of every open project and module,
//! as Roslyn's is: a value that never changes once made. Each change makes a
//! new solution that shares every unchanged module (its text, parse and line
//! index) with the one it came from, so snapshots are cheap to keep and to
//! hand to other threads. A [`Workspace`] holds the current solution and
//! moves it forward as edits arrive.
//!
//! A project is held in the compiler's own input shape
//! ([`SymbolProjectManifest`]) with its module texts kept separately so an
//! edit replaces one module. Each query builds the compiler's input from the
//! snapshot's texts, so the language service always analyses exactly what the
//! compiler would compile. A module's parse and line index are built once per
//! text; a project's analysis (the compiler's resolution environment) once
//! per snapshot, on its first query.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet, VecDeque};
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

use calcvba_symbol::TypeLibResolver;
use calcvba_symbol::cond_comp;
use calcvba_symbol::manifest::{
    ModuleAttributes, ModuleKind, ModuleUnit, ProjectReference, ReferencedProjectManifest,
    SymbolProjectManifest,
};
use calcvba_symbol::model::fold_identifier;
use calcvba_symbol::portability::Mode;
use calcvba_syntax::Parse;

use crate::analysis::ProjectAnalysis;
use crate::text::LineIndex;

/// A project in the workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ProjectId(pub(crate) u32);

/// A spelling of the id, which no other project of the workspace ever has.
impl std::fmt::Display for ProjectId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "project-{}", self.0)
    }
}

/// A module in the workspace; stable across edits of its text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ModuleId(pub(crate) u32);

/// Errors from workspace operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkspaceError {
    DuplicateProject(String),
    /// A project file whose project has the name of an open project read
    /// from another file (or from none).
    ProjectNameTaken {
        name: String,
        /// The file the open project was read from.
        open: Option<PathBuf>,
        /// The file asked for.
        requested: PathBuf,
    },
    /// Two projects of one name among a project and what it references,
    /// directly or not: its code could not tell them apart.
    SameNameInReferences {
        project: String,
        name: String,
    },
    /// References for `project` that `referrer`, an open project that
    /// references it, would see two projects named `name` through.
    SameNameInReferrer {
        project: String,
        name: String,
        referrer: String,
        /// The file `referrer` was read from.
        file: Option<PathBuf>,
    },
    DuplicateModule(String),
    UnknownModule,
    /// The project is not open (or was closed).
    UnknownProject,
    /// A text range that is reversed, runs past the end of the module's
    /// text, or splits a character.
    InvalidRange {
        start: u32,
        end: u32,
    },
    Load(String),
    /// The workspace moved on from the snapshot a change was made against.
    StaleSnapshot {
        expected: u64,
        current: u64,
    },
}

impl std::fmt::Display for WorkspaceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            WorkspaceError::DuplicateProject(name) => {
                write!(f, "a project named `{name}` is already open")
            }
            WorkspaceError::ProjectNameTaken {
                name,
                open,
                requested,
            } => {
                write!(f, "a project named `{name}` is already open")?;
                if let Some(open) = open {
                    write!(f, " from `{}`", open.display())?;
                }
                write!(
                    f,
                    "; `{}` holds another project with that name",
                    requested.display()
                )
            }
            WorkspaceError::SameNameInReferences { project, name } => write!(
                f,
                "`{project}` and the projects it references must have different names: more than one is named `{name}`"
            ),
            WorkspaceError::SameNameInReferrer {
                project,
                name,
                referrer,
                file,
            } => {
                write!(f, "`{project}` cannot have these references: `{referrer}`")?;
                if let Some(file) = file {
                    write!(f, ", open from `{}`,", file.display())?;
                }
                write!(
                    f,
                    " references `{project}` and would see more than one project named `{name}`"
                )
            }
            WorkspaceError::DuplicateModule(name) => {
                write!(f, "the project already has a module named `{name}`")
            }
            WorkspaceError::UnknownModule => f.write_str("unknown module"),
            WorkspaceError::UnknownProject => f.write_str("unknown project"),
            WorkspaceError::InvalidRange { start, end } => write!(
                f,
                "the range {start}..{end} is not a range of the module's text on character boundaries"
            ),
            WorkspaceError::Load(message) => f.write_str(message),
            WorkspaceError::StaleSnapshot { expected, current } => write!(
                f,
                "the change was made against snapshot {expected}, the workspace is at {current}"
            ),
        }
    }
}

impl std::error::Error for WorkspaceError {}

/// A type library resolver that snapshots can share between threads.
pub type SharedTypeLibResolver = Arc<dyn TypeLibResolver + Send + Sync>;

/// A reference to give an open project ([`Solution::with_references`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NewReference {
    /// The VBA project in a project file (`.basproj` or `.vbp`).
    ProjectFile(PathBuf),
    Other(ProjectReference),
}

/// Snapshot ids are unique within the process.
static NEXT_SNAPSHOT: AtomicU64 = AtomicU64::new(1);

fn next_snapshot() -> u64 {
    NEXT_SNAPSHOT.fetch_add(1, Ordering::Relaxed)
}

#[derive(Clone)]
pub(crate) struct ProjectState {
    /// The compiler input with `modules` emptied: module texts live in
    /// [`ModuleState`]s and are put back by [`Solution::compiler_manifest`].
    pub(crate) manifest: SymbolProjectManifest,
    pub(crate) modules: Vec<ModuleId>,
    /// Closed: kept so ids stay put, but no longer part of the solution.
    pub(crate) closed: bool,
    /// The file the project was read from (canonical), if any.
    pub(crate) origin: Option<PathBuf>,
    /// The project file each of its file-backed project references names
    /// (folded project name, canonical path): the reference binds only the
    /// project read from that file (cvr1 0249 finding 4).
    /// Each saved project reference (folded name) and its file; `None` when the saved
    /// path could not be resolved, so the reference binds nothing.
    pub(crate) reference_origins: Vec<(String, Option<PathBuf>)>,
    /// Each project reference made without a file (folded name) that has
    /// found a project, and that project. It keeps to it while that is open,
    /// whatever else of the name opens ([`Solution::bind_named_references`]).
    pub(crate) named_references: Vec<(String, ProjectId)>,
    /// The startup procedure its project file resolves to, `Module.Procedure`.
    pub(crate) entry_point: Option<String>,
}

pub(crate) struct ModuleState {
    pub(crate) project: ProjectId,
    pub(crate) name: String,
    pub(crate) kind: ModuleKind,
    pub(crate) attributes: ModuleAttributes,
    /// The module's document: its file's text (a class or form file's
    /// export header included), or the text it was given.
    pub(crate) text: String,
    /// The file the document was read from, if any.
    pub(crate) file: Option<PathBuf>,
    pub(crate) version: i32,
    pub(crate) line_index: OnceLock<Arc<LineIndex>>,
    pub(crate) parse: OnceLock<Arc<ModuleParse>>,
}

/// One module's parse, as the compiler parses it (the compiler's view): a
/// class or form file's export header and then, by conditional compilation,
/// directive lines and inactive code become spaces, so offsets stay those of
/// the text; then the lossless parser. A directive error leaves the text
/// parsed with only its header blanked. [`Solution::document_tree`] puts the
/// excluded lines back for a tree of the module's own text.
pub struct ModuleParse {
    pub parse: Parse,
    /// The text the parser saw.
    pub source: String,
    /// The conditional-compilation error, when the directives are unbalanced.
    pub directive_error: Option<String>,
    /// The directive the error is at (an `#If` left open: the `#If`),
    /// without its indentation and line break.
    pub directive_error_range: Option<crate::text::TextRange>,
    /// The lines conditional compilation left out of `source`, in text order.
    pub excluded: Vec<ExcludedLine>,
}

/// A line of a module's text that conditional compilation leaves out of the
/// compiler's view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExcludedLine {
    /// The line's text, from its first non-blank character to its line break.
    pub range: crate::text::TextRange,
    pub kind: ExcludedKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExcludedKind {
    /// A line of a class or form file's export header (`VERSION`, its
    /// `BEGIN ... END` block), which the compiler does not compile.
    Header,
    /// A `#Const`, `#If`, `#ElseIf`, `#Else` or `#End If` line, or a line it
    /// continues onto.
    Directive,
    /// Code in a branch that is not compiled.
    Inactive,
}

/// The lines of `text` that `source` (its preprocessed form) blanks; those
/// in the first `header` bytes are the export header's.
fn excluded_lines(text: &str, source: &str, header: usize) -> Vec<ExcludedLine> {
    let mut out: Vec<ExcludedLine> = Vec::new();
    let mut start = 0usize;
    let mut continues_directive = false;
    for line in calcvba_syntax::lines::split_inclusive(text) {
        let content = line.trim_end_matches(['\r', '\n']);
        let lead = content.len() - content.trim_start().len();
        let seen = source.get(start..start + content.len()).unwrap_or("");
        let blanked = !content.trim().is_empty() && seen.trim().is_empty();
        if blanked && start < header {
            out.push(ExcludedLine {
                range: crate::text::TextRange::new(
                    (start + lead) as u32,
                    (start + content.len()) as u32,
                ),
                kind: ExcludedKind::Header,
            });
            continues_directive = false;
        } else if blanked {
            let directive = continues_directive || content.trim_start().starts_with('#');
            out.push(ExcludedLine {
                range: crate::text::TextRange::new(
                    (start + lead) as u32,
                    (start + content.len()) as u32,
                ),
                kind: if directive {
                    ExcludedKind::Directive
                } else {
                    ExcludedKind::Inactive
                },
            });
            continues_directive = directive && content.trim_end().ends_with(" _");
        } else {
            continues_directive = false;
        }
        start += line.len();
    }
    out
}

/// An immutable snapshot of the open projects and their modules.
///
/// Cloning is cheap (shared modules and analyses). The `with_*` methods
/// return a new snapshot and leave this one as it was.
#[derive(Clone)]
pub struct Solution {
    typelibs: SharedTypeLibResolver,
    mode: Option<Mode>,
    /// Whether a project may open beside another of its name.
    same_names: bool,
    snapshot: u64,
    pub(crate) projects: Vec<Arc<ProjectState>>,
    pub(crate) modules: Vec<Option<Arc<ModuleState>>>,
    /// Per project, its analysis for this snapshot, built on first use.
    analyses: Arc<Vec<OnceLock<Arc<ProjectAnalysis>>>>,
}

impl Solution {
    /// An empty solution resolving type libraries through `typelibs`.
    pub fn new(typelibs: SharedTypeLibResolver) -> Self {
        Self {
            typelibs,
            mode: None,
            same_names: false,
            snapshot: next_snapshot(),
            projects: Vec::new(),
            modules: Vec::new(),
            analyses: Arc::new(Vec::new()),
        }
    }

    /// This snapshot's id: unique within the process, larger for later
    /// snapshots.
    pub fn snapshot(&self) -> u64 {
        self.snapshot
    }

    /// The portability mode `project` compiles in.
    pub fn portability_mode(&self, project: ProjectId) -> Mode {
        self.mode
            .unwrap_or_else(|| Mode::for_project(&self.projects[project.0 as usize].manifest))
    }

    pub(crate) fn typelibs(&self) -> &dyn TypeLibResolver {
        &*self.typelibs
    }

    // ---- New snapshots ------------------------------------------------

    /// This solution with a project opened from the compiler's manifest. Add
    /// referenced projects first (the order
    /// `calcvba_project::load_project_closure` returns), so a referrer sees
    /// their current texts.
    pub fn with_project(
        &self,
        manifest: SymbolProjectManifest,
    ) -> Result<(Solution, ProjectId), WorkspaceError> {
        let mut next = self.clone();
        let id = next.add_project(manifest)?;
        Ok((next, id))
    }

    /// This solution with a module added to `project`.
    pub fn with_module(
        &self,
        project: ProjectId,
        name: &str,
        kind: ModuleKind,
        text: &str,
    ) -> Result<(Solution, ModuleId), WorkspaceError> {
        self.with_module_at(project, name, kind, text, None)
    }

    /// This solution with a module added and optionally backed by a document path.
    pub fn with_module_at(
        &self,
        project: ProjectId,
        name: &str,
        kind: ModuleKind,
        text: &str,
        path: Option<PathBuf>,
    ) -> Result<(Solution, ModuleId), WorkspaceError> {
        let mut next = self.clone();
        let id = next.add_module(project, name, kind, text, path)?;
        Ok((next, id))
    }

    /// This solution without `module`.
    pub fn without_module(&self, module: ModuleId) -> Result<Solution, WorkspaceError> {
        let mut next = self.clone();
        next.remove_module(module)?;
        Ok(next)
    }

    /// Rename a component and its `VB_Name` in the same snapshot, keeping
    /// the module's identity and the path backing its document.
    pub fn with_module_name(
        &self,
        module: ModuleId,
        name: &str,
        version: i32,
    ) -> Result<Solution, WorkspaceError> {
        let old = self.module_state(module)?;
        if self
            .module_by_name(old.project, name)
            .is_some_and(|other| other != module)
        {
            return Err(WorkspaceError::DuplicateModule(name.to_string()));
        }
        if old.name == name {
            return Ok(self.clone());
        }
        let mut attributes = old.attributes.clone();
        attributes.vb_name = name.to_string();
        let mut next = self.clone();
        next.modules[module.0 as usize] = Some(Arc::new(ModuleState {
            project: old.project,
            name: name.to_string(),
            kind: old.kind,
            attributes,
            text: old.text_with_module_name(name),
            file: old.file.clone(),
            version,
            line_index: OnceLock::new(),
            parse: OnceLock::new(),
        }));
        let project = &mut next.projects[old.project.0 as usize];
        if let Some((entry_module, procedure)) = project
            .entry_point
            .as_deref()
            .and_then(|entry| entry.split_once('.'))
            && fold_identifier(entry_module) == fold_identifier(&old.name)
        {
            let entry = format!("{name}.{procedure}");
            Arc::make_mut(project).entry_point = Some(entry);
        }
        next.changed();
        Ok(next)
    }

    /// This solution with a module's whole text replaced.
    pub fn with_module_text(
        &self,
        module: ModuleId,
        text: &str,
        version: i32,
    ) -> Result<Solution, WorkspaceError> {
        let mut next = self.clone();
        next.set_module_text(module, text, version)?;
        Ok(next)
    }

    /// This solution with the bytes `range` of a module's text replaced.
    pub fn with_text_change(
        &self,
        module: ModuleId,
        range: crate::text::TextRange,
        replacement: &str,
        version: i32,
    ) -> Result<Solution, WorkspaceError> {
        let mut next = self.clone();
        next.edit_module_text(module, range, replacement, version)?;
        Ok(next)
    }

    /// This solution with `edits` (in any modules) applied. Each edited
    /// module keeps its version.
    pub fn with_edits(&self, edits: &[crate::rename::TextEdit]) -> Solution {
        let mut next = self.clone();
        for (module, text) in crate::rename::apply_edits(self, edits) {
            let version = self.module_version(module).unwrap_or(0);
            let _ = next.set_module_text(module, &text, version);
        }
        next
    }

    /// This solution with `references` in place of the project's own, every
    /// module as it is, unsaved text included. A project file that is not
    /// open is opened with the projects it references; a project no longer
    /// referenced stays open. Names are looked up in the order a project
    /// file's references are: projects, then type libraries, then native
    /// libraries, each in the order given.
    pub fn with_references(
        &self,
        project: ProjectId,
        references: Vec<NewReference>,
    ) -> Result<Solution, WorkspaceError> {
        let mut next = self.clone();
        let mut bound = Vec::new();
        let mut origins = Vec::new();
        for reference in references {
            let path = match reference {
                NewReference::Other(reference) => {
                    bound.push(reference);
                    continue;
                }
                NewReference::ProjectFile(path) => path,
            };
            let ids = next.load_project_file(&path)?;
            let Some(&referenced) = ids.last() else {
                continue;
            };
            // Through the open projects: their references may not be those of their files.
            if next.project_closure(referenced).contains(&project) {
                return Err(WorkspaceError::Load(format!(
                    "`{}` cannot be referenced: it is this project or references it",
                    path.display()
                )));
            }
            let name = next.project_name(referenced).to_string();
            let own = next.project_name(project);
            let folded = fold_identifier(&name);
            let origin = next.project_origin(referenced).map(Path::to_path_buf);
            // Two references of one name: looked up by name, the second would be the first.
            let taken = origins
                .iter()
                .any(|(other, file)| *other == folded && *file != origin);
            if taken || fold_identifier(own) == folded {
                return Err(WorkspaceError::SameNameInReferences {
                    project: own.to_string(),
                    name,
                });
            }
            origins.push((folded, origin));
            bound.push(ProjectReference::Project {
                referenced_project_name: name,
            });
        }
        bound.sort_by_key(|reference| match reference {
            ProjectReference::TypeLibrary { .. } => 1,
            ProjectReference::Native { .. } => 2,
            _ => 0,
        });
        let state = next
            .projects
            .get_mut(project.0 as usize)
            .filter(|state| !state.closed)
            .ok_or(WorkspaceError::UnknownProject)?;
        let state = Arc::make_mut(state);
        state.manifest.references = bound;
        state.manifest.reference_projects.clear();
        state.reference_origins = origins;
        next.bind_named_references(None);
        next.changed();
        next.check_reference_names(project)?;
        // What references this project sees its new references too. One that saw two of one
        // name before is no reason to refuse this.
        for referrer in self.projects() {
            if let Some(hidden) = next.hidden_references(referrer).first()
                && self.hidden_references(referrer).is_empty()
            {
                return Err(WorkspaceError::SameNameInReferrer {
                    project: next.project_name(project).to_string(),
                    name: next.project_name(*hidden).to_string(),
                    referrer: next.project_name(referrer).to_string(),
                    file: next.project_origin(referrer).map(Path::to_path_buf),
                });
            }
        }
        Ok(next)
    }

    /// This solution compiling every project in `mode`, or in the host's
    /// choice for it (`None`).
    pub fn with_portability_mode(&self, mode: Option<Mode>) -> Solution {
        let mut next = self.clone();
        next.set_portability_mode(mode);
        next
    }

    // ---- Changes to an owned snapshot (each makes it a new snapshot) ---

    fn set_portability_mode(&mut self, mode: Option<Mode>) {
        self.mode = mode;
        self.changed();
    }

    fn add_project(
        &mut self,
        manifest: SymbolProjectManifest,
    ) -> Result<ProjectId, WorkspaceError> {
        self.add_project_from(manifest, None, HashMap::new(), Vec::new())
    }

    /// Add a project read from `origin`, each module's document the file in
    /// `documents` (by folded module name) when it has one, and each of its
    /// project references in `referenced` (project name, project file) to
    /// that file.
    fn add_project_from(
        &mut self,
        mut manifest: SymbolProjectManifest,
        origin: Option<PathBuf>,
        mut documents: HashMap<String, (PathBuf, String)>,
        referenced: Vec<(String, Option<PathBuf>)>,
    ) -> Result<ProjectId, WorkspaceError> {
        if !self.same_names
            && let Some(open) = self.project_by_name(&manifest.project_name)
        {
            return Err(match origin {
                Some(requested) => WorkspaceError::ProjectNameTaken {
                    name: manifest.project_name,
                    open: self.projects[open.0 as usize].origin.clone(),
                    requested,
                },
                None => WorkspaceError::DuplicateProject(manifest.project_name),
            });
        }
        // Check every module before the project becomes visible, so a
        // manifest that fails leaves the solution as it was.
        let mut names = std::collections::HashSet::new();
        for unit in &manifest.modules {
            if !names.insert(fold_identifier(&unit.module_name)) {
                return Err(WorkspaceError::DuplicateModule(unit.module_name.clone()));
            }
        }
        // A referenced project open in the workspace is bound from the
        // workspace, its current text, for as long as it is open. The
        // loader's copy of it is not kept: closed, the reference finds
        // nothing, as the project's run closure does (cvr1 finding 12).
        let reference_origins: Vec<(String, Option<PathBuf>)> = referenced
            .into_iter()
            .map(|(name, path)| (fold_identifier(&name), path))
            .collect();
        manifest.reference_projects.retain(|referenced| {
            self.reference_target(&reference_origins, &referenced.project_name)
                .is_none()
        });
        let id = ProjectId(self.projects.len() as u32);
        let units = std::mem::take(&mut manifest.modules);
        self.projects.push(Arc::new(ProjectState {
            manifest,
            modules: Vec::new(),
            closed: false,
            origin,
            reference_origins,
            named_references: Vec::new(),
            entry_point: None,
        }));
        for unit in units {
            let document = documents.remove(&fold_identifier(&unit.module_name));
            self.add_module_unit(id, unit, document)?;
        }
        self.bind_named_references(Some(id));
        self.changed();
        Ok(id)
    }

    /// Bind the references made without a file, after `opened` opened or
    /// another change. One that has found no project yet takes the only open
    /// one of its name. One whose project was closed does not take another
    /// that was open beside it, perhaps another client's: it waits for the
    /// next of the name to open, as the same project opened again does, and
    /// takes that one.
    fn bind_named_references(&mut self, opened: Option<ProjectId>) {
        for project in self.projects() {
            let state = &self.projects[project.0 as usize];
            let own = fold_identifier(&state.manifest.project_name);
            let mut bound: Vec<(String, ProjectId)> = Vec::new();
            for name in referenced_names(&state.manifest) {
                let folded = fold_identifier(name);
                let has = |all: &[(String, ProjectId)]| all.iter().any(|(n, _)| *n == folded);
                if folded == own
                    || has(&bound)
                    || state.reference_origins.iter().any(|(n, _)| *n == folded)
                {
                    continue;
                }
                let before = state.named_references.iter().find(|(n, _)| *n == folded);
                let found = match before {
                    Some((_, kept)) if !self.projects[kept.0 as usize].closed => Some(*kept),
                    Some((_, closed)) => opened
                        .filter(|new| fold_identifier(self.project_name(*new)) == folded)
                        .or(Some(*closed)),
                    None => self.only_project_named(name),
                };
                bound.extend(found.map(|found| (folded, found)));
            }
            if bound != state.named_references {
                Arc::make_mut(&mut self.projects[project.0 as usize]).named_references = bound;
            }
        }
    }

    fn only_project_named(&self, name: &str) -> Option<ProjectId> {
        match self.projects_by_name(name).as_slice() {
            [only] => Some(*only),
            _ => None,
        }
    }

    /// The open project a reference of `project` named `name` binds: the
    /// open project read from the file the reference names, or for a
    /// reference made without a file the project of that name it found
    /// first ([`Self::bind_named_references`]). A
    /// reference whose file is closed finds nothing, though another file's
    /// project has the name; so does one to a project of `project`'s own
    /// name, which its code could not tell from itself.
    pub(crate) fn referenced_project(&self, project: ProjectId, name: &str) -> Option<ProjectId> {
        let state = &self.projects[project.0 as usize];
        if fold_identifier(&state.manifest.project_name) == fold_identifier(name) {
            return None;
        }
        let folded = fold_identifier(name);
        if state.reference_origins.iter().any(|(n, _)| *n == folded) {
            return self.reference_target(&state.reference_origins, name);
        }
        let (_, bound) = state.named_references.iter().find(|(n, _)| *n == folded)?;
        Some(*bound).filter(|bound| !self.projects[bound.0 as usize].closed)
    }

    /// The projects `project` sees: itself, those it references, and theirs
    /// in turn. Its code could not tell two of one name apart, so of a name it
    /// sees the nearest, itself first, and the reference to another finds
    /// nothing ([`Self::hidden_references`]).
    fn seen_projects(&self, project: ProjectId) -> Vec<ProjectId> {
        let mut names = HashSet::from([fold_identifier(self.project_name(project))]);
        let mut seen = vec![project];
        let mut next = 0;
        while let Some(&at) = seen.get(next) {
            for name in referenced_names(&self.projects[at.0 as usize].manifest) {
                if let Some(found) = self.referenced_project(at, name)
                    && !seen.contains(&found)
                    && names.insert(fold_identifier(name))
                {
                    seen.push(found);
                }
            }
            next += 1;
        }
        seen
    }

    /// The open projects that one `project` sees references, and that
    /// `project` does not see: it sees another of their name.
    fn hidden_references(&self, project: ProjectId) -> Vec<ProjectId> {
        let seen = self.seen_projects(project);
        let mut hidden = Vec::new();
        for &at in &seen {
            for name in referenced_names(&self.projects[at.0 as usize].manifest) {
                if let Some(found) = self.referenced_project(at, name)
                    && !seen.contains(&found)
                    && !hidden.contains(&found)
                {
                    hidden.push(found);
                }
            }
        }
        hidden
    }

    /// Check that `project` sees no two projects of one name. Only a solution
    /// that lets projects of one name open side by side can have them.
    fn check_reference_names(&self, project: ProjectId) -> Result<(), WorkspaceError> {
        match self.hidden_references(project).first() {
            None => Ok(()),
            Some(hidden) => Err(WorkspaceError::SameNameInReferences {
                project: self.project_name(project).to_string(),
                name: self.project_name(*hidden).to_string(),
            }),
        }
    }

    /// This solution as a host that runs `project` has it: without the
    /// projects that `project` does not see, so that a reference to one finds
    /// nothing here either.
    pub(crate) fn as_run(&self, project: ProjectId) -> Cow<'_, Solution> {
        let hidden = self.hidden_references(project);
        if hidden.is_empty() {
            return Cow::Borrowed(self);
        }
        let mut run = self.clone();
        for other in hidden {
            let _ = run.close_project(other);
        }
        Cow::Owned(run)
    }

    /// The open project that `project` means by `name`: itself, one it
    /// references, or one of theirs in turn. A project's name is its own
    /// among these only, so this and not [`Self::project_by_name`] gives
    /// the project of a name in `project`'s analysis.
    pub(crate) fn visible_project(&self, project: ProjectId, name: &str) -> Option<ProjectId> {
        let folded = fold_identifier(name);
        if fold_identifier(self.project_name(project)) == folded {
            return Some(project);
        }
        self.seen_projects(project)
            .into_iter()
            .find(|seen| fold_identifier(self.project_name(*seen)) == folded)
    }

    fn reference_target(
        &self,
        origins: &[(String, Option<PathBuf>)],
        name: &str,
    ) -> Option<ProjectId> {
        let folded = fold_identifier(name);
        match origins.iter().find(|(n, _)| *n == folded) {
            Some((_, Some(file))) => self
                .project_by_origin(file)
                .filter(|open| fold_identifier(self.project_name(*open)) == folded),
            // A saved reference whose path was refused binds no open project of its name.
            Some((_, None)) => None,
            None => self.only_project_named(name),
        }
    }

    /// The open project read from `origin` (a canonical path).
    pub fn project_by_origin(&self, origin: &Path) -> Option<ProjectId> {
        self.projects
            .iter()
            .position(|p| !p.closed && p.origin.as_deref() == Some(origin))
            .map(|i| ProjectId(i as u32))
    }

    fn load_project_file(&mut self, path: &Path) -> Result<Vec<ProjectId>, WorkspaceError> {
        let closure = calcvba_project::load_project_closure_files(path)
            .map_err(|error| WorkspaceError::Load(error.to_string()))?;
        if self.same_names {
            let mut names = HashSet::new();
            for project in &closure {
                let name = &project.manifest.project_name;
                if !names.insert(fold_identifier(name)) {
                    return Err(WorkspaceError::SameNameInReferences {
                        project: closure
                            .last()
                            .map(|root| root.manifest.project_name.clone())
                            .unwrap_or_default(),
                        name: name.clone(),
                    });
                }
            }
        }
        let mut ids = Vec::new();
        let before = self.projects.len();
        for project in closure {
            if let Some(open) = self.project_by_origin(&project.path) {
                ids.push(open);
                continue;
            }
            // A module's document is its file when the compiler compiles
            // the file as read (less a class's export header); a module the
            // loader rewrote keeps the loader's text.
            let mut files: HashMap<String, (PathBuf, String)> = project
                .module_files
                .into_iter()
                .map(|file| (fold_identifier(&file.module_name), (file.path, file.text)))
                .collect();
            let documents = project
                .manifest
                .modules
                .iter()
                .filter_map(|unit| {
                    let key = fold_identifier(&unit.module_name);
                    let (path, text) = files.remove(&key)?;
                    (calcvba_project::loaded_module_source(unit.module_kind, &text) == unit.source)
                        .then_some((key, (path, text)))
                })
                .collect();
            let id = self.add_project_from(
                project.manifest,
                Some(project.path),
                documents,
                project
                    .referenced
                    .into_iter()
                    .map(|(name, file)| (name, Some(file)))
                    .collect(),
            )?;
            Arc::make_mut(&mut self.projects[id.0 as usize]).entry_point = project.entry_point;
            ids.push(id);
        }
        // Through the open projects: their references may not be those of their files. What
        // other projects see is no reason to refuse this one.
        if self.projects.len() > before
            && let Some(&root) = ids.last()
        {
            self.check_reference_names(root)?;
        }
        Ok(ids)
    }

    fn add_module(
        &mut self,
        project: ProjectId,
        name: &str,
        kind: ModuleKind,
        text: &str,
        path: Option<PathBuf>,
    ) -> Result<ModuleId, WorkspaceError> {
        let (source, document) = match path {
            Some(path) => (String::new(), Some((path, text.to_string()))),
            None => (text.to_string(), None),
        };
        let id = self.add_module_unit(
            project,
            ModuleUnit {
                module_name: name.to_string(),
                module_kind: kind,
                attributes: ModuleAttributes::named(name),
                source,
            },
            document,
        )?;
        self.changed();
        Ok(id)
    }

    /// Add `unit` to `project`; its document is `document`'s text (read
    /// from its path) when given, else the unit's source.
    fn add_module_unit(
        &mut self,
        project: ProjectId,
        unit: ModuleUnit,
        document: Option<(PathBuf, String)>,
    ) -> Result<ModuleId, WorkspaceError> {
        if self.module_by_name(project, &unit.module_name).is_some() {
            return Err(WorkspaceError::DuplicateModule(unit.module_name));
        }
        let (file, text) = match document {
            Some((path, text)) => (Some(path), text),
            None => (None, unit.source),
        };
        let id = ModuleId(self.modules.len() as u32);
        self.modules.push(Some(Arc::new(ModuleState {
            project,
            name: unit.module_name,
            kind: unit.module_kind,
            attributes: unit.attributes,
            text,
            file,
            version: 0,
            line_index: OnceLock::new(),
            parse: OnceLock::new(),
        })));
        Arc::make_mut(&mut self.projects[project.0 as usize])
            .modules
            .push(id);
        Ok(id)
    }

    fn close_project(&mut self, project: ProjectId) -> Result<(), WorkspaceError> {
        let state = self
            .projects
            .get_mut(project.0 as usize)
            .filter(|p| !p.closed)
            .ok_or(WorkspaceError::UnknownProject)?;
        let state = Arc::make_mut(state);
        state.closed = true;
        for module in std::mem::take(&mut state.modules) {
            self.modules[module.0 as usize] = None;
        }
        self.bind_named_references(None);
        self.changed();
        Ok(())
    }

    fn load_office_file(
        &mut self,
        path: &Path,
        office: Option<&calcvba_office::OfficeFile>,
    ) -> Result<ProjectId, WorkspaceError> {
        let origin = path.canonicalize().map_err(|error| {
            WorkspaceError::Load(format!("cannot read `{}`: {error}", path.display()))
        })?;
        if let Some(open) = self.project_by_origin(&origin) {
            return Ok(open);
        }
        let opened;
        let office = match office {
            Some(office) => office,
            None => {
                opened = calcvba_office::OfficeFile::open(&origin).map_err(|error| {
                    WorkspaceError::Load(format!(
                        "cannot read the VBA project of `{}`: {error}",
                        path.display()
                    ))
                })?;
                &opened
            }
        };
        let scope = origin.parent().unwrap_or(&origin);
        let root = self.add_office_project(&origin, office, scope, None)?;
        let mut pending = VecDeque::from(self.projects[root.0 as usize].reference_origins.clone());
        let mut tried = HashSet::new();
        while let Some((name, file)) = pending.pop_front() {
            let Some(file) = file else {
                continue;
            };
            let before = self.clone();
            if self.project_by_origin(&file).is_none()
                && tried.insert((name.clone(), file.clone()))
                && file.is_file()
                && let Ok(office) = calcvba_office::OfficeFile::open(&file)
                && let Ok(project) = self.add_office_project(&file, &office, scope, Some(&name))
            {
                // The document does not see it, so it is not opened for the document.
                if !self.seen_projects(root).contains(&project) {
                    *self = before;
                    continue;
                }
                pending.extend(
                    self.projects[project.0 as usize]
                        .reference_origins
                        .iter()
                        .cloned(),
                );
            }
        }
        Ok(root)
    }

    fn add_office_project(
        &mut self,
        path: &Path,
        office: &calcvba_office::OfficeFile,
        scope: &Path,
        expected: Option<&str>,
    ) -> Result<ProjectId, WorkspaceError> {
        let manifest = office
            .project
            .to_manifest()
            .map_err(|error| WorkspaceError::Load(format!("`{}`: {error}", path.display())))?;
        if expected.is_some_and(|name| !name.eq_ignore_ascii_case(&manifest.project_name)) {
            return Err(WorkspaceError::Load(format!(
                "saved reference at {} has project name {}",
                path.display(),
                manifest.project_name,
            )));
        }
        let references: Vec<_> = office
            .project
            .references
            .iter()
            .filter_map(|reference| {
                let calcvba_office::ReferenceKind::Project { relative, .. } = &reference.kind
                else {
                    return None;
                };
                let file = saved_office_reference_path(relative, path, scope);
                Some((reference.name.clone(), file))
            })
            .collect();
        self.add_project_from(
            manifest,
            Some(path.to_path_buf()),
            HashMap::new(),
            references,
        )
    }

    fn remove_module(&mut self, module: ModuleId) -> Result<(), WorkspaceError> {
        let removed = self
            .modules
            .get_mut(module.0 as usize)
            .and_then(Option::take)
            .ok_or(WorkspaceError::UnknownModule)?;
        Arc::make_mut(&mut self.projects[removed.project.0 as usize])
            .modules
            .retain(|id| *id != module);
        self.changed();
        Ok(())
    }

    fn set_module_text(
        &mut self,
        module: ModuleId,
        text: &str,
        version: i32,
    ) -> Result<(), WorkspaceError> {
        let old = self.module_state(module)?;
        let state = ModuleState {
            project: old.project,
            name: old.name.clone(),
            kind: old.kind,
            attributes: old.attributes.clone(),
            text: text.to_string(),
            file: old.file.clone(),
            version,
            line_index: OnceLock::new(),
            parse: OnceLock::new(),
        };
        self.modules[module.0 as usize] = Some(Arc::new(state));
        self.changed();
        Ok(())
    }

    fn edit_module_text(
        &mut self,
        module: ModuleId,
        range: crate::text::TextRange,
        replacement: &str,
        version: i32,
    ) -> Result<(), WorkspaceError> {
        let mut text = self.module_state(module)?.text.clone();
        let (start, end) = (range.start as usize, range.end as usize);
        if start > end || !text.is_char_boundary(start) || !text.is_char_boundary(end) {
            return Err(WorkspaceError::InvalidRange {
                start: range.start,
                end: range.end,
            });
        }
        text.replace_range(start..end, replacement);
        self.set_module_text(module, &text, version)
    }

    /// A new snapshot: every project analysis is rebuilt on its next query.
    /// An edit in one project changes what its referrers bind against.
    fn changed(&mut self) {
        self.snapshot = next_snapshot();
        self.analyses = Arc::new(self.projects.iter().map(|_| OnceLock::new()).collect());
    }

    // ---- Reading a snapshot -----------------------------------------------

    /// The open projects, in the order they were opened.
    pub fn projects(&self) -> Vec<ProjectId> {
        (0..self.projects.len() as u32)
            .filter(|i| !self.projects[*i as usize].closed)
            .map(ProjectId)
            .collect()
    }

    pub fn project_name(&self, project: ProjectId) -> &str {
        &self.projects[project.0 as usize].manifest.project_name
    }

    /// The file `project` was read from (canonical): its `.basproj`,
    /// `.vbp` or Office file. `None` for a project made in memory.
    pub fn project_origin(&self, project: ProjectId) -> Option<&Path> {
        self.projects[project.0 as usize].origin.as_deref()
    }

    /// The procedure `project` starts in, `Module.Procedure`: its project file's `EntryPoint`,
    /// or the one `OutputType=Exe` starts in without it. `None` for a project with neither.
    pub fn project_entry_point(&self, project: ProjectId) -> Option<&str> {
        self.projects[project.0 as usize].entry_point.as_deref()
    }

    /// The open project named `name`, the first opened when several are
    /// ([`Workspace::allow_same_project_names`]).
    pub fn project_by_name(&self, name: &str) -> Option<ProjectId> {
        self.projects_by_name(name).first().copied()
    }

    /// The open projects named `name`, in the order they were opened.
    pub fn projects_by_name(&self, name: &str) -> Vec<ProjectId> {
        let folded = fold_identifier(name);
        self.projects()
            .into_iter()
            .filter(|project| fold_identifier(self.project_name(*project)) == folded)
            .collect()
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

    /// The module's document: its file's text as read or as last set, a
    /// class or form file's export header included.
    pub fn module_text(&self, module: ModuleId) -> Option<&str> {
        self.module_state(module).ok().map(|m| m.text.as_str())
    }

    /// The file the module's document was read from.
    pub fn module_file(&self, module: ModuleId) -> Option<&Path> {
        self.module_state(module)
            .ok()
            .and_then(|m| m.file.as_deref())
    }

    /// The other open modules read from the file `module` was read from (a
    /// file two projects include: Roslyn's linked documents), the file
    /// known by its canonical path (a symlink is the file it names). None
    /// for a module with no file.
    pub fn linked_modules(&self, module: ModuleId) -> Vec<ModuleId> {
        let identity = |path: &Path| path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        let Some(file) = self.module_file(module).map(identity) else {
            return Vec::new();
        };
        self.projects()
            .into_iter()
            .flat_map(|project| self.modules(project))
            .filter(|other| {
                *other != module && self.module_file(*other).map(identity).as_ref() == Some(&file)
            })
            .collect()
    }

    /// The text the compiler compiles for the module: its document with a
    /// class or form file's export header blanked (offsets unchanged).
    pub fn module_compiler_text(&self, module: ModuleId) -> Option<Cow<'_, str>> {
        self.module_state(module)
            .ok()
            .map(ModuleState::compiler_text)
    }

    pub fn module_version(&self, module: ModuleId) -> Option<i32> {
        self.module_state(module).ok().map(|m| m.version)
    }

    /// The module's line index for its text in this snapshot.
    pub fn line_index(&self, module: ModuleId) -> Option<Arc<LineIndex>> {
        let state = self.module_state(module).ok()?;
        Some(
            state
                .line_index
                .get_or_init(|| Arc::new(LineIndex::new(&state.text)))
                .clone(),
        )
    }

    /// The module's parse as the compiler makes it, with the project's
    /// conditional-compilation constants applied.
    pub fn module_parse(&self, module: ModuleId) -> Option<Arc<ModuleParse>> {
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
                    // The first directive error is the one `preprocess`
                    // stops at; the compiler reports it at its directive.
                    let compiled = state.compiler_text();
                    let (source, directive_error) =
                        match cond_comp::preprocess_collecting(&compiled, &constants) {
                            (source, errors) if errors.is_empty() => (source, None),
                            (_, mut errors) => (compiled.into_owned(), Some(errors.swap_remove(0))),
                        };
                    let (directive_error, directive_error_range) = match directive_error {
                        Some((message, (start, end))) => {
                            (Some(message), Some(crate::text::TextRange::new(start, end)))
                        }
                        None => (None, None),
                    };
                    Arc::new(ModuleParse {
                        parse: calcvba_syntax::parse(&source),
                        excluded: excluded_lines(&state.text, &source, state.header_len()),
                        source,
                        directive_error,
                        directive_error_range,
                    })
                })
                .clone(),
        )
    }

    /// The manifest the compiler compiles for `project`: its modules with their
    /// texts, and each referenced workspace project's public modules (the
    /// modules a referrer binds against, as the project loader supplies them).
    pub fn compiler_manifest(&self, project: ProjectId) -> SymbolProjectManifest {
        let state = &self.projects[project.0 as usize];
        let mut manifest = state.manifest.clone();
        manifest.modules = state
            .modules
            .iter()
            .filter_map(|id| self.module_state(*id).ok())
            .map(|m| m.unit())
            .collect();
        for referenced in &mut manifest.reference_projects {
            if let Some(source) = self.referenced_project(project, &referenced.project_name) {
                *referenced = self.reference_surface(source);
            }
        }
        for reference in &state.manifest.references {
            let name = match reference {
                ProjectReference::Project {
                    referenced_project_name,
                } => referenced_project_name,
                ProjectReference::ExcelSolver => "Solver",
                _ => continue,
            };
            if !manifest
                .reference_projects
                .iter()
                .any(|r| r.project_name.eq_ignore_ascii_case(name))
                && let Some(source) = self.referenced_project(project, name)
            {
                manifest
                    .reference_projects
                    .push(self.reference_surface(source));
            }
        }
        manifest
    }

    /// The manifests a host loads to run `project`: each open project it
    /// references, directly or not, before the projects that reference it,
    /// then `project`'s own [`Self::compiler_manifest`].
    pub fn compiler_closure(&self, project: ProjectId) -> Vec<SymbolProjectManifest> {
        let run = self.as_run(project);
        run.project_closure(project)
            .into_iter()
            .map(|project| run.compiler_manifest(project))
            .collect()
    }

    /// The projects a host loads to run `project`: each open project it
    /// references, directly or not, before the projects that reference it,
    /// then `project`. No two have one name.
    pub fn project_closure(&self, project: ProjectId) -> Vec<ProjectId> {
        fn visit(
            ws: &Solution,
            project: ProjectId,
            out: &mut Vec<ProjectId>,
            unvisited: &mut Vec<ProjectId>,
        ) {
            let Some(at) = unvisited.iter().position(|seen| *seen == project) else {
                return;
            };
            unvisited.swap_remove(at);
            for referenced in &ws.compiler_manifest(project).reference_projects {
                if let Some(source) = ws.referenced_project(project, &referenced.project_name) {
                    visit(ws, source, out, unvisited);
                }
            }
            out.push(project);
        }
        let mut out = Vec::new();
        visit(self, project, &mut out, &mut self.seen_projects(project));
        out
    }

    /// The type libraries this solution's projects bind against.
    pub fn type_libraries(&self) -> SharedTypeLibResolver {
        self.typelibs.clone()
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
                .map(|m| m.unit())
                .collect(),
            conditional_constants: state.manifest.conditional_constants.clone(),
            conditional_compilation_target: Some(state.manifest.conditional_compilation_target),
        }
    }

    pub(crate) fn module_state(&self, module: ModuleId) -> Result<&ModuleState, WorkspaceError> {
        self.modules
            .get(module.0 as usize)
            .and_then(Option::as_deref)
            .ok_or(WorkspaceError::UnknownModule)
    }

    /// The project's analysis for this snapshot.
    pub(crate) fn analysis(&self, project: ProjectId) -> Arc<ProjectAnalysis> {
        self.analyses[project.0 as usize]
            .get_or_init(|| Arc::new(ProjectAnalysis::build(self, project)))
            .clone()
    }
}

/// The open projects, as a current [`Solution`] that edits move forward.
///
/// Queries on a `Workspace` read its current solution (it dereferences to
/// one). Take [`Workspace::current_solution`] to keep a snapshot that later
/// edits leave alone.
pub struct Workspace {
    current: Solution,
}

/// The names of the projects `manifest` references.
fn referenced_names(manifest: &SymbolProjectManifest) -> impl Iterator<Item = &str> {
    manifest
        .references
        .iter()
        .filter_map(|reference| match reference {
            ProjectReference::Project {
                referenced_project_name,
            } => Some(referenced_project_name.as_str()),
            ProjectReference::ExcelSolver => Some("Solver"),
            _ => None,
        })
        .chain(
            manifest
                .reference_projects
                .iter()
                .map(|referenced| referenced.project_name.as_str()),
        )
}

/// A wrapped Windows path in a REFERENCEPROJECT record. Resolve the saved
/// relative path within the directory tree of the document being opened.
fn saved_office_reference_path(
    relative: &str,
    referring_file: &Path,
    scope: &Path,
) -> Option<PathBuf> {
    let relative = relative.strip_prefix(r"*\C")?.replace('\\', "/");
    if relative.starts_with("//") || relative.contains(':') {
        return None;
    }
    let relative = relative.strip_prefix('/').unwrap_or(&relative);
    let mut path = referring_file.parent()?.to_path_buf();
    for component in Path::new(relative).components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                if path == scope || !path.pop() {
                    return None;
                }
            }
            std::path::Component::Normal(name) => path.push(name),
            _ => return None,
        }
    }
    if !Workspace::is_office_project_path(&path) {
        return None;
    }
    let path = path.canonicalize().unwrap_or(path);
    path.starts_with(scope).then_some(path)
}

impl Default for Workspace {
    fn default() -> Self {
        Self::new()
    }
}

impl Deref for Workspace {
    type Target = Solution;

    fn deref(&self) -> &Solution {
        &self.current
    }
}

impl Workspace {
    /// File extensions for Office documents with saved VBA source.
    pub fn is_office_project_path(path: &Path) -> bool {
        const EXTENSIONS: &[&str] = &[
            "xlsm", "xlam", "xlsb", "xls", "xla", "xltm", "xlt", "docm", "dotm", "doc", "dot",
            "pptm", "potm", "ppam", "ppt",
        ];
        path.extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| {
                EXTENSIONS
                    .iter()
                    .any(|item| item.eq_ignore_ascii_case(extension))
            })
    }

    /// A workspace resolving type libraries through the built-in catalogue,
    /// compiling each project in the portability mode the host selects for it
    /// (`Mode::for_project`).
    pub fn new() -> Self {
        Self::with_type_libraries(crate::type_libraries::installed())
    }

    pub fn with_type_libraries(typelibs: SharedTypeLibResolver) -> Self {
        Self {
            current: Solution::new(typelibs),
        }
    }

    /// A workspace whose current snapshot is `solution`: another holder of
    /// a snapshot moves on from it with its own edits, and its
    /// [`Self::current_solution`] can be applied back where it came from
    /// ([`Self::try_apply`]).
    pub fn from_solution(solution: Solution) -> Self {
        Self { current: solution }
    }

    /// The current snapshot.
    pub fn current_solution(&self) -> Solution {
        self.current.clone()
    }

    /// Make `solution` current, when it was made from the snapshot
    /// `base` and the workspace is still there (Roslyn's
    /// `TryApplyChanges`). Returns the new snapshot id.
    pub fn try_apply(&mut self, base: u64, solution: Solution) -> Result<u64, WorkspaceError> {
        if self.current.snapshot != base {
            return Err(WorkspaceError::StaleSnapshot {
                expected: base,
                current: self.current.snapshot,
            });
        }
        self.current = solution;
        Ok(self.current.snapshot)
    }

    /// Compile every project in `mode`, or in the host's choice for it (`None`).
    pub fn set_portability_mode(&mut self, mode: Option<Mode>) {
        self.current.set_portability_mode(mode);
    }

    /// Whether later opens may open a project beside another of its name
    /// (many workbooks' projects are named `VBAProject`). Not at first: a
    /// name then names one project. A project and those it references must
    /// have different names either way.
    pub fn allow_same_project_names(&mut self, allow: bool) {
        self.current.same_names = allow;
    }

    /// Open a project from the compiler's manifest. Add referenced projects
    /// first (the order `calcvba_project::load_project_closure` returns), so a
    /// referrer sees their current texts.
    pub fn add_project(
        &mut self,
        manifest: SymbolProjectManifest,
    ) -> Result<ProjectId, WorkspaceError> {
        self.current.add_project(manifest)
    }

    /// Open a `.basproj` (or `.vbp`) and its referenced projects. Returns the
    /// projects in load order; the requested project is last.
    pub fn load_project_file(&mut self, path: &Path) -> Result<Vec<ProjectId>, WorkspaceError> {
        let mut next = self.current.clone();
        let ids = next.load_project_file(path)?;
        self.current = next;
        Ok(ids)
    }

    /// Open the VBA project stored in an Office file (`.xlsm`, `.xlam`,
    /// `.xls`, `.docm`, ...), read through `calcvba-office`. Each module's
    /// text is its stream's source as the compiler compiles it, `Attribute`
    /// lines included (the VBE's code pane hides them; procedure attributes
    /// such as `VB_UserMemId` change what the code means). Saved relative
    /// references can open projects in the workbook's directory tree.
    pub fn load_office_file(&mut self, path: &Path) -> Result<ProjectId, WorkspaceError> {
        let mut next = self.current.clone();
        let id = next.load_office_file(path, None)?;
        self.current = next;
        Ok(id)
    }

    /// Opens an Office project from a file already read by the caller, resolving
    /// its saved project references in the same way as [`Self::load_office_file`].
    pub fn load_read_office_file(
        &mut self,
        path: &Path,
        office: &calcvba_office::OfficeFile,
    ) -> Result<ProjectId, WorkspaceError> {
        let mut next = self.current.clone();
        let id = next.load_office_file(path, Some(office))?;
        self.current = next;
        Ok(id)
    }

    /// Close a project: its modules leave the workspace, and projects that
    /// reference it no longer find it. Its id is not reused.
    pub fn close_project(&mut self, project: ProjectId) -> Result<(), WorkspaceError> {
        self.current.close_project(project)
    }

    /// Add a module to a project.
    pub fn add_module(
        &mut self,
        project: ProjectId,
        name: &str,
        kind: ModuleKind,
        text: &str,
    ) -> Result<ModuleId, WorkspaceError> {
        self.current.add_module(project, name, kind, text, None)
    }

    /// Remove a module from its project.
    pub fn remove_module(&mut self, module: ModuleId) -> Result<(), WorkspaceError> {
        self.current.remove_module(module)
    }

    /// Replace a module's whole text.
    pub fn set_module_text(
        &mut self,
        module: ModuleId,
        text: &str,
        version: i32,
    ) -> Result<(), WorkspaceError> {
        self.current.set_module_text(module, text, version)
    }

    /// Replace the bytes `range` of a module's text.
    pub fn edit_module_text(
        &mut self,
        module: ModuleId,
        range: crate::text::TextRange,
        replacement: &str,
        version: i32,
    ) -> Result<(), WorkspaceError> {
        self.current
            .edit_module_text(module, range, replacement, version)
    }
}

impl ModuleState {
    fn text_with_module_name(&self, name: &str) -> String {
        let mut text = self.text.clone();
        let header = self.header_len();
        let mut offset = header;
        let mut name_range = None;
        for line in calcvba_syntax::lines::split_inclusive(&self.text[header..]) {
            if let Some((key, value)) = line.split_once('=') {
                let mut words = key.split_whitespace();
                if words
                    .next()
                    .is_some_and(|word| word.eq_ignore_ascii_case("Attribute"))
                    && words
                        .next()
                        .is_some_and(|word| word.eq_ignore_ascii_case("VB_Name"))
                    && words.next().is_none()
                {
                    let value = value.trim_start_matches([' ', '\t']);
                    if let Some((calcvba_syntax::SyntaxKind::StringLiteral, old_name)) =
                        calcvba_syntax::lexer::tokenize(value).first()
                    {
                        let start = offset + line.len() - value.len();
                        name_range = Some(start..start + old_name.len());
                    }
                }
            }
            offset += line.len();
        }
        if let Some(range) = name_range {
            text.replace_range(range, &format!("\"{name}\""));
            return text;
        }
        let eol = calcvba_syntax::lines::split_inclusive(&self.text)
            .next()
            .map(|line| &line[line.trim_end_matches(['\r', '\n']).len()..])
            .filter(|eol| !eol.is_empty())
            .unwrap_or("\r\n");
        let boundary = if header > 0 && !text[..header].ends_with(['\r', '\n']) {
            eol
        } else {
            ""
        };
        text.insert_str(
            header,
            &format!("{boundary}Attribute VB_Name = \"{name}\"{eol}"),
        );
        text
    }

    /// The compiler's input for the module: its compiler text.
    fn unit(&self) -> ModuleUnit {
        ModuleUnit {
            module_name: self.name.clone(),
            module_kind: self.kind,
            attributes: self.attributes.clone(),
            source: self.compiler_text().into_owned(),
        }
    }

    /// The length of the export header the document starts with: a class,
    /// document or form file's `VERSION` line and designer block.
    fn header_len(&self) -> usize {
        match self.kind {
            ModuleKind::Class | ModuleKind::Document | ModuleKind::Form => {
                calcvba_project::export_header_len(&self.text)
            }
            ModuleKind::Procedural | ModuleKind::Extension => 0,
        }
    }

    /// The document with its export header blanked: spaces for the header's
    /// text, its line breaks kept, so offsets and lines are the document's.
    fn compiler_text(&self) -> Cow<'_, str> {
        calcvba_project::blank_export_header(self.kind, &self.text)
    }
}
