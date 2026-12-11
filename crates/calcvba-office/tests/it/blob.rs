//! The blob route a host takes: it keeps the package and hands over only `vbaProject.bin`.
use calcvba_office::{Error, ModuleKind, OfficeFile, Project, compression};
use std::{
    io::{Cursor, Read, Write},
    path::PathBuf,
};

fn part(case: &str) -> Vec<u8> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join(format!("tests/fixtures/{case}/workbook.xlsm"));
    let mut zip = zip::ZipArchive::new(std::fs::File::open(path).unwrap()).unwrap();
    let mut bytes = Vec::new();
    zip.by_name("xl/vbaProject.bin")
        .unwrap()
        .read_to_end(&mut bytes)
        .unwrap();
    bytes
}

#[test]
fn a_blob_reads_as_the_package_reads() {
    for case in ["dictionary", "collection", "events"] {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join(format!("tests/fixtures/{case}/workbook.xlsm"));
        let office = OfficeFile::open(path).unwrap();
        let blob = Project::read_bin(&part(case)).unwrap();
        assert_eq!(blob.properties, office.project.properties, "{case}");
        assert_eq!(blob.references, office.project.references, "{case}");
        assert_eq!(blob.modules, office.project.modules, "{case}");
        assert_eq!(
            blob.to_manifest().unwrap().modules,
            office.project.to_manifest().unwrap().modules,
            "{case}"
        );
    }
}

#[test]
fn put_module_replaces_code_and_adds_standard_and_class_modules() {
    let mut project = Project::read_bin(&part("dictionary")).unwrap();
    let before = project.modules.len();
    project
        .put_module(
            "Api",
            ModuleKind::Standard,
            "Public Function RunProbe() As String\n    RunProbe = \"changed\"\nEnd Function\n",
        )
        .unwrap();
    project
        .put_module(
            "Extra",
            ModuleKind::Standard,
            "Public Function Twice(x As Double) As Double\r\n    Twice = 2 * x\r\nEnd Function\r\n",
        )
        .unwrap();
    project
        .put_module("Holder", ModuleKind::Class, "Public Value As Variant\r\n")
        .unwrap();
    let written = Project::read_bin(&project.to_bin().unwrap()).unwrap();
    assert_eq!(written.modules.len(), before + 2);
    let module = |name: &str| written.modules.iter().find(|m| m.name == name).unwrap();
    assert_eq!(module("Api").kind, ModuleKind::Standard);
    assert!(module("Api").code().contains("RunProbe = \"changed\""));
    assert_eq!(module("Api").attribute("VB_Name"), Some("\"Api\""));
    assert_eq!(module("Extra").kind, ModuleKind::Standard);
    assert!(module("Extra").code().contains("Twice = 2 * x"));
    assert_eq!(module("Holder").kind, ModuleKind::Class);
    assert_eq!(module("Holder").attribute("VB_Exposed"), Some("False"));
    assert!(module("Holder").code().contains("Public Value As Variant"));
    // The document modules and references are the original's.
    let original = Project::read_bin(&part("dictionary")).unwrap();
    assert_eq!(written.references, original.references);
    for document in original
        .modules
        .iter()
        .filter(|m| m.kind == ModuleKind::Document)
    {
        let written = module(&document.name);
        assert_eq!(
            (&written.kind, &written.source, &written.document_version),
            (&document.kind, &document.source, &document.document_version)
        );
    }
    let manifest = written.to_manifest().unwrap();
    assert!(manifest.modules.iter().any(|m| m.module_name == "Holder"));
}

#[test]
fn project_document_name_matches_dir_ignoring_case() {
    let mut authored = Project::read_bin(&part("strings")).unwrap();
    authored.add_worksheet_document("ProbeSheet").unwrap();
    let mut compound = cfb::CompoundFile::open(Cursor::new(authored.to_bin().unwrap())).unwrap();
    let mut metadata = String::new();
    compound
        .open_stream("/PROJECT")
        .unwrap()
        .read_to_string(&mut metadata)
        .unwrap();
    assert!(metadata.contains("Document=ProbeSheet/"));
    let metadata = metadata.replace("Document=ProbeSheet/", "Document=PROBEsheet/");
    compound
        .create_stream("/PROJECT")
        .unwrap()
        .write_all(metadata.as_bytes())
        .unwrap();

    let project = Project::read_bin(&compound.into_inner().into_inner()).unwrap();
    let module = project
        .modules
        .iter()
        .find(|module| module.name == "ProbeSheet")
        .unwrap();
    assert_eq!(module.kind, ModuleKind::Document);
    assert_eq!(
        module.host_document_type().unwrap().as_deref(),
        Some("Excel.Worksheet")
    );
}

