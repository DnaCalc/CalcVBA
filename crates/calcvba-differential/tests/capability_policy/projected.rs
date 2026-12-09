use super::{fixture_dir, listing, native_profile};
use calcvba_hal::{Capability, CapabilitySet, Decision, PolicyHost, PolicyMode};
use calcvba_host::{Backend, Module, ProcedureKind};
use calcvba_runtime::Variant;
use calcvba_symbol::{manifest as sym, portability::Mode};

use Capability::{Clipboard, Env, FsRead, FsWrite, Network, UiDialog, UiKeys};

#[derive(Clone, Copy)]
enum Access {
    Get,
    Let,
    Method,
    Enumerate,
}

struct Member {
    name: &'static str,
    access: Access,
    args: &'static str,
    reach: Capability,
}

const fn get(name: &'static str, args: &'static str, reach: Capability) -> Member {
    Member {
        name,
        access: Access::Get,
        args,
        reach,
    }
}

const fn put(name: &'static str, value: &'static str, reach: Capability) -> Member {
    Member {
        name,
        access: Access::Let,
        args: value,
        reach,
    }
}

const fn method(name: &'static str, args: &'static str, reach: Capability) -> Member {
    Member {
        name,
        access: Access::Method,
        args,
        reach,
    }
}

const ENUMERATE: Member = Member {
    name: "_NewEnum",
    access: Access::Enumerate,
    args: "",
    reach: FsRead,
};

const FILE_SYSTEM: &[Member] = &[
    method("GetAbsolutePathName", "\"existing.txt\"", FsRead),
    method("GetSpecialFolder", "2", Env),
    method("DriveExists", "\"C:\"", FsRead),
    method("GetDrive", "\"C:\"", FsRead),
    get("Drives", "", FsRead),
    method("FileExists", "\"C:\\existing.txt\"", FsRead),
    method("FolderExists", "\"C:\\folder\"", FsRead),
    method("GetFile", "\"C:\\existing.txt\"", FsRead),
    method("GetFolder", "\"C:\\folder\"", FsRead),
    method("CreateFolder", "\"C:\\newfolder\"", FsWrite),
    method("CreateTextFile", "\"C:\\new.txt\"", FsWrite),
    method("OpenTextFile", "\"C:\\existing.txt\"", FsRead),
    method("OpenTextFile", "\"C:\\existing.txt\", 2", FsWrite),
    method("OpenTextFile", "\"C:\\existing.txt\", 8", FsWrite),
    method("CopyFile", "\"C:\\existing.txt\", \"C:\\new.txt\"", FsWrite),
    method("MoveFile", "\"C:\\existing.txt\", \"C:\\new.txt\"", FsWrite),
    method("DeleteFile", "\"C:\\existing.txt\"", FsWrite),
    method("CopyFolder", "\"C:\\folder\", \"C:\\newfolder\"", FsWrite),
    method("MoveFolder", "\"C:\\folder\", \"C:\\newfolder\"", FsWrite),
    method("DeleteFolder", "\"C:\\folder\"", FsWrite),
];

const FILE_AND_FOLDER: &[Member] = &[
    method("Copy", "\"C:\\copy\"", FsWrite),
    method("Move", "\"C:\\moved\"", FsWrite),
    method("Delete", "", FsWrite),
    put("Name", "\"renamed\"", FsWrite),
    get("Attributes", "", FsRead),
    put("Attributes", "2", FsWrite),
    get("Drive", "", FsRead),
    get("DateCreated", "", FsRead),
    get("DateLastAccessed", "", FsRead),
    get("DateLastModified", "", FsRead),
    get("Size", "", FsRead),
];

const FILE: &[Member] = &[
    method("OpenAsTextStream", "", FsRead),
    method("OpenAsTextStream", "2", FsWrite),
    method("OpenAsTextStream", "8", FsWrite),
];

const FOLDER: &[Member] = &[method("CreateTextFile", "\"new.txt\"", FsWrite)];

const DRIVE: &[Member] = &[
    get("IsReady", "", FsRead),
    get("TotalSize", "", FsRead),
    get("AvailableSpace", "", FsRead),
    get("FreeSpace", "", FsRead),
    get("SerialNumber", "", FsRead),
];

