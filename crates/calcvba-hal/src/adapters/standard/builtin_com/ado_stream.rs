use std::fs::{self, OpenOptions};
use std::io::Write;

use calcvba_com::DynamicCallArg;
use calcvba_com::call::ComFault;
use calcvba_runtime::{
    ObjectRefExt, VarType, Variant, ansi, safe_array::SafeArray, variant_to_vba_string,
};

use super::{BuiltinObject, com_file_path, fault, ordered_arguments, text_stream::long_arg};
use crate::HalResult;
use crate::adapters::standard::StandardHostServices;
use crate::error::HalError;
use crate::model::CapabilityId;

#[derive(Default)]
pub(in crate::adapters::standard) struct AdoStream {
    contents: Vec<u8>,
    position: usize,
    open: bool,
    binary: bool,
    charset: Charset,
    /// `Mode`, a ConnectModeEnum value: adModeUnknown (0) is the in-memory default.
    mode: i32,
    line_separator: LineSeparator,
}

/// LineSeparatorsEnum: adCRLF (-1, the default), adLF (10), adCR (13).
#[derive(Clone, Copy, Default, PartialEq)]
enum LineSeparator {
    #[default]
    CrLf,
    Lf,
    Cr,
}

impl LineSeparator {
    fn value(self) -> i32 {
        match self {
            Self::CrLf => -1,
            Self::Lf => 10,
            Self::Cr => 13,
        }
    }

    fn units(self) -> &'static [u16] {
        match self {
            Self::CrLf => &[13, 10],
            Self::Lf => &[10],
            Self::Cr => &[13],
        }
    }
}

/// A member or argument the ADO reference leaves open: refused until Excel answers it
/// (dc-8svfs.8).
fn refused(host: &StandardHostServices, operation: &'static str) -> HalError {
    host.unsupported(CapabilityId::ComActivationDispatch, operation)
}

/// A write to a stream opened read only: the stream's own HRESULT (Excel, adocopy).
const ACCESS_DENIED: i32 = -2_147_287_035;

/// An ADO error: its number, ADO's text for it and "ADODB.Stream" as its source. 3001, 3219,
/// 3704, 3705 and the HRESULT read so in Excel (adocopy), 3004 and the source too (ww27); 3002
/// is the ADO reference's (ErrorValueEnum).
fn ado_error(host: &StandardHostServices, number: i32) -> HalError {
    let description = match number {
        3001 => {
            "Arguments are of the wrong type, are out of acceptable range, or are in conflict \
             with one another."
        }
        3002 => "File could not be opened.",
        3004 => "Write to file failed.",
        3219 => "Operation is not allowed in this context.",
        3704 => "Operation is not allowed when the object is closed.",
        3705 => "Operation is not allowed when the object is open.",
        ACCESS_DENIED => "Access Denied.",
        _ => return fault(host, number),
    };
    host.com_call_fault(
        "dispatch_invoke",
        ComFault {
            description: Some(description.into()),
            source: Some("ADODB.Stream".into()),
            ..ComFault::number(number)
        },
    )
}

#[derive(Clone, Default)]
enum Charset {
    #[default]
    Unicode,
    Utf8,
    /// A Windows code page, by the name it was set with.
    CodePage {
        name: String,
        page: u16,
    },
}

impl Charset {
    fn named(name: &str) -> Option<Self> {
        let page = match name.to_ascii_lowercase().as_str() {
            "unicode" | "utf-16" | "utf-16le" => return Some(Self::Unicode),
            "utf-8" => return Some(Self::Utf8),
            "us-ascii" | "ascii" => ASCII,
            "iso-8859-1" => LATIN_1,
            "shift_jis" => 932,
            "gb2312" => 936,
            "ks_c_5601-1987" | "euc-kr" => 949,
            "big5" => 950,
            "koi8-r" => 20866,
            "koi8-u" => 21866,
            lower => {
                if let Some(page) = lower.strip_prefix("windows-") {
                    page.parse()
                        .ok()
                        .filter(|page| matches!(page, 874 | 1250..=1258))?
                } else {
                    let part = lower.strip_prefix("iso-8859-")?.parse::<u16>().ok()?;
                    LATIN_1 - 1 + Some(part).filter(|part| matches!(part, 2..=9 | 13 | 15))?
                }
            }
        };
        (matches!(page, ASCII | LATIN_1) || ansi::is_supported_codepage(page)).then(|| {
            Self::CodePage {
                name: name.to_owned(),
                page,
            }
        })
    }

