use std::fs::{self, File, OpenOptions};
use std::io::Write;

use calcvba_com::DynamicCallArg;
use calcvba_runtime::ansi::{ansi_decode_units, ansi_encode_units};
use calcvba_runtime::{VarType, Variant, coerce::coerce_to, variant_to_vba_string};

use super::{BuiltinObject, com_file_error, com_file_path, fault, ordered_arguments};
use crate::HalResult;
use crate::adapters::standard::StandardHostServices;

pub(in crate::adapters::standard) enum TextStream {
    Input {
        units: Vec<u16>,
        offset: usize,
    },
    Output {
        file: File,
        unicode: bool,
        /// Line and Column after what has been written, and whether it ended in a CR.
        position: Position,
    },
    Closed,
}

/// A stream position as Line and Column count it: each CR, LF or CR LF ends a line.
#[derive(Clone, Copy)]
pub(in crate::adapters::standard) struct Position {
    line: i32,
    column: i32,
    after_cr: bool,
}

impl Position {
    /// Before anything is read or written: line 1, column 1.
    const START: Self = Self {
        line: 1,
        column: 1,
        after_cr: false,
    };

    fn advance(mut self, units: &[u16]) -> Self {
        for &unit in units {
            let after_cr = std::mem::replace(&mut self.after_cr, unit == 13);
            match unit {
                10 if after_cr => {}
                10 | 13 => {
                    self.line = self.line.saturating_add(1);
                    self.column = 1;
                }
                _ => self.column = self.column.saturating_add(1),
            }
        }
        self
    }
}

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
        let mut options = OpenOptions::new();
        options.write(true);
        if overwrite {
            options.create(true).truncate(true);
        } else {
            options.create_new(true);
        }
        let mut file = options
            .open(&file_path)
            .map_err(|error| com_file_error(host, "fso_create_text_file", &file_path, error))?;
        if unicode {
            file.write_all(&[0xFF, 0xFE])
                .map_err(|error| com_file_error(host, "fso_create_text_file", &file_path, error))?;
        }
        BuiltinObject::TextStream(
            Self::Output {
                file,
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
        let path = com_file_path(host, filename, "fso_open_text_file", mode != 1 || create)?;
        let unicode = format == -1;
        let stream = match mode {
            1 => {
                let mut data = match fs::read(&path) {
                    Ok(bytes) => bytes,
                    Err(error) if create && error.kind() == std::io::ErrorKind::NotFound => {
                        File::create_new(&path).map_err(|error| {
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
                let mut options = OpenOptions::new();
                options
                    .create(create)
                    .write(true)
                    .truncate(mode == 2)
                    .append(mode == 8);
                let mut file = options
                    .open(&path)
                    .map_err(|error| com_file_error(host, "fso_open_text_file", &path, error))?;
                if unicode && file.metadata().map(|meta| meta.len()).unwrap_or(0) == 0 {
                    file.write_all(&[0xFF, 0xFE]).map_err(|error| {
                        com_file_error(host, "fso_open_text_file", &path, error)
                    })?;
                }
                Self::Output {
                    file,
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
            Self::Input { units, offset } => match member {
                "readall" if args.is_empty() => {
                    let text = Variant::from_utf16_units(&units[*offset..]);
                    *offset = units.len();
                    Ok(text)
                }
                "readline" | "skipline" if args.is_empty() => {
                    let remainder = &units[*offset..];
                    let end = remainder
                        .iter()
                        .position(|unit| [10, 13].contains(unit))
                        .unwrap_or(remainder.len());
                    let text = Variant::from_utf16_units(&remainder[..end]);
                    let newline = match remainder.get(end..) {
                        Some([13, 10, ..]) => 2,
                        Some([10 | 13, ..]) => 1,
                        _ => 0,
                    };
                    *offset += end + newline;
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
                    units.get(*offset),
                    None | Some(10 | 13)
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
                unicode,
                position,
            } if matches!(member, "write" | "writeline" | "writeblanklines") => {
                let units = if member == "writeblanklines" {
                    let [lines] = ordered_arguments(host, args, ["lines"])?;
                    let Some(lines) = lines else {
                        return Err(fault(host, 449));
                    };
                    let lines = usize::try_from(long_arg(host, Some(lines), 0)?)
                        .map_err(|_| fault(host, 5))?;
                    [13, 10].repeat(lines)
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
                let bytes = if *unicode {
                    units.iter().copied().flat_map(u16::to_le_bytes).collect()
                } else {
                    ansi_encode_units(&units)
                };
                file.write_all(&bytes).map_err(|error| {
                    com_file_error(
                        host,
                        "fso_text_stream_write",
                        std::path::Path::new(""),
                        error,
                    )
                })?;
                *position = position.advance(&units);
                Ok(Variant::empty())
            }
            _ => Err(fault(host, 438)),
        }
    }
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
