use crate::{Error, ModuleKind, Project, Result, compression, decode, directory, encode, invalid};
use calcvba_ovba::cfb::{CfbError, Compound as ReadCompound, EntryKind};
use calcvba_ovba::cfb_write::Storage;
#[cfg(feature = "files")]
use std::{
    io::{Cursor, Read, Write},
    path::Path,
};

#[derive(Debug, Clone, Copy)]
pub struct ReadLimits {
    pub workbook_bytes: usize,
    pub project_bytes: usize,
    pub directory_bytes: usize,
    pub modules: usize,
    pub module_bytes: usize,
    pub total_source_bytes: usize,
}
impl Default for ReadLimits {
    fn default() -> Self {
        Self {
            workbook_bytes: 256 * 1024 * 1024,
            project_bytes: 16 * 1024 * 1024,
            directory_bytes: 2 * 1024 * 1024,
            modules: 1024,
            module_bytes: 4 * 1024 * 1024,
            total_source_bytes: 16 * 1024 * 1024,
        }
    }
}

#[cfg(feature = "files")]
#[derive(Debug, Clone)]
enum Container {
    Zip { original: Vec<u8>, part: String },
    Compound { original: Vec<u8>, root: String },
    Project,
}

#[cfg(feature = "files")]
/// A workbook together with its standalone VBA project. Loading never executes VBA.
#[derive(Debug, Clone)]
pub struct OfficeFile {
    pub project: Project,
    container: Container,
    documents: std::collections::BTreeMap<String, String>,
}
#[cfg(feature = "files")]
fn documents(project: &Project) -> std::collections::BTreeMap<String, String> {
    project
        .modules
        .iter()
        .filter(|m| m.kind == ModuleKind::Document)
        .map(|m| {
            (
                m.name.to_lowercase(),
                m.attribute("VB_Base").unwrap_or("").to_lowercase(),
            )
        })
        .collect()
}
#[cfg(feature = "files")]
impl OfficeFile {
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let limits = ReadLimits::default();
        if std::fs::metadata(path)?.len() > limits.workbook_bytes as u64 {
            return Err(Error::Limit("workbook bytes"));
        }
        Self::read(&std::fs::read(path)?, &limits)
    }
    pub fn read(bytes: &[u8], limits: &ReadLimits) -> Result<Self> {
        if bytes.len() > limits.workbook_bytes {
            return Err(Error::Limit("workbook bytes"));
        }
        if bytes.starts_with(b"PK") {
            let mut zip = zip::ZipArchive::new(Cursor::new(bytes))?;
            let root_rels = zip_bytes(&mut zip, "_rels/.rels", limits.directory_bytes)?;
            let workbook =
                relationship(&root_rels, "officeDocument", "")?.ok_or(Error::NoProject)?;
            let parent = workbook.rsplit_once('/').map_or("", |(p, _)| p);
            let name = workbook.rsplit('/').next().unwrap();
            let rels_name = if parent.is_empty() {
                format!("_rels/{name}.rels")
            } else {
                format!("{parent}/_rels/{name}.rels")
            };
            let rels = zip_bytes(&mut zip, &rels_name, limits.directory_bytes)?;
            let part = relationship(&rels, "vbaProject", parent)?.ok_or(Error::NoProject)?;
            let mut project = Project::read_bin_with_limits(
                &zip_bytes(&mut zip, &part, limits.project_bytes)?,
                limits,
            )?;
            project.excel_host = excel_workbook_part(&mut zip, &workbook, limits.directory_bytes);
            let documents = documents(&project);
            Ok(Self {
                project,
                container: Container::Zip {
                    original: bytes.to_vec(),
                    part,
                },
                documents,
            })
        } else {
            let cfb = ReadCompound::open(bytes)?;
            if cfb.find("EncryptedPackage").is_some() {
                return Err(Error::Unsupported("encrypted workbook".into()));
            }
            let root = project_root(&cfb)?;
            let bin = if root == "/" {
                bytes.to_vec()
            } else {
                extract_project(&cfb, &root, limits.project_bytes)?
            };
            let mut project = Project::read_bin_with_limits(&bin, limits)?;
            project.excel_host = cfb.find("Workbook").is_some();
            let container = if root == "/" {
                Container::Project
            } else {
                Container::Compound {
                    original: bytes.to_vec(),
                    root,
                }
            };
            let documents = documents(&project);
            Ok(Self {
                project,
                container,
                documents,
            })
        }
    }
    pub fn to_bytes(&self) -> Result<Vec<u8>> {
        if documents(&self.project) != self.documents {
            return Err(Error::Unsupported(
                "document module identity changed; update the host workbook documents explicitly"
                    .into(),
            ));
        }
        let bin = self.project.to_bin()?;
        match &self.container {
            Container::Project => Ok(bin),
            Container::Zip { original, part } => {
                let mut input = zip::ZipArchive::new(Cursor::new(original))?;
                // Changing a signed macro project invalidates its signature.
                // Refuse until the signature relationship can be removed correctly.
                if input.file_names().any(|n| {
                    let name = n.to_ascii_lowercase();
                    name.contains("vbaprojectsignature") || name.starts_with("_xmlsignatures/")
                }) {
                    return Err(Error::Unsupported("signed VBA project write-back".into()));
                }
                let mut out = zip::ZipWriter::new(Cursor::new(Vec::new()));
                out.set_raw_comment(input.comment().to_vec().into_boxed_slice());
                for index in 0..input.len() {
                    let file = input.by_index(index)?;
                    if file.name() == part {
                        let options = zip::write::SimpleFileOptions::default()
                            .compression_method(file.compression());
                        out.start_file(part, options)?;
                        out.write_all(&bin)?;
                    } else {
                        out.raw_copy_file(file)?;
                    }
                }
                Ok(out.finish()?.into_inner())
            }
            Container::Compound { original, root } => {
                let original = ReadCompound::open(original)?;
                // A binary workbook can carry a signature beside the project storage.
                if has_signature(&original) {
                    return Err(Error::Unsupported(
                        "signed compound VBA project write-back".into(),
                    ));
                }
                let mut out = edit_storage(&original, "/")?;
                let source = ReadCompound::open(&bin)?;
                out.set_storage(root, edit_storage(&source, "/")?)?;
                Ok(out.into_bytes()?)
            }
        }
    }
    /// Write only after the entire replacement has been validated and encoded.
    /// `create_new` prevents accidental replacement of the input workbook.
    pub fn save_as(&self, path: impl AsRef<Path>) -> Result<()> {
        let bytes = self.to_bytes()?;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        Ok(())
    }
}

