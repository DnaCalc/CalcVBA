//! The `VBA` library as an object browser shows it. Its functions are those of the compiler's
//! catalogue, and the values of its constants the compiler's; no registered file is read, so
//! the answer is the same on every system. What is here is only how the library groups and
//! spells its constants, and the members of its two classes.

use std::sync::LazyLock;

use calcvba_bundle::coreir::CoreConst;
use calcvba_bundle::{LibraryModule, NativeImplId};
use calcvba_com::ComDefaultValue;
use calcvba_com::library_names::{
    Accessor, LibraryMember, LibraryMemberKind, LibraryNames, LibraryType, LibraryTypeKind,
    constant, literal,
};
use calcvba_symbol::catalog::{ALL_INTRINSICS, IntrinsicEntry, intrinsic_entry};
use calcvba_symbol::providers::vba_library::library_constant;

/// Everything the `VBA` library declares that CalcVBA has.
pub(crate) fn vba_library() -> &'static LibraryNames {
    static NAMES: LazyLock<LibraryNames> = LazyLock::new(build);
    &NAMES
}

const COLORS: &str = "vbBlack vbBlue vbCyan vbGreen vbMagenta vbRed vbWhite vbYellow";
const CONSTANTS: &str = "vbBack vbCr vbCrLf vbFormFeed vbLf vbNewLine vbNullChar vbNullString \
    vbObjectError vbTab vbVerticalTab";
const SYSTEM_COLORS: &str = "vb3DDKShadow vb3DFace vb3DHighlight vb3DLight vb3DShadow \
    vbActiveBorder vbActiveTitleBar vbApplicationWorkspace vbButtonFace vbButtonShadow \
    vbButtonText vbDesktop vbGrayText vbHighlight vbHighlightText vbInactiveBorder \
    vbInactiveCaptionText vbInactiveTitleBar vbInfoBackground vbInfoText vbMenuBar vbMenuText \
    vbMsgBox vbMsgBoxText vbScrollBars vbTitleBarText vbWindowBackground vbWindowFrame \
    vbWindowText";
const KEYS: &str = "vbKeyLButton vbKeyRButton vbKeyCancel vbKeyMButton vbKeyBack vbKeyTab \
    vbKeyClear vbKeyReturn vbKeyShift vbKeyControl vbKeyMenu vbKeyPause vbKeyCapital vbKeyEscape \
    vbKeySpace vbKeyPageUp vbKeyPageDown vbKeyEnd vbKeyHome vbKeyLeft vbKeyUp vbKeyRight \
    vbKeyDown vbKeySelect vbKeyPrint vbKeyExecute vbKeySnapshot vbKeyInsert vbKeyDelete \
    vbKeyHelp vbKeyNumlock vbKeyA vbKeyB vbKeyC vbKeyD vbKeyE vbKeyF vbKeyG vbKeyH vbKeyI \
    vbKeyJ vbKeyK vbKeyL vbKeyM vbKeyN vbKeyO vbKeyP vbKeyQ vbKeyR vbKeyS vbKeyT vbKeyU vbKeyV \
    vbKeyW vbKeyX vbKeyY vbKeyZ vbKey0 vbKey1 vbKey2 vbKey3 vbKey4 vbKey5 vbKey6 vbKey7 vbKey8 \
    vbKey9 vbKeyNumpad0 vbKeyNumpad1 vbKeyNumpad2 vbKeyNumpad3 vbKeyNumpad4 vbKeyNumpad5 \
    vbKeyNumpad6 vbKeyNumpad7 vbKeyNumpad8 vbKeyNumpad9 vbKeyMultiply vbKeyAdd vbKeySeparator \
    vbKeySubtract vbKeyDecimal vbKeyDivide vbKeyF1 vbKeyF2 vbKeyF3 vbKeyF4 vbKeyF5 vbKeyF6 \
    vbKeyF7 vbKeyF8 vbKeyF9 vbKeyF10 vbKeyF11 vbKeyF12 vbKeyF13 vbKeyF14 vbKeyF15 vbKeyF16";

