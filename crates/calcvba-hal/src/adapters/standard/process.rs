use super::filesystem::dir_listing;
use crate::{
    error::{HalError, HalResult},
    model::CapabilityId,
    traits::ProcessEnvHal,
};
use calcvba_runtime::{
    VarType, Variant,
    bstr::BStr,
    safe_array::{SafeArray, SafeArrayBound, VT_BSTR_VALUE},
    variant_to_vba_string,
};
use std::collections::BTreeMap;

use super::StandardHostServices;

#[derive(Debug, Clone, Default)]
pub(super) struct DirSearchState {
    pub(super) remaining: Vec<String>,
    /// A pattern has been given, so a bare `Dir()` continues it; before that (or after the
    /// listing ended) a bare `Dir()` is error 5.
    pub(super) active: bool,
}

#[derive(Debug, Clone)]
#[cfg_attr(
    any(target_os = "linux", target_os = "macos", target_family = "wasm"),
    derive(serde::Serialize, serde::Deserialize)
)]
pub(super) struct SettingEntry {
    key_name: String,
    // A deleted value keeps its position when the same name is saved again.
    value: Option<String>,
    /// Creation order: the registry lists a section's values in the order they were first
    /// written, and a rewrite keeps the original position (P_GetAllSettings.5).
    pub(super) seq: u64,
}

type SectionValues = BTreeMap<String, SettingEntry>;

#[derive(Debug, Clone, Default)]
#[cfg_attr(
    any(target_os = "linux", target_os = "macos", target_family = "wasm"),
    derive(serde::Serialize, serde::Deserialize)
)]
pub(super) struct SettingsState {
    apps: BTreeMap<String, BTreeMap<String, SectionValues>>,
    pub(super) next_seq: u64,
}

/// What the system calls this computer. A Mac's name ends in `.local` or in the domain that the network gave it; the
/// computer's name on Windows has no domain.
#[cfg(target_os = "macos")]
fn computer_name() -> Option<String> {
    let mut name = [0u8; 256];
    // SAFETY: name is live storage of the length given, and its last byte stays 0.
    if unsafe { libc::gethostname(name.as_mut_ptr().cast(), name.len() - 1) } != 0 {
        return None;
    }
    let name = std::ffi::CStr::from_bytes_until_nul(&name).ok()?;
    let name = name.to_str().ok()?.split('.').next()?;
    (!name.is_empty()).then(|| name.to_owned())
}

#[cfg(not(any(windows, target_os = "macos")))]
fn computer_name() -> Option<String> {
    let name = std::fs::read_to_string("/proc/sys/kernel/hostname").ok()?;
    Some(name.trim_end().to_owned())
}

impl SettingsState {
    pub(super) fn create_section(&mut self, app: String, section: &str) -> &mut SectionValues {
        let sections = self.apps.entry(app).or_default();
        // Persist parent sections even when they have no values of their own.
        for (end, _) in section.match_indices('\\') {
            sections.entry(section[..end].to_owned()).or_default();
        }
        sections.entry(section.to_owned()).or_default()
    }

    fn section(&self, app: &str, section: &str) -> Option<&SectionValues> {
        let (app, section) = portable_setting_path(app, Some(section));
        self.apps.get(&app)?.get(&section)
    }

    /// A store written before names folded beyond ASCII holds some names in the older form.
    /// Fold each again; names the registry holds as one share an entry, with the first
    /// spelling and position and the last value.
    #[cfg(any(target_os = "linux", target_os = "macos", target_family = "wasm"))]
    pub(super) fn refolded(self) -> Self {
        use std::collections::btree_map::Entry;
        let mut state = SettingsState {
            apps: BTreeMap::new(),
            next_seq: self.next_seq,
        };
        for (app, sections) in self.apps {
            if sections.is_empty() {
                let (app, section) = portable_setting_path(&app, None);
                if section.is_empty() {
                    state.apps.entry(app).or_default();
                } else {
                    state.create_section(app, &section);
                }
                continue;
            }
            for (section, values) in sections {
                let (app, section) = portable_setting_path(&app, Some(&section));
                let folded = state.create_section(app, &section);
                for entry in values.into_values() {
                    match folded.entry(normalize_setting_name(&entry.key_name)) {
                        Entry::Vacant(slot) => {
                            slot.insert(entry);
                        }
                        Entry::Occupied(mut slot) => {
                            let kept = slot.get_mut();
                            if entry.seq < kept.seq {
                                kept.key_name = entry.key_name;
                                kept.seq = entry.seq;
                            } else {
                                kept.value = entry.value;
                            }
                        }
                    }
                }
            }
        }
        state
    }
}

/// The executable portion of a command line, without launching it.
fn shell_program(command: &str) -> &str {
    let command = command.trim_start();
    if let Some(quoted) = command.strip_prefix('"') {
        quoted.split('"').next().unwrap_or_default()
    } else if std::path::Path::new(command).is_file() {
        command
    } else {
        command.split_whitespace().next().unwrap_or_default()
    }
}

