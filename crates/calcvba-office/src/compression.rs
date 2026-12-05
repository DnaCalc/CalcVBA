//! Office error and return types for the shared MS-OVBA codec.
use crate::{Error, Result, invalid};
use calcvba_ovba::compress::{self as ovba, DecompressError};

pub fn decompress(input: &[u8], limit: usize) -> Result<Vec<u8>> {
    ovba::decompress(input, limit).map_err(decompress_error)
}

pub(crate) fn decompress_source(input: &[u8], limit: usize) -> Result<Vec<u8>> {
    ovba::decompress_source(input, limit).map_err(decompress_error)
}

fn decompress_error(error: DecompressError) -> Error {
    match error {
        DecompressError::Limit => Error::Limit("decompressed bytes"),
        DecompressError::Invalid("signature") => invalid("compressed-container signature"),
        DecompressError::Invalid(what) => invalid(what),
        other => invalid(other),
    }
}

pub fn compress(input: &[u8]) -> Result<Vec<u8>> {
    Ok(ovba::compress(input))
}
