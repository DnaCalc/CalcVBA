//! A host that records every request a project makes of Excel, for comparing the engines.
//!
//! The objects have the members of the Excel type library ([`CatalogTypeLibResolver`]) and no
//! behaviour: a property reads back what was written to it, and any other read or call gives a
//! value made from the object's path and the member's declared type. The same project therefore
//! gets the same answers on both engines, and the list of requests is a result to compare. It
//! says nothing about what Excel would answer.

use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::{Arc, Mutex};

use calcvba_com::{
    DynamicCallArg, DynamicCallKind, PortableComProjection, TypeLibMemberInvokeKind,
    TypeLibMemberMetadata, TypeLibParamType, TypeLibResolveRequest, TypeLibWireType,
    platform::portable::{
        PortableDispatch, PortableObjectFactory, PortableObjectResult, PortableTypedCallResult,
    },
};
use calcvba_runtime::{ObjectRefExt, RuntimeCallResult, VarType, Variant, variant_to_vba_string};
use calcvba_symbol::{CatalogTypeLibResolver, TypeLibResolver};

const EXCEL_LIBID: &str = "{00020813-0000-0000-C000-000000000046}";
/// The class identifier the compiler asks for when a name belongs to Excel's application object.
const EXCEL_GLOBAL_CLSID: &str = "{00020812-0000-0000-C000-000000000046}";
/// What `For Each` visits in a recorded collection.
const ELEMENTS: i32 = 2;
/// Requests kept; a project that makes more is compared on the first ones.
const MAX_CALLS: usize = 20_000;

thread_local! {
    static MEMBERS: RefCell<HashMap<String, Arc<Vec<TypeLibMemberMetadata>>>> =
        RefCell::new(HashMap::new());
    /// Paths of the recorded objects of the run on this thread, by host handle.
    static PATHS: RefCell<HashMap<i32, String>> = RefCell::new(HashMap::new());
    /// Values that run wrote, by `path.member(args)`.
    static WRITTEN: RefCell<HashMap<String, Variant>> = RefCell::new(HashMap::new());
}

/// Release the values written, outside the borrow: an object may end with the last reference.
fn release_written() {
    let written = WRITTEN.with_borrow_mut(std::mem::take);
    drop(written);
}

/// The path of a recorded object, for comparing references to it.
pub(crate) fn object_path(handle: i32) -> Option<String> {
    PATHS.with_borrow(|paths| paths.get(&handle).cloned())
}

fn members(interface: &str) -> Arc<Vec<TypeLibMemberMetadata>> {
    let key = interface.to_ascii_lowercase();
    if let Some(found) = MEMBERS.with_borrow(|cache| cache.get(&key).cloned()) {
        return found;
    }
    let blob = CatalogTypeLibResolver.resolve(&TypeLibResolveRequest {
        reference_name: "Excel".into(),
        requested_coclass: Some(interface.into()),
        importlib_hint: None,
        libid_hint: Some(EXCEL_LIBID.into()),
        major_version_hint: None,
        minor_version_hint: None,
        lcid_hint: None,
    });
    let found = Arc::new(blob.map(|blob| blob.members).unwrap_or_default());
    MEMBERS.with_borrow_mut(|cache| cache.insert(key, found.clone()));
    found
}

/// The recording Excel host of one run.
#[derive(Clone, Default)]
pub struct RecordingHost(Arc<Mutex<Vec<String>>>);

impl RecordingHost {
    /// Serve Excel's application object, and `documents` as (module name, Excel class).
    pub fn install(&self, projection: &PortableComProjection, documents: &[(String, String)]) {
        PATHS.with_borrow_mut(HashMap::clear);
        release_written();
        let application = Arc::new(RecordedFactory {
            host: self.clone(),
            path: "Application".into(),
            interface: "Application".into(),
        });
        for name in [EXCEL_GLOBAL_CLSID, "Excel.Global", "Excel.Application"] {
            projection.register_object(name, application.clone());
        }
        for (module, class) in documents {
            projection.register_document(
                module,
                Arc::new(RecordedFactory {
                    host: self.clone(),
                    path: module.clone(),
                    interface: class.clone(),
                }),
            );
        }
    }

    /// The requests made, in order. The run is over: the values written are released.
    pub fn take_calls(&self) -> Vec<String> {
        release_written();
        std::mem::take(&mut self.0.lock().unwrap())
    }