fn shell_program_exists(command: &str) -> bool {
    let program = shell_program(command);
    if program.is_empty() {
        return false;
    }
    let exists = |path: &std::path::Path| {
        path.is_file()
            || (cfg!(windows) && path.extension().is_none() && path.with_extension("exe").is_file())
    };
    let path = std::path::Path::new(program);
    if exists(path) {
        return true;
    }
    if program.contains(['/', '\\', ':']) {
        return false;
    }
    std::env::var_os("PATH").is_some_and(|paths| {
        std::env::split_paths(&paths).any(|directory| exists(&directory.join(program)))
    })
}

fn shell_launch_error(profile: crate::model::HalProfileId, error: std::io::Error) -> HalError {
    let number = match error.kind() {
        std::io::ErrorKind::NotFound => 53,
        std::io::ErrorKind::PermissionDenied => 70,
        _ => 5,
    };
    HalError::adapter_fault(
        profile,
        CapabilityId::ProcessEnv,
        "shell",
        error.to_string(),
    )
    .with_host_error_code(number)
}

#[cfg(windows)]
fn native_windows_shell(command: &str, style: i32) -> std::io::Result<u32> {
    use windows_sys::Win32::{
        Foundation::CloseHandle,
        System::Threading::{
            CreateProcessW, PROCESS_INFORMATION, STARTF_USESHOWWINDOW, STARTUPINFOW,
        },
    };
    let program = shell_program(command).to_ascii_lowercase();
    // CreateProcess requires the command interpreter for batch files. Preserve their
    // async launch while passing the same startup window style as an executable.
    let line = if program.ends_with(".cmd") || program.ends_with(".bat") {
        if !shell_program_exists(command) {
            return Err(std::io::Error::from(std::io::ErrorKind::NotFound));
        }
        format!("cmd.exe /c \"{command}\"")
    } else {
        command.to_string()
    };
    let mut command_line: Vec<u16> = line.encode_utf16().chain(Some(0)).collect();
    // SAFETY: all fields of these Win32 structs accept zero initialization.
    let mut startup: STARTUPINFOW = unsafe { std::mem::zeroed() };
    startup.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
    startup.dwFlags = STARTF_USESHOWWINDOW;
    startup.wShowWindow = style as u16;
    // SAFETY: all fields of PROCESS_INFORMATION accept zero initialization.
    let mut process: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: buffers and structs stay live for the synchronous API call. The command
    // buffer is writable and terminated; null security/env/directory arguments select
    // the caller defaults. No handle inheritance or callback is requested.
    let created = unsafe {
        CreateProcessW(
            std::ptr::null(),
            command_line.as_mut_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            0,
            0,
            std::ptr::null(),
            std::ptr::null(),
            &startup,
            &mut process,
        )
    };
    if created == 0 {
        return Err(std::io::Error::last_os_error());
    }
    let task = process.dwProcessId;
    // SAFETY: successful CreateProcess transferred these two owned handles. Closing
    // them releases our references without waiting for or terminating the child.
    unsafe {
        CloseHandle(process.hThread);
        CloseHandle(process.hProcess);
    }
    Ok(task)
}

/// The virtual host has a small, stable environment, like its clock and process model.
/// Native hosts read their own environment instead.
fn deterministic_environment(
    profile: crate::model::HalProfileId,
) -> &'static [(&'static str, &'static str)] {
    if profile == crate::model::HalProfileId::Windows {
        &[
            ("COMSPEC", "C:\\Windows\\System32\\cmd.exe"),
            ("PATH", "C:\\Windows\\System32"),
            ("TEMP", "C:\\Temp"),
            ("WINDIR", "C:\\Windows"),
        ]
    } else {
        &[("PATH", "/usr/bin:/bin"), ("TEMP", "/tmp")]
    }
}

fn environment_value(value: &std::ffi::OsStr) -> Variant {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        Variant::from_utf16_units(&value.encode_wide().collect::<Vec<_>>())
    }
    #[cfg(not(windows))]
    {
        Variant::from_string(value.to_string_lossy().into_owned())
    }
}

impl ProcessEnvHal for StandardHostServices {
    fn command_variant(&self) -> HalResult<Variant> {
        if self.runtime_class() == crate::model::HalRuntimeClass::WasmBrowserSandbox {
            return Ok(Variant::from_string(BStr::empty()));
        }
        let capability = CapabilityId::ProcessEnv;
        if !self.supports(capability) {
            return Err(self.unsupported(capability, "command"));
        }
        if self.native_process_enabled() && !self.policy.deterministic_mode {
            let args = std::env::args().skip(1).collect::<Vec<_>>().join(" ");
            return Ok(Variant::from_string(args));
        }
        Ok(Variant::from_string(BStr::empty()))
    }