const FILES: &[Member] = &[
    get("Count", "", FsRead),
    get("Item", "\"file.txt\"", FsRead),
    ENUMERATE,
];
const FOLDERS: &[Member] = &[
    get("Count", "", FsRead),
    get("Item", "\"nested\"", FsRead),
    method("Add", "\"newfolder\"", FsWrite),
    ENUMERATE,
];
const DRIVES: &[Member] = &[
    get("Count", "", FsRead),
    get("Item", "\"C:\"", FsRead),
    ENUMERATE,
];

const TEXT_STREAM: &[Member] = &[
    method("Write", "\"x\"", FsWrite),
    method("WriteLine", "\"x\"", FsWrite),
    method("WriteBlankLines", "1", FsWrite),
];

const ADO_STREAM: &[Member] = &[
    method("LoadFromFile", "\"C:\\existing.txt\"", FsRead),
    method("SaveToFile", "\"C:\\new.txt\"", FsWrite),
];
const ADO_NETWORK: &[Member] = &[method("Open", "\"https://127.0.0.1:1/\"", Network)];

const DOM: &[Member] = &[
    method("Load", "\"C:\\doc.xml\"", FsRead),
    method("Load", "\"file:///C:/doc.xml\"", FsRead),
    method("Load", "\"https://127.0.0.1:1/\"", Network),
    method("Save", "\"C:\\new.xml\"", FsWrite),
];

const WSH_SHELL: &[Member] = &[
    method("ExpandEnvironmentStrings", "\"%CALCVBA_TEST_UNSET%\"", Env),
    get("CurrentDirectory", "", FsRead),
    put("CurrentDirectory", "\"C:\\folder\"", FsWrite),
    get("SpecialFolders", "\"Desktop\"", Env),
    method("Popup", "\"Test\"", UiDialog),
    method("AppActivate", "\"CalcVBA missing test window\"", UiKeys),
    method("SendKeys", "\"a\"", UiKeys),
];

const WSH_ENV: &[Member] = &[
    get("Item", "\"CALCVBA_TEST_UNSET\"", Env),
    get("Count", "", Env),
    get("Length", "", Env),
];

const WSH_NETWORK: &[Member] = &[
    get("UserName", "", Env),
    get("UserDomain", "", Env),
    get("ComputerName", "", Env),
];

const DATA_OBJECT: &[Member] = &[
    method("GetFromClipboard", "", Clipboard),
    method("PutInClipboard", "", Clipboard),
];

const FSO: &str = "Set receiver = CreateObject(\"Scripting.FileSystemObject\")";
const FOLDER_RECEIVER: &str =
    "Set receiver = CreateObject(\"Scripting.FileSystemObject\").GetFolder(\"C:\\folder\")";
const FILE_RECEIVER: &str =
    "Set receiver = CreateObject(\"Scripting.FileSystemObject\").GetFile(\"C:\\existing.txt\")";
const WSH_LIBRARY: &str = "IWshRuntimeLibrary";

struct Class {
    library: &'static str,
    name: &'static str,
    fixture: &'static str,
    members: &'static [Member],
}