    pub(crate) fn record(&self, text: String) {
        let mut calls = self.0.lock().unwrap();
        if calls.len() < MAX_CALLS {
            calls.push(text);
        }
    }
}

struct RecordedFactory {
    host: RecordingHost,
    path: String,
    interface: String,
}

impl PortableObjectFactory for RecordedFactory {
    fn create(&self) -> Box<dyn PortableDispatch> {
        Box::new(RecordedObject {
            host: self.host.clone(),
            path: self.path.clone(),
            interface: self.interface.clone(),
        })
    }
}

struct RecordedObject {
    host: RecordingHost,
    path: String,
    interface: String,
}

fn argument_text(value: &Variant) -> String {
    match value.vtype() {
        VarType::Object => match value.as_object_ref() {
            None => "Nothing".into(),
            Some(object) => {
                object_path(object.raw()).unwrap_or_else(|| "a project object".to_owned())
            }
        },
        VarType::String => format!(
            "{:?}",
            variant_to_vba_string(value)
                .map(|text| text.as_str())
                .unwrap_or_default()
        ),
        VarType::ArrayVariant => {
            let length = value
                .safearray_bounds_len()
                .map_or(0, |(_, length)| length)
                .min(64);
            let elements: Vec<_> = (0..length)
                .filter_map(|index| value.safearray_element(index)?.ok())
                .map(|element| argument_text(&element))
                .collect();
            format!("[{}]", elements.join(","))
        }
        kind => format!("{kind:?}:{:?}", crate::canon(value)),
    }
}

fn argument_list(args: &[DynamicCallArg]) -> String {
    let mut texts: Vec<String> = args
        .iter()
        .map(|arg| {
            let value = arg
                .value
                .as_ref()
                .map_or_else(String::new, |value| argument_text(value.variant()));
            match &arg.name {
                Some(name) => format!("{}:={value}", name.to_ascii_lowercase()),
                None => value,
            }
        })
        .collect();
    while texts.last().is_some_and(String::is_empty) {
        texts.pop();
    }
    texts.join(",")
}

fn hash(text: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}

fn value(value: Variant) -> PortableTypedCallResult {
    PortableTypedCallResult::Value(RuntimeCallResult::value(value))
}

impl RecordedObject {
    fn child(&self, path: String, interface: &str) -> PortableTypedCallResult {
        let interface = interface.rsplit('.').next().unwrap_or(interface);
        let interface = interface.trim_start_matches('_');
        PortableTypedCallResult::Object(PortableObjectResult::new(
            format!("Excel.{interface}"),
            Box::new(RecordedObject {
                host: self.host.clone(),
                path,
                interface: interface.to_owned(),
            }),
        ))
    }

    fn answer(&self, path: String, member: &TypeLibMemberMetadata) -> PortableTypedCallResult {
        if let Some(TypeLibWireType::InterfacePointer { name }) = &member.return_wire_type
            && !matches!(name.as_str(), "IDispatch" | "IUnknown")
        {
            return self.child(path, name);
        }
        if member.name.eq_ignore_ascii_case("Count") {
            return value(Variant::from_i32(ELEMENTS));
        }
        let seed = hash(&path);
        value(match member.return_type {
            Some(TypeLibParamType::Object) => {
                // Members typed `Object` hold a sheet or a range in most projects.
                let interface = match member.name.to_ascii_lowercase().as_str() {
                    "selection" | "evaluate" | "_evaluate" => "Range",
                    "parent" if self.interface.eq_ignore_ascii_case("Worksheet") => "Workbook",
                    "parent" if self.interface.eq_ignore_ascii_case("Workbook") => "Application",
                    _ => "Worksheet",
                };
                return self.child(path, interface);
            }
            Some(TypeLibParamType::Boolean) => Variant::from_bool(seed.is_multiple_of(2)),
            Some(TypeLibParamType::Integer) => Variant::from_i16((seed % 7) as i16),
            Some(TypeLibParamType::Long) => Variant::from_i32((seed % 7) as i32),
            Some(TypeLibParamType::Double) => Variant::from_f64((seed % 97) as f64 / 4.0),
            Some(TypeLibParamType::Single) => Variant::from_f32((seed % 97) as f32 / 4.0),
            Some(TypeLibParamType::Date) => Variant::from_date_f64((40_000 + seed % 5_000) as f64),
            Some(TypeLibParamType::String) => {
                Variant::from_string(format!("{}{}", member.name, seed % 10))
            }
            _ => match seed % 4 {
                0 => Variant::empty(),
                1 => Variant::from_string(format!("text{}", seed % 10)),
                2 => Variant::from_f64((seed % 1_000) as f64),
                _ => Variant::from_f64((seed % 97) as f64 / 4.0),
            },
        })
    }