    fn get_setting_variant(
        &self,
        appname: Variant,
        section: Variant,
        key: Variant,
        default: Variant,
    ) -> HalResult<Variant> {
        let capability = CapabilityId::ProcessEnv;
        let op = "get_setting";
        if !self.supports_settings() {
            return Err(self.unsupported(capability, op));
        }
        let appname = self.setting_name(&appname, capability, op, "appname")?;
        let section = self.setting_name(&section, capability, op, "section")?;
        let key = self.setting_name(&key, capability, op, "key")?;
        let default = self.setting_text(&default, capability, op, "default")?;
        #[cfg(windows)]
        if self.native_process_enabled() {
            let value = super::settings_registry::get(&appname, &section, &key)
                .map_err(|error| self.registry_fault(op, error))?;
            return Ok(Variant::from_string(value.unwrap_or(default)));
        }
        let value = self.with_settings(op, false, |state| {
            Ok(state
                .section(&appname, &section)
                .and_then(|values| values.get(&normalize_setting_name(&key)))
                .and_then(|entry| entry.value.clone())
                .unwrap_or(default))
        })?;
        Ok(Variant::from_string(value))
    }

    fn get_all_settings_variant(&self, appname: Variant, section: Variant) -> HalResult<Variant> {
        let capability = CapabilityId::ProcessEnv;
        let op = "get_all_settings";
        if !self.supports_settings() {
            return Err(self.unsupported(capability, op));
        }
        let appname = self.setting_name(&appname, capability, op, "appname")?;
        let section = self.setting_name(&section, capability, op, "section")?;
        #[cfg(windows)]
        if self.native_process_enabled() {
            let entries = super::settings_registry::all(&appname, &section)
                .map_err(|error| self.registry_fault(op, error))?;
            return self.settings_array(entries);
        }
        let mut entries: Vec<SettingEntry> = self.with_settings(op, false, |state| {
            Ok(state
                .section(&appname, &section)
                .map(|values| values.values().cloned().collect())
                .unwrap_or_default())
        })?;
        entries.sort_by_key(|entry| entry.seq);
        self.settings_array(
            entries
                .into_iter()
                .filter_map(|entry| entry.value.map(|value| (entry.key_name, value)))
                .collect(),
        )
    }

    fn save_setting_variant(
        &self,
        appname: Variant,
        section: Variant,
        key: Variant,
        setting: Variant,
    ) -> HalResult<Variant> {
        let capability = CapabilityId::ProcessEnv;
        let op = "save_setting";
        if !self.supports_settings() {
            return Err(self.unsupported(capability, op));
        }
        let appname = self.setting_name(&appname, capability, op, "appname")?;
        let section = self.setting_name(&section, capability, op, "section")?;
        let key_name = self.setting_name(&key, capability, op, "key")?;
        let value = self.setting_text(&setting, capability, op, "setting")?;
        #[cfg(windows)]
        if self.native_process_enabled() {
            super::settings_registry::save(&appname, &section, &key_name, &value)
                .map_err(|error| self.registry_fault(op, error))?;
            return Ok(Variant::empty());
        }
        let keys_fit = appname
            .split('\\')
            .chain(section.split('\\'))
            .all(|component| component.encode_utf16().count() <= REGISTRY_KEY_NAME_UNITS);
        if !keys_fit || key_name.encode_utf16().count() > REGISTRY_VALUE_NAME_UNITS {
            return Err(settings_missing_fault(
                self.profile,
                capability,
                op,
                "setting name is longer than a registry name",
            ));
        }
        self.with_settings(op, true, |state| {
            let next_seq = state.next_seq + 1;
            let (app, section) = portable_setting_path(&appname, Some(&section));
            let values = state.create_section(app, &section);
            let name = normalize_setting_name(&key_name);
            if let Some(entry) = values.get_mut(&name) {
                if entry.value.is_none() {
                    entry.key_name = key_name;
                }
                entry.value = Some(value);
            } else {
                values.insert(
                    name,
                    SettingEntry {
                        key_name,
                        value: Some(value),
                        seq: next_seq,
                    },
                );
                state.next_seq = next_seq;
            }
            Ok(Variant::empty())
        })
    }

