//! Positions and ranges between the protocol and the language service.
//!
//! The language service counts byte offsets into a module's text. The
//! protocol counts UTF-16 code units (or bytes, under the `utf-8` encoding),
//! with 1-based lines and columns.

use calcvba_language_service::{LineIndex, Position, TextRange};
use serde_json::{Value, json};

/// What `column` and `offset` count.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Encoding {
    #[default]
    Utf16,
    Utf8,
}

impl Encoding {
    pub(crate) fn parse(text: &str) -> Option<Self> {
        match text.to_ascii_lowercase().as_str() {
            "utf-16" | "utf16" => Some(Encoding::Utf16),
            "utf-8" | "utf8" => Some(Encoding::Utf8),
            _ => None,
        }
    }

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Encoding::Utf16 => "utf-16",
            Encoding::Utf8 => "utf-8",
        }
    }
}

/// Why a position could not be read.
pub(crate) enum PositionError {
    /// Neither `offset` nor `line` and `column`.
    Malformed,
    /// Past the end of the text, or not on a character boundary.
    OutOfRange,
}

/// The byte offset a protocol position names.
pub(crate) fn offset_of(
    index: &LineIndex,
    text: &str,
    encoding: Encoding,
    position: &Value,
) -> Result<u32, PositionError> {
    if let Some(offset) = position.get("offset").and_then(Value::as_u64) {
        let offset = u32::try_from(offset).map_err(|_| PositionError::OutOfRange)?;
        return match encoding {
            Encoding::Utf8 => {
                if offset as usize > text.len() || !text.is_char_boundary(offset as usize) {
                    Err(PositionError::OutOfRange)
                } else {
                    Ok(offset)
                }
            }
            Encoding::Utf16 => {
                let end = index.utf16_offset(text.len() as u32);
                if offset > end {
                    return Err(PositionError::OutOfRange);
                }
                Ok(index.offset_of_utf16(offset))
            }
        };
    }
    let line = position.get("line").and_then(Value::as_u64);
    let column = position.get("column").and_then(Value::as_u64);
    let (Some(line), Some(column)) = (line, column) else {
        return Err(PositionError::Malformed);
    };
    if line == 0 || column == 0 {
        return Err(PositionError::OutOfRange);
    }
    let line = u32::try_from(line - 1).map_err(|_| PositionError::OutOfRange)?;
    let column = u32::try_from(column - 1).map_err(|_| PositionError::OutOfRange)?;
    let range = index.line_range(line).ok_or(PositionError::OutOfRange)?;
    match encoding {
        Encoding::Utf16 => {
            let offset = index.offset(Position::new(line, column));
            if index.position(offset).character < column {
                return Err(PositionError::OutOfRange);
            }
            Ok(offset)
        }
        Encoding::Utf8 => {
            if column > range.end - range.start {
                return Err(PositionError::OutOfRange);
            }
            let offset = range.start + column;
            if !text.is_char_boundary(offset as usize) {
                return Err(PositionError::OutOfRange);
            }
            Ok(offset)
        }
    }
}

/// A protocol position for a byte offset: 1-based line and column, and the
/// offset, in the session's encoding.
pub(crate) fn position_json(index: &LineIndex, encoding: Encoding, offset: u32) -> Value {
    let position = index.position(offset);
    match encoding {
        Encoding::Utf16 => json!({
            "line": position.line + 1,
            "column": position.character + 1,
            "offset": index.utf16_offset(offset),
        }),
        Encoding::Utf8 => {
            let start = index
                .line_range(position.line)
                .map_or(0, |range| range.start);
            json!({
                "line": position.line + 1,
                "column": offset.saturating_sub(start) + 1,
                "offset": offset,
            })
        }
    }
}

pub(crate) fn range_json(index: &LineIndex, encoding: Encoding, range: TextRange) -> Value {
    json!({
        "start": position_json(index, encoding, range.start),
        "end": position_json(index, encoding, range.end),
    })
}
