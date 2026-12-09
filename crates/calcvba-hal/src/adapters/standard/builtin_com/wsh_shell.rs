use calcvba_com::DynamicCallArg;
use calcvba_com::call::ComFault;
use calcvba_runtime::{Variant, variant_to_vba_string};

use super::{BuiltinObject, argument, fault, ordered_arguments, text_stream::long_arg};
use crate::adapters::standard::{StandardHostServices, process::fold_env_name};
use crate::model::CapabilityId;
use crate::traits::UiInteractionHal;
use crate::{Capability, HalError, HalResult, capability::authorize_host_operation};

pub(super) fn call(
    host: &StandardHostServices,
    member: &str,
    put: bool,
    args: &[DynamicCallArg],
) -> HalResult<Variant> {
    match (member, put) {
        ("expandenvironmentstrings", false) => {
            let value = argument(host, args, "Src")?;
            let text = variant_to_vba_string(value).map_err(|_| fault(host, 13))?;
            authorize_host_operation(
                Capability::Env,
                "wscript_expand_environment",
                &text.as_str(),
            )?;
            Ok(Variant::from_utf16_units(&expand(
                host,
                text.payload_units(),
            )))
        }
        ("currentdirectory", false) if args.is_empty() => {
            authorize_host_operation(Capability::FsRead, "wscript_current_directory", "")?;
            host.mapped_cur_dir(None).map(Variant::from_string)
        }
        ("currentdirectory", true) => {
            let value =
                variant_to_vba_string(argument(host, args, "")?).map_err(|_| fault(host, 13))?;
            let path = value.as_str();
            authorize_host_operation(Capability::FsWrite, "wscript_set_current_directory", &path)?;
            host.mapped_ch_dir(&path)?;
            if let [drive, b':', ..] = path.as_bytes()
                && drive.is_ascii_alphabetic()
            {
                host.mapped_ch_drive(char::from(*drive))?;
            }
            Ok(Variant::empty())
        }
        ("specialfolders", false) => {
            let value = argument(host, args, "index")?;
            let folder = variant_to_vba_string(value).map_err(|_| fault(host, 13))?;
            authorize_host_operation(Capability::Env, "wscript_special_folders", &folder.as_str())?;
            let selected = match folder.as_str().to_ascii_lowercase().as_str() {
                "appdata" => environment(host, "APPDATA"),
                "desktop" => profile_folder(host, "Desktop")?,
                "mydocuments" => profile_folder(host, "Documents")?,
                _ => None,
            };
            Ok(Variant::from_string(selected.unwrap_or_default()))
        }
        ("popup", false) => {
            let [prompt, seconds, title, style] =
                ordered_arguments(host, args, ["Text", "SecondsToWait", "Title", "Type"])?;
            let prompt = prompt.ok_or_else(|| fault(host, 449))?;
            authorize_host_operation(Capability::UiDialog, "wscript_popup", "")?;
            let title = match title {
                Some(title) => variant_to_vba_string(title)
                    .map_err(|_| fault(host, 13))?
                    .as_str(),
                None => "Windows Script Host".into(),
            };
            host.popup(
                prompt,
                &title,
                long_arg(host, style, 0)?,
                long_arg(host, seconds, 0)?,
            )
        }
        ("environment", false) => {
            let kind = variant_to_vba_string(argument(host, args, "Type")?)
                .map_err(|_| fault(host, 13))?;
            if !kind.as_str().eq_ignore_ascii_case("process") {
                return Err(match kind.as_str().to_ascii_lowercase().as_str() {
                    "system" | "user" | "volatile" => refused(host),
                    _ => fault(host, 5),
                });
            }
            BuiltinObject::WshEnvironment.retain(host)
        }
        ("sendkeys", false) => {
            let [keys, wait] = ordered_arguments(host, args, ["Keys", "Wait"])?;
            let keys = keys.ok_or_else(|| fault(host, 449))?;
            authorize_host_operation(Capability::UiKeys, "wscript_send_keys", "")?;
            host.send_keys_variant(keys.clone(), wait.cloned().unwrap_or_else(Variant::empty))
        }
        // It answers whether there is such a window, where the AppActivate statement raises 5.
        ("appactivate", false) => {
            let [window, wait] = ordered_arguments(host, args, ["App", "Wait"])?;
            let window = window.ok_or_else(|| fault(host, 449))?;
            let wait = wait.cloned().unwrap_or_else(Variant::empty);
            authorize_host_operation(Capability::UiKeys, "wscript_app_activate", "")?;
            match host.app_activate_variant(window.clone(), wait) {
                Ok(_) => Ok(Variant::from_bool(true)),
                Err(error) if error.host_error_code == Some(5) => Ok(Variant::from_bool(false)),
                Err(error) => Err(error),
            }
        }
        // There is no registry here, so nothing in it: what Excel gives for a key and a value that
        // are missing (portable-host-cpa1 d9).
        ("regread", false) => {
            let name = variant_to_vba_string(argument(host, args, "Name")?)
                .map_err(|_| fault(host, 13))?;
            let name = name.as_str();
            let text = if name.ends_with('\\') {
                format!("Invalid root in registry key \"{name}\".")
            } else {
                format!("Unable to open registry key \"{name}\" for reading.")
            };
            Err(host.com_call_fault(
                "dispatch_invoke",
                ComFault {
                    description: Some(text.into()),
                    source: Some("WshShell.RegRead".into()),
                    // ERROR_FILE_NOT_FOUND.
                    ..ComFault::number(0x8007_0002_u32 as i32)
                },
            ))
        }
        // Other programs, the registry, shortcuts and the event log.
        ("run" | "exec" | "regwrite" | "regdelete" | "createshortcut" | "logevent", false) => {
            Err(refused(host))
        }
        _ => Err(fault(host, 438)),
    }
}

