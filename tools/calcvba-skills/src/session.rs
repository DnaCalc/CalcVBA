//! A loaded workspace: the language service's [`Workspace`] over the
//! project's modules, plus where each module lives on disk.
//!
//! Commands speak in file coordinates (1-based lines and columns of the
//! file an agent reads). The compiler sees a class file without its
//! `VERSION`/`BEGIN … END` header, so each module records how many file
//! lines precede its first compiled line; columns are the same on both
//! sides. A module with no file (the loader's startup shim) is read-only.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Instant, SystemTime};

use calcvba_language_service::{
    LineIndex, ModuleId, ModuleKind, Position, ProjectId, SharedTypeLibResolver, Solution,
    TextRange, Workspace,
};
use calcvba_symbol::CatalogTypeLibResolver;
use calcvba_symbol::manifest::{ModuleAttributes, ModuleUnit, ProjectKind, SymbolProjectManifest};
use serde_json::{Value, json};

use crate::envelope::{CommandError, code};
use crate::sha256::sha256_hex;

/// What a workspace path names.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Target {
    /// A `.basproj` or `.vbp` file.
    ProjectFile(PathBuf),
    /// A folder of `.bas`/`.cls`/`.frm` files without a project file.
    Folder(PathBuf),
    /// An Office file with a VBA project (`.xlsm`, `.xlam`, `.xlsb`, `.xls`,
    /// `.docm`, ...): its modules are read from the project inside it.
    OfficeFile(PathBuf),
}

impl Target {
    /// Resolve a workspace path: a project file, a folder with one project
    /// file, a folder of module files, or a module file (its folder). With no
    /// path, `CALCVBA_WORKSPACE` or the current folder.
    pub fn resolve(path: Option<&str>) -> Result<Target, CommandError> {
        let raw = match path {
            Some(p) if !p.trim().is_empty() => PathBuf::from(p),
            _ => match std::env::var("CALCVBA_WORKSPACE") {
                Ok(p) if !p.trim().is_empty() => PathBuf::from(p),
                _ => current_folder().map_err(|e| {
                    CommandError::new(code::WORKSPACE_NOT_FOUND, format!("no current folder: {e}"))
                })?,
            },
        };
        let raw = absolute(&raw);
        let path = match raw.canonicalize() {
            Ok(path) => path,
            // A module inside an Office file (`Book.xlsm/Module1.bas`): the file.
            Err(_) => match raw.parent().and_then(|p| p.canonicalize().ok()) {
                Some(container)
                    if container.is_file() && Workspace::is_office_project_path(&container) =>
                {
                    container
                }
                _ => {
                    return Err(CommandError::new(
                        code::WORKSPACE_NOT_FOUND,
                        format!("workspace path `{}` does not exist", raw.display()),
                    ));
                }
            },
        };
        if path.is_file() {
            return match extension(&path).as_deref() {
                Some("basproj" | "vbp") => Ok(Target::ProjectFile(path)),
                _ if Workspace::is_office_project_path(&path) => Ok(Target::OfficeFile(path)),
                Some("bas" | "cls" | "frm") => {
                    let dir = path.parent().unwrap_or(Path::new(".")).to_path_buf();
                    Target::resolve(Some(&dir.to_string_lossy()))
                }
                _ => Err(CommandError::new(
                    code::WORKSPACE_NOT_FOUND,
                    format!(
                        "`{}` is not a .basproj, .vbp, VBA module or Office file",
                        path.display()
                    ),
                )),
            };
        }
        for ext in ["basproj", "vbp"] {
            let mut found: Vec<PathBuf> = std::fs::read_dir(&path)
                .map_err(|e| CommandError::new(code::IO_ERROR, e.to_string()))?
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.is_file() && extension(p).as_deref() == Some(ext))
                .collect();
            found.sort();
            match found.len() {
                0 => {}
                1 => return Ok(Target::ProjectFile(found.remove(0))),
                _ => {
                    return Err(CommandError::new(
                        code::WORKSPACE_NOT_FOUND,
                        format!(
                            "`{}` has {} .{ext} files; pass one as workspace_path",
                            path.display(),
                            found.len()
                        ),
                    )
                    .with_details(json!({
                        "candidates": found.iter().map(|p| display_path(p)).collect::<Vec<_>>()
                    })));
                }
            }
        }
        if module_files_under(&path).is_empty() {
            // A folder holding one Office file and no module files: that file.
            let mut office: Vec<PathBuf> = std::fs::read_dir(&path)
                .map_err(|e| CommandError::new(code::IO_ERROR, e.to_string()))?
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.is_file() && Workspace::is_office_project_path(p))
                .collect();
            if office.len() == 1 {
                return Ok(Target::OfficeFile(office.remove(0)));
            }
            return Err(CommandError::new(
                code::WORKSPACE_NOT_FOUND,
                format!(
                    "`{}` has no .basproj, .vbp or VBA module files{}; pass workspace_path",
                    path.display(),
                    if office.is_empty() {
                        ""
                    } else {
                        " and several Office files"
                    }
                ),
            ));
        }
        Ok(Target::Folder(path))
    }

    pub fn path(&self) -> &Path {
        match self {
            Target::ProjectFile(p) | Target::Folder(p) | Target::OfficeFile(p) => p,
        }
    }
}