const CONSTANT_MODULES: &[(&str, &str)] = &[
    ("ColorConstants", COLORS),
    ("Constants", CONSTANTS),
    ("KeyCodeConstants", KEYS),
    ("SystemColorConstants", SYSTEM_COLORS),
];

const ENUMS: &[(&str, &str)] = &[
    ("FormShowConstants", "vbModal vbModeless"),
    (
        "VbAppWinStyle",
        "vbHide vbMaximizedFocus vbMinimizedFocus vbMinimizedNoFocus vbNormalFocus \
         vbNormalNoFocus",
    ),
    ("VbCalendar", "vbCalGreg vbCalHijri"),
    ("VbCallType", "vbGet vbLet vbMethod vbSet"),
    (
        "VbCompareMethod",
        "vbBinaryCompare vbDatabaseCompare vbTextCompare",
    ),
    (
        "VbDateTimeFormat",
        "vbGeneralDate vbLongDate vbLongTime vbShortDate vbShortTime",
    ),
    (
        "VbDayOfWeek",
        "vbFriday vbMonday vbSaturday vbSunday vbThursday vbTuesday vbUseSystemDayOfWeek \
         vbWednesday",
    ),
    (
        "VbFileAttribute",
        "vbAlias vbArchive vbDirectory vbHidden vbNormal vbReadOnly vbSystem vbVolume",
    ),
    (
        "VbFirstWeekOfYear",
        "vbFirstFourDays vbFirstFullWeek vbFirstJan1 vbUseSystem",
    ),
    (
        "VbIMEStatus",
        "vbIMEAlphaDbl vbIMEAlphaSng vbIMEDisable vbIMEHiragana vbIMEKatakanaDbl \
         vbIMEKatakanaSng vbIMEModeAlpha vbIMEModeAlphaFull vbIMEModeDisable vbIMEModeHangul \
         vbIMEModeHangulFull vbIMEModeHiragana vbIMEModeKatakana vbIMEModeKatakanaHalf \
         vbIMEModeNoControl vbIMEModeOff vbIMEModeOn vbIMENoOp vbIMEOff vbIMEOn",
    ),
    (
        "VbMsgBoxResult",
        "vbAbort vbCancel vbIgnore vbNo vbOK vbRetry vbYes",
    ),
    (
        "VbMsgBoxStyle",
        "vbAbortRetryIgnore vbApplicationModal vbCritical vbDefaultButton1 vbDefaultButton2 \
         vbDefaultButton3 vbDefaultButton4 vbExclamation vbInformation vbMsgBoxHelpButton \
         vbMsgBoxRight vbMsgBoxRtlReading vbMsgBoxSetForeground vbOKCancel vbOKOnly vbQuestion \
         vbRetryCancel vbSystemModal vbYesNo vbYesNoCancel",
    ),
    (
        "VbQueryClose",
        "vbAppTaskManager vbAppWindows vbFormCode vbFormControlMenu vbFormMDIForm",
    ),
    (
        "VbStrConv",
        "vbFromUnicode vbHiragana vbKatakana vbLowerCase vbNarrow vbProperCase vbUnicode \
         vbUpperCase vbWide",
    ),
    ("VbTriState", "vbFalse vbTrue vbUseDefault"),
    (
        "VbVarType",
        "vbArray vbBoolean vbByte vbCurrency vbDataObject vbDate vbDecimal vbDouble vbEmpty \
         vbError vbInteger vbLong vbLongLong vbNull vbObject vbSingle vbString \
         vbUserDefinedType vbVariant",
    ),
];

/// Library functions that return nothing.
const SUBS: &[&str] = &[
    "AppActivate",
    "Beep",
    "ChDir",
    "ChDrive",
    "DeleteSetting",
    "FileCopy",
    "Kill",
    "Load",
    "MkDir",
    "Randomize",
    "Reset",
    "RmDir",
    "SaveSetting",
    "SendKeys",
    "SetAttr",
    "Unload",
];

