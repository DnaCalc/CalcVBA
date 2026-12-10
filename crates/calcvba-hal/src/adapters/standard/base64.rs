//! Base64 encoding and decoding for CryptBinaryToStringW and CryptStringToBinaryW.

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
}

/// Decodes CryptStringToBinaryW with CRYPT_STRING_BASE64 as measured in Excel
/// 16.0.20625 (b64, Decl5Safe and ProbeBase64). Whitespace is ignored in both
/// alphabets. The standard alphabet stops after sufficient padding.
pub(super) fn decode(text: &[u16]) -> Decoded {
    let mut sextets = Vec::with_capacity(text.len());
    let mut standard = false;
    let mut url_safe = false;
    let mut padding = 0;
    for &unit in text {
        match unit {
            0x20 | 0x09 | 0x0d | 0x0a => continue,
            0x3d => {
                padding += 1;
                // Two padding units cover a two-letter group. One is enough
                // for a three-letter or already complete group.
                if sextets.len() % 4 != 2 || padding == 2 {
                    break;
                }
                continue;
            }
            _ if padding > 0 => break,
            _ => {}
        }
        let Ok(byte) = u8::try_from(unit) else {
            return Decoded::Invalid;
        };
        let byte = match byte {
            b'-' | b'_' => {
                url_safe = true;
                if byte == b'-' { b'+' } else { b'/' }
            }
            b'+' | b'/' => {
                standard = true;
                byte
            }
            _ => byte,
        };
        let sextet = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return Decoded::Invalid,
        };
        sextets.push(u32::from(sextet));
    }

    let over = sextets.len() % 4;
    if sextets.is_empty() || (url_safe && (standard || padding > 0)) || (padding == 1 && over == 2)
    {
        return Decoded::Invalid;
    }
    let mut bytes = Vec::with_capacity((sextets.len() * 3).div_ceil(4));
    for group in sextets.chunks(4) {
        if let [sextet] = group {
            // The one-character tail measured by ProbeBase64.
            bytes.push((*sextet as u8) << 2 | 4);
            continue;
        }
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
    fn decodes_the_padding_and_one_character_tails_excel_measured() {
        for (text, bytes, url_safe) in [
            ("A", [4].as_slice(), false),
            ("Z", [100].as_slice(), false),
            ("Y", [100].as_slice(), false),
            ("Zm9vA", b"foo\x04".as_slice(), false),
            ("Zm9vB", b"foo\x04".as_slice(), false),
            ("Zm9vY", b"food".as_slice(), false),
            ("Zm9vZ", b"food".as_slice(), false),
            ("AAAAA", b"\0\0\0\x04".as_slice(), false),
            ("AAAAZ", b"\0\0\0d".as_slice(), false),
            ("Zg==!", b"f".as_slice(), false),
            ("Zm9v=", b"foo".as_slice(), false),
            ("Z-A", [0x67, 0xe0].as_slice(), true),
            ("Z -A", [0x67, 0xe0].as_slice(), true),
        ] {
            assert_eq!(
                decode(&units(text)),
                Decoded::Bytes(bytes.to_vec(), url_safe),
                "{text:?}"
            );
        }
        for text in ["=", "Zg=", "Zm!v", "Z+-v", "Zm\u{e9}v"] {
            assert_eq!(decode(&units(text)), Decoded::Invalid, "{text:?}");
        }
    }
}
