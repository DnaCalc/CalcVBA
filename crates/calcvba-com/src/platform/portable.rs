//! Portable COM projection: universal host object registration API.
//!
//! Available on every platform (AP-5). On Windows, host-registered objects
//! coexist with real COM objects (portable registry is checked first).
//! On Linux/macOS, it's the only COM-like mechanism. On WASM, the JS host
//! registers objects into it.

use calcvba_runtime::Variant;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// ProgIDs with a built-in portable implementation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BuiltinProgId {
    Dictionary,
    RegExp,
    FileSystemObject,
    AdoStream,
    WshShell,
    WshNetwork,
    ScriptletTypeLib,
    /// MSXML 3.0's DOMDocument.
    XmlDocument,
    XmlDocument60,
    DotNet(DotNetClass),
    /// MSForms's DataObject.
    DataObject,
}

/// The class moniker of MSForms's DataObject, which has no ProgID.
pub const DATA_OBJECT_MONIKER: &str = "new:{1c3b4210-f441-11ce-b9ea-00aa006b1a69}";

/// The .NET Framework classes with a portable implementation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DotNetClass {
    ArrayList,
    StringBuilder,
    AsciiEncoding,
    UnicodeEncoding,
    Utf8Encoding,
    Md5CryptoServiceProvider,
    Sha1CryptoServiceProvider,
    Sha1Managed,
    Sha256Managed,
    Sha384Managed,
    Sha512Managed,
    HmacMd5,
    HmacSha1,
    HmacSha256,
    HmacSha384,
    HmacSha512,
}

impl DotNetClass {
    const ALL: [Self; 16] = [
        Self::ArrayList,
        Self::StringBuilder,
        Self::AsciiEncoding,
        Self::UnicodeEncoding,
        Self::Utf8Encoding,
        Self::Md5CryptoServiceProvider,
        Self::Sha1CryptoServiceProvider,
        Self::Sha1Managed,
        Self::Sha256Managed,
        Self::Sha384Managed,
        Self::Sha512Managed,
        Self::HmacMd5,
        Self::HmacSha1,
        Self::HmacSha256,
        Self::HmacSha384,
        Self::HmacSha512,
    ];

    /// The class's full name, which is its ProgID.
    pub fn full_name(self) -> &'static str {
        match self {
            Self::ArrayList => "System.Collections.ArrayList",
            Self::StringBuilder => "System.Text.StringBuilder",
            Self::AsciiEncoding => "System.Text.ASCIIEncoding",
            Self::UnicodeEncoding => "System.Text.UnicodeEncoding",
            Self::Utf8Encoding => "System.Text.UTF8Encoding",
            Self::Md5CryptoServiceProvider => {
                "System.Security.Cryptography.MD5CryptoServiceProvider"
            }
            Self::Sha1CryptoServiceProvider => {
                "System.Security.Cryptography.SHA1CryptoServiceProvider"
            }
            Self::Sha1Managed => "System.Security.Cryptography.SHA1Managed",
            Self::Sha256Managed => "System.Security.Cryptography.SHA256Managed",
            Self::Sha384Managed => "System.Security.Cryptography.SHA384Managed",
            Self::Sha512Managed => "System.Security.Cryptography.SHA512Managed",
            Self::HmacMd5 => "System.Security.Cryptography.HMACMD5",
            Self::HmacSha1 => "System.Security.Cryptography.HMACSHA1",
            Self::HmacSha256 => "System.Security.Cryptography.HMACSHA256",
            Self::HmacSha384 => "System.Security.Cryptography.HMACSHA384",
            Self::HmacSha512 => "System.Security.Cryptography.HMACSHA512",
        }
    }

    /// The name without its namespace, which TypeName gives.
    pub fn name(self) -> &'static str {
        let full = self.full_name();
        full.rsplit_once('.').map_or(full, |(_, name)| name)
    }
}

impl BuiltinProgId {
    /// The class `name`, a ProgID or a class moniker, creates.
    pub fn resolve(name: &str) -> Option<Self> {
        Some(match name.to_ascii_lowercase().as_str() {
            "scripting.dictionary" => Self::Dictionary,
            "vbscript.regexp" => Self::RegExp,
            "scripting.filesystemobject" => Self::FileSystemObject,
            "adodb.stream" => Self::AdoStream,
            "wscript.shell" | "wscript.shell.1" => Self::WshShell,
            "wscript.network" | "wscript.network.1" => Self::WshNetwork,
            "scriptlet.typelib" => Self::ScriptletTypeLib,
            "msxml2.domdocument"
            | "msxml2.domdocument.3.0"
            | "msxml.domdocument"
            | "microsoft.xmldom" => Self::XmlDocument,
            "msxml2.domdocument.6.0" => Self::XmlDocument60,
            DATA_OBJECT_MONIKER => Self::DataObject,
            name => {
                let class = DotNetClass::ALL
                    .into_iter()
                    .find(|class| class.full_name().eq_ignore_ascii_case(name))?;
                Self::DotNet(class)
            }
        })
    }
}