    fn delete_setting_variant(
        &self,
        appname: Variant,
        section: Variant,
        key: Variant,
    ) -> HalResult<Variant> {
        let capability = CapabilityId::ProcessEnv;
        let op = "delete_setting";
        if !self.supports_settings() {
            return Err(self.unsupported(capability, op));
        }
        let appname = self.setting_name(&appname, capability, op, "appname")?;
        let section = (section.vtype() != VarType::Empty)
            .then(|| self.setting_name(&section, capability, op, "section"))
            .transpose()?;
        let key = (key.vtype() != VarType::Empty)
            .then(|| self.setting_name(&key, capability, op, "key"))
            .transpose()?;
        let missing = |message| settings_missing_fault(self.profile, capability, op, message);
        if section.is_none() && key.is_some() {
            return Err(missing("a key needs a section"));
        }
        #[cfg(windows)]
        if self.native_process_enabled() {
            super::settings_registry::delete(&appname, section.as_deref(), key.as_deref())
                .map_err(|error| self.registry_fault(op, error))?;
            return Ok(Variant::empty());
        }
        let (app, path) = portable_setting_path(&appname, section.as_deref());
        let blocked = self.with_settings(op, true, |state| {
            let sections = state
                .apps
                .get_mut(&app)
                .ok_or_else(|| missing("setting application does not exist"))?;
            if let Some(key) = key {
                let entry = sections
                    .get_mut(&path)
                    .and_then(|values| values.get_mut(&normalize_setting_name(&key)));
                if entry.and_then(|entry| entry.value.take()).is_none() {
                    return Err(missing("setting key does not exist"));
                }
                return Ok(false);
            }
            if section.is_some() {
                let has_children = sections
                    .keys()
                    .any(|name| section_child(name, &path).is_some());
                if has_children {
                    if let Some(values) = sections.get_mut(&path) {
                        values.clear();
                    }
                } else if path.is_empty() {
                    state.apps.remove(&app);
                } else if sections.remove(&path).is_none() {
                    return Err(missing("setting section does not exist"));
                }
                return Ok(has_children);
            }

            let first_parent = sections
                .keys()
                .filter_map(|name| {
                    section_child(name, &path)?
                        .split_once('\\')
                        .map(|(parent, _)| parent)
                })
                .min()
                .map(str::to_owned);
            if let Some(parent) = first_parent {
                sections.retain(|name, _| {
                    section_child(name, &path).is_none_or(|child| child >= parent.as_str())
                });
                let blocked_section = if path.is_empty() {
                    parent
                } else {
                    format!("{path}\\{parent}")
                };
                if let Some(values) = sections.get_mut(&blocked_section) {
                    values.clear();
                }
                return Ok(true);
            }
            if path.is_empty() {
                state.apps.remove(&app);
            } else if sections.remove(&path).is_none() {
                return Err(missing("setting application does not exist"));
            } else {
                sections.retain(|name, _| section_child(name, &path).is_none());
            }
            Ok(false)
        })?;
        // A deletion can remove values and then diagnose a child. Persist those removals first.
        if blocked {
            Err(missing("setting section has subkeys"))
        } else {
            Ok(Variant::empty())
        }
    }

    fn shell_variant(&self, command: Variant, _window_style: Variant) -> HalResult<Variant> {
        let capability = CapabilityId::ProcessEnv;
        if self.wasi_native()
            || self.runtime_class() == crate::model::HalRuntimeClass::WasmBrowserSandbox
        {
            // Windows-faithful: the emulated machine has no programs but the mapped ones, so any
            // other command is a missing program (53, as on Linux and in Excel). WASI and the
            // browser worker cannot start a mapped one.
            let mapped = command.as_bstr().is_some_and(|text| {
                self.policy
                    .windows_shell_commands
                    .contains_key(&text.as_str())
            });
            if self.policy.windows_faithful && self.policy.allow_process_spawn && !mapped {
                return Err(shell_launch_error(
                    self.profile,
                    std::io::ErrorKind::NotFound.into(),
                ));
            }
            return Err(self.unsupported(capability, "shell"));
        }
        if !self.supports(capability) {
            return Err(self.unsupported(capability, "shell"));
        }
        if !self.policy.allow_process_spawn {
            return Err(self.denied(capability, "shell"));
        }
        #[cfg(not(windows))]
        if self.policy.windows_faithful {
            let mapping = command
                .as_bstr()
                .and_then(|text| self.policy.windows_shell_commands.get(&text.as_str()));
            let Some(mapping) = mapping.filter(|_| self.native_process_enabled()) else {
                return Err(shell_launch_error(
                    self.profile,
                    std::io::ErrorKind::NotFound.into(),
                ));
            };
            let child = std::process::Command::new(&mapping.program)
                .args(&mapping.arguments)
                .spawn()
                .map_err(|error| shell_launch_error(self.profile, error))?;
            return Ok(Variant::from_f64(f64::from(reap_in_background(child))));
        }
        if self.native_process_enabled()
            && let Some(text) = command.as_bstr()
            && !text.as_str().trim().is_empty()
        {
            let command_text = text.as_str();
            #[cfg(windows)]
            {
                let style =
                    self.variant_to_i32(&_window_style, capability, "shell", "window_style")?;
                let task = native_windows_shell(&command_text, style)
                    .map_err(|error| shell_launch_error(self.profile, error))?;
                return Ok(Variant::from_f64(f64::from(task)));
            }
            #[cfg(not(windows))]
            {
                // An interpreter would return a task ID and fail later for a missing
                // executable. VBA reports the failure before returning from Shell.
                if !shell_program_exists(&command_text) {
                    return Err(shell_launch_error(
                        self.profile,
                        std::io::ErrorKind::NotFound.into(),
                    ));
                }
                let child = self
                    .spawn_probe_shell_process_text(&command_text)
                    .map_err(|error| shell_launch_error(self.profile, error))?;
                return Ok(Variant::from_f64(f64::from(reap_in_background(child))));
            }
        }
        if self.native_process_enabled() {
            let command = self
                .variant_to_i32(&command, capability, "shell", "command")
                .unwrap_or(0);
            if command != 0 {
                let child = self.spawn_probe_shell_process(command).map_err(|err| {
                    HalError::adapter_fault(
                        self.profile,
                        capability,
                        "shell",
                        format!("failed to spawn probe shell process: {err}"),
                    )
                })?;
                let child_id = i32::try_from(child.id()).unwrap_or(i32::MAX).max(1);
                return Ok(Variant::from_f64(f64::from(child_id)));
            }
        }
        let command = match command.as_bstr() {
            Some(text) => i32::from(!text.as_str().trim().is_empty()),
            None => self
                .variant_to_i32(&command, capability, "shell", "command")
                .unwrap_or(0),
        };
        Ok(Variant::from_i32(if command == 0 { 0 } else { 1 }))
    }

