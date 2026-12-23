//! Read a VBA project container: the project's name and code page, its modules (name, kind,
//! source offset, source length) and each module's source on request (MS-OVBA 2.3 and 2.4).
//! Nothing is compiled or run.

use crate::cfb::{Compound, is_compound};
use crate::compress::{DecompressError, decompress, decompress_source};
use std::fmt;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

/// What a module is, as the `dir` stream and the `PROJECT` stream together say.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ModuleKind {
    /// A procedural (standard) module.
    Standard,
    /// A class module.
    Class,
    /// A document module (`ThisDocument`, `ThisWorkbook`, a sheet).
    Document,
    /// A designer module (a user form).
    Designer,
}

/// One module of a project.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Module {
    /// The module's name.
    pub name: String,
    /// The name of its stream under the `VBA` storage.
    pub stream_name: String,
    /// What kind of module it is.
    pub kind: ModuleKind,
    /// The module is marked read-only.
    pub read_only: bool,
    /// The module is marked private.
    pub private: bool,
    /// Where the compressed source begins in the module stream; what comes before it is the
    /// compiled performance cache.
    pub source_offset: u32,
}

/// Bounds on what a project may expand to. Every decompression is refused past its limit.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// Most bytes the `dir` stream may expand to.
    pub max_dir_bytes: usize,
    /// Most bytes one module's source may expand to.
    pub max_module_bytes: usize,
    /// Most modules a project may have.
    pub max_modules: usize,
    /// Most bytes all the modules' sources together may expand to while their lengths are
    /// measured by [`Project::source_len`]. A module past the budget has no length; its source
    /// can still be asked for.
    pub max_total_bytes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_dir_bytes: 4 * 1024 * 1024,
            max_module_bytes: 4 * 1024 * 1024,
            max_modules: 1024,
            max_total_bytes: 32 * 1024 * 1024,
        }
    }
}

/// Why a project could not be read.
#[derive(Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ReadError {
    /// The bytes are not a compound file.
    NotCompound(String),
    /// The compound file has no VBA project (no `VBA/dir` stream).
    NoProject,
    /// The project is malformed; the text names where.
    Invalid(String),
    /// A limit was exceeded.
    Limit(&'static str),
    /// The project's code page is not one this crate can decode.
    Codepage(u16),
}

impl fmt::Display for ReadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotCompound(why) => write!(f, "not a compound file: {why}"),
            Self::NoProject => f.write_str("the file has no VBA project"),
            Self::Invalid(why) => write!(f, "invalid VBA project: {why}"),
            Self::Limit(what) => write!(f, "VBA project exceeds {what} limit"),
            Self::Codepage(cp) => write!(f, "unsupported project code page {cp}"),
        }
    }
}
impl std::error::Error for ReadError {}

fn invalid(why: impl Into<String>) -> ReadError {
    ReadError::Invalid(why.into())
}

impl From<DecompressError> for ReadError {
    fn from(error: DecompressError) -> Self {
        match error {
            DecompressError::Limit => ReadError::Limit("decompressed bytes"),
            DecompressError::Invalid(what) => invalid(format!("compressed container: {what}")),
        }
    }
}

/// A VBA project read from a compound file's bytes.
pub struct Project<'a> {
    compound: Compound<'a>,
    limits: Limits,
    name: String,
    code_page: u16,
    modules: Vec<Module>,
    references: Vec<String>,
    signed: bool,
    /// Each module's measured source length, filled on first request.
    lengths: Vec<OnceLock<Option<usize>>>,
    budget: AtomicUsize,
}

impl<'a> Project<'a> {
    /// The project's name.
    pub fn name(&self) -> &str {
        &self.name
    }
    /// The code page the project's names and source are stored in.
    pub fn code_page(&self) -> u16 {
        self.code_page
    }
    /// The modules in `dir` order.
    pub fn modules(&self) -> &[Module] {
        &self.modules
    }
    /// The names of the project's references (libraries and other projects).
    pub fn references(&self) -> &[String] {
        &self.references
    }
    /// Whether the compound file carries a VBA digital signature stream. The signature is not
    /// checked.
    pub fn signed(&self) -> bool {
        self.signed
    }

