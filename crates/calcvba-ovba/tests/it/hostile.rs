//! dc-ovtxs: hostile-input tests. No input may panic; memory and time stay bounded by the byte
//! budget of the input; every error variant is reachable.

use calcvba_ovba::cfb::Compound;
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

/// Counts the live bytes of the calling thread and the peak it reached.
struct Counting;

thread_local! {
    static LIVE: Cell<isize> = const { Cell::new(0) };
    static PEAK: Cell<isize> = const { Cell::new(0) };
    static ALLOCATED: Cell<usize> = const { Cell::new(0) };
}

fn track(delta: isize) {
    let _ = LIVE.try_with(|live| {
        live.set(live.get() + delta);
        let _ = PEAK.try_with(|peak| peak.set(peak.get().max(live.get())));
    });
}

// SAFETY: every call forwards to the system allocator unchanged; the counters are thread-local
// `Cell`s that never allocate.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        track(layout.size() as isize);
        // SAFETY: same contract as the caller's.
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        track(-(layout.size() as isize));
        // SAFETY: same contract as the caller's.
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let _ = ALLOCATED.try_with(|a| a.set(a.get() + new_size.saturating_sub(layout.size())));
        track(new_size as isize - layout.size() as isize);
        // SAFETY: same contract as the caller's.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// The most bytes `f` held live above what the thread held when it started.
fn peak_of<T>(f: impl FnOnce() -> T) -> (T, usize) {
    let base = LIVE.with(Cell::get);
    PEAK.with(|p| p.set(base));
    let out = f();
    let peak = PEAK.with(Cell::get) - base;
    (out, peak.max(0) as usize)
}

const END: u32 = 0xFFFF_FFFE;
const FREE: u32 = 0xFFFF_FFFF;
const FAT_MARK: u32 = 0xFFFF_FFFD;
const DIFAT_MARK: u32 = 0xFFFF_FFFC;

