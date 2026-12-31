//! Contract model for HAL capabilities, profile descriptors, and host policy.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HalProfileId {
    Windows,
    Linux,
    MacOs,
    Wasm,
    Null,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HalRuntimeClass {
    HostNative,
    WindowsStdio,
    WindowsGui,
    WindowsHeadless,
    LinuxStdio,
    LinuxHeadless,
    MacOsGui,
    MacOsHeadless,
    WasmWasiLocal,
    WasmBrowserSandbox,
    NullFloor,
}

impl HalRuntimeClass {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::HostNative => "host-native",
            Self::WindowsStdio => "windows-stdio",
            Self::WindowsGui => "windows-gui",
            Self::WindowsHeadless => "windows-headless",
            Self::LinuxStdio => "linux-stdio",
            Self::LinuxHeadless => "linux-headless",
            Self::MacOsGui => "macos-gui",
            Self::MacOsHeadless => "macos-headless",
            Self::WasmWasiLocal => "wasi-local",
            Self::WasmBrowserSandbox => "browser-sandbox",
            Self::NullFloor => "null-floor",
        }
    }

    pub const fn default_for(profile: HalProfileId, wasm_runtime_class: WasmRuntimeClass) -> Self {
        match profile {
            HalProfileId::Windows => Self::HostNative,
            HalProfileId::Linux => Self::HostNative,
            HalProfileId::MacOs => Self::HostNative,
            HalProfileId::Wasm => match wasm_runtime_class {
                WasmRuntimeClass::Wasi => Self::WasmWasiLocal,
                WasmRuntimeClass::BrowserSandbox => Self::WasmBrowserSandbox,
            },
            HalProfileId::Null => Self::NullFloor,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CapabilityId {
    ConsoleIo,
    UiInteraction,
    EventPump,
    FileSystemIo,
    ProcessEnv,
    ComActivationDispatch,
    TimeLocale,
    DynamicLinking,
    DiagnosticsTelemetry,
    ProjectCatalog,
    ProjectReferenceProvider,
    ProjectMutation,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapabilityDescriptor {
    pub id: CapabilityId,
    pub supported: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HalDescriptor {
    pub profile: HalProfileId,
    pub runtime_class: &'static str,
    pub capabilities: Vec<CapabilityDescriptor>,
}

impl HalDescriptor {
    pub fn capability(&self, id: CapabilityId) -> Option<&CapabilityDescriptor> {
        self.capabilities.iter().find(|entry| entry.id == id)
    }

    pub fn supports(&self, id: CapabilityId) -> bool {
        self.capability(id).is_some_and(|entry| entry.supported)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UiVirtualizationMode {
    Disabled,
    ScriptedResponses,
    FailOnPrompt,
    HostCallback,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnsupportedFeatureMode {
    CompileTime,
    Runtime,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
/// Transport preference for dynamic COM calls. A compiler-bound dual member
/// always uses its declared vtable; this preference never erases static binding.
/// Capability denial remains controlled by allow_com_activation/profile support.
pub enum ComInvocationStrategy {
    DispatchOnly,
    PreferVtable,
}

impl ComInvocationStrategy {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::DispatchOnly => "dispatch-only",
            Self::PreferVtable => "prefer-vtable",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WasmRuntimeClass {
    Wasi,
    BrowserSandbox,
}

impl WasmRuntimeClass {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Wasi => "wasi",
            Self::BrowserSandbox => "browser-sandbox",
        }
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostPolicy {
    pub runtime_class: Option<HalRuntimeClass>,
    pub allow_interaction: bool,
    pub allow_process_spawn: bool,
    pub allow_filesystem_mutation: bool,
    /// Use the Windows VBA facilities on non-Windows hosts where they are available.
    pub windows_faithful: bool,
    /// Exact VBA Shell command lines mapped to an executable and fixed argument list.
    pub windows_shell_commands: std::collections::BTreeMap<String, ShellCommand>,
    /// Host variables explicitly exposed to a Windows-dialect project off Windows.
    pub windows_environment_passthrough: Vec<String>,
    /// Use VBA for Mac behavior for platform-specific services.
    pub mac_dialect: bool,
    /// Private root used for paths in a Mac-dialect project.
    pub mac_posix_root: Option<std::path::PathBuf>,
    /// Host roots for Windows-dialect drive letters. Empty uses host paths.
    pub windows_drive_roots: std::collections::BTreeMap<char, std::path::PathBuf>,
    /// Windows drive prefixes with explicit access to a host directory.
    pub windows_drive_mounts: Vec<WindowsDriveMount>,
    /// Host roots for named UNC server/share pairs.
    pub windows_unc_roots: std::collections::BTreeMap<(String, String), std::path::PathBuf>,
    /// UNC roots with read-only access, keyed by their folded server/share names.
    pub windows_unc_read_only: std::collections::BTreeSet<(String, String)>,
    /// Optional explicit ANSI code page override (e.g. 1252, 1251, 932).
    pub codepage: Option<u16>,
    pub allow_dynamic_link: bool,
    /// Directories searched for an unqualified Windows Declare library name on Linux and
    /// macOS.
    /// The host puts the workbook directory before any additional configured directories.
    pub native_library_dirs: Vec<std::path::PathBuf>,
    /// Native callback contracts of Linux and macOS, keyed by absolute library path, exported name and
    /// zero-based parameter index. The function must finish using the callback before returning.
    /// The path is that of the file [`HostPolicy::native_library`] finds for the Declare.
    pub synchronous_native_callbacks:
        std::collections::BTreeSet<(std::path::PathBuf, String, usize)>,
    /// Every function that a Declare may call on Linux and macOS may take `AddressOf`, as in Excel, without a
    /// contract of its own. The address still ends with the call: a function that uses it later ends the process.
    pub any_native_callback: bool,
    pub allow_com_activation: bool,
    pub deterministic_mode: bool,
    pub ui_virtualization: UiVirtualizationMode,
    pub unsupported_feature_mode: UnsupportedFeatureMode,
    pub com_invocation_strategy: ComInvocationStrategy,
    pub wasm_runtime_class: WasmRuntimeClass,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellCommand {
    pub program: std::path::PathBuf,
    pub arguments: Vec<std::ffi::OsString>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowsMountAccess {
    Read,
    ReadWrite,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowsDriveMount {
    pub(crate) drive: char,
    pub(crate) prefix: Vec<String>,
    pub(crate) root: std::path::PathBuf,
    pub(crate) access: WindowsMountAccess,
}

impl HostPolicy {
    /// The file that a Declare's library name stands for on Linux and macOS: a path or a name with the
    /// system's own ending as it is, else the first match for a Windows name in `native_library_dirs`.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub fn native_library(&self, name: &str) -> Option<std::path::PathBuf> {
        let lower = name.to_ascii_lowercase();
        let versioned_so = lower.rsplit_once(".so.").is_some_and(|(_, version)| {
            version
                .split('.')
                .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
        });
        if name.contains('/') || lower.ends_with(".so") || versioned_so || lower.ends_with(".dylib")
        {
            return Some(name.into());
        }
        let stem = match lower.rsplit_once('.') {
            Some((_, "dll")) => &name[..name.len() - 4],
            Some(_) => return None,
            None => name,
        };
        if stem.is_empty() || stem.contains(['\\', ':']) {
            return None;
        }
        let extension = std::env::consts::DLL_EXTENSION;
        self.native_library_dirs
            .iter()
            .flat_map(|directory| {
                [
                    directory.join(format!("{stem}.{extension}")),
                    directory.join(format!("lib{stem}.{extension}")),
                ]
            })
            .find(|path| path.is_file())
            .and_then(|path| std::path::absolute(path).ok())
    }

    /// Enable the native host services for ordinary Office-style execution.
    pub fn native() -> Self {
        Self {
            runtime_class: None,
            allow_interaction: true,
            allow_process_spawn: true,
            allow_filesystem_mutation: true,
            windows_faithful: false,
            windows_shell_commands: Default::default(),
            windows_environment_passthrough: Vec::new(),
            mac_dialect: false,
            mac_posix_root: None,
            windows_drive_roots: Default::default(),
            windows_drive_mounts: Vec::new(),
            windows_unc_roots: Default::default(),
            windows_unc_read_only: Default::default(),
            codepage: None,
            allow_dynamic_link: true,
            native_library_dirs: Vec::new(),
            synchronous_native_callbacks: Default::default(),
            any_native_callback: false,
            allow_com_activation: true,
            deterministic_mode: false,
            ui_virtualization: UiVirtualizationMode::Disabled,
            unsupported_feature_mode: UnsupportedFeatureMode::Runtime,
            // Normal-operation default: in-process dual-interface members dispatch
            // through the COM vtable (slot = oVft / live-pointer-size, bound-checked
            // against the FDUAL partner interface's cbSizeVft); out-of-process
            // marshaling proxies (IID_IProxyManager) and ineligible shapes fall back
            // to IDispatch::Invoke for genuinely dynamic calls.
            com_invocation_strategy: ComInvocationStrategy::PreferVtable,
            wasm_runtime_class: WasmRuntimeClass::Wasi,
        }
    }

    pub fn with_mac_posix_root(mut self, root: impl Into<std::path::PathBuf>) -> Self {
        self.mac_dialect = true;
        self.mac_posix_root = Some(root.into());
        self
    }

    pub fn with_windows_drive_root(
        mut self,
        drive: char,
        root: impl Into<std::path::PathBuf>,
    ) -> Self {
        self.windows_drive_roots
            .insert(drive.to_ascii_uppercase(), root.into());
        self
    }

    /// Bind a drive-absolute Windows path to a directory. The longest matching
    /// prefix controls both the destination and its access.
    pub fn with_windows_drive_mount(
        mut self,
        windows: &str,
        root: impl Into<std::path::PathBuf>,
        access: WindowsMountAccess,
    ) -> Result<Self, &'static str> {
        let Some((letter, path)) = windows.split_once(':') else {
            return Err("expected an absolute Windows drive prefix");
        };
        let [drive] = letter.as_bytes() else {
            return Err("expected a Windows drive letter");
        };
        if !drive.is_ascii_alphabetic() || !path.starts_with(['\\', '/']) {
            return Err("expected an absolute Windows drive prefix");
        }
        let drive = char::from(drive.to_ascii_uppercase());
        let prefix: Vec<_> = path
            .split(['\\', '/'])
            .filter(|part| !part.is_empty())
            .collect();
        if prefix.iter().any(|part| {
            matches!(*part, "." | "..") || part.contains([':', '*', '?', '<', '>', '"', '|', '\0'])
        }) {
            return Err("invalid Windows mount component");
        }
        let mount = WindowsDriveMount {
            drive,
            prefix: prefix.iter().map(|part| (*part).to_owned()).collect(),
            root: root.into(),
            access,
        };
        self.windows_drive_mounts.retain(|existing| {
            existing.drive != drive
                || existing.prefix.len() != prefix.len()
                || !existing
                    .prefix
                    .iter()
                    .zip(&prefix)
                    .all(|(left, right)| left.to_lowercase() == right.to_lowercase())
        });
        self.windows_drive_mounts.push(mount);
        Ok(self)
    }

    pub fn with_windows_unc_root(
        self,
        server: &str,
        share: &str,
        root: impl Into<std::path::PathBuf>,
    ) -> Self {
        self.with_windows_unc_mount(server, share, root, WindowsMountAccess::ReadWrite)
    }

    pub fn with_windows_unc_mount(
        mut self,
        server: &str,
        share: &str,
        root: impl Into<std::path::PathBuf>,
        access: WindowsMountAccess,
    ) -> Self {
        let key = (server.to_lowercase(), share.to_lowercase());
        match access {
            WindowsMountAccess::Read => {
                self.windows_unc_read_only.insert(key.clone());
            }
            WindowsMountAccess::ReadWrite => {
                self.windows_unc_read_only.remove(&key);
            }
        }
        self.windows_unc_roots.insert(key, root.into());
        self
    }

    pub fn with_wasm_runtime_class(mut self, runtime_class: WasmRuntimeClass) -> Self {
        self.wasm_runtime_class = runtime_class;
        self
    }

    pub fn with_runtime_class(mut self, runtime_class: HalRuntimeClass) -> Self {
        self.runtime_class = Some(runtime_class);
        self
    }

    pub fn with_com_invocation_strategy(mut self, strategy: ComInvocationStrategy) -> Self {
        self.com_invocation_strategy = strategy;
        self
    }

    pub fn with_codepage(mut self, codepage: u16) -> Self {
        self.codepage = Some(codepage);
        self
    }
}

impl Default for HostPolicy {
    fn default() -> Self {
        Self {
            runtime_class: None,
            allow_interaction: false,
            allow_process_spawn: true,
            allow_filesystem_mutation: false,
            windows_faithful: false,
            windows_shell_commands: Default::default(),
            windows_environment_passthrough: Vec::new(),
            mac_dialect: false,
            mac_posix_root: None,
            windows_drive_roots: Default::default(),
            windows_drive_mounts: Vec::new(),
            windows_unc_roots: Default::default(),
            windows_unc_read_only: Default::default(),
            codepage: None,
            allow_dynamic_link: false,
            native_library_dirs: Vec::new(),
            synchronous_native_callbacks: Default::default(),
            any_native_callback: false,
            allow_com_activation: true,
            deterministic_mode: true,
            ui_virtualization: UiVirtualizationMode::ScriptedResponses,
            unsupported_feature_mode: UnsupportedFeatureMode::Runtime,
            com_invocation_strategy: ComInvocationStrategy::DispatchOnly,
            wasm_runtime_class: WasmRuntimeClass::Wasi,
        }
    }
}

pub fn host_backed_profile_matches_host(profile: HalProfileId) -> bool {
    profile_matches_os(profile, std::env::consts::OS)
}

fn profile_matches_os(profile: HalProfileId, os: &str) -> bool {
    match profile {
        HalProfileId::Windows => os == "windows",
        HalProfileId::Linux => os == "linux",
        HalProfileId::MacOs => os == "macos",
        _ => false,
    }
}

pub fn native_host_profile() -> HalProfileId {
    if cfg!(target_os = "windows") {
        HalProfileId::Windows
    } else if cfg!(target_os = "linux") {
        HalProfileId::Linux
    } else if cfg!(target_os = "macos") {
        HalProfileId::MacOs
    } else if cfg!(target_os = "wasi") {
        HalProfileId::Wasm
    } else {
        HalProfileId::Null
    }
}

pub fn host_backed_mode_active(profile: HalProfileId, policy: &HostPolicy) -> bool {
    !policy.deterministic_mode && host_backed_profile_matches_host(profile)
}

#[cfg(test)]
mod tests {
    use super::{
        ComInvocationStrategy, HalProfileId, HostPolicy, UiVirtualizationMode,
        UnsupportedFeatureMode, WasmRuntimeClass, host_backed_profile_matches_host,
        profile_matches_os,
    };
    #[test]
    fn host_backed_profile_matches_its_own_os() {
        // Review row 101: macOS was missing.
        assert!(profile_matches_os(HalProfileId::MacOs, "macos"));
        assert!(!profile_matches_os(HalProfileId::MacOs, "linux"));
        assert!(profile_matches_os(HalProfileId::Linux, "linux"));
        assert!(profile_matches_os(HalProfileId::Windows, "windows"));
    }

    #[test]
    fn native_host_allows_platform_operations() {
        let policy = HostPolicy::native();
        assert!(policy.allow_interaction);
        assert!(policy.allow_process_spawn);
        assert!(policy.allow_filesystem_mutation);
        assert!(policy.allow_dynamic_link);
        assert!(policy.allow_com_activation);
        assert!(!policy.deterministic_mode);
        assert_eq!(policy.ui_virtualization, UiVirtualizationMode::Disabled);
        assert_eq!(
            policy.unsupported_feature_mode,
            UnsupportedFeatureMode::Runtime
        );
        // Interactive (normal-operation) default prefers the in-process COM vtable.
        assert_eq!(
            policy.com_invocation_strategy,
            ComInvocationStrategy::PreferVtable
        );
        assert_eq!(policy.wasm_runtime_class, WasmRuntimeClass::Wasi);
    }

    #[test]
    fn com_invocation_strategy_override_is_available() {
        let policy =
            HostPolicy::native().with_com_invocation_strategy(ComInvocationStrategy::PreferVtable);
        assert_eq!(
            policy.com_invocation_strategy,
            ComInvocationStrategy::PreferVtable
        );
        assert_eq!(policy.com_invocation_strategy.as_str(), "prefer-vtable");
    }

    #[test]
    fn wasm_runtime_class_override_is_available() {
        let policy =
            HostPolicy::default().with_wasm_runtime_class(WasmRuntimeClass::BrowserSandbox);
        assert_eq!(policy.wasm_runtime_class, WasmRuntimeClass::BrowserSandbox);
    }

    #[test]
    fn host_backed_profile_match_function_is_stable() {
        let windows = host_backed_profile_matches_host(HalProfileId::Windows);
        let linux = host_backed_profile_matches_host(HalProfileId::Linux);
        let macos = host_backed_profile_matches_host(HalProfileId::MacOs);
        let wasm = host_backed_profile_matches_host(HalProfileId::Wasm);
        let null = host_backed_profile_matches_host(HalProfileId::Null);
        assert!(!wasm);
        assert!(!null);
        if cfg!(target_os = "windows") {
            assert!(windows);
            assert!(!linux);
            assert!(!macos);
        } else if cfg!(target_os = "linux") {
            assert!(!windows);
            assert!(linux);
            assert!(!macos);
        } else {
            assert!(!windows);
            assert!(!linux);
            assert_eq!(macos, cfg!(target_os = "macos"));
        }
    }
}