    /// The length of a module's source in bytes in the project's code page, after decompression:
    /// measured on the first request and kept. `None` when the module's stream is missing,
    /// malformed or expands past the limit ([`Project::source`] reports why), or when the
    /// modules measured so far used up [`Limits::max_total_bytes`].
    pub fn source_len(&self, module: &Module) -> Option<usize> {
        let measure = || {
            if self.budget.load(Ordering::Relaxed) == 0 {
                return None;
            }
            let len = self.source_bytes(module).ok().map(|bytes| bytes.len());
            let cost = len.unwrap_or(self.limits.max_module_bytes);
            // `try_update` is the newer name, but this crate's oldest Rust, 1.88, lacks it.
            #[allow(deprecated)]
            let _ = self
                .budget
                .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |b| {
                    Some(b.saturating_sub(cost))
                });
            len
        };
        match self.modules.iter().position(|m| std::ptr::eq(m, module)) {
            Some(index) => *self.lengths[index].get_or_init(measure),
            None => measure(),
        }
    }

    /// A module's source as stored, in the project's code page, with `Attribute` lines and
    /// CR LF line ends as the VBE keeps them.
    pub fn source_bytes(&self, module: &Module) -> Result<Vec<u8>, ReadError> {
        let path = format!("VBA/{}", module.stream_name);
        let stream = self
            .compound
            .read(&path)
            .map_err(|e| invalid(format!("{path}: {}", e.0)))?
            .ok_or_else(|| invalid(format!("module stream {path} is missing")))?;
        let packed = stream
            .get(module.source_offset as usize..)
            .ok_or_else(|| invalid(format!("{path}: source offset past the stream")))?;
        Ok(decompress_source(packed, self.limits.max_module_bytes)?)
    }

    /// A module's source as text, decoded from the project's code page (characters the code
    /// page cannot decode become U+FFFD).
    pub fn source(&self, module: &Module) -> Result<String, ReadError> {
        let bytes = self.source_bytes(module)?;
        decode(&bytes, self.code_page)
    }
}

fn decode(bytes: &[u8], code_page: u16) -> Result<String, ReadError> {
    let encoding = codepage::to_encoding(code_page).ok_or(ReadError::Codepage(code_page))?;
    Ok(encoding.decode_without_bom_handling(bytes).0.into_owned())
}

/// Names in the `dir` and `PROJECT` streams: a code page this crate cannot map (437, 850, 0)
/// reads the bytes as Latin-1, which keeps the ASCII names a project is listed by.
fn decode_lossy(bytes: &[u8], code_page: u16) -> String {
    decode(bytes, code_page).unwrap_or_else(|_| bytes.iter().map(|&b| char::from(b)).collect())
}

fn utf16(bytes: &[u8]) -> String {
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_le_bytes(*pair))
        .collect();
    String::from_utf16_lossy(&units)
}

/// Read the project in `bytes` (a `vbaProject.bin` part, or a compound file with that layout)
/// with the default limits.
pub fn read_project(bytes: &[u8]) -> Result<Project<'_>, ReadError> {
    read_project_with_limits(bytes, Limits::default())
}

/// Read the project in `bytes`, refusing what exceeds `limits`.
pub fn read_project_with_limits(bytes: &[u8], limits: Limits) -> Result<Project<'_>, ReadError> {
    if !is_compound(bytes) {
        return Err(ReadError::NotCompound("the signature is missing".into()));
    }
    let compound = Compound::open(bytes).map_err(|e| ReadError::NotCompound(e.0))?;
    let packed = compound
        .read("VBA/dir")
        .map_err(|e| invalid(format!("VBA/dir: {}", e.0)))?
        .ok_or(ReadError::NoProject)?;
    let dir = decompress(&packed, limits.max_dir_bytes)?;
    let parsed = parse_dir(&dir, limits.max_modules)?;
    let layout = match compound.read("PROJECT") {
        Ok(Some(text)) => parse_project_stream(&decode_lossy(&text, parsed.code_page)),
        _ => Vec::new(),
    };
    let signed = compound.entries().iter().any(|e| {
        e.path
            .trim_start_matches('\u{5}')
            .starts_with("DigitalSignature")
    });
    let mut project = Project {
        compound,
        limits,
        name: parsed.name,
        code_page: parsed.code_page,
        modules: Vec::new(),
        references: parsed.references,
        signed,
        lengths: Vec::new(),
        budget: AtomicUsize::new(limits.max_total_bytes),
    };
    let mut modules = Vec::with_capacity(parsed.modules.len());
    for raw in parsed.modules {
        let kind = match layout
            .iter()
            .find(|(_, name)| name.eq_ignore_ascii_case(&raw.name))
        {
            Some((kind, _)) => *kind,
            None if raw.procedural => ModuleKind::Standard,
            None => ModuleKind::Class,
        };
        let module = Module {
            name: raw.name,
            stream_name: raw.stream_name,
            kind,
            read_only: raw.read_only,
            private: raw.private,
            source_offset: raw.offset,
        };
        modules.push(module);
    }
    project.lengths = modules.iter().map(|_| OnceLock::new()).collect();
    project.modules = modules;
    Ok(project)
}

