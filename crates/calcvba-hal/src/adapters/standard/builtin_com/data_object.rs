//! MSForms's DataObject: text in one or more formats, which the clipboard takes and gives. The
//! host's clipboard holds text alone; the engine's own, for a host with none, every format.
use crate::{Capability, capability::authorize_host_operation};

use calcvba_com::DynamicCallArg;
use calcvba_com::call::ComFault;
use calcvba_runtime::{Variant, variant_to_vba_string};

use super::{fault, ordered_arguments, text_stream::long_arg};
use crate::HalResult;
use crate::adapters::standard::StandardHostServices;
use crate::model::CapabilityId;

/// A clipboard format: a number (1 is text) or a name code gives it, in any case.
#[derive(Clone, PartialEq)]
enum Format {
    Number(i32),
    Name(String),
}

const TEXT: Format = Format::Number(1);
const INVALID_FORMAT: i32 = 0x8004_0064_u32 as i32; // DV_E_FORMATETC

/// The text held, by format.
#[derive(Clone, Default)]
pub struct Formats(Vec<(Format, Vec<u16>)>);

impl Formats {
    fn get(&self, format: &Format) -> Option<&[u16]> {
        // Format 13, Unicode text, is the text too (Excel, portable-host-cpa1 d9).
        let format = match format {
            Format::Number(13) => &TEXT,
            format => format,
        };
        self.0
            .iter()
            .find(|(held, _)| held == format)
            .map(|(_, text)| &text[..])
    }

    fn set(&mut self, format: Format, text: Vec<u16>) {
        self.0.retain(|(held, _)| *held != format);
        self.0.push((format, text));
    }
}