fn refused(host: &StandardHostServices) -> HalError {
    host.unsupported(CapabilityId::ComActivationDispatch, "wscript_shell")
}

/// `WScript.Shell`'s `Environment("Process")`: the variables Environ gives, for reading.
pub(super) fn process_environment(
    host: &StandardHostServices,
    member: &str,
    put: bool,
    args: &[DynamicCallArg],
) -> HalResult<Variant> {
    match (member, put) {
        ("item", false) => {
            let name = variant_to_vba_string(argument(host, args, "Name")?)
                .map_err(|_| fault(host, 13))?;
            authorize_host_operation(Capability::Env, "wscript_environment_item", &name.as_str())?;
            Ok(Variant::from_string(
                environment(host, &fold_env_name(&name.as_str())).unwrap_or_default(),
            ))
        }
        ("count" | "length", false) if args.is_empty() => {
            authorize_host_operation(Capability::Env, "wscript_environment_size", "")?;
            let count = host.windows_environment().len();
            Ok(Variant::from_i32(
                i32::try_from(count).map_err(|_| fault(host, 6))?,
            ))
        }
        ("item", true) | ("remove", false) => Err(refused(host)),
        _ => Err(fault(host, 438)),
    }
}

/// `WScript.Network`: the session's identity as Environ gives it (USERNAME, COMPUTERNAME,
/// USERDOMAIN). Drive and printer connections reach other machines and are refused.
pub(super) fn network(
    host: &StandardHostServices,
    member: &str,
    put: bool,
    args: &[DynamicCallArg],
) -> HalResult<Variant> {
    let name = match (member, put) {
        ("username", false) if args.is_empty() => "USERNAME",
        ("computername", false) if args.is_empty() => "COMPUTERNAME",
        ("userdomain", false) if args.is_empty() => "USERDOMAIN",
        (
            "addwindowsprinterconnection"
            | "addprinterconnection"
            | "enumnetworkdrives"
            | "enumprinterconnections"
            | "mapnetworkdrive"
            | "removenetworkdrive"
            | "removeprinterconnection"
            | "setdefaultprinter",
            false,
        ) => {
            return Err(host.unsupported(CapabilityId::ComActivationDispatch, "wscript_network"));
        }
        _ => return Err(fault(host, 438)),
    };
    authorize_host_operation(Capability::Env, "wscript_network_identity", name)?;
    environment(host, name)
        .filter(|value| !value.is_empty())
        .map(Variant::from_string)
        .ok_or_else(|| host.unsupported(CapabilityId::ProcessEnv, "wscript_network"))
}

/// What `Scriptlet.TypeLib` gives as its GUID: a new random one in upper case, and after it the
/// NUL and the letter Excel showed (wshnet: 40 characters, the last two `Chr(0) & "n"`), the
/// reason code takes `Left$(guid, 38)`.
pub(super) fn guid_text() -> Vec<u16> {
    use std::hash::{BuildHasher, RandomState};
    let half = |part: u8| RandomState::new().hash_one(part);
    let high = (half(0) & !0xF000) | 0x4000;
    let low = (half(1) & (u64::MAX >> 2)) | (1 << 63);
    format!(
        "{{{:08X}-{:04X}-{:04X}-{:04X}-{:012X}}}\0n",
        high >> 32,
        (high >> 16) & 0xFFFF,
        high & 0xFFFF,
        low >> 48,
        low & 0xFFFF_FFFF_FFFF
    )
    .encode_utf16()
    .collect()
}

fn expand(host: &StandardHostServices, text: &[u16]) -> Vec<u16> {
    const PERCENT: u16 = b'%' as u16;
    let environment = host.windows_environment();
    let mut expanded = Vec::with_capacity(text.len());
    let mut pending = text;
    while let Some(start) = pending.iter().position(|&unit| unit == PERCENT) {
        expanded.extend_from_slice(&pending[..start]);
        pending = &pending[start..];
        let Some(length) = pending[1..].iter().position(|&unit| unit == PERCENT) else {
            break;
        };
        let end = length + 1;
        let value = String::from_utf16(&pending[1..end]).ok().and_then(|name| {
            let name = fold_env_name(&name);
            environment
                .iter()
                .find(|(key, _)| key.to_str().is_some_and(|key| fold_env_name(key) == name))
                .map(|(_, value)| value.to_string_lossy())
        });
        if let Some(value) = value {
            expanded.extend(value.encode_utf16());
        } else {
            expanded.extend_from_slice(&pending[..=end]);
        }
        pending = &pending[end + 1..];
    }
    expanded.extend_from_slice(pending);
    expanded
}

pub(super) fn environment(host: &StandardHostServices, key: &str) -> Option<String> {
    host.windows_environment()
        .into_iter()
        .find(|(name, _)| name.to_str().is_some_and(|name| fold_env_name(name) == key))
        .map(|(_, value)| value.to_string_lossy().into_owned())
}

fn profile_folder(host: &StandardHostServices, name: &str) -> HalResult<Option<String>> {
    let Some(profile) = environment(host, "USERPROFILE") else {
        return Ok(None);
    };
    let path = format!("{}\\{name}", profile.trim_end_matches('\\'));
    authorize_host_operation(Capability::FsRead, "wscript_special_folders", &path)?;
    let directory = host
        .map_path(
            &path,
            CapabilityId::FileSystemIo,
            "wscript_special_folders",
            false,
        )
        .ok();
    Ok(directory
        .filter(|directory| host.files.is_dir(directory))
        .map(|_| path))
}