    fn name(&self) -> &str {
        match self {
            Self::Unicode => "Unicode",
            Self::Utf8 => "utf-8",
            Self::CodePage { name, .. } => name,
        }
    }

    /// The byte order mark a text stream in this charset starts with.
    fn marker(&self) -> &'static [u8] {
        match self {
            Self::Unicode => &[0xFF, 0xFE],
            Self::Utf8 => &[0xEF, 0xBB, 0xBF],
            Self::CodePage { .. } => &[],
        }
    }

    /// `units` in this charset's bytes; a character it does not have is a question mark.
    fn encode(&self, units: &[u16]) -> Vec<u8> {
        match self {
            Self::Unicode => units.iter().flat_map(|unit| unit.to_le_bytes()).collect(),
            Self::Utf8 => String::from_utf16_lossy(units).into_bytes(),
            Self::CodePage {
                page: page @ (ASCII | LATIN_1),
                ..
            } => {
                let last = if *page == ASCII { 0x7F } else { 0xFF };
                let byte = |unit: u16| u8::try_from(unit).ok().filter(|&byte| byte <= last);
                units
                    .iter()
                    .map(|&unit| byte(unit).unwrap_or(b'?'))
                    .collect()
            }
            Self::CodePage { page, .. } => {
                let text = String::from_utf16_lossy(units);
                ansi::encode_codepage(&text, *page, true, b"?")
                    .map(|(bytes, _)| bytes)
                    .unwrap_or_default()
            }
        }
    }

    /// The first `limit` characters of `data` and how many bytes they take.
    fn decode(&self, data: &[u8], limit: usize) -> (Vec<u16>, usize) {
        match self {
            Self::Unicode => {
                let (chunks, _) = data.as_chunks::<2>();
                let units = chunks.iter().copied().map(u16::from_le_bytes);
                let units: Vec<u16> = units.take(limit).collect();
                // An odd byte at the end is no character.
                let used = if limit > chunks.len() {
                    data.len()
                } else {
                    units.len() * 2
                };
                (units, used)
            }
            Self::Utf8 => {
                let (mut units, mut used, mut count) = (Vec::new(), 0, 0);
                for chunk in data.utf8_chunks() {
                    for character in chunk.valid().chars() {
                        if count == limit {
                            return (units, used);
                        }
                        units.extend_from_slice(character.encode_utf16(&mut [0; 2]));
                        used += character.len_utf8();
                        count += 1;
                    }
                    if !chunk.invalid().is_empty() {
                        if count == limit {
                            return (units, used);
                        }
                        units.push(0xFFFD);
                        used += chunk.invalid().len();
                        count += 1;
                    }
                }
                (units, used)
            }
            Self::CodePage {
                page: ASCII | LATIN_1,
                ..
            } => {
                let data = &data[..data.len().min(limit)];
                (data.iter().copied().map(u16::from).collect(), data.len())
            }
            Self::CodePage { page, .. } => {
                let text = ansi::decode_codepage(data, *page, false).unwrap_or_default();
                let units: Vec<u16> = text.encode_utf16().take(limit).collect();
                let used = if limit < text.encode_utf16().count() {
                    self.encode(&units).len().min(data.len())
                } else {
                    data.len()
                };
                (units, used)
            }
        }
    }

    /// The width of the stored code units (separators are searched on unit boundaries).
    fn unit_bytes(&self) -> usize {
        match self {
            Self::Unicode => 2,
            Self::Utf8 | Self::CodePage { .. } => 1,
        }
    }
}

/// The code pages of us-ascii and iso-8859-1.
const ASCII: u16 = 20127;
const LATIN_1: u16 = 28591;

/// A value for `Mode`: adModeRead (1), adModeWrite (2), the share modes (4, 8, 16) and
/// adModeRecursive (&H400000) together; any other bit is an error (Excel: 99, adocopy).
fn connect_mode(host: &StandardHostServices, mode: i32) -> HalResult<i32> {
    if mode & !0x40_001F == 0 {
        Ok(mode)
    } else {
        Err(ado_error(host, 3001))
    }
}

