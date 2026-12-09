use std::fs::{self, OpenOptions};
use std::io::Write;

use calcvba_com::DynamicCallArg;
use calcvba_runtime::{
    ObjectRefExt, VarType, Variant, safe_array::SafeArray, variant_to_vba_string,
};

use super::{
    BuiltinObject, com_file_error, com_file_path, fault, ordered_arguments, text_stream::long_arg,
};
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
    /// `Mode`: adModeUnknown (0), the in-memory default, or adModeReadWrite (3).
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
/// (dc-8svfs.8, vpt1 RUN-ON-WINDOWS 10).
fn refused(host: &StandardHostServices, operation: &'static str) -> HalError {
    host.unsupported(CapabilityId::ComActivationDispatch, operation)
}

#[derive(Clone, Copy, Default)]
enum Charset {
    #[default]
    Unicode,
    Utf8,
}

impl Charset {
    fn name(self) -> &'static str {
        match self {
            Self::Unicode => "Unicode",
            Self::Utf8 => "utf-8",
        }
    }

    fn marker(self) -> &'static [u8] {
        match self {
            Self::Unicode => &[0xFF, 0xFE],
            Self::Utf8 => &[0xEF, 0xBB, 0xBF],
        }
    }

    /// `units` in this charset's bytes.
    fn encode(self, units: &[u16]) -> Vec<u8> {
        match self {
            Self::Unicode => units.iter().flat_map(|unit| unit.to_le_bytes()).collect(),
            Self::Utf8 => String::from_utf16_lossy(units).into_bytes(),
        }
    }

    /// The width of the stored code units (separators are searched on unit boundaries).
    fn unit_bytes(self) -> usize {
        match self {
            Self::Unicode => 2,
            Self::Utf8 => 1,
        }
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
                    _ => return Err(fault(host, 3001)),
                };
                return Ok(Variant::empty());
            }
            ("charset", true) if self.position == 0 => {
                let [value] = ordered_arguments(host, args, [""])?;
                let value = value.ok_or_else(|| fault(host, 449))?;
                let label = variant_to_vba_string(value).map_err(|_| fault(host, 3001))?;
                self.charset = match label.as_str().to_ascii_lowercase().as_str() {
                    "unicode" | "utf-16" | "utf-16le" => Charset::Unicode,
                    "utf-8" => Charset::Utf8,
                    _ => return Err(fault(host, 3001)),
                };
                return Ok(Variant::empty());
            }
            ("mode", false) if args.is_empty() => return Ok(Variant::from_i32(self.mode)),
            // Read/write while closed, read-only while open. Of ConnectModeEnum only the values
            // that mean nothing more for an in-memory stream are known here.
            ("mode", true) if !self.open => {
                let [value] = ordered_arguments(host, args, [""])?;
                self.mode = match long_arg(host, value, 0)? {
                    mode @ (0 | 3) => mode,
                    _ => return Err(refused(host, "ado_stream_mode")),
                };
                return Ok(Variant::empty());
            }
            ("mode", true) => return Err(refused(host, "ado_stream_mode")),
            ("open", false) if args.is_empty() => {
                if self.open {
                    return Err(fault(host, 3705));
                }
                self.open = true;
                return Ok(Variant::empty());
            }
            _ => {}
        }
        if !self.open {
            return Err(fault(host, 3704));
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
                let position =
                    usize::try_from(long_arg(host, value, -1)?).map_err(|_| fault(host, 3001))?;
                self.grow(host, position)?;
                self.position = position;
            }
            ("seteos", false) if args.is_empty() => self.contents.truncate(self.position),
            // Nothing is buffered for an underlying object: the stream is in memory.
            ("flush", false) if args.is_empty() => {}
            ("lineseparator", false) if args.is_empty() => {
                return Ok(Variant::from_i32(self.line_separator.value()));
            }
            ("lineseparator", true) => {
                let [value] = ordered_arguments(host, args, [""])?;
                self.line_separator = match long_arg(host, value, -1)? {
                    -1 => LineSeparator::CrLf,
                    10 => LineSeparator::Lf,
                    13 => LineSeparator::Cr,
                    _ => return Err(refused(host, "ado_stream_line_separator")),
                };
            }
            ("skipline", false) if !self.binary && args.is_empty() => self.skip_line(),
            ("skipline", false) => return Err(refused(host, "ado_stream_skip_line")),
            ("copyto", false) => return self.copy_to(host, args),
            ("write", false) if self.binary || self.contents.is_empty() => {
                let [value] = ordered_arguments(host, args, ["buffer"])?;
                let array = value.ok_or_else(|| fault(host, 449))?;
                let (bounds, length) = array
                    .safearray_bounds_len()
                    .ok_or_else(|| fault(host, 3001))?;
                if bounds.len() != 1 || array.array_element_vartype() != Some(VarType::Byte as u16)
                {
                    return Err(fault(host, 3001));
                }
                let data: Vec<u8> = (0..length)
                    .map(|index| {
                        array
                            .safearray_element(index)
                            .and_then(Result::ok)
                            .and_then(|byte| byte.as_u8())
                            .ok_or_else(|| fault(host, 3001))
                    })
                    .collect::<HalResult<_>>()?;
                self.write(host, &data)?;
                self.binary = true;
            }
            ("read", false) if self.binary => {
                let [count] = ordered_arguments(host, args, ["numbytes"])?;
                let count = long_arg(host, count, -1)?;
                let data = &self.contents[self.position..];
                if data.is_empty() {
                    return Ok(Variant::null());
                }
                let count = match count {
                    -1 => data.len(),
                    0.. => data.len().min(count as usize),
                    _ => return Err(fault(host, 3001)),
                };
                let array = SafeArray::from_typed_variants(
                    VarType::Byte as u16,
                    data[..count]
                        .iter()
                        .copied()
                        .map(Variant::from_u8)
                        .collect(),
                )
                .map_err(|_| fault(host, 3001))?;
                self.position += count;
                return Ok(Variant::from_safearray(array));
            }
            ("writetext", false) if !self.binary => {
                let [value, options] = ordered_arguments(host, args, ["data", "options"])?;
                let value = value.ok_or_else(|| fault(host, 449))?;
                let text = variant_to_vba_string(value).map_err(|_| fault(host, 3001))?;
                let mut units = text.payload_units().to_vec();
                match long_arg(host, options, 0)? {
                    0 => {}
                    1 => units.extend([13, 10]),
                    _ => return Err(fault(host, 3001)),
                }
                let mut data = if self.position == 0 {
                    self.charset.marker().to_vec()
                } else {
                    Vec::new()
                };
                match self.charset {
                    Charset::Unicode => data.extend(units.into_iter().flat_map(u16::to_le_bytes)),
                    Charset::Utf8 => {
                        let text = String::from_utf16(&units).map_err(|_| fault(host, 3001))?;
                        data.extend(text.bytes());
                    }
                }
                self.write(host, &data)?;
            }
            ("readtext", false) if !self.binary => {
                let [count] = ordered_arguments(host, args, ["numchars"])?;
                let count = long_arg(host, count, -1)?;
                // adReadLine (-2): whether the separator is returned or consumed is not in the
                // reference.
                if count == -2 {
                    return Err(refused(host, "ado_stream_read_line"));
                }
                if count < -1 {
                    return Err(fault(host, 3001));
                }
                let (data, skipped) = self.text_from_position();
                // "If there are no characters left to read, a variant whose value is null is
                // returned."
                if data.is_empty() {
                    self.position += skipped;
                    return Ok(Variant::null());
                }
                let (units, used) = match self.charset {
                    Charset::Unicode => {
                        let (chunks, remainder) = data.as_chunks::<2>();
                        if !remainder.is_empty() {
                            return Err(fault(host, 3001));
                        }
                        let units = chunks.iter().copied().map(u16::from_le_bytes);
                        let units: Vec<u16> = units
                            .take(if count == -1 {
                                usize::MAX
                            } else {
                                count as usize
                            })
                            .collect();
                        let used = units.len() * 2;
                        (units, used)
                    }
                    Charset::Utf8 => {
                        let text = std::str::from_utf8(data).map_err(|_| fault(host, 3001))?;
                        let used = if count == -1 {
                            data.len()
                        } else {
                            text.char_indices()
                                .nth(count as usize)
                                .map_or(data.len(), |(index, _)| index)
                        };
                        (text[..used].encode_utf16().collect(), used)
                    }
                };
                self.position += skipped + used;
                return Ok(Variant::from_utf16_units(&units));
            }
            ("loadfromfile", false) => {
                let [filename] = ordered_arguments(host, args, ["filename"])?;
                let path = com_file_path(host, filename, "ado_stream_load", false)?;
                let contents = fs::read(&path)
                    .map_err(|error| com_file_error(host, "ado_stream_load", &path, error))?;
                if contents.len() > i32::MAX as usize {
                    return Err(fault(host, 3734));
                }
                self.contents = contents;
                self.position = 0;
            }
            ("savetofile", false) => {
                let [filename, options] =
                    ordered_arguments(host, args, ["filename", "saveoptions"])?;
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
                    _ => return Err(fault(host, 3001)),
                }
                file_options
                    .open(&path)
                    .and_then(|mut file| file.write_all(&self.contents))
                    .map_err(|error| com_file_error(host, "ado_stream_save", &path, error))?;
                self.position = 0;
            }
            ("type" | "charset" | "read" | "readtext" | "write" | "writetext", _) => {
                return Err(fault(host, 3219));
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

    /// SkipLine: "All characters up to and including the next line separator are skipped";
    /// past the last separator the position stays at EOS.
    fn skip_line(&mut self) {
        let (data, skipped) = self.text_from_position();
        let separator = self.charset.encode(self.line_separator.units());
        let step = self.charset.unit_bytes();
        let end = (0..data.len())
            .step_by(step)
            .find(|&offset| data[offset..].starts_with(&separator))
            .map_or(data.len(), |offset| offset + separator.len());
        self.position += skipped + end;
    }

    /// CopyTo: the bytes from the current position into an open destination stream at its
    /// position, which then follows the last byte copied. Text copies into a binary stream
    /// whole; character counts, text destinations and charset translation are not known here.
    fn copy_to(
        &mut self,
        host: &StandardHostServices,
        args: &[calcvba_com::DynamicCallArg],
    ) -> HalResult<Variant> {
        let [destination, count] = ordered_arguments(host, args, ["deststream", "numchars"])?;
        let destination = destination.ok_or_else(|| fault(host, 449))?;
        let count = long_arg(host, count, -1)?;
        let object = destination
            .as_object_ref()
            .and_then(|object| object.local_state::<BuiltinObject>())
            .ok_or_else(|| refused(host, "ado_stream_copy_to"))?;
        let BuiltinObject::AdoStream(target) = &*object else {
            return Err(refused(host, "ado_stream_copy_to"));
        };
        // The same stream as its own destination is borrowed already.
        let mut target = target
            .try_borrow_mut()
            .map_err(|_| refused(host, "ado_stream_copy_to"))?;
        if !target.open || !target.binary || (!self.binary && count != -1) {
            return Err(refused(host, "ado_stream_copy_to"));
        }
        let available = self.contents.len() - self.position;
        let length = match count {
            -1 => available,
            0.. => available.min(count as usize),
            _ => return Err(refused(host, "ado_stream_copy_to")),
        };
        let end = self.position + length;
        target.write(host, &self.contents[self.position..end])?;
        self.position = end;
        Ok(Variant::empty())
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
