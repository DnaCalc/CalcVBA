use calcvba_com::DynamicCallArg;
use calcvba_runtime::ansi::{ansi_decode_units, ansi_encode_units};
use calcvba_runtime::{VarType, Variant, coerce::coerce_to, variant_to_vba_string};

use super::{BuiltinObject, com_file_error, com_file_path, fault, ordered_arguments};
use crate::adapters::standard::StandardHostServices;
use crate::adapters::standard::local_fs::{Opening, WriteStream};
use crate::{Capability, HalResult, capability::authorize_host_operation};

pub(in crate::adapters::standard) enum TextStream {
    Input {
        units: Vec<u16>,
        offset: usize,
    },
    Output {
        file: WriteStream,
        path: std::path::PathBuf,
        unicode: bool,
        /// Line and Column after what has been written.
        position: Position,
    },
    Closed,
}

/// A stream position as Line and Column count it: an LF ends a line, with or without a CR
/// before it, and every other character, a CR included, is one column (Excel 16.0.20625,
/// portable-host-shm1/tstream).
#[derive(Clone, Copy)]
pub(in crate::adapters::standard) struct Position {
    line: i32,
    column: i32,
}

impl Position {
    /// Before anything is read or written: line 1, column 1.
    const START: Self = Self { line: 1, column: 1 };

    fn advance(mut self, units: &[u16]) -> Self {
        for &unit in units {
            if unit == 10 {
                self.line = self.line.saturating_add(1);
                self.column = 1;
            } else {
                self.column = self.column.saturating_add(1);
            }
        }
        self
    }
}

/// The line at the start of `units`, and its length with the CR LF or LF that ends it. A CR
/// alone ends no line, as it does not in Line, Column and AtEndOfLine.
fn first_line(units: &[u16]) -> (&[u16], usize) {
    let end = units
        .iter()
        .position(|&unit| unit == 10)
        .unwrap_or(units.len());
    let taken = (end + 1).min(units.len());
    let text = match units[..end].split_last() {
        Some((13, text)) if end < units.len() => text,
        _ => &units[..end],
    };
    (text, taken)
}

const READING: &[&str] = &[
    "read",
    "readall",
    "readline",
    "skip",
    "skipline",
    "atendofline",
    "atendofstream",
];
const WRITING: &[&str] = &["write", "writeline", "writeblanklines"];

impl TextStream {
    pub(super) fn create(
        host: &StandardHostServices,
        args: &[DynamicCallArg],
    ) -> HalResult<Variant> {
        let [filename, overwrite, unicode] =
            ordered_arguments(host, args, ["filename", "overwrite", "unicode"])?;
        let file_path = com_file_path(host, filename, "fso_create_text_file", true)?;
        let overwrite = bool_arg(host, overwrite, true)?;
        let unicode = bool_arg(host, unicode, false)?;
        let opening = if overwrite {
            Opening::Start { create: true }
        } else {
            Opening::New
        };
        let mut file = host
            .files
            .open_stream(&file_path, opening, host.file_time())
            .map_err(|error| com_file_error(host, "fso_create_text_file", &file_path, error))?;
        if unicode {
            file.write(&[0xFF, 0xFE], host.file_time())
                .map_err(|error| com_file_error(host, "fso_create_text_file", &file_path, error))?;
        }
        BuiltinObject::TextStream(
            Self::Output {
                file,
                path: file_path,
                unicode,
                position: Position::START,
            }
            .into(),
        )
        .retain(host)
    }

