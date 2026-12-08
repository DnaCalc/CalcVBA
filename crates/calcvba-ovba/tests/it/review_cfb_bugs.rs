//! dc-a7niy: compound-file bugs claimed by the architecture review (dc-qgjfq).

use calcvba_ovba::cfb::Compound;

/// A 1 MiB version 3 file whose only DIFAT sector (sector 0) points back at itself and lists
/// FAT sector 0.
fn looping_difat() -> Vec<u8> {
    let mut data = vec![0u8; 1 << 20];
    data[..8].copy_from_slice(&[0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1]);
    data[0x1A..0x1C].copy_from_slice(&3u16.to_le_bytes());
    data[0x1C..0x1E].copy_from_slice(&0xFFFEu16.to_le_bytes());
    data[0x1E..0x20].copy_from_slice(&9u16.to_le_bytes());
    data[0x20..0x22].copy_from_slice(&6u16.to_le_bytes());
    data[0x30..0x34].copy_from_slice(&1u32.to_le_bytes()); // directory start
    data[0x38..0x3C].copy_from_slice(&4096u32.to_le_bytes());
    data[0x3C..0x40].copy_from_slice(&0xFFFF_FFFEu32.to_le_bytes());
    data[0x44..0x48].copy_from_slice(&0u32.to_le_bytes()); // DIFAT start
    data[0x48..0x4C].copy_from_slice(&2048u32.to_le_bytes()); // DIFAT count
    for k in 0..109 {
        data[0x4C + 4 * k..0x50 + 4 * k].copy_from_slice(&0xFFFF_FFFFu32.to_le_bytes());
    }
    data
}

#[test]
fn looping_difat_chain_is_rejected_without_a_huge_fat() {
    let data = looping_difat();
    let started = std::time::Instant::now();
    let err = Compound::open(&data)
        .err()
        .expect("a looping DIFAT is refused");
    assert!(
        format!("{err:?}").contains("DIFAT"),
        "refused for another reason: {err:?}"
    );
    assert!(
        started.elapsed().as_secs() < 5,
        "took {:?}",
        started.elapsed()
    );
}

#[test]
fn incompressible_module_source_is_written_and_read_back() {
    use calcvba_ovba::{SourceModule, SourceModuleKind, read_project, write_project};
    // 4000 pseudo-random printable bytes in one comment line: the compressed chunk would be
    // larger than the data, so the container needs a raw chunk (MS-OVBA 2.4.1.3.10).
    let mut state = 0x2545_F491_4F6C_DD1Du64;
    let noise: String = (0..4000)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            char::from(b'!' + (state % 90) as u8)
        })
        .collect();
    let source = format!("' {noise}\n");
    let blob = write_project(&[SourceModule {
        name: "Noise",
        kind: SourceModuleKind::Standard,
        source: &source,
    }])
    .expect("an incompressible source can still be written");
    let project = read_project(&blob).unwrap();
    let module = &project.modules()[0];
    assert_eq!(
        project.source(module).unwrap().trim_end(),
        format!("Attribute VB_Name = \"Noise\"\r\n' {noise}").trim_end()
    );
}