impl AdoStream {
    pub(super) fn call(
        &mut self,
        host: &StandardHostServices,
        member: &str,
        put: bool,
        args: &[DynamicCallArg],
    ) -> HalResult<Variant> {
        match (member, put) {
            ("state", false) if args.is_empty() => {
                return Ok(Variant::from_i32(i32::from(self.open)));
            }
            ("type", false) if args.is_empty() => {
                return Ok(Variant::from_i32(if self.binary { 1 } else { 2 }));
            }
            ("charset", false) if args.is_empty() => {
                return Ok(Variant::from_string(self.charset.name()));
            }
            ("type", true) if self.position == 0 => {
                let [value] = ordered_arguments(host, args, [""])?;
                self.binary = match long_arg(host, value, 0)? {
                    1 => true,
                    2 => false,
                    _ => return Err(ado_error(host, 3001)),
                };
                return Ok(Variant::empty());
            }
            ("charset", true) if self.position == 0 => {
                let [value] = ordered_arguments(host, args, [""])?;
                let value = value.ok_or_else(|| fault(host, 449))?;
                let label = variant_to_vba_string(value).map_err(|_| ado_error(host, 3001))?;
                self.charset =
                    Charset::named(&label.as_str()).ok_or_else(|| ado_error(host, 3001))?;
                return Ok(Variant::empty());
            }
            ("mode", false) if args.is_empty() => return Ok(Variant::from_i32(self.mode)),
            // Read/write while closed, read-only while open.
            ("mode", true) if !self.open => {
                let [value] = ordered_arguments(host, args, [""])?;
                self.mode = connect_mode(host, long_arg(host, value, 0)?)?;
                return Ok(Variant::empty());
            }
            ("mode", true) => return Err(ado_error(host, 3705)),
            ("lineseparator", false) if args.is_empty() => {
                return Ok(Variant::from_i32(self.line_separator.value()));
            }
            ("lineseparator", true) => {
                let [value] = ordered_arguments(host, args, [""])?;
                self.line_separator = match long_arg(host, value, -1)? {
                    -1 => LineSeparator::CrLf,
                    10 => LineSeparator::Lf,
                    13 => LineSeparator::Cr,
                    _ => return Err(ado_error(host, 3001)),
                };
                return Ok(Variant::empty());
            }
            ("open", false) => {
                let [source, mode, options, _user, _password] = ordered_arguments(
                    host,
                    args,
                    ["source", "mode", "options", "username", "password"],
                )?;
                if self.open {
                    return Err(ado_error(host, 3705));
                }
                // A source is a URL or a Record.
                if source.is_some_and(|source| source.vtype() != VarType::Empty)
                    || long_arg(host, options, -1)? != -1
                {
                    return Err(refused(host, "ado_stream_open_source"));
                }
                match long_arg(host, mode, 0)? {
                    0 => {}
                    mode => self.mode = connect_mode(host, mode)?,
                }
                self.open = true;
                return Ok(Variant::empty());
            }
            _ => {}
        }
        if !self.open {
            return Err(ado_error(host, 3704));
        }
        match (member, put) {
            ("close", false) if args.is_empty() => {
                self.open = false;
                self.contents.clear();
                self.position = 0;
            }
            ("size", false) if args.is_empty() => {
                return Ok(Variant::from_i32(self.contents.len() as i32));
            }
            ("position", false) if args.is_empty() => {
                return Ok(Variant::from_i32(self.position as i32));
            }
            ("eos", false) if args.is_empty() => {
                return Ok(Variant::from_bool(self.position == self.contents.len()));
            }
            ("position", true) => {
                let [value] = ordered_arguments(host, args, [""])?;
                let position = usize::try_from(long_arg(host, value, -1)?)
                    .map_err(|_| ado_error(host, 3001))?;
                if position > self.contents.len() {
                    self.check_writable(host)?;
                }
                self.grow(host, position)?;
                self.position = position;
            }
            ("seteos", false) if args.is_empty() => {
                self.check_writable(host)?;
                self.contents.truncate(self.position);
            }
            // Nothing is buffered for an underlying object and no call is pending: the stream
            // is in memory.
            ("flush" | "cancel", false) if args.is_empty() => {}
            ("skipline", false) if !self.binary && args.is_empty() => self.skip_line(),
            ("skipline", false) => return Err(ado_error(host, 3219)),
            ("copyto", false) => return self.copy_to(host, args),
            ("write", false) if self.binary || self.contents.is_empty() => {
                let [value] = ordered_arguments(host, args, ["buffer"])?;
                let array = value.ok_or_else(|| fault(host, 449))?;
                let (bounds, length) = array
                    .safearray_bounds_len()
                    .ok_or_else(|| ado_error(host, 3001))?;
                if bounds.len() != 1 || array.array_element_vartype() != Some(VarType::Byte as u16)
                {
                    return Err(ado_error(host, 3001));
                }
                let data: Vec<u8> = (0..length)
                    .map(|index| {
                        array
                            .safearray_element(index)
                            .and_then(Result::ok)
                            .and_then(|byte| byte.as_u8())
                            .ok_or_else(|| ado_error(host, 3001))
                    })
                    .collect::<HalResult<_>>()?;
                self.write(host, &data)?;
                self.binary = true;
            }
            ("read", false) if self.binary => {
                let [count] = ordered_arguments(host, args, ["numbytes"])?;
                let count = long_arg(host, count, -1)?;
                self.check_readable(host)?;
                let data = &self.contents[self.position..];
                if data.is_empty() {
                    return Ok(Variant::null());
                }
                let count = match count {
                    -1 => data.len(),
                    0.. => data.len().min(count as usize),
                    _ => return Err(ado_error(host, 3001)),
                };
                let array = SafeArray::from_typed_variants(
                    VarType::Byte as u16,
                    data[..count]
                        .iter()
                        .copied()
                        .map(Variant::from_u8)
                        .collect(),
                )
                .map_err(|_| ado_error(host, 3001))?;
                self.position += count;
                return Ok(Variant::from_safearray(array));
            }
            ("writetext", false) if !self.binary => {
                let [value, options] = ordered_arguments(host, args, ["data", "options"])?;
                let value = value.ok_or_else(|| fault(host, 449))?;
                let text = variant_to_vba_string(value).map_err(|_| ado_error(host, 3001))?;
                let mut units = text.payload_units().to_vec();
                match long_arg(host, options, 0)? {
                    0 => {}
                    // adWriteLine: the text "and a line separator character".
                    1 => units.extend(self.line_separator.units()),
                    _ => return Err(ado_error(host, 3001)),
                }
                self.write_text(host, &units)?;
            }
            ("readtext", false) if !self.binary => {
                let [count] = ordered_arguments(host, args, ["numchars"])?;
                let count = long_arg(host, count, -1)?;
                self.check_readable(host)?;
                let (data, skipped) = self.text_from_position();
                let (units, used) = match count {
                    -1 => self.charset.decode(data, usize::MAX),
                    // adReadLine: the line, without the separator it consumes.
                    -2 => {
                        let (line, used) = self.line(data);
                        (self.charset.decode(line, usize::MAX).0, used)
                    }
                    0.. => self.charset.decode(data, count as usize),
                    _ => return Err(ado_error(host, 3001)),
                };
                // Nothing left to read is an empty string, not the reference's Null (Excel,
                // adocopy).
                self.position += skipped + used;
                return Ok(Variant::from_utf16_units(&units));
            }
            ("loadfromfile", false) => {
                let [filename] = ordered_arguments(host, args, ["filename"])?;
                let path = com_file_path(host, filename, "ado_stream_load", false)?;
                let contents = fs::read(&path).map_err(|_| ado_error(host, 3002))?;
                if contents.len() > i32::MAX as usize {
                    return Err(fault(host, 3734));
                }
                self.contents = contents;
                self.position = 0;
            }
            ("savetofile", false) => {
                let [filename, options] = ordered_arguments(host, args, ["filename", "options"])?;
                let path = com_file_path(host, filename, "ado_stream_save", true)?;
                let mut file_options = OpenOptions::new();
                file_options.write(true);
                match long_arg(host, options, 1)? {
                    1 => {
                        file_options.create_new(true);
                    }
                    2 => {
                        file_options.create(true).truncate(true);
                    }
                    _ => return Err(ado_error(host, 3001)),
                }
                file_options
                    .open(&path)
                    .and_then(|mut file| file.write_all(&self.contents))
                    .map_err(|_| ado_error(host, 3004))?;
                self.position = 0;
            }
            ("type" | "charset" | "read" | "readtext" | "write" | "writetext", _) => {
                return Err(ado_error(host, 3219));
            }
            _ => return Err(fault(host, 438)),
        }
        Ok(Variant::empty())
    }