#[cfg(feature = "files")]
fn zip_bytes<R: Read + std::io::Seek>(
    zip: &mut zip::ZipArchive<R>,
    name: &str,
    limit: usize,
) -> Result<Vec<u8>> {
    let file = zip.by_name(name)?;
    if file.size() > limit as u64 {
        return Err(Error::Limit("package part bytes"));
    }
    let mut bytes = Vec::new();
    file.take(limit.saturating_add(1) as u64)
        .read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(Error::Limit("package part bytes"));
    }
    Ok(bytes)
}
#[cfg(feature = "files")]
fn excel_workbook_part<R: Read + std::io::Seek>(
    zip: &mut zip::ZipArchive<R>,
    part: &str,
    limit: usize,
) -> bool {
    use quick_xml::events::Event;

    let standard_path = matches!(part, "xl/workbook.xml" | "xl/workbook.bin");
    let Ok(types) = zip_bytes(zip, "[Content_Types].xml", limit) else {
        return standard_path;
    };
    let mut reader = quick_xml::Reader::from_reader(types.as_slice());
    while let Ok(event) = reader.read_event() {
        let item = match event {
            Event::Empty(item) | Event::Start(item)
                if item.local_name().as_ref() == b"Override" =>
            {
                item
            }
            Event::Eof => break,
            _ => continue,
        };
        let (mut workbook, mut excel) = (false, false);
        for attr in item.attributes().flatten() {
            let Ok(value) = attr.unescape_value() else {
                continue;
            };
            match attr.key.as_ref() {
                b"PartName" => workbook = value.trim_start_matches('/') == part,
                b"ContentType" => {
                    let value = value.to_ascii_lowercase();
                    excel = value.starts_with("application/vnd.ms-excel.")
                        || value.starts_with(
                            "application/vnd.openxmlformats-officedocument.spreadsheetml.",
                        );
                }
                _ => {}
            }
        }
        if workbook {
            return excel;
        }
    }
    standard_path
}

