#![no_main]
use calcvba_ovba::compress::{compress, decompress, decompress_source};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    // Arbitrary bytes never panic and never expand past the limit.
    if let Ok(out) = decompress(data, 1 << 20) {
        assert!(out.len() <= 1 << 20);
    }
    let _ = decompress_source(data, 1 << 20);
    // What compress writes reads back.
    assert_eq!(decompress(&compress(data), usize::MAX).unwrap(), data);
});
