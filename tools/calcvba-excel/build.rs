//! Writes the XLL's worksheet function exports into `OUT_DIR/udf_slots.rs`, which
//! `src/slots.rs` includes: [`SLOTS`] exports `calcvba_udf_<n>` (`slot!`), `SLOTS`, their
//! names, and `ENTRIES`, their addresses. Excel calls a project's function `n` through the
//! export `xlfRegister` gave it, with as many arguments as it was registered with.
//!
//! Also writes `OUT_DIR/slot_calls.rs` for the tests: `call_entry_<n>` calls an export with
//! `n` arguments through the Windows x64 calling convention, as Excel does.

use std::fmt::Write as _;
use std::path::PathBuf;

/// How many worksheet functions the XLL can register: its exports.
const SLOTS: usize = 1024;
/// The argument counts the tests call an export with: none, those in registers, the first on
/// the stack, and the widths `xlfRegister` may take up to Excel's limit of 255.
const TEST_WIDTHS: [usize; 9] = [0, 1, 3, 4, 5, 6, 127, 254, 255];

fn main() {
    let mut code = String::from("// Written by build.rs: the XLL's worksheet function exports.\n");
    for slot in 0..SLOTS {
        let _ = writeln!(code, "slot!(calcvba_udf_{slot}, {slot});");
    }
    code.push_str(
        "/// The exports worksheet functions are registered to, in registration order.\n",
    );
    let _ = writeln!(code, "pub const SLOTS: [&str; {SLOTS}] = [");
    for slot in 0..SLOTS {
        let _ = writeln!(code, "    \"calcvba_udf_{slot}\",");
    }
    code.push_str("];\n");
    code.push_str("/// The exports' addresses, parallel to [`SLOTS`].\n");
    let _ = writeln!(
        code,
        "pub static ENTRIES: [unsafe extern \"win64\" fn(); {SLOTS}] = ["
    );
    for slot in 0..SLOTS {
        let _ = writeln!(code, "    calcvba_udf_{slot},");
    }
    code.push_str("];\n");

    let mut calls = String::from(
        "// Written by build.rs: calls of an export with n arguments, as Excel makes them.\n",
    );
    for width in TEST_WIDTHS {
        let params = vec!["P"; width].join(", ");
        let args: Vec<String> = (0..width).map(|i| format!("args[{i}]")).collect();
        let _ = write!(
            calls,
            "/// Calls `entry` with the {width} arguments in `args`.\n\
             ///\n\
             /// # Safety\n\
             /// `entry` is one of the XLL's slot exports.\n\
             #[allow(dead_code)]\n\
             pub unsafe fn call_entry_{width}(entry: unsafe extern \"win64\" fn(), {name}: &[P; {width}]) -> R {{\n\
             type F = unsafe extern \"win64\" fn({params}) -> R;\n\
             // SAFETY: an export reads exactly the arguments its caller passes.\n\
             unsafe {{\n\
             let entry: F = core::mem::transmute(entry as *const ());\n\
             entry({})\n\
             }}\n\
             }}\n",
            args.join(", "),
            name = if width == 0 { "_args" } else { "args" },
        );
    }
    let out = PathBuf::from(std::env::var_os("OUT_DIR").expect("cargo sets OUT_DIR"));
    std::fs::write(out.join("udf_slots.rs"), code).expect("OUT_DIR is writable");
    std::fs::write(out.join("slot_calls.rs"), calls).expect("OUT_DIR is writable");
    println!("cargo::rerun-if-changed=build.rs");
}