/// Where a module's text lives on disk.
pub struct ModuleFile {
    pub path: PathBuf,
    /// The file's text as last read or written.
    pub text: String,
    /// File lines before the module's first compiled line (a class header).
    pub header_lines: u32,
    pub index: LineIndex,
}

impl ModuleFile {
    pub fn sha256(&self) -> String {
        sha256_hex(self.text.as_bytes())
    }

    /// The module text the compiler sees for `file_text`: the text itself,
    /// or the lines after the header joined with LF, as the loader does.
    pub fn module_text_of(&self, file_text: &str) -> String {
        module_text_from_file(file_text, self.header_lines)
    }
}

pub(crate) fn module_text_from_file(file_text: &str, header_lines: u32) -> String {
    if header_lines == 0 {
        file_text.to_string()
    } else {
        let header: usize = calcvba_syntax::lines::split_inclusive(file_text)
            .take(header_lines as usize)
            .map(str::len)
            .sum();
        file_text[header..].lines().collect::<Vec<_>>().join("\n")
    }
}

/// `text`'s lines without their line breaks: `str::lines`, with a line
/// ending at CR alone too, as the lexer reads lines.
pub(crate) fn text_lines(text: &str) -> impl Iterator<Item = &str> {
    calcvba_syntax::lines::split_inclusive(text).map(|line| line.trim_end_matches(['\r', '\n']))
}

/// The 1-based line of `text` holding byte offset `at`.
pub(crate) fn line_number(text: &str, at: usize) -> usize {
    let before = &text[..at.min(text.len())];
    calcvba_syntax::lines::split_inclusive(before)
        .filter(|line| line.ends_with(['\r', '\n']))
        .count()
        + 1
}

/// The line break a file's text uses: CRLF when it has one, else CR when
/// its lines end at CR alone, else LF.
pub(crate) fn line_break_of(text: &str) -> &'static str {
    if text.contains("\r\n") {
        "\r\n"
    } else if text.contains('\r') {
        "\r"
    } else {
        "\n"
    }
}

type Fingerprint = Vec<(PathBuf, u64, Option<SystemTime>)>;

/// A loaded workspace.
pub struct Session {
    pub target: Target,
    pub ws: Workspace,
    /// Projects in load order; the requested project is last.
    pub projects: Vec<ProjectId>,
    pub files: BTreeMap<ModuleId, ModuleFile>,
    project_files: Vec<PathBuf>,
    scan_dirs: Vec<PathBuf>,
    fingerprint: Fingerprint,
    /// The Office file an `OfficeFile` workspace was read from, as last read
    /// or written.
    pub(crate) office: Option<calcvba_office::OfficeFile>,
    /// The SHA-256 of that file's bytes as last read or written.
    pub(crate) office_sha256: Option<String>,
    /// Set when a write found the files changed on disk: the next call
    /// loads them again.
    stale: bool,
    /// Made from calcvba-service's workspace snapshot ([`Sessions::share`]):
    /// the module texts are the service's (an IDE's unsaved text included).
    shared: bool,
    /// Of a shared session, the modules whose text differs from their file
    /// on disk: changes an editor has not saved, which this tool does not
    /// write over.
    unsaved: BTreeSet<ModuleId>,
}

impl Session {
    pub fn load(target: Target) -> Result<Session, CommandError> {
        Self::load_into(target, Workspace::new())
    }