/// The portable classes by the name TypeName gives them, and the other types of their libraries
/// that each one is.
const CLASS_TYPES: &[(&str, &[&str])] = &[
    ("FileSystemObject", &["IFileSystem", "IFileSystem3"]),
    ("TextStream", &["ITextStream"]),
    ("File", &["IFile"]),
    ("Folder", &["IFolder"]),
    ("Drive", &["IDrive"]),
    ("Files", &["IFileCollection"]),
    ("Folders", &["IFolderCollection"]),
    ("Drives", &["IDriveCollection"]),
    (
        "DOMDocument",
        &[
            "IXMLDOMNode",
            "IXMLDOMDocument",
            "IXMLDOMDocument2",
            "IXMLDOMDocument3",
            "DOMDocument30",
        ],
    ),
    (
        "DOMDocument60",
        &[
            "IXMLDOMNode",
            "IXMLDOMDocument",
            "IXMLDOMDocument2",
            "IXMLDOMDocument3",
        ],
    ),
    ("IXMLDOMElement", &["IXMLDOMNode"]),
    ("IXMLDOMAttribute", &["IXMLDOMNode"]),
    ("IXMLDOMText", &["IXMLDOMNode", "IXMLDOMCharacterData"]),
    (
        "IXMLDOMCDATASection",
        &["IXMLDOMNode", "IXMLDOMCharacterData", "IXMLDOMText"],
    ),
    ("IXMLDOMComment", &["IXMLDOMNode", "IXMLDOMCharacterData"]),
    ("IXMLDOMProcessingInstruction", &["IXMLDOMNode"]),
    ("IXMLDOMDocumentType", &["IXMLDOMNode"]),
    ("IXMLDOMDocumentFragment", &["IXMLDOMNode"]),
    ("IXMLDOMNodeList", &[]),
    ("IXMLDOMSelection", &["IXMLDOMNodeList"]),
    ("IXMLDOMNamedNodeMap", &[]),
    ("IXMLDOMParseError", &[]),
    ("IXMLDOMParseError2", &["IXMLDOMParseError"]),
    ("Stream", &["_Stream"]),
    ("IWshShell3", &["WshShell", "IWshShell", "IWshShell2"]),
    ("IWshNetwork2", &["WshNetwork", "IWshNetwork"]),
    ("IWshEnvironment", &["WshEnvironment"]),
    ("ArrayList", &[]),
    ("StringBuilder", &[]),
    ("ASCIIEncoding", &[]),
    ("UnicodeEncoding", &[]),
    ("UTF8Encoding", &[]),
    ("MD5CryptoServiceProvider", &[]),
    ("SHA1CryptoServiceProvider", &[]),
    ("SHA1Managed", &[]),
    ("SHA256Managed", &[]),
    ("SHA384Managed", &[]),
    ("SHA512Managed", &[]),
    ("HMACMD5", &[]),
    ("HMACSHA1", &[]),
    ("HMACSHA256", &[]),
    ("HMACSHA384", &[]),
    ("HMACSHA512", &[]),
];

/// Whether `type_name`, without its library, is a type of a portable class.
pub fn is_class_type(type_name: &str) -> bool {
    CLASS_TYPES.iter().any(|(class, types)| {
        class.eq_ignore_ascii_case(type_name)
            || types.iter().any(|ty| ty.eq_ignore_ascii_case(type_name))
    })
}

/// Whether an object whose TypeName is `class` is a `type_name`; `None` when `class` is not a
/// portable class.
pub fn class_is_type(class: &str, type_name: &str) -> Option<bool> {
    let (class, types) = CLASS_TYPES
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(class))?;
    Some(
        class.eq_ignore_ascii_case(type_name)
            || types.iter().any(|ty| ty.eq_ignore_ascii_case(type_name)),
    )
}

/// Factory for creating portable dispatch objects.
pub trait PortableObjectFactory: Send + Sync {
    fn create(&self) -> Box<dyn PortableDispatch>;
}

/// A portable dispatch result that should be retained as another COM-like
/// object by the host projection.
pub struct PortableObjectResult {
    pub prog_id: String,
    pub object: Box<dyn PortableDispatch>,
}

impl PortableObjectResult {
    pub fn new(prog_id: impl Into<String>, object: Box<dyn PortableDispatch>) -> Self {
        Self {
            prog_id: prog_id.into(),
            object,
        }
    }
}

/// A typed portable call returns values/writebacks or transfers a child object
/// for the host to retain. No raw/native COM pointer is fabricated.
pub enum PortableTypedCallResult {
    Value(calcvba_runtime::RuntimeCallResult),
    Object(PortableObjectResult),
}

