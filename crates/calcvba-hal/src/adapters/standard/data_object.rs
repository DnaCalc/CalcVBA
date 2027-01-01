//! MSForms's DataObject: text in one or more formats, which the clipboard takes and gives. The
//! host's clipboard holds text alone; the engine's own, for a host with none, every format.
//!
//! The object answers for itself wherever it goes. On Windows it stands in for Microsoft's class,
//! which comes with Office, where that is not installed.
use std::cell::RefCell;
use std::rc::{Rc, Weak};
use std::sync::Arc;

use calcvba_com::platform::portable::BuiltinProgId;
use calcvba_host_api::object::{
    DynamicArgument, DynamicMemberCall, DynamicMemberKind, EarlyMemberCall, HostObject,
    HostObjectServices, IDISPATCH,
};
use calcvba_host_api::{InterfaceId, TypedContext, TypedFault};
use calcvba_runtime::{
    VarType, Variant, coerce::coerce_to, default_error_message, variant_to_vba_string,
};

use super::arguments::ordered;
#[cfg(windows)]
use super::windows_clipboard;
use crate::callbacks::HostCallbacks;
use crate::{Capability, HalError, capability::authorize_host_operation};

/// Whether a name for `CreateObject` or `GetObject` means this class.
pub(super) fn is_class(name: &str) -> bool {
    BuiltinProgId::resolve(name) == Some(BuiltinProgId::DataObject)
}

/// A clipboard format: a number (1 is text) or a name code gives it, in any case.
#[derive(Clone, PartialEq)]
enum Format {
    Number(i32),
    Name(String),
}

const TEXT: Format = Format::Number(1);
/// DV_E_FORMATETC
const INVALID_FORMAT: i32 = 0x8004_0064_u32 as i32;

/// The text held, by format.
#[derive(Clone, Default)]
pub(super) struct Formats(Vec<(Format, Vec<u16>)>);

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

/// The clipboard an object takes from and gives to.
pub(super) enum Clipboard {
    /// The engine's own.
    Own(Rc<RefCell<Formats>>),
    /// The host's.
    Host(Arc<dyn HostCallbacks>),
    #[cfg(windows)]
    System,
}

#[cfg(windows)]
thread_local! {
    /// What this thread last put on the Windows clipboard, which itself gets the text alone, and
    /// the clipboard's sequence number then.
    static LAST_PUT: RefCell<(u32, Formats)> = RefCell::default();
}

impl Clipboard {
    fn put(&self, formats: &Formats) -> Result<(), TypedFault> {
        match self {
            Self::Own(own) => *own.borrow_mut() = formats.clone(),
            Self::Host(host) => {
                if formats.0.iter().any(|(format, _)| format != &TEXT) {
                    return Err(described(
                        INVALID_FORMAT,
                        "DataObject:PutInClipboard the host clipboard supports only text format.",
                    ));
                }
                if let Some(text) = formats.get(&TEXT) {
                    host.on_set_clipboard_text(&String::from_utf16_lossy(text));
                }
            }
            #[cfg(windows)]
            Self::System => {
                windows_clipboard::set_text(formats.get(&TEXT))
                    .ok_or_else(|| not_opened("PutInClipboard"))?;
                LAST_PUT.set((windows_clipboard::sequence(), formats.clone()));
            }
        }
        Ok(())
    }

    fn held(&self) -> Result<Formats, TypedFault> {
        let text = match self {
            Self::Own(own) => return Ok(own.borrow().clone()),
            Self::Host(host) => host
                .on_clipboard_text()
                .map(|text| text.encode_utf16().collect()),
            #[cfg(windows)]
            Self::System => {
                let sequence = windows_clipboard::sequence();
                let last = LAST_PUT.with_borrow(|(put, formats)| {
                    (sequence != 0 && *put == sequence).then(|| formats.clone())
                });
                if let Some(formats) = last {
                    return Ok(formats);
                }
                windows_clipboard::text().ok_or_else(|| not_opened("GetFromClipboard"))?
            }
        };
        let mut formats = Formats::default();
        if let Some(text) = text {
            formats.set(TEXT, text);
        }
        Ok(formats)
    }
}

fn described(number: i32, description: &str) -> TypedFault {
    TypedFault {
        number,
        description: description.into(),
        source: None,
        help_file: None,
        help_context: None,
    }
}

fn fault(number: i32) -> TypedFault {
    described(number, default_error_message(number))
}

