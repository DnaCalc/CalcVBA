//! The documented Automation properties of the standard OLE font and picture objects.
//! <https://learn.microsoft.com/windows/win32/api/ocidl/nn-ocidl-ifontdisp>
//! <https://learn.microsoft.com/windows/win32/api/ocidl/nn-ocidl-ipicturedisp>

use crate::typelib::{
    ComDefaultValue, ComInterfaceIid, SourceTypeKind, TypeLibConstantMetadata,
    TypeLibMemberInvokeKind, TypeLibMemberMetadata, TypeLibMetadataBlob, TypeLibParamType,
};
use TypeLibParamType::{Boolean, Currency, Integer, Long, String as Bstr};

const FONT_IID: ComInterfaceIid = ComInterfaceIid {
    data1: 0xbef6e003,
    data2: 0xa874,
    data3: 0x101a,
    data4: [0x8b, 0xba, 0x00, 0xaa, 0x00, 0x30, 0x0c, 0xab],
};
const PICTURE_IID: ComInterfaceIid = ComInterfaceIid {
    data1: 0x7bf80981,
    data2: 0xbf32,
    data3: 0x101a,
    data4: [0x8b, 0xbb, 0x00, 0xaa, 0x00, 0x30, 0x0c, 0xab],
};

const FONT_PROPERTIES: &[(&str, i32, TypeLibParamType, bool)] = &[
    ("Name", 0, Bstr, true),
    ("Size", 2, Currency, true),
    ("Bold", 3, Boolean, true),
    ("Italic", 4, Boolean, true),
    ("Underline", 5, Boolean, true),
    ("Strikethrough", 6, Boolean, true),
    ("Weight", 7, Integer, true),
    ("Charset", 8, Integer, true),
];
const PICTURE_PROPERTIES: &[(&str, i32, TypeLibParamType, bool)] = &[
    ("Handle", 0, Long, false),
    ("hPal", 2, Long, true),
    ("Type", 3, Integer, false),
    ("Width", 4, Long, false),
    ("Height", 5, Long, false),
];

pub(super) fn populate_dispatch_metadata(blob: &mut TypeLibMetadataBlob) {
    let Some(name) = blob.identity.requested_coclass.as_deref() else {
        blob.coclass_names = vec!["StdFont".into(), "StdPicture".into()];
        let mut constants = Vec::new();
        for (owner, members) in [
            (
                "OLE_TRISTATE",
                [("Unchecked", 0), ("Checked", 1), ("Gray", 2)].as_slice(),
            ),
            (
                "LoadPictureConstants",
                [
                    ("Default", 0),
                    ("Monochrome", 1),
                    ("VgaColor", 2),
                    ("Color", 4),
                ]
                .as_slice(),
            ),
        ] {
            blob.enum_type_names.push(owner.into());
            constants.extend(
                members
                    .iter()
                    .map(|&(name, value)| TypeLibConstantMetadata {
                        owner: owner.into(),
                        name: name.into(),
                        value: ComDefaultValue::Int(value),
                    }),
            );
        }
        blob.constants = constants.into();
        return;
    };
    let (iid, properties) = match name.to_ascii_lowercase().as_str() {
        "stdfont" | "ifontdisp" => (FONT_IID, FONT_PROPERTIES),
        "stdpicture" | "ipicturedisp" => (PICTURE_IID, PICTURE_PROPERTIES),
        _ => return,
    };
    for &(name, token, ty, writable) in properties {
        blob.member_name_to_token.push((name.into(), token));
        blob.members.push(property(iid, name, token, ty, false));
        if writable {
            blob.members.push(property(iid, name, token, ty, true));
        }
    }
}

fn property(
    iid: ComInterfaceIid,
    name: &str,
    token: i32,
    ty: TypeLibParamType,
    setter: bool,
) -> TypeLibMemberMetadata {
    TypeLibMemberMetadata {
        name: name.into(),
        token,
        vtable_slot: None,
        requires_argument: setter,
        invoke_kind: if setter {
            TypeLibMemberInvokeKind::PropertyPut
        } else {
            TypeLibMemberInvokeKind::PropertyGet
        },
        parameter_names: Vec::new(),
        parameter_optional: setter.then_some(false).into_iter().collect(),
        parameter_optional_defaults: Vec::new(),
        is_default_member: token == 0,
        parameter_types: setter.then_some(ty).into_iter().collect(),
        parameter_wire_types: Vec::new(),
        parameter_iids: Vec::new(),
        return_type: (!setter).then_some(ty),
        return_wire_type: None,
        callconv_is_stdcall: false,
        is_dual: false,
        interface_iid: Some(iid),
        source_typekind: Some(SourceTypeKind::Dispatch),
        vtable_slot_bound: None,
    }
}

/// The library as an object browser shows it (`library_names`).
pub(super) fn names(
    identity: &crate::typelib::TypeLibResolvedIdentity,
) -> crate::library_names::LibraryNames {
    use crate::library_names::{
        Accessor, Declared, Form, LibraryNames, LibraryType, LibraryTypeKind, members,
    };
    let library = super::embedded_metadata(&crate::typelib::TypeLibResolvedIdentity {
        requested_coclass: None,
        ..identity.clone()
    });
    let class = |name: &str, properties: &[(&str, i32, TypeLibParamType, bool)]| {
        let declared = properties
            .iter()
            .flat_map(|&(name, token, ty, writable)| {
                [Some(Accessor::Get), writable.then_some(Accessor::Let)]
                    .into_iter()
                    .flatten()
                    .map(move |accessor| Declared {
                        name: name.into(),
                        form: Form::Accessor(accessor),
                        params: Vec::new(),
                        returns: Some(
                            match ty {
                                Bstr => "String",
                                Currency => "Currency",
                                Boolean => "Boolean",
                                Integer => "Integer",
                                _ => "Long",
                            }
                            .into(),
                        ),
                        is_default: token == 0,
                        hidden: false,
                        help: None,
                    })
            })
            .collect();
        LibraryType {
            name: name.into(),
            kind: LibraryTypeKind::Class,
            creatable: true,
            hidden: false,
            help: None,
            members: members(declared),
        }
    };
    let mut types = vec![
        class("StdFont", FONT_PROPERTIES),
        class("StdPicture", PICTURE_PROPERTIES),
    ];
    types.extend(library.enum_type_names.iter().map(|name| {
        LibraryType {
            name: name.clone(),
            kind: LibraryTypeKind::Enum,
            creatable: false,
            hidden: false,
            help: None,
            members: super::office::enum_members(
                name,
                library
                    .constants
                    .iter()
                    .filter(|constant| constant.owner == *name)
                    .filter_map(|constant| match constant.value {
                        ComDefaultValue::Int(value) => Some((&*constant.name, value)),
                        _ => None,
                    }),
            ),
        }
    }));
    types.sort_by_cached_key(|ty| ty.name.to_lowercase());
    LibraryNames {
        name: "stdole".into(),
        description: "OLE Automation".into(),
        guid: format!("{{{}}}", super::STDOLE_LIBID),
        major_version: identity.major_version,
        minor_version: identity.minor_version,
        types,
    }
}
