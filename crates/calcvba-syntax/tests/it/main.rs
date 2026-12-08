//! The crate's integration tests, one module per former file under `tests/`, linked as
//! one binary. Add a new test file here and list it below:
//! `cargo test -p calcvba-syntax --test it <module>::`.

mod bare_named_args;
mod lexer_snapshot_corpus;
mod review_lexer_bugs;
mod tree_navigation;
