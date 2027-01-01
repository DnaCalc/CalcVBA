//! The crate's integration tests, one module per former file under `tests/`, linked as
//! one binary. Add a new test file here and list it below:
//! `cargo test -p calcvba-language-service --test it <module>::`.

#[path = "../common/mod.rs"]
mod common;

mod bound_names;
mod classify;
mod completion;
mod diagnostics;
mod document;
mod library_objects;
mod navigate;
mod outline;
mod pretty;
mod projects;
mod rename;
mod robustness;
mod same_names;
mod signature;
mod snapshots;
mod symbols;
mod type_libraries;
mod types;
mod vbe_compile;