#[cfg(feature = "files")]
fn relationship(bytes: &[u8], suffix: &str, parent: &str) -> Result<Option<String>> {
    let mut reader = quick_xml::Reader::from_reader(bytes);
    let mut result = None;
    loop {
        match reader.read_event().map_err(invalid)? {
            quick_xml::events::Event::Empty(e) | quick_xml::events::Event::Start(e)
                if e.local_name().as_ref() == b"Relationship" =>
            {
                let mut ty = String::new();
                let mut target = String::new();
                let mut external = false;
                for attr in e.attributes() {
                    let attr = attr.map_err(invalid)?;
                    let value = attr.unescape_value().map_err(invalid)?.into_owned();
                    match attr.key.as_ref() {
                        b"Type" => ty = value,
                        b"Target" => target = value,
                        b"TargetMode" => external = value != "Internal",
                        _ => {}
                    }
                }
                if ty.rsplit('/').next() == Some(suffix) {
                    if result.is_some() || external || target.contains(['\\', '?', '#', '%', ':']) {
                        return Err(invalid("ambiguous or external package relationship"));
                    }
                    let path = if target.starts_with('/') {
                        target
                    } else {
                        format!("{parent}/{target}")
                    };
                    let mut segments = Vec::new();
                    for segment in path.split('/') {
                        match segment {
                            "" | "." => {}
                            ".." => {
                                if segments.pop().is_none() {
                                    return Err(invalid("package target escapes root"));
                                }
                            }
                            s => segments.push(s),
                        }
                    }
                    result = Some(segments.join("/"));
                }
            }
            quick_xml::events::Event::Eof => break,
            _ => {}
        }
    }
    Ok(result)
}

fn project_root(cfb: &ReadCompound<'_>) -> Result<String> {
    let mut roots = cfb.entries().iter().filter_map(|entry| {
        if entry.kind != EntryKind::Stream {
            return None;
        }
        let (storage, stream) = entry.path.rsplit_once('/')?;
        let (root, vba) = storage.rsplit_once('/').unwrap_or(("", storage));
        (vba.eq_ignore_ascii_case("VBA") && stream.eq_ignore_ascii_case("dir")).then_some(root)
    });
    let root = roots.next().ok_or(Error::NoProject)?;
    if roots.next().is_some() {
        return Err(invalid("multiple VBA project storages"));
    }
    Ok(format!("/{root}"))
}

impl From<CfbError> for Error {
    fn from(error: CfbError) -> Self {
        std::io::Error::new(std::io::ErrorKind::InvalidData, error).into()
    }
}

fn edit_storage(cfb: &ReadCompound<'_>, path: &str) -> Result<Storage> {
    Ok(cfb.edit_storage(path)?.ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("missing storage {path}"),
        )
    })?)
}

fn has_signature(cfb: &ReadCompound<'_>) -> bool {
    cfb.entries().iter().any(|entry| {
        entry
            .path
            .rsplit('/')
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase()
            .contains("digitalsignature")
    })
}

fn read_stream(cfb: &ReadCompound<'_>, path: &str, limit: usize) -> Result<Vec<u8>> {
    let entry = cfb.find(path.trim_start_matches('/')).ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("missing stream {path}"),
        )
    })?;
    if entry.size > limit as u64 {
        return Err(Error::Limit("project stream bytes"));
    }
    let bytes = cfb.read_entry(entry)?;
    if bytes.len() as u64 != entry.size {
        return Err(std::io::Error::new(
            std::io::ErrorKind::UnexpectedEof,
            format!("short stream {path}"),
        )
        .into());
    }
    Ok(bytes)
}

#[cfg(feature = "files")]
fn extract_project(cfb: &ReadCompound<'_>, root: &str, limit: usize) -> Result<Vec<u8>> {
    check_storage_size(cfb, root, limit)?;
    cfb.extract_storage(root.trim_start_matches('/'))?
        .ok_or(Error::NoProject)
}

fn check_storage_size(cfb: &ReadCompound<'_>, root: &str, limit: usize) -> Result<()> {
    let root = root.trim_matches('/');
    let prefix = if root.is_empty() {
        String::new()
    } else {
        format!("{}/", root.to_ascii_uppercase())
    };
    let stream_bytes = cfb
        .entries()
        .iter()
        .filter(|entry| {
            entry.kind == EntryKind::Stream && entry.path.to_ascii_uppercase().starts_with(&prefix)
        })
        .try_fold(0u64, |total, entry| total.checked_add(entry.size));
    if stream_bytes.is_none_or(|total| total > limit as u64) {
        return Err(Error::Limit("project bytes"));
    }
    Ok(())
}

