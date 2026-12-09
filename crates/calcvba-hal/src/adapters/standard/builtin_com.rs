mod ado_stream;
mod drive;
mod fso;
mod text_stream;
mod wsh_shell;
mod xml;

use calcvba_com::call::ComFault;
use calcvba_com::{
    DynamicCallArg, DynamicCallKind, DynamicCallRequest, DynamicMemberSelector, DynamicValue,
};
use calcvba_runtime::{
    ObjectRef, ObjectRefExt, RuntimeCallResult, VarType, Variant, coerce::coerce_to,
    variant_to_vba_string,
};
use std::cell::RefCell;
use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use super::StandardHostServices;
use crate::{HalError, HalResult, model::CapabilityId};
use ado_stream::AdoStream;
use text_stream::TextStream;
use xml::{NodeKind, XmlElement};

pub(super) enum BuiltinObject {
    FileSystem,
    Entry {
        folder: bool,
        /// The path as shown; a rename or move changes it.
        path: RefCell<Vec<u16>>,
    },
    /// A folder's `Files` or `SubFolders` collection.
    Entries {
        folders: bool,
        path: Vec<u16>,
    },
    /// A mapped drive, by its letter.
    Drive(char),
    /// The FileSystemObject's `Drives` collection.
    Drives,
    TextStream(RefCell<TextStream>),
    AdoStream(RefCell<AdoStream>),
    WshShell,
    WshNetwork,
    /// A Scriptlet.TypeLib, by the GUID text it made.
    ScriptletTypeLib(Vec<u16>),
    Document(RefCell<Document>),
    /// A DOMDocument's `parseError`: whether the load it describes failed, and whether that
    /// load read a file.
    ParseError {
        failed: bool,
        from_file: bool,
    },
    Element(XmlElement),
    /// A node list, or with `named` an element's attributes: the nodes, and `nextNode`'s
    /// position.
    NodeList {
        items: Vec<Variant>,
        cursor: RefCell<usize>,
        named: bool,
    },
}

pub(super) struct Document {
    asynchronous: bool,
    preserve_white_space: bool,
    /// The document node of what was loaded (an empty document before a load or after a
    /// failed one).
    tree: XmlElement,
    /// The last load failed.
    failed: bool,
    /// The last load read a file (`load`, not `loadXML`).
    from_file: bool,
}

