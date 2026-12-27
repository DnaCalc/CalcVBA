use calcvba_office::{ModuleKind, OfficeFile, Project};
use std::{
    io::{Cursor, Read, Write},
    path::PathBuf,
};
fn stream(cfb: &mut cfb::CompoundFile<Cursor<Vec<u8>>>, name: &str) -> Vec<u8> {
    let mut bytes = Vec::new();
    cfb.open_stream(name)
        .unwrap()
        .read_to_end(&mut bytes)
        .unwrap();
    bytes
}
#[test]
fn all_four_native_workbook_formats_keep_documents_forms_and_control_references() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/formats");
    for extension in ["xlsm", "xlsb", "xls", "xlam"] {
        let office = OfficeFile::open(root.join(format!("FormsWorkbook.{extension}"))).unwrap();
        let project = &office.project;
        let form = project
            .modules
            .iter()
            .find(|m| m.kind == ModuleKind::Form)
            .unwrap();
        assert_eq!(form.name, "ExampleForm");
        assert!(form.source.contains("Answer = 42"));
        assert_eq!(
            project
                .modules
                .iter()
                .filter(|m| m.kind == ModuleKind::Document)
                .count(),
            2
        );
        let forms = project
            .references
            .iter()
            .find(|r| r.name == "MSForms")
            .unwrap();
        assert!(matches!(
            forms.kind,
            calcvba_office::ReferenceKind::Control { .. }
        ));
        let output = office.to_bytes().unwrap();
        let reloaded = OfficeFile::read(&output, &Default::default()).unwrap();
        assert_eq!(project.properties, reloaded.project.properties);
        assert_eq!(project.references, reloaded.project.references);
        assert_eq!(
            project.to_manifest().unwrap(),
            reloaded.project.to_manifest().unwrap()
        );
    }
}
#[test]
fn an_excel_container_supplies_its_reference_without_document_type_attributes() {
    use calcvba_symbol::manifest::ProjectReference;

    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/formats");
    let has_excel = |project: &Project| {
        project.to_manifest().unwrap().references.iter().any(|reference| {
            matches!(reference, ProjectReference::TypeLibrary { name, .. } if name == "Excel")
        })
    };
    for extension in ["xlsm", "xlsb", "xls", "xlam"] {
        let office = OfficeFile::open(root.join(format!("FormsWorkbook.{extension}"))).unwrap();
        let mut project = office.project;
        // The container still identifies Excel when the module metadata has no
        // document type to identify its host.
        project
            .modules
            .retain(|module| module.kind != ModuleKind::Document);
        project
            .references
            .retain(|reference| reference.name != "Excel");
        assert!(has_excel(&project), "{extension}");

        let standalone = Project::read_bin(&project.to_bin().unwrap()).unwrap();
        assert!(!has_excel(&standalone), "{extension} vbaProject.bin");
    }
}

#[test]
fn generated_form_pair_preserves_the_vbe_designer_storage_and_source() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/formats");
    let office = OfficeFile::open(root.join("FormsWorkbook.xlsm")).unwrap();
    let dir = std::env::temp_dir().join(format!("calcvba-form-export-{}", std::process::id()));
    let path = office.project.export_folder(&dir).unwrap();
    let original = std::fs::read(root.join("ExampleForm.frx")).unwrap();
    let generated = std::fs::read(dir.join("ExampleForm.frx")).unwrap();
    let (frm, frx) = office.project.form_files("exampleform").unwrap();
    assert!(frm.contains("ExampleForm.frx") && frx == generated);
    assert!(office.project.form_files("NoSuchForm").is_err());
    let native = cfb::CompoundFile::open(Cursor::new(original[24..].to_vec())).unwrap();
    let mut written = cfb::CompoundFile::open(Cursor::new(generated[24..].to_vec())).unwrap();
    assert_eq!(native.root_entry().clsid(), written.root_entry().clsid());
    assert_eq!(original[8..24], generated[8..24]);
    // VBE Export reserializes the form. The folder must preserve the exact
    // designer streams from the saved workbook, including their padding.
    let mut package = zip::ZipArchive::new(Cursor::new(
        std::fs::read(root.join("FormsWorkbook.xlsm")).unwrap(),
    ))
    .unwrap();
    let mut bin = Vec::new();
    package
        .by_name("xl/vbaProject.bin")
        .unwrap()
        .read_to_end(&mut bin)
        .unwrap();
    let mut saved = cfb::CompoundFile::open(Cursor::new(bin)).unwrap();
    for entry in saved
        .walk_storage("/ExampleForm")
        .unwrap()
        .filter(|e| e.is_stream() && e.name() != "\u{3}VBFrame")
        .collect::<Vec<_>>()
    {
        assert_eq!(
            stream(&mut saved, &entry.path().to_string_lossy()),
            stream(&mut written, &format!("/{}", entry.name()))
        );
    }
    let imported = Project::from_folder(path).unwrap();
    assert_eq!(
        office.project.to_manifest().unwrap(),
        imported.to_manifest().unwrap()
    );
    let source = std::fs::read_to_string(dir.join("ExampleForm.frm")).unwrap();
    assert!(source.contains("Café form"));
    assert!(source.contains("OleObjectBlob"));
    std::fs::remove_dir_all(dir).unwrap();
}

