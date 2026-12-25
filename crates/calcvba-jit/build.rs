// Stored instructions depend on private helper contracts and on lowering itself.
// Include source changes between releases, including in builds outside a Git clone.
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::Path;

fn sources(path: &Path, hash: &mut DefaultHasher) {
    let mut files: Vec<_> = path
        .read_dir()
        .unwrap()
        .map(|f| f.unwrap().path())
        .collect();
    files.sort();
    for file in files {
        if file.is_dir() {
            sources(&file, hash);
        } else if file.extension().is_some_and(|e| e == "rs") {
            std::fs::read(file).unwrap().hash(hash);
        }
    }
}

fn main() {
    let mut hash = DefaultHasher::new();
    for name in [
        "jit",
        "wasm-code",
        "ir",
        "rt-abi",
        "runtime",
        "automation",
        "eval",
        "lib",
        "bundle",
        "host-api",
        "com",
        "hal",
    ] {
        let path = format!("../calcvba-{name}");
        println!("cargo:rerun-if-changed={path}/src");
        println!("cargo:rerun-if-changed={path}/Cargo.toml");
        std::fs::read(format!("{path}/Cargo.toml"))
            .unwrap()
            .hash(&mut hash);
        sources(Path::new(&format!("{path}/src")), &mut hash);
    }
    println!("cargo:rustc-env=CALCVBA_CODE_ID={:016x}", hash.finish());
    // Node writes the same Wasm bodies that a browser loads.
    let target = if std::env::var("CARGO_CFG_TARGET_ARCH").unwrap() == "wasm32" {
        "wasm32".into()
    } else {
        std::env::var("TARGET").unwrap()
    };
    println!("cargo:rustc-env=CALCVBA_CODE_TARGET={target}");
}