impl BuiltinObject {
    fn name(&self) -> &'static str {
        match self {
            Self::FileSystem => "FileSystemObject",
            Self::Entry { folder: true, .. } => "Folder",
            Self::Entry { folder: false, .. } => "File",
            Self::Entries { folders: false, .. } => "Files",
            Self::Entries { folders: true, .. } => "Folders",
            Self::Drive(_) => "Drive",
            Self::Drives => "Drives",
            Self::TextStream(_) => "TextStream",
            Self::AdoStream(_) => "Stream",
            Self::WshShell => "IWshShell3",
            Self::WshNetwork => "IWshNetwork2",
            Self::ScriptletTypeLib(_) => "IGenScriptletTLib",
            Self::ParseError { .. } => "IXMLDOMParseError",
            Self::Document(_) => "DOMDocument",
            Self::Element(node) => match node.kind {
                NodeKind::Attribute => "IXMLDOMAttribute",
                NodeKind::Text => "IXMLDOMText",
                NodeKind::Comment => "IXMLDOMComment",
                NodeKind::Instruction => "IXMLDOMProcessingInstruction",
                NodeKind::Element => "IXMLDOMElement",
                NodeKind::Document => "DOMDocument",
            },
            Self::NodeList { named: false, .. } => "IXMLDOMNodeList",
            Self::NodeList { named: true, .. } => "IXMLDOMNamedNodeMap",
        }
    }

    /// Whether `member` is a property without parameters that gives a collection.
    fn gives_collection(&self, member: &str) -> bool {
        match self {
            Self::FileSystem => member == "drives",
            Self::Entry { folder: true, .. } => matches!(member, "files" | "subfolders"),
            _ => false,
        }
    }

    /// The member `object` alone stands for, in the class's type library.
    fn default_member(&self) -> Option<&'static str> {
        Some(match self {
            Self::Entry { .. } | Self::Drive(_) => "path",
            Self::Entries { .. } | Self::Drives => "item",
            _ => return None,
        })
    }

    pub(super) fn create(host: &StandardHostServices, prog_id: &str) -> HalResult<Option<Variant>> {
        use calcvba_com::platform::portable::BuiltinProgId;
        let object = match BuiltinProgId::resolve(prog_id) {
            Some(BuiltinProgId::FileSystemObject) if host.native_fs_enabled() => Self::FileSystem,
            Some(BuiltinProgId::AdoStream) if host.native_fs_enabled() => {
                Self::AdoStream(RefCell::default())
            }
            Some(BuiltinProgId::WshShell) if host.policy.windows_faithful => Self::WshShell,
            Some(BuiltinProgId::WshNetwork) if host.policy.windows_faithful => Self::WshNetwork,
            Some(BuiltinProgId::ScriptletTypeLib) => Self::ScriptletTypeLib(wsh_shell::guid_text()),
            Some(BuiltinProgId::XmlDocument) => Self::Document(RefCell::new(Document {
                asynchronous: true,
                preserve_white_space: false,
                failed: false,
                from_file: false,
                tree: XmlElement::empty(),
            })),
            _ => return Ok(None),
        };
        object.retain(host).map(Some)
    }

    fn retain(self, host: &StandardHostServices) -> HalResult<Variant> {
        let identity = match &self {
            Self::Element(node) => node.identity(host)?,
            _ => host
                .borrow_projection(CapabilityId::ComActivationDispatch, "create_object")?
                .allocate_handle(),
        };
        Ok(Variant::from_object_ref(
            ObjectRef::from_compat_identity_with_local_state(identity, Rc::new(self)),
        ))
    }

    pub(super) fn invoke(
        host: &StandardHostServices,
        request: &DynamicCallRequest,
    ) -> HalResult<Option<RuntimeCallResult>> {
        let Some(object) = request.object.local_state::<Self>() else {
            return Ok(None);
        };
        let member = match &request.member {
            DynamicMemberSelector::Name(name) | DynamicMemberSelector::TokenNamed { name, .. } => {
                name.to_ascii_lowercase()
            }
            DynamicMemberSelector::DefaultMember => object
                .default_member()
                .ok_or_else(|| fault(host, 438))?
                .to_owned(),
            DynamicMemberSelector::Token(_) => return Err(fault(host, 438)),
        };
        // `folder.Files("a.txt")`: arguments to a property that takes none go to the default
        // member of the collection it gives (Excel, portable-host-shm1 fso2 and fso5).
        if !request.args.is_empty() && object.gives_collection(&member) {
            let collection = object.call(host, &member, request.call_kind_hint, &[])?;
            let collection = collection.as_object_ref().ok_or_else(|| fault(host, 91))?;
            return Self::invoke(
                host,
                &DynamicCallRequest {
                    object: collection,
                    member: DynamicMemberSelector::DefaultMember,
                    args: request.args.clone(),
                    call_kind_hint: request.call_kind_hint,
                },
            );
        }
        let value = match object.with_default_members(host, &request.args)? {
            Some(args) => object.call(host, &member, request.call_kind_hint, &args)?,
            None => object.call(host, &member, request.call_kind_hint, &request.args)?,
        };
        if let Self::Document(document) = &*object {
            let identity = request.object.compat_identity();
            document
                .borrow()
                .tree
                .link_document(identity, Rc::downgrade(&object));
        }
        Ok(Some(RuntimeCallResult::value(value)))
    }

    /// `args` with each File, Folder or Drive in them read as its path, or `None` when there is
    /// none: `fso.CopyFile aFile, ...` passes the object where the Scripting classes take a
    /// string, and Automation reads its default member there.
    fn with_default_members(
        &self,
        host: &StandardHostServices,
        args: &[DynamicCallArg],
    ) -> HalResult<Option<Vec<DynamicCallArg>>> {
        if !matches!(
            self,
            Self::FileSystem
                | Self::Entry { .. }
                | Self::Entries { .. }
                | Self::Drive(_)
                | Self::Drives
                | Self::TextStream(_)
        ) {
            return Ok(None);
        }
        let path_object = |arg: &DynamicCallArg| {
            let object = arg.value.as_ref()?.variant().as_object_ref()?;
            object
                .local_state::<Self>()
                .filter(|state| state.default_member() == Some("path"))
        };
        if !args.iter().any(|arg| path_object(arg).is_some()) {
            return Ok(None);
        }
        args.iter()
            .map(|arg| {
                let mut arg = arg.clone();
                if let Some(object) = path_object(&arg) {
                    let get = Some(DynamicCallKind::PropertyGet);
                    let path = object.call(host, "path", get, &[])?;
                    arg.value = Some(DynamicValue::from_variant(path));
                }
                Ok(arg)
            })
            .collect::<HalResult<Vec<_>>>()
            .map(Some)
    }

    /// The items `For Each` visits in a built-in collection, or `None` for another object.
    pub(super) fn enumerate(
        host: &StandardHostServices,
        object: &ObjectRef,
    ) -> HalResult<Option<Vec<Variant>>> {
        match object.local_state::<Self>().as_deref() {
            Some(Self::Entries { folders, path }) => fso::entries(host, *folders, path).map(Some),
            Some(Self::Drives) => drive::items(host).map(Some),
            Some(Self::NodeList { items, .. }) => Ok(Some(items.clone())),
            _ => Ok(None),
        }
    }

    pub(super) fn type_name(object: &ObjectRef) -> Option<&'static str> {
        object.local_state::<Self>().map(|state| state.name())
    }

    fn call(
        &self,
        host: &StandardHostServices,
        member: &str,
        kind: Option<DynamicCallKind>,
        args: &[DynamicCallArg],
    ) -> HalResult<Variant> {
        use DynamicCallKind::{PropertyLet, PropertySet};
        let put = matches!(kind, Some(PropertyLet | PropertySet));
        if matches!(self, Self::FileSystem) && !put {
            if let Some(value) = fso::path_text(host, member, args)? {
                return Ok(value);
            }
            if let Some(value) = fso::file_operation(host, member, args)? {
                return Ok(value);
            }
            if let Some(value) = fso::entry(host, member, args)? {
                return Ok(value);
            }
            if let Some(value) = drive::call(host, member, args)? {
                return Ok(value);
            }
        }
        if let Self::Entry { folder, path } = self {
            if put && member == "name" {
                return fso::rename_entry(host, *folder, path, args);
            }
            if put && member == "attributes" {
                return fso::set_entry_attributes(host, &path.borrow(), args);
            }
            if !put && let Some(value) = fso::entry_method(host, *folder, path, member, args)? {
                return Ok(value);
            }
            let shown = path.borrow().clone();
            if !put && let Some(value) = fso::entry_property(host, *folder, &shown, member, args)? {
                return Ok(value);
            }
        }
        if let Self::Entries {
            folders: true,
            path,
        } = self
            && !put
            && member == "add"
        {
            return fso::add_folder(host, path, args);
        }
        if let Self::Entries { folders, path } = self
            && !put
            && member == "item"
        {
            return fso::entry_named(host, *folders, path, args);
        }
        if let Self::Entries { folders, path } = self
            && !put
            && member == "count"
            && args.is_empty()
        {
            let count = fso::entries(host, *folders, path)?.len();
            return Ok(Variant::from_i32(
                i32::try_from(count).map_err(|_| fault(host, 6))?,
            ));
        }
        match self {
            Self::FileSystem if member == "createtextfile" && !put => {
                TextStream::create(host, args)
            }
            Self::FileSystem if member == "opentextfile" && !put => TextStream::open(host, args),
            Self::Drive(letter) if !put => drive::property(host, *letter, member, args),
            Self::Drives if !put => drive::collection(host, member, args),
            Self::TextStream(stream) if !put => stream.borrow_mut().call(host, member, args),
            Self::AdoStream(stream) => stream.borrow_mut().call(host, member, put, args),
            Self::WshShell => wsh_shell::call(host, member, put, args),
            Self::WshNetwork => wsh_shell::network(host, member, put, args),
            Self::ScriptletTypeLib(guid) if !put && member == "guid" && args.is_empty() => {
                Ok(Variant::from_utf16_units(guid))
            }
            Self::FileSystem if !put && matches!(member, "getfilename" | "getextensionname") => {
                let extension = member == "getextensionname";
                let path = variant_to_vba_string(argument(host, args, "path")?)
                    .map_err(|_| fault(host, 13))?;
                let name = windows_file_name(path.payload_units());
                let result = if extension {
                    name.iter()
                        .rposition(|&unit| unit == u16::from(b'.'))
                        .map_or(&[][..], |dot| &name[dot + 1..])
                } else {
                    name
                };
                Ok(Variant::from_utf16_units(result))
            }
            Self::FileSystem if !put && matches!(member, "fileexists" | "folderexists") => {
                let file = member == "fileexists";
                let name = if file { "filespec" } else { "folderspec" };
                let value = argument(host, args, name)?;
                let path = variant_to_vba_string(value).map_err(|_| fault(host, 13))?;
                let found = host
                    .map_path(
                        &path.as_str(),
                        CapabilityId::FileSystemIo,
                        "file_exists",
                        false,
                    )
                    .ok()
                    .and_then(|path| std::fs::metadata(path).ok())
                    .is_some_and(|entry| {
                        if file {
                            entry.is_file()
                        } else {
                            entry.is_dir()
                        }
                    });
                Ok(Variant::from_bool(found))
            }
            Self::Document(doc) if member == "async" && kind == Some(PropertyLet) => {
                let value = argument(host, args, "")?;
                let value = coerce_to(value, VarType::Boolean).map_err(|_| fault(host, 13))?;
                doc.borrow_mut().asynchronous = value.as_bool().unwrap_or(false);
                Ok(Variant::empty())
            }
            Self::Document(doc) if member == "async" && !put && args.is_empty() => {
                Ok(Variant::from_bool(doc.borrow().asynchronous))
            }
            Self::Document(doc) if member == "preservewhitespace" && kind == Some(PropertyLet) => {
                let value = argument(host, args, "")?;
                let value = coerce_to(value, VarType::Boolean).map_err(|_| fault(host, 13))?;
                doc.borrow_mut().preserve_white_space = value.as_bool().unwrap_or(false);
                Ok(Variant::empty())
            }
            Self::Document(doc) if member == "preservewhitespace" && !put && args.is_empty() => {
                Ok(Variant::from_bool(doc.borrow().preserve_white_space))
            }
            Self::Document(doc) if matches!(member, "loadxml" | "load") && !put => {
                let text = if member == "load" {
                    xml::read_file(host, argument(host, args, "xmlSource")?)?
                } else {
                    let xml = variant_to_vba_string(argument(host, args, "bstrXML")?)
                        .map_err(|_| fault(host, 13))?;
                    String::from_utf16(xml.payload_units()).ok()
                };
                let mut doc = doc.borrow_mut();
                let tree = match text {
                    Some(text) => match XmlElement::parse(&text, doc.preserve_white_space) {
                        // The parser refuses document type declarations; whether MSXML loads
                        // one depends on the version (ProhibitDTD), which this object does not
                        // know.
                        None if text.contains("<!DOCTYPE") => {
                            return Err(
                                host.unsupported(CapabilityId::ComActivationDispatch, "xml_dtd")
                            );
                        }
                        tree => tree,
                    },
                    None => None,
                };
                let loaded = tree.is_some();
                doc.tree = tree.unwrap_or_else(XmlElement::empty);
                doc.failed = !loaded;
                doc.from_file = member == "load";
                Ok(Variant::from_bool(loaded))
            }
            Self::Document(doc) if member == "parseerror" && !put && args.is_empty() => {
                let doc = doc.borrow();
                Self::ParseError {
                    failed: doc.failed,
                    from_file: doc.from_file,
                }
                .retain(host)
            }
            // After a good load (or none) there is no error. MSXML's codes, reasons and
            // positions for a failed one are not known here yet.
            // `url` names the document that held the error; whether a good file load leaves its
            // own URL there is not known here yet.
            Self::ParseError {
                failed: false,
                from_file,
            } if !put && args.is_empty() => match member {
                "errorcode" | "line" | "linepos" | "filepos" => Ok(Variant::from_i32(0)),
                "reason" | "srctext" => Ok(Variant::from_string("")),
                "url" if !from_file => Ok(Variant::from_string("")),
                "url" => {
                    Err(host.unsupported(CapabilityId::ComActivationDispatch, "xml_parse_error"))
                }
                _ => Err(fault(host, 438)),
            },
            Self::ParseError { failed: true, .. } if !put && args.is_empty() => {
                Err(host.unsupported(CapabilityId::ComActivationDispatch, "xml_parse_error"))
            }
            Self::Document(doc) if member == "documentelement" && !put && args.is_empty() => {
                doc.borrow().tree.document_element(host)
            }
            Self::Document(doc) if !put => {
                let doc = doc.borrow();
                doc.tree
                    .member(host, member, args)?
                    .ok_or_else(|| fault(host, 438))
            }
            Self::Element(node) if !put => node
                .member(host, member, args)?
                .ok_or_else(|| fault(host, 438)),
            Self::NodeList { items, .. } if member == "length" && !put && args.is_empty() => Ok(
                Variant::from_i32(i32::try_from(items.len()).map_err(|_| fault(host, 6))?),
            ),
            // "The first item is zero"; "returns Null if the index is out of range".
            Self::NodeList { items, .. } if member == "item" && !put => {
                let index = text_stream::long_arg(host, Some(argument(host, args, "index")?), 0)?;
                Ok(usize::try_from(index)
                    .ok()
                    .and_then(|index| items.get(index).cloned())
                    .unwrap_or_else(Variant::nothing))
            }
            Self::NodeList { items, cursor, .. }
                if member == "nextnode" && !put && args.is_empty() =>
            {
                let mut cursor = cursor.borrow_mut();
                let next = items.get(*cursor).cloned().unwrap_or_else(Variant::nothing);
                *cursor = (*cursor + 1).min(items.len());
                Ok(next)
            }
            Self::NodeList { cursor, .. } if member == "reset" && !put && args.is_empty() => {
                *cursor.borrow_mut() = 0;
                Ok(Variant::empty())
            }
            // The attribute of that name, or Null.
            Self::NodeList {
                items, named: true, ..
            } if member == "getnameditem" && !put => {
                let name = variant_to_vba_string(argument(host, args, "name")?)
                    .map_err(|_| fault(host, 13))?;
                let name = String::from_utf16_lossy(name.payload_units());
                let found = items.iter().find(|item| {
                    item.as_object_ref()
                        .and_then(|object| object.local_state::<Self>())
                        .is_some_and(
                            |state| matches!(&*state, Self::Element(node) if node.name() == name),
                        )
                });
                Ok(found.cloned().unwrap_or_else(Variant::nothing))
            }
            _ => Err(fault(host, 438)),
        }
    }
}