    fn call(
        &self,
        name: &str,
        kind: Option<DynamicCallKind>,
        member: Option<&TypeLibMemberMetadata>,
        args: &[DynamicCallArg],
    ) -> Result<PortableTypedCallResult, String> {
        let put = matches!(
            kind,
            Some(DynamicCallKind::PropertyLet | DynamicCallKind::PropertySet)
        );
        let (keys, written) = match args.split_last() {
            Some((last, rest)) if put => (rest, last.value.as_ref().map(|v| v.variant().clone())),
            _ => (args, None),
        };
        let mut path = format!("{}.{}", self.path, name.to_ascii_lowercase());
        let key_text = argument_list(keys);
        if !key_text.is_empty() {
            path = format!("{path}({key_text})");
        }
        if put {
            let written = written.unwrap_or_else(Variant::empty);
            self.host
                .record(format!("{path} {kind:?} {}", argument_text(&written)));
            let replaced = WRITTEN.with_borrow_mut(|values| values.insert(path, written));
            drop(replaced);
            return Ok(value(Variant::empty()));
        }
        self.host.record(path.clone());
        if let Some(written) = WRITTEN.with_borrow(|values| values.get(&path).cloned()) {
            return Ok(value(written));
        }
        let known;
        let member = match member {
            Some(member) => member,
            None => {
                known = members(&self.interface);
                known
                    .iter()
                    .find(|member| {
                        member.name.eq_ignore_ascii_case(name)
                            && matches!(
                                member.invoke_kind,
                                TypeLibMemberInvokeKind::PropertyGet
                                    | TypeLibMemberInvokeKind::Method
                            )
                    })
                    .ok_or_else(|| format!("{} has no member {name}", self.interface))?
            }
        };
        Ok(self.answer(path, member))
    }
}

impl PortableDispatch for RecordedObject {
    fn on_registered(&self, handle: i32) {
        PATHS.with_borrow_mut(|paths| paths.insert(handle, self.path.clone()));
    }

    fn invoke_dynamic(
        &self,
        member: &str,
        kind: Option<DynamicCallKind>,
        args: &[DynamicCallArg],
    ) -> Result<PortableTypedCallResult, String> {
        self.call(member, kind, None, args)
    }

    fn invoke_early_bound(
        &self,
        member: &TypeLibMemberMetadata,
        args: &[DynamicCallArg],
    ) -> Result<PortableTypedCallResult, String> {
        let kind = match member.invoke_kind {
            TypeLibMemberInvokeKind::PropertyGet => DynamicCallKind::PropertyGet,
            TypeLibMemberInvokeKind::Method => DynamicCallKind::Method,
            TypeLibMemberInvokeKind::PropertyPut => DynamicCallKind::PropertyLet,
            TypeLibMemberInvokeKind::PropertyPutRef => DynamicCallKind::PropertySet,
        };
        self.call(&member.name, Some(kind), Some(member), args)
    }

    fn enumerate(&self) -> Option<Result<Vec<PortableTypedCallResult>, String>> {
        self.host.record(format!("For Each {}", self.path));
        Some(
            (1..=ELEMENTS)
                .map(|index| {
                    let name = if self.interface.eq_ignore_ascii_case("Range") {
                        "cells"
                    } else {
                        "item"
                    };
                    self.call(
                        name,
                        Some(DynamicCallKind::PropertyGet),
                        None,
                        &[DynamicCallArg {
                            value: Some(Variant::from_i32(index).into()),
                            name: None,
                            by_ref: None,
                        }],
                    )
                })
                .collect(),
        )
    }

    fn invoke(&self, member: &str, _args: &[Variant]) -> Result<Variant, String> {
        Err(format!("unexpected untyped call of {member}"))
    }
    fn get(&self, member: &str) -> Result<Variant, String> {
        Err(format!("unexpected untyped read of {member}"))
    }
    fn put(&self, member: &str, _value: Variant) -> Result<(), String> {
        Err(format!("unexpected untyped write of {member}"))
    }
    fn member_names(&self) -> Vec<String> {
        members(&self.interface)
            .iter()
            .map(|member| member.name.clone())
            .collect()
    }
}
