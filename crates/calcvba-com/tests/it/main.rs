//! The crate's integration tests, one module per former file under `tests/`, linked as
//! one binary. Add a new test file here and list it below:
//! `cargo test -p calcvba-com --test it <module>::`.

mod com_vtable_fixture;
mod com_vtable_probe;
mod disp_call_func_fixture;
mod excel_event_metadata_probe;
mod sysv_vtable;
