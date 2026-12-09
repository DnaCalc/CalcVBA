//! calcvba-excel's portable parts: the XLL's worksheet functions and their debugger.

mod conversions;
mod ide;
mod references;
#[cfg(target_arch = "x86_64")]
mod slots;
mod udf_calls;
mod udf_debug;
