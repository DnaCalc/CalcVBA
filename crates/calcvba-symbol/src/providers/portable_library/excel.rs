use super::{Enumeration, Library};

// Published Excel enum values. The object model still requires a host's type library.
pub(super) const EXCEL: Library = Library {
    name: "Excel",
    ids: &[("00020813-0000-0000-c000-000000000046", Some(1))],
    classes: &[],
    enumerations: &[ENUMS],
    engine_types: &[],
    refused_types: &["Application", "Workbook", "Worksheet", "Range", "Sheets"],
    refused_members: &[],
};

const ENUMS: &[Enumeration] = &[
    // https://learn.microsoft.com/office/vba/api/excel.xlsearchdirection
    ("XlSearchDirection", &[("xlNext", 1), ("xlPrevious", 2)]),
    // https://learn.microsoft.com/office/vba/api/excel.xldirection
    (
        "XlDirection",
        &[
            ("xlDown", -4121),
            ("xlToLeft", -4159),
            ("xlToRight", -4161),
            ("xlUp", -4162),
        ],
    ),
    // https://learn.microsoft.com/office/vba/api/excel.xlcalculation
    (
        "XlCalculation",
        &[
            ("xlCalculationAutomatic", -4105),
            ("xlCalculationManual", -4135),
            ("xlCalculationSemiautomatic", 2),
        ],
    ),
    // https://learn.microsoft.com/office/vba/api/excel.xlcverror
    (
        "XlCVError",
        &[
            ("xlErrDiv0", 2007),
            ("xlErrNA", 2042),
            ("xlErrName", 2029),
            ("xlErrNull", 2000),
            ("xlErrNum", 2036),
            ("xlErrRef", 2023),
            ("xlErrValue", 2015),
            ("xlErrSpill", 2045),
        ],
    ),
    // https://learn.microsoft.com/office/vba/api/excel.xlwindowstate
    (
        "XlWindowState",
        &[
            ("xlMaximized", -4137),
            ("xlMinimized", -4140),
            ("xlNormal", -4143),
        ],
    ),
    // https://learn.microsoft.com/office/vba/api/excel.constants
    ("Constants", &[("xlAutomatic", -4105), ("xlNone", -4142)]),
    // https://learn.microsoft.com/office/vba/api/excel.xlcelltype
    (
        "XlCellType",
        &[
            ("xlCellTypeAllFormatConditions", -4172),
            ("xlCellTypeAllValidation", -4174),
            ("xlCellTypeBlanks", 4),
            ("xlCellTypeComments", -4144),
            ("xlCellTypeConstants", 2),
            ("xlCellTypeFormulas", -4123),
            ("xlCellTypeLastCell", 11),
            ("xlCellTypeSameFormatConditions", -4173),
            ("xlCellTypeSameValidation", -4175),
            ("xlCellTypeVisible", 12),
        ],
    ),
    // https://learn.microsoft.com/office/vba/api/excel.xlthemecolor
    (
        "XlThemeColor",
        &[
            ("xlThemeColorAccent1", 5),
            ("xlThemeColorAccent2", 6),
            ("xlThemeColorAccent3", 7),
            ("xlThemeColorAccent4", 8),
            ("xlThemeColorAccent5", 9),
            ("xlThemeColorAccent6", 10),
            ("xlThemeColorDark1", 1),
            ("xlThemeColorDark2", 3),
            ("xlThemeColorFollowedHyperlink", 12),
            ("xlThemeColorHyperlink", 11),
            ("xlThemeColorLight1", 2),
            ("xlThemeColorLight2", 4),
        ],
    ),
];