    fn environ_variant(&self, key: Variant) -> HalResult<Variant> {
        let capability = CapabilityId::ProcessEnv;
        if !self.supports(capability) && !self.files.is_virtual() {
            return Err(self.unsupported(capability, "environ"));
        }
        let virtual_table = deterministic_environment(self.profile);
        if let Some(text) = key.as_bstr() {
            let text = text.as_str();
            let name = text.trim_matches(' ');
            if name.is_empty() {
                return Err(HalError::adapter_fault(
                    self.profile,
                    capability,
                    "environ",
                    "Invalid procedure call or argument",
                )
                .with_host_error_code(5));
            }
            if self.native_process_enabled() || self.wasi_native() || self.files.is_virtual() {
                #[cfg(not(windows))]
                if let Some(variables) = self.mac_environment() {
                    let value = variables
                        .into_iter()
                        .find(|(key, _)| key.to_str() == Some(name))
                        .map(|(_, value)| value)
                        .unwrap_or_default();
                    return Ok(environment_value(&value));
                }
                #[cfg(not(windows))]
                if self.policy.windows_faithful || self.uses_windows_paths() {
                    let folded_name = fold_env_name(name);
                    let value = self
                        .windows_environment()
                        .into_iter()
                        .find(|(key, _)| {
                            key.to_str()
                                .is_some_and(|key| fold_env_name(key) == folded_name)
                        })
                        .map(|(_, value)| value)
                        .unwrap_or_default();
                    return Ok(environment_value(&value));
                }
                let value = std::env::var_os(name).unwrap_or_default();
                return Ok(environment_value(&value));
            }
            let folded_name = fold_env_name(name);
            let value = virtual_table
                .iter()
                .find(|(key, _)| fold_env_name(key) == folded_name)
                .map(|(_, value)| *value)
                .unwrap_or_default();
            return Ok(Variant::from_string(value));
        }
        // VBA coerces numeric Environ indices to Integer (-32768..=32767, ties-to-even),
        // raising Overflow (6) outside Integer range before checking 1..=255 (error 5).
        let index = calcvba_eval::arith::coerce_for_byref_target(&key, VarType::Integer as u16)
            .map_err(|error| {
                HalError::adapter_fault(self.profile, capability, "environ", error.message)
                    .with_host_error_code(error.code)
            })?
            .as_i16()
            .expect("Integer coercion returns an Integer");
        if !(1..=255).contains(&index) {
            return Err(HalError::adapter_fault(
                self.profile,
                capability,
                "environ",
                "Invalid procedure call or argument",
            )
            .with_host_error_code(5));
        }
        if self.native_process_enabled() || self.wasi_native() || self.files.is_virtual() {
            #[cfg(not(windows))]
            let variables: Vec<_> = if let Some(variables) = self.mac_environment() {
                variables
            } else if self.policy.windows_faithful || self.uses_windows_paths() {
                self.windows_environment()
            } else {
                std::env::vars_os().collect()
            };
            #[cfg(windows)]
            let variables: Vec<_> = std::env::vars_os().collect();
            let Some((name, value)) = variables.get((index - 1) as usize) else {
                return Ok(Variant::from_string(""));
            };
            let mut entry = name.clone();
            entry.push("=");
            entry.push(value);
            return Ok(environment_value(&entry));
        }
        let entry = virtual_table
            .get((index - 1) as usize)
            .map(|(name, value)| format!("{name}={value}"))
            .unwrap_or_default();
        Ok(Variant::from_string(entry))
    }

