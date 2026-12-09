//! ADODB's Stream (msado15.dll 6.2.26100.5074), with the enumerations its members take.

use super::{Access::*, Enumeration, Library, class};

pub(super) const ADODB: Library = Library {
    name: "ADODB",
    // Microsoft ActiveX Data Objects 6.1, 6.0 and 2.8.
    ids: &[
        ("B691E011-1797-432E-907A-4D8C69339129", None),
        ("2A75196C-D9EB-4129-B803-931327F72D5C", None),
        ("EF53050B-882E-4776-B643-EDA472E8E3F2", None),
    ],
    classes: &[&[
        class("Stream", &[])
            .base("_Stream")
            .creates("ADODB.Stream")
            .extensible(),
        class(
            "_Stream",
            &[
                ("Size", ReadOnly),
                ("EOS", ReadOnly),
                ("Position", ReadWrite),
                ("Type", ReadWrite),
                ("LineSeparator", ReadWrite),
                ("State", ReadOnly),
                ("Mode", ReadWrite),
                ("Charset", ReadWrite),
                ("Read", Method),
                ("Open", Method),
                ("Close", Method),
                ("SkipLine", Method),
                ("Write", Method),
                ("SetEOS", Method),
                ("CopyTo", Method),
                ("Flush", Method),
                ("SaveToFile", Method),
                ("LoadFromFile", Method),
                ("ReadText", Method),
                ("WriteText", Method),
                ("Cancel", Method),
            ],
        )
        .extensible(),
    ]],
    enumerations: &[ENUMERATIONS],
    engine_types: &[],
    // The data access classes. Excel has types named Parameter, Parameters, Error and
    // Errors, which the bare names are.
    refused_types: &[
        "Connection",
        "Connection15",
        "_Connection",
        "Command",
        "Command15",
        "Command25",
        "_Command",
        "Recordset",
        "Recordset15",
        "Recordset20",
        "Recordset21",
        "_Recordset",
        "Record",
        "_Record",
        "Field",
        "Field15",
        "Field20",
        "Fields",
        "Fields15",
        "Fields20",
        "_Parameter",
        "Property",
        "Properties",
    ],
    refused_members: &[],
};

const ENUMERATIONS: &[Enumeration] = &[
    (
        "ConnectModeEnum",
        &[
            ("adModeUnknown", 0),
            ("adModeRead", 1),
            ("adModeWrite", 2),
            ("adModeReadWrite", 3),
            ("adModeShareDenyRead", 4),
            ("adModeShareDenyWrite", 8),
            ("adModeShareExclusive", 12),
            ("adModeShareDenyNone", 16),
            ("adModeRecursive", 0x40_0000),
        ],
    ),
    (
        "LineSeparatorEnum",
        &[("adCRLF", -1), ("adLF", 10), ("adCR", 13)],
    ),
    (
        "ObjectStateEnum",
        &[
            ("adStateClosed", 0),
            ("adStateOpen", 1),
            ("adStateConnecting", 2),
            ("adStateExecuting", 4),
            ("adStateFetching", 8),
        ],
    ),
    (
        "SaveOptionsEnum",
        &[("adSaveCreateNotExist", 1), ("adSaveCreateOverWrite", 2)],
    ),
    (
        "StreamOpenOptionsEnum",
        &[
            ("adOpenStreamUnspecified", -1),
            ("adOpenStreamAsync", 1),
            ("adOpenStreamFromRecord", 4),
        ],
    ),
    ("StreamReadEnum", &[("adReadAll", -1), ("adReadLine", -2)]),
    ("StreamTypeEnum", &[("adTypeBinary", 1), ("adTypeText", 2)]),
    ("StreamWriteEnum", &[("adWriteChar", 0), ("adWriteLine", 1)]),
];