const CLASSES: &[Class] = &[
    Class {
        library: "Scripting",
        name: "FileSystemObject",
        fixture: FSO,
        members: FILE_SYSTEM,
    },
    Class {
        library: "Scripting",
        name: "File",
        fixture: FILE_RECEIVER,
        members: FILE_AND_FOLDER,
    },
    Class {
        library: "Scripting",
        name: "Folder",
        fixture: FOLDER_RECEIVER,
        members: FILE_AND_FOLDER,
    },
    Class {
        library: "Scripting",
        name: "File",
        fixture: FILE_RECEIVER,
        members: FILE,
    },
    Class {
        library: "Scripting",
        name: "Folder",
        fixture: FOLDER_RECEIVER,
        members: FOLDER,
    },
    Class {
        library: "Scripting",
        name: "Drive",
        fixture: "Set receiver = CreateObject(\"Scripting.FileSystemObject\").GetDrive(\"C:\")",
        members: DRIVE,
    },
    Class {
        library: "Scripting",
        name: "Files",
        fixture: "Set receiver = CreateObject(\"Scripting.FileSystemObject\").GetFolder(\"C:\\folder\").Files",
        members: FILES,
    },
    Class {
        library: "Scripting",
        name: "Folders",
        fixture: "Set receiver = CreateObject(\"Scripting.FileSystemObject\").GetFolder(\"C:\\folder\").SubFolders",
        members: FOLDERS,
    },
    Class {
        library: "Scripting",
        name: "Drives",
        fixture: "Set receiver = CreateObject(\"Scripting.FileSystemObject\").Drives",
        members: DRIVES,
    },
    Class {
        library: "Scripting",
        name: "TextStream",
        fixture: "Set receiver = CreateObject(\"Scripting.FileSystemObject\").CreateTextFile(\"C:\\stream.txt\")",
        members: TEXT_STREAM,
    },
    Class {
        library: "ADODB",
        name: "Stream",
        fixture: "Set receiver = CreateObject(\"ADODB.Stream\")\nreceiver.Open",
        members: ADO_STREAM,
    },
    Class {
        library: "ADODB",
        name: "Stream",
        fixture: "Set receiver = CreateObject(\"ADODB.Stream\")",
        members: ADO_NETWORK,
    },
    Class {
        library: "MSXML2",
        name: "DOMDocument",
        fixture: "Set receiver = CreateObject(\"MSXML2.DOMDocument\")\nreceiver.LoadXML \"<root/>\"",
        members: DOM,
    },
    Class {
        library: "MSXML2",
        name: "DOMDocument60",
        fixture: "Set receiver = CreateObject(\"MSXML2.DOMDocument.6.0\")\nreceiver.LoadXML \"<root/>\"",
        members: DOM,
    },
    Class {
        library: WSH_LIBRARY,
        name: "WshShell",
        fixture: "Set receiver = CreateObject(\"WScript.Shell\")",
        members: WSH_SHELL,
    },
    Class {
        library: WSH_LIBRARY,
        name: "WshEnvironment",
        fixture: "Set receiver = CreateObject(\"WScript.Shell\").Environment(\"Process\")",
        members: WSH_ENV,
    },
    Class {
        library: WSH_LIBRARY,
        name: "WshNetwork",
        fixture: "Set receiver = CreateObject(\"WScript.Network\")",
        members: WSH_NETWORK,
    },
    Class {
        library: "MSForms",
        name: "DataObject",
        fixture: "Set receiver = New MSForms.DataObject\nreceiver.SetText \"test\"",
        members: DATA_OBJECT,
    },
];

fn module(source: String, library: &str, class: &str) -> Module {
    let references = if library.is_empty() {
        vec![]
    } else {
        vec![sym::ProjectReference::TypeLibrary {
            name: library.into(),
            guid: match library {
                "MSXML2" => Some("F5078F18-C551-11D3-89B9-0000F81FE221".into()),
                "MSForms" => Some("0D452EE1-E08F-101A-852E-02608C4D0BB4".into()),
                _ => None,
            },
            version_major: (library == "MSXML2").then_some(if class == "DOMDocument60" {
                6
            } else {
                3
            }),
            version_minor: None,
            lcid: None,
            import_lib: None,
        }]
    };
    let manifest = sym::SymbolProjectManifest {
        project_name: "Probe".into(),
        project_kind: sym::ProjectKind::Library,
        modules: vec![sym::ModuleUnit {
            module_name: "Probe".into(),
            module_kind: sym::ModuleKind::Procedural,
            attributes: sym::ModuleAttributes::named("Probe"),
            source,
        }],
        references,
        reference_projects: vec![],
        conditional_constants: Default::default(),
        conditional_compilation_target: Default::default(),
        codepage: None,
    };
    Module::load_project_with_portability(
        &manifest,
        &calcvba_symbol::CatalogTypeLibResolver,
        Mode::WindowsFaithful,
    )
    .unwrap_or_else(|error| panic!("{library}.{class}: {error:?}"))
}

