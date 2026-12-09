//! Base64 as RFC 4648 defines it (the standard alphabet, `=` padding), for the shims that
//! encode or decode it.

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// The padded encoding of `bytes`, with no line breaks.
pub(super) fn encode(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let word = chunk.iter().enumerate().fold(0u32, |word, (index, &byte)| {
            word | u32::from(byte) << (16 - 8 * index)
        });
        for index in 0..4 {
            if index <= chunk.len() {
                text.push(char::from(
                    ALPHABET[(word >> (18 - 6 * index)) as usize & 63],
                ));
            } else {
                text.push('=');
            }
        }
    }
    text
}

/// The encoding of `bytes` in lines of 64 characters, each one (the last too) ended by
/// `line_break`, as Excel 16.0.20625 measured CryptBinaryToStringW without CRYPT_STRING_NOCRLF
/// (vbe2, b64.bas).
pub(super) fn encode_lines(bytes: &[u8], line_break: &str) -> String {
    let mut text = String::new();
    for line in bytes.chunks(48) {
        text.push_str(&encode(line));
        text.push_str(line_break);
    }
    text
}

/// What CryptStringToBinaryW makes of a text under CRYPT_STRING_BASE64.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Decoded {
    /// The bytes, and whether it was the URL-safe alphabet that gave them.
    Bytes(Vec<u8>, bool),
    /// ERROR_INVALID_DATA.
    Invalid,
    /// Excel was not asked.
    Unknown,
}

/// Decodes as Excel 16.0.20625 measured CryptStringToBinaryW (vbe2, b64.bas): spaces, tabs and
/// line breaks are passed over; the text ends at its first `=`; padding may be missing, and the
/// bits past the last whole byte are dropped. A text with `-` or `_` is read in the URL-safe
/// alphabet, where `=` is invalid data. `Unknown` for what those rows do not cover: one
/// character over a group of four, padding of another length, anything but Base64 after the
/// padding, a character of neither alphabet, the two alphabets or white space mixed.
pub(super) fn decode(text: &[u16]) -> Decoded {
    let letter = |unit: u16| u8::try_from(unit).ok().filter(u8::is_ascii_graphic);
    let Some(letters) = text
        .iter()
        .map(|&unit| match unit {
            0x20 | 0x09 | 0x0d | 0x0a => Some(b' '),
            unit => letter(unit),
        })
        .collect::<Option<Vec<u8>>>()
    else {
        return Decoded::Unknown;
    };
    let url_safe = letters.iter().any(|byte| matches!(byte, b'-' | b'_'));
    if url_safe {
        if letters
            .iter()
            .any(|byte| matches!(byte, b'+' | b'/' | b' '))
        {
            return Decoded::Unknown;
        }
        if letters.contains(&b'=') {
            return Decoded::Invalid;
        }
    }
    let value = |byte: u8| {
        let byte = match byte {
            b'-' => b'+',
            b'_' => b'/',
            byte => byte,
        };
        ALPHABET.iter().position(|&letter| letter == byte)
    };
    let end = letters
        .iter()
        .position(|&byte| byte == b'=')
        .unwrap_or(letters.len());
    let mut sextets = Vec::with_capacity(end);
    for &byte in letters[..end].iter().filter(|&&byte| byte != b' ') {
        match value(byte) {
            Some(sextet) => sextets.push(sextet as u32),
            None => return Decoded::Unknown,
        }
    }
    let padding = letters[end..]
        .iter()
        .take_while(|&&byte| byte == b'=')
        .count();
    let rest_is_base64 = letters[end..]
        .iter()
        .all(|&byte| matches!(byte, b'=' | b' ') || value(byte).is_some());
    let over = sextets.len() % 4;
    if sextets.is_empty() || over == 1 || !rest_is_base64 || ![0, (4 - over) % 4].contains(&padding)
    {
        return Decoded::Unknown;
    }
    let mut bytes = Vec::with_capacity(sextets.len() * 3 / 4);
    for group in sextets.chunks(4) {
        let word = group
            .iter()
            .enumerate()
            .fold(0u32, |word, (index, sextet)| {
                word | sextet << (18 - 6 * index)
            });
        bytes.extend((0..group.len() - 1).map(|index| (word >> (16 - 8 * index)) as u8));
    }
    Decoded::Bytes(bytes, url_safe)
}

#[cfg(test)]
mod tests {
    use super::{Decoded, decode, encode, encode_lines};

    fn units(text: &str) -> Vec<u16> {
        text.encode_utf16().collect()
    }

    #[test]
    fn round_trips_the_rfc_4648_vectors() {
        for (plain, coded) in [
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foob", "Zm9vYg=="),
            ("fooba", "Zm9vYmE="),
            ("foobar", "Zm9vYmFy"),
        ] {
            assert_eq!(encode(plain.as_bytes()), coded);
            assert_eq!(
                decode(&units(coded)),
                Decoded::Bytes(plain.as_bytes().to_vec(), false)
            );
        }
        assert_eq!(encode(b""), "");
    }

    /// Excel 16.0.20625 (vbe2, b64.bas): 49 bytes are a line of 64 characters and one of four,
    /// each ended by the line break.
    #[test]
    fn lines_hold_64_characters_and_all_end_with_the_break() {
        let text = encode_lines(&[0u8; 49], "\r\n");
        assert_eq!(text, format!("{}\r\nAA==\r\n", "A".repeat(64)));
        assert_eq!(
            encode_lines(&[0u8; 48], "\n"),
            format!("{}\n", "A".repeat(64))
        );
    }

    /// Excel 16.0.20625 (vbe2, b64.bas), CryptStringToBinaryW's rows.
    #[test]
    fn decodes_the_texts_excel_measured() {
        let bytes = |text: &str, url_safe| Decoded::Bytes(text.as_bytes().to_vec(), url_safe);
        for (text, expected) in [
            ("SGVsbG8=", bytes("Hello", false)),
            ("SGVs\r\nbG8=\r\n", bytes("Hello", false)),
            ("SGVs bG8=", bytes("Hello", false)),
            ("SGVs\tbG8=", bytes("Hello", false)),
            ("SGVsbG8", bytes("Hello", false)),
            ("SGVsbG", bytes("Hell", false)),
            ("Zh==", bytes("f", false)),
            ("Zg==Zg==", bytes("f", false)),
            ("Zm-v", Decoded::Bytes(vec![0x66, 0x6f, 0xaf], true)),
            ("_-8=", Decoded::Invalid),
        ] {
            assert_eq!(decode(&units(text)), expected, "{text:?}");
        }
    }

    #[test]
    fn leaves_what_excel_was_not_asked() {
        for text in [
            "",
            "=",
            "Zg=",
            "Z",
            "Zm9vY",
            "Zm9v=",
            "Zg==!",
            "Zm!v",
            "Z+-v",
            "Zm -v",
            "Zm\u{e9}v",
        ] {
            assert_eq!(decode(&units(text)), Decoded::Unknown, "{text:?}");
        }
    }
}