    fn dir_variant(&self, path: Variant, attrs: Variant) -> HalResult<Variant> {
        let capability = CapabilityId::ProcessEnv;
        if !self.supports(capability) && !self.files.is_virtual() {
            return Err(self.unsupported(capability, "dir"));
        }
        if self.native_process_enabled() || self.wasi_native() || self.files.is_virtual() {
            let is_continuation = match path.vtype() {
                VarType::Empty | VarType::Null => true,
                VarType::String => false,
                _ => {
                    self.variant_to_i32(&path, capability, "dir", "path")
                        .unwrap_or(1)
                        == 0
                }
            };
            if is_continuation {
                let mut state = self.borrow_dir(capability, "dir")?;
                if !state.active {
                    return Err(HalError::adapter_fault(
                        self.profile,
                        capability,
                        "dir",
                        "Dir() has no previous pattern",
                    )
                    .with_host_error_code(5));
                }
                let next = if state.remaining.is_empty() {
                    state.active = false;
                    String::new()
                } else {
                    state.remaining.remove(0)
                };
                return Ok(Variant::from_string(next));
            }

            // Explicit Dir("") starts a fresh search in the current directory;
            // only the omitted pathname continues the previous search.
            let target = if path.as_bstr().is_some_and(|text| text.is_empty()) {
                if self.uses_windows_paths() || self.uses_mac_paths() {
                    self.map_path("*", capability, "dir", false)?
                } else {
                    std::env::current_dir()
                        .map(|dir| dir.join("*"))
                        .map_err(|err| {
                            HalError::adapter_fault(
                                self.profile,
                                capability,
                                "dir",
                                err.to_string(),
                            )
                        })?
                }
            } else {
                self.variant_to_path(&path, capability, "dir", "path", false)?
            };
            let attrs = self
                .variant_to_i32(&attrs, capability, "dir", "attributes")
                .unwrap_or(0);
            let raw = path.as_bstr().map(|text| text.as_str().to_string());
            let mut names = dir_listing(
                &self.files,
                raw.as_deref().unwrap_or(""),
                &target,
                attrs,
                self.uses_windows_paths(),
            )
            .map_err(|err| {
                if self.uses_windows_paths() && err.kind() == std::io::ErrorKind::AlreadyExists {
                    return self.windows_path_error(capability, "dir", err);
                }
                HalError::adapter_fault(
                    self.profile,
                    capability,
                    "dir",
                    format!("failed to enumerate dir path {}: {err}", target.display()),
                )
            })?;
            let first = names.first().cloned().unwrap_or_default();
            let mut state = self.borrow_dir(capability, "dir")?;
            state.active = !names.is_empty();
            state.remaining = if names.len() > 1 {
                names.drain(1..).collect()
            } else {
                Vec::new()
            };
            return Ok(Variant::from_string(first));
        }
        let out = match path.vtype() {
            VarType::Empty | VarType::Null => 0,
            VarType::String => {
                i32::from(path.as_bstr().map(|text| !text.is_empty()).unwrap_or(false))
            }
            _ => i32::from(
                self.variant_to_i32(&path, capability, "dir", "path")
                    .unwrap_or(0)
                    != 0,
            ),
        };
        Ok(Variant::from_i32(out))
    }
}

impl StandardHostServices {
    fn settings_array(&self, entries: Vec<(String, String)>) -> HalResult<Variant> {
        let capability = CapabilityId::ProcessEnv;
        let op = "get_all_settings";
        if entries.is_empty() {
            return Ok(Variant::empty());
        }

        // `a(i, 0)` is a key and `a(i, 1)` its value; storage is first dimension fastest,
        // so every key comes before every value.
        let mut values = Vec::with_capacity(entries.len() * 2);
        let mut settings = Vec::with_capacity(entries.len());
        for (name, value) in entries {
            values.push(Variant::from_string(name));
            settings.push(Variant::from_string(value));
        }
        values.append(&mut settings);
        let bounds = vec![
            SafeArrayBound {
                lower: 0,
                count: u32::try_from(values.len() / 2).map_err(|_| {
                    HalError::adapter_fault(
                        self.profile,
                        capability,
                        op,
                        "settings array row count exceeds SAFEARRAY bounds",
                    )
                })?,
            },
            SafeArrayBound { lower: 0, count: 2 },
        ];
        let array = SafeArray::from_typed_variants_nd(bounds, VT_BSTR_VALUE, values)
            .map_err(|message| HalError::adapter_fault(self.profile, capability, op, message))?;
        Ok(Variant::from_safearray(array))
    }

    #[cfg(windows)]
    fn registry_fault(&self, op: &'static str, error: std::io::Error) -> HalError {
        HalError::adapter_fault(
            self.profile,
            CapabilityId::ProcessEnv,
            op,
            error.to_string(),
        )
        .with_host_error_code(5)
    }

    fn supports_settings(&self) -> bool {
        self.browser_settings || self.supports(CapabilityId::ProcessEnv)
    }