    fn load_into(target: Target, mut ws: Workspace) -> Result<Session, CommandError> {
        let mut office_file = None;
        let mut office_sha256 = None;
        let (projects, project_files, scan_dirs) = match &target {
            Target::ProjectFile(path) => {
                let projects = ws.load_project_file(path).map_err(|e| {
                    CommandError::new(
                        code::LOAD_FAILED,
                        format!("cannot load `{}`: {e}", display_path(path)),
                    )
                })?;
                let project_files = project_graph(path);
                let dirs = project_files
                    .iter()
                    .filter_map(|p| p.parent().map(Path::to_path_buf))
                    .collect::<Vec<_>>();
                (projects, project_files, dedup_dirs(dirs))
            }
            Target::Folder(dir) => {
                let manifest = folder_manifest(dir)?;
                let project = ws
                    .add_project(manifest)
                    .map_err(|e| CommandError::new(code::LOAD_FAILED, e.to_string()))?;
                (vec![project], Vec::new(), vec![dir.clone()])
            }
            Target::OfficeFile(path) => {
                let cannot = |e: &dyn std::fmt::Display| {
                    CommandError::new(
                        code::LOAD_FAILED,
                        format!(
                            "cannot read the VBA project of `{}`: {e}",
                            display_path(path)
                        ),
                    )
                };
                // The bytes are read once, so the hash a write checks is of
                // the file the project came from.
                let limits = calcvba_office::ReadLimits::default();
                if std::fs::metadata(path).map_err(|e| cannot(&e))?.len()
                    > limits.workbook_bytes as u64
                {
                    return Err(cannot(&calcvba_office::Error::Limit("workbook bytes")));
                }
                let bytes = std::fs::read(path).map_err(|e| cannot(&e))?;
                office_sha256 = Some(sha256_hex(&bytes));
                let office =
                    calcvba_office::OfficeFile::read(&bytes, &limits).map_err(|e| cannot(&e))?;
                let root = ws
                    .load_read_office_file(path, &office)
                    .map_err(|e| CommandError::new(code::LOAD_FAILED, e.to_string()))?;
                let projects = ws.project_closure(root);
                let paths = projects
                    .iter()
                    .filter_map(|project| ws.project_origin(*project))
                    .map(Path::to_path_buf)
                    .collect();
                office_file = Some(office);
                (projects, paths, Vec::new())
            }
        };
        let mut session = Session {
            target,
            ws,
            projects,
            files: BTreeMap::new(),
            project_files,
            scan_dirs,
            fingerprint: Vec::new(),
            office: office_file,
            office_sha256,
            stale: false,
            shared: false,
            unsaved: BTreeSet::new(),
        };
        session.map_files();
        session.map_office_modules();
        session.fingerprint = session.compute_fingerprint();
        Ok(session)
    }

    /// A session on `solution`, a snapshot of calcvba-service's workspace in
    /// which `root` (the target's project) is open: the projects are `root`
    /// and the open projects it references, each module's text is the
    /// snapshot's and its file (of every open project) is the one the service
    /// read it from.
    fn attach(
        target: Target,
        solution: Solution,
        root: ProjectId,
    ) -> Result<Session, CommandError> {
        let projects = solution.project_closure(root);
        let mut session = Session {
            target,
            ws: Workspace::from_solution(solution),
            projects,
            files: BTreeMap::new(),
            project_files: Vec::new(),
            scan_dirs: Vec::new(),
            fingerprint: Vec::new(),
            office: None,
            office_sha256: None,
            stale: false,
            shared: true,
            unsaved: BTreeSet::new(),
        };
        if matches!(session.target, Target::OfficeFile(_)) {
            session.map_office_modules();
        } else {
            // Every open project's files: a rename also edits the projects
            // that reference the target.
            for project in session.ws.projects() {
                for module in session.ws.modules(project) {
                    let (Some(path), Some(text)) = (
                        session.ws.module_file(module),
                        session.ws.module_text(module),
                    ) else {
                        continue;
                    };
                    let file = ModuleFile {
                        path: path.to_path_buf(),
                        index: LineIndex::new(text),
                        text: text.to_string(),
                        header_lines: 0,
                    };
                    session.files.insert(module, file);
                }
            }
        }
        session.read_saved()?;
        Ok(session)
    }

    /// Of a shared session, read the files again for which modules' texts
    /// they hold (and an Office file's project, which a write starts from).
    fn read_saved(&mut self) -> Result<(), CommandError> {
        let mut saved: HashMap<ModuleId, String> = HashMap::new();
        if let Target::OfficeFile(path) = &self.target {
            let cannot = |e: &dyn std::fmt::Display| {
                CommandError::new(
                    code::LOAD_FAILED,
                    format!(
                        "cannot read the VBA project of `{}`: {e}",
                        display_path(path)
                    ),
                )
            };
            let bytes = std::fs::read(path).map_err(|e| cannot(&e))?;
            let file =
                calcvba_office::OfficeFile::read(&bytes, &calcvba_office::ReadLimits::default())
                    .map_err(|e| cannot(&e))?;
            let manifest = file.project.to_manifest().map_err(|e| cannot(&e))?;
            if let Some(root) = self.projects.last() {
                for unit in manifest.modules {
                    if let Some(module) = self.ws.module_by_name(*root, &unit.module_name) {
                        saved.insert(module, unit.source);
                    }
                }
            }
            self.office_sha256 = Some(sha256_hex(&bytes));
            self.office = Some(file);
        } else {
            for (module, file) in &self.files {
                if let Ok(disk) = std::fs::read_to_string(&file.path) {
                    saved.insert(*module, disk);
                }
            }
        }
        self.unsaved = self
            .files
            .iter()
            .filter(|(module, file)| saved.get(module) != Some(&file.text))
            .map(|(module, _)| *module)
            .collect();
        Ok(())
    }

    /// Whether `module` has changes in calcvba-service's workspace (an
    /// editor's) that its file does not have.
    pub fn is_unsaved(&self, module: ModuleId) -> bool {
        self.unsaved.contains(&module)
    }

    /// Whether files changed on disk since the session was loaded or last
    /// wrote them.
    pub fn is_stale(&self) -> bool {
        self.stale || (!self.shared && self.compute_fingerprint() != self.fingerprint)
    }

