use calcvba_com::DynamicCallArg;
use calcvba_com::call::ComFault;
use calcvba_runtime::{ObjectRefExt, VarType, Variant, ansi, variant_to_vba_string};

use super::{
    BuiltinObject, byte_array, byte_variant, com_file_path, fault, ordered_arguments,
    text_stream::long_arg,
};
use crate::HalResult;
use crate::adapters::standard::StandardHostServices;
use crate::adapters::standard::local_fs::Opening;
use crate::error::HalError;
use crate::model::CapabilityId;
use crate::{Capability, capability::authorize_host_operation};

#[derive(Default)]
pub(in crate::adapters::standard) struct AdoStream {
    contents: Vec<u8>,
    position: usize,
    open: bool,
    binary: bool,
    charset: Charset,
    /// `Charset` as it was set; `None` for "Unicode".
    charset_name: Option<String>,
    /// `Mode`, a ConnectModeEnum value: adModeUnknown (0) is the in-memory default.
    mode: i32,
    line_separator: LineSeparator,
}

struct TextChunk {
    units: Vec<u16>,
    bytes: usize,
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

/// What the stream under ADO refuses: a write to a stream opened read only, and what it can make
/// nothing of (Excel, c4).
const ACCESS_DENIED: i32 = -2_147_287_035;
const INVALID_ARGUMENT: i32 = -2_147_024_809;

/// An ADO error: its number, the text for it and who says so, "ADODB.Stream" or, of the stream
/// under it, "Provider" (Excel, adocopy, c4 and ww27).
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
        INVALID_ARGUMENT => "The parameter is incorrect.",
        _ => return fault(host, number),
    };
    host.com_call_fault(
        "dispatch_invoke",
        ComFault {
            description: Some(description.into()),
            source: Some(
                if number < 0 {
                    "Provider"
                } else {
                    "ADODB.Stream"
                }
                .into(),
            ),
            ..ComFault::number(number)
        },
    )
}

#[derive(Clone, Copy, Default)]
enum Charset {
    #[default]
    Unicode,
    UnicodeBigEndian,
    Utf8,
    Utf7,
    Ascii,
    /// A Windows code page.
    CodePage(u16),
}

