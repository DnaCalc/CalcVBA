//! The crate's integration tests, one module per former file under `tests/`, linked as
//! one binary. Add a new test file here and list it below:
//! `cargo test -p calcvba-bind --test it <module>::`.

mod bind_roundtrip;
mod chibipdf_corpus;
mod cross_project;
mod debug_runtime;
mod error_site;
mod excel_foreign_names;
mod feature_coverage;
mod outside_report;
mod reserved_names;
mod semantic_errors;
mod semantic_links;
mod semantic_samples;
mod source_map;
mod vbe_debugger;