/// Host-registered object with dynamic dispatch and an explicit typed-call option.
///
/// This portable host API carries retained [`Variant`] values.
pub trait PortableDispatch: Send + Sync {
    /// Dynamic calls retain names, omitted values and caller alias slots.
    /// Override this to return ByRef writebacks. The default preserves the
    /// existing value-only dispatch methods and their child-object ownership.
    fn invoke_dynamic(
        &self,
        member: &str,
        kind: Option<crate::DynamicCallKind>,
        args: &[crate::DynamicCallArg],
    ) -> Result<PortableTypedCallResult, String> {
        use crate::DynamicCallKind;
        let values = args
            .iter()
            .map(|arg| {
                arg.value
                    .as_ref()
                    .map(|value| value.variant().clone())
                    .unwrap_or_else(Variant::empty)
            })
            .collect::<Vec<_>>();
        let object = match kind {
            Some(DynamicCallKind::PropertyGet) if values.is_empty() => self.get_object(member),
            Some(DynamicCallKind::Method) | None => self.invoke_object(member, &values),
            _ => None,
        };
        if let Some(object) = object {
            return object.map(PortableTypedCallResult::Object);
        }
        let result = match kind {
            Some(DynamicCallKind::PropertyGet) if values.is_empty() => self.get(member),
            Some(DynamicCallKind::PropertyLet | DynamicCallKind::PropertySet) => self
                .put(
                    member,
                    values.last().cloned().unwrap_or_else(Variant::empty),
                )
                .map(|_| Variant::empty()),
            _ => self.invoke(member, &values),
        };
        result
            .map(calcvba_runtime::RuntimeCallResult::value)
            .map(PortableTypedCallResult::Value)
    }

    /// Explicit compiler-bound host subset. Implementations select their own
    /// fixed member identity/signature; no default name-based retry is allowed.
    /// This is a portable host adapter, not native COM transport evidence.
    fn invoke_early_bound(
        &self,
        _member: &crate::TypeLibMemberMetadata,
        _args: &[crate::DynamicCallArg],
    ) -> Result<PortableTypedCallResult, String> {
        Err("portable object does not implement typed calls".into())
    }

    fn invoke(&self, member: &str, args: &[Variant]) -> Result<Variant, String>;
    fn get(&self, member: &str) -> Result<Variant, String>;
    fn put(&self, member: &str, value: Variant) -> Result<(), String>;
    fn member_names(&self) -> Vec<String>;

    fn invoke_object(
        &self,
        _member: &str,
        _args: &[Variant],
    ) -> Option<Result<PortableObjectResult, String>> {
        None
    }

    fn get_object(&self, _member: &str) -> Option<Result<PortableObjectResult, String>> {
        None
    }

    /// The elements `For Each` visits, or `None` when the object is not a collection.
    fn enumerate(&self) -> Option<Result<Vec<PortableTypedCallResult>, String>> {
        None
    }

    /// Notifies the portable object of the host-assigned handle once registered.
    fn on_registered(&self, _handle: i32) {}
}

/// Registry of host-provided COM-like objects, keyed by ProgID.
#[derive(Default)]
pub struct PortableComProjection {
    registry: Mutex<HashMap<String, Arc<dyn PortableObjectFactory>>>,
    documents: Mutex<HashMap<String, Arc<dyn PortableObjectFactory>>>,
}

impl PortableComProjection {
    pub fn new() -> Self {
        Self {
            registry: Mutex::new(HashMap::new()),
            documents: Mutex::new(HashMap::new()),
        }
    }

    /// Register the host object behind document module `module` (`ThisWorkbook`, `Sheet1`).
    pub fn register_document(&self, module: &str, factory: Arc<dyn PortableObjectFactory>) {
        self.documents
            .lock()
            .expect("portable document lock")
            .insert(module.to_lowercase(), factory);
    }

    pub fn create_document(&self, module: &str) -> Option<Box<dyn PortableDispatch>> {
        self.documents
            .lock()
            .expect("portable document lock")
            .get(&module.to_lowercase())
            .map(|factory| factory.create())
    }

    /// Register an object factory for a ProgID. Any VBA `CreateObject()` call
    /// matching this ProgID will use this factory.
    pub fn register_object(&self, prog_id: &str, factory: Arc<dyn PortableObjectFactory>) {
        let mut reg = self.registry.lock().expect("portable registry lock");
        reg.insert(prog_id.to_string(), factory);
    }

    pub fn unregister_object(&self, prog_id: &str) {
        let mut reg = self.registry.lock().expect("portable registry lock");
        reg.remove(prog_id);
    }

    pub fn has_object(&self, prog_id: &str) -> bool {
        let reg = self.registry.lock().expect("portable registry lock");
        reg.contains_key(prog_id)
    }

    pub fn create_object(&self, prog_id: &str) -> Option<Box<dyn PortableDispatch>> {
        let reg = self.registry.lock().expect("portable registry lock");
        reg.get(prog_id).map(|factory| factory.create())
    }
}

impl std::fmt::Debug for PortableComProjection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let count = self.registry.lock().map(|r| r.len()).unwrap_or(0);
        f.debug_struct("PortableComProjection")
            .field("registered_count", &count)
            .finish()
    }
}

#[derive(Debug, Default)]
pub struct PortableComBridge;
