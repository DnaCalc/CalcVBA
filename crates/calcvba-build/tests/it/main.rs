//! The crate's integration tests, one module per former file under `tests/`, linked as
//! one binary. Add a new test file here and list it below:
//! `cargo test -p calcvba-build --test it <module>::`.

#[allow(dead_code)] // each module uses a different subset.
#[path = "../support/run_written.rs"]
mod run_written;

mod comhost_inproc;
mod native_breadth;
mod native_classes;
mod native_com_executable;
mod native_com_library;
mod native_end;
mod native_executable;
mod native_exports;
mod native_like_the_engines;
mod native_linux;
mod native_linux_bodies;
mod native_members;
mod native_projects;
mod oleaut_typelib;
mod review_native_bugs;
mod wrapped_com_server_smoke;