pub(super) fn call(
    host: &StandardHostServices,
    formats: &mut Formats,
    member: &str,
    args: &[DynamicCallArg],
) -> HalResult<Variant> {
    let format = |value: Option<&Variant>| match value {
        None => Ok(TEXT),
        Some(value) => match value.as_bstr() {
            Some(name) => Ok(Format::Name(name.as_str().to_lowercase())),
            None => long_arg(host, Some(value), 1).map(Format::Number),
        },
    };
    Ok(match member {
        "settext" => {
            let [text, named] = ordered_arguments(host, args, ["StoreData", "Format"])?;
            let text = text.ok_or_else(|| fault(host, 449))?;
            let text = variant_to_vba_string(text).map_err(|_| fault(host, 13))?;
            formats.set(format(named)?, text.payload_units().to_vec());
            Variant::empty()
        }
        "gettext" => {
            let [named] = ordered_arguments(host, args, ["Format"])?;
            let text = formats.get(&format(named)?).ok_or_else(|| {
                host.com_call_fault(
                    "dispatch_invoke",
                    ComFault {
                        description: Some(
                            "DataObject:GetText Invalid FORMATETC structure\r\n\0".into(),
                        ),
                        ..ComFault::number(INVALID_FORMAT)
                    },
                )
            })?;
            Variant::from_utf16_units(text)
        }
        "getformat" => {
            let [named] = ordered_arguments(host, args, ["Format"])?;
            let named = named.ok_or_else(|| fault(host, 449))?;
            Variant::from_bool(formats.get(&format(Some(named))?).is_some())
        }
        "clear" if args.is_empty() => {
            formats.0.clear();
            Variant::empty()
        }
        "putinclipboard" if args.is_empty() => {
            authorize_host_operation(Capability::Clipboard, "data_object_put_clipboard", "")?;
            match host.callbacks.as_ref().filter(|host| host.has_clipboard()) {
                Some(callbacks) => {
                    if formats.0.iter().any(|(format, _)| format != &TEXT) {
                        return Err(host.com_call_fault(
                            "dispatch_invoke",
                            ComFault {
                                description: Some(
                                    "DataObject:PutInClipboard the host clipboard supports only text format."
                                        .into(),
                                ),
                                ..ComFault::number(INVALID_FORMAT)
                            },
                        ));
                    }
                    if let Some(text) = formats.get(&TEXT) {
                        callbacks.on_set_clipboard_text(&String::from_utf16_lossy(text));
                    }
                }
                None => *host.clipboard.borrow_mut() = formats.clone(),
            }
            Variant::empty()
        }
        "getfromclipboard" if args.is_empty() => {
            authorize_host_operation(Capability::Clipboard, "data_object_get_clipboard", "")?;
            match host.callbacks.as_ref().filter(|host| host.has_clipboard()) {
                Some(host) => {
                    formats.0.clear();
                    if let Some(text) = host.on_clipboard_text() {
                        formats.set(TEXT, text.encode_utf16().collect());
                    }
                }
                None => *formats = host.clipboard.borrow().clone(),
            }
            Variant::empty()
        }
        "startdrag" => {
            return Err(host.unsupported(CapabilityId::UiInteraction, "data_object_start_drag"));
        }
        _ => return Err(fault(host, 438)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::callbacks::HostCallbacks;
    use crate::model::{HalProfileId, HostPolicy};
    use calcvba_com::DynamicValue;
    use std::sync::{Arc, Mutex};

    struct Desktop(Mutex<String>);

    impl HostCallbacks for Desktop {
        fn has_clipboard(&self) -> bool {
            true
        }
        fn on_clipboard_text(&self) -> Option<String> {
            Some(self.0.lock().unwrap().clone())
        }
        fn on_set_clipboard_text(&self, text: &str) {
            *self.0.lock().unwrap() = text.into();
        }
        fn on_msg_box(&self, _prompt: &str, _style: i32) -> i32 {
            1
        }
        fn on_input_box(&self, _prompt: &str, default: &str) -> String {
            default.into()
        }
        fn on_status_bar(&self, _text: &str) {}
        fn on_debug_print(&self, _text: &str) {}
    }

    #[test]
    fn the_host_s_clipboard_holds_the_text() {
        let desktop = Arc::new(Desktop(Mutex::new("theirs".into())));
        let host = StandardHostServices::new(HalProfileId::Linux, HostPolicy::native())
            .with_callbacks(desktop.clone());
        let mut formats = Formats::default();
        let mut call = |member: &str, text: Option<&str>| {
            let args: Vec<_> = text
                .map(|text| DynamicCallArg {
                    name: None,
                    value: Some(DynamicValue::from_variant(Variant::from_string(text))),
                    by_ref: None,
                })
                .into_iter()
                .collect();
            super::call(&host, &mut formats, member, &args).unwrap()
        };
        call("getfromclipboard", None);
        let given = call("gettext", None);
        assert_eq!(given.as_bstr().unwrap().as_str(), "theirs");
        call("settext", Some("ours"));
        call("putinclipboard", None);
        assert_eq!(*desktop.0.lock().unwrap(), "ours");
    }

    #[test]
    fn text_clipboard_refuses_custom_formats_before_any_write() {
        let desktop = Arc::new(Desktop(Mutex::new("theirs".into())));
        let host = StandardHostServices::new(HalProfileId::Linux, HostPolicy::native())
            .with_callbacks(desktop.clone());
        let mut formats = Formats::default();
        let argument = |text| DynamicCallArg {
            name: None,
            value: Some(Variant::from_string(text).into()),
            by_ref: None,
        };
        let expected = 0x8004_0064_u32 as i32;
        super::call(
            &host,
            &mut formats,
            "settext",
            &[argument("custom data"), argument("LaneFormat")],
        )
        .unwrap();
        let refused = super::call(&host, &mut formats, "putinclipboard", &[]).unwrap_err();
        assert_eq!(refused.host_error_code, Some(expected));
        assert_eq!(*desktop.0.lock().unwrap(), "theirs");

        super::call(&host, &mut formats, "settext", &[argument("ours")]).unwrap();
        let refused = super::call(&host, &mut formats, "putinclipboard", &[]).unwrap_err();
        assert_eq!(refused.host_error_code, Some(expected));
        assert_eq!(*desktop.0.lock().unwrap(), "theirs");
    }
}