/// Whether the PROJECT name `text` (decoded in `cp`) is `unicode` written in another Windows
/// ANSI code page, as a project saved on a machine whose code page differed from the declared one.
fn other_code_page(text: &str, unicode: &str, cp: u16) -> bool {
    if text.is_ascii() || unicode.is_ascii() {
        return false;
    }
    let Ok(bytes) = encode(text, cp) else {
        return false;
    };
    [
        874u16, 932, 936, 949, 950, 1250, 1251, 1252, 1253, 1254, 1255, 1256, 1257, 1258,
    ]
    .into_iter()
    .filter(|other| *other != cp)
    .any(|other| decode(&bytes, other).is_ok_and(|name| name == unicode))
}
/// Every line break becomes CRLF. CRLF, LF CR (Mac-era PROJECT streams), a lone CR (Mac-era
/// module source) and a lone LF each count as one break.
fn crlf_lines(text: String) -> String {
    if !text.contains(['\r', '\n']) {
        return text;
    }
    let mut out = String::with_capacity(text.len() + text.len() / 32);
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' | '\n' => {
                let pair = if c == '\r' { '\n' } else { '\r' };
                if chars.peek() == Some(&pair) {
                    chars.next();
                }
                out.push_str("\r\n");
            }
            c => out.push(c),
        }
    }
    out
}

/// The dir names the module. Excel opens and runs a module whose `Attribute VB_Name` is another
/// name, the same name in other case, or the lossy code-page image of a Unicode dir name (corpus
/// 96f97327: ЭтаКнига / "????????"), and the module keeps its dir name (dc-711ye, dc-0l66f,
/// Excel 16.0.20625, 2026-12-08). The source line is rewritten to the dir name so the compiler,
/// which names a module from its source attribute, agrees with the dir. An absent line stays
/// absent. `source` has CRLF breaks.
fn vb_name_follows_dir(source: String, name: &str) -> String {
    let mut start = 0;
    for line in source.split_inclusive("\r\n") {
        let text = line.trim_end_matches("\r\n");
        let trimmed = text.trim_start();
        if !trimmed
            .get(..9)
            .is_some_and(|p| p.eq_ignore_ascii_case("attribute"))
        {
            // The VB_Name line belongs to the attribute header at the top of the module.
            break;
        }
        let rest = trimmed[9..].trim_start();
        if let Some(value) = rest
            .get(..7)
            .filter(|key| key.eq_ignore_ascii_case("vb_name"))
            .and_then(|_| rest[7..].trim_start().strip_prefix('='))
        {
            if value.trim().trim_matches('"') == name {
                return source;
            }
            let end = start + text.len();
            let mut out = String::with_capacity(source.len() + name.len());
            out.push_str(&source[..start]);
            out.push_str(&format!("Attribute VB_Name = \"{name}\""));
            out.push_str(&source[end..]);
            return out;
        }
        start += line.len();
    }
    source
}

pub(crate) enum ReadPurpose {
    Source,
    Execution,
}

pub(crate) fn read_project(
    bytes: &[u8],
    limits: &ReadLimits,
    purpose: ReadPurpose,
) -> Result<Project> {
    if bytes.len() > limits.project_bytes {
        return Err(Error::Limit("project bytes"));
    }
    let cfb = ReadCompound::open(bytes)?;
    let root = project_root(&cfb)?;
    let project_path = root.trim_end_matches('/');
    let vba = format!("{project_path}/VBA");
    let dir = compression::decompress(
        &read_stream(&cfb, &format!("{vba}/dir"), limits.project_bytes)?,
        limits.directory_bytes,
    )?;
    let directory::ParsedDirectory {
        properties,
        references,
        mut modules,
        ansi_names,
    } = directory::read(&dir, limits.modules)?;
    // Mac-era PROJECT streams separate lines with LF CR (dc-ienkc).
    let project_stream = crlf_lines(decode(
        &read_stream(
            &cfb,
            &format!("{project_path}/PROJECT"),
            limits.project_bytes,
        )?,
        properties.codepage,
    )?);
    match check_protection(&project_stream) {
        Err(Error::Locked) if matches!(purpose, ReadPurpose::Execution) => {}
        result => result?,
    }
    let classes = declared_classes(&project_stream)?;
    // The dir's HelpFile is the project's (directory::read takes it as Excel does). Excel opens a
    // project whose PROJECT HelpFile line disagrees with the dir and reports the dir's path
    // (dc-711ye, Excel 16.0.20625, 2026-12-08), so PROJECT's line is not compared.
    let mut total = 0usize;
    for (module, ansi_name) in modules.iter_mut().zip(&ansi_names) {
        if !crate::valid_name(&module.stream_name) {
            return Err(invalid("module stream name"));
        }
        let bytes = read_stream(
            &cfb,
            &format!("{vba}/{}", module.stream_name),
            limits.project_bytes,
        )?;
        let source = bytes
            .get(module.text_offset as usize..)
            .ok_or_else(|| invalid("module text offset"))?;
        let source = compression::decompress_source(source, limits.module_bytes)?;
        total = total
            .checked_add(source.len())
            .filter(|n| *n <= limits.total_source_bytes)
            .ok_or(Error::Limit("total source bytes"))?;
        // Mac Excel saved module source with CR alone between lines; Excel on Windows opens and
        // runs such projects (dc-711ye, 2026-12-08: nine corpus .xls with code page 10000 or 932).
        module.source = vb_name_follows_dir(
            crlf_lines(decode(&source, properties.codepage)?),
            &module.name,
        );
        for line in project_header_lines(&project_stream) {
            if let Some(value) = line.strip_prefix("Document=") {
                let (name, version) = value
                    .split_once('/')
                    .ok_or_else(|| invalid("PROJECT document"))?;
                // PROJECT names a module in MBCS: the dir's MBCS name read the same way, or the
                // dir's Unicode name in another Windows code page (corpus 96f97327 declares 1252,
                // its dir MBCS names are ????????, PROJECT holds ЭтаКнига in CP-1251; dc-ienkc).
                if name.eq_ignore_ascii_case(&module.name)
                    || name.eq_ignore_ascii_case(ansi_name)
                    || other_code_page(name, &module.name, properties.codepage)
                {
                    module.kind = ModuleKind::Document;
                    module.document_version = Some(version.into());
                }
            } else if let Some(value) = line.strip_prefix("BaseClass=")
                && (value.to_lowercase() == module.name.to_lowercase()
                    || value.eq_ignore_ascii_case(ansi_name)
                    || other_code_page(value, &module.name, properties.codepage))
            {
                module.kind = ModuleKind::Form;
            }
        }
    }
    // A PROJECT Class= line names a class module of the directory: never a procedural module,
    // never a module the directory lacks.
    for class in &classes {
        match modules.iter().find(|m| m.name.to_lowercase() == *class) {
            None => return Err(invalid("PROJECT class is absent from the module directory")),
            Some(module) if module.kind == ModuleKind::Standard => {
                return Err(invalid("PROJECT class conflicts with the module directory"));
            }
            Some(_) => {}
        }
    }
    let project = Project {
        properties,
        references,
        modules,
        project_stream,
        root,
        original: bytes.to_vec(),
        excel_host: false,
    };
    project.validate()?;
    Ok(project)
}