/// Functions the compiler has a form of its own for, not a catalogue entry:
/// module, name and signature.
const SPECIAL: &[(&str, &str, &str)] = &[
    (
        "_HiddenModule",
        "Array",
        "Function Array(ParamArray ArgList())",
    ),
    (
        "_HiddenModule",
        "ObjPtr",
        "Function ObjPtr(Ptr As Object) As LongPtr",
    ),
    (
        "_HiddenModule",
        "StrPtr",
        "Function StrPtr(Ptr As String) As LongPtr",
    ),
    (
        "_HiddenModule",
        "VarPtr",
        "Function VarPtr(Ptr As Any) As LongPtr",
    ),
    ("Information", "Erl", "Function Erl() As Long"),
    ("Information", "Err", "Function Err() As ErrObject"),
    (
        "Interaction",
        "CallByName",
        "Function CallByName(Object As Object, ProcName As String, CallType As VbCallType, ParamArray Args())",
    ),
    (
        "Interaction",
        "Choose",
        "Function Choose(Index As Single, ParamArray Choice())",
    ),
    (
        "Interaction",
        "IIf",
        "Function IIf(Expression, TruePart, FalsePart)",
    ),
    (
        "Interaction",
        "Switch",
        "Function Switch(ParamArray VarExpr())",
    ),
];

const COLLECTION: &[(&str, &str)] = &[
    ("Add", "Sub Add(Item, [Key], [Before], [After])"),
    ("Count", "Property Count As Long"),
    ("Item", "Function Item(Index)"),
    ("Remove", "Sub Remove(Index)"),
];

const ERR_OBJECT: &[(&str, &str)] = &[
    ("Clear", "Sub Clear()"),
    ("Description", "Property Description As String"),
    ("HelpContext", "Property HelpContext As Long"),
    ("HelpFile", "Property HelpFile As String"),
    ("LastDllError", "Property LastDllError As Long"),
    ("Number", "Property Number As Long"),
    (
        "Raise",
        "Sub Raise(Number As Long, [Source], [Description], [HelpFile], [HelpContext])",
    ),
    ("Source", "Property Source As String"),
];

fn build() -> LibraryNames {
    let mut types: Vec<LibraryType> = Vec::new();
    for (name, constants) in CONSTANT_MODULES {
        let members = constants_of(constants, |name, (value, value_type)| {
            constant(
                LibraryMemberKind::Const,
                name,
                value_type,
                value,
                value_type,
            )
        });
        types.push(library_type(name, LibraryTypeKind::Module, members));
    }
    for (owner, constants) in ENUMS {
        let members = constants_of(constants, |name, (value, value_type)| {
            constant(
                LibraryMemberKind::EnumMember,
                name,
                owner,
                value,
                value_type,
            )
        });
        types.push(library_type(owner, LibraryTypeKind::Enum, members));
    }
    for (name, members) in [("Collection", COLLECTION), ("ErrObject", ERR_OBJECT)] {
        let members = members
            .iter()
            .map(|(member, signature)| LibraryMember {
                is_default: matches!(
                    (name, *member),
                    ("Collection", "Item") | ("ErrObject", "Number")
                ),
                accessors: match *member {
                    "Count" | "LastDllError" => vec![Accessor::Get],
                    _ if signature.starts_with("Property") => vec![Accessor::Get, Accessor::Let],
                    _ => Vec::new(),
                },
                ..member_of(member, signature)
            })
            .collect();
        types.push(LibraryType {
            creatable: name == "Collection",
            ..library_type(name, LibraryTypeKind::Class, members)
        });
    }
    let functions = ALL_INTRINSICS.iter().flat_map(|id| {
        let entry = intrinsic_entry(*id);
        entry
            .names
            .iter()
            .filter_map(move |name| Some((module_of(*id, name)?, function(&entry, name))))
    });
    let special = SPECIAL
        .iter()
        .map(|(module, name, signature)| (*module, member_of(name, signature)));
    for (module, member) in functions.chain(special) {
        match types.iter_mut().find(|ty| ty.name == module) {
            Some(ty) => ty.members.push(member),
            None => types.push(LibraryType {
                hidden: module == "_HiddenModule",
                ..library_type(module, LibraryTypeKind::Module, vec![member])
            }),
        }
    }
    for ty in &mut types {
        if ty.kind == LibraryTypeKind::Module {
            ty.members
                .sort_by_cached_key(|member| member.name.to_lowercase());
        }
    }
    types.sort_by_cached_key(|ty| ty.name.to_lowercase());
    LibraryNames {
        name: "VBA".into(),
        description: "Visual Basic For Applications".into(),
        // Not a version of the registered file: the list is the compiler's.
        guid: String::new(),
        major_version: 0,
        minor_version: 0,
        types,
    }
}

