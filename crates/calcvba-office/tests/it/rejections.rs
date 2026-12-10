use calcvba_office::{Error, ModuleKind, OfficeFile, Project, ReadLimits};
use std::{
    io::{Cursor, Read, Write},
    path::PathBuf,
};
fn workbook() -> Vec<u8> {
    std::fs::read(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/strings/workbook.xlsm"),
    )
    .unwrap()
}
fn project_bin() -> Vec<u8> {
    let mut zip = zip::ZipArchive::new(Cursor::new(workbook())).unwrap();
    let mut bin = Vec::new();
    zip.by_name("xl/vbaProject.bin")
        .unwrap()
        .read_to_end(&mut bin)
        .unwrap();
    bin
}
#[test]
fn limits_and_document_identity_are_checked_before_saving() {
    let bytes = workbook();
    let limits = ReadLimits {
        project_bytes: 32,
        ..Default::default()
    };
    assert!(matches!(
        OfficeFile::read(&bytes, &limits),
        Err(Error::Limit(_))
    ));
    let limits = ReadLimits {
        modules: 1,
        ..Default::default()
    };
    assert!(matches!(
        OfficeFile::read(&bytes, &limits),
        Err(Error::Limit("module count"))
    ));
    let mut file = OfficeFile::read(&bytes, &Default::default()).unwrap();
    file.project.modules.retain(|m| m.name != "Sheet1");
    assert!(matches!(file.to_bytes(), Err(Error::Unsupported(_))));
}
fn lock_for_viewing(bin: Vec<u8>) -> Vec<u8> {
    // MS-OVBA 2.4.3.2, the published seed/key example with fUserProtected=1.
    let seed = 7u8;
    let key = 0xdfu8;
    let mut encrypted = vec![seed, seed ^ 2, seed ^ key];
    let mut enc1 = encrypted[2];
    let mut enc2 = encrypted[1];
    let mut previous = key;
    for plain in [7, 7, 7, 4, 0, 0, 0, 1, 0, 0, 0] {
        let byte = plain ^ enc2.wrapping_add(previous);
        encrypted.push(byte);
        enc2 = enc1;
        enc1 = byte;
        previous = plain;
    }
    let hex = encrypted
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect::<String>();
    replace_protection_state(bin, &format!("\"{hex}\""))
}

fn replace_protection_state(bin: Vec<u8>, state: &str) -> Vec<u8> {
    let mut cfb = cfb::CompoundFile::open(Cursor::new(bin)).unwrap();
    let mut project = String::new();
    cfb.open_stream("/PROJECT")
        .unwrap()
        .read_to_string(&mut project)
        .unwrap();
    let project = project
        .lines()
        .map(|line| {
            if line.starts_with("CMG=") {
                format!("CMG={state}")
            } else {
                line.into()
            }
        })
        .collect::<Vec<_>>()
        .join("\r\n");
    cfb.create_stream("/PROJECT")
        .unwrap()
        .write_all(project.as_bytes())
        .unwrap();
    cfb.into_inner().into_inner()
}

#[test]
fn locked_project_sources_are_refused() {
    let blob = lock_for_viewing(project_bin());
    assert!(matches!(Project::read_bin(&blob), Err(Error::Locked)));
}

#[test]
fn view_locked_project_can_be_loaded_for_execution() {
    // Excel 16.0.20625.20174 ran the authored Probe from both the Macro dialog
    // and Application.Run while VBProject.Protection remained vbext_pp_locked.
    let mut authored = Project::read_bin(&project_bin()).unwrap();
    authored
        .put_module(
            "LockedProbe",
            ModuleKind::Standard,
            "Public Function Probe() As Long\r\n    Probe = 17\r\nEnd Function\r\n",
        )
        .unwrap();
    let expected = authored.to_manifest().unwrap();
    let blob = lock_for_viewing(authored.to_bin().unwrap());
    let loaded = Project::read_bin_for_execution(&blob, &ReadLimits::default()).unwrap();
    assert_eq!(loaded.to_manifest().unwrap(), expected);
    assert!(matches!(loaded.to_bin(), Err(Error::Locked)));
}

fn assert_protected_project_allows_execution(state: &str) {
    let mut authored = Project::read_bin(&project_bin()).unwrap();
    authored
        .put_module(
            "ProtectionProbe",
            ModuleKind::Standard,
            "Public Function Probe() As Long\r\n    Probe = 23\r\nEnd Function\r\n",
        )
        .unwrap();
    let expected = authored.to_manifest().unwrap();
    let blob = replace_protection_state(authored.to_bin().unwrap(), state);
    let loaded = Project::read_bin_for_execution(&blob, &ReadLimits::default()).unwrap();
    assert_eq!(loaded.to_manifest().unwrap(), expected);
    assert!(matches!(Project::read_bin(&blob), Err(Error::Locked)));
    assert!(matches!(loaded.to_bin(), Err(Error::Locked)));
}

#[test]
fn malformed_protection_encoding_only_allows_execution() {
    assert_protected_project_allows_execution("\"UNKNOWN\"");
}

#[test]
fn empty_protection_state_only_allows_execution() {
    assert_protected_project_allows_execution("");
}

