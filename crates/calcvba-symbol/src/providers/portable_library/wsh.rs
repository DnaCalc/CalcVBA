//! The Windows Script Host's object library (wshom.ocx 6.2.26100.9818): its shell and network
//! classes, and the Scripting runtime's file-system classes, which it has too.

use super::{Access::*, Class, Library, class};

pub(super) const WSH: Library = Library {
    name: "IWshRuntimeLibrary",
    ids: &[("F935DC20-1CF0-11D0-ADB9-00C04FD58A0B", None)],
    classes: &[SHELL, super::scripting::FILE_SYSTEM],
    enumerations: &[super::scripting::FILE_SYSTEM_ENUMERATIONS],
    engine_types: &[],
    refused_types: &[
        "WshExec",
        "IWshExec",
        "WshShortcut",
        "IWshShortcut",
        "WshURLShortcut",
        "IWshURLShortcut",
        "WshCollection",
        "IWshCollection",
    ],
    // Other programs, the registry, shortcuts and other machines.
    refused_members: &[
        "Run",
        "Exec",
        "RegRead",
        "RegWrite",
        "RegDelete",
        "CreateShortcut",
        "LogEvent",
        "MapNetworkDrive",
        "RemoveNetworkDrive",
        "EnumNetworkDrives",
        "AddPrinterConnection",
        "AddWindowsPrinterConnection",
        "RemovePrinterConnection",
        "EnumPrinterConnections",
        "SetDefaultPrinter",
        "GetStandardStream",
        "GetFileVersion",
    ],
};

const SHELL: &[Class] = &[
    class("WshShell", &[])
        .base("IWshShell3")
        .creates("WScript.Shell")
        .extensible(),
    class("WshNetwork", &[])
        .base("IWshNetwork2")
        .creates("WScript.Network")
        .extensible(),
    class(
        "IWshShell",
        &[
            ("SpecialFolders", ReadOnly),
            ("Environment", ReadOnly),
            ("Run", Method),
            ("Popup", Method),
            ("CreateShortcut", Method),
            ("ExpandEnvironmentStrings", Method),
            ("RegRead", Method),
            ("RegWrite", Method),
            ("RegDelete", Method),
        ],
    )
    .extensible(),
    class(
        "IWshShell2",
        &[
            ("LogEvent", Method),
            ("AppActivate", Method),
            ("SendKeys", Method),
        ],
    )
    .base("IWshShell")
    .extensible(),
    class(
        "IWshShell3",
        &[("Exec", Method), ("CurrentDirectory", ReadWrite)],
    )
    .base("IWshShell2")
    .extensible(),
    class(
        "IWshNetwork",
        &[
            ("UserDomain", ReadOnly),
            ("UserName", ReadOnly),
            ("UserProfile", ReadOnly),
            ("ComputerName", ReadOnly),
            ("Organization", ReadOnly),
            ("Site", ReadOnly),
            ("MapNetworkDrive", Method),
            ("RemoveNetworkDrive", Method),
            ("EnumNetworkDrives", Method),
            ("AddPrinterConnection", Method),
            ("RemovePrinterConnection", Method),
            ("EnumPrinterConnections", Method),
            ("SetDefaultPrinter", Method),
        ],
    )
    .extensible(),
    class("IWshNetwork2", &[("AddWindowsPrinterConnection", Method)])
        .base("IWshNetwork")
        .extensible(),
    class("WshEnvironment", &[])
        .base("IWshEnvironment")
        .default("Item"),
    class(
        "IWshEnvironment",
        &[
            ("Item", ReadOnly),
            ("Count", ReadOnly),
            ("Length", ReadOnly),
        ],
    )
    .default("Item"),
];