    /// Load the files again on the next call: a write found them changed
    /// on disk in a way the fingerprint did not show.
    pub(crate) fn mark_stale(&mut self) {
        self.stale = true;
    }

    /// Record the current state of the files after this session wrote them.
    pub fn refresh_fingerprint(&mut self) {
        self.fingerprint = self.compute_fingerprint();
    }

    fn compute_fingerprint(&self) -> Fingerprint {
        let mut paths: Vec<PathBuf> = self.project_files.clone();
        for dir in &self.scan_dirs {
            paths.extend(module_files_under(dir));
        }
        paths.extend(self.files.values().map(|f| f.path.clone()));
        paths.sort();
        paths.dedup();
        paths
            .into_iter()
            .map(|p| {
                let meta = std::fs::metadata(&p).ok();
                let len = meta.as_ref().map(|m| m.len()).unwrap_or(u64::MAX);
                let modified = meta.and_then(|m| m.modified().ok());
                (p, len, modified)
            })
            .collect()
    }

    /// Pair each module with the file whose text the loader made it from.
    fn map_files(&mut self) {
        let mut candidates: Vec<(PathBuf, String)> = Vec::new();
        for dir in &self.scan_dirs {
            for path in module_files_under(dir) {
                if let Ok(text) = std::fs::read_to_string(&path) {
                    candidates.push((path, text));
                }
            }
        }
        let mut used = HashSet::new();
        for project in self.projects.clone() {
            for module in self.ws.modules(project) {
                let (Some(name), Some(text)) =
                    (self.ws.module_name(module), self.ws.module_text(module))
                else {
                    continue;
                };
                if let Some((index, header_lines)) = match_file(name, text, &candidates, &used) {
                    used.insert(index);
                    let (path, file_text) = &candidates[index];
                    self.files.insert(
                        module,
                        ModuleFile {
                            path: path.clone(),
                            index: LineIndex::new(file_text),
                            text: file_text.clone(),
                            header_lines,
                        },
                    );
                }
            }
        }
    }

    /// Give each module of an Office file's project a path inside the file
    /// (`Book.xlsm/Module1.bas`) and the text the compiler reads.
    fn map_office_modules(&mut self) {
        let Target::OfficeFile(container) = &self.target else {
            return;
        };
        let Some(&project) = self.projects.last() else {
            return;
        };
        for module in self.ws.modules(project) {
            let (Some(name), Some(text)) =
                (self.ws.module_name(module), self.ws.module_text(module))
            else {
                continue;
            };
            let extension = match self.ws.module_kind(module) {
                Some(ModuleKind::Procedural) => "bas",
                Some(ModuleKind::Form) => "frm",
                _ => "cls",
            };
            self.files.insert(
                module,
                ModuleFile {
                    path: container.join(format!("{name}.{extension}")),
                    index: LineIndex::new(text),
                    text: text.to_string(),
                    header_lines: 0,
                },
            );
        }
    }

    /// Libraries `project` uses that the workspace cannot load here.
    pub fn unavailable_libraries(&self, project: ProjectId) -> Vec<String> {
        use calcvba_symbol::manifest::ProjectReference;
        let typelibs = self.ws.type_libraries();
        let mut unlisted_host = match &self.target {
            Target::OfficeFile(path) => Some(match extension(path).as_deref().map(|e| &e[..2]) {
                Some("xl") => "Excel",
                Some("do") => "Word",
                Some("pp" | "po") => "PowerPoint",
                _ => "the host application",
            }),
            _ => None,
        };
        let mut out = Vec::new();
        for reference in &self.ws.compiler_manifest(project).references {
            if let ProjectReference::TypeLibrary {
                name,
                guid,
                version_major,
                version_minor,
                lcid,
                import_lib,
            } = reference
            {
                if unlisted_host.is_some_and(|host| name.eq_ignore_ascii_case(host)) {
                    unlisted_host = None;
                }
                let request = calcvba_com::TypeLibResolveRequest {
                    reference_name: name.clone(),
                    requested_coclass: None,
                    importlib_hint: import_lib.clone(),
                    libid_hint: guid.clone(),
                    major_version_hint: *version_major,
                    minor_version_hint: *version_minor,
                    lcid_hint: *lcid,
                };
                if typelibs.resolve(&request).is_none() {
                    out.push(name.clone());
                }
            }
        }
        if let Some(host) = unlisted_host {
            out.insert(0, host.to_string());
        }
        out
    }

    /// Every module an agent works with, projects in load order: modules
    /// with a file, and any others that are not loader-generated shims.
    pub fn modules(&self) -> Vec<ModuleId> {
        self.projects
            .iter()
            .flat_map(|p| self.ws.modules(*p))
            .filter(|m| !self.is_synthetic(*m))
            .collect()
    }

    fn is_synthetic(&self, module: ModuleId) -> bool {
        !self.files.contains_key(&module)
            && self
                .ws
                .module_name(module)
                .is_some_and(|n| n.starts_with("__"))
    }

