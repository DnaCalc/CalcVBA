mod ado_stream;
mod data_object;
mod dotnet;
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
    ObjectRef, ObjectRefExt, RuntimeCallResult, VarType, Variant, safe_array::SafeArray,
    variant_to_vba_string,
};
use std::cell::RefCell;
use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use super::StandardHostServices;
use crate::{
    Capability, HalError, HalResult, capability::authorize_host_operation, model::CapabilityId,
};
use ado_stream::AdoStream;
pub(super) use data_object::Formats as Clipboard;
use dotnet::DotNet;
use text_stream::TextStream;
use xml::XmlObject;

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
    /// The process's environment variables, as WshShell's `Environment` gives them.
    WshEnvironment,
    WshNetwork,
    /// A Scriptlet.TypeLib, by the GUID text it made.
    ScriptletTypeLib(Vec<u16>),
    /// A DOMDocument, or a node, list or parse error of one.
    Xml(XmlObject),
    DotNet(DotNet),
    /// MSForms's DataObject.
    DataObject(RefCell<data_object::Formats>),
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
            Self::WshEnvironment => "IWshEnvironment",
            Self::WshNetwork => "IWshNetwork2",
            Self::ScriptletTypeLib(_) => "IGenScriptletTLib",
            Self::Xml(object) => object.name(),
            Self::DotNet(object) => object.name(),
            Self::DataObject(_) => "IDataAutoWrapper",
        }
    }

    /// Whether `member` is a property without parameters that gives a collection.
    fn gives_collection(&self, member: &str) -> bool {
        match self {
            Self::FileSystem => member == "drives",
            Self::Entry { folder: true, .. } => matches!(member, "files" | "subfolders"),
            Self::Xml(object) => object.gives_collection(member),
            _ => false,
        }
    }

    /// The member `object` alone stands for, in the class's type library.
    fn default_member(&self) -> Option<&'static str> {
        Some(match self {
            Self::Entry { .. } | Self::Drive(_) => "path",
            Self::Entries { .. } | Self::Drives | Self::WshEnvironment => "item",
            Self::Xml(object) => return object.default_member(),
            Self::DotNet(object) => object.default_member(),
            _ => return None,
        })
    }

    pub(super) fn create(host: &StandardHostServices, prog_id: &str) -> HalResult<Option<Variant>> {
        use calcvba_com::platform::portable::BuiltinProgId;
        let object = match BuiltinProgId::resolve(prog_id) {
            Some(BuiltinProgId::FileSystemObject) if host.file_storage_enabled() => {
                Self::FileSystem
            }
            Some(BuiltinProgId::AdoStream) if host.file_storage_enabled() => {
                Self::AdoStream(RefCell::default())
            }
            Some(BuiltinProgId::WshShell) if host.policy.windows_faithful => Self::WshShell,
            Some(BuiltinProgId::WshNetwork) if host.policy.windows_faithful => Self::WshNetwork,
            Some(BuiltinProgId::ScriptletTypeLib) if host.policy.windows_faithful => {
                Self::ScriptletTypeLib(wsh_shell::guid_text())
            }
            Some(BuiltinProgId::XmlDocument) => Self::Xml(XmlObject::document(false)),
            Some(BuiltinProgId::XmlDocument60) => Self::Xml(XmlObject::document(true)),
            Some(BuiltinProgId::DotNet(class)) => Self::DotNet(DotNet::new(host, class)?),
            Some(BuiltinProgId::DataObject) => Self::DataObject(RefCell::default()),
            _ => return Ok(None),
        };
        object.retain(host).map(Some)
    }

    fn retain(self, host: &StandardHostServices) -> HalResult<Variant> {
        let identity = match &self {
            Self::Xml(object) => object.identity(host)?,
            _ => None,
        };
        let identity = match identity {
            Some(identity) => identity,
            None => host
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
        if let Self::DotNet(dotnet) = &*object {
            let put = is_put(request.call_kind_hint);
            return dotnet
                .call(host, &request.object, &member, put, &request.args)
                .map(|value| Some(RuntimeCallResult::value(value)));
        }
        let value = match object.with_default_members(host, &request.args)? {
            Some(args) => object.call(host, &member, request.call_kind_hint, &args)?,
            None => object.call(host, &member, request.call_kind_hint, &request.args)?,
        };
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
            Some(Self::Xml(object)) => object.items(host),
            Some(Self::DotNet(object)) => object.items(host),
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
        let put = is_put(kind);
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
            Self::FileSystem if member == "getstandardstream" && !put => {
                TextStream::standard(host, args)
            }
            Self::Drive(letter) if !put => drive::property(host, *letter, member, args),
            Self::Drives if !put => drive::collection(host, member, args),
            Self::TextStream(stream) if !put => stream.borrow_mut().call(host, member, args),
            Self::AdoStream(stream) => stream.borrow_mut().call(host, member, put, args),
            Self::WshShell => wsh_shell::call(host, member, put, args),
            Self::WshEnvironment => wsh_shell::process_environment(host, member, put, args),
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
                authorize_host_operation(Capability::FsRead, "fso_exists", &path.as_str())?;
                let found = host
                    .map_path(
                        &path.as_str(),
                        CapabilityId::FileSystemIo,
                        "file_exists",
                        false,
                    )
                    .ok()
                    .is_some_and(|path| {
                        if file {
                            host.files.is_file(&path)
                        } else {
                            host.files.is_dir(&path)
                        }
                    });
                Ok(Variant::from_bool(found))
            }
            Self::Xml(object) => object.call(host, member, put, args),
            Self::DataObject(formats) if !put => {
                data_object::call(host, &mut formats.borrow_mut(), member, args)
            }
            _ => Err(fault(host, 438)),
        }
    }
}

