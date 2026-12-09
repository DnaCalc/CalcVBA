//! Positions in module text.
//!
//! The compiler reports byte offsets into a module's source. Editors count
//! lines and columns; LSP counts columns in UTF-16 code units. A [`LineIndex`]
//! converts between the two for one revision of a module's text. A line ends at
//! `\n`; a `\r` before it belongs to the line break, not to the line.

/// A zero-based line and UTF-16 column.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Position {
    pub line: u32,
    pub character: u32,
}

impl Position {
    pub fn new(line: u32, character: u32) -> Self {
        Self { line, character }
    }
}

/// A half-open byte range in one module's text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TextRange {
    pub start: u32,
    pub end: u32,
}

impl TextRange {
    pub fn new(start: u32, end: u32) -> Self {
        Self { start, end }
    }

    pub fn len(&self) -> u32 {
        self.end - self.start
    }

    pub fn is_empty(&self) -> bool {
        self.start == self.end
    }

    /// Whether `offset` lies inside the range or at its end (an editor caret
    /// just after an identifier still refers to it).
    pub fn touches(&self, offset: u32) -> bool {
        self.start <= offset && offset <= self.end
    }

    pub fn contains_range(&self, other: TextRange) -> bool {
        self.start <= other.start && other.end <= self.end
    }
}

/// A zero-based line/UTF-16 range, as editors and LSP exchange it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct LineRange {
    pub start: Position,
    pub end: Position,
}

/// Line starts of one text, for offset/position conversion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LineIndex {
    text: String,
    line_starts: Vec<u32>,
    /// Each line's start in UTF-16 code units.
    utf16_line_starts: Vec<u32>,
}

impl LineIndex {
    /// Lines end at CRLF, CR or LF, as the lexer reads them and as LSP
    /// counts them.
    pub fn new(text: &str) -> Self {
        let bytes = text.as_bytes();
        let mut line_starts = vec![0];
        let mut utf16_line_starts = vec![0];
        let mut units = 0u32;
        for (i, ch) in text.char_indices() {
            units += ch.len_utf16() as u32;
            if ch == '\n' || (ch == '\r' && bytes.get(i + 1) != Some(&b'\n')) {
                line_starts.push(i as u32 + 1);
                utf16_line_starts.push(units);
            }
        }
        Self {
            text: text.to_string(),
            line_starts,
            utf16_line_starts,
        }
    }

    pub fn line_count(&self) -> u32 {
        self.line_starts.len() as u32
    }

    /// The byte range of `line`'s content, without its line break.
    pub fn line_range(&self, line: u32) -> Option<TextRange> {
        let start = *self.line_starts.get(line as usize)?;
        let end = calcvba_syntax::lines::line_end(self.text.as_bytes(), start as usize);
        Some(TextRange::new(start, end as u32))
    }

    /// The zero-based line holding `offset`.
    pub fn line_of(&self, offset: u32) -> u32 {
        match self.line_starts.binary_search(&offset) {
            Ok(line) => line as u32,
            Err(next) => next as u32 - 1,
        }
    }

    /// Byte offset → line and UTF-16 column. Offsets past the end clamp to it;
    /// an offset inside a line break or a multi-byte character rounds down.
    pub fn position(&self, offset: u32) -> Position {
        let offset = offset.min(self.text.len() as u32);
        let line = self.line_of(offset);
        let range = self
            .line_range(line)
            .unwrap_or(TextRange::new(offset, offset));
        let end = offset.min(range.end);
        let mut character = 0;
        for (i, ch) in self.text[range.start as usize..].char_indices() {
            if range.start + i as u32 >= end {
                break;
            }
            character += ch.len_utf16() as u32;
        }
        Position { line, character }
    }

    /// Line and UTF-16 column → byte offset. A column past the line's end
    /// clamps to the end of the line; a line past the end clamps to the text's end.
    pub fn offset(&self, position: Position) -> u32 {
        let Some(range) = self.line_range(position.line) else {
            return self.text.len() as u32;
        };
        let mut units = 0;
        for (i, ch) in self.text[range.start as usize..range.end as usize].char_indices() {
            if units >= position.character {
                return range.start + i as u32;
            }
            units += ch.len_utf16() as u32;
        }
        range.end
    }

    /// Byte offset → offset in UTF-16 code units from the start of the text
    /// (line breaks count, `\r\n` as two). An offset inside a multi-byte
    /// character rounds down.
    pub fn utf16_offset(&self, offset: u32) -> u32 {
        let offset = (offset as usize).min(self.text.len());
        let line = self.line_of(offset as u32) as usize;
        let start = self.line_starts[line] as usize;
        let mut units = self.utf16_line_starts[line];
        for (i, ch) in self.text[start..].char_indices() {
            if start + i + ch.len_utf8() > offset {
                break;
            }
            units += ch.len_utf16() as u32;
        }
        units
    }

