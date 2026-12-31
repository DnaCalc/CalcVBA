#![cfg(any(target_os = "linux", target_os = "macos"))]
use calcvba_hal::{HostPolicy, adapters::builder::HostBuilder, model::native_host_profile};
use calcvba_runtime::Variant;
use std::time::{Duration, Instant};

/// Review row 104: a finished Shell child must not stay a zombie.
#[test]
fn shell_children_are_reaped_after_they_exit() {
    let host = HostBuilder::new()
        .profile(native_host_profile())
        .policy(HostPolicy::native())
        .build();
    let pid = host
        .process()
        .shell_variant(Variant::from_string("true"), Variant::from_i32(1))
        .expect("Shell")
        .as_f64()
        .expect("task id") as u32;
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let state = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok();
        match state {
            None => break,
            Some(text) if !text.contains(") Z ") => {
                // Still running: give it time to exit.
            }
            Some(_) => {}
        }
        assert!(
            Instant::now() < deadline,
            "child {pid} is still listed (zombie): {:?}",
            std::fs::read_to_string(format!("/proc/{pid}/stat"))
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}