fn put32(data: &mut [u8], at: usize, value: u32) {
    data[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

/// A version 3 header with every FAT slot free.
fn header(len: usize) -> Vec<u8> {
    let mut data = vec![0u8; len];
    data[..8].copy_from_slice(&calcvba_ovba::cfb::SIGNATURE);
    data[0x1A..0x1C].copy_from_slice(&3u16.to_le_bytes());
    data[0x1C..0x1E].copy_from_slice(&0xFFFEu16.to_le_bytes());
    data[0x1E..0x20].copy_from_slice(&9u16.to_le_bytes());
    data[0x20..0x22].copy_from_slice(&6u16.to_le_bytes());
    put32(&mut data, 0x38, 4096);
    put32(&mut data, 0x3C, END);
    put32(&mut data, 0x44, END);
    for k in 0..109 {
        put32(&mut data, 0x4C + 4 * k, FREE);
    }
    data
}

/// A 1 MiB file whose directory chain is the two sectors 1 and 2 pointing at each other, with
/// FAT sector 0 listed as often as the file's sector count allows through a DIFAT chain.
fn looping_directory() -> Vec<u8> {
    let mut data = header(1 << 20);
    put32(&mut data, 0x4C, 0);
    put32(&mut data, 0x30, 1); // directory start
    let difat_sectors = 16usize;
    put32(&mut data, 0x44, 3);
    put32(&mut data, 0x48, difat_sectors as u32);
    let fat_at = 512;
    for k in 0..128 {
        put32(&mut data, fat_at + 4 * k, FREE);
    }
    put32(&mut data, fat_at, FAT_MARK);
    put32(&mut data, fat_at + 4, 2);
    put32(&mut data, fat_at + 8, 1);
    for d in 0..difat_sectors {
        put32(&mut data, fat_at + 4 * (3 + d), DIFAT_MARK);
        let at = 512 * (4 + d);
        for k in 0..127 {
            put32(&mut data, at + 4 * k, 0);
        }
        let next = if d + 1 == difat_sectors {
            END
        } else {
            4 + d as u32
        };
        put32(&mut data, at + 508, next);
    }
    data
}

#[test]
fn a_looping_chain_is_refused_without_a_multiple_of_the_file_in_memory() {
    let data = looping_directory();
    let (result, peak) = peak_of(|| Compound::open(&data).err().map(|e| e.0));
    let why = result.expect("a looping directory chain is refused");
    assert!(why.contains("loops"), "refused for another reason: {why}");
    assert!(
        peak < 4 << 20,
        "held {peak} bytes for a {} byte file",
        data.len()
    );
}

/// A version 3 file of `entries` directory entries (entry 0 the root) and the FAT that lists
/// them: sector 0 is the FAT, the directory follows from sector 1. `entry` fills entry `k`.
fn with_directory(
    entries: usize,
    data_sectors: usize,
    entry: impl Fn(usize, &mut [u8]),
) -> Vec<u8> {
    let dir_sectors = entries.div_ceil(4);
    let fat_sectors = (dir_sectors + data_sectors + 1).div_ceil(128);
    let mut data = header(512 * (1 + fat_sectors + dir_sectors + data_sectors));
    for k in 0..fat_sectors {
        put32(&mut data, 0x4C + 4 * k, k as u32);
    }
    put32(&mut data, 0x2C, fat_sectors as u32);
    put32(&mut data, 0x30, fat_sectors as u32);
    for k in 0..fat_sectors * 128 {
        let at = 512 + 4 * k;
        let value = if k < fat_sectors {
            FAT_MARK
        } else if k < fat_sectors + dir_sectors {
            if k + 1 == fat_sectors + dir_sectors {
                END
            } else {
                k as u32 + 1
            }
        } else if k < fat_sectors + dir_sectors + data_sectors {
            // The data chain runs on from the directory's end as a chain of its own.
            if k + 1 == fat_sectors + dir_sectors + data_sectors {
                END
            } else {
                k as u32 + 1
            }
        } else {
            FREE
        };
        put32(&mut data, at, value);
    }
    let base = 512 * (1 + fat_sectors);
    for k in 0..dir_sectors * 4 {
        let e = &mut data[base + 128 * k..base + 128 * (k + 1)];
        for b in &mut e[0x44..0x50] {
            *b = 0xFF;
        }
        if k < entries {
            e[0] = b'a';
            e[0x40..0x42].copy_from_slice(&4u16.to_le_bytes());
            e[0x42] = 1;
            put32(e, 0x74, END);
            entry(k, e);
        }
    }
    data
}

#[test]
fn storages_nested_deeper_than_any_real_file_are_refused() {
    // 8000 storages, each the only child of the one before: 2 MB of paths per entry otherwise.
    let n = 8000usize;
    let data = with_directory(n, 0, |k, e| {
        e[0x42] = if k == 0 { 5 } else { 1 };
        put32(e, 0x4C, if k + 1 < n { k as u32 + 1 } else { FREE });
    });
    let (result, peak) = peak_of(|| Compound::open(&data).err().map(|e| e.0));
    let why = result.expect("deeply nested storages are refused");
    assert!(why.contains("nest"), "refused for another reason: {why}");
    assert!(
        peak < 16 * data.len(),
        "held {peak} bytes for a {} byte file",
        data.len()
    );
}

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(format!(
        "{}/tests/fixtures/{name}",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap()
}

/// Everything a host does with a file; only a panic or a runaway is a failure.
fn exercise(bytes: &[u8]) {
    if let Ok(project) = calcvba_ovba::read_project(bytes) {
        let _ = (project.name(), project.references(), project.signed());
        for module in project.modules() {
            let _ = project.source(module);
        }
    }
    if let Ok(compound) = Compound::open(bytes) {
        let storages: Vec<String> = compound
            .entries()
            .iter()
            .filter(|e| e.kind == calcvba_ovba::cfb::EntryKind::Storage)
            .map(|e| e.path.clone())
            .collect();
        for entry in compound.entries() {
            let _ = compound.read_entry(entry);
        }
        for path in storages {
            let _ = compound.extract_storage(&path);
        }
    }
    let _ = calcvba_ovba::compress::decompress(bytes, 1 << 20);
    let _ = calcvba_ovba::compress::decompress(bytes.get(1..).unwrap_or(&[]), 1 << 20);
}

#[test]
fn mutated_projects_never_panic_or_run_away() {
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    for name in [
        "FormsWorkbook.vbaProject.bin",
        "MetadataWorkbook.vbaProject.bin",
    ] {
        let original = fixture(name);
        for case in 0..1500 {
            let mut bytes = original.clone();
            match case % 4 {
                0 => {
                    for _ in 0..1 + rng.below(8) {
                        let at = rng.below(bytes.len());
                        bytes[at] = rng.next() as u8;
                    }
                }
                1 => bytes.truncate(rng.below(bytes.len())),
                2 => {
                    // A random 32-bit field set to an extreme value.
                    let at = rng.below(bytes.len() - 4);
                    let value =
                        [0, 1, 0x7FFF_FFFF, 0xFFFF_FFFA, 0xFFFF_FFFF, 0x8000_0000][rng.below(6)];
                    bytes[at..at + 4].copy_from_slice(&u32::to_le_bytes(value));
                }
                _ => {
                    // Header and directory fields only, where the structure is.
                    for _ in 0..4 {
                        let at = rng.below(512.min(bytes.len()));
                        bytes[at] = rng.next() as u8;
                    }
                }
            }
            let started = std::time::Instant::now();
            let ((), peak) = peak_of(|| exercise(&bytes));
            assert!(
                started.elapsed().as_secs() < 5 && peak < 64 << 20,
                "{name} case {case}: {:?}, {peak} bytes",
                started.elapsed()
            );
        }
    }
}

#[test]
fn random_bytes_behind_a_valid_signature_never_panic() {
    let mut rng = Rng(0x2545_F491_4F6C_DD1D);
    for case in 0..2000 {
        let len = 8 + rng.below(6000);
        let mut bytes: Vec<u8> = (0..len).map(|_| rng.next() as u8).collect();
        bytes[..8].copy_from_slice(&calcvba_ovba::cfb::SIGNATURE);
        if len >= 0x22 && case % 2 == 0 {
            bytes[0x1A..0x1C].copy_from_slice(&3u16.to_le_bytes());
            bytes[0x1E..0x20].copy_from_slice(&9u16.to_le_bytes());
            bytes[0x20..0x22].copy_from_slice(&6u16.to_le_bytes());
        }
        exercise(&bytes);
    }
}

#[test]
fn many_streams_sharing_one_chain_are_not_extracted_once_each() {
    // 2000 streams all claim the same 300 KB chain: a valid file never holds more stream bytes
    // than it has sectors, so extracting the storage must not copy the chain 2000 times.
    let n = 2002usize;
    let data_sectors = 600usize;
    let mut data = with_directory(n, data_sectors, |k, e| match k {
        0 => {
            e[0x42] = 5;
            put32(e, 0x4C, 1);
        }
        1 => put32(e, 0x4C, 2),
        _ => {
            e[0x42] = 2;
            put32(e, 0x74, 0); // patched below
            e[0x78..0x80].copy_from_slice(&300_000u64.to_le_bytes());
            put32(e, 0x48, if k + 1 < n { k as u32 + 1 } else { FREE });
        }
    });
    // The data chain's first sector: after the FAT and directory sectors.
    let dir_sectors = n.div_ceil(4);
    let fat_sectors = (dir_sectors + data_sectors + 1).div_ceil(128);
    let first = (fat_sectors + dir_sectors) as u32;
    let base = 512 * (1 + fat_sectors);
    for k in 2..n {
        put32(&mut data, base + 128 * k + 0x74, first);
    }
    let ((), peak) = peak_of(|| {
        let compound = Compound::open(&data).expect("a well-formed directory");
        let _ = compound.extract_storage("a");
    });
    assert!(
        peak < 8 * data.len(),
        "held {peak} bytes for a {} byte file",
        data.len()
    );
}

mod variants {
    use super::*;
    use calcvba_ovba::cfb_write::{Node, write};
    use calcvba_ovba::compress::{DecompressError, compress, decompress};
    use calcvba_ovba::{
        Limits, ReadError, SourceModule, SourceModuleKind, WriteError, read_project,
        read_project_with_limits, write_project,
    };

    fn record(id: u16, data: &[u8]) -> Vec<u8> {
        let mut out = id.to_le_bytes().to_vec();
        out.extend((data.len() as u32).to_le_bytes());
        out.extend(data);
        out
    }

    /// A compound file holding `VBA/dir` as the given records.
    fn project_with_dir(dir: &[u8]) -> Vec<u8> {
        write(vec![(
            "VBA".to_owned(),
            Node::Storage(vec![("dir".to_owned(), Node::Stream(compress(dir)))]),
        )])
        .unwrap()
    }

    fn invalid_text(error: DecompressError) -> &'static str {
        match error {
            DecompressError::Invalid(what) => what,
            DecompressError::Limit => "limit",
            _ => "other",
        }
    }

    #[test]
    fn every_read_error_is_reachable() {
        assert!(matches!(
            read_project(b"nope"),
            Err(ReadError::NotCompound(_))
        ));
        // A code page no decoder exists for still reads; only decoding source text reports it
        // (tests/it/ovba.rs an_unmappable_code_page_still_lists_the_modules).
        let mut dir = record(0x03, &1u16.to_le_bytes());
        dir.extend(record(0x04, b"P"));
        assert!(read_project(&project_with_dir(&dir)).is_ok());
        // A record that runs past the stream.
        let mut dir = record(0x04, b"P");
        dir.extend(&0x19u16.to_le_bytes());
        dir.extend(&1000u32.to_le_bytes());
        assert!(matches!(
            read_project(&project_with_dir(&dir)).err(),
            Some(ReadError::Invalid(_))
        ));
        // A module with no stream name.
        let mut dir = record(0x04, b"P");
        dir.extend(record(0x19, b"M"));
        dir.extend(record(0x2b, b""));
        let blob = project_with_dir(&dir);
        assert!(matches!(
            read_project(&blob).err(),
            Some(ReadError::Invalid(_))
        ));
        let tiny = Limits {
            max_dir_bytes: 4,
            ..Limits::default()
        };
        assert_eq!(
            read_project_with_limits(&blob, tiny).err(),
            Some(ReadError::Limit("decompressed bytes"))
        );
        // A dir that is not a compressed container.
        let broken = write(vec![(
            "VBA".to_owned(),
            Node::Storage(vec![("dir".to_owned(), Node::Stream(vec![9, 9, 9]))]),
        )])
        .unwrap();
        assert!(matches!(
            read_project(&broken).err(),
            Some(ReadError::Invalid(_))
        ));
        // Every variant formats.
        for error in [
            ReadError::NotCompound("x".into()),
            ReadError::NoProject,
            ReadError::Invalid("x".into()),
            ReadError::Limit("x"),
            ReadError::Codepage(1),
        ] {
            assert!(!error.to_string().is_empty());
        }
    }

    #[test]
    fn every_write_error_is_reachable() {
        let module = |name, source| SourceModule {
            name,
            kind: SourceModuleKind::Standard,
            source,
        };
        assert!(matches!(
            write_project(&[module("1x", "")]),
            Err(WriteError::ModuleName(_))
        ));
        assert!(matches!(
            write_project(&[module("A", "Attribute VB_Name = \"A\"")]),
            Err(WriteError::Source(_))
        ));
        assert!(matches!(
            write_project(&[module("A", "a\0b")]),
            Err(WriteError::Source(_))
        ));
        assert!(matches!(
            write_project(&[module("A", "' \u{20ac}\u{4e2d}")]),
            Err(WriteError::Source(_))
        ));
        let many: Vec<SourceModule> = (0..1025)
            .map(|k| module(Box::leak(format!("M{k}").into_boxed_str()), ""))
            .collect();
        assert_eq!(
            write_project(&many).err(),
            Some(WriteError::Limit("module count"))
        );
        let big = " ".repeat(4 * 1024 * 1024 + 1);
        assert_eq!(
            write_project(&[module("A", &big)]).err(),
            Some(WriteError::Limit("module bytes"))
        );
        let three = " ".repeat(3 * 1024 * 1024);
        assert_eq!(
            write_project(&[
                module("A", &three),
                module("B", &three),
                module("C", &three)
            ])
            .err(),
            Some(WriteError::Limit("project bytes"))
        );
        for error in [
            WriteError::ModuleName("x".into()),
            WriteError::Source("x".into()),
            WriteError::Limit("x"),
        ] {
            assert!(!error.to_string().is_empty());
        }
    }

    #[test]
    fn every_decompress_error_is_reachable() {
        let cases: [(&[u8], &str); 8] = [
            (&[], "signature"),
            (&[1, 0], "chunk header"),
            (&[1, 0, 0, 0], "chunk signature"),
            (&[1, 0xff, 0xbf], "chunk size"),
            (&[1, 0x00, 0x30, 1], "raw chunk size"),
            (&[1, 0x01, 0xb0, 0x01, 0x00], "copy token"),
            (
                &[1, 0x02, 0xb0, 0x01, 0x00, 0x00],
                "copy distance or expanded chunk size",
            ),
            (&[1, 0x01, 0xb0, 0x01], "chunk size"),
        ];
        for (input, what) in cases {
            let got = decompress(input, 1 << 20).err().map(invalid_text);
            assert_eq!(got, Some(what), "{input:?}");
        }
        // A chunk expanding past 4096 bytes: 4097 literals in a 4096-byte chunk.
        let mut chunk = vec![1u8];
        let mut body = Vec::new();
        for _ in 0..4097usize.div_ceil(8) {
            body.push(0xff);
            body.extend([0u8; 8]);
        }
        let header = 0xb000u16 | (body.len() as u16 - 1);
        chunk.extend(header.to_le_bytes());
        chunk.extend(body);
        assert!(decompress(&chunk, 1 << 20).is_err());
        // The limit, for a literal and for a copy token and for a raw chunk.
        let packed = compress(&[7u8; 5000]);
        assert_eq!(decompress(&packed, 10).err(), Some(DecompressError::Limit));
        assert_eq!(
            decompress(&packed, 4999).err(),
            Some(DecompressError::Limit)
        );
        assert_eq!(decompress(&packed, 5000).unwrap().len(), 5000);
        let mut raw = vec![1u8, 0xff, 0x3f];
        raw.extend([1u8; 4096]);
        assert_eq!(decompress(&raw, 4095).err(), Some(DecompressError::Limit));
        assert_eq!(decompress(&packed, usize::MAX).unwrap().len(), 5000);
        for error in [DecompressError::Invalid("x"), DecompressError::Limit] {
            assert!(!error.to_string().is_empty());
        }
    }

    #[test]
    fn random_data_round_trips_and_random_containers_never_panic() {
        let mut rng = Rng(0x1234_5678_9ABC_DEF1);
        for case in 0..300 {
            let len = rng.below(9000);
            let alphabet = [2, 4, 40, 256][case % 4];
            let data: Vec<u8> = (0..len).map(|_| rng.below(alphabet) as u8).collect();
            // A trailing NUL is padding to the reader, so compare without it.
            let trimmed = data.iter().rposition(|b| *b != 0).map_or(0, |k| k + 1);
            let back = decompress(&compress(&data), usize::MAX).unwrap();
            assert_eq!(
                &back[..len.min(back.len())][..trimmed.min(back.len())],
                &data[..trimmed.min(back.len())]
            );
            let mut junk: Vec<u8> = (0..rng.below(300)).map(|_| rng.next() as u8).collect();
            if let Some(first) = junk.first_mut() {
                *first = 1;
            }
            let _ = decompress(&junk, 1 << 16);
        }
    }
}

#[test]
fn a_thousand_modules_on_one_big_stream_cost_a_bounded_amount() {
    use calcvba_ovba::cfb_write::{Node, write};
    use calcvba_ovba::compress::compress;
    let record = |id: u16, data: &[u8]| {
        let mut out = id.to_le_bytes().to_vec();
        out.extend((data.len() as u32).to_le_bytes());
        out.extend(data);
        out
    };
    let mut dir = record(0x04, b"P");
    for k in 0..1024 {
        dir.extend(record(0x19, format!("M{k}").as_bytes()));
        dir.extend(record(0x1a, b"Big"));
        // Past the end of the stream, so each module fails after its stream is fetched.
        dir.extend(record(0x31, &0x7FFF_FFF0u32.to_le_bytes()));
        dir.extend(record(0x2b, b""));
    }
    let big = compress(&vec![b' '; 3 << 20]);
    let blob = write(vec![(
        "VBA".to_owned(),
        Node::Storage(vec![
            ("dir".to_owned(), Node::Stream(compress(&dir))),
            ("Big".to_owned(), Node::Stream(big)),
        ]),
    )])
    .unwrap();
    let started = std::time::Instant::now();
    let (project, peak) = peak_of(|| calcvba_ovba::read_project(&blob));
    assert!(project.is_ok());
    assert!(
        started.elapsed().as_secs() < 3 && peak < 16 << 20,
        "{:?}, {peak} bytes for {} bytes",
        started.elapsed(),
        blob.len()
    );
}

/// Opening a project lists its modules; it does not decompress every module's source.
#[test]
fn opening_a_project_does_not_decompress_every_module() {
    use calcvba_ovba::cfb_write::{Node, write};
    use calcvba_ovba::compress::compress;
    let record = |id: u16, data: &[u8]| {
        let mut out = id.to_le_bytes().to_vec();
        out.extend((data.len() as u32).to_le_bytes());
        out.extend(data);
        out
    };
    let mut dir = record(0x04, b"P");
    let mut streams = Vec::new();
    let packed = compress(&vec![b' '; 64 << 10]);
    for k in 0..64 {
        dir.extend(record(0x19, format!("M{k}").as_bytes()));
        dir.extend(record(0x1a, format!("M{k}").as_bytes()));
        dir.extend(record(0x31, &0u32.to_le_bytes()));
        dir.extend(record(0x2b, b""));
        streams.push((format!("M{k}"), Node::Stream(packed.clone())));
    }
    streams.push(("dir".to_owned(), Node::Stream(compress(&dir))));
    let blob = write(vec![("VBA".to_owned(), Node::Storage(streams))]).unwrap();
    let before = ALLOCATED.with(Cell::get);
    let project = calcvba_ovba::read_project(&blob).unwrap();
    let allocated = ALLOCATED.with(Cell::get) - before;
    assert_eq!(project.modules().len(), 64);
    assert!(
        allocated < 1 << 20,
        "{allocated} bytes allocated to list 64 modules"
    );
    let first = &project.modules()[0];
    assert_eq!(project.source_bytes(first).unwrap().len(), 64 << 10);
}

#[test]
fn the_writer_refuses_duplicate_siblings_and_forbidden_names() {
    use calcvba_ovba::cfb_write::{Node, write};
    let stream = |name: &str| (name.to_owned(), Node::Stream(vec![1]));
    assert!(write(vec![stream("A"), stream("B")]).is_some());
    // MS-CFB compares names without regard to case: one name twice cannot be searched for.
    assert!(write(vec![stream("A"), stream("A")]).is_none());
    assert!(write(vec![stream("Abc"), stream("aBC")]).is_none());
    assert!(
        write(vec![(
            "S".to_owned(),
            Node::Storage(vec![stream("x"), stream("X")])
        )])
        .is_none()
    );
    // The same name under different storages is fine.
    assert!(
        write(vec![
            ("S".to_owned(), Node::Storage(vec![stream("x")])),
            ("T".to_owned(), Node::Storage(vec![stream("x")])),
        ])
        .is_some()
    );
    for name in ["a/b", "a\\b", "a:b", "a!b", "a\0b", ""] {
        assert!(write(vec![stream(name)]).is_none(), "{name:?}");
    }
}

#[test]
fn a_compound_file_error_displays_and_is_an_error_without_tracker_ids() {
    let error = Compound::open(b"short").err().unwrap();
    let text = error.to_string();
    assert!(text.contains("header"), "{text}");
    let boxed: Box<dyn std::error::Error> = Box::new(error);
    assert!(!boxed.to_string().contains("dc-"));
}