    /// Offset in UTF-16 code units → byte offset. Past the end clamps to the
    /// end; inside a surrogate pair rounds down to the character.
    pub fn offset_of_utf16(&self, units: u32) -> u32 {
        let line = match self.utf16_line_starts.binary_search(&units) {
            Ok(line) => line,
            Err(next) => next - 1,
        };
        let start = self.line_starts[line] as usize;
        let mut at = self.utf16_line_starts[line];
        for (i, ch) in self.text[start..].char_indices() {
            let next = at + ch.len_utf16() as u32;
            if next > units {
                return (start + i) as u32;
            }
            at = next;
        }
        self.text.len() as u32
    }

    pub fn line_range_of(&self, range: TextRange) -> LineRange {
        LineRange {
            start: self.position(range.start),
            end: self.position(range.end),
        }
    }

    pub fn text_range_of(&self, range: LineRange) -> TextRange {
        TextRange::new(self.offset(range.start), self.offset(range.end))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crlf_lines_exclude_the_carriage_return() {
        let index = LineIndex::new("Sub A()\r\n  x = 1\r\nEnd Sub");
        assert_eq!(index.line_count(), 3);
        assert_eq!(index.line_range(0), Some(TextRange::new(0, 7)));
        assert_eq!(index.position(11), Position::new(1, 2));
        assert_eq!(index.offset(Position::new(1, 2)), 11);
        assert_eq!(index.offset(Position::new(0, 99)), 7);
        assert_eq!(index.position(8), Position::new(0, 7));
    }

    #[test]
    fn lines_break_at_cr_lf_and_crlf_as_the_lexer_and_lsp_read_them() {
        // LSP counts '\n', '\r\n' and '\r' as line breaks; so does the lexer.
        for text in [
            "Sub A()\r  x = 1\rEnd Sub",
            "Sub A()\n  x = 1\nEnd Sub",
            "Sub A()\r\n  x = 1\r\nEnd Sub",
        ] {
            let index = LineIndex::new(text);
            let x = text.find('x').unwrap() as u32;
            let end = text.find("End").unwrap() as u32;
            assert_eq!(index.line_count(), 3, "{text:?}");
            assert_eq!(index.line_range(0), Some(TextRange::new(0, 7)), "{text:?}");
            assert_eq!(index.position(x), Position::new(1, 2), "{text:?}");
            assert_eq!(index.offset(Position::new(2, 0)), end, "{text:?}");
            assert_eq!(index.offset(Position::new(1, 99)), x + 5, "{text:?}");
            assert_eq!(index.utf16_offset(end), end, "{text:?}");
            assert_eq!(index.offset_of_utf16(end), end, "{text:?}");
        }
        // A CR before CRLF ends an empty line; a CR before a CR ends one too.
        let index = LineIndex::new("a\r\r\nb\r\rc");
        assert_eq!(index.line_count(), 5);
        assert_eq!(index.line_range(1), Some(TextRange::new(2, 2)));
        assert_eq!(index.line_range(2), Some(TextRange::new(4, 5)));
        assert_eq!(index.line_range(3), Some(TextRange::new(6, 6)));
        assert_eq!(index.position(7), Position::new(4, 0));
    }

    #[test]
    fn utf16_offsets_count_line_breaks_and_surrogate_pairs() {
        let text = "a\r\né𝄞x\r\nz";
        let index = LineIndex::new(text);
        let x = text.find('x').unwrap() as u32;
        let z = text.find('z').unwrap() as u32;
        // a CR LF é (1) 𝄞 (2) → x at 3 + 3 = 6; then x CR LF → z at 9.
        assert_eq!(index.utf16_offset(x), 6);
        assert_eq!(index.utf16_offset(z), 9);
        assert_eq!(index.offset_of_utf16(6), x);
        assert_eq!(index.offset_of_utf16(9), z);
        assert_eq!(index.offset_of_utf16(99), text.len() as u32);
        // Inside the surrogate pair rounds down to the character.
        let clef = text.find('𝄞').unwrap() as u32;
        assert_eq!(index.offset_of_utf16(5), clef);
        assert_eq!(index.utf16_offset(clef + 1), 4);
    }

    #[test]
    fn columns_count_utf16_units() {
        // "é" is two UTF-8 bytes and one UTF-16 unit; "𝄞" is four and two.
        let index = LineIndex::new("s = \"é𝄞x\"");
        let x = "s = \"é𝄞".len() as u32;
        assert_eq!(index.position(x), Position::new(0, 8));
        assert_eq!(index.offset(Position::new(0, 8)), x);
    }
}
