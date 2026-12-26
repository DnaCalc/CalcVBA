use crate::{Visibility, portability, sym};
use calcvba_hal::{
    adapters::BrowserWorkerHost,
    callbacks::HostCallbacks,
    model::{HostPolicy, UiVirtualizationMode},
};
use calcvba_runtime::{Variant, date, print_display_text, regional};
use std::sync::Arc;

const COMPILE_ERROR: u32 = 5;
const EXECUTION_ERROR: u32 = 6;
const PORTABILITY_ERROR: u32 = 7;

#[link(wasm_import_module = "calcvba_browser")]
unsafe extern "C" {
    fn report(kind: u32, text: *const u8, len: usize);
    fn message(prompt: *const u8, len: usize, style: i32) -> i32;
    fn input(
        prompt: *const u8,
        len: usize,
        default: *const u8,
        default_len: usize,
        output: *mut u8,
        capacity: usize,
    ) -> usize;
    fn local_time_millis() -> f64;
    fn fill_random(bytes: *mut u8, len: usize) -> i32;
}

fn emit(kind: u32, text: &str) {
    // SAFETY: the import copies the string synchronously from the live Wasm memory.
    unsafe { report(kind, text.as_ptr(), text.len()) }
}

fn browser_local_time_serial() -> f64 {
    // SAFETY: the import takes no pointers and returns the browser's local clock in milliseconds.
    25569.0 + unsafe { local_time_millis() } / 86_400_000.0
}

struct BrowserCallbacks;

impl HostCallbacks for BrowserCallbacks {
    fn on_msg_box(&self, prompt: &str, style: i32) -> i32 {
        // SAFETY: prompt is live for the synchronous import, which copies before waiting.
        unsafe { message(prompt.as_ptr(), prompt.len(), style) }
    }

    fn on_input_box(&self, prompt: &str, default: &str) -> String {
        let mut buffer = [0u8; 1024];
        // SAFETY: both input strings and the output buffer are live throughout the
        // import. The JS adapter copies the inputs and writes at most capacity bytes.
        let n = unsafe {
            input(
                prompt.as_ptr(),
                prompt.len(),
                default.as_ptr(),
                default.len(),
                buffer.as_mut_ptr(),
                buffer.len(),
            )
        };
        String::from_utf8_lossy(&buffer[..n.min(buffer.len())]).into_owned()
    }

    fn on_status_bar(&self, _text: &str) {}

    fn on_debug_print(&self, text: &str) {
        emit(0, text);
    }

    fn on_local_time_serial(&self) -> Option<f64> {
        Some(browser_local_time_serial())
    }