    pub(super) fn open(host: &StandardHostServices, args: &[DynamicCallArg]) -> HalResult<Variant> {
        let [filename, mode, create, format] =
            ordered_arguments(host, args, ["filename", "iomode", "create", "format"])?;
        let mode = long_arg(host, mode, 1)?;
        let create = bool_arg(host, create, false)?;
        let format = long_arg(host, format, 0)?;
        if mode == 1 && create {
            let name = variant_to_vba_string(filename.ok_or_else(|| fault(host, 449))?)
                .map_err(|_| fault(host, 13))?;
            authorize_host_operation(Capability::FsRead, "fso_open_text_file", &name.as_str())?;
        }
        let path = com_file_path(host, filename, "fso_open_text_file", mode != 1 || create)?;
        let unicode = format == -1;
        let stream = match mode {
            1 => {
                let mut data = match host.files.read(&path) {
                    Ok(bytes) => bytes,
                    Err(error) if create && error.kind() == std::io::ErrorKind::NotFound => {
                        host.files
                            .open_stream(&path, Opening::New, host.file_time())
                            .map_err(|error| {
                                com_file_error(host, "fso_open_text_file", &path, error)
                            })?;
                        Vec::new()
                    }
                    Err(error) => {
                        return Err(com_file_error(host, "fso_open_text_file", &path, error));
                    }
                };
                let units = if unicode {
                    if data.starts_with(&[0xFF, 0xFE]) {
                        data.drain(..2);
                    }
                    data.as_chunks::<2>()
                        .0
                        .iter()
                        .copied()
                        .map(u16::from_le_bytes)
                        .collect()
                } else {
                    ansi_decode_units(&data)
                };
                Self::Input { units, offset: 0 }
            }
            2 | 8 => {
                let opening = if mode == 2 {
                    Opening::Start { create }
                } else {
                    Opening::End { create }
                };
                let failed = |error| com_file_error(host, "fso_open_text_file", &path, error);
                let mut file = host
                    .files
                    .open_stream(&path, opening, host.file_time())
                    .map_err(failed)?;
                if unicode && file.is_empty().unwrap_or(true) {
                    file.write(&[0xFF, 0xFE], host.file_time())
                        .map_err(failed)?;
                }
                Self::Output {
                    file,
                    path,
                    unicode,
                    position: Position::START,
                }
            }
            _ => return Err(fault(host, 5)),
        };
        BuiltinObject::TextStream(stream.into()).retain(host)
    }