    pub fn module_name(&self, module: ModuleId) -> &str {
        self.ws.module_name(module).unwrap_or("?")
    }

    /// The project named `name`: this workspace's own, else the only other
    /// project of the name that the service has open.
    pub(crate) fn project_named(&self, name: &str) -> Option<ProjectId> {
        let named = self.ws.projects_by_name(name);
        let own = named.iter().find(|p| self.projects.contains(p));
        own.or(match named.as_slice() {
            [only] => Some(only),
            _ => None,
        })
        .copied()
    }

    /// Whether `module`'s project can be told by its name here: a project
    /// the service has open beside this workspace can have the name of one
    /// of its own, and is then another workspace's to work on.
    fn can_name(&self, module: ModuleId) -> bool {
        self.ws.module_project(module).is_some_and(|project| {
            self.project_named(self.ws.project_name(project)) == Some(project)
        })
    }

    /// `Project.Module`, or just `Module` in a one-project workspace.
    pub fn qualified_module(&self, module: ModuleId) -> String {
        let name = self.module_name(module);
        match self.ws.module_project(module) {
            Some(project) if self.projects.len() > 1 => {
                format!("{}.{name}", self.ws.project_name(project))
            }
            _ => name.to_string(),
        }
    }

    pub fn module_kind_name(&self, module: ModuleId) -> &'static str {
        match self.ws.module_kind(module) {
            Some(ModuleKind::Procedural) => "module",
            Some(ModuleKind::Class) => "class",
            Some(ModuleKind::Document) => "document",
            Some(ModuleKind::Form) => "form",
            Some(ModuleKind::Extension) => "extension",
            None => "unknown",
        }
    }

    pub fn file(&self, module: ModuleId) -> Option<&ModuleFile> {
        self.files.get(&module)
    }

    pub fn file_display(&self, module: ModuleId) -> Value {
        match self.file(module) {
            Some(f) => json!(display_path(&f.path)),
            None => Value::Null,
        }
    }

    /// The module named `name` (`Module` or `Project.Module`) or the module
    /// read from the file at `name`.
    pub fn find_module(&self, name: &str) -> Result<ModuleId, CommandError> {
        let candidate = Path::new(name);
        let module_file_name = extension(candidate)
            .is_some_and(|e| matches!(e.as_str(), "bas" | "cls" | "frm"))
            || name.contains(['/', '\\']);
        if module_file_name {
            // As given (from the current folder), from the workspace's folder,
            // or a file name alone that one module file has.
            let base = match &self.target {
                Target::ProjectFile(p) | Target::OfficeFile(p) => p.parent(),
                Target::Folder(dir) => Some(dir.as_path()),
            };
            let mut tries = vec![absolute(candidate)];
            if candidate.is_relative()
                && let Some(base) = base
            {
                tries.push(base.join(candidate));
            }
            for path in tries {
                // A module inside an Office file has no file of its own.
                let resolved = path.canonicalize().ok().or_else(|| {
                    let container = path.parent()?.canonicalize().ok()?;
                    Some(container.join(path.file_name()?))
                });
                if let Some(resolved) = resolved
                    && let Some((module, _)) = self
                        .files
                        .iter()
                        .find(|(m, f)| f.path == resolved && self.can_name(**m))
                {
                    return Ok(*module);
                }
            }
            if candidate.components().count() == 1 {
                let named: Vec<ModuleId> = self
                    .files
                    .iter()
                    .filter(|(m, f)| {
                        self.can_name(**m)
                            && f.path
                                .file_name()
                                .is_some_and(|n| n.eq_ignore_ascii_case(candidate.as_os_str()))
                    })
                    .map(|(m, _)| *m)
                    .collect();
                if let [module] = named[..] {
                    return Ok(module);
                }
            }
            return Err(CommandError::new(
                code::MODULE_NOT_FOUND,
                format!("`{name}` is not a module file of this workspace"),
            ));
        }
        let (project, module_name) = match name.split_once('.') {
            Some((project, module)) => match self.project_named(project) {
                Some(project) => (Some(project), module),
                None => (None, name),
            },
            None => (None, name),
        };
        let projects: Vec<ProjectId> = match project {
            Some(p) => vec![p],
            None => self.projects.iter().rev().copied().collect(),
        };
        for project in projects {
            if let Some(module) = self.ws.module_by_name(project, module_name)
                && !self.is_synthetic(module)
            {
                return Ok(module);
            }
        }
        Err(CommandError::new(
            code::MODULE_NOT_FOUND,
            format!("no module or module file `{name}` in this workspace"),
        )
        .with_details(json!({
            "modules": self.modules().iter().map(|m| self.qualified_module(*m)).collect::<Vec<_>>()
        })))
    }

    /// The module text's line index.
    pub fn module_index(&self, module: ModuleId) -> std::sync::Arc<LineIndex> {
        self.ws
            .line_index(module)
            .unwrap_or_else(|| std::sync::Arc::new(LineIndex::new("")))
    }

    /// The 1-based file line and column of a module offset.
    pub fn file_position(&self, module: ModuleId, offset: u32) -> (u32, u32) {
        let pos = self.module_index(module).position(offset);
        let header = self.file(module).map(|f| f.header_lines).unwrap_or(0);
        (pos.line + header + 1, pos.character + 1)
    }

    /// The module offset of a 1-based file line and column.
    pub fn module_offset(
        &self,
        module: ModuleId,
        line: i64,
        column: i64,
    ) -> Result<u32, CommandError> {
        let header = self.file(module).map(|f| f.header_lines).unwrap_or(0) as i64;
        let index = self.module_index(module);
        let module_line = line - 1 - header;
        if line < 1 || column < 1 || module_line < 0 || module_line >= index.line_count() as i64 {
            return Err(CommandError::new(
                code::POSITION_OUT_OF_RANGE,
                format!(
                    "line {line}, column {column} is outside the compiled text of {} (lines {}..={})",
                    self.module_name(module),
                    header + 1,
                    header + index.line_count() as i64
                ),
            ));
        }
        Ok(index.offset(Position::new(module_line as u32, (column - 1) as u32)))
    }

    /// The file byte offset of a module offset.
    pub fn file_offset(&self, module: ModuleId, offset: u32) -> Option<usize> {
        let file = self.file(module)?;
        let pos = self.module_index(module).position(offset);
        Some(
            file.index
                .offset(Position::new(pos.line + file.header_lines, pos.character))
                as usize,
        )
    }

    /// A location as agents see it.
    pub fn location(&self, module: ModuleId, range: TextRange) -> Value {
        let (line, column) = self.file_position(module, range.start);
        let (end_line, end_column) = self.file_position(module, range.end);
        json!({
            "module": self.qualified_module(module),
            "file": self.file_display(module),
            "line": line,
            "column": column,
            "end_line": end_line,
            "end_column": end_column,
        })
    }

    /// The module text of the module line holding `offset`, without its line
    /// break.
    pub fn line_text_at(&self, module: ModuleId, offset: u32) -> String {
        let index = self.module_index(module);
        let line = index.position(offset).line;
        self.module_line_text(module, line)
    }

    /// The text of 0-based module line `line`, without its line break.
    pub fn module_line_text(&self, module: ModuleId, line: u32) -> String {
        let index = self.module_index(module);
        let (Some(range), Some(text)) = (index.line_range(line), self.ws.module_text(module))
        else {
            return String::new();
        };
        text.get(range.start as usize..range.end as usize)
            .unwrap_or("")
            .trim_end_matches(['\r', '\n'])
            .to_string()
    }

    /// Replace a module's file text (in memory only) and its compiled text.
    pub fn set_file_text(&mut self, module: ModuleId, file_text: String) {
        let Some(file) = self.files.get_mut(&module) else {
            return;
        };
        let module_text = file.module_text_of(&file_text);
        file.index = LineIndex::new(&file_text);
        file.text = file_text;
        let version = self.ws.module_version(module).unwrap_or(0) + 1;
        let _ = self.ws.set_module_text(module, &module_text, version);
    }
}