    /// The text bytes from the current position, past the byte order mark at the start, and how
    /// many marker bytes that skipped.
    fn text_from_position(&self) -> (&[u8], usize) {
        let data = &self.contents[self.position..];
        match data.strip_prefix(self.charset.marker()) {
            Some(contents) if self.position == 0 => (contents, self.charset.marker().len()),
            _ => (data, 0),
        }
    }

    /// The first line of `data` and how many bytes it takes with its separator.
    fn line<'a>(&self, data: &'a [u8]) -> (&'a [u8], usize) {
        let separator = self.charset.encode(self.line_separator.units());
        (0..data.len())
            .step_by(self.charset.unit_bytes())
            .find(|&offset| data[offset..].starts_with(&separator))
            .map_or((data, data.len()), |offset| {
                (&data[..offset], offset + separator.len())
            })
    }

    /// SkipLine: "All characters up to and including the next line separator are skipped";
    /// past the last separator the position stays at EOS.
    fn skip_line(&mut self) {
        let (data, skipped) = self.text_from_position();
        self.position += skipped + self.line(data).1;
    }

    /// CopyTo: from the current position into an open stream at its position. Into a binary
    /// stream bytes go across, whatever the source holds, and `CharNumber` counts bytes; text
    /// into text is read and written as text, each in its own charset; binary data does not go
    /// into a text stream (Excel, adocopy).
    fn copy_to(
        &mut self,
        host: &StandardHostServices,
        args: &[calcvba_com::DynamicCallArg],
    ) -> HalResult<Variant> {
        let [destination, count] = ordered_arguments(host, args, ["deststream", "charnumber"])?;
        let destination = destination.ok_or_else(|| fault(host, 449))?;
        let limit = match long_arg(host, count, -1)? {
            -1 => usize::MAX,
            count @ 0.. => count as usize,
            _ => return Err(ado_error(host, 3001)),
        };
        let object = destination
            .as_object_ref()
            .and_then(|object| object.local_state::<BuiltinObject>())
            .ok_or_else(|| refused(host, "ado_stream_copy_to"))?;
        let BuiltinObject::AdoStream(target) = &*object else {
            return Err(refused(host, "ado_stream_copy_to"));
        };
        self.check_readable(host)?;
        let end = self.position + (self.contents.len() - self.position).min(limit);
        // The stream itself, borrowed already: its contents stay as they are.
        let Ok(mut target) = target.try_borrow_mut() else {
            self.position = end;
            return Ok(Variant::empty());
        };
        if !target.open {
            return Err(ado_error(host, 3001));
        }
        if target.binary {
            target.write(host, &self.contents[self.position..end])?;
            self.position = end;
        } else if self.binary {
            return Err(ado_error(host, 3219));
        } else {
            let (data, skipped) = self.text_from_position();
            let (units, used) = self.charset.decode(data, limit);
            target.write_text(host, &units)?;
            self.position += skipped + used;
        }
        Ok(Variant::empty())
    }

    /// Writes text at the current position, after the byte order mark at the start.
    fn write_text(&mut self, host: &StandardHostServices, units: &[u16]) -> HalResult<()> {
        let mut data = Vec::new();
        if self.position == 0 {
            data.extend(self.charset.marker());
        }
        data.extend(self.charset.encode(units));
        self.write(host, &data)
    }

    fn check_writable(&self, host: &StandardHostServices) -> HalResult<()> {
        if self.mode & 3 == 1 {
            return Err(ado_error(host, ACCESS_DENIED));
        }
        Ok(())
    }

    fn check_readable(&self, host: &StandardHostServices) -> HalResult<()> {
        if self.mode & 3 == 2 {
            return Err(ado_error(host, ACCESS_DENIED));
        }
        Ok(())
    }

    fn grow(&mut self, host: &StandardHostServices, length: usize) -> HalResult<()> {
        if length > i32::MAX as usize {
            return Err(fault(host, 3734));
        }
        if length > self.contents.len() {
            self.contents
                .try_reserve(length - self.contents.len())
                .map_err(|_| fault(host, 3734))?;
            self.contents.resize(length, 0);
        }
        Ok(())
    }

    fn write(&mut self, host: &StandardHostServices, data: &[u8]) -> HalResult<()> {
        self.check_writable(host)?;
        let end = self
            .position
            .checked_add(data.len())
            .ok_or_else(|| fault(host, 3734))?;
        self.grow(host, end)?;
        self.contents[self.position..end].copy_from_slice(data);
        self.position = end;
        Ok(())
    }
}
