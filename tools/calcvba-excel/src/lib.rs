//! CalcVBA hosted in-process, for Excel and any other Automation host
//! (`docs/design/excel-inprocess-loaders-2026-11-15.md`).
//!
//! A Windows x64 DLL with a C ABI over Automation types, so real VBA calls it through
//! `Declare PtrSafe` and an XLL through the same functions. Nothing in the C ABI names Excel:
//! the loader supplies the host's objects as application objects (`calcvba_set_app_object`),
//! and the project's own type-library references say what those objects are.
//!
//! A project is its modules and references; `calcvba_compile` picks the backend (VM3 or the
//! JIT) and `calcvba_run` runs one public `Function` through the whole engine: a driver
//! module's `Sub Main` stores the function's value, which the run hands back. Every project
//! belongs to the thread that created it (Excel's main thread); a call from another thread
//! fails with `RPC_E_WRONG_THREAD` and touches nothing. Strings arrive as `BSTR` (`StrPtr`
//! from VBA), objects as `IDispatch*`, results as `VARIANT*`.
//!
//! The XLL loader ([`xll`]) also registers a project's public functions as worksheet
//! functions ([`udf`]) that Excel's recalculation calls on its calculation thread, and can put
//! that project under the debugger (docs/design/vm3-debugger.md, Hosts). [`udf`],
//! [`xloper`] and [`stopped`] are portable, and the worksheet function exports ([`slots`]) run
//! on any x86-64 host, so their behaviour is tested off Windows too.

#[cfg(all(windows, target_arch = "x86_64"))]
mod abi;
#[cfg(all(windows, target_arch = "x86_64"))]
pub use abi::*;
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
pub mod slots;
pub mod stopped;
pub mod udf;
#[cfg(all(windows, target_arch = "x86_64"))]
pub mod xll;
pub mod xloper;