struct RawModule {
    name: String,
    stream_name: String,
    procedural: bool,
    read_only: bool,
    private: bool,
    offset: u32,
}

struct Dir {
    name: String,
    code_page: u16,
    references: Vec<String>,
    modules: Vec<RawModule>,
}

fn parse_dir(dir: &[u8], max_modules: usize) -> Result<Dir, ReadError> {
    let mut out = Dir {
        name: String::new(),
        code_page: 1252,
        references: Vec::new(),
        modules: Vec::new(),
    };
    let mut current: Option<RawModule> = None;
    let mut unicode_name: Option<String> = None;
    let mut unicode_stream: Option<String> = None;
    let mut at = 0usize;
    let mut in_control = false;
    fn finish(
        current: &mut Option<RawModule>,
        unicode_name: &mut Option<String>,
        unicode_stream: &mut Option<String>,
        out: &mut Dir,
        max_modules: usize,
    ) -> Result<(), ReadError> {
        if let Some(mut module) = current.take() {
            if let Some(name) = unicode_name.take() {
                module.name = name;
            }
            if let Some(name) = unicode_stream.take() {
                module.stream_name = name;
            }
            if out.modules.len() >= max_modules {
                return Err(ReadError::Limit("module count"));
            }
            out.modules.push(module);
        }
        *unicode_name = None;
        *unicode_stream = None;
        Ok(())
    }
    while at + 6 <= dir.len() {
        let id = u16::from_le_bytes([dir[at], dir[at + 1]]);
        let size =
            u32::from_le_bytes([dir[at + 2], dir[at + 3], dir[at + 4], dir[at + 5]]) as usize;
        at += 6;
        let data = dir
            .get(at..at.checked_add(size).ok_or_else(|| invalid("record size"))?)
            .ok_or_else(|| invalid(format!("dir record {id:#04x} runs past the stream")))?;
        at += size;
        let u32_of = |data: &[u8]| -> Result<u32, ReadError> {
            data.try_into()
                .map(u32::from_le_bytes)
                .map_err(|_| invalid(format!("dir record {id:#04x} has the wrong size")))
        };
        match id {
            // PROJECTVERSION: the size field counts the major version only; a minor follows.
            0x09 => {
                if at.checked_add(2).is_none_or(|end| end > dir.len()) {
                    return Err(invalid("the project version record has no minor version"));
                }
                at += 2;
            }
            0x03 => {
                out.code_page = u16::from_le_bytes(
                    data.try_into()
                        .map_err(|_| invalid("code page record has the wrong size"))?,
                );
            }
            0x04 => out.name = decode_lossy(data, out.code_page),
            // A REFERENCECONTROL (0x2F) embeds a second name record (the extended name
            // of the same reference) before its 0x30 record; only the first names it.
            0x2f => in_control = true,
            0x30 => in_control = false,
            0x16 if in_control => {}
            0x16 => out.references.push(decode_lossy(data, out.code_page)),
            // The Unicode form of the name that precedes it.
            0x3e if !in_control && !data.is_empty() => {
                if let Some(last) = out.references.last_mut() {
                    *last = utf16(data);
                }
            }
            0x19 => {
                finish(
                    &mut current,
                    &mut unicode_name,
                    &mut unicode_stream,
                    &mut out,
                    max_modules,
                )?;
                current = Some(RawModule {
                    name: decode_lossy(data, out.code_page),
                    stream_name: String::new(),
                    procedural: false,
                    read_only: false,
                    private: false,
                    offset: 0,
                });
            }
            0x47 if current.is_some() && !data.is_empty() => unicode_name = Some(utf16(data)),
            0x1a if current.is_some() => {
                if let Some(m) = current.as_mut() {
                    m.stream_name = decode_lossy(data, out.code_page);
                }
            }
            0x32 if current.is_some() && !data.is_empty() => unicode_stream = Some(utf16(data)),
            0x31 if current.is_some() => {
                let offset = u32_of(data)?;
                if let Some(m) = current.as_mut() {
                    m.offset = offset;
                }
            }
            0x21 | 0x22 | 0x25 | 0x28 if current.is_some() => {
                if let Some(m) = current.as_mut() {
                    match id {
                        0x21 => m.procedural = true,
                        0x22 => m.procedural = false,
                        0x25 => m.read_only = true,
                        _ => m.private = true,
                    }
                }
            }
            0x2b => finish(
                &mut current,
                &mut unicode_name,
                &mut unicode_stream,
                &mut out,
                max_modules,
            )?,
            0x10 => break,
            _ => {}
        }
    }
    finish(
        &mut current,
        &mut unicode_name,
        &mut unicode_stream,
        &mut out,
        max_modules,
    )?;
    for module in &out.modules {
        if module.stream_name.is_empty() {
            return Err(invalid(format!(
                "module {:?} has no stream name",
                module.name
            )));
        }
    }
    Ok(out)
}