fn probe(name: &str, receiver: &str, statement: &str) -> String {
    format!(
        "Public Function {name}(ByVal receiver As {receiver}) As String\nDim sink As Variant\nOn Error Resume Next\n{statement}\n{name} = CStr(Err.Number) & \"/\" & Err.Description\nEnd Function\n"
    )
}

impl Member {
    fn direct(&self) -> String {
        match self.access {
            Access::Get => {
                let mut expr = format!("receiver.{}", self.name);
                if !self.args.is_empty() {
                    expr.push_str(&format!("({})", self.args));
                }
                format!("sink = {expr}")
            }
            Access::Let => format!("receiver.{} = {}", self.name, self.args),
            Access::Method => format!("receiver.{} {}", self.name, self.args),
            Access::Enumerate => "For Each sink In receiver\nNext".into(),
        }
    }

    fn call_by_name(&self) -> Option<String> {
        let kind = match self.access {
            Access::Get => "vbGet",
            Access::Let => "vbLet",
            Access::Method => "vbMethod",
            Access::Enumerate => return None,
        };
        let args = if self.args.is_empty() {
            String::new()
        } else {
            format!(", {}", self.args)
        };
        Some(format!(
            "CallByName receiver, \"{}\", {kind}{args}",
            self.name
        ))
    }
}

#[test]
fn projected_members_use_the_same_policy_in_all_dispatch_routes() {
    for class in CLASSES {
        let Class {
            library,
            name,
            fixture,
            members,
        } = class;
        let setup = module(
            format!(
                "Public Function Make() As Object\nDim receiver As Object\n{fixture}\nSet Make = receiver\nEnd Function\n"
            ),
            library,
            name,
        );
        let mut source = String::new();
        let mut expected = Vec::new();
        for (index, member) in members.iter().enumerate() {
            let direct = member.direct();
            if !library.is_empty() {
                let procedure = format!("Early{index}");
                source.push_str(&probe(&procedure, &format!("{library}.{name}"), &direct));
                expected.push((procedure, member));
            }
            let procedure = format!("Late{index}");
            source.push_str(&probe(&procedure, "Object", &direct));
            expected.push((procedure, member));
            if let Some(named) = member.call_by_name() {
                let procedure = format!("Named{index}");
                source.push_str(&probe(&procedure, "Object", &named));
                expected.push((procedure, member));
            }
            if member.name == "Item" {
                let procedure = format!("Default{index}");
                let statement = format!("sink = receiver({})", member.args);
                source.push_str(&probe(&procedure, "Object", &statement));
                expected.push((procedure, member));
            }
        }
        let probes = module(source, library, name);
        for backend in [Backend::Interpreter, Backend::Jit] {
            let dir = fixture_dir("members");
            std::fs::create_dir(dir.path().join("folder")).unwrap();
            std::fs::create_dir(dir.path().join("folder/nested")).unwrap();
            std::fs::write(dir.path().join("folder/file.txt"), "hello").unwrap();
            std::fs::write(dir.path().join("doc.xml"), "<root/>").unwrap();
            let mut adapter =
                calcvba_hal::HostPolicy::native().with_windows_drive_root('C', dir.path());
            adapter.windows_faithful = true;
            let inner = calcvba_hal::adapters::builder::HostBuilder::new()
                .profile(native_profile())
                .policy(adapter)
                .build();
            let setup = setup
                .clone()
                .with_host(inner.clone())
                .into_session(backend)
                .unwrap();
            let make = setup
                .bind("Probe", "Make", ProcedureKind::Function)
                .unwrap();
            let receiver = setup
                .call_bound(&make, &[], 10_000)
                .unwrap_or_else(|error| panic!("{backend:?} {name} fixture: {error:?}"));
            assert!(receiver.as_object_ref().is_some(), "{name}");
            let policy = PolicyHost::with_denied(
                inner,
                PolicyMode::Safe
                    .denied_capabilities()
                    .union(CapabilitySet::of(&[Clipboard, UiDialog])),
            );
            let audit = policy.audit();
            let session = probes
                .clone()
                .with_host(policy.into_host())
                .into_session(backend)
                .unwrap();
            let before = listing(dir.path());
            for (procedure, member) in &expected {
                let label = format!("{backend:?} {name}.{} {procedure}", member.name);
                audit.drain();
                let bound = session
                    .bind("Probe", procedure, ProcedureKind::Function)
                    .unwrap();
                let result = session
                    .call_bound(&bound, std::slice::from_ref(&receiver), 10_000)
                    .unwrap_or_else(|error| panic!("{label}: {error:?}"));
                let error = result.as_bstr().unwrap().as_str();
                let (number, description) = member.reach.safe_error();
                assert_eq!(error, format!("{number}/{description}"), "{label}");
                let records = audit.drain().records;
                assert_eq!(records.len(), 1, "{label}: {records:?}");
                assert_eq!(records[0].capability, member.reach, "{label}");
                assert_eq!(records[0].decision, Decision::Denied, "{label}");
                assert_eq!(records[0].err_number, Some(number), "{label}");
                assert_eq!(listing(dir.path()), before, "{label} changed the fixtures");
            }
        }
    }
}

