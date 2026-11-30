#![no_main]
use calcvba_ovba::{Limits, read_project_with_limits};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let limits = Limits {
        max_dir_bytes: 1 << 20,
        max_module_bytes: 1 << 20,
        max_modules: 256,
        max_total_bytes: 4 << 20,
    };
    if let Ok(project) = read_project_with_limits(data, limits) {
        for module in project.modules() {
            let _ = project.source_len(module);
            let _ = project.source(module);
        }
    }
});