    pub(super) fn call(
        &mut self,
        host: &StandardHostServices,
        member: &str,
        args: &[DynamicCallArg],
    ) -> HalResult<Variant> {
        if member == "close" && args.is_empty() {
            *self = Self::Closed;
            return Ok(Variant::empty());
        }
        match self {
            // Excel 16.0.20625 (portable-host-shm1/tstream): error 91 after Close, 54 for a
            // member the stream was not opened for, 62 for reading at the end of the file.
            Self::Closed
                if READING.contains(&member)
                    || WRITING.contains(&member)
                    || matches!(member, "line" | "column") =>
            {
                Err(fault(host, 91))
            }
            Self::Input { .. } if WRITING.contains(&member) => Err(fault(host, 54)),
            Self::Output { .. } if READING.contains(&member) => Err(fault(host, 54)),
            Self::Input { units, offset } => match member {
                "readall" if args.is_empty() => {
                    if *offset == units.len() {
                        return Err(fault(host, 62));
                    }
                    let text = Variant::from_utf16_units(&units[*offset..]);
                    *offset = units.len();
                    Ok(text)
                }
                "readline" | "skipline" if args.is_empty() => {
                    let remainder = &units[*offset..];
                    if remainder.is_empty() {
                        return Err(fault(host, 62));
                    }
                    let (line, taken) = first_line(remainder);
                    let text = Variant::from_utf16_units(line);
                    *offset += taken;
                    Ok(if member == "readline" {
                        text
                    } else {
                        Variant::empty()
                    })
                }
                "read" | "skip" => {
                    let [characters] = ordered_arguments(host, args, ["characters"])?;
                    let Some(characters) = characters else {
                        return Err(fault(host, 449));
                    };
                    let count = usize::try_from(long_arg(host, Some(characters), 0)?)
                        .map_err(|_| fault(host, 5))?;
                    if count > 0 && *offset == units.len() {
                        return Err(fault(host, 62));
                    }
                    let end = offset.saturating_add(count).min(units.len());
                    let text = Variant::from_utf16_units(&units[*offset..end]);
                    *offset = end;
                    Ok(if member == "read" {
                        text
                    } else {
                        Variant::empty()
                    })
                }
                "atendofstream" if args.is_empty() => {
                    Ok(Variant::from_bool(*offset == units.len()))
                }
                "atendofline" if args.is_empty() => Ok(Variant::from_bool(matches!(
                    units[*offset..],
                    [] | [10, ..] | [13, 10, ..]
                ))),
                "line" | "column" if args.is_empty() => {
                    let position = Position::START.advance(&units[..*offset]);
                    Ok(Variant::from_i32(if member == "line" {
                        position.line
                    } else {
                        position.column
                    }))
                }
                _ => Err(fault(host, 438)),
            },
            Self::Output { position, .. } if matches!(member, "line" | "column") => {
                Ok(Variant::from_i32(if member == "line" {
                    position.line
                } else {
                    position.column
                }))
            }
            Self::Output {
                file,
                path,
                unicode,
                position,
            } if matches!(member, "write" | "writeline" | "writeblanklines") => {
                authorize_host_operation(
                    Capability::FsWrite,
                    "fso_text_stream_write",
                    &path.to_string_lossy(),
                )?;
                let units = if member == "writeblanklines" {
                    let [lines] = ordered_arguments(host, args, ["lines"])?;
                    let Some(lines) = lines else {
                        return Err(fault(host, 449));
                    };
                    let lines = usize::try_from(long_arg(host, Some(lines), 0)?)
                        .map_err(|_| fault(host, 5))?;
                    // In parts: the count is the macro's, and the text can be larger than memory.
                    const PART: usize = 32_768;
                    let part = [13, 10].repeat(lines.min(PART));
                    for _ in 1..lines.div_ceil(PART) {
                        write_units(host, file, *unicode, &part)?;
                        *position = position.advance(&part);
                    }
                    part[..2 * (lines - lines.saturating_sub(1) / PART * PART)].to_vec()
                } else {
                    let [arg] = ordered_arguments(host, args, ["text"])?;
                    let mut units = match arg {
                        Some(text) => variant_to_vba_string(text)
                            .map_err(|_| fault(host, 13))?
                            .payload_units()
                            .to_vec(),
                        None if member == "writeline" => Vec::new(),
                        None => return Err(fault(host, 449)),
                    };
                    if member == "writeline" {
                        units.extend([13, 10]);
                    }
                    units
                };
                write_units(host, file, *unicode, &units)?;
                *position = position.advance(&units);
                Ok(Variant::empty())
            }
            _ => Err(fault(host, 438)),
        }
    }
}

/// Writes text to an output stream in its encoding.
fn write_units(
    host: &StandardHostServices,
    file: &mut WriteStream,
    unicode: bool,
    units: &[u16],
) -> HalResult<()> {
    let bytes = if unicode {
        units.iter().copied().flat_map(u16::to_le_bytes).collect()
    } else {
        ansi_encode_units(units)
    };
    file.write(&bytes, host.file_time()).map_err(|error| {
        com_file_error(
            host,
            "fso_text_stream_write",
            std::path::Path::new(""),
            error,
        )
    })
}

fn bool_arg(
    host: &StandardHostServices,
    value: Option<&Variant>,
    default: bool,
) -> HalResult<bool> {
    value.map_or(Ok(default), |value| {
        coerce_to(value, VarType::Boolean)
            .ok()
            .and_then(|value| value.as_bool())
            .ok_or_else(|| fault(host, 13))
    })
}

pub(super) fn long_arg(
    host: &StandardHostServices,
    value: Option<&Variant>,
    default: i32,
) -> HalResult<i32> {
    value.map_or(Ok(default), |value| {
        coerce_to(value, VarType::Long)
            .ok()
            .and_then(|value| value.as_i32())
            .ok_or_else(|| fault(host, 13))
    })
}
