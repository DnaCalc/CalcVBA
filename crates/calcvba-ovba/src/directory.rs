//! Strict decoding and encoding of the MS-OVBA project directory records.

use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
    Invalid(String),
    Limit(&'static str),
    Codepage(u16),
    Encoding(u16),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(message) => write!(f, "invalid VBA directory: {message}"),
            Self::Limit(what) => write!(f, "VBA directory exceeds {what} limit"),
            Self::Codepage(cp) => write!(f, "unsupported project codepage {cp}"),
            Self::Encoding(cp) => {
                write!(
                    f,
                    "text cannot be represented exactly in project codepage {cp}"
                )
            }
        }
    }
}

impl std::error::Error for Error {}

type Result<T> = std::result::Result<T, Error>;

fn invalid(message: impl fmt::Display) -> Error {
    Error::Invalid(message.to_string())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Module {
    pub name: String,
    /// The MBCS MODULENAME as read in the project's code page. PROJECT names modules in MBCS,
    /// so this is the name its lines use when the Unicode name differs. Ignored by write.
    pub ansi_name: String,
    pub stream_name: String,
    /// True for a standard module. PROJECT distinguishes classes, forms and documents.
    pub procedural: bool,
    pub description: String,
    pub help_context: u32,
    pub text_offset: u32,
    pub read_only: bool,
    pub private: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectProperties {
    pub name: String,
    pub codepage: u16,
    pub sys_kind: u32,
    pub compat_version: Option<u32>,
    pub lcid: u32,
    pub lcid_invoke: u32,
    pub description: String,
    /// The path to encode on write. On read, the directory retains the raw copies separately.
    pub help_file: String,
    pub help_context: u32,
    pub lib_flags: u32,
    pub version_major: u32,
    pub version_minor: u16,
    pub constants: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reference {
    pub name: String,
    pub kind: ReferenceKind,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReferenceKind {
    Registered {
        libid: String,
    },
    Project {
        absolute: String,
        relative: String,
        major: u32,
        minor: u16,
    },
    Control {
        original: Option<String>,
        twiddled: String,
        extended_name: Option<String>,
        extended: String,
        guid: [u8; 16],
        cookie: u32,
    },
}

/// Decode text in the project code page without substituting for malformed bytes.
pub fn decode(bytes: &[u8], cp: u16) -> Result<String> {
    codepage::to_encoding(cp)
        .ok_or(Error::Codepage(cp))?
        .decode_without_bom_handling_and_without_replacement(bytes)
        .map(|s| s.into_owned())
        .ok_or(Error::Encoding(cp))
}
/// Encode text that round-trips exactly through the project code page.
pub fn encode(text: &str, cp: u16) -> Result<Vec<u8>> {
    let encoding = codepage::to_encoding(cp).ok_or(Error::Codepage(cp))?;
    let (bytes, _, errors) = encoding.encode(text);
    // Some legacy encodings map several characters to the same byte sequence.
    // Round-trip comparison also rejects those lossy mappings.
    if errors || decode(&bytes, cp)? != text {
        return Err(Error::Encoding(cp));
    }
    Ok(bytes.into_owned())
}

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
    cp: u16,
}
impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let end = self
            .at
            .checked_add(n)
            .filter(|end| *end <= self.bytes.len())
            .ok_or_else(|| invalid(format!("truncated dir stream at {}", self.at)))?;
        let value = &self.bytes[self.at..end];
        self.at = end;
        Ok(value)
    }
    fn u16(&mut self) -> Result<u16> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into().unwrap()))
    }
    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn peek(&self) -> Result<u16> {
        self.bytes
            .get(self.at..self.at + 2)
            .map(|b| u16::from_le_bytes([b[0], b[1]]))
            .ok_or_else(|| invalid("missing dir record"))
    }
    fn id(&mut self, expected: u16) -> Result<()> {
        let actual = self.u16()?;
        if actual != expected {
            return Err(invalid(format!(
                "dir record {actual:#06x}, expected {expected:#06x}"
            )));
        }
        Ok(())
    }
    fn sized(&mut self) -> Result<&'a [u8]> {
        let n = self.u32()? as usize;
        self.take(n)
    }
    fn record(&mut self, id: u16) -> Result<&'a [u8]> {
        self.id(id)?;
        self.sized()
    }
    fn fixed(&mut self, id: u16, size: u32) -> Result<()> {
        self.id(id)?;
        if self.u32()? != size {
            return Err(invalid(format!("dir record {id:#06x} size")));
        }
        Ok(())
    }
    fn long(&mut self, id: u16) -> Result<u32> {
        self.fixed(id, 4)?;
        self.u32()
    }
    fn short(&mut self, id: u16) -> Result<u16> {
        self.fixed(id, 2)?;
        self.u16()
    }
    fn text(&mut self, id: u16) -> Result<String> {
        let cp = self.cp;
        decode(self.record(id)?, cp)
    }
    fn sized_text(&mut self) -> Result<String> {
        let cp = self.cp;
        decode(self.sized()?, cp)
    }
    fn unicode(&mut self, id: u16) -> Result<String> {
        let bytes = self.record(id)?;
        if bytes.len() % 2 != 0 {
            return Err(invalid("odd UTF-16 dir record"));
        }
        String::from_utf16(
            &bytes
                .as_chunks::<2>()
                .0
                .iter()
                .map(|b| u16::from_le_bytes([b[0], b[1]]))
                .collect::<Vec<_>>(),
        )
        .map_err(|_| invalid("invalid UTF-16 dir record"))
    }
    fn pair(&mut self, mbcs: u16, unicode: u16) -> Result<String> {
        let ansi = self.text(mbcs)?;
        let wide = self.unicode(unicode)?;
        // Unicode names can represent a name unavailable in the legacy code page.
        Ok(if wide.is_empty() { ansi } else { wide })
    }
    fn reference_name(&mut self) -> Result<Option<String>> {
        if self.peek()? != 0x16 {
            return Ok(None);
        }
        // Older writers leave out the NameUnicode record; Excel opens those projects
        // (corpus 3ee8b24b, 8d4043e2, 98acb822; dc-711ye, Excel 16.0.20625, 2026-12-08).
        let ansi = self.text(0x16)?;
        if self.peek()? != 0x3e {
            return Ok(Some(ansi));
        }
        let wide = self.unicode(0x3e)?;
        Ok(Some(if wide.is_empty() { ansi } else { wide }))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Directory {
    pub properties: ProjectProperties,
    pub references: Vec<Reference>,
    pub modules: Vec<Module>,
    /// Both HelpFile records hold these bytes. The PROJECT stream can identify their encoding.
    pub help_file_bytes: Vec<u8>,
}

/// Read the complete project directory records.
pub fn read(bytes: &[u8], module_limit: usize) -> Result<Directory> {
    let mut r = Reader {
        bytes,
        at: 0,
        cp: 1252,
    };
    let sys_kind = r.long(1)?;
    if sys_kind > 3 {
        return Err(invalid("PROJECTSYSKIND"));
    }
    let compat_version = if r.peek()? == 0x4a {
        Some(r.long(0x4a)?)
    } else {
        None
    };
    // Excel also opens projects with the LCID records exchanged, or with
    // PROJECTNAME immediately after PROJECTDOCSTRING (dc-711ye, 2026-12-08).
    let (lcid, lcid_invoke) = if r.peek()? == 0x14 {
        let lcid_invoke = r.long(0x14)?;
        (r.long(2)?, lcid_invoke)
    } else {
        (r.long(2)?, r.long(0x14)?)
    };
    // Excel opens a project whose code page record is 0 and runs it as Windows-1252 on a
    // 1252 machine (dc-711ye, 2026-12-08; corpus 4a0d3173, 5b3af460, 7ccc048a).
    let codepage = match r.short(3)? {
        0 => 1252,
        codepage => codepage,
    };
    if codepage::to_encoding(codepage).is_none() {
        return Err(Error::Codepage(codepage));
    }
    r.cp = codepage;
    let (name, description) = if r.peek()? == 5 {
        let description = r.pair(5, 0x40)?;
        (r.text(4)?, description)
    } else {
        (r.text(4)?, r.pair(5, 0x40)?)
    };
    let help_file_bytes = r.record(6)?.to_vec();
    let help_file_unicode = r.record(0x3d)?;
    // Excel's VBProject.HelpFile is HelpFile2 read as UTF-16 and ignores HelpFile1 (dc-711ye,
    // Excel 16.0.20625, 2026-12-08). A cached native save copies the MBCS bytes into both
    // records; identical records that are not plainly UTF-16 are read as MBCS.
    // An odd last byte is dropped, as Excel does.
    let plain_utf16 = help_file_unicode.len() % 2 == 0
        && help_file_unicode.iter().skip(1).step_by(2).all(|b| *b == 0);
    let help_file = if help_file_unicode == help_file_bytes.as_slice() && !plain_utf16 {
        decode(&help_file_bytes, codepage)?
    } else {
        String::from_utf16(
            &help_file_unicode
                .as_chunks::<2>()
                .0
                .iter()
                .map(|b| u16::from_le_bytes([b[0], b[1]]))
                .collect::<Vec<_>>(),
        )
        .or_else(|_| decode(&help_file_bytes, codepage))?
    };
    let help_context = r.long(7)?;
    let lib_flags = r.long(8)?;
    r.fixed(9, 4)?;
    let version_major = r.u32()?;
    let version_minor = r.u16()?;
    let constants = if r.peek()? == 0xc {
        r.pair(0xc, 0x3c)?
    } else {
        String::new()
    };
    let props = ProjectProperties {
        sys_kind,
        compat_version,
        lcid,
        lcid_invoke,
        codepage,
        name,
        description,
        help_file,
        help_context,
        lib_flags,
        version_major,
        version_minor,
        constants,
    };
    let mut references = Vec::new();
    while r.peek()? != 0xf {
        let name = r.reference_name()?.unwrap_or_default();
        let kind = match r.u16()? {
            0xd => {
                let _size = r.u32()?;
                let libid = r.sized_text()?;
                r.take(6)?;
                ReferenceKind::Registered { libid }
            }
            0xe => {
                let _size = r.u32()?;
                let absolute = r.sized_text()?;
                let relative = r.sized_text()?;
                let major = r.u32()?;
                let minor = r.u16()?;
                ReferenceKind::Project {
                    absolute,
                    relative,
                    major,
                    minor,
                }
            }
            id @ (0x33 | 0x2f) => {
                let original = if id == 0x33 {
                    let value = r.sized_text()?;
                    r.id(0x2f)?;
                    Some(value)
                } else {
                    None
                };
                let _size = r.u32()?;
                let twiddled = r.sized_text()?;
                r.take(6)?;
                let extended_name = r.reference_name()?;
                r.id(0x30)?;
                let _size = r.u32()?;
                let extended = r.sized_text()?;
                r.take(6)?;
                let guid = r.take(16)?.try_into().unwrap();
                let cookie = r.u32()?;
                ReferenceKind::Control {
                    original,
                    twiddled,
                    extended_name,
                    extended,
                    guid,
                    cookie,
                }
            }
            id => {
                return Err(invalid(format!(
                    "unsupported dir reference record {id:#06x}"
                )));
            }
        };
        references.push(Reference { name, kind });
    }
    let count = usize::from(r.short(0xf)?);
    if count > module_limit {
        return Err(Error::Limit("module count"));
    }
    r.short(0x13)?; // project cookie
    let mut modules = Vec::with_capacity(count);
    for _ in 0..count {
        let ansi_name = r.text(0x19)?;
        let mut name = ansi_name.clone();
        if r.peek()? == 0x47 {
            let unicode = r.unicode(0x47)?;
            if !unicode.is_empty() {
                name = unicode;
            }
        }
        let stream_name = r.pair(0x1a, 0x32)?;
        let description = r.pair(0x1c, 0x48)?;
        let text_offset = r.long(0x31)?;
        let help_context = r.long(0x1e)?;
        r.short(0x2c)?;
        let procedural = match r.u16()? {
            0x21 => true,
            0x22 => false,
            _ => return Err(invalid("MODULETYPE")),
        };
        r.u32()?;
        let read_only = r.peek()? == 0x25;
        if read_only {
            r.fixed(0x25, 0)?;
        }
        let private = r.peek()? == 0x28;
        if private {
            r.fixed(0x28, 0)?;
        }
        r.fixed(0x2b, 0)?;
        modules.push(Module {
            name,
            ansi_name,
            stream_name,
            procedural,
            description,
            help_context,
            read_only,
            private,
            text_offset,
        });
    }
    r.fixed(0x10, 0)?;
    if bytes[r.at..].iter().any(|b| *b != 0) {
        return Err(invalid("trailing dir bytes"));
    }
    Ok(Directory {
        properties: props,
        references,
        modules,
        help_file_bytes,
    })
}

struct Writer {
    bytes: Vec<u8>,
    cp: u16,
}
impl Writer {
    fn u16(&mut self, n: u16) {
        self.bytes.extend_from_slice(&n.to_le_bytes());
    }
    fn u32(&mut self, n: u32) {
        self.bytes.extend_from_slice(&n.to_le_bytes());
    }
    fn record(&mut self, id: u16, bytes: &[u8]) -> Result<()> {
        self.u16(id);
        self.sized(bytes)
    }
    fn sized(&mut self, bytes: &[u8]) -> Result<()> {
        self.u32(
            bytes
                .len()
                .try_into()
                .map_err(|_| Error::Limit("dir record"))?,
        );
        self.bytes.extend_from_slice(bytes);
        Ok(())
    }
    fn long(&mut self, id: u16, n: u32) -> Result<()> {
        self.record(id, &n.to_le_bytes())
    }
    fn short(&mut self, id: u16, n: u16) -> Result<()> {
        self.record(id, &n.to_le_bytes())
    }
    fn text(&mut self, id: u16, text: &str) -> Result<()> {
        self.record(id, &encode(text, self.cp)?)
    }
    fn sized_text(&mut self, text: &str) -> Result<()> {
        self.sized(&encode(text, self.cp)?)
    }
    fn pair(&mut self, mbcs: u16, unicode: u16, text: &str) -> Result<()> {
        self.text(mbcs, text)?;
        self.record(
            unicode,
            &text
                .encode_utf16()
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<_>>(),
        )
    }
    fn reference_name(&mut self, name: &str) -> Result<()> {
        if !name.is_empty() {
            self.pair(0x16, 0x3e, name)?;
        }
        Ok(())
    }
}

/// Encode an Office project directory using its declared code page.
pub fn write(p: &ProjectProperties, refs: &[Reference], modules: &[Module]) -> Result<Vec<u8>> {
    let mut w = Writer {
        bytes: Vec::new(),
        cp: p.codepage,
    };
    w.long(1, p.sys_kind)?;
    if let Some(compat) = p.compat_version {
        w.long(0x4a, compat)?;
    }
    w.long(2, p.lcid)?;
    w.long(0x14, p.lcid_invoke)?;
    w.short(3, p.codepage)?;
    w.text(4, &p.name)?;
    w.pair(5, 0x40, &p.description)?;
    // Excel's source-only loader interprets these fields as UTF-16 even
    // though MS-OVBA describes duplicated MBCS. A cached native save uses
    // MBCS in both; the reader takes HelpFile2 as UTF-16 unless both copies are that MBCS.
    let help_file = p
        .help_file
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect::<Vec<_>>();
    w.record(6, &help_file)?;
    w.record(0x3d, &help_file)?;
    w.long(7, p.help_context)?;
    w.long(8, p.lib_flags)?;
    w.u16(9);
    w.u32(4);
    w.u32(p.version_major);
    w.u16(p.version_minor);
    w.pair(0xc, 0x3c, &p.constants)?;
    for reference in refs {
        w.reference_name(&reference.name)?;
        match &reference.kind {
            ReferenceKind::Registered { libid } => {
                let bytes = encode(libid, w.cp)?;
                w.u16(0xd);
                w.u32(bytes.len() as u32 + 10);
                w.sized(&bytes)?;
                w.u32(0);
                w.u16(0);
            }
            ReferenceKind::Project {
                absolute,
                relative,
                major,
                minor,
            } => {
                let a = encode(absolute, w.cp)?;
                let b = encode(relative, w.cp)?;
                w.u16(0xe);
                w.u32((a.len() + b.len() + 14) as u32);
                w.sized(&a)?;
                w.sized(&b)?;
                w.u32(*major);
                w.u16(*minor);
            }
            ReferenceKind::Control {
                original,
                twiddled,
                extended_name,
                extended,
                guid,
                cookie,
            } => {
                if let Some(original) = original {
                    w.text(0x33, original)?;
                }
                let t = encode(twiddled, w.cp)?;
                w.u16(0x2f);
                w.u32(t.len() as u32 + 10);
                w.sized(&t)?;
                w.u32(0);
                w.u16(0);
                if let Some(name) = extended_name {
                    w.reference_name(name)?;
                }
                let e = encode(extended, w.cp)?;
                w.u16(0x30);
                w.u32(e.len() as u32 + 30);
                w.sized_text(extended)?;
                w.u32(0);
                w.u16(0);
                w.bytes.extend_from_slice(guid);
                w.u32(*cookie);
            }
        }
    }
    w.short(
        0xf,
        modules
            .len()
            .try_into()
            .map_err(|_| Error::Limit("module count"))?,
    )?;
    w.short(0x13, 0)?;
    for m in modules {
        w.pair(0x19, 0x47, &m.name)?;
        w.pair(0x1a, 0x32, &m.stream_name)?;
        w.pair(0x1c, 0x48, &m.description)?;
        w.long(0x31, m.text_offset)?;
        w.long(0x1e, m.help_context)?;
        w.short(0x2c, 0)?;
        w.record(if m.procedural { 0x21 } else { 0x22 }, &[])?;
        if m.read_only {
            w.record(0x25, &[])?;
        }
        if m.private {
            w.record(0x28, &[])?;
        }
        w.record(0x2b, &[])?;
    }
    w.record(0x10, &[])?;
    Ok(w.bytes)
}