    fn with_settings<T>(
        &self,
        operation: &'static str,
        write: bool,
        operation_body: impl FnOnce(&mut SettingsState) -> HalResult<T>,
    ) -> HalResult<T> {
        let _ = write;
        let capability = CapabilityId::ProcessEnv;
        #[cfg(any(target_os = "linux", target_os = "macos", target_os = "wasi"))]
        if self.native_process_enabled() || self.wasi_native() {
            use super::settings_file;
            let fault = |error: std::io::Error| {
                HalError::adapter_fault(self.profile, capability, operation, error.to_string())
                    .with_host_error_code(5)
            };
            let location = settings_file::settings_path().map_err(fault)?;
            let _lock = settings_file::lock(&location, write).map_err(fault)?;
            let mut state = settings_file::read(&location).map_err(fault)?;
            let answer = operation_body(&mut state)?;
            if write {
                settings_file::write(&location, &state).map_err(fault)?;
            }
            return Ok(answer);
        }
        let mut state = self.borrow_settings(capability, operation)?;
        operation_body(&mut state)
    }

    /// The environment of a Mac project in the faithful mode: the host's POSIX variables and the
    /// ones passed through. Their names keep their case.
    #[cfg(not(windows))]
    fn mac_environment(&self) -> Option<Vec<(std::ffi::OsString, std::ffi::OsString)>> {
        const POSIX: [&str; 6] = ["HOME", "LOGNAME", "PATH", "SHELL", "TMPDIR", "USER"];
        (self.policy.mac_dialect && self.policy.windows_faithful).then(|| {
            std::env::vars_os()
                .filter(|(name, _)| {
                    name.to_str().is_some_and(|name| {
                        POSIX.contains(&name)
                            || self
                                .policy
                                .windows_environment_passthrough
                                .iter()
                                .any(|passed| passed == name)
                    })
                })
                .collect()
        })
    }

    #[cfg(not(windows))]
    pub(super) fn windows_environment(&self) -> Vec<(std::ffi::OsString, std::ffi::OsString)> {
        use std::{env, path::PathBuf};
        let mut vars: Vec<_> = if self.policy.windows_faithful {
            let mut seen = std::collections::BTreeSet::new();
            self.policy
                .windows_environment_passthrough
                .iter()
                .filter_map(|name| env::var_os(name).map(|value| (name, value)))
                .filter(|(name, _)| seen.insert(fold_env_name(name)))
                .map(|(name, value)| (name.into(), value))
                .collect()
        } else {
            env::vars_os().collect()
        };
        let username = env::var_os("USER").or_else(|| env::var_os("LOGNAME"));
        let username_str = username.as_deref().and_then(|value| value.to_str());
        let temp = self.windows_temp_dir();
        let home = env::var_os("HOME").map(PathBuf::from);
        let config = env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .or_else(|| home.as_ref().map(|path| path.join(".config")));
        let user_profile = home
            .as_deref()
            .and_then(|path| self.windows_path_for_host(path))
            .or_else(|| match username_str {
                Some(user) => self.fallback_windows_dir(&[&["Users", user]]),
                None => self.fallback_windows_dir(&[]),
            });
        let app_data = config
            .as_deref()
            .and_then(|path| self.windows_path_for_host(path))
            .or_else(|| match username_str {
                Some(user) => self.fallback_windows_dir(&[
                    &["Users", user, "AppData", "Roaming"],
                    &["AppData", "Roaming"],
                ]),
                None => self.fallback_windows_dir(&[&["AppData", "Roaming"]]),
            });
        let hostname = env::var_os("HOSTNAME").or_else(|| {
            if cfg!(target_os = "wasi") || self.files.is_virtual() {
                return None;
            }
            computer_name().map(Into::into)
        });
        // Windows gives a computer's name in capitals (Excel, portable-host-shm1 wshnet).
        let hostname = hostname.map(|name| name.to_ascii_uppercase());
        let (home_drive, home_path) = user_profile
            .as_deref()
            .and_then(|path| path.split_once(':'))
            .map(|(drive, path)| (Some(format!("{drive}:").into()), Some(path.into())))
            .unwrap_or_default();
        let local_app_data = self
            .policy
            .windows_faithful
            .then(|| {
                home.as_ref()
                    .map(|path| path.join(".local/share"))
                    .as_deref()
                    .and_then(|path| self.windows_path_for_host(path))
                    .or_else(|| match username_str {
                        Some(user) => self.fallback_windows_dir(&[
                            &["Users", user, "AppData", "Local"],
                            &["AppData", "Local"],
                        ]),
                        None => self.fallback_windows_dir(&[&["AppData", "Local"]]),
                    })
            })
            .flatten();
        let public = self
            .policy
            .windows_faithful
            .then(|| self.fallback_windows_dir(&[&["Users", "Public"]]))
            .flatten();
        let user_domain = hostname.clone();
        let aliases = [
            ("TEMP", temp.clone().map(Into::into)),
            ("TMP", temp.map(Into::into)),
            ("USERPROFILE", user_profile.map(Into::into)),
            ("APPDATA", app_data.map(Into::into)),
            ("COMPUTERNAME", hostname),
            ("USERNAME", username),
        ];
        let extra = [
            ("HOMEDRIVE", home_drive),
            ("HOMEPATH", home_path),
            ("LOCALAPPDATA", local_app_data.map(Into::into)),
            ("PUBLIC", public.map(Into::into)),
            ("USERDOMAIN", user_domain),
            ("OS", Some("Windows_NT".into())),
            ("PROCESSOR_ARCHITECTURE", Some("AMD64".into())),
            (
                "NUMBER_OF_PROCESSORS",
                std::thread::available_parallelism()
                    .ok()
                    .map(|count| count.to_string().into()),
            ),
            ("SYSTEMROOT", Some(r"C:\Windows".into())),
            ("WINDIR", Some(r"C:\Windows".into())),
            ("PROGRAMFILES", Some(r"C:\Program Files".into())),
            ("COMSPEC", Some(r"C:\Windows\System32\cmd.exe".into())),
            ("PATH", Some(r"C:\Windows\System32;C:\Windows".into())),
        ];
        for (key, value) in aliases
            .into_iter()
            .chain(extra.into_iter().filter(|_| self.policy.windows_faithful))
        {
            let folded_key = fold_env_name(key);
            if let Some(value) = value
                && !vars.iter().any(|(old, _)| {
                    old.to_str()
                        .is_some_and(|old| fold_env_name(old) == folded_key)
                })
            {
                vars.push((key.into(), value));
            }
        }
        vars
    }