fn is_put(kind: Option<DynamicCallKind>) -> bool {
    use DynamicCallKind::{PropertyLet, PropertySet};
    matches!(kind, Some(PropertyLet | PropertySet))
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

/// The bytes of a Byte array.
fn byte_array(value: &Variant) -> Option<Vec<u8>> {
    let (bounds, length) = value.safearray_bounds_len()?;
    if bounds.len() != 1 || value.array_element_vartype() != Some(VarType::Byte as u16) {
        return None;
    }
    (0..length)
        .map(|index| {
            value
                .safearray_element(index)
                .and_then(Result::ok)
                .and_then(|byte| byte.as_u8())
        })
        .collect()
}

/// Bytes as a Byte array.
fn byte_variant(host: &StandardHostServices, bytes: &[u8]) -> HalResult<Variant> {
    let items = bytes.iter().copied().map(Variant::from_u8).collect();
    SafeArray::from_typed_variants(VarType::Byte as u16, items)
        .map(Variant::from_safearray)
        .map_err(|_| fault(host, 7))
}

fn com_file_path(
    host: &StandardHostServices,
    path: Option<&Variant>,
    operation: &'static str,
    write: bool,
) -> HalResult<PathBuf> {
    let capability = CapabilityId::FileSystemIo;
    if !host.file_storage_enabled() || !host.supports(capability) {
        return Err(host.unsupported(capability, operation));
    }
    if write && !host.policy.allow_filesystem_mutation {
        return Err(host.denied(capability, operation));
    }
    let path = path.ok_or_else(|| fault(host, 449))?;
    let path = variant_to_vba_string(path).map_err(|_| fault(host, 13))?;
    let path = path.as_str();
    let reach = if write {
        Capability::FsWrite
    } else {
        Capability::FsRead
    };
    authorize_host_operation(reach, operation, &path)?;
    host.map_path(&path, capability, operation, write)
}

fn com_file_error(
    host: &StandardHostServices,
    operation: &'static str,
    path: &Path,
    error: io::Error,
) -> HalError {
    let code = match error.kind() {
        io::ErrorKind::NotFound
            if path.parent().is_some_and(|parent| {
                !parent.as_os_str().is_empty() && !host.files.is_dir(parent)
            }) =>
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
