//! The crate's integration tests, one module per former file under `tests/`, linked as
//! one binary. Add a new test file here and list it below:
//! `cargo test -p calcvba-skills --test it <module>::`.

#[path = "../common/mod.rs"]
mod common;

mod context;
mod editing;
mod interfaces;
mod navigation;
mod office;