fn windows_file_name(path: &[u16]) -> &[u16] {
    let path = match path {
        [drive, colon, rest @ ..]
            if u8::try_from(*drive).is_ok_and(|letter| letter.is_ascii_alphabetic())
                && *colon == u16::from(b':') =>
        {
            rest
        }
        _ => path,
    };
    path.rsplit(|&unit| unit == u16::from(b'\\') || unit == u16::from(b'/'))
        .next()
        .unwrap_or_default()
}

fn argument<'a>(
    host: &StandardHostServices,
    args: &'a [DynamicCallArg],
    parameter: &str,
) -> HalResult<&'a Variant> {
    let arg = match args {
        [arg] => arg,
        [] => return Err(fault(host, 449)),
        _ => return Err(fault(host, 450)),
    };
    if arg
        .name
        .as_ref()
        .is_some_and(|name| !name.eq_ignore_ascii_case(parameter))
    {
        return Err(fault(host, 448));
    }
    arg.value
        .as_ref()
        .map(|value| value.variant())
        .ok_or_else(|| fault(host, 449))
}

fn ordered_arguments<'a, const N: usize>(
    host: &StandardHostServices,
    args: &'a [DynamicCallArg],
    parameters: [&str; N],
) -> HalResult<[Option<&'a Variant>; N]> {
    let mut values = [None; N];
    let mut supplied = [false; N];
    let mut next = 0;
    for argument in args {
        let index = if let Some(name) = &argument.name {
            parameters
                .iter()
                .position(|parameter| name.eq_ignore_ascii_case(parameter))
                .ok_or_else(|| fault(host, 448))?
        } else {
            while next < N && supplied[next] {
                next += 1;
            }
            if next == N {
                return Err(fault(host, 450));
            }
            next
        };
        if supplied[index] {
            return Err(fault(host, 450));
        }
        supplied[index] = true;
        values[index] = argument.value.as_ref().map(|value| value.variant());
    }
    Ok(values)
}