/// Loaded workspaces sharing a type-library resolver.
pub struct Sessions {
    map: HashMap<Target, Session>,
    typelibs: SharedTypeLibResolver,
    /// calcvba-service's workspace snapshot for the current call
    /// ([`Self::share`]).
    shared: Option<Solution>,
    /// The shared session the current call acquired.
    acquired_shared: Option<Target>,
}

impl Default for Sessions {
    fn default() -> Self {
        Self::with_type_libraries(Arc::new(CatalogTypeLibResolver))
    }
}

/// How a session was obtained for a call.
pub struct Acquired<'a> {
    pub session: &'a mut Session,
    pub state: &'static str,
    pub load_ms: f64,
}

impl Sessions {
    pub fn with_type_libraries(typelibs: SharedTypeLibResolver) -> Self {
        Self {
            map: HashMap::new(),
            typelibs,
            shared: None,
            acquired_shared: None,
        }
    }

    /// Run the next call on `solution`, calcvba-service's current workspace
    /// snapshot: a target whose project (`.basproj`, `.vbp` or Office file)
    /// is open there is read from the snapshot, as an IDE editing it sees
    /// it, not from disk. [`Self::finish_shared`] ends the call.
    pub fn share(&mut self, solution: Solution) {
        self.shared = Some(solution);
        self.acquired_shared = None;
    }

    /// End a call begun with [`Self::share`]: the snapshot with the module
    /// texts the call wrote to their files, for the service to make
    /// current; `None` when it wrote nothing.
    pub fn finish_shared(&mut self) -> Option<Solution> {
        let base = self.shared.take()?;
        let target = self.acquired_shared.take()?;
        let session = self.map.get_mut(&target)?;
        let changed = session.ws.projects().into_iter().any(|project| {
            session
                .ws
                .modules(project)
                .into_iter()
                .any(|module| session.ws.module_text(module) != base.module_text(module))
        });
        if !changed {
            // A check that put its texts back: the snapshot is the base.
            if session.ws.snapshot() != base.snapshot() {
                self.map.remove(&target);
            }
            return None;
        }
        Some(session.ws.current_solution())
    }