impl Charset {
    /// The charset of an Internet name (Excel takes these, c4; ISO 8859-1 is Windows-1252 there).
    fn named(name: &str) -> Option<Self> {
        let page = match name.to_ascii_lowercase().as_str() {
            "unicode" | "utf-16" | "utf-16le" | "unicodefffe" => return Some(Self::Unicode),
            "utf-16be" => return Some(Self::UnicodeBigEndian),
            "utf-8" => return Some(Self::Utf8),
            "utf-7" => return Some(Self::Utf7),
            "us-ascii" | "ascii" => return Some(Self::Ascii),
            "iso-8859-1" | "x-user-defined" | "_autodetect_all" => 1252,
            "shift_jis" | "_autodetect" => 932,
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
                    28590 + Some(part).filter(|part| matches!(part, 2..=9 | 13 | 15))?
                }
            }
        };
        ansi::is_supported_codepage(page).then_some(Self::CodePage(page))
    }

    /// The byte order mark a text stream in this charset starts with.
    fn marker(self) -> &'static [u8] {
        match self {
            Self::Unicode => &[0xFF, 0xFE],
            Self::Utf8 => &[0xEF, 0xBB, 0xBF],
            _ => &[],
        }
    }

    /// `units` in this charset's bytes; a character it does not have is the nearest one it has,
    /// or a question mark.
    fn encode(self, units: &[u16]) -> Vec<u8> {
        match self {
            Self::Unicode => units.iter().flat_map(|unit| unit.to_le_bytes()).collect(),
            Self::UnicodeBigEndian => units.iter().flat_map(|unit| unit.to_be_bytes()).collect(),
            Self::Utf8 => String::from_utf16_lossy(units).into_bytes(),
            Self::Utf7 => utf7_encode(units),
            // Any code page has the same nearest ASCII character.
            Self::Ascii => units
                .iter()
                .map(|&unit| match Self::CodePage(932).encode(&[unit])[..] {
                    [byte @ 0..0x80] => byte,
                    _ => b'?',
                })
                .collect(),
            Self::CodePage(page) => {
                let text = String::from_utf16_lossy(units);
                ansi::encode_codepage(&text, page, true, b"?")
                    .map(|(bytes, _)| bytes)
                    .unwrap_or_default()
            }
        }
    }

    /// Decode up to `limit` UTF-16 units and report how many input bytes they used.
    fn decode(self, data: &[u8], limit: usize) -> Result<(Vec<u16>, usize), ()> {
        match self {
            Self::Unicode | Self::UnicodeBigEndian => {
                let (chunks, _) = data.as_chunks::<2>();
                let unit = if matches!(self, Self::Unicode) {
                    u16::from_le_bytes
                } else {
                    u16::from_be_bytes
                };
                let units: Vec<u16> = chunks.iter().copied().map(unit).take(limit).collect();
                // An odd byte at the end is no character.
                let used = if limit > chunks.len() {
                    data.len()
                } else {
                    units.len() * 2
                };
                Ok((units, used))
            }
            Self::Utf8 => {
                if limit == usize::MAX && starts_with_utf8_continuation(data) {
                    let units = String::from_utf8_lossy(data).encode_utf16().collect();
                    return Ok((units, data.len()));
                }
                let text = match std::str::from_utf8(data) {
                    Ok(text) => text,
                    // A character cut off at the end is dropped, or is all there is (c4).
                    Err(error) if error.error_len().is_none() => {
                        let text = str::from_utf8(&data[..error.valid_up_to()]).unwrap_or_default();
                        if text.is_empty() {
                            return Ok((vec![0xFFFD], data.len()));
                        }
                        text
                    }
                    Err(_) => return Err(()),
                };
                let (mut units, mut used) = (Vec::new(), 0);
                for character in text.chars() {
                    if units.len() >= limit {
                        break;
                    }
                    units.extend_from_slice(character.encode_utf16(&mut [0; 2]));
                    used += character.len_utf8();
                }
                if units.len() > limit {
                    // ADO stops one byte before the end of the four-byte scalar when
                    // the caller requests only its high surrogate (Excel build 20625).
                    units.truncate(limit);
                    used -= 1;
                } else if used == text.len() {
                    used = data.len();
                }
                Ok((units, used))
            }
            Self::Utf7 => {
                let mut units = utf7_decode(data);
                let used = if units.len() <= limit {
                    data.len()
                } else {
                    units.truncate(limit);
                    // ADO advances by the width of the recoded prefix. Its next
                    // read starts again in direct mode (Excel build 20625).
                    utf7_encode(&units).len().min(data.len())
                };
                Ok((units, used))
            }
            Self::Ascii => {
                let data = &data[..data.len().min(limit)];
                let units = data.iter().map(|byte| u16::from(byte & 0x7F)).collect();
                Ok((units, data.len()))
            }
            Self::CodePage(page) => ansi::decode_codepage_prefix(data, page, limit).ok_or(()),
        }
    }

    /// The width of the stored code units (separators are searched on unit boundaries).
    fn unit_bytes(self) -> usize {
        match self {
            Self::Unicode | Self::UnicodeBigEndian => 2,
            _ => 1,
        }
    }
}

const BASE64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// UTF-7 (RFC 2152): a run of other characters is `+`, their UTF-16 in base 64, and `-`.
fn utf7_encode(units: &[u16]) -> Vec<u8> {
    let direct = |unit: u16| {
        u8::try_from(unit)
            .is_ok_and(|byte| byte.is_ascii_alphanumeric() || b"'(),-./:? \t\r\n".contains(&byte))
    };
    let mut out = Vec::new();
    for run in units.chunk_by(|&a, &b| direct(a) == direct(b)) {
        if direct(run[0]) {
            out.extend(run.iter().map(|&unit| unit as u8));
            continue;
        }
        for run in run.split_inclusive(|&unit| unit == u16::from(b'+')) {
            let (run, plus) = match run.split_last() {
                Some((&0x2B, run)) => (run, true),
                _ => (run, false),
            };
            if !run.is_empty() {
                out.push(b'+');
                let (mut bits, mut held) = (0_u32, 0);
                for &unit in run {
                    (bits, held) = (bits << 16 | u32::from(unit), held + 16);
                    while held >= 6 {
                        held -= 6;
                        out.push(BASE64[(bits >> held & 63) as usize]);
                    }
                }
                if held > 0 {
                    out.push(BASE64[(bits << (6 - held) & 63) as usize]);
                }
                out.push(b'-');
            }
            if plus {
                out.extend(b"+-");
            }
        }
    }
    out
}