fn com_file_path(
    host: &StandardHostServices,
    path: Option<&Variant>,
    operation: &'static str,
    write: bool,
) -> HalResult<PathBuf> {
    let capability = CapabilityId::FileSystemIo;
    if !host.native_fs_enabled() || !host.supports(capability) {
        return Err(host.unsupported(capability, operation));
    }
    if write && !host.policy.allow_filesystem_mutation {
        return Err(host.denied(capability, operation));
    }
    let path = path.ok_or_else(|| fault(host, 449))?;
    let path = variant_to_vba_string(path).map_err(|_| fault(host, 13))?;
    host.map_path(&path.as_str(), capability, operation, write)
}

fn com_file_error(
    host: &StandardHostServices,
    operation: &'static str,
    path: &Path,
    error: io::Error,
) -> HalError {
    let code = match error.kind() {
        io::ErrorKind::NotFound
            if path
                .parent()
                .is_some_and(|parent| !parent.as_os_str().is_empty() && !parent.is_dir()) =>
        {
            76
        }
        io::ErrorKind::NotADirectory => 76,
        io::ErrorKind::NotFound => 53,
        io::ErrorKind::AlreadyExists => 58,
        io::ErrorKind::PermissionDenied => 70,
        _ => 75,
    };
    // The number's VBA description, as Excel's FileSystemObject gives it (ww33 fso1:
    // "File not found", "File already exists"), not the OS's text.
    HalError::adapter_fault(
        host.profile,
        CapabilityId::FileSystemIo,
        operation,
        calcvba_runtime::default_error_message(code),
    )
    .with_host_error_code(code)
}

fn fault(host: &StandardHostServices, number: i32) -> HalError {
    host.com_call_fault("dispatch_invoke", ComFault::number(number))
}