/// The `PROJECT` stream's module lines: `Module=`, `Class=`, `Document=Name/&H...` and
/// `BaseClass=` (a designer).
fn parse_project_stream(text: &str) -> Vec<(ModuleKind, String)> {
    let mut found = Vec::new();
    for line in text.lines() {
        if line.starts_with('[') {
            break; // the host extender and workspace sections follow
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let kind = match key {
            "Module" => ModuleKind::Standard,
            "Class" => ModuleKind::Class,
            "Document" => ModuleKind::Document,
            "BaseClass" => ModuleKind::Designer,
            _ => continue,
        };
        let name = value.split('/').next().unwrap_or(value).trim();
        found.push((kind, name.to_owned()));
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(id: u16, data: &[u8]) -> Vec<u8> {
        let mut out = id.to_le_bytes().to_vec();
        out.extend((data.len() as u32).to_le_bytes());
        out.extend(data);
        out
    }

    #[test]
    fn a_project_version_record_without_its_minor_version_is_refused() {
        let mut dir = record(0x03, &1252u16.to_le_bytes());
        dir.extend(record(0x09, &[1, 0, 0, 0]));
        assert!(parse_dir(&dir, 10).is_err(), "minor version missing");
        let mut dir = record(0x03, &1252u16.to_le_bytes());
        dir.extend(record(0x09, &[1, 0, 0, 0]));
        dir.extend([5, 0]);
        dir.extend(record(0x04, b"P"));
        assert_eq!(parse_dir(&dir, 10).expect("dir").name, "P");
    }

    #[test]
    fn empty_unicode_name_records_keep_the_mbcs_names() {
        // Review row 110: a zero-length 0x47/0x32 record must not blank a valid name.
        let mut dir = record(0x03, &1252u16.to_le_bytes());
        dir.extend(record(0x04, b"P"));
        dir.extend(record(0x19, b"Module1"));
        dir.extend(record(0x47, b""));
        dir.extend(record(0x1a, b"Module1"));
        dir.extend(record(0x32, b""));
        dir.extend(record(0x2b, b""));
        let parsed = parse_dir(&dir, 10).expect("dir");
        assert_eq!(parsed.modules[0].name, "Module1");
        assert_eq!(parsed.modules[0].stream_name, "Module1");
    }

    #[test]
    fn a_control_reference_is_listed_once_and_unicode_names_win() {
        // Review row 109: REFERENCECONTROL embeds a second name record; 0x3E is the
        // Unicode form of the name before it.
        let utf16 =
            |text: &str| -> Vec<u8> { text.encode_utf16().flat_map(u16::to_le_bytes).collect() };
        let mut dir = record(0x03, &1252u16.to_le_bytes());
        dir.extend(record(0x04, b"P"));
        dir.extend(record(0x16, b"stdole"));
        dir.extend(record(0x3e, &utf16("stdole")));
        dir.extend(record(0x16, b"MSForms"));
        dir.extend(record(0x3e, &utf16("MSForms")));
        dir.extend(record(0x2f, b""));
        dir.extend(record(0x16, b"MSForms"));
        dir.extend(record(0x3e, &utf16("MSForms")));
        dir.extend(record(0x30, b""));
        let parsed = parse_dir(&dir, 10).expect("dir");
        assert_eq!(parsed.references, ["stdole", "MSForms"]);
    }
}
