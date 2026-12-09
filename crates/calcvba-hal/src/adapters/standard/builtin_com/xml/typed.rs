//! `dataType` and `nodeTypedValue`.

/// The namespace of the `dt:dt` attribute that holds a node's data type.
pub(super) const DATA_TYPES: &str = "urn:schemas-microsoft-com:datatypes";

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Base64 in lines of 72 characters (Excel, portable-host-shm1 xml3).
fn base64(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(bytes.len() * 4 / 3 + bytes.len() / 54 + 4);
    for (index, chunk) in bytes.chunks(3).enumerate() {
        if index > 0 && index % 18 == 0 {
            text.push('\n');
        }
        let group = chunk
            .iter()
            .fold(0u32, |group, &byte| group << 8 | u32::from(byte))
            << (8 * (3 - chunk.len()));
        for place in 0..4 {
            let digit = group >> (18 - 6 * place) & 0x3F;
            text.push(if place <= chunk.len() {
                char::from(ALPHABET[digit as usize])
            } else {
                '='
            });
        }
    }
    text
}

fn from_base64(text: &str) -> Option<Vec<u8>> {
    let mut bytes = Vec::with_capacity(text.len() * 3 / 4);
    let (mut group, mut count, mut padding) = (0u32, 0, 0);
    for c in text.bytes().filter(|byte| !byte.is_ascii_whitespace()) {
        let digit = match c {
            b'=' => {
                padding += 1;
                0
            }
            _ if padding > 0 => return None,
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        group = group << 6 | u32::from(digit);
        count += 1;
        if count % 4 == 0 {
            bytes.extend_from_slice(&group.to_be_bytes()[1..]);
            group = 0;
        }
    }
    if count % 4 != 0 || padding > 2 {
        return None;
    }
    bytes.truncate(bytes.len() - padding);
    Some(bytes)
}

fn from_hex(text: &str) -> Option<Vec<u8>> {
    let digits: Vec<u8> = text
        .bytes()
        .filter(|byte| !byte.is_ascii_whitespace())
        .collect();
    let (pairs, rest) = digits.as_chunks::<2>();
    if !rest.is_empty() {
        return None;
    }
    pairs
        .iter()
        .map(|pair| {
            pair.iter().try_fold(0, |byte, &digit| {
                Some(byte << 4 | char::from(digit).to_digit(16)? as u8)
            })
        })
        .collect()
}

/// The data types that hold bytes.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Binary {
    Base64,
    Hex,
}

impl Binary {
    pub fn named(name: &str) -> Option<Self> {
        match name {
            "bin.base64" => Some(Self::Base64),
            "bin.hex" => Some(Self::Hex),
            _ => None,
        }
    }

    pub fn encode(self, bytes: &[u8]) -> String {
        match self {
            Self::Base64 => base64(bytes),
            Self::Hex => bytes.iter().map(|byte| format!("{byte:02x}")).collect(),
        }
    }

    pub fn decode(self, text: &str) -> Option<Vec<u8>> {
        match self {
            Self::Base64 => from_base64(text),
            Self::Hex => from_hex(text),
        }
    }
}
