//! Writes the XLL's worksheet function exports into `OUT_DIR/udf_slots.rs`, which `src/xll.rs`
//! includes on Windows: [`SLOTS`] functions `calcvba_udf_<n>` of [`ARGUMENTS`] XLOPER12
//! arguments each, and `SLOTS`, their names. Excel calls a project's function `n` through the
//! export `xlfRegister` gave it.

use std::fmt::Write as _;
use std::path::PathBuf;

/// How many worksheet functions the XLL can register: its exports.
const SLOTS: usize = 1024;
/// The arguments of each export: `udf::MAX_ARGUMENTS`, Excel's limit for a function call.
const ARGUMENTS: usize = 255;

fn main() {
    let params: Vec<String> = (0..ARGUMENTS).map(|i| format!("a{i}: P")).collect();
    let params = params.join(", ");
    let args: Vec<String> = (0..ARGUMENTS).map(|i| format!("a{i}")).collect();
    let args = args.join(", ");
    let mut code = String::from(
        "// Written by build.rs: the XLL's worksheet function exports.\n\
         type P = *const Xloper12;\n",
    );
    for slot in 0..SLOTS {
        let _ = write!(
            code,
            "/// Worksheet function slot {slot}: the project's function registered here.\n\
             ///\n\
             /// # Safety\n\
             /// Excel passes as many live XLOPER12 arguments as the function was registered\n\
             /// with (`xltypeMissing` for the omitted ones); `call_slot` reads only those.\n\
             #[unsafe(no_mangle)]\n\
             #[allow(clippy::too_many_arguments)]\n\
             pub unsafe extern \"system\" fn calcvba_udf_{slot}({params}) -> *mut Xloper12 {{\n\
             // SAFETY: Excel's live arguments.\n\
             unsafe {{ call_slot({slot}, &[{args}]) }}\n\
             }}\n"
        );
    }
    code.push_str(
        "/// The exports worksheet functions are registered to, in registration order.\n",
    );
    let _ = writeln!(code, "const SLOTS: [&str; {SLOTS}] = [");
    for slot in 0..SLOTS {
        let _ = writeln!(code, "    \"calcvba_udf_{slot}\",");
    }
    code.push_str("];\n");
    let out = PathBuf::from(std::env::var_os("OUT_DIR").expect("cargo sets OUT_DIR"));
    std::fs::write(out.join("udf_slots.rs"), code).expect("OUT_DIR is writable");
    println!("cargo::rerun-if-changed=build.rs");
}
