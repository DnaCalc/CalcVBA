//! Office VBA source ingestion and write-back, without Office or platform APIs.
//! The normative format is MS-OVBA; CFB and OPC carry the same VBA project.
#![forbid(unsafe_code)]

pub mod compression;
mod directory;
#[cfg(feature = "files")]
mod folder;
mod storage;
use calcvba_symbol::manifest as sym;
use std::collections::{BTreeMap, BTreeSet};
#[cfg(feature = "files")]
pub use storage::OfficeFile;
pub use storage::ReadLimits;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("Office VBA I/O: {0}")]
    Io(#[from] std::io::Error),
    #[cfg(feature = "files")]
    #[error("Office package: {0}")]
    Zip(#[from] zip::result::ZipError),
    #[error("invalid Office VBA project: {0}")]
    Invalid(String),
    #[error("Office VBA exceeds {0} limit")]
    Limit(&'static str),
    #[error("unsupported project codepage {0}")]
    Codepage(u16),
    #[error("text cannot be represented exactly in project codepage {0}")]
    Encoding(u16),
    #[error("workbook has no VBA project")]
    NoProject,
    #[error("locked VBA projects cannot be read or changed")]
    Locked,
    #[error("unsupported Office VBA operation: {0}")]
    Unsupported(String),
}
pub type Result<T> = std::result::Result<T, Error>;
pub(crate) fn invalid(message: impl std::fmt::Display) -> Error {
    Error::Invalid(message.to_string())
}

impl From<calcvba_ovba::directory::Error> for Error {
    fn from(error: calcvba_ovba::directory::Error) -> Self {
        use calcvba_ovba::directory::Error as DirectoryError;
        match error {
            DirectoryError::Invalid(message) => Self::Invalid(message),
            DirectoryError::Limit(what) => Self::Limit(what),
            DirectoryError::Codepage(cp) => Self::Codepage(cp),
            DirectoryError::Encoding(cp) => Self::Encoding(cp),
            other => invalid(other),
        }
    }
}

pub(crate) fn decode(bytes: &[u8], cp: u16) -> Result<String> {
    Ok(calcvba_ovba::directory::decode(bytes, cp)?)
}

pub(crate) fn encode(text: &str, cp: u16) -> Result<Vec<u8>> {
    Ok(calcvba_ovba::directory::encode(text, cp)?)
}

pub use calcvba_ovba::directory::{ProjectProperties, ReferenceKind};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModuleKind {
    Standard,
    Class,
    Document,
    Form,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Module {
    pub name: String,
    pub stream_name: String,
    pub kind: ModuleKind,
    pub description: String,
    pub help_context: u32,
    pub read_only: bool,
    pub private: bool,
    pub source: String,
    /// The host's document class/version suffix in PROJECT (e.g. 0x00000000).
    pub document_version: Option<String>,
    pub(crate) text_offset: u32,
}

fn object_module_attributes(name: &str, base: &str, document: bool) -> String {
    let document = if document { "True" } else { "False" };
    format!(
        "Attribute VB_Name = \"{name}\"\r\n\
         Attribute VB_Base = \"0{{{base}}}\"\r\n\
         Attribute VB_GlobalNameSpace = False\r\n\
         Attribute VB_Creatable = False\r\n\
         Attribute VB_PredeclaredId = {document}\r\n\
         Attribute VB_Exposed = {document}\r\n\
         Attribute VB_TemplateDerived = False\r\n\
         Attribute VB_Customizable = {document}\r\n"
    )
}

/// The lower-case name a procedure declaration line declares (`Public Property Get Item(...)` is
/// `item`), or `None` for any other line.
fn declared_procedure(line: &str) -> Option<String> {
    let mut words = line.split_whitespace();
    let mut word = words.next()?;
    while matches!(
        word.to_ascii_lowercase().as_str(),
        "public" | "private" | "friend" | "static"
    ) {
        word = words.next()?;
    }
    match word.to_ascii_lowercase().as_str() {
        "sub" | "function" => {}
        "property" => {
            words.next()?;
        }
        _ => return None,
    }
    let name = words.next()?;
    let end = name
        .find(|c: char| !(c.is_alphanumeric() || c == '_'))
        .unwrap_or(name.len());
    Some(name[..end].to_ascii_lowercase())
}

impl Module {
    /// Body as shown in the VBE code pane. Export-only attributes remain in `source`.
    pub fn code(&self) -> String {
        self.source
            .lines()
            .filter(|line| {
                !line
                    .trim_start()
                    .to_ascii_lowercase()
                    .starts_with("attribute ")
            })
            .collect::<Vec<_>>()
            .join("\r\n")
    }
    /// Byte offset of the compressed source in the module's stream (MS-OVBA MODULEOFFSET):
    /// the compiled performance cache comes before it.
    pub fn text_offset(&self) -> u32 {
        self.text_offset
    }
    pub fn attribute(&self, name: &str) -> Option<&str> {
        self.source.lines().find_map(|line| {
            let line = line.trim();
            let (lhs, rhs) = line.split_once('=')?;
            let lhs = lhs.trim();
            let key = lhs
                .get(..10)
                .filter(|p| p.eq_ignore_ascii_case("Attribute "))?;
            let _ = key;
            lhs[10..]
                .trim()
                .eq_ignore_ascii_case(name)
                .then(|| rhs.trim())
        })
    }
    fn boolean_attribute(&self, name: &str) -> bool {
        self.attribute(name)
            .is_some_and(|s| s.eq_ignore_ascii_case("True"))
    }
    /// Document host type comes from the persisted VB_Base identity, not its name.
    pub fn host_document_type(&self) -> Result<Option<String>> {
        if self.kind != ModuleKind::Document {
            return Ok(None);
        }
        let base = self.attribute("VB_Base").unwrap_or("").to_ascii_lowercase();
        let ty = if base.contains("00020819-") {
            "Excel.Workbook"
        } else if base.contains("00020820-") {
            "Excel.Worksheet"
        } else if base.contains("00020821-") {
            "Excel.Chart"
        } else {
            return Err(Error::Unsupported(format!(
                "document {} has unknown VB_Base",
                self.name
            )));
        };
        Ok(Some(ty.into()))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reference {
    pub name: String,
    pub kind: ReferenceKind,
}
impl Reference {
    pub fn compiler_reference(&self) -> Result<sym::ProjectReference> {
        if let ReferenceKind::Project { absolute, .. } = &self.kind {
            if self.name.is_empty() {
                return Err(invalid("referenced project has no name"));
            }
            if self.name.eq_ignore_ascii_case("Solver")
                && absolute
                    .replace('\\', "/")
                    .to_ascii_lowercase()
                    .ends_with("/office16/library/solver/solver.xlam")
            {
                return Ok(sym::ProjectReference::ExcelSolver);
            }
            Ok(sym::ProjectReference::Project {
                referenced_project_name: self.name.clone(),
            })
        } else {
            self.type_library()
        }
    }
    pub fn type_library(&self) -> Result<sym::ProjectReference> {
        let libid = match &self.kind {
            ReferenceKind::Registered { libid } => libid,
            ReferenceKind::Control {
                original, extended, ..
            } => original.as_ref().unwrap_or(extended),
            ReferenceKind::Project { .. } => {
                return Err(Error::Unsupported(format!(
                    "referenced VBA project {} requires a project graph",
                    self.name
                )));
            }
        };
        let fields = libid.split('#').collect::<Vec<_>>();
        if fields.len() < 5 {
            return Err(invalid(format!("reference libid {libid}")));
        }
        let guid = fields[0]
            .get(3..)
            .filter(|s| s.starts_with('{') && s.ends_with('}'))
            .ok_or_else(|| invalid("reference GUID"))?;
        let (major, minor) = fields[1]
            .split_once('.')
            .ok_or_else(|| invalid("reference version"))?;
        Ok(sym::ProjectReference::TypeLibrary {
            name: if self.name.is_empty() {
                fields[4].into()
            } else {
                self.name.clone()
            },
            guid: Some(guid.trim_matches(['{', '}']).into()),
            version_major: Some(u16::from_str_radix(major, 16).map_err(invalid)?),
            version_minor: Some(u16::from_str_radix(minor, 16).map_err(invalid)?),
            lcid: Some(u32::from_str_radix(fields[2], 16).map_err(invalid)?),
            // The original path is retained in libid. Do not force a foreign
            // machine's Office install path on the host's typelib resolver.
            import_lib: None,
        })
    }
}

/// `source` with `name` in its `Attribute VB_Name` line, which comes first where there is none.
fn with_vb_name(source: &str, name: &str) -> String {
    let own = format!("Attribute VB_Name = \"{name}\"\r\n");
    let mut out = String::with_capacity(source.len());
    let mut found = false;
    for line in source.split_inclusive('\n') {
        let names = line
            .trim_start()
            .get(..17)
            .is_some_and(|start| start.eq_ignore_ascii_case("Attribute VB_Name"));
        if names && !found {
            found = true;
            out.push_str(&own);
        } else {
            out.push_str(line);
        }
    }
    if found { out } else { own + &out }
}

#[derive(Debug, Clone)]
pub struct Project {
    pub properties: ProjectProperties,
    pub references: Vec<Reference>,
    pub modules: Vec<Module>,
    /// PROJECT text, including host extenders and workspace preferences.
    pub project_stream: String,
    pub(crate) root: String,
    pub(crate) original: Vec<u8>,
    pub(crate) excel_host: bool,
}
impl Project {
    /// Reads a `vbaProject.bin` blob: the compound storage, the `dir` stream, the code page,
    /// the references and every module's decompressed source. Nothing is compiled or run.
    pub fn read_bin(bytes: &[u8]) -> Result<Self> {
        Self::read_bin_with_limits(bytes, &ReadLimits::default())
    }
    /// [`Project::read_bin`] under the caller's size limits.
    pub fn read_bin_with_limits(bytes: &[u8], limits: &ReadLimits) -> Result<Self> {
        storage::read_project(bytes, limits, storage::ReadPurpose::Source)
    }
    /// Loads a project blob for workbook macro execution under the caller's size limits.
    /// Excel permits execution of macros in a project locked for viewing. Use
    /// [`Self::read_bin_with_limits`] when opening source for inspection or editing.
    pub fn read_bin_for_execution(bytes: &[u8], limits: &ReadLimits) -> Result<Self> {
        storage::read_project(bytes, limits, storage::ReadPurpose::Execution)
    }

    /// Adds an empty Excel worksheet document module with the supplied code name.
    /// The workbook host supplies the matching worksheet identity when it saves
    /// the package with the [`Self::to_bin`] result.
    pub fn add_worksheet_document(&mut self, name: &str) -> Result<()> {
        self.add_excel_document(name, "worksheet", "00020820-0000-0000-C000-000000000046")
    }

    /// Adds an empty Excel workbook document module with the supplied code name.
    /// The workbook host supplies the matching workbook identity when it saves
    /// the package with the [`Self::to_bin`] result.
    pub fn add_workbook_document(&mut self, name: &str) -> Result<()> {
        self.add_excel_document(name, "workbook", "00020819-0000-0000-C000-000000000046")
    }

    /// Removes the document module `name` with its code, as Excel does when a macro deletes
    /// the sheet (mac1 case 74). The workbook host deletes the sheet itself.
    pub fn remove_document(&mut self, name: &str) -> Result<()> {
        let index = self.index_of(name)?;
        if self.modules[index].kind != ModuleKind::Document {
            return Err(Error::Unsupported(format!(
                "module {} is a {:?} module, not a document",
                self.modules[index].name, self.modules[index].kind
            )));
        }
        let mut changed = self.clone();
        changed.modules.remove(index);
        changed.validate()?;
        *self = changed;
        Ok(())
    }

    /// The `.frm` text and `.frx` bytes the VBE exports for the form `name`.
    pub fn form_files(&self, name: &str) -> Result<(String, Vec<u8>)> {
        let form = self
            .modules
            .iter()
            .find(|module| {
                module.kind == ModuleKind::Form && module.name.eq_ignore_ascii_case(name)
            })
            .ok_or_else(|| invalid("no such form"))?;
        crate::storage::check_protection(&self.project_stream)?;
        crate::storage::export_form(self, form)
    }

    /// Adds the form that a `.frm` text and its `.frx` bytes hold, under the name `name`, with the code of the text. A form
    /// that is there keeps its code and gets the design.
    pub fn put_form(&mut self, name: &str, frm: &str, frx: &[u8]) -> Result<()> {
        if !valid_name(name) {
            return Err(invalid(format!("module name {name:?}")));
        }
        let mut changed = self.clone();
        let own = changed
            .modules
            .iter()
            .find(|module| module.name.eq_ignore_ascii_case(name));
        let name = match own {
            Some(own) if own.kind == ModuleKind::Form => own.name.clone(),
            Some(own) => {
                return Err(Error::Unsupported(format!(
                    "module {} is a {:?} module, not a form",
                    own.name, own.kind
                )));
            }
            None => {
                let frm = frm.replace("\r\n", "\n").replace('\n', "\r\n");
                let at = frm
                    .find("Attribute VB_Name")
                    .ok_or_else(|| invalid("VB_Name"))?;
                changed.modules.push(Module {
                    name: name.into(),
                    stream_name: name.into(),
                    kind: ModuleKind::Form,
                    description: String::new(),
                    help_context: 0,
                    read_only: false,
                    private: false,
                    source: with_vb_name(&frm[at..], name),
                    document_version: None,
                    text_offset: 0,
                });
                name.to_owned()
            }
        };
        storage::put_design(&mut changed, &name, frm, frx)?;
        storage::rename_design(&mut changed, &name, &name)?;
        changed.validate()?;
        *self = changed;
        Ok(())
    }

    /// Removes the standard module, class or form `name` with its code and design.
    pub fn remove_module(&mut self, name: &str) -> Result<()> {
        let index = self.index_of(name)?;
        if self.modules[index].kind == ModuleKind::Document {
            return Err(Error::Unsupported(format!(
                "module {} belongs to a sheet or the workbook",
                self.modules[index].name
            )));
        }
        let mut changed = self.clone();
        let gone = changed.modules.remove(index);
        if gone.kind == ModuleKind::Form {
            storage::remove_design(&mut changed, &gone.name)?;
        }
        changed.validate()?;
        *self = changed;
        Ok(())
    }

    /// Gives the module `name` the name `to`, also in its `Attribute VB_Name` line and in a form's design.
    pub fn rename_module(&mut self, name: &str, to: &str) -> Result<()> {
        if !valid_name(to) {
            return Err(invalid(format!("module name {to:?}")));
        }
        let index = self.index_of(name)?;
        let mut changed = self.clone();
        let module = &mut changed.modules[index];
        let was = std::mem::replace(&mut module.name, to.to_owned());
        module.stream_name = to.to_owned();
        module.source = with_vb_name(&module.source, to);
        if module.kind == ModuleKind::Form {
            storage::rename_design(&mut changed, &was, to)?;
        }
        changed.validate()?;
        *self = changed;
        Ok(())
    }

    fn index_of(&self, name: &str) -> Result<usize> {
        self.modules
            .iter()
            .position(|module| module.name.eq_ignore_ascii_case(name))
            .ok_or_else(|| invalid(format!("no module {name:?}")))
    }

    fn add_excel_document(&mut self, name: &str, document: &str, base: &str) -> Result<()> {
        let mut chars = name.chars();
        if !chars.next().is_some_and(char::is_alphabetic)
            || !chars.all(|c| c.is_alphanumeric() || c == '_')
            || name.encode_utf16().count() > 31
            || name.eq_ignore_ascii_case("dir")
        {
            return Err(invalid(format!("{document} code name {name:?}")));
        }
        encode(name, self.properties.codepage)?;

        let mut changed = self.clone();
        changed.modules.push(Module {
            name: name.into(),
            stream_name: name.into(),
            kind: ModuleKind::Document,
            description: String::new(),
            help_context: 0,
            read_only: false,
            private: false,
            source: object_module_attributes(name, base, true),
            document_version: Some("&H00000000".into()),
            text_offset: 0,
        });
        changed.validate()?;
        *self = changed;
        Ok(())
    }

    /// Sets the code (the body without `Attribute` lines) of the module `name`, adding a
    /// standard or class module of that name when the project has none. An existing module
    /// keeps its kind, stream and `Attribute` lines; a new one gets the attributes the VBE
    /// writes for its kind. [`Project::to_bin`] then writes the changed project.
    pub fn put_module(&mut self, name: &str, kind: ModuleKind, code: &str) -> Result<()> {
        let mut changed = self.clone();
        changed.put_module_unchecked(name, kind, code)?;
        changed.validate()?;
        *self = changed;
        Ok(())
    }
    fn put_module_unchecked(&mut self, name: &str, kind: ModuleKind, code: &str) -> Result<()> {
        if !valid_name(name) {
            return Err(invalid(format!("module name {name:?}")));
        }
        if code.lines().any(|line| {
            line.trim_start()
                .get(..10)
                .is_some_and(|p| p.eq_ignore_ascii_case("Attribute "))
        }) {
            return Err(invalid("module code must not carry Attribute lines"));
        }
        let body = code.replace("\r\n", "\n").replace('\n', "\r\n");
        if let Some(module) = self
            .modules
            .iter_mut()
            .find(|m| m.name.eq_ignore_ascii_case(name))
        {
            if module.kind != kind {
                return Err(Error::Unsupported(format!(
                    "module {} is a {:?} module, not {kind:?}",
                    module.name, module.kind
                )));
            }
            // Module-level attributes go back to the top. A procedure-level one
            // (`Attribute Item.VB_UserMemId = 0`) follows the declaration of the procedure it
            // names, or is dropped with that procedure.
            let mut header = String::new();
            let mut procedure_attributes: Vec<(String, &str)> = Vec::new();
            for line in module.source.lines().filter(|line| {
                line.trim_start()
                    .to_ascii_lowercase()
                    .starts_with("attribute ")
            }) {
                let owner = line
                    .split_once('=')
                    .and_then(|(lhs, _)| lhs.trim().get(10..))
                    .and_then(|key| key.split_once('.'))
                    .map(|(proc, _)| proc.trim().to_ascii_lowercase());
                match owner {
                    Some(proc) => procedure_attributes.push((proc, line)),
                    None => {
                        header.push_str(line);
                        header.push_str("\r\n");
                    }
                }
            }
            let mut merged = String::new();
            for line in body.split_inclusive("\r\n") {
                merged.push_str(line);
                if let Some(name) = declared_procedure(line) {
                    for (_, attribute) in procedure_attributes.iter().filter(|(p, _)| *p == name) {
                        merged.push_str(attribute);
                        merged.push_str("\r\n");
                    }
                }
            }
            module.source = header + &merged;
        } else {
            let attributes = match kind {
                ModuleKind::Standard => format!("Attribute VB_Name = \"{name}\"\r\n"),
                ModuleKind::Class => {
                    object_module_attributes(name, "FCFB3D2A-A0FA-1068-A738-08002B3371B5", false)
                }
                ModuleKind::Document | ModuleKind::Form => {
                    return Err(Error::Unsupported(format!(
                        "a new {kind:?} module needs its host document or designer"
                    )));
                }
            };
            self.modules.push(Module {
                name: name.into(),
                stream_name: name.into(),
                kind,
                description: String::new(),
                help_context: 0,
                read_only: false,
                private: false,
                source: attributes + &body,
                document_version: None,
                text_offset: 0,
            });
        }
        Ok(())
    }
    pub fn to_bin(&self) -> Result<Vec<u8>> {
        storage::write_project(self)
    }
    pub fn to_manifest(&self) -> Result<sym::SymbolProjectManifest> {
        self.validate()?;
        let mut modules = Vec::new();
        for module in &self.modules {
            let mut attrs = sym::ModuleAttributes::named(&module.name);
            attrs.vb_global_namespace = module.boolean_attribute("VB_GlobalNameSpace");
            attrs.vb_creatable = module.boolean_attribute("VB_Creatable");
            attrs.vb_predeclared_id = module.boolean_attribute("VB_PredeclaredId");
            attrs.vb_exposed = module.boolean_attribute("VB_Exposed");
            attrs.option_private_module = module
                .code()
                .lines()
                .any(|l| l.trim().eq_ignore_ascii_case("Option Private Module"));
            attrs.host_document_type = module.host_document_type()?;
            attrs.description = module
                .attribute("VB_Description")
                .and_then(|s| s.strip_prefix('"'))
                .and_then(|s| s.strip_suffix('"'))
                .map(|s| s.replace("\"\"", "\""));
            // Office .cls preambles say MultiUse even for private classes.
            // The VB_* attributes determine whether a class is exposed/creatable.
            if matches!(module.kind, ModuleKind::Class | ModuleKind::Document) {
                attrs.instancing = Some(if !attrs.vb_exposed {
                    sym::Instancing::Private
                } else if !attrs.vb_creatable {
                    sym::Instancing::PublicNotCreatable
                } else if attrs.vb_global_namespace {
                    sym::Instancing::GlobalMultiUse
                } else {
                    sym::Instancing::MultiUse
                });
            }
            modules.push(sym::ModuleUnit {
                module_name: module.name.clone(),
                module_kind: match module.kind {
                    ModuleKind::Standard => sym::ModuleKind::Procedural,
                    ModuleKind::Class => sym::ModuleKind::Class,
                    ModuleKind::Document => sym::ModuleKind::Document,
                    ModuleKind::Form => sym::ModuleKind::Form,
                },
                attributes: attrs,
                source: module.source.clone(),
            });
        }
        let mut references = self
            .references
            .iter()
            .map(Reference::compiler_reference)
            .collect::<Result<Vec<_>>>()?;
        // The VBA library is built into the compiler. The Office host library
        // is intrinsic and absent from dir's explicit references. A workbook
        // identifies Excel even when its modules carry no Excel VB_Base.
        const EXCEL_GUID: &str = "00020813-0000-0000-C000-000000000046";
        let excel = self.excel_host
            || modules.iter().any(|module| {
                module
                    .attributes
                    .host_document_type
                    .as_deref()
                    .is_some_and(|name| name.starts_with("Excel."))
            });
        if excel {
            // The host chooses the Excel version and supplies it before other
            // references, including in files that saved an explicit Excel reference.
            references.retain(|reference| {
                !matches!(reference, sym::ProjectReference::TypeLibrary { guid: Some(guid), .. }
                    if guid.eq_ignore_ascii_case(EXCEL_GUID))
            });
            references.insert(
                0,
                sym::ProjectReference::TypeLibrary {
                    name: "Excel".into(),
                    guid: Some(EXCEL_GUID.into()),
                    version_major: None,
                    version_minor: None,
                    lcid: None,
                    import_lib: None,
                },
            );
        }
        Ok(sym::SymbolProjectManifest {
            project_name: self.properties.name.clone(),
            project_kind: sym::ProjectKind::Host,
            modules,
            references,
            reference_projects: Vec::new(),
            conditional_constants: parse_constants(&self.properties.constants)?,
            conditional_compilation_target: Default::default(),
            codepage: Some(self.properties.codepage),
        })
    }
    pub(crate) fn validate(&self) -> Result<()> {
        let mut names = BTreeSet::new();
        let mut streams = BTreeSet::new();
        for module in &self.modules {
            if !valid_name(&module.name)
                || !valid_name(&module.stream_name)
                || !names.insert(module.name.to_lowercase())
                || !streams.insert(module.stream_name.to_lowercase())
            {
                return Err(invalid("invalid or duplicate module identity"));
            }
            // The dir names the module. Excel opens and runs a module whose Attribute VB_Name
            // is absent, another name, or the same name in other case (dc-711ye, Excel
            // 16.0.20625, 2026-12-08), and a Unicode dir name whose source attribute is its
            // lossy code-page image (corpus 96f97327, ЭтаКнига / "????????"). The reader
            // rewrites such a source line to the dir name (storage.rs vb_name_follows_dir).
        }
        Ok(())
    }
}
pub(crate) fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && !name.chars().any(|c| {
            c.is_control()
                || matches!(
                    c,
                    '/' | '\\' | ':' | '!' | '"' | '<' | '>' | '|' | '?' | '*'
                )
        })
}
fn parse_constants(text: &str) -> Result<BTreeMap<String, i32>> {
    let mut result = BTreeMap::new();
    for item in text.split(':').map(str::trim).filter(|s| !s.is_empty()) {
        let (key, value) = item
            .split_once('=')
            .ok_or_else(|| invalid("conditional constant"))?;
        let value = value.trim();
        let value = if value.eq_ignore_ascii_case("True") {
            -1
        } else if value.eq_ignore_ascii_case("False") {
            0
        } else if let Some(hex) = value
            .strip_prefix("&H")
            .or_else(|| value.strip_prefix("&h"))
        {
            // Up to four hex digits is an Integer literal (`&HFFFF` is -1); more is a Long.
            if hex.len() <= 4 {
                u16::from_str_radix(hex, 16)
                    .map(|n| i32::from(n as i16))
                    .map_err(invalid)?
            } else {
                u32::from_str_radix(hex, 16)
                    .map(|n| n as i32)
                    .map_err(invalid)?
            }
        } else {
            value.parse().map_err(invalid)?
        };
        result.insert(key.trim().into(), value);
    }
    Ok(result)
}