#[cfg(windows)]
fn not_opened(member: &str) -> TypedFault {
    const CLIPBRD_E_CANT_OPEN: i32 = 0x8004_01D0_u32 as i32;
    described(
        CLIPBRD_E_CANT_OPEN,
        &format!("DataObject:{member} OpenClipboard Failed"),
    )
}

/// A capability policy's refusal.
fn refused(error: HalError) -> TypedFault {
    let text = error.host_error_info.and_then(|info| info.description);
    let text = text.map_or(error.message, |text| text.to_string_lossy());
    described(error.host_error_code.unwrap_or(5), &text)
}

struct DataObject {
    own: Weak<DataObject>,
    clipboard: Clipboard,
    formats: RefCell<Formats>,
}

/// A new, empty object.
pub(super) fn create(clipboard: Clipboard) -> Variant {
    let object = Rc::new_cyclic(|own| DataObject {
        own: own.clone(),
        clipboard,
        formats: RefCell::default(),
    });
    Variant::from_object_ref(table(object, IDISPATCH).object_ref())
}

fn table(object: Rc<DataObject>, interface: InterfaceId) -> HostObject {
    let identity = Rc::as_ptr(&object).cast::<()>();
    // SAFETY: the object is its own identity, and the table retains it for as long as it lives.
    unsafe {
        HostObject::new_with_services(interface, Vec::new(), object.clone(), identity, object)
    }
}

impl HostObjectServices for DataObject {
    fn has_member(&self, name: &str) -> bool {
        const MEMBERS: [&str; 7] = [
            "Clear",
            "GetFormat",
            "GetFromClipboard",
            "GetText",
            "PutInClipboard",
            "SetText",
            "StartDrag",
        ];
        MEMBERS
            .iter()
            .any(|member| member.eq_ignore_ascii_case(name))
    }
    fn changes_arguments(&self) -> bool {
        false
    }
    /// Code compiled against Microsoft's type library asks for the class's one interface.
    fn resolve_interface(&self, wanted: InterfaceId) -> Result<HostObject, i32> {
        Ok(table(self.own.upgrade().ok_or(91)?, wanted))
    }
    fn type_name(&self) -> Option<String> {
        Some("IDataAutoWrapper".into())
    }
    fn invoke_dynamic(
        &self,
        call: &DynamicMemberCall,
        arguments: &mut [Variant],
        _context: &mut TypedContext,
    ) -> Result<Variant, TypedFault> {
        let name = call.name.as_deref().unwrap_or_default();
        self.call(name, call.kind, &call.arguments, arguments)
    }
    fn invoke_early(
        &self,
        call: &EarlyMemberCall<'_>,
        arguments: &mut [Variant],
        _context: &mut TypedContext,
    ) -> Result<Variant, TypedFault> {
        self.call(call.name, call.kind, call.arguments, arguments)
    }
}