    fn fill_secure_random(&self, bytes: &mut [u8]) -> bool {
        // SAFETY: the synchronous import writes inside the live slice.
        unsafe { fill_random(bytes.as_mut_ptr(), bytes.len()) == 1 }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn calcvba_source_alloc(len: usize) -> *mut u8 {
    Box::into_raw(vec![0_u8; len].into_boxed_slice()).cast()
}

/// Consumes source, settings, virtual file and module buffers allocated by `calcvba_source_alloc`.
/// A null settings pointer disables settings. An empty settings buffer starts a new store.
///
/// # Safety
/// Each non-null pointer and length must come from a separate call to that
/// export, taken once after the worker has written UTF-8 into the buffer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn calcvba_run_source(
    ptr: *mut u8,
    len: usize,
    dialogs: bool,
    en_za: bool,
    settings_ptr: *mut u8,
    settings_len: usize,
    files_ptr: *mut u8,
    files_len: usize,
    modules_ptr: *mut u8,
    modules_len: usize,
) {
    if ptr.is_null() {
        emit(2, "the worker gave no source");
        return;
    }
    // SAFETY: the worker hands back each matching, initialized boxed slice exactly once.
    let bytes = unsafe { Box::from_raw(std::ptr::slice_from_raw_parts_mut(ptr, len)) };
    let settings = (!settings_ptr.is_null()).then(|| {
        // SAFETY: the optional slice follows the same allocation contract.
        unsafe {
            Box::from_raw(std::ptr::slice_from_raw_parts_mut(
                settings_ptr,
                settings_len,
            ))
        }
    });
    let files = (!files_ptr.is_null()).then(|| {
        // SAFETY: the optional slice follows the same allocation contract.
        unsafe { Box::from_raw(std::ptr::slice_from_raw_parts_mut(files_ptr, files_len)) }
    });
    let modules = (!modules_ptr.is_null()).then(|| {
        // SAFETY: the optional slice follows the same allocation contract.
        unsafe { Box::from_raw(std::ptr::slice_from_raw_parts_mut(modules_ptr, modules_len)) }
    });
    let result = (|| {
        let modules: Vec<(String, String, bool)> = modules
            .as_deref()
            .map(serde_json::from_slice)
            .transpose()
            .map_err(|error| error.to_string())?
            .unwrap_or_default();
        let source = std::str::from_utf8(&bytes).map_err(|error| error.to_string())?;
        let settings = settings
            .as_deref()
            .map(std::str::from_utf8)
            .transpose()
            .map_err(|error| error.to_string())?;
        let regional = if en_za {
            regional::RegionalSettings::en_za()
        } else {
            regional::RegionalSettings::en_us()
        };
        let mut policy = HostPolicy::native();
        policy.allow_interaction = dialogs;
        policy.windows_faithful = true;
        policy.ui_virtualization = UiVirtualizationMode::HostCallback;
        let host = BrowserWorkerHost::new(policy, Arc::new(BrowserCallbacks), settings)
            .map_err(|error| error.to_string())?
            .with_files(match files.as_deref() {
                Some(bytes) => serde_json::from_slice(bytes).map_err(|error| error.to_string())?,
                None => Default::default(),
            })?;
        let services = portability::BrowserServices {
            dialogs,
            settings: settings.is_some(),
            files: true,
        };
        let result = date::with_date_clock(
            || browser_local_time_serial().floor(),
            || regional::with_settings(regional, || execute(source, modules, services, &host)),
        );
        // A normal VBA error can follow a successful SaveSetting or DeleteSetting.
        if let Some(snapshot) = host
            .settings_snapshot()
            .map_err(|error| error.to_string())?
        {
            emit(3, &snapshot);
        }
        emit(
            4,
            &host.files_snapshot().map_err(|error| error.to_string())?,
        );
        Ok::<_, String>(result)
    })();
    match result {
        Ok(Ok(text)) => emit(1, &text),
        Ok(Err((stage, error))) => emit(stage, &error),
        Err(error) => emit(2, &error),
    }
}

fn execute(
    source: &str,
    additional: Vec<(String, String, bool)>,
    services: portability::BrowserServices,
    host: &BrowserWorkerHost,
) -> Result<String, (u32, String)> {
    let entry_module = source
        .trim_start_matches('\u{feff}')
        .lines()
        .filter_map(|line| line.split_once('='))
        .find_map(|(attribute, value)| {
            let mut words = attribute.split_ascii_whitespace();
            if !words.next()?.eq_ignore_ascii_case("Attribute")
                || !words.next()?.eq_ignore_ascii_case("VB_Name")
                || words.next().is_some()
            {
                return None;
            }
            value
                .trim()
                .strip_prefix('"')?
                .split_once('"')
                .map(|(name, _)| name)
        })
        .unwrap_or("Entry");
    let mut modules = vec![sym::ModuleUnit {
        module_name: entry_module.into(),
        module_kind: sym::ModuleKind::Procedural,
        attributes: sym::ModuleAttributes::named(entry_module),
        source: source.into(),
    }];
    modules.extend(
        additional
            .into_iter()
            .map(|(name, source, class)| sym::ModuleUnit {
                attributes: sym::ModuleAttributes::named(&name),
                module_name: name,
                module_kind: if class {
                    sym::ModuleKind::Class
                } else {
                    sym::ModuleKind::Procedural
                },
                source,
            }),
    );
    let manifest = sym::SymbolProjectManifest {
        project_name: "VBAProject".into(),
        project_kind: sym::ProjectKind::Source,
        modules,
        references: Vec::new(),
        reference_projects: Vec::new(),
        conditional_constants: Default::default(),
        conditional_compilation_target: Default::default(),
        codepage: None,
    };
    portability::Mode::WindowsFaithful
        .check_with_browser_services(
            std::slice::from_ref(&manifest),
            portability::Host::Browser,
            services,
        )
        .map_err(|error| (PORTABILITY_ERROR, error.render_human()))?;
    let (core, procedures) = calcvba_bind::bind_program_with_procedures_located(
        &manifest,
        &calcvba_symbol::CatalogTypeLibResolver,
        portability::Mode::Native,
        false,
    )
    .map_err(|error| (COMPILE_ERROR, error.to_diagnostic().render_human()))?;
    let program = calcvba_ir::elaborate::elaborate(&core)
        .map_err(|error| (COMPILE_ERROR, error.to_string()))?;
    let entry = procedures
        .iter()
        .find(|proc| {
            proc.module.eq_ignore_ascii_case(entry_module)
                && proc.name.eq_ignore_ascii_case("Main")
                && proc.visibility == Visibility::Public
                && program.funcs[proc.index].param_count == 0
        })
        .ok_or_else(|| {
            (
                EXECUTION_ERROR,
                "A parameterless public Main is required".to_string(),
            )
        })?;
    let entry = calcvba_ir::FuncId(entry.index);
    let result = run(&program, entry, host).map_err(|error| (EXECUTION_ERROR, error))?;
    Ok(print_display_text(&result))
}

#[cfg(feature = "jit")]
fn run(
    program: &calcvba_ir::CalcProgram,
    entry: calcvba_ir::FuncId,
    host: &BrowserWorkerHost,
) -> Result<Variant, String> {
    let image = calcvba_jit::JitEngine
        .compile_image(&[program])
        .map_err(|error| error.to_string())?;
    let mut outcome = image
        .invoke_function_values(host.services(), entry, &[], u64::MAX)
        .map_err(|error| error.to_string())?;
    if outcome.raised {
        let error = outcome.err;
        return Err(format!(
            "uncaught error {}: {}",
            error.number, error.description
        ));
    }
    Ok(outcome.values.pop().unwrap_or_else(Variant::empty))
}

#[cfg(not(feature = "jit"))]
fn run(
    program: &calcvba_ir::CalcProgram,
    entry: calcvba_ir::FuncId,
    host: &BrowserWorkerHost,
) -> Result<Variant, String> {
    calcvba_vm3::Vm3::activate(program, host.services())
        .and_then(|mut vm| vm.invoke_function_values(entry, Vec::new()))
        .map_err(|error| error.to_string())
}