/// PROJECT and the module directory can spell a form's name in different case: a public workbook
/// in the DNA Calc corpus (477fa079) does. VBA names ignore case, so it is the same form.
#[test]
fn a_form_whose_project_line_differs_in_case_is_still_a_form() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/formats");
    let office = OfficeFile::open(root.join("FormsWorkbook.xlsm")).unwrap();
    let blob = office.project.to_bin().unwrap();
    let mut cfb = cfb::CompoundFile::open(Cursor::new(blob)).unwrap();
    let text = String::from_utf8(stream(&mut cfb, "/PROJECT")).unwrap();
    let changed = text.replace("BaseClass=ExampleForm", "BaseClass=EXAMPLEForm");
    assert_ne!(changed, text);
    cfb.create_stream("/PROJECT")
        .unwrap()
        .write_all(changed.as_bytes())
        .unwrap();
    let project = Project::read_bin(&cfb.into_inner().into_inner()).unwrap();
    let form = project
        .modules
        .iter()
        .find(|module| module.name == "ExampleForm")
        .unwrap();
    assert_eq!(form.kind, ModuleKind::Form);
}

#[test]
fn a_form_is_added_renamed_and_removed_with_its_design() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/formats");
    let mut project = OfficeFile::open(root.join("FormsWorkbook.xlsm"))
        .unwrap()
        .project;
    let (frm, frx) = project.form_files("ExampleForm").unwrap();
    let saved = |project: &Project| {
        let bin = project.to_bin().unwrap();
        let storages = cfb::CompoundFile::open(Cursor::new(bin.clone()))
            .unwrap()
            .walk()
            .filter(|entry| entry.is_storage() && !entry.is_root())
            .map(|entry| entry.name().to_owned())
            .collect::<Vec<_>>();
        (Project::read_bin(&bin).unwrap(), storages)
    };
    project.put_form("Second", &frm, &frx).unwrap();
    project.rename_module("ExampleForm", "First").unwrap();
    assert!(project.put_form("ThisWorkbook", &frm, &frx).is_err());
    let (mut project, storages) = saved(&project);
    assert_eq!(storages, ["VBA", "First", "Second"]);
    for name in ["First", "Second"] {
        let own = project
            .modules
            .iter()
            .find(|module| module.name == name)
            .unwrap();
        assert_eq!(own.kind, ModuleKind::Form);
        assert!(
            own.source
                .starts_with(&format!("Attribute VB_Name = \"{name}\"\r\n"))
                && own.source.contains("Answer = 42")
        );
        let (text, data) = project.form_files(name).unwrap();
        assert!(
            text.contains(&format!("}} {name} \r\n"))
                && text.contains(&format!("\"{name}.frx\":0000")),
            "{text}"
        );
        let own = |data: &[u8]| {
            stream(
                &mut cfb::CompoundFile::open(Cursor::new(data[24..].to_vec())).unwrap(),
                "/o",
            )
        };
        assert_eq!(own(&data), own(&frx));
    }
    project.remove_module("first").unwrap();
    assert!(project.remove_module("ThisWorkbook").is_err());
    let (project, storages) = saved(&project);
    assert_eq!(storages, ["VBA", "Second"]);
    assert!(project.modules.iter().all(|module| module.name != "First"));
}