/// The module names PROJECT declares as classes (lower case), after checking that no module is
/// declared twice by any of its Module=, Class=, Document= and BaseClass= lines.
/// The lines of the PROJECT stream before its first `[section]` header. The `[Workspace]` and
/// `[Host Extender Info]` sections hold `Name=26, 26, ...` window lines keyed by module names, so
/// a module called `Document` or `CMG` must not be mistaken for the PROJECT keys of those names.
fn project_header_lines(project_stream: &str) -> impl Iterator<Item = &str> {
    project_stream
        .lines()
        .take_while(|line| !line.starts_with('['))
}

fn declared_classes(project_stream: &str) -> Result<std::collections::BTreeSet<String>> {
    let mut names = std::collections::BTreeSet::new();
    let mut classes = std::collections::BTreeSet::new();
    for line in project_stream.lines() {
        if line.starts_with('[') {
            break;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let name = match key {
            "Module" | "Class" | "BaseClass" => value,
            "Document" => value.split('/').next().unwrap_or_default(),
            _ => continue,
        }
        .to_lowercase();
        if name.is_empty() || !names.insert(name.clone()) {
            return Err(invalid("ambiguous PROJECT module identity"));
        }
        if key == "Class" {
            classes.insert(name);
        }
    }
    Ok(classes)
}

pub(crate) fn write_project(project: &Project) -> Result<Vec<u8>> {
    project.validate()?;
    check_protection(&project.project_stream)?;
    let cp = project.properties.codepage;
    let mut modules = project.modules.clone();
    for module in &mut modules {
        if let Some(description) = module
            .attribute("VB_Description")
            .and_then(|s| s.strip_prefix('"'))
            .and_then(|s| s.strip_suffix('"'))
        {
            module.description = description.replace("\"\"", "\"");
        }
        if let Some(help) = module.attribute("VB_HelpID") {
            module.help_context = help.parse().map_err(invalid)?;
        }
    }
    // Encode every replacement before touching the compound file.
    let sources = project
        .modules
        .iter()
        .map(|m| compression::compress(&encode(&m.source, cp)?))
        .collect::<Result<Vec<_>>>()?;
    let dir = compression::compress(&directory::write(
        &project.properties,
        &project.references,
        &modules,
    )?)?;
    let original = ReadCompound::open(&project.original)?;
    if has_signature(&original) {
        return Err(Error::Unsupported(
            "signed compound VBA project write-back".into(),
        ));
    }
    let mut cfb = edit_storage(&original, "/")?;
    let root = project.root.trim_end_matches('/');
    let vba = format!("{root}/VBA");
    let prefix = format!("{}/", vba.trim_start_matches('/').to_ascii_uppercase());
    for entry in original.entries().iter().filter(|entry| {
        entry.kind == EntryKind::Stream && entry.path.to_ascii_uppercase().starts_with(&prefix)
    }) {
        let name = entry.path.rsplit('/').next().unwrap_or_default();
        if name != "dir"
            && name != "_VBA_PROJECT"
            && !project
                .modules
                .iter()
                .any(|m| m.stream_name.eq_ignore_ascii_case(name))
        {
            cfb.remove_stream(&entry.path)?;
        }
    }
    // MS-OVBA 2.3.4.1: preserve the reserved flags and invalidate the cache version.
    let cache_path = format!("{vba}/_VBA_PROJECT");
    let mut header = [0xcc, 0x61, 0xff, 0xff, 0, 0, 0];
    if let Some(cache) = original.read(cache_path.trim_start_matches('/'))? {
        header.copy_from_slice(cache.get(..7).ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "short _VBA_PROJECT header",
            )
        })?);
    }
    header[..4].copy_from_slice(&[0xcc, 0x61, 0xff, 0xff]);
    cfb.set_stream(&cache_path, header.to_vec())?;
    cfb.set_stream(&format!("{vba}/dir"), dir)?;
    for (module, source) in project.modules.iter().zip(sources) {
        cfb.set_stream(&format!("{vba}/{}", module.stream_name), source)?;
    }
    cfb.set_stream(
        &format!("{root}/PROJECT"),
        encode(&updated_project_stream(project), cp)?,
    )?;
    let mut names = Vec::new();
    for module in &project.modules {
        names.extend_from_slice(&encode(&module.name, cp)?);
        names.push(0);
        names.extend(module.name.encode_utf16().flat_map(u16::to_le_bytes));
        names.extend_from_slice(&[0, 0]);
    }
    names.extend_from_slice(&[0, 0]);
    cfb.set_stream(&format!("{root}/PROJECTwm"), names)?;
    Ok(cfb.into_bytes()?)
}
fn updated_project_stream(project: &Project) -> String {
    let mut lines = Vec::new();
    let original = project.project_stream.lines().collect::<Vec<_>>();
    let section = original
        .iter()
        .position(|line| line.starts_with('['))
        .unwrap_or(original.len());
    lines.push(
        original[..section]
            .iter()
            .find(|line| line.starts_with("ID="))
            .copied()
            .unwrap_or("ID=\"{00000000-0000-0000-0000-000000000000}\"")
            .into(),
    );
    lines.extend(
        original[..section]
            .iter()
            .filter(|line| line.starts_with("Package="))
            .map(|line| (*line).to_owned()),
    );
    for module in &project.modules {
        lines.push(match module.kind {
            ModuleKind::Standard => format!("Module={}", module.name),
            ModuleKind::Class => format!("Class={}", module.name),
            ModuleKind::Document => format!(
                "Document={}/{}",
                module.name,
                module.document_version.as_deref().unwrap_or("&H00000000")
            ),
            ModuleKind::Form => format!("BaseClass={}", module.name),
        });
    }
    if !project.properties.help_file.is_empty() {
        lines.push(format!(
            "HelpFile=\"{}\"",
            project.properties.help_file.replace('"', "\"\"")
        ));
    }
    lines.extend(
        original[..section]
            .iter()
            .filter(|line| line.starts_with("ExeName32="))
            .map(|line| (*line).to_owned()),
    );
    lines.push(format!("Name=\"{}\"", project.properties.name));
    lines.push(format!(
        "HelpContextID=\"{}\"",
        project.properties.help_context
    ));
    if !project.properties.description.is_empty() {
        lines.push(format!(
            "Description=\"{}\"",
            project.properties.description
        ));
    }
    for line in &original[..section] {
        if [
            "ID=",
            "Module=",
            "Class=",
            "Document=",
            "BaseClass=",
            "Package=",
            "ExeName32=",
            "Name=",
            "Description=",
            "HelpContextID=",
            "HelpFile=",
        ]
        .iter()
        .any(|prefix| line.starts_with(prefix))
        {
            continue;
        }
        lines.push((*line).into());
    }
    // The [Workspace] section has a window line per module; a removed module's goes too.
    let mut workspace = false;
    for line in &original[section..] {
        if line.starts_with('[') {
            workspace = line.eq_ignore_ascii_case("[Workspace]");
        } else if workspace
            && let Some((name, _)) = line.split_once('=')
            && !project
                .modules
                .iter()
                .any(|module| module.name.eq_ignore_ascii_case(name))
        {
            continue;
        }
        lines.push((*line).to_owned());
    }
    lines.join("\r\n") + "\r\n"
}

