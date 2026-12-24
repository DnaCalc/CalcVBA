//! Runs of the JIT that park on a page, with the tests of `it`, in Chrome:
//!
//! ```sh
//! export CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUNNER=wasm-bindgen-test-runner
//! export CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUSTFLAGS="-Clink-arg=--growable-table \
//!     -Clink-arg=--export=__stack_pointer"
//! cargo test -p calcvba-host --features bindgen-host --test browser \
//!     --target wasm32-unknown-unknown browser::
//! ```
#![cfg(all(target_family = "wasm", target_os = "unknown"))]

#[macro_use]
#[path = "it/engines.rs"]
mod engines;
#[allow(dead_code)]
#[path = "it/service_early_binding.rs"]
mod service_early_binding;
#[path = "it/slices.rs"]
mod slices;
#[path = "it/waiting_calls.rs"]
mod waiting_calls;

wasm_bindgen_test::wasm_bindgen_test_configure!(run_in_browser);
