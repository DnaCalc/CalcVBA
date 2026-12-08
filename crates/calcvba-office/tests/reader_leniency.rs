//! dc-711ye cause 3: project metadata the reader used to refuse, where Excel opens the file, names
//! the module from the dir and runs it. Each fixture is an owned one-module .xlsm
//! (Module1.Probe returns 7) with one field changed; Excel 16.0.20625.20174 (Windows code page
//! 1252) opened every one with macros disabled and enabled, showed no dialog, and returned 7 from
//! Application.Run (codex-runs/reader-variants, 2026-12-08). The patterns are the ones the
//! refused corpus projects carry.
use calcvba_office::OfficeFile;
use std::path::PathBuf;

fn read(name: &str) -> OfficeFile {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/reader-leniency")
        .join(format!("{name}.xlsm"));
    OfficeFile::read(&std::fs::read(path).unwrap(), &Default::default())
        .unwrap_or_else(|e| panic!("{name}: {e}"))
}

fn module1(file: &OfficeFile) -> &str {
    &file
        .project
        .modules
        .iter()
        .find(|m| m.name == "Module1")
        .expect("Module1")
        .source
}

#[test]
fn excel_opens_projects_whose_metadata_the_reader_refused() {
    for name in [
        "vbname-other",
        "vbname-case",
        "vbname-absent",
        "vbname-cr-lines",
        "codepage-0",
        "helpfile-differ",
        "helpfile-utf16",
        "helpfile-project-only",
        "refname-no-unicode",
    ] {
        let file = read(name);
        let source = module1(&file);
        assert!(source.contains("    Probe = 7\r\n"), "{name}: {source:?}");
    }
}

/// dc-0l66f: Excel keeps the dir name when the source VB_Name disagrees, so the reader rewrites
/// the attribute line and the compiler (which names a module from it) agrees with the dir.
#[test]
fn the_dir_name_wins_over_the_source_vb_name() {
    for name in ["vbname-other", "vbname-case"] {
        let file = read(name);
        let source = module1(&file);
        assert!(
            source.starts_with("Attribute VB_Name = \"Module1\"\r\n"),
            "{name}: {source:?}"
        );
        let manifest = file.project.to_manifest().unwrap();
        let unit = manifest
            .modules
            .iter()
            .find(|m| m.module_name == "Module1")
            .unwrap();
        assert!(
            unit.source
                .starts_with("Attribute VB_Name = \"Module1\"\r\n")
        );
    }
    let file = read("vbname-absent");
    assert!(!module1(&file).contains("VB_Name"));
    // The document fixture's Unicode dir name Лист1 (MBCS ????1) names its module.
    let file = read("document-cp1251");
    let sheet = file
        .project
        .modules
        .iter()
        .find(|m| m.name == "Лист1")
        .unwrap();
    assert!(
        sheet
            .source
            .starts_with("Attribute VB_Name = \"Лист1\"\r\n"),
        "{:?}",
        sheet.source
    );
}

#[test]
fn mac_line_breaks_read_as_crlf() {
    let file = read("vbname-cr-lines");
    let source = module1(&file);
    assert!(
        source.starts_with("Attribute VB_Name = \"Module1\"\r\nOption Explicit\r\n"),
        "{source:?}"
    );
    assert!(!source.replace("\r\n", "").contains('\r'));
}

#[test]
fn help_file_is_helpfile2_read_as_utf16_as_excel_reports() {
    // Excel's VBProject.HelpFile for each fixture.
    assert_eq!(
        read("helpfile-utf16").project.properties.help_file,
        "C:\\Help\\one.chm"
    );
    // HelpFile1 held C:\Help\one.chm and HelpFile2 the 15 MBCS bytes of C:\Help\two.chm; Excel
    // reads HelpFile2 as UTF-16 and drops the odd last byte.
    assert_eq!(
        read("helpfile-differ").project.properties.help_file,
        "\u{3a43}\u{485c}\u{6c65}\u{5c70}\u{7774}\u{2e6f}\u{6863}"
    );
    // A PROJECT HelpFile line with an empty dir path: Excel reports the dir's empty path.
    assert_eq!(
        read("helpfile-project-only").project.properties.help_file,
        ""
    );
}

#[test]
fn code_page_0_reads_as_1252() {
    assert_eq!(read("codepage-0").project.properties.codepage, 1252);
}

fn kind(file: &OfficeFile, name: &str) -> calcvba_office::ModuleKind {
    file.project
        .modules
        .iter()
        .find(|m| m.name == name)
        .unwrap_or_else(|| panic!("{name}"))
        .kind
}

/// dc-ienkc: a Mac-era PROJECT stream separates its lines with LF CR. Excel reads ThisWorkbook
/// and Sheet1 of this fixture as document modules (VBComponent.Type 100) and runs Module1.
#[test]
fn lf_cr_project_lines_still_name_the_documents() {
    let file = read("project-lfcr");
    assert_eq!(
        kind(&file, "ThisWorkbook"),
        calcvba_office::ModuleKind::Document
    );
    assert_eq!(kind(&file, "Sheet1"), calcvba_office::ModuleKind::Document);
}

/// dc-ienkc: corpus 96f97327 declares code page 1252; its dir holds ЭтаКнига as a Unicode name
/// with the lossy MBCS name ????????, and PROJECT's Document= line holds ЭтаКнига in CP-1251.
/// This fixture repeats that for Sheet1 (Лист1, MBCS ????1).
#[test]
fn a_document_named_in_another_code_page_is_matched() {
    let file = read("document-cp1251");
    assert_eq!(kind(&file, "Лист1"), calcvba_office::ModuleKind::Document);
}