    pub fn acquire(&mut self, path: Option<&str>) -> Result<Acquired<'_>, CommandError> {
        let start = Instant::now();
        let target = Target::resolve(path)?;
        let root = self.shared.as_ref().and_then(|shared| match &target {
            Target::ProjectFile(path) | Target::OfficeFile(path) => shared.project_by_origin(path),
            Target::Folder(_) => None,
        });
        if let (Some(shared), Some(root)) = (&self.shared, root) {
            let current = self
                .map
                .get(&target)
                .is_some_and(|s| s.shared && !s.stale && s.ws.snapshot() == shared.snapshot());
            if current {
                let session = self.map.get_mut(&target).expect("checked above");
                session.read_saved()?;
            } else {
                let session = Session::attach(target.clone(), shared.clone(), root)?;
                self.map.insert(target.clone(), session);
            }
            self.acquired_shared = Some(target.clone());
            let load_ms = start.elapsed().as_secs_f64() * 1000.0;
            let session = self.map.get_mut(&target).expect("inserted above");
            return Ok(Acquired {
                session,
                state: "shared",
                load_ms,
            });
        }
        if self.map.get(&target).is_some_and(|s| s.shared) {
            // The service closed the project: read it from disk again.
            self.map.remove(&target);
        }
        let state = match self.map.get(&target) {
            Some(session) if !session.is_stale() => "warm",
            Some(_) => {
                self.map.remove(&target);
                "reloaded"
            }
            None => "cold",
        };
        if !self.map.contains_key(&target) {
            let ws = Workspace::with_type_libraries(self.typelibs.clone());
            let session = Session::load_into(target.clone(), ws)?;
            self.map.insert(target.clone(), session);
        }
        let load_ms = start.elapsed().as_secs_f64() * 1000.0;
        let session = self.map.get_mut(&target).expect("inserted above");
        Ok(Acquired {
            session,
            state,
            load_ms,
        })
    }
}

/// The project file and the files of every project it references.
fn project_graph(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut pending = vec![root.to_path_buf()];
    let mut seen = HashSet::new();
    while let Some(path) = pending.pop() {
        let Ok(path) = path.canonicalize() else {
            continue;
        };
        if !seen.insert(path.clone()) {
            continue;
        }
        out.push(path.clone());
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let xml = if extension(&path).as_deref() == Some("vbp") {
            match calcvba_project::parse_vbp(&text)
                .and_then(|vbp| calcvba_project::generate_basproj_from_vbp(&vbp))
            {
                Ok(xml) => xml,
                Err(_) => continue,
            }
        } else {
            text
        };
        let Ok(project) = calcvba_project::parse_basproj_xml(&xml) else {
            continue;
        };
        let dir = path.parent().unwrap_or(Path::new(".")).to_path_buf();
        for reference in project.project_references {
            pending.push(dir.join(reference.include.replace('\\', "/")));
        }
    }
    out
}

fn dedup_dirs(mut dirs: Vec<PathBuf>) -> Vec<PathBuf> {
    dirs.sort();
    dirs.dedup();
    // A folder inside another is scanned with it.
    let all = dirs.clone();
    dirs.retain(|d| !all.iter().any(|other| other != d && d.starts_with(other)));
    dirs
}

/// `.bas`, `.cls` and `.frm` files under `dir`, skipping build output and
/// hidden folders.
pub(crate) fn module_files_under(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut pending = vec![dir.to_path_buf()];
    while let Some(dir) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().to_string();
            if path.is_dir() {
                if !name.starts_with('.')
                    && !matches!(name.as_str(), "target" | "node_modules" | "bin" | "obj")
                {
                    pending.push(path);
                }
            } else if matches!(extension(&path).as_deref(), Some("bas" | "cls" | "frm")) {
                out.push(path);
            }
            if out.len() > 10_000 {
                return out;
            }
        }
    }
    out.sort();
    out
}

fn extension(path: &Path) -> Option<String> {
    path.extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
}

/// The candidate file `text` was loaded from, and its header line count.
fn match_file(
    name: &str,
    text: &str,
    candidates: &[(PathBuf, String)],
    used: &HashSet<usize>,
) -> Option<(usize, u32)> {
    let stem_matches = |path: &Path| {
        path.file_stem()
            .and_then(|s| s.to_str())
            .is_some_and(|s| s.eq_ignore_ascii_case(name))
    };
    let order = candidates
        .iter()
        .enumerate()
        .filter(|(i, (path, _))| !used.contains(i) && stem_matches(path))
        .chain(
            candidates
                .iter()
                .enumerate()
                .filter(|(i, (path, _))| !used.contains(i) && !stem_matches(path)),
        );
    let first_line = text_lines(text).next().unwrap_or("");
    for (index, (_, file_text)) in order {
        if file_text == text {
            return Some((index, 0));
        }
        for (header, line) in text_lines(file_text).enumerate().take(64).skip(1) {
            if line == first_line && module_text_from_file(file_text, header as u32) == text {
                return Some((index, header as u32));
            }
        }
    }
    None
}