pub(crate) fn check_protection(project: &str) -> Result<()> {
    for line in project_header_lines(project) {
        if let Some(value) = line.strip_prefix("CMG=") {
            // Some saved projects have an opaque or empty protection record. Treat
            // an unrecognized state as locked, so the execution reader can load it
            // and the source and write-back paths still refuse it.
            let state = decrypt(value.trim_matches('"'));
            if !matches!(state.as_deref(), Ok([flags, _, _, _]) if flags & 7 == 0) {
                return Err(Error::Locked);
            }
        }
    }
    Ok(())
}

pub(crate) fn export_form(project: &Project, module: &crate::Module) -> Result<(String, Vec<u8>)> {
    let source = ReadCompound::open(&project.original)?;
    let root = format!("{}/{}", project.root.trim_end_matches('/'), module.name);
    let frame = decode(
        &read_stream(
            &source,
            &format!("{root}/\u{3}VBFrame"),
            ReadLimits::default().module_bytes,
        )?,
        project.properties.codepage,
    )?;
    check_storage_size(&source, &root, ReadLimits::default().project_bytes)?;
    let mut form = edit_storage(&source, &root)?;
    form.remove_stream("/\u{3}VBFrame")?;
    // CLSID for a standalone MSForms UserForm resource.
    form.set_root_clsid([
        0xf0, 0x69, 0x2a, 0xc6, 0xdc, 0x16, 0xce, 0x11, 0x9e, 0x98, 0x00, 0xaa, 0x00, 0x57, 0x4a,
        0x4f,
    ]);
    let storage = form.into_bytes()?;
    let dimension = |key: &str| {
        frame
            .lines()
            .find_map(|line| {
                let (name, value) = line.trim().split_once('=')?;
                (name.trim() == key)
                    .then(|| value.trim().parse::<i32>().ok())
                    .flatten()
            })
            .unwrap_or(0)
    };
    let mut frx = b"LB\x08\0".to_vec();
    frx.extend_from_slice(&(storage.len() as u32).to_le_bytes());
    frx.extend_from_slice(&[0; 8]);
    // The window with its borders and title, in twips, as Excel writes it.
    frx.extend_from_slice(&(dimension("ClientWidth") + 240).to_le_bytes());
    frx.extend_from_slice(&(dimension("ClientHeight") + 585).to_le_bytes());
    frx.extend_from_slice(&storage);
    let mut header = Vec::new();
    for line in frame.lines() {
        if line.trim().starts_with("TypeInfoVer") {
            continue;
        }
        if line.trim().eq_ignore_ascii_case("End") {
            header.push(format!(
                "   OleObjectBlob   =   \"{}.frx\":0000",
                module.name
            ));
        }
        header.push(line.into());
    }
    Ok((header.join("\r\n") + "\r\n" + &module.source, frx))
}