#[test]
fn writing_a_new_worksheet_document_preserves_the_original_document() {
    let mut project = Project::read_bin(&part("dictionary")).unwrap();
    project
        .put_module("Sheet1", ModuleKind::Document, "' preserved VBA source\n")
        .unwrap();
    let original = project
        .modules
        .iter()
        .find(|module| module.name == "Sheet1")
        .unwrap()
        .clone();

    // mac1 case 15 on Excel 16.0.20625. The host chooses Sheet2 for its
    // replacement worksheet and keeps Sheet1's document and code.
    project.add_worksheet_document("Sheet2").unwrap();
    let modules = project.modules.clone();
    for name in ["SHEET2", "DIR", "Invalid/Name"] {
        assert!(project.add_worksheet_document(name).is_err(), "{name}");
    }
    assert_eq!(project.modules, modules);
    let written = Project::read_bin(&project.to_bin().unwrap()).unwrap();
    let old = written
        .modules
        .iter()
        .find(|module| module.name == "Sheet1")
        .unwrap();
    assert_eq!(old.kind, original.kind);
    assert_eq!(old.stream_name, original.stream_name);
    assert_eq!(old.source, original.source);
    assert_eq!(old.document_version, original.document_version);

    let inserted = written
        .modules
        .iter()
        .find(|module| module.name == "Sheet2")
        .unwrap();
    assert_eq!(inserted.kind, ModuleKind::Document);
    assert_eq!(inserted.stream_name, "Sheet2");
    assert_eq!(inserted.document_version.as_deref(), Some("&H00000000"));
    assert_eq!(inserted.attribute("VB_Name"), Some("\"Sheet2\""));
    assert_eq!(
        inserted.attribute("VB_Base"),
        Some("\"0{00020820-0000-0000-C000-000000000046}\"")
    );
    assert_eq!(inserted.attribute("VB_Customizable"), Some("True"));
    assert!(inserted.code().is_empty());
    let manifest = written.to_manifest().unwrap();
    let unit = manifest
        .modules
        .iter()
        .find(|module| module.module_name == "Sheet2")
        .unwrap();
    assert_eq!(
        unit.attributes.host_document_type.as_deref(),
        Some("Excel.Worksheet")
    );
    assert!(unit.attributes.vb_predeclared_id && unit.attributes.vb_exposed);
}

#[test]
fn writing_a_replacement_workbook_document_preserves_the_orphan() {
    let mut project = Project::read_bin(&part("dictionary")).unwrap();
    project.put_module("ThisWorkbook", ModuleKind::Document,
        "Private Sub Workbook_Open()\n    Me.Worksheets(1).Range(\"C1\").Value2 = 31\nEnd Sub\n").unwrap();
    let orphan = project
        .modules
        .iter()
        .find(|module| module.name == "ThisWorkbook")
        .unwrap()
        .clone();

    // mac1 cases 56 and 63, Excel 16.0.20625. A replacement has an empty body.
    // The host chooses the next available workbook code name and keeps the old modules.
    project.add_workbook_document("ThisWorkbook1").unwrap();
    project.add_workbook_document("ThisWorkbook2").unwrap();
    let before = project.modules.clone();
    for duplicate in ["thisworkbook", "THISWORKBOOK1", "Sheet1"] {
        assert!(
            project.add_workbook_document(duplicate).is_err(),
            "{duplicate}"
        );
    }
    assert_eq!(project.modules, before);

    let written = Project::read_bin(&project.to_bin().unwrap()).unwrap();
    let find = |name| {
        written
            .modules
            .iter()
            .find(|module| module.name == name)
            .unwrap()
    };
    let retained = find("ThisWorkbook");
    assert_eq!(retained.kind, orphan.kind);
    assert_eq!(retained.source, orphan.source);
    assert_eq!(retained.stream_name, orphan.stream_name);
    assert_eq!(retained.document_version, orphan.document_version);
    let manifest = written.to_manifest().unwrap();
    for name in ["ThisWorkbook1", "ThisWorkbook2"] {
        let inserted = find(name);
        assert_eq!(inserted.kind, ModuleKind::Document);
        assert_eq!(inserted.stream_name, name);
        assert!(inserted.code().is_empty());
        assert_eq!(inserted.document_version.as_deref(), Some("&H00000000"));
        assert_eq!(
            inserted.attribute("VB_Base"),
            Some("\"0{00020819-0000-0000-C000-000000000046}\"")
        );
        let unit = manifest
            .modules
            .iter()
            .find(|module| module.module_name == name)
            .unwrap();
        assert_eq!(
            unit.attributes.host_document_type.as_deref(),
            Some("Excel.Workbook")
        );
        assert!(unit.attributes.vb_predeclared_id && unit.attributes.vb_exposed);
    }
}