    fn setting_name(
        &self,
        value: &Variant,
        capability: CapabilityId,
        op: &'static str,
        field: &'static str,
    ) -> HalResult<String> {
        let mut name = self.setting_text(value, capability, op, field)?;
        if let Some(nul) = name.find('\0') {
            name.truncate(nul);
        }
        if name.is_empty() || (field == "appname" && name.trim_matches('\\').is_empty()) {
            return Err(settings_missing_fault(
                self.profile,
                capability,
                op,
                "setting name is empty",
            ));
        }
        Ok(name)
    }

    fn setting_text(
        &self,
        value: &Variant,
        capability: CapabilityId,
        op: &'static str,
        field: &'static str,
    ) -> HalResult<String> {
        variant_to_vba_string(value)
            .map(|text| text.as_str().to_string())
            .map_err(|message| {
                HalError::adapter_fault(self.profile, capability, op, format!("{field}: {message}"))
            })
    }
}

pub(super) fn fold_env_name(name: &str) -> String {
    let mut folded = String::with_capacity(name.len());
    for ch in name.chars() {
        let mut upper = ch.to_uppercase();
        match (upper.next(), upper.next()) {
            (Some(single), None) => folded.push(single),
            _ => folded.push(ch),
        }
    }
    folded
}

/// Registry names compare by their Windows uppercase form. The settings1 capture has
/// several Unicode simple uppercase pairs that the registry keeps distinct.
fn normalize_setting_name(value: &str) -> String {
    value.chars().map(|ch| {
        if matches!(ch, '\u{00b5}' | '\u{0131}' | '\u{017f}' | '\u{01c5}' | '\u{03c2}' | '\u{10d0}'..='\u{10ff}' | '\u{ab70}'..='\u{abbf}')
            || ch as u32 > 0xFFFF
        {
            return ch;
        }
        let mut upper = ch.to_uppercase();
        match (upper.next(), upper.next()) {
            (Some(single), None) => single,
            _ => ch,
        }
    }).collect()
}

/// VBA app and section arguments address one registry path. Its first part is the
/// application in the file store, so a backslash in either argument reaches the same key.
fn portable_setting_path(app: &str, section: Option<&str>) -> (String, String) {
    let mut parts = app
        .split('\\')
        .chain(section.into_iter().flat_map(|section| section.split('\\')))
        .filter(|part| !part.is_empty())
        .map(normalize_setting_name);
    let app = parts.next().unwrap_or_default();
    (app, parts.collect::<Vec<_>>().join("\\"))
}

/// A section below the selected application or section, without its parent's path.
fn section_child<'a>(name: &'a str, parent: &str) -> Option<&'a str> {
    if parent.is_empty() {
        (!name.is_empty()).then_some(name)
    } else {
        name.strip_prefix(parent)?.strip_prefix('\\')
    }
}

/// Excel 16.0.20625 accepts a 256-unit key name and refuses 257.
const REGISTRY_KEY_NAME_UNITS: usize = 256;
/// "Registry Element Size Limits": a value name holds 16,383 UTF-16 units.
const REGISTRY_VALUE_NAME_UNITS: usize = 16_383;

fn settings_missing_fault(
    profile: crate::model::HalProfileId,
    capability: CapabilityId,
    op: &'static str,
    message: &'static str,
) -> HalError {
    HalError::adapter_fault(profile, capability, op, message).with_host_error_code(5)
}

/// Shell does not wait for its child. Waiting on a helper thread reaps the process when
/// it exits, so it does not stay a zombie for the life of a long-running host.
#[cfg(not(windows))]
fn reap_in_background(mut child: std::process::Child) -> u32 {
    let id = child.id();
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    id
}