pub(crate) fn import_form(
    out: &mut Storage,
    name: &str,
    frm: &str,
    frx: &[u8],
    cp: u16,
) -> Result<()> {
    if frx.len() < 24
        || &frx[..4] != b"LB\x08\0"
        || u32::from_le_bytes(frx[4..8].try_into().unwrap()) as usize != frx.len() - 24
    {
        return Err(invalid("VBE form resource header"));
    }
    let source = ReadCompound::open(&frx[24..])?;
    check_storage_size(&source, "/", ReadLimits::default().project_bytes)?;
    let mut form = edit_storage(&source, "/")?;
    form.set_root_clsid([0; 16]);
    let mut frame = Vec::new();
    let mut blobs = 0;
    for line in frm.lines() {
        if line.trim_start().starts_with("Attribute ") {
            break;
        }
        if line.trim_start().starts_with("OleObjectBlob") {
            if !line.trim_end().ends_with(":0000") {
                return Err(Error::Unsupported("nonzero form resource offset".into()));
            }
            blobs += 1;
            continue;
        }
        frame.push(line);
    }
    if blobs != 1 {
        return Err(invalid("form must name one OleObjectBlob at offset 0000"));
    }
    form.set_stream("/\u{3}VBFrame", encode(&(frame.join("\r\n") + "\r\n"), cp)?)?;
    out.set_storage(name, form)?;
    Ok(())
}

/// The storage of a form's design in `project`.
fn design_path(project: &Project, name: &str) -> String {
    format!("{}/{name}", project.root.trim_end_matches('/'))
}

