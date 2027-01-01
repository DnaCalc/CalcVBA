//! The crate's integration tests, one module per former file under `tests/`, linked as
//! one binary. Add a new test file here and list it below:
//! `cargo test -p calcvba-cli --test it <module>::`.

mod build_errors;
mod computer_name;
mod debug_adapter;
mod declare_excel;
mod environ;
mod error_text;
mod library_file_probes;
mod missing_parents;
mod native_file_system_object;
mod office_files;
mod packaged_image;
mod portability;
mod portability_effects;
mod portability_modes;
mod portable_com;
mod portable_com_excel;
mod settings;
mod text_ansi;
mod windows_data_object;
mod windows_paths;

/// The runtime profile of the system that runs the tests, for `--profile`.
const PROFILE: &str = if cfg!(windows) {
    "windows-stdio"
} else if cfg!(target_os = "macos") {
    "macos-headless"
} else {
    "linux-stdio"
};
