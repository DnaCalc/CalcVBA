use calcvba_ovba::compress::{compress, decompress};
use calcvba_ovba::{
    Limits, ModuleKind, ReadError, SourceModule, SourceModuleKind, WriteError, read_project,
    read_project_with_limits, write_project,
};

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(format!(
        "{}/tests/fixtures/{name}",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap()
}

fn metadata_directory() -> Vec<u8> {
    use calcvba_ovba::cfb::Compound;
    let blob = fixture("MetadataWorkbook.vbaProject.bin");
    let compound = Compound::open(&blob).unwrap();
    let packed = compound.read("VBA/dir").unwrap().unwrap();
    decompress(&packed, Limits::default().max_dir_bytes).unwrap()
}

#[test]
fn directory_codec_retains_metadata_from_a_saved_excel_project() {
    use calcvba_ovba::directory;

    let bytes = metadata_directory();
    let dir = directory::read(&bytes, 16).unwrap();
    assert_eq!(dir.properties.description, "Café \"project\"");
    assert_eq!(dir.properties.constants, "Enabled = -1 : Number = 255");
    assert_eq!(dir.properties.help_context, 1873);
    assert_eq!(
        dir.references
            .iter()
            .map(|reference| reference.name.as_str())
            .collect::<Vec<_>>(),
        ["stdole", "Office", "MSForms"]
    );
    assert!(matches!(
        dir.references[2].kind,
        directory::ReferenceKind::Control { .. }
    ));
    assert!(
        dir.modules
            .iter()
            .any(|module| module.name == "ExampleForm" && module.private)
    );
}

// dc-711ye: Excel 16.0.20625.20174 opened and ran authored projects with each of these
// directory layouts (reader-variants, 2026-12-08).
#[test]
fn directory_reads_lcid_invoke_before_lcid() {
    use calcvba_ovba::directory;

    let mut bytes = metadata_directory();
    let expected = directory::read(&bytes, 16).unwrap();
    let lcid = 10 + 10 * usize::from(expected.properties.compat_version.is_some());
    bytes[lcid..lcid + 20].rotate_left(10);
    assert_eq!(directory::read(&bytes, 16).unwrap(), expected);
}

#[test]
fn directory_reads_project_name_after_doc_string() {
    use calcvba_ovba::directory;

    fn record_end(bytes: &[u8], at: usize) -> usize {
        let length = u32::from_le_bytes(bytes[at + 2..at + 6].try_into().unwrap());
        at + 6 + length as usize
    }

    let mut bytes = metadata_directory();
    let expected = directory::read(&bytes, 16).unwrap();
    let name = 38 + 10 * usize::from(expected.properties.compat_version.is_some());
    let name_end = record_end(&bytes, name);
    let description_end = record_end(&bytes, record_end(&bytes, name_end));
    bytes[name..description_end].rotate_left(name_end - name);
    assert_eq!(directory::read(&bytes, 16).unwrap(), expected);
}

#[test]
fn extracted_storage_retains_its_class_id_and_state_bits() {
    use calcvba_ovba::cfb::Compound;
    use calcvba_ovba::cfb_write::{Node, write};

    fn directory_entry_offset(bytes: &[u8], index: usize) -> usize {
        let directory = u32::from_le_bytes(bytes[0x30..0x34].try_into().unwrap()) as usize;
        (directory + 1) * 512 + index * 128
    }

    let mut bytes = write(vec![(
        "Project".into(),
        Node::Storage(vec![("Dáta".into(), Node::Stream(vec![42]))]),
    )])
    .unwrap();
    let storage = directory_entry_offset(&bytes, 1);
    let class_id = [0x23; 16];
    let state_bits = 0x1020u32.to_le_bytes();
    bytes[storage + 0x50..storage + 0x60].copy_from_slice(&class_id);
    bytes[storage + 0x60..storage + 0x64].copy_from_slice(&state_bits);

    let compound = Compound::open(&bytes).unwrap();
    let extracted = compound.extract_storage("Project").unwrap().unwrap();
    let root = directory_entry_offset(&extracted, 0);
    assert_eq!(&extracted[root + 0x50..root + 0x60], &class_id);
    assert_eq!(&extracted[root + 0x60..root + 0x64], &state_bits);
    assert_eq!(
        Compound::open(&extracted).unwrap().read("DÁTA").unwrap(),
        Some(vec![42])
    );
}

/// Native Excel saves (the same workbook twice): document, standard and form modules.
#[test]
fn reads_the_modules_of_a_project_excel_saved() {
    for file in [
        "FormsWorkbook.vbaProject.bin",
        "MetadataWorkbook.vbaProject.bin",
    ] {
        let bytes = fixture(file);
        let project = read_project(&bytes).unwrap();
        assert_eq!(project.name(), "VBAProject");
        assert_eq!(project.code_page(), 1252);
        assert!(!project.signed());
        assert_eq!(project.references(), ["stdole", "Office", "MSForms"]);
        let listed: Vec<_> = project
            .modules()
            .iter()
            .map(|m| (m.name.as_str(), m.kind, m.private, project.source_len(m)))
            .collect();
        assert_eq!(
            listed,
            [
                ("ThisWorkbook", ModuleKind::Document, false, Some(305)),
                ("Sheet1", ModuleKind::Document, false, Some(299)),
                ("Api", ModuleKind::Standard, false, Some(502)),
                ("ExampleForm", ModuleKind::Designer, true, Some(408)),
            ]
        );
        let form = &project.modules()[3];
        let source = project.source(form).unwrap();
        assert!(source.starts_with("Attribute VB_Name = \"ExampleForm\"\r\n"));
        assert!(
            source.ends_with(
                "Public Function Answer() As Long\r\n Answer = 42\r\nEnd Function\r\n\r\n"
            )
        );
        assert_eq!(
            Some(project.source_bytes(form).unwrap().len()),
            project.source_len(form)
        );
    }
}

#[test]
fn a_written_project_reads_back_with_its_kinds_and_source() {
    let class = format!("' €\n{}Public Value As Long\n", "' padding\n".repeat(500));
    let input = [
        SourceModule {
            name: "ThisWorkbook",
            kind: SourceModuleKind::Workbook,
            source: "",
        },
        SourceModule {
            name: "Module1",
            kind: SourceModuleKind::Standard,
            source: "Sub A()\nEnd Sub\n",
        },
        SourceModule {
            name: "Counter",
            kind: SourceModuleKind::Class,
            source: &class,
        },
    ];
    let blob = write_project(&input).unwrap();
    assert_eq!(blob, write_project(&input).unwrap(), "deterministic");
    let project = read_project(&blob).unwrap();
    let kinds: Vec<_> = project
        .modules()
        .iter()
        .map(|m| (m.name.as_str(), m.kind))
        .collect();
    assert_eq!(
        kinds,
        [
            ("ThisWorkbook", ModuleKind::Document),
            ("Module1", ModuleKind::Standard),
            ("Counter", ModuleKind::Class)
        ]
    );
    let counter = &project.modules()[2];
    assert_eq!(counter.source_offset, 0);
    assert!(
        project
            .source(counter)
            .unwrap()
            .ends_with(&class.replace('\n', "\r\n"))
    );
}

#[test]
fn writer_refuses_bad_names_and_attributes() {
    let module = |name, source| SourceModule {
        name,
        kind: SourceModuleKind::Standard,
        source,
    };
    assert_eq!(
        write_project(&[module("1bad", "")]),
        Err(WriteError::ModuleName("1bad".into()))
    );
    assert_eq!(
        write_project(&[module("A", ""), module("a", "")]),
        Err(WriteError::ModuleName("a".into()))
    );
    assert_eq!(
        write_project(&[module("A", "Attribute VB_Name = \"x\"")]),
        Err(WriteError::Source("A".into()))
    );
    // A member's own attribute, as a default member and an enumerator have.
    let member = "Attribute Value.VB_UserMemId = 0";
    assert!(write_project(&[module("A", member)]).is_ok());
}

#[test]
fn compression_round_trips_and_refuses_what_expands_past_the_limit() {
    let text: Vec<u8> = (0..20_000u32)
        .map(|i| b"abcabcabd\r\n"[(i % 11) as usize])
        .collect();
    let packed = compress(&text);
    assert!(packed.len() < text.len());
    assert_eq!(decompress(&packed, usize::MAX).unwrap(), text);
    assert!(decompress(&packed, 100).is_err());
    assert!(decompress(&[2, 0, 0], 100).is_err());
}

#[test]
fn a_limit_stops_a_project_whose_module_expands_too_far() {
    let bytes = fixture("FormsWorkbook.vbaProject.bin");
    let tight = Limits {
        max_module_bytes: 100,
        ..Limits::default()
    };
    let project = read_project_with_limits(&bytes, tight).unwrap();
    assert!(
        project
            .modules()
            .iter()
            .all(|m| project.source_len(m).is_none()),
        "listed without length"
    );
    assert_eq!(
        project.source(&project.modules()[0]).err(),
        Some(ReadError::Limit("decompressed bytes"))
    );
    let few = Limits {
        max_modules: 2,
        ..Limits::default()
    };
    assert_eq!(
        read_project_with_limits(&bytes, few).err(),
        Some(ReadError::Limit("module count"))
    );
}

#[test]
fn not_a_project_is_refused_without_panicking() {
    assert!(matches!(
        read_project(b"PK\x03\x04"),
        Err(ReadError::NotCompound(_))
    ));
    // A compound file with no VBA storage.
    let plain = calcvba_ovba::cfb_write::write(vec![(
        "Workbook".into(),
        calcvba_ovba::cfb_write::Node::Stream(vec![1, 2, 3]),
    )])
    .unwrap();
    assert_eq!(read_project(&plain).err(), Some(ReadError::NoProject));
    // Every truncation and a byte flip at stride positions of a real project: an error or a
    // project, never a panic.
    let bytes = fixture("MetadataWorkbook.vbaProject.bin");
    for len in (0..bytes.len()).step_by(37) {
        let _ = read_project(&bytes[..len]).map(|p| {
            p.modules().iter().for_each(|m| {
                let _ = p.source(m);
            })
        });
    }
    for at in (0..bytes.len()).step_by(61) {
        let mut flipped = bytes.clone();
        flipped[at] ^= 0xff;
        let _ = read_project(&flipped).map(|p| {
            p.modules().iter().for_each(|m| {
                let _ = p.source(m);
            })
        });
    }
}

/// A module whose stream is damaged is listed without a length; the others still read.
#[test]
fn a_damaged_module_stream_is_listed_without_source() {
    let modules = [
        SourceModule {
            name: "Good",
            kind: SourceModuleKind::Standard,
            source: "Sub A()\nEnd Sub\n",
        },
        SourceModule {
            name: "Bad",
            kind: SourceModuleKind::Standard,
            source: "Sub B()\nEnd Sub\n",
        },
    ];
    let mut bytes = write_project(&modules).unwrap();
    let stream = {
        let compound = calcvba_ovba::cfb::Compound::open(&bytes).unwrap();
        compound.read("VBA/Bad").unwrap().unwrap()
    };
    let at = bytes.windows(8).position(|w| w == &stream[..8]).unwrap();
    bytes[at + 2] = 0; // the chunk header's signature bits
    let project = read_project(&bytes).unwrap();
    assert_eq!(project.modules().len(), 2);
    assert!(project.source_len(&project.modules()[0]).is_some());
    assert_eq!(project.source_len(&project.modules()[1]), None);
    assert!(matches!(
        project.source(&project.modules()[1]),
        Err(ReadError::Invalid(_))
    ));
    assert!(
        project
            .source(&project.modules()[0])
            .unwrap()
            .contains("Sub A()")
    );
}

/// The lengths are measured within a total budget: past it, modules are listed without one.
#[test]
fn the_total_expansion_budget_stops_measuring_lengths() {
    let bytes = fixture("FormsWorkbook.vbaProject.bin");
    let budget = Limits {
        max_total_bytes: 600,
        ..Limits::default()
    };
    let project = read_project_with_limits(&bytes, budget).unwrap();
    let measured = project
        .modules()
        .iter()
        .filter(|m| project.source_len(m).is_some())
        .count();
    assert!(measured > 0 && measured < project.modules().len());
    let last = project.modules().last().unwrap();
    assert!(
        project.source(last).unwrap().contains("Answer = 42"),
        "source is still available"
    );
}

/// `bytes` with the PROJECTCODEPAGE record of its `dir` stream set to `code_page`.
fn with_code_page(bytes: &[u8], code_page: u16) -> Vec<u8> {
    use calcvba_ovba::cfb::{Compound, EntryKind};
    use calcvba_ovba::cfb_write::{Node, write};
    let compound = Compound::open(bytes).unwrap();
    let mut root: Vec<(String, Node)> = Vec::new();
    for entry in compound.entries() {
        let mut data = match entry.kind {
            EntryKind::Stream => compound.read_entry(entry).unwrap(),
            _ => {
                if entry.kind == EntryKind::Storage {
                    insert(&mut root, &entry.path, Node::Storage(Vec::new()));
                }
                continue;
            }
        };
        if entry.path == "VBA/dir" {
            let mut dir = decompress(&data, usize::MAX).unwrap();
            let mut at = 0;
            while at + 6 <= dir.len() {
                let id = u16::from_le_bytes([dir[at], dir[at + 1]]);
                let size = u32::from_le_bytes(dir[at + 2..at + 6].try_into().unwrap()) as usize;
                if id == 3 {
                    dir[at + 6..at + 8].copy_from_slice(&code_page.to_le_bytes());
                    break;
                }
                at += 6 + size;
            }
            data = compress(&dir);
        }
        insert(&mut root, &entry.path, Node::Stream(data));
    }
    fn insert(level: &mut Vec<(String, Node)>, path: &str, node: Node) {
        match path.split_once('/') {
            None => level.push((path.to_owned(), node)),
            Some((head, rest)) => {
                let at = level.iter().position(|(n, _)| n == head).unwrap();
                let Node::Storage(kids) = &mut level[at].1 else {
                    panic!("not a storage")
                };
                insert(kids, rest, node);
            }
        }
    }
    write(root).unwrap()
}

fn two_modules() -> Vec<u8> {
    let modules = [
        SourceModule {
            name: "Module1",
            kind: SourceModuleKind::Standard,
            source: "Sub A()\nEnd Sub\n",
        },
        SourceModule {
            name: "Counter",
            kind: SourceModuleKind::Class,
            source: "Public Value As Long\n",
        },
    ];
    write_project(&modules).unwrap()
}

/// A code page the decoder cannot map does not reject the project: modules are listed and
/// their source bytes read; only the text decode reports the code page.
#[test]
fn an_unmappable_code_page_still_lists_the_modules() {
    let blob = two_modules();
    for code_page in [437u16, 850, 0, 12345] {
        let patched = with_code_page(&blob, code_page);
        let project = read_project(&patched).unwrap_or_else(|e| panic!("{code_page}: {e}"));
        let listed: Vec<_> = project
            .modules()
            .iter()
            .map(|m| (m.name.as_str(), m.kind))
            .collect();
        assert_eq!(
            listed,
            [
                ("Module1", ModuleKind::Standard),
                ("Counter", ModuleKind::Class)
            ],
            "{code_page}"
        );
        let first = &project.modules()[0];
        assert!(
            project
                .source_bytes(first)
                .unwrap()
                .starts_with(b"Attribute VB_Name")
        );
        assert_eq!(
            project.source(first).err(),
            Some(ReadError::Codepage(code_page))
        );
    }
}

/// Only the zero padding of a final raw chunk is dropped; NUL bytes a compressed container
/// decompresses to are source bytes.
#[test]
fn trailing_nuls_are_kept_except_the_padding_of_a_final_raw_chunk() {
    use calcvba_ovba::compress::decompress_source;
    let text = b"Sub A()\r\nEnd Sub\r\n\0\0\0";
    assert_eq!(decompress_source(&compress(text), 1 << 20).unwrap(), text);
    // An incompressible short tail is stored raw and padded: the padding goes.
    let mut noise = Vec::new();
    let mut x = 0x2545_f491u32;
    for _ in 0..4000 {
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        noise.push((x as u8) | 1);
    }
    let packed = compress(&noise);
    assert_eq!(decompress_source(&packed, 1 << 20).unwrap(), noise);
    assert_eq!(decompress(&packed, 1 << 20).unwrap().len(), 4096);
}

/// The fixtures are shipped in the crate: they name no local user.
#[test]
fn fixtures_carry_no_local_user_name() {
    for file in [
        "FormsWorkbook.vbaProject.bin",
        "MetadataWorkbook.vbaProject.bin",
    ] {
        let bytes = fixture(file);
        let wide: Vec<u8> = "GOVERT".encode_utf16().flat_map(u16::to_le_bytes).collect();
        for needle in [b"GOVERT".as_slice(), &wide] {
            assert!(!bytes.windows(needle.len()).any(|w| w == needle), "{file}");
        }
    }
}
