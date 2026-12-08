//! GetAttr/SetAttr on a mapped Windows drive answer as NTFS does under Excel (ww28: a new file
//! 32, a new folder 16; after SetAttr vbReadOnly 1, and Kill raises 75), on Linux and under a WASI
//! runtime. WASI has no permission bits, so the attribute store keeps the read-only bit there.
//! Run under Wasmtime with a preopened /tmp and a config directory for the store:
//! `CARGO_TARGET_WASM32_WASIP1_RUNNER="wasmtime run --dir /tmp --env XDG_CONFIG_HOME=/tmp/<dir>"
//! cargo test -p calcvba-hal --test it --target wasm32-wasip1 host_file_attributes::`.
#![cfg(any(target_os = "linux", target_os = "wasi"))]

use calcvba_hal::{
    HostPolicy, HostServices, adapters::builder::HostBuilder, model::native_host_profile,
};
use calcvba_runtime::Variant;
use std::{fs, path::PathBuf, sync::Arc};

fn scratch(name: &str) -> PathBuf {
    let base = std::env::var_os("TMPDIR").map_or_else(|| PathBuf::from("/tmp"), PathBuf::from);
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = base.join(format!("calcvba-hal-{name}-{stamp:x}"));
    fs::create_dir_all(&root).unwrap();
    root
}

fn attr(host: &Arc<dyn HostServices>, name: &str) -> Result<Option<i32>, Option<i32>> {
    host.fs()
        .get_attr_variant(Variant::from_string(name))
        .map(|value| value.as_i32())
        .map_err(|error| error.host_error_code)
}

#[test]
fn mapped_attributes_answer_as_ntfs_does() {
    let root = scratch("host-attributes");
    fs::write(root.join("doc.txt"), b"hi").unwrap();
    fs::write(root.join("kept.txt"), b"kept").unwrap();
    fs::create_dir(root.join("sub")).unwrap();
    let make_host = || {
        HostBuilder::new()
            .profile(native_host_profile())
            .policy(HostPolicy::native().with_windows_drive_root('C', &root))
            .build()
    };
    let path = Variant::from_string;
    let host = make_host();
    let fresh = (attr(&host, r"C:\doc.txt"), attr(&host, r"C:\sub"));
    host.fs()
        .set_attr_variant(path(r"C:\doc.txt"), Variant::from_i32(1))
        .unwrap();
    let read_only = attr(&host, r"C:\doc.txt");
    let kill_read_only = host
        .fs()
        .kill_variant(path(r"C:\doc.txt"))
        .map(drop)
        .map_err(|error| error.host_error_code);
    host.fs()
        .set_attr_variant(path(r"C:\doc.txt"), Variant::from_i32(0))
        .unwrap();
    let normal = attr(&host, r"C:\doc.txt");
    let kill_normal = host
        .fs()
        .kill_variant(path(r"C:\doc.txt"))
        .map(drop)
        .map_err(|error| error.host_error_code);
    host.fs()
        .set_attr_variant(path(r"C:\kept.txt"), Variant::from_i32(3))
        .unwrap();
    drop(host);
    let kept = attr(&make_host(), r"C:\kept.txt");
    make_host()
        .fs()
        .set_attr_variant(path(r"C:\kept.txt"), Variant::from_i32(0))
        .unwrap();
    let still_there = root.join("doc.txt").exists();
    fs::remove_dir_all(&root).unwrap();
    assert_eq!(fresh, (Ok(Some(32)), Ok(Some(16))));
    assert_eq!(read_only, Ok(Some(1)));
    assert_eq!(kill_read_only, Err(Some(75)));
    assert_eq!(normal, Ok(Some(0)));
    assert_eq!(kill_normal, Ok(()));
    assert!(!still_there);
    assert_eq!(kept, Ok(Some(3)));
}

/// vba-library P_FileCopy.4 (Excel answer ERR75): FileCopy onto a destination marked read-only
/// raises 75 and leaves the destination as it was. On WASI only the attribute store knows the
/// file is read-only, so the host would otherwise overwrite it.
#[test]
fn file_copy_onto_a_read_only_destination_raises_75() {
    let root = scratch("host-copy-read-only");
    fs::write(root.join("a.txt"), b"hello").unwrap();
    fs::write(root.join("b.txt"), b"old").unwrap();
    let host = HostBuilder::new()
        .profile(native_host_profile())
        .policy(HostPolicy::native().with_windows_drive_root('C', &root))
        .build();
    let path = Variant::from_string;
    host.fs()
        .set_attr_variant(path(r"C:\b.txt"), Variant::from_i32(1))
        .unwrap();
    let copied = host
        .fs()
        .file_copy_variant(path(r"C:\a.txt"), path(r"C:\b.txt"))
        .map(drop)
        .map_err(|error| error.host_error_code);
    let kept = fs::read(root.join("b.txt")).unwrap();
    let still_read_only = attr(&host, r"C:\b.txt");
    host.fs()
        .set_attr_variant(path(r"C:\b.txt"), Variant::from_i32(0))
        .unwrap();
    drop(host);
    fs::remove_dir_all(&root).unwrap();
    assert_eq!(copied, Err(Some(75)));
    assert_eq!(kept, b"old");
    assert_eq!(still_read_only, Ok(Some(1)));
}
