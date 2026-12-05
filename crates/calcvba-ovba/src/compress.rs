//! MS-OVBA 2.4.1 compressed containers: the form the `dir` stream and each module's source take.
//! Copy tokens never cross a 4096-byte chunk.

use std::collections::HashMap;
use std::fmt;

/// A compressed container that cannot be decoded, or that expands past the caller's limit.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum DecompressError {
    /// The container is malformed; the text names the part.
    Invalid(&'static str),
    /// The output would exceed the limit given.
    Limit,
}

impl fmt::Display for DecompressError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(what) => write!(f, "invalid compressed container: {what}"),
            Self::Limit => f.write_str("compressed container expands past the size limit"),
        }
    }
}
impl std::error::Error for DecompressError {}

/// Decompress `input`, which must start at the container's signature byte, refusing to produce
/// more than `limit` bytes.
pub fn decompress(input: &[u8], limit: usize) -> Result<Vec<u8>, DecompressError> {
    use DecompressError::{Invalid, Limit};
    if input.first() != Some(&1) {
        return Err(Invalid("signature"));
    }
    let mut at = 1usize;
    let mut output = Vec::new();
    while at < input.len() {
        let bytes = input.get(at..at + 2).ok_or(Invalid("chunk header"))?;
        let header = u16::from_le_bytes([bytes[0], bytes[1]]);
        if header & 0x7000 != 0x3000 {
            return Err(Invalid("chunk signature"));
        }
        let end = at
            .checked_add(usize::from(header & 0xfff) + 3)
            .filter(|end| *end <= input.len())
            .ok_or(Invalid("chunk size"))?;
        at += 2;
        let start = output.len();
        if header & 0x8000 == 0 {
            if end - at != 4096 {
                return Err(Invalid("raw chunk size"));
            }
            if output
                .len()
                .checked_add(4096)
                .is_none_or(|total| total > limit)
            {
                return Err(Limit);
            }
            output.extend_from_slice(&input[at..end]);
            at = end;
            continue;
        }
        while at < end {
            let flags = input[at];
            at += 1;
            for bit in 0..8 {
                if at == end {
                    break;
                }
                if flags & (1 << bit) == 0 {
                    if output.len() == limit {
                        return Err(Limit);
                    }
                    if output.len() - start == 4096 {
                        return Err(Invalid("expanded chunk size"));
                    }
                    output.push(input[at]);
                    at += 1;
                } else {
                    if end - at < 2 {
                        return Err(Invalid("copy token"));
                    }
                    let token = u16::from_le_bytes([input[at], input[at + 1]]);
                    at += 2;
                    let size = output.len() - start;
                    let bits = offset_bits(size);
                    let length = usize::from(token & (0xffffu16 >> bits)) + 3;
                    let distance = usize::from(token >> (16 - bits)) + 1;
                    if distance > size || size + length > 4096 {
                        return Err(Invalid("copy distance or expanded chunk size"));
                    }
                    if output
                        .len()
                        .checked_add(length)
                        .is_none_or(|total| total > limit)
                    {
                        return Err(Limit);
                    }
                    for _ in 0..length {
                        output.push(output[output.len() - distance]);
                    }
                }
            }
        }
    }
    Ok(output)
}

/// Like [`decompress`], for module source: the zero padding of a final raw chunk (a short,
/// incompressible last chunk is stored raw and zero padded to 4096 bytes, MS-OVBA 2.4.1.3.10) is
/// dropped. Trailing zeros anywhere else are source bytes and stay.
pub fn decompress_source(input: &[u8], limit: usize) -> Result<Vec<u8>, DecompressError> {
    let mut output = decompress(input, limit)?;
    // `decompress` accepted the container, so its chunk headers are well formed; every chunk
    // but the last holds 4096 bytes.
    let (mut at, mut index, mut raw) = (1usize, 0usize, false);
    while at + 2 <= input.len() {
        let header = u16::from_le_bytes([input[at], input[at + 1]]);
        raw = header & 0x8000 == 0;
        at += usize::from(header & 0xfff) + 3;
        index += 1;
    }
    if raw {
        let chunk_start = 4096 * (index - 1);
        while output.len() > chunk_start && output.last() == Some(&0) {
            output.pop();
        }
    }
    Ok(output)
}

fn offset_bits(size: usize) -> u32 {
    let mut bits = 4;
    while (1usize << bits) < size {
        bits += 1;
    }
    bits
}