/// Give the form `name` the design of a `.frm` and `.frx` pair, in place of the one it has.
pub(crate) fn put_design(project: &mut Project, name: &str, frm: &str, frx: &[u8]) -> Result<()> {
    let mut whole = edit_storage(&ReadCompound::open(&project.original)?, "/")?;
    let path = design_path(project, name);
    whole.remove_storage(&path)?;
    import_form(&mut whole, &path, frm, frx, project.properties.codepage)?;
    project.original = whole.into_bytes()?;
    Ok(())
}

/// Take away the design of the form `name`.
pub(crate) fn remove_design(project: &mut Project, name: &str) -> Result<()> {
    let mut whole = edit_storage(&ReadCompound::open(&project.original)?, "/")?;
    if whole.remove_storage(&design_path(project, name))? {
        project.original = whole.into_bytes()?;
    }
    Ok(())
}

/// The design of the form `from` becomes that of a form `to`, whose name it also holds.
pub(crate) fn rename_design(project: &mut Project, from: &str, to: &str) -> Result<()> {
    let source = ReadCompound::open(&project.original)?;
    let (old, new) = (design_path(project, from), design_path(project, to));
    let mut design = edit_storage(&source, &old)?;
    let cp = project.properties.codepage;
    let frame = decode(
        &read_stream(
            &source,
            &format!("{old}/\u{3}VBFrame"),
            ReadLimits::default().module_bytes,
        )?,
        cp,
    )?;
    let mut lines: Vec<String> = frame.lines().map(str::to_owned).collect();
    if let Some(begin) = lines
        .iter_mut()
        .find(|line| line.trim_start().starts_with("Begin "))
        && let Some(end) = begin.find('}')
    {
        begin.truncate(end + 1);
        begin.push_str(&format!(" {to} "));
    }
    design.set_stream("/\u{3}VBFrame", encode(&(lines.join("\r\n") + "\r\n"), cp)?)?;
    let mut whole = edit_storage(&source, "/")?;
    whole.remove_storage(&old)?;
    whole.set_storage(&new, design)?;
    project.original = whole.into_bytes()?;
    Ok(())
}
fn decrypt(hex: &str) -> Result<Vec<u8>> {
    if !hex.len().is_multiple_of(2) {
        return Err(invalid("project protection encoding"));
    }
    let bytes = hex
        .as_bytes()
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| {
            let s = std::str::from_utf8(c).map_err(invalid)?;
            u8::from_str_radix(s, 16).map_err(invalid)
        })
        .collect::<Result<Vec<_>>>()?;
    if bytes.len() < 8 {
        return Err(invalid("project protection header"));
    }
    let seed = bytes[0];
    let version = bytes[1] ^ seed;
    if version != 2 {
        return Err(invalid("project protection version"));
    }
    let key = bytes[2] ^ seed;
    let mut enc1 = bytes[2];
    let mut enc2 = bytes[1];
    let mut previous = key;
    let ignored = ((seed & 6) >> 1) as usize;
    let mut decoded = Vec::new();
    for byte in bytes.into_iter().skip(3) {
        let plain = byte ^ enc2.wrapping_add(previous);
        enc2 = enc1;
        enc1 = byte;
        previous = plain;
        decoded.push(plain);
    }
    let data = decoded
        .get(ignored..)
        .ok_or_else(|| invalid("project protection ignored bytes"))?;
    let length = data
        .get(..4)
        .ok_or_else(|| invalid("project protection length"))?;
    let length = u32::from_le_bytes(length.try_into().unwrap()) as usize;
    if length.checked_add(4) != Some(data.len()) {
        return Err(invalid("project protection payload length"));
    }
    Ok(data[4..].to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn workspace_lines_named_cmg_or_document_are_not_project_keys() {
        let stream = "ID=\"{x}\"\r\nModule=CMG\r\nModule=Document\r\nName=\"P\"\r\n[Workspace]\r\nCMG=26, 26, 26, 26, C\r\nDocument=26, 26, 26, 26, C\r\n";
        check_protection(stream).unwrap();
        assert_eq!(
            project_header_lines(stream)
                .filter(|l| l.starts_with("Document="))
                .count(),
            0
        );
    }

    #[test]
    fn published_unlocked_protection_example() {
        assert_eq!(
            decrypt("0705D8E3D8EDDBF1DBF1DBF1DBF1").unwrap(),
            [0, 0, 0, 0]
        );
        check_protection("CMG=\"0705D8E3D8EDDBF1DBF1DBF1DBF1\"\r\n").unwrap();
    }
}