#[test]
fn put_module_refuses_attributes_kind_changes_and_new_documents() {
    let mut project = Project::read_bin(&part("dictionary")).unwrap();
    assert!(
        project
            .put_module(
                "Api",
                ModuleKind::Standard,
                "Attribute VB_Name = \"Api\"\r\n"
            )
            .is_err()
    );
    assert!(project.put_module("Api", ModuleKind::Class, "").is_err());
    assert!(
        project
            .put_module("Sheet9", ModuleKind::Document, "")
            .is_err()
    );
    assert!(
        project
            .put_module("Bad/Name", ModuleKind::Standard, "")
            .is_err()
    );
    // A refused change leaves the project as it was.
    assert_eq!(
        project.modules,
        Project::read_bin(&part("dictionary")).unwrap().modules
    );
}

/// The blob with one stream replaced.
fn with_stream(blob: &[u8], path: &str, bytes: &[u8]) -> Vec<u8> {
    let mut cfb = cfb::CompoundFile::open(Cursor::new(blob.to_vec())).unwrap();
    cfb.create_stream(path).unwrap().write_all(bytes).unwrap();
    cfb.into_inner().into_inner()
}

fn stream(blob: &[u8], path: &str) -> Vec<u8> {
    let mut cfb = cfb::CompoundFile::open(Cursor::new(blob.to_vec())).unwrap();
    let mut bytes = Vec::new();
    cfb.open_stream(path)
        .unwrap()
        .read_to_end(&mut bytes)
        .unwrap();
    bytes
}

#[test]
fn compressed_module_source_keeps_its_final_zero_byte() {
    let blob = part("dictionary");
    let project = Project::read_bin(&blob).unwrap();
    let module = project.modules.iter().find(|m| m.name == "Api").unwrap();
    let source = "Attribute VB_Name = \"Api\"\r\n' preserved bytes\r\n\0";
    let path = format!("/VBA/{}", module.stream_name);
    let mut replacement = stream(&blob, &path);
    replacement.truncate(module.text_offset() as usize);
    replacement.extend(compression::compress(source.as_bytes()).unwrap());

    let project = Project::read_bin(&with_stream(&blob, &path, &replacement)).unwrap();
    let module = project.modules.iter().find(|m| m.name == "Api").unwrap();
    assert_eq!(module.source, source);
}

// Ported from DNA Calc's calc-doc reader (removed when calc-doc began handing over the part as
// a blob): a truncated or padded directory and an unknown code page are errors, never panics.
#[test]
fn truncated_directories_and_an_unknown_code_page_are_errors_without_panics() {
    let blob = part("dictionary");
    let directory = compression::decompress(&stream(&blob, "/VBA/dir"), 1 << 20).unwrap();
    assert!(
        Project::read_bin(&with_stream(
            &blob,
            "/VBA/dir",
            &compression::compress(&directory).unwrap()
        ))
        .is_ok()
    );
    for end in 0..directory.len() {
        let truncated = with_stream(
            &blob,
            "/VBA/dir",
            &compression::compress(&directory[..end]).unwrap(),
        );
        assert!(Project::read_bin(&truncated).is_err(), "{end}");
    }
    // Bytes after the terminator are refused; zero padding is not (a raw final chunk carries it,
    // MS-OVBA 2.4.1.3.10).
    let mut trailing = directory.clone();
    trailing.push(1);
    assert!(
        Project::read_bin(&with_stream(
            &blob,
            "/VBA/dir",
            &compression::compress(&trailing).unwrap()
        ))
        .is_err()
    );
    let code_page_at = directory
        .windows(8)
        .position(|bytes| bytes[..6] == [3, 0, 2, 0, 0, 0])
        .unwrap()
        + 6;
    let mut unknown = directory;
    unknown[code_page_at..code_page_at + 2].copy_from_slice(&u16::MAX.to_le_bytes());
    assert!(matches!(
        Project::read_bin(&with_stream(
            &blob,
            "/VBA/dir",
            &compression::compress(&unknown).unwrap()
        )),
        Err(Error::Codepage(u16::MAX))
    ));
}

// Ported from the same reader: malformed compressed containers are refused before copying.
#[test]
fn malformed_compressed_streams_are_refused_before_copying() {
    for bytes in [&[][..], &[0], &[1, 0], &[1, 0, 0], &[1, 2, 0xb0, 1, 0, 0]] {
        assert!(compression::decompress(bytes, 4096).is_err(), "{bytes:?}");
    }
    // A literal A and an overlapping copy of three A bytes.
    let compressed = [1, 3, 0xb0, 2, b'A', 0, 0];
    assert_eq!(compression::decompress(&compressed, 4).unwrap(), b"AAAA");
    assert!(matches!(
        compression::decompress(&compressed, 3),
        Err(Error::Limit(_))
    ));
}