/// A project made of the module files in a folder, as the loader makes a
/// project without a project file.
fn folder_manifest(dir: &Path) -> Result<SymbolProjectManifest, CommandError> {
    let mut modules: Vec<ModuleUnit> = Vec::new();
    for path in module_files_under(dir) {
        let text = std::fs::read_to_string(&path).map_err(|e| {
            CommandError::new(
                code::LOAD_FAILED,
                format!("cannot read `{}`: {e}", display_path(&path)),
            )
        })?;
        let kind = match extension(&path).as_deref() {
            Some("cls") => ModuleKind::Class,
            Some("frm") => ModuleKind::Form,
            _ => ModuleKind::Procedural,
        };
        let header = class_header_lines(kind, &text);
        let source = module_text_from_file(&text, header);
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("Module")
            .to_string();
        let mut attributes = ModuleAttributes::named(stem);
        for line in text_lines(&source) {
            let line = line.trim();
            let Some((key, value)) = line
                .get(..10)
                .filter(|p| p.eq_ignore_ascii_case("attribute "))
                .and_then(|_| line[10..].split_once('='))
            else {
                continue;
            };
            let value = value.trim().trim_matches('"');
            let flag = value.eq_ignore_ascii_case("true");
            match key.trim().to_ascii_lowercase().as_str() {
                "vb_name" => attributes.vb_name = value.to_string(),
                "vb_globalnamespace" => attributes.vb_global_namespace = flag,
                "vb_creatable" => attributes.vb_creatable = flag,
                "vb_predeclaredid" => attributes.vb_predeclared_id = flag,
                "vb_exposed" => attributes.vb_exposed = flag,
                _ => {}
            }
        }
        if modules
            .iter()
            .any(|m| m.module_name.eq_ignore_ascii_case(&attributes.vb_name))
        {
            continue;
        }
        modules.push(ModuleUnit {
            module_name: attributes.vb_name.clone(),
            module_kind: kind,
            attributes,
            source,
        });
    }
    Ok(SymbolProjectManifest {
        project_name: calcvba_project::infer_project_name_from_path(dir),
        project_kind: ProjectKind::Source,
        modules,
        references: Vec::new(),
        reference_projects: Vec::new(),
        conditional_constants: Default::default(),
        conditional_compilation_target: Default::default(),
        codepage: None,
    })
}

/// The header lines the loader drops from a class or form file: the lines
/// of its export header ([`calcvba_project::export_header_len`]).
fn class_header_lines(kind: ModuleKind, text: &str) -> u32 {
    if !matches!(
        kind,
        ModuleKind::Class | ModuleKind::Document | ModuleKind::Form
    ) {
        return 0;
    }
    let header = calcvba_project::export_header_len(text);
    calcvba_syntax::lines::split_inclusive(&text[..header]).count() as u32
}

thread_local! {
    /// The calling client's folder while calcvba-service runs its command.
    static CLIENT_FOLDER: std::cell::RefCell<Option<PathBuf>> =
        const { std::cell::RefCell::new(None) };
}

/// The folder relative paths are read from and shown against: the calling
/// client's (see [`in_folder`]), else this process's current folder.
pub fn current_folder() -> std::io::Result<PathBuf> {
    match CLIENT_FOLDER.with(|folder| folder.borrow().clone()) {
        Some(folder) => Ok(folder),
        None => std::env::current_dir(),
    }
}

/// Run `f` with `folder` (absolute) as the current folder for paths: how
/// calcvba-service answers a client whose current folder is not its own.
pub fn in_folder<R>(folder: Option<&Path>, f: impl FnOnce() -> R) -> R {
    struct Restore(Option<PathBuf>);
    impl Drop for Restore {
        fn drop(&mut self) {
            let previous = self.0.take();
            CLIENT_FOLDER.with(|folder| *folder.borrow_mut() = previous);
        }
    }
    let previous = CLIENT_FOLDER.with(|current| current.replace(folder.map(Path::to_path_buf)));
    let _restore = Restore(previous);
    f()
}

/// `path` read from the current folder when it is relative.
fn absolute(path: &Path) -> PathBuf {
    match current_folder() {
        Ok(folder) if path.is_relative() => folder.join(path),
        _ => path.to_path_buf(),
    }
}

/// A path relative to the current folder when it is inside it.
pub fn display_path(path: &Path) -> String {
    if let Ok(cwd) = current_folder().and_then(|c| c.canonicalize())
        && let Ok(relative) = path.strip_prefix(&cwd)
    {
        return relative.to_string_lossy().replace('\\', "/");
    }
    path.to_string_lossy().to_string()
}
