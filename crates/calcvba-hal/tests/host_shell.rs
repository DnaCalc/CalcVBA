//! Shell under windows-faithful on a Linux or WASI host. The emulated Windows machine has no
//! programs but those the policy maps, so Shell of any other command raises 53, as Excel does for
//! a missing program (vba-library P_Shell: Shell.1-7, 10, 11, 14-17 answer ERR53). A mapped
//! command runs on Linux; WASI cannot start a process, so there it is refused as unavailable.
//! Run under Wasmtime: `CARGO_TARGET_WASM32_WASIP1_RUNNER="wasmtime run"
//! cargo test -p calcvba-hal --no-default-features --target wasm32-wasip1 --test host_shell`.
#![cfg(any(target_os = "linux", target_os = "wasi"))]

use calcvba_hal::{
    HalErrorKind, HostPolicy,
    adapters::builder::HostBuilder,
    model::{ShellCommand, native_host_profile},
};
use calcvba_runtime::Variant;

#[test]
fn faithful_shell_of_a_missing_program_raises_53() {
    let mut policy = HostPolicy::native();
    policy.windows_faithful = true;
    policy.windows_shell_commands.insert(
        "mapped.exe".into(),
        ShellCommand {
            program: "true".into(),
            arguments: Vec::new(),
        },
    );
    let host = HostBuilder::new()
        .profile(native_host_profile())
        .policy(policy)
        .build();
    let shell = |command: &str| {
        host.process()
            .shell_variant(Variant::from_string(command), Variant::from_i32(1))
            .map(drop)
            .map_err(|error| (error.kind, error.host_error_code))
    };
    for command in [
        r"C:\NoSuchDir_CalcVbaProbe\nosuch.exe",
        r"C:\NoSuchDir_CalcVbaProbe\nosuch.exe arg1 arg2",
        "nosuchprogram_calcvbaprobe.exe",
    ] {
        assert_eq!(
            shell(command),
            Err((HalErrorKind::AdapterFault, Some(53))),
            "{command}"
        );
    }
    let mapped = shell("mapped.exe");
    if cfg!(target_os = "wasi") {
        assert_eq!(
            mapped.map_err(|(kind, _)| kind),
            Err(HalErrorKind::CapabilityUnavailable)
        );
    } else {
        assert_eq!(mapped, Ok(()));
    }
}