// Ported from the same reader: PROJECT's module declarations agree with the directory.
#[test]
fn project_declarations_that_conflict_with_the_directory_are_refused() {
    let blob = part("dictionary");
    let text = String::from_utf8(stream(&blob, "/PROJECT")).unwrap();
    assert!(text.contains("Module=Api"), "{text}");
    for replacement in [
        "Module=Api\r\nModule=Api",
        "Module=Api\r\nClass=Api",
        "Module=Api\r\nClass=Missing",
        "Module=Api\r\nBaseClass=Api",
        "Module=Api\r\nDocument=Api/&H00000000",
    ] {
        let changed = with_stream(
            &blob,
            "/PROJECT",
            text.replace("Module=Api", replacement).as_bytes(),
        );
        assert!(Project::read_bin(&changed).is_err(), "{replacement}");
    }
}

#[test]
fn writing_a_binary_workbook_keeps_the_outer_streams_and_discards_cache_bytes() {
    let part = part("dictionary");
    let mut project = cfb::CompoundFile::open(Cursor::new(part)).unwrap();
    let mut book =
        cfb::CompoundFile::create_with_version(cfb::Version::V4, Cursor::new(Vec::new())).unwrap();
    for entry in project
        .walk()
        .filter(|entry| entry.path() != std::path::Path::new("/"))
        .collect::<Vec<_>>()
    {
        let path = std::path::Path::new("/Macros").join(entry.path().strip_prefix("/").unwrap());
        if entry.is_storage() {
            book.create_storage_all(path).unwrap();
        } else {
            let mut bytes = Vec::new();
            project
                .open_stream(entry.path())
                .unwrap()
                .read_to_end(&mut bytes)
                .unwrap();
            book.create_storage_all(path.parent().unwrap()).unwrap();
            book.create_stream(path).unwrap().write_all(&bytes).unwrap();
        }
    }
    let outside = b"workbook stream stays byte-exact";
    book.create_stream("/Workbook")
        .unwrap()
        .write_all(outside)
        .unwrap();
    let pattern = b"obsolete cache payload for the CFB write-back test";
    book.create_stream("/Macros/VBA/__SRP_Test")
        .unwrap()
        .write_all(&pattern.repeat(2048))
        .unwrap();
    let input = book.into_inner().into_inner();

    let file = OfficeFile::read(&input, &Default::default()).unwrap();
    let changed = file.to_bytes().unwrap();
    assert_eq!(&changed[0x1a..0x1c], &4u16.to_le_bytes());
    assert_eq!(stream(&changed, "/Workbook"), outside);
    assert!(!changed.windows(pattern.len()).any(|bytes| bytes == pattern));
    let written = OfficeFile::read(&changed, &Default::default()).unwrap();
    assert_eq!(
        written.project.to_manifest().unwrap(),
        file.project.to_manifest().unwrap()
    );
}

#[test]
fn removing_a_deleted_sheets_document_writes_the_project_without_it() {
    // mac1 case 74, Excel 16.0.20625: after a macro deletes a sheet, its document module and
    // code are gone at once and stay gone after saving and reopening. The host deletes the
    // sheet and removes its document.
    let mut project = Project::read_bin(&part("dictionary")).unwrap();
    project.add_worksheet_document("Sheet2").unwrap();
    project
        .put_module(
            "Sheet2",
            ModuleKind::Document,
            "Public Sub Gone()\nEnd Sub\n",
        )
        .unwrap();
    let project = Project::read_bin(&project.to_bin().unwrap()).unwrap();
    let mut project = project;
    let others: Vec<_> = project
        .modules
        .iter()
        .filter(|module| module.name != "Sheet1")
        .cloned()
        .collect();
    for refused in ["Sheet9", "dir"] {
        assert!(project.remove_document(refused).is_err(), "{refused}");
    }
    if let Some(standard) = project
        .modules
        .iter()
        .find(|module| module.kind != ModuleKind::Document)
        .map(|module| module.name.clone())
    {
        assert!(project.remove_document(&standard).is_err(), "{standard}");
    }
    let workspace_line = |project: &Project| {
        project
            .project_stream
            .lines()
            .any(|line| line.starts_with("Sheet1="))
    };
    assert!(workspace_line(&project));
    project.remove_document("sheet1").unwrap();
    let written = Project::read_bin(&project.to_bin().unwrap()).unwrap();
    assert!(!workspace_line(&written));
    assert!(!written.project_stream.contains("Document=Sheet1"));
    assert_eq!(written.modules, others);
    let manifest = written.to_manifest().unwrap();
    assert!(
        manifest
            .modules
            .iter()
            .all(|module| !module.module_name.eq_ignore_ascii_case("Sheet1"))
    );
}
