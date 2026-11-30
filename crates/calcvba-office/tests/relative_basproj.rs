//! dc-a7niy review row 117: `Project::from_folder` with a bare relative `.basproj` file name.
//! Its own test binary: it changes the process working directory.

use calcvba_office::{OfficeFile, Project};
use std::path::PathBuf;

#[test]
fn from_folder_accepts_a_bare_relative_project_file_name() {
    let fixture =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/strings/workbook.xlsm");
    let office = OfficeFile::open(fixture).unwrap();
    let folder = std::env::temp_dir().join(format!("calcvba-relative-{}", std::process::id()));
    let manifest = office.project.export_folder(&folder).unwrap();
    let file_name = manifest.file_name().unwrap().to_owned();
    std::env::set_current_dir(&folder).unwrap();
    let imported = Project::from_folder(&file_name);
    std::env::set_current_dir(std::env::temp_dir()).unwrap();
    let _ = std::fs::remove_dir_all(&folder);
    imported.unwrap();
}
