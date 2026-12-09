//! Run one public function of a source project in windows-faithful mode, on this host's
//! own services (Linux, macOS or Windows natively; WASI's preopened directories when built for
//! `wasm32-wasip1`), and print its result as text.
//!
//! ```text
//! calcvba-run-modules [--backend vm3|jit] [--drive C=<dir>] [--locale en-ZA|en-US] [--two-digit-year-max <year>]
//!                     <Module.Function> <file.bas|file.cls>...
//! ```
//!
//! `--backend` is `vm3` unless given. Each file is a module named by its stem; a `.cls` file is a
//! class module. `--drive` maps a Windows drive letter to a directory (a preopened one under
//! WASI). `--locale` and `--two-digit-year-max` give the regional settings the Excel answers were
//! captured under (without them the host's settings apply). `scripts/host-probes.py` runs the
//! spec-pass and vba-library probes through this binary, natively and under a WASI runtime, and
//! compares each line with Excel's answer.

use calcvba_hal::{
    adapters::builder::HostBuilder,
    model::{HostPolicy, native_host_profile},
};
use calcvba_host::{portability::Mode, provider::Provider};
use calcvba_host_api::{
    Backend, Error as HostError, HOST_API_ABI, ProcedureKind, Project, RuntimeProvider,
    SourceModule,
};
use calcvba_runtime::regional::{self, RegionalSettings};
use std::path::Path;

fn main() {
    match run(std::env::args().skip(1).collect()) {
        Ok(text) => println!("{text}"),
        Err(error) => {
            let (code, stage, message) = match error {
                Failure::Setup(message) => (1, "setup", message),
                Failure::Compile(message) => (2, "compile", message),
                Failure::Execute(message) => (3, "execution", message),
            };
            eprintln!("calcvba-run-modules: {stage}: {message}");
            std::process::exit(code);
        }
    }
}

enum Failure {
    Setup(String),
    Compile(String),
    Execute(String),
}

impl From<&str> for Failure {
    fn from(message: &str) -> Self {
        Self::Setup(message.into())
    }
}

impl From<String> for Failure {
    fn from(message: String) -> Self {
        Self::Setup(message)
    }
}

fn run(mut args: Vec<String>) -> Result<String, Failure> {
    const USAGE: &str = "usage: calcvba-run-modules [--backend vm3|jit] [--drive C=<dir>] [--locale en-ZA|en-US] \
                         [--two-digit-year-max <year>] <Module.Function> <file.bas|file.cls>...";
    let mut policy = HostPolicy::native();
    policy.windows_faithful = true;
    let mut settings: Option<RegionalSettings> = None;
    let mut year_max: Option<i64> = None;
    let mut backend = Backend::Interpreter;
    while let Some(flag) = args.first().filter(|arg| arg.starts_with("--")).cloned() {
        let value = args.get(1).ok_or(USAGE)?.clone();
        match flag.as_str() {
            "--drive" => {
                let (drive, root) = value
                    .split_once('=')
                    .filter(|(drive, _)| drive.len() == 1)
                    .ok_or(USAGE)?;
                policy = policy.with_windows_drive_root(drive.chars().next().ok_or(USAGE)?, root);
            }
            "--backend" if value == "vm3" => backend = Backend::Interpreter,
            "--backend" if value == "jit" => backend = Backend::Jit,
            "--locale" if value.eq_ignore_ascii_case("en-ZA") => {
                settings = Some(RegionalSettings::en_za());
            }
            "--locale" if value.eq_ignore_ascii_case("en-US") => {
                settings = Some(RegionalSettings::en_us());
            }
            "--two-digit-year-max" => year_max = Some(value.parse().map_err(|_| USAGE)?),
            _ => return Err(USAGE.into()),
        }
        args.drain(..2);
    }
    let mut settings = settings.unwrap_or_else(|| (*regional::current()).clone());
    if let Some(year) = year_max {
        settings.two_digit_year_max = year;
    }
    let (entry, files) = args.split_first().ok_or(USAGE)?;
    let (module, function) = entry.split_once('.').ok_or(USAGE)?;
    if files.is_empty() {
        return Err(USAGE.into());
    }
    let mut modules = Vec::new();
    let mut classes = Vec::new();
    for file in files {
        let path = Path::new(file);
        let name = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .ok_or_else(|| format!("{file}: no module name"))?
            .to_string();
        let bytes = std::fs::read(path).map_err(|error| format!("{file}: {error}"))?;
        if path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("cls"))
        {
            classes.push(name.clone());
        }
        modules.push(SourceModule {
            name,
            source: String::from_utf8_lossy(&bytes).into_owned(),
        });
    }
    let host = HostBuilder::new()
        .profile(native_host_profile())
        .policy(policy)
        .build();
    let provider = Provider::with_host(host)
        .with_class_modules(classes)
        .with_portability_mode(Mode::WindowsFaithful);
    let project = Project {
        name: "VBAProject".into(),
        modules,
        libraries: Vec::new(),
        references: Vec::new(),
    };
    regional::with_settings(settings, || {
        let session =
            provider
                .load(&project, backend, HOST_API_ABI)
                .map_err(|error| match error {
                    HostError::Compile(message) => Failure::Compile(message),
                    HostError::Runtime { .. } | HostError::Ended => {
                        Failure::Execute(error.to_string())
                    }
                    _ => Failure::Setup(error.to_string()),
                })?;
        let handle = session
            .bind(module, function, ProcedureKind::Function)
            .map_err(|error| Failure::Execute(error.to_string()))?;
        let result = session
            .call_bound(&handle, &[], u64::MAX)
            .map_err(|error| Failure::Execute(error.to_string()))?;
        Ok(calcvba_runtime::print_display_text(&result))
    })
}