fn library_type(name: &str, kind: LibraryTypeKind, members: Vec<LibraryMember>) -> LibraryType {
    LibraryType {
        name: name.into(),
        kind,
        creatable: false,
        hidden: false,
        help: None,
        members,
    }
}

fn constants_of(
    names: &str,
    member: impl Fn(String, (String, &'static str)) -> LibraryMember,
) -> Vec<LibraryMember> {
    names
        .split_whitespace()
        .filter_map(|name| {
            let value = match library_constant(name)? {
                CoreConst::I16(value) => (value.to_string(), "Integer"),
                CoreConst::I32(value) => literal(&ComDefaultValue::Int(value.into())),
                CoreConst::Str(value) => literal(&ComDefaultValue::Str(value)),
                CoreConst::NullStr => literal(&ComDefaultValue::Str(String::new())),
                _ => return None,
            };
            Some(member(name.to_string(), value))
        })
        .collect()
}

/// A member with the signature `signature`, which says what kind it is and its type.
fn member_of(name: &str, signature: &str) -> LibraryMember {
    let kind = match signature.split(' ').next() {
        Some("Sub") => LibraryMemberKind::Sub,
        Some("Property") => LibraryMemberKind::Property,
        _ => LibraryMemberKind::Function,
    };
    let after = signature
        .rfind(')')
        .map_or(signature, |end| &signature[end..]);
    let type_name = match after.split_once(" As ") {
        Some((_, name)) => Some(name.to_string()),
        None if kind == LibraryMemberKind::Function => Some("Variant".to_string()),
        None => None,
    };
    LibraryMember {
        name: name.into(),
        kind,
        accessors: Vec::new(),
        type_name,
        signature: signature.into(),
        value: None,
        is_default: false,
        hidden: false,
        help: None,
    }
}

/// The catalogue does not have the types of a function's parameters or, but for the `$`
/// functions, of its result: these are left out.
fn function(entry: &IntrinsicEntry, name: &str) -> LibraryMember {
    let sub = SUBS.contains(&name);
    let count = usize::from(entry.sig.max_args.unwrap_or(0)).max(entry.param_names.len());
    let mut params: Vec<String> = (0..count)
        .map(|index| {
            let given = entry.param_names.get(index).filter(|name| !name.is_empty());
            let name = given.map_or_else(|| format!("Arg{}", index + 1), |name| name.to_string());
            if index >= usize::from(entry.sig.min_args) {
                format!("[{name}]")
            } else {
                name
            }
        })
        .collect();
    if entry.sig.param_array {
        params.push("ParamArray Args()".into());
    }
    let string = name.ends_with('$');
    LibraryMember {
        name: name.into(),
        kind: if sub {
            LibraryMemberKind::Sub
        } else {
            LibraryMemberKind::Function
        },
        accessors: Vec::new(),
        type_name: string.then(|| "String".to_string()),
        signature: format!(
            "{} {name}({}){}",
            if sub { "Sub" } else { "Function" },
            params.join(", "),
            if string { " As String" } else { "" }
        ),
        value: None,
        is_default: false,
        hidden: false,
        help: None,
    }
}

/// The module of the library that `name` is in, as code can qualify it.
fn module_of(id: NativeImplId, name: &str) -> Option<&'static str> {
    if name == "Dir$" {
        return None; // the compiler binds it without its module only
    }
    match name.trim_end_matches('$') {
        "Error" | "Fix" | "Int" => return Some("Conversion"),
        "Dir" => return Some("FileSystem"),
        "MonthName" | "WeekdayName" => return Some("Strings"),
        "UserForms" | "Load" | "Unload" => return Some("VBEGlobal"),
        _ => {}
    }
    match (id.library_member(), id.module()) {
        (Some(("Random", _)), _) => Some("Math"),
        (Some((module, _)), _) => Some(module),
        (None, LibraryModule::Interaction) => Some("Interaction"),
        (None, LibraryModule::FileIo) => Some("FileSystem"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use calcvba_symbol::provider::Provider;
    use calcvba_symbol::providers::vba_library::VbaLibraryProvider;

    #[test]
    fn every_name_is_one_the_compiler_binds_in_that_module() {
        let library = vba_library();
        for ty in library.types.iter().filter(|ty| !ty.hidden) {
            assert!(!ty.members.is_empty(), "{}", ty.name);
            if ty.kind == LibraryTypeKind::Class {
                let class = calcvba_symbol::signature::VarTypeRef::Object(ty.name.clone());
                for member in &ty.members {
                    let bound = VbaLibraryProvider.resolve_member(&class, &member.name, None);
                    assert!(bound.is_some(), "{}.{}", ty.name, member.name);
                }
                continue;
            }
            for member in &ty.members {
                let path = ["VBA", &ty.name, &member.name];
                assert!(
                    VbaLibraryProvider.resolve_qualified(&path).is_some(),
                    "{}",
                    path.join(".")
                );
            }
        }
    }

    #[test]
    fn every_constant_the_compiler_has_is_listed() {
        let source = include_str!("../../calcvba-symbol/src/providers/vba_library.rs");
        let table = source
            .split_once("pub fn library_constant")
            .and_then(|(_, rest)| rest.split_once("fn key_code_constant"))
            .expect("the compiler's table of constants")
            .0;
        let library = vba_library();
        let listed = |name: &str| {
            library
                .types
                .iter()
                .any(|ty| ty.members.iter().any(|m| m.name.eq_ignore_ascii_case(name)))
        };
        let names: Vec<&str> = table
            .split('"')
            .filter(|text| text.starts_with("vb") && library_constant(text).is_some())
            .collect();
        assert!(names.len() > 150, "{} names read", names.len());
        let missing: Vec<&&str> = names.iter().filter(|name| !listed(name)).collect();
        assert!(missing.is_empty(), "{missing:?}");
        for text in [COLORS, CONSTANTS, SYSTEM_COLORS, KEYS]
            .into_iter()
            .chain(ENUMS.iter().map(|(_, names)| *names))
        {
            for name in text.split_whitespace() {
                assert!(library_constant(name).is_some(), "{name}");
            }
        }
    }

    #[test]
    fn it_reads_as_vba_does() {
        let member = |ty: &str, name: &str| {
            let ty = vba_library().types.iter().find(|t| t.name == ty).unwrap();
            ty.members.iter().find(|m| m.name == name).unwrap().clone()
        };
        let compare = member("VbCompareMethod", "vbTextCompare");
        assert_eq!(compare.value, Some(("1".into(), "Long")));
        assert_eq!(compare.type_name.as_deref(), Some("VbCompareMethod"));
        assert_eq!(
            member("Constants", "vbCrLf").value.unwrap().0,
            "Chr(13) & Chr(10)"
        );
        assert_eq!(
            member("KeyCodeConstants", "vbKeyF1").value,
            Some(("112".into(), "Integer"))
        );
        assert_eq!(
            member("Strings", "Left$").signature,
            "Function Left$(String, Length) As String"
        );
        assert_eq!(
            member("Collection", "Count").type_name.as_deref(),
            Some("Long")
        );
        assert_eq!(
            member("Collection", "Item").type_name.as_deref(),
            Some("Variant")
        );
    }
}