#[test]
fn malformed_directory_offsets_and_duplicate_module_names_are_refused() {
    let mut cfb = cfb::CompoundFile::open(Cursor::new(project_bin())).unwrap();
    let mut bytes = Vec::new();
    cfb.open_stream("/VBA/dir")
        .unwrap()
        .read_to_end(&mut bytes)
        .unwrap();
    let mut dir = calcvba_office::compression::decompress(&bytes, 1 << 20).unwrap();
    let signature = [0x31, 0, 4, 0, 0, 0];
    let offset = dir
        .windows(signature.len())
        .position(|s| s == signature)
        .unwrap()
        + signature.len();
    dir[offset..offset + 4].copy_from_slice(&u32::MAX.to_le_bytes());
    let dir = calcvba_office::compression::compress(&dir).unwrap();
    cfb.create_stream("/VBA/dir")
        .unwrap()
        .write_all(&dir)
        .unwrap();
    assert!(calcvba_office::Project::read_bin(&cfb.into_inner().into_inner()).is_err());
    let mut file = OfficeFile::read(&workbook(), &Default::default()).unwrap();
    file.project.modules.push(file.project.modules[0].clone());
    assert!(file.to_bytes().is_err());
}

#[test]
fn unsupported_project_compilation_arguments_are_refused_before_output() {
    let mut file = OfficeFile::read(&workbook(), &Default::default()).unwrap();
    let output = std::env::temp_dir().join(format!(
        "calcvba-invalid-constants-{}.xlsm",
        std::process::id()
    ));
    for constants in [
        "Text = \"a:b\"",
        "Huge = 40000",
        "Same = 1 : same = 2",
        "Bogus-Name = 1",
    ] {
        file.project.properties.constants = constants.into();
        assert!(
            matches!(file.save_as(&output), Err(Error::Invalid(_))),
            "{constants}"
        );
        assert!(!output.exists());
    }
}

/// A binary workbook (.xls): the VBA project sits under `/_VBA_PROJECT_CUR`.
fn xls_like(signed: bool) -> Vec<u8> {
    let mut source = cfb::CompoundFile::open(Cursor::new(project_bin())).unwrap();
    let mut out = cfb::CompoundFile::create(Cursor::new(Vec::new())).unwrap();
    out.create_storage("/_VBA_PROJECT_CUR").unwrap();
    let entries = source
        .walk()
        .filter(|e| !e.is_root())
        .map(|e| (e.path().to_path_buf(), e.is_stream()))
        .collect::<Vec<_>>();
    for (path, is_stream) in entries {
        let target = PathBuf::from("/_VBA_PROJECT_CUR").join(path.strip_prefix("/").unwrap());
        if is_stream {
            let mut bytes = Vec::new();
            source
                .open_stream(&path)
                .unwrap()
                .read_to_end(&mut bytes)
                .unwrap();
            out.create_stream(&target)
                .unwrap()
                .write_all(&bytes)
                .unwrap();
        } else {
            out.create_storage(&target).unwrap();
        }
    }
    if signed {
        out.create_stream("/\u{5}DigitalSignature")
            .unwrap()
            .write_all(b"signature")
            .unwrap();
    }
    out.into_inner().into_inner()
}

#[test]
fn unsigned_binary_workbook_writes_back() {
    let file = OfficeFile::read(&xls_like(false), &Default::default()).unwrap();
    file.to_bytes().unwrap();
}

#[test]
fn signed_binary_workbook_refuses_write_back() {
    let mut file = OfficeFile::read(&xls_like(true), &Default::default()).unwrap();
    file.project.modules[0].source.push_str("\r\n' edited\r\n");
    assert!(matches!(file.to_bytes(), Err(Error::Unsupported(_))));
}

#[test]
fn help_file_with_a_quote_round_trips() {
    let mut project = calcvba_office::Project::read_bin(&project_bin()).unwrap();
    project.properties.help_file = "a\"b.chm".into();
    let bin = project.to_bin().unwrap();
    let again = calcvba_office::Project::read_bin(&bin).unwrap();
    assert_eq!(again.properties.help_file, "a\"b.chm");
}

#[test]
fn sixteen_bit_hex_conditional_constants_are_negative() {
    let mut project = calcvba_office::Project::read_bin(&project_bin()).unwrap();
    project.properties.constants = "Flag = &HFFFF : Big = &H10000 : Low = &H7FFF".into();
    let manifest = project.to_manifest().unwrap();
    assert_eq!(manifest.conditional_constants["Flag"], -1);
    assert_eq!(manifest.conditional_constants["Big"], 65536);
    assert_eq!(manifest.conditional_constants["Low"], 32767);
    // The binary project holds signed 16-bit values only, so &H10000 is left out here.
    project.properties.constants = "Flag = &HFFFF : Low = &H7FFF".into();
    project.to_bin().unwrap();
}

#[test]
fn procedure_level_attributes_stay_with_their_procedure_through_put_module() {
    let mut project = calcvba_office::Project::read_bin(&project_bin()).unwrap();
    let index = project
        .modules
        .iter()
        .position(|m| m.name == "Api")
        .unwrap();
    let source = "Attribute VB_Name = \"Api\"\r\nPublic Function Answer() As Long\r\nAttribute Answer.VB_Description = \"d\"\r\n    Answer = 42\r\nEnd Function\r\n";
    project.modules[index].source = source.into();
    let code = project.modules[index].code();
    assert!(!code.contains("Attribute"));
    project
        .put_module("Api", calcvba_office::ModuleKind::Standard, &code)
        .unwrap();
    assert_eq!(project.modules[index].source.trim_end(), source.trim_end());
}
