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

/// The bytes of a padded, canonical encoding with no other characters; `None` otherwise
/// (including the empty string).
pub(super) fn decode(text: &[u16]) -> Option<Vec<u8>> {
    if text.is_empty() || !text.len().is_multiple_of(4) {
        return None;
    }
    let value = |unit: u16| {
        u8::try_from(unit)
            .ok()
            .and_then(|byte| ALPHABET.iter().position(|&letter| letter == byte))
            .map(|index| index as u32)
    };
    let mut bytes = Vec::with_capacity(text.len() / 4 * 3);
    let groups = text.len() / 4;
    for (group, quad) in text.chunks(4).enumerate() {
        let padding = quad
            .iter()
            .rev()
            .take_while(|&&unit| unit == u16::from(b'='))
            .count();
        if padding > 2 || (padding > 0 && group + 1 != groups) {
            return None;
        }
        let mut word = 0u32;
        for (index, &unit) in quad[..4 - padding].iter().enumerate() {
            word |= value(unit)? << (18 - 6 * index);
        }
        let kept = 3 - padding;
        // A canonical encoding leaves the bits past the last byte clear.
        if word & ((1u32 << (8 * (3 - kept))) - 1) != 0 {
            return None;
        }
        bytes.extend((0..kept).map(|index| (word >> (16 - 8 * index)) as u8));
    }
    Some(bytes)
}

#[cfg(test)]
mod tests {
    use super::{decode, encode};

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
            assert_eq!(decode(&units(coded)).as_deref(), Some(plain.as_bytes()));
        }
        assert_eq!(encode(b""), "");
    }

    #[test]
    fn refuses_text_outside_a_canonical_encoding() {
        for text in [
            "", "Zg=", "Zg", "Z===", "Zg==Zg==", "Zh==", "Zm 9v", "Zm9v\r\n", "Zm-v",
        ] {
            assert_eq!(decode(&units(text)), None, "{text:?}");
        }
    }
}