impl DataObject {
    fn call(
        &self,
        member: &str,
        kind: DynamicMemberKind,
        described_as: &[DynamicArgument],
        values: &[Variant],
    ) -> Result<Variant, TypedFault> {
        if matches!(kind, DynamicMemberKind::Let | DynamicMemberKind::Set) {
            return Err(fault(438));
        }
        const LEFT_OUT: i32 = 0x8002_0004_u32 as i32;
        let args = || {
            described_as.iter().zip(values).map(|(argument, value)| {
                let given = value.as_error_code() != Some(LEFT_OUT);
                (argument.name.as_deref(), given.then_some(value))
            })
        };
        let format = |value: Option<&Variant>| match value {
            None => Ok(TEXT),
            Some(value) => match value.as_bstr() {
                Some(name) => Ok(Format::Name(name.as_str().to_lowercase())),
                None => coerce_to(value, VarType::Long)
                    .ok()
                    .and_then(|value| value.as_i32())
                    .map(Format::Number)
                    .ok_or_else(|| fault(13)),
            },
        };
        let mut formats = self.formats.borrow_mut();
        Ok(match member.to_ascii_lowercase().as_str() {
            "settext" => {
                let [text, named] = ordered(args(), ["StoreData", "Format"]).map_err(fault)?;
                let text = text.ok_or_else(|| fault(449))?;
                let text = variant_to_vba_string(text).map_err(|_| fault(13))?;
                formats.set(format(named)?, text.payload_units().to_vec());
                Variant::empty()
            }
            "gettext" => {
                let [named] = ordered(args(), ["Format"]).map_err(fault)?;
                let text = formats.get(&format(named)?).ok_or_else(|| {
                    described(
                        INVALID_FORMAT,
                        "DataObject:GetText Invalid FORMATETC structure\r\n\0",
                    )
                })?;
                Variant::from_utf16_units(text)
            }
            "getformat" => {
                let [named] = ordered(args(), ["Format"]).map_err(fault)?;
                let named = named.ok_or_else(|| fault(449))?;
                Variant::from_bool(formats.get(&format(Some(named))?).is_some())
            }
            "clear" if values.is_empty() => {
                formats.0.clear();
                Variant::empty()
            }
            "putinclipboard" if values.is_empty() => {
                authorize_host_operation(Capability::Clipboard, "data_object_put_clipboard", "")
                    .map_err(refused)?;
                self.clipboard.put(&formats)?;
                Variant::empty()
            }
            "getfromclipboard" if values.is_empty() => {
                authorize_host_operation(Capability::Clipboard, "data_object_get_clipboard", "")
                    .map_err(refused)?;
                *formats = self.clipboard.held()?;
                Variant::empty()
            }
            "startdrag" => {
                return Err(described(5, "DataObject.StartDrag is not available here"));
            }
            _ => return Err(fault(438)),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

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

    fn call(object: &Variant, member: &str, texts: &[&str]) -> Result<Variant, TypedFault> {
        let object = HostObject::from_object_ref(&object.as_object_ref().unwrap()).unwrap();
        let mut values: Vec<_> = texts
            .iter()
            .map(|text| Variant::from_string(*text))
            .collect();
        let call = DynamicMemberCall {
            name: Some(member.into()),
            kind: DynamicMemberKind::Method,
            arguments: (0..texts.len())
                .map(|alias| DynamicArgument {
                    name: None,
                    by_ref: false,
                    alias,
                })
                .collect(),
        };
        let mut context = TypedContext {
            remaining_blocks: u64::MAX,
        };
        object.invoke_dynamic(&call, &mut values, &mut context)
    }

    fn text(object: &Variant) -> String {
        let text = call(object, "GetText", &[]).unwrap();
        text.as_bstr().unwrap().as_str().to_string()
    }

    #[test]
    fn the_host_s_clipboard_holds_the_text() {
        let desktop = Arc::new(Desktop(Mutex::new("theirs".into())));
        let object = create(Clipboard::Host(desktop.clone()));
        call(&object, "GetFromClipboard", &[]).unwrap();
        assert_eq!(text(&object), "theirs");
        call(&object, "SetText", &["ours"]).unwrap();
        call(&object, "PutInClipboard", &[]).unwrap();
        assert_eq!(*desktop.0.lock().unwrap(), "ours");
    }

    #[test]
    fn text_clipboard_refuses_custom_formats_before_any_write() {
        let desktop = Arc::new(Desktop(Mutex::new("theirs".into())));
        let object = create(Clipboard::Host(desktop.clone()));
        for stored in [&["custom data", "LaneFormat"][..], &["ours"]] {
            call(&object, "SetText", stored).unwrap();
            let refused = call(&object, "PutInClipboard", &[]).unwrap_err();
            assert_eq!(refused.number, INVALID_FORMAT);
            assert_eq!(*desktop.0.lock().unwrap(), "theirs");
        }
    }

    /// One test, because the clipboard is the whole machine's.
    #[cfg(windows)]
    #[test]
    fn the_windows_clipboard_holds_the_text() {
        let ours = create(Clipboard::System);
        call(&ours, "SetText", &["caf\u{e9} \u{1f600}\r\nb"]).unwrap();
        call(&ours, "SetText", &["custom", "Mine"]).unwrap();
        call(&ours, "PutInClipboard", &[]).unwrap();
        let other = create(Clipboard::System);
        call(&other, "GetFromClipboard", &[]).unwrap();
        assert_eq!(text(&other), "caf\u{e9} \u{1f600}\r\nb");
        let custom = call(&other, "GetText", &["mine"]).unwrap();
        assert_eq!(custom.as_bstr().unwrap().as_str(), "custom");

        // Another program's text takes the place of all of it.
        let theirs: Vec<u16> = "theirs".encode_utf16().collect();
        windows_clipboard::set_text(Some(&theirs)).unwrap();
        call(&other, "GetFromClipboard", &[]).unwrap();
        assert_eq!(text(&other), "theirs");
        assert!(call(&other, "GetText", &["mine"]).is_err());

        windows_clipboard::set_text(None).unwrap();
        call(&other, "GetFromClipboard", &[]).unwrap();
        assert_eq!(
            call(&other, "GetText", &[]).unwrap_err().number,
            INVALID_FORMAT
        );
    }
}
