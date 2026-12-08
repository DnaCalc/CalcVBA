//! The crate's integration tests, one module per former file under `tests/`, linked as
//! one binary. Add a new test file here and list it below:
//! `cargo test -p calcvba-runtime --test it <module>::`.

#[allow(dead_code)] // each module uses a different subset.
#[path = "../support/counters.rs"]
mod counters;

mod variant_core_full_initialization;
mod variant_strict_provenance;