/// Compress `input` into a container. An incompressible final chunk shorter than 4096 bytes is
/// stored as a raw chunk padded with zero bytes (readers drop trailing zeros of module source).
pub fn compress(input: &[u8]) -> Vec<u8> {
    let mut output = vec![1];
    for chunk in input.chunks(4096) {
        let packed = compress_chunk(chunk);
        if packed.len() <= 4096 {
            let header = 0xb000u16 | (packed.len() as u16 - 1);
            output.extend_from_slice(&header.to_le_bytes());
            output.extend_from_slice(&packed);
        } else {
            // A raw chunk always holds 4096 bytes; a shorter final chunk is padded with zeros,
            // which readers drop (MS-OVBA 2.4.1.3.10).
            output.extend_from_slice(&0x3fffu16.to_le_bytes());
            output.extend_from_slice(chunk);
            output.resize(output.len() + 4096 - chunk.len(), 0);
        }
    }
    output
}

fn compress_chunk(chunk: &[u8]) -> Vec<u8> {
    const CANDIDATES: usize = 128;
    let mut seen: HashMap<[u8; 3], Vec<usize>> = HashMap::new();
    let insert = |seen: &mut HashMap<[u8; 3], Vec<usize>>, at: usize| {
        if at + 3 <= chunk.len() {
            seen.entry([chunk[at], chunk[at + 1], chunk[at + 2]])
                .or_default()
                .push(at);
        }
    };
    let (mut out, mut at) = (Vec::new(), 0);
    while at < chunk.len() {
        let flags_at = out.len();
        out.push(0u8);
        let mut flags = 0u8;
        for bit in 0..8 {
            if at >= chunk.len() {
                break;
            }
            let bits = (usize::BITS - at.saturating_sub(1).leading_zeros()).max(4);
            let longest = (0xffffusize >> bits) + 3;
            let mut best = (0usize, 0usize);
            if at + 3 <= chunk.len()
                && let Some(candidates) = seen.get(&[chunk[at], chunk[at + 1], chunk[at + 2]])
            {
                for &from in candidates.iter().rev().take(CANDIDATES) {
                    let length = (0..longest.min(chunk.len() - at))
                        .take_while(|&k| chunk[from + k] == chunk[at + k])
                        .count();
                    if length > best.1 {
                        best = (at - from, length);
                    }
                }
            }
            if best.1 >= 3 {
                let token = (((best.0 - 1) as u16) << (16 - bits)) | (best.1 as u16 - 3);
                out.extend_from_slice(&token.to_le_bytes());
                flags |= 1 << bit;
                for covered in at..at + best.1 {
                    insert(&mut seen, covered);
                }
                at += best.1;
            } else {
                out.push(chunk[at]);
                insert(&mut seen, at);
                at += 1;
            }
        }
        out[flags_at] = flags;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn published_literal_and_copy_examples() {
        assert_eq!(
            decompress(&[1, 3, 0xb0, 0, b'a', b'b', b'c'], 20).unwrap(),
            b"abc"
        );
        assert_eq!(
            decompress(&[1, 5, 0xb0, 8, b'a', b'b', b'c', 3, 0x20], 20).unwrap(),
            b"abcabcabc"
        );
    }
    #[test]
    fn chunk_boundaries_and_overlap_round_trip() {
        for size in [0, 1, 15, 16, 17, 255, 256, 257, 4095, 4096, 4097, 20000] {
            let source = (0..size)
                .map(|n| b"Attribute VB_Name = \"Module1\"\r\n"[n % 31])
                .collect::<Vec<_>>();
            assert_eq!(decompress(&compress(&source), size).unwrap(), source);
        }
    }
    #[test]
    fn malformed_and_bounded_containers() {
        for bytes in [
            &[0][..],
            &[1, 0][..],
            &[1, 0, 0][..],
            &[1, 2, 0xb0, 1, 0, 0][..],
        ] {
            assert!(decompress(bytes, 4096).is_err());
        }
        let packed = compress(&[b'a'; 9000]);
        assert!(decompress(&packed, 8999).is_err());
        for end in 2..packed.len() {
            let _ = decompress(&packed[..end], 9000);
        }
    }
    #[test]
    fn incompressible_final_raw_chunk_has_the_specified_zero_padding() {
        let mut state = 0x18273465u32;
        let data = (0..4000)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                state as u8
            })
            .collect::<Vec<_>>();
        let compressed = compress(&data);
        assert_eq!(&compressed[..3], &[1, 0xff, 0x3f]);
        let decoded = decompress(&compressed, 4096).unwrap();
        assert_eq!(&decoded[..data.len()], data);
        assert!(decoded[data.len()..].iter().all(|b| *b == 0));
    }
}
