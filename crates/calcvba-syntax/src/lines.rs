//! Physical lines of VBA source as the lexer reads them: a line ends at CRLF,
//! CR or LF. Offsets are byte offsets; a line break is ASCII, so each offset
//! these give is a character boundary of the text.

/// The start of the physical line holding `at`: just after the line break
/// before it. An offset between the CR and LF of a CRLF belongs to the line
/// that break ends.
pub fn line_start(text: &[u8], at: usize) -> usize {
    let mut at = at.min(text.len());
    if at > 0 && text[at - 1] == b'\r' && text.get(at) == Some(&b'\n') {
        at -= 1;
    }
    text[..at]
        .iter()
        .rposition(|&b| matches!(b, b'\r' | b'\n'))
        .map_or(0, |i| i + 1)
}

/// The end of the physical line holding `at`: its line break, or the end of
/// the text.
pub fn line_end(text: &[u8], at: usize) -> usize {
    let at = at.min(text.len());
    text[at..]
        .iter()
        .position(|&b| matches!(b, b'\r' | b'\n'))
        .map_or(text.len(), |i| at + i)
}

/// The start of the line after the line break at `end` (a [`line_end`]); the
/// end of the text when there is no line break there.
pub fn next_line_start(text: &[u8], end: usize) -> usize {
    match text.get(end..) {
        Some([b'\r', b'\n', ..]) => end + 2,
        Some([b'\r' | b'\n', ..]) => end + 1,
        _ => text.len(),
    }
}

/// The start of the line before the line that starts at `start`, past that
/// line's whole break; `None` for the first line.
pub fn previous_line_start(text: &[u8], start: usize) -> Option<usize> {
    let start = start.min(text.len());
    if start == 0 {
        return None;
    }
    let at = if start >= 2 && &text[start - 2..start] == b"\r\n" {
        start - 2
    } else {
        start - 1
    };
    Some(line_start(text, at))
}

/// The physical lines of `text`, each with its line break: `str::split_inclusive`
/// on CRLF, CR and LF, as the lexer breaks lines.
pub fn split_inclusive(text: &str) -> impl Iterator<Item = &str> {
    let bytes = text.as_bytes();
    let mut start = 0;
    std::iter::from_fn(move || {
        (start < bytes.len()).then(|| {
            let next = next_line_start(bytes, line_end(bytes, start));
            let line = &text[start..next];
            start = next;
            line
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_break_at_crlf_cr_and_lf() {
        let text = b"ab\r\ncd\ref\ngh";
        let starts: Vec<_> = [0, 1, 2, 3, 4, 6, 7, 9, 10, 12]
            .iter()
            .map(|&at| line_start(text, at))
            .collect();
        assert_eq!(starts, [0, 0, 0, 0, 4, 4, 7, 7, 10, 10]);
        assert_eq!(line_end(text, 0), 2);
        assert_eq!(line_end(text, 4), 6);
        assert_eq!(line_end(text, 7), 9);
        assert_eq!(line_end(text, 10), 12);
        assert_eq!(next_line_start(text, 2), 4);
        assert_eq!(next_line_start(text, 6), 7);
        assert_eq!(next_line_start(text, 9), 10);
        assert_eq!(next_line_start(text, 12), 12);
        assert_eq!(previous_line_start(text, 10), Some(7));
        assert_eq!(previous_line_start(text, 7), Some(4));
        assert_eq!(previous_line_start(text, 4), Some(0));
        assert_eq!(previous_line_start(text, 0), None);
        let lines: Vec<_> = split_inclusive("ab\r\ncd\ref\ngh").collect();
        assert_eq!(lines, ["ab\r\n", "cd\r", "ef\n", "gh"]);
        assert_eq!(split_inclusive("").count(), 0);
        assert_eq!(
            split_inclusive("\r\r\n\n").collect::<Vec<_>>(),
            ["\r", "\r\n", "\n"]
        );
    }
}
