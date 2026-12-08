//! Shell under windows-faithful on a Linux or WASI host. The emulated Windows machine has no
//! programs but those the policy maps, so Shell of any other command raises 53, as Excel does for
//! a missing program (vba-library P_Shell: Shell.1-7, 10, 11, 14-17 answer ERR53). A mapped
//! command runs on Linux; WASI and the browser worker cannot start a process, so there it is
//! refused as unavailable. The browser worker's host is the standard host in the browser-sandbox
//! class with page callbacks, which builds on any target.
//! Run under Wasmtime: `CARGO_TARGET_WASM32_WASIP1_RUNNER="wasmtime run"
//! cargo test -p calcvba-hal --test it --no-default-features --target wasm32-wasip1 host_shell::`.
#![cfg(any(target_os = "linux", target_os = "wasi"))]

use calcvba_hal::{
    HalErrorKind, HalProfileId, HalRuntimeClass, HostPolicy, HostServices,
    adapters::builder::HostBuilder,
    callbacks::DefaultHostCallbacks,
    model::{ShellCommand, native_host_profile},
};
use calcvba_runtime::Variant;
use std::sync::Arc;

fn faithful_policy() -> HostPolicy {
    let mut policy = HostPolicy::native();
    policy.windows_faithful = true;
    policy.windows_shell_commands.insert(
        "mapped.exe".into(),
        ShellCommand {
            program: "true".into(),
            arguments: Vec::new(),
        },
    );
    policy
}

/// What Shell answered: nothing (it ran) or the error's kind and VBA number.
type Answer = Result<(), (HalErrorKind, Option<i32>)>;

/// Shell of each missing program, then of the mapped one.
fn shell_answers(host: &Arc<dyn HostServices>) -> (Vec<Answer>, Answer) {
    let shell = |command: &str| {
        host.process()
            .shell_variant(Variant::from_string(command), Variant::from_i32(1))
            .map(drop)
            .map_err(|error| (error.kind, error.host_error_code))
    };
    let missing = [
        r"C:\NoSuchDir_CalcVbaProbe\nosuch.exe",
        r"C:\NoSuchDir_CalcVbaProbe\nosuch.exe arg1 arg2",
        "nosuchprogram_calcvbaprobe.exe",
    ]
    .map(shell)
    .to_vec();
    (missing, shell("mapped.exe"))
}

const MISSING: Answer = Err((HalErrorKind::AdapterFault, Some(53)));

#[test]
fn faithful_shell_of_a_missing_program_raises_53() {
    let host = HostBuilder::new()
        .profile(native_host_profile())
        .policy(faithful_policy())
        .build();
    let (missing, mapped) = shell_answers(&host);
    assert_eq!(missing, [MISSING; 3]);
    if cfg!(target_os = "wasi") {
        assert_eq!(
            mapped.map_err(|(kind, _)| kind),
            Err(HalErrorKind::CapabilityUnavailable)
        );
    } else {
        assert_eq!(mapped, Ok(()));
    }
}

#[test]
fn faithful_shell_in_the_browser_worker_raises_53_for_a_missing_program() {
    let host = HostBuilder::new()
        .profile(HalProfileId::Wasm)
        .runtime_class(HalRuntimeClass::WasmBrowserSandbox)
        .callbacks(Arc::new(DefaultHostCallbacks))
        .policy(faithful_policy())
        .build();
    let (missing, mapped) = shell_answers(&host);
    assert_eq!(missing, [MISSING; 3]);
    assert_eq!(
        mapped.map_err(|(kind, _)| kind),
        Err(HalErrorKind::CapabilityUnavailable)
    );
}
