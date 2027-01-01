//! The crate's integration tests, one module per former file under `tests/`, linked as
//! one binary. Add a new test file here and list it below:
//! `cargo test -p calcvba-host --test it <module>::`.

#[cfg(all(windows, target_arch = "x86_64"))]
#[allow(dead_code)] // each module uses a different subset.
#[path = "../support/owned_excel.rs"]
mod owned_excel;
#[allow(dead_code)] // each module uses a different subset.
#[path = "../support/typed_host.rs"]
mod typed_host;

#[macro_use]
mod engines;

/// Whether a test that needs Excel's type library can run: a hosted Windows machine has none.
#[cfg(all(windows, target_arch = "x86_64"))]
fn has_excel_library() -> bool {
    let has = std::process::Command::new("reg")
        .args([
            "query",
            r"HKCR\TypeLib\{00020813-0000-0000-C000-000000000046}",
        ])
        .output()
        .is_ok_and(|said| said.status.success());
    if !has {
        eprintln!("not run: Excel is not installed here");
    }
    has
}

mod allocation;
mod array_result;
mod automatic_events;
mod com_matrix;
mod compiled_references;
mod debugging;
mod excel_probes;
mod hosting;
mod interfaces_across_projects;
mod library_qualified;
mod module_level_enum;
mod native_host;
mod object_default_arithmetic;
mod objects_of_another_project;
mod office_projects;
mod portability_references;
mod portability_report;
mod portability_schema;
mod provider_api;
mod service_early_binding;
mod slices;
mod survey_files;
mod suspended_invocation;
mod typed_aggregates;
mod typed_classes;
mod typed_defaults;
mod typed_dynamic_members;
mod typed_enumeration;
mod typed_excel_chains;
mod typed_excel_events;
mod typed_excel_surface;
mod typed_host_callbacks;
mod typed_identity;
mod typed_incoming_byref;
mod typed_native_com;
mod typed_prebound_dispatch;
mod typed_project_calls;
mod typed_value_slots;
mod waiting_calls;
mod xlsm_projects;