fn utf7_decode(data: &[u8]) -> Vec<u16> {
    let mut out = Vec::new();
    let mut data = data.iter().copied().peekable();
    while let Some(byte) = data.next() {
        if byte != b'+' {
            out.push(u16::from(byte));
            continue;
        }
        if data.next_if_eq(&b'-').is_some() {
            out.push(u16::from(b'+'));
            continue;
        }
        let (mut bits, mut held) = (0_u32, 0);
        while let Some(digit) = data
            .peek()
            .and_then(|&byte| BASE64.iter().position(|&digit| digit == byte))
        {
            data.next();
            (bits, held) = (bits << 6 | digit as u32, held + 6);
            if held >= 16 {
                held -= 16;
                out.push((bits >> held) as u16);
            }
        }
        data.next_if_eq(&b'-');
    }
    out
}

fn starts_with_utf8_continuation(data: &[u8]) -> bool {
    matches!(data.first(), Some(0x80..=0xBF))
}

/// A value for `Mode`: adModeRead (1), adModeWrite (2) and the share modes: 4, 8, both, 16 or 16
/// and 4; anything else is an error (Excel, c4 and adocopy).
fn connect_mode(host: &StandardHostServices, mode: i32) -> HalResult<i32> {
    if mode & !0x1F == 0 && mode & 0x18 != 0x18 {
        Ok(mode)
    } else {
        Err(ado_error(host, 3001))
    }
}

