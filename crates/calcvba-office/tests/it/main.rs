//! The crate's integration tests, one module per former file under `tests/`, linked as
//! one binary. Add a new test file here and list it below:
//! `cargo test -p calcvba-office --test it <module>::`.

mod blob;
mod folders;
mod formats;
mod reader_leniency;
mod rejections;
mod workbooks;