#[test]
fn new_and_as_new_require_activation_when_the_class_is_unavailable_in_process() {
    let source = r#"
Public Function ExplicitNew() As Long
    Dim shell As IWshRuntimeLibrary.WshShell
    On Error Resume Next
    Set shell = New IWshRuntimeLibrary.WshShell
    ExplicitNew = Err.Number
End Function
Public Function LazyNew() As Long
    Dim shell As New IWshRuntimeLibrary.WshShell
    Dim value As Object
    On Error Resume Next
    Set value = shell
    LazyNew = Err.Number
End Function
"#;
    let probe = module(source.into(), WSH_LIBRARY, "WshShell");
    for backend in [Backend::Interpreter, Backend::Jit] {
        let host = calcvba_hal::adapters::builder::HostBuilder::new()
            .profile(native_profile())
            .policy(calcvba_hal::HostPolicy::native())
            .build();
        let policy = PolicyHost::safe(host);
        let audit = policy.audit();
        let session = probe
            .clone()
            .with_host(policy.into_host())
            .into_session(backend)
            .unwrap();
        for name in ["ExplicitNew", "LazyNew"] {
            let handle = session
                .bind("Probe", name, ProcedureKind::Function)
                .unwrap();
            let result = session.call_bound(&handle, &[], 10_000).unwrap();
            assert_eq!(result.as_i32(), Some(429), "{backend:?}: {name}");
            let records = audit.drain().records;
            assert_eq!(records.len(), 1, "{backend:?}: {name} {records:?}");
            assert_eq!(records[0].capability, Capability::ComActivate);
            assert_eq!(records[0].decision, Decision::Denied);
        }
    }
}

#[test]
fn projected_stream_works_with_file_read_granted() {
    let dir = fixture_dir("stream");
    let source = format!(
        "Public Function Check() As String\nDim receiver As ADODB.Stream\nSet receiver = New ADODB.Stream\nreceiver.Open\nreceiver.Charset = \"utf-8\"\nreceiver.LoadFromFile \"{}/existing.txt\"\nCheck = receiver.ReadText\nEnd Function\n",
        dir.text()
    );
    let probe = module(source, "ADODB", "Stream");
    for backend in [Backend::Interpreter, Backend::Jit] {
        let inner = calcvba_hal::adapters::builder::HostBuilder::new()
            .profile(native_profile())
            .policy(calcvba_hal::HostPolicy::native())
            .build();
        let policy = PolicyHost::with_denied(
            inner,
            PolicyMode::Safe
                .denied_capabilities()
                .difference(CapabilitySet::of(&[FsRead])),
        );
        let audit = policy.audit();
        let session = probe
            .clone()
            .with_host(policy.into_host())
            .into_session(backend)
            .unwrap();
        let handle = session
            .bind("Probe", "Check", ProcedureKind::Function)
            .unwrap();
        let value: Variant = session.call_bound(&handle, &[], 10_000).unwrap();
        assert_eq!(value.as_bstr().unwrap().as_str(), "hello");
        let records = audit.drain().records;
        assert_eq!(records.len(), 1, "{backend:?}: {records:?}");
        assert_eq!(records[0].capability, FsRead);
        assert_eq!(records[0].decision, Decision::Allowed);
    }
}