/// The members of a Stream object; a closed one knows them too.
const MEMBERS: [&str; 21] = [
    "cancel",
    "charset",
    "close",
    "copyto",
    "eos",
    "flush",
    "lineseparator",
    "loadfromfile",
    "mode",
    "open",
    "position",
    "read",
    "readtext",
    "savetofile",
    "seteos",
    "size",
    "skipline",
    "state",
    "type",
    "write",
    "writetext",
];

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
                let name = self.charset_name.as_deref().unwrap_or("Unicode");
                return Ok(Variant::from_string(name));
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
                let label = label.as_str();
                self.charset = Charset::named(&label).ok_or_else(|| ado_error(host, 3001))?;
                self.charset_name =
                    (!matches!(self.charset, Charset::Unicode)).then(|| label.to_string());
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
                    if let Some(url) = source.and_then(Variant::as_bstr) {
                        authorize_host_operation(
                            Capability::Network,
                            "ado_stream_open_source",
                            &url.as_str(),
                        )?;
                    }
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
        if !MEMBERS.contains(&member) {
            return Err(fault(host, 438));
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
                if position > self.contents.len() && self.read_only() {
                    return Err(ado_error(host, INVALID_ARGUMENT));
                }
                self.grow(host, position)?;
                self.position = position;
            }
            // Excel takes it of a stream opened read only (c4).
            ("seteos", false) if args.is_empty() => self.contents.truncate(self.position),
            // Nothing is buffered for an underlying object and no call is pending: the stream
            // is in memory.
            ("flush" | "cancel", false) if args.is_empty() => {}
            ("skipline", false) if !self.binary && args.is_empty() => self.skip_line(),
            ("skipline", false) => return Err(ado_error(host, 3219)),
            ("copyto", false) => return self.copy_to(host, args),
            ("write", false) if self.binary || self.contents.is_empty() => {
                let [value] = ordered_arguments(host, args, ["buffer"])?;
                let array = value.ok_or_else(|| fault(host, 449))?;
                let data = byte_array(array).ok_or_else(|| ado_error(host, 3001))?;
                self.write(host, &data)?;
                self.binary = true;
            }
            ("read", false) if self.binary => {
                let [count] = ordered_arguments(host, args, ["numbytes"])?;
                let count = long_arg(host, count, -1)?;
                self.check_readable(host)?;
                let data = &self.contents[self.position..];
                let count = match count {
                    -1 => data.len(),
                    0.. => data.len().min(count as usize),
                    _ => return Err(ado_error(host, 3001)),
                };
                if count == 0 {
                    return Ok(Variant::null());
                }
                let array = byte_variant(host, &data[..count])?;
                self.position += count;
                return Ok(array);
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
                let limit = match count {
                    -1 | -2 => usize::MAX,
                    0.. => count as usize,
                    _ => return Err(ado_error(host, 3001)),
                };
                let chunk = self.text_chunk(host, limit, count == -2)?;
                self.position += chunk.bytes;
                // Excel returns an empty string at the end (adocopy).
                return Ok(Variant::from_utf16_units(&chunk.units));
            }
            ("loadfromfile", false) => {
                let [filename] = ordered_arguments(host, args, ["filename"])?;
                let path = com_file_path(host, filename, "ado_stream_load", false)?;
                if self.read_only() {
                    return Err(ado_error(host, 3219));
                }
                let contents = host.files.read(&path).map_err(|_| ado_error(host, 3002))?;
                if contents.len() > i32::MAX as usize {
                    return Err(fault(host, 3734));
                }
                self.contents = contents;
                self.position = 0;
            }
            ("savetofile", false) => {
                let [filename, options] = ordered_arguments(host, args, ["filename", "options"])?;
                let path = com_file_path(host, filename, "ado_stream_save", true)?;
                let opening = match long_arg(host, options, 1)? {
                    1 => Opening::New,
                    2 => Opening::Start { create: true },
                    _ => return Err(ado_error(host, 3001)),
                };
                host.files
                    .open_stream(&path, opening, host.file_time())
                    .and_then(|mut file| file.write(&self.contents, host.file_time()))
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

    fn text_chunk(
        &mut self,
        host: &StandardHostServices,
        limit: usize,
        read_line: bool,
    ) -> HalResult<TextChunk> {
        let (data, skipped) = self.text_from_position();
        if limit == 0 {
            return Ok(TextChunk {
                units: Vec::new(),
                bytes: skipped,
            });
        }
        if matches!(self.charset, Charset::Utf8)
            && limit != usize::MAX
            && starts_with_utf8_continuation(data)
        {
            // A bounded read from the trailing byte of a split pair fails at EOS.
            self.position = self.contents.len();
            return Err(ado_error(host, INVALID_ARGUMENT));
        }
        let line = read_line.then(|| self.line(data));
        let (units, used) = self
            .charset
            .decode(line.map_or(data, |(line, _)| line), limit)
            .map_err(|()| ado_error(host, INVALID_ARGUMENT))?;
        Ok(TextChunk {
            units,
            bytes: skipped + line.map_or(used, |(_, taken)| taken),
        })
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
        // The stream itself, borrowed already: it stays as it is (Excel, c4).
        let Ok(mut target) = target.try_borrow_mut() else {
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
            let chunk = self.text_chunk(host, limit, false)?;
            target.write_text(host, &chunk.units)?;
            self.position += chunk.bytes;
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

    fn read_only(&self) -> bool {
        self.mode & 3 == 1
    }

    fn check_writable(&self, host: &StandardHostServices) -> HalResult<()> {
        if self.read_only() {
            return Err(ado_error(host, ACCESS_DENIED));
        }
        Ok(())
    }

    fn check_readable(&self, host: &StandardHostServices) -> HalResult<()> {
        if self.mode & 3 == 2 {
            return Err(ado_error(host, 3219));
        }
        Ok(())
    }

    /// What is left to read, for an object that reads the stream as bytes; `None` when it cannot
    /// be read.
    pub(super) fn take_rest(&mut self) -> Option<Vec<u8>> {
        if !self.open || self.mode & 3 == 2 {
            return None;
        }
        let rest = self.contents[self.position..].to_vec();
        self.position = self.contents.len();
        Some(rest)
    }

    /// Writes bytes at the position, for an object that writes itself to the stream.
    pub(super) fn put_bytes(&mut self, host: &StandardHostServices, data: &[u8]) -> HalResult<()> {
        if !self.open {
            return Err(ado_error(host, 3704));
        }
        self.write(host, data)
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{HalProfileId, HostPolicy};
    use std::cell::RefCell;

    fn host() -> StandardHostServices {
        StandardHostServices::new(HalProfileId::Linux, HostPolicy::native())
    }

    fn text_stream(charset: Charset, contents: &[u8]) -> AdoStream {
        AdoStream {
            charset,
            contents: contents.to_vec(),
            open: true,
            ..Default::default()
        }
    }

    fn argument(value: Variant) -> DynamicCallArg {
        DynamicCallArg {
            value: Some(value.into()),
            name: None,
            by_ref: None,
        }
    }

    fn read_text(
        host: &StandardHostServices,
        stream: &mut AdoStream,
        count: i32,
    ) -> HalResult<Variant> {
        stream.call(
            host,
            "readtext",
            false,
            &[argument(Variant::from_i32(count))],
        )
    }

    fn read_units(host: &StandardHostServices, stream: &mut AdoStream, count: i32) -> Vec<u16> {
        read_text(host, stream, count)
            .unwrap()
            .as_bstr()
            .unwrap()
            .payload_units()
            .to_vec()
    }

    fn copy_text(
        host: &StandardHostServices,
        source: &mut AdoStream,
        count: i32,
    ) -> (HalResult<Variant>, Vec<u16>, usize) {
        let destination =
            BuiltinObject::AdoStream(RefCell::new(text_stream(Charset::Unicode, &[])))
                .retain(host)
                .unwrap();
        let object = destination
            .as_object_ref()
            .unwrap()
            .local_state::<BuiltinObject>()
            .unwrap();
        let result = source.call(
            host,
            "copyto",
            false,
            &[argument(destination), argument(Variant::from_i32(count))],
        );
        let BuiltinObject::AdoStream(target) = &*object else {
            panic!("expected an ADO stream");
        };
        let mut target = target.borrow_mut();
        target.position = 0;
        let size = target.contents.len();
        (result, read_units(host, &mut target, -1), size)
    }

    #[test]
    fn ado_partial_utf7_restarts_in_direct_mode_at_the_next_byte() {
        let host = host();
        let fixture = b"+AOkA6Q-X";
        let mut source = text_stream(Charset::Utf7, fixture);
        assert_eq!(read_units(&host, &mut source, 1), [0xE9]);
        assert_eq!(source.position, 5);
        assert!(read_units(&host, &mut source, 0).is_empty());
        assert_eq!(source.position, 5);
        assert_eq!(read_units(&host, &mut source, 1), [0x36]);
        assert_eq!(source.position, 6);
        assert_eq!(read_units(&host, &mut source, 1), [0x51]);
        assert_eq!(source.position, 7);

        source
            .call(&host, "position", true, &[argument(Variant::from_i32(0))])
            .unwrap();
        assert_eq!(read_units(&host, &mut source, 1), [0xE9]);
        let (result, units, _) = copy_text(&host, &mut source, 1);
        result.unwrap();
        assert_eq!(units, [0x36]);
        assert_eq!(source.position, 6);
        assert_eq!(read_units(&host, &mut source, 1), [0x51]);

        source.position = 0;
        assert_eq!(read_units(&host, &mut source, 2), [0xE9, 0xE9]);
        assert_eq!(source.position, 8);
        assert_eq!(read_units(&host, &mut source, 1), [0x58]);
        source.position = 0;
        assert_eq!(read_units(&host, &mut source, -1), [0xE9, 0xE9, 0x58]);

        let mut source = text_stream(Charset::Utf7, b"a+AOk-b");
        assert_eq!(read_units(&host, &mut source, 1), [0x61]);
        assert_eq!(source.position, 1);
        assert_eq!(read_units(&host, &mut source, 1), [0xE9]);
        assert_eq!(source.position, 6);
        assert_eq!(read_units(&host, &mut source, 1), [0x62]);
    }

    #[test]
    fn ado_partial_utf8_stops_inside_the_pair_and_matches_subsequent_read_modes() {
        let host = host();
        let mut source = text_stream(Charset::Utf8, b"\xEF\xBB\xBF\xF0\x9F\x98\x80");
        assert_eq!(read_units(&host, &mut source, 1), [0xD83D]);
        assert_eq!(source.position, 6);
        assert!(read_units(&host, &mut source, 0).is_empty());
        assert_eq!(source.position, 6);
        let error = read_text(&host, &mut source, 1).unwrap_err();
        assert_eq!(error.host_error_code, Some(INVALID_ARGUMENT));
        assert_eq!(source.position, 7);
        assert!(read_units(&host, &mut source, 1).is_empty());

        source.position = 0;
        assert_eq!(read_units(&host, &mut source, 2), [0xD83D, 0xDE00]);
        assert_eq!(source.position, 7);

        let mut source = text_stream(Charset::Utf8, b"\xEF\xBB\xBF\xF0\x9F\x98\x80X");
        for count in [1, 2, -1] {
            source.position = 0;
            assert_eq!(read_units(&host, &mut source, 1), [0xD83D]);
            let (result, units, size) = copy_text(&host, &mut source, count);
            if count == -1 {
                result.unwrap();
                assert_eq!(units, [0xFFFD, 0x58]);
            } else {
                assert_eq!(result.unwrap_err().host_error_code, Some(INVALID_ARGUMENT));
                assert!(units.is_empty());
                assert_eq!(size, 0);
            }
            assert_eq!(source.position, 8);
        }
        for count in [-1, -2] {
            source.position = 0;
            assert_eq!(read_units(&host, &mut source, 1), [0xD83D]);
            assert_eq!(read_units(&host, &mut source, count), [0xFFFD, 0x58]);
        }
    }
}
