//! What the VBE's Debug > Compile reports for authored modules, against the
//! language service's compile diagnostics: the dialog's message and the
//! selection the VBE leaves in the code pane (1-based line, columns with the
//! end exclusive, as `CodePane.GetSelection` gives them).
//!
//! Excel 16.0.20625.20174 (Microsoft 365, 64-bit, VBE 7.01), vbe1 2026-12-09,
//! one fresh workbook per case through `VBComponents.Add` + `AddFromString`,
//! visible VBE Debug > Compile (smc1 answers for dc-jz14k.19).

use crate::common;

use calcvba_language_service::{ModuleKind, ProjectId, Workspace, WorkspaceDiagnostic};
use calcvba_symbol::manifest::ProjectReference;
use common::*;

/// A one-module project of `kind` named `name`.
fn one_module(name: &str, kind: ModuleKind, source: &str) -> (Workspace, ProjectId) {
    let mut ws = Workspace::new();
    let project = ws
        .add_project(project("VBAProject", vec![module(name, kind, source)], &[]))
        .unwrap();
    (ws, project)
}

/// The VBE's view of a diagnostic: message, line, first column, end column
/// (exclusive) and the selected text.
fn selection(ws: &Workspace, d: &WorkspaceDiagnostic) -> (String, u32, u32, u32, String) {
    let module = d.module.expect("the diagnostic names its module");
    let range = d.range.expect("the diagnostic has a range");
    let text = ws.module_text(module).unwrap();
    let line_start = text[..range.start as usize]
        .rfind('\n')
        .map_or(0, |i| i + 1);
    let line = text[..range.start as usize].matches('\n').count() as u32 + 1;
    let column = range.start - line_start as u32 + 1;
    let end_column = range.end - line_start as u32 + 1;
    (
        d.diagnostic.message.clone(),
        line,
        column,
        end_column,
        text_of(ws, module, range),
    )
}

/// Debug > Compile's one dialog for the project.
fn compile_error(ws: &Workspace, project: ProjectId) -> (String, u32, u32, u32, String) {
    let found = ws.compile_diagnostics(project);
    assert_eq!(found.len(), 1, "{found:#?}");
    selection(ws, &found[0])
}

fn compiles(ws: &Workspace, project: ProjectId) {
    assert_eq!(ws.compile_diagnostics(project), vec![]);
}

#[test]
fn saved_excel_references_resolve_worksheet_globals_without_office() {
    let _offline = calcvba_com::ComPolicyScope::enter(|_, _| Err("offline test".into()));
    let source = "Option Explicit\n\
                  Public Sub CheckNames(Optional ByVal Direction As Long = xlNext)\n    \
                      Dim count As Long\n    \
                      count = ThisWorkbook.Worksheets(1).Range(\"A1:A2\").Rows.Count\n    \
                      Worksheets(1).Range(\"A1\").Select\n    \
                      count = Workbooks(1).Worksheets(1).UsedRange.Count\n    \
                      Application.CommandBars(1).Controls(\"Example\").Delete\n\
                      Dim button As Office.CommandBarButton\n    \
                      button.Caption = \"Example\"\n    \
                      button.OnAction = \"CheckNames\"\n\
                  End Sub\n";
    // The smc5 CheckNames source used ThisWorkbook and Worksheets with the
    // workbook module renamed WorkbookHost (Excel 16.0.20625.20174).
    let (ws, project) = excel_project(source);
    compiles(&ws, project);
    assert_eq!(ws.diagnostics(project), vec![]);
}

fn excel_project(source: &str) -> (Workspace, ProjectId) {
    let mut manifest = project(
        "VBAProject",
        vec![module("Probe", ModuleKind::Procedural, source)],
        &[],
    );
    manifest.references.push(ProjectReference::TypeLibrary {
        name: "Excel".into(),
        guid: Some("{00020813-0000-0000-C000-000000000046}".into()),
        version_major: Some(1),
        version_minor: Some(9),
        lcid: Some(0),
        import_lib: None,
    });
    manifest.references.push(ProjectReference::TypeLibrary {
        name: "Office".into(),
        guid: Some("{2DF8D04C-5BFA-101B-BDE5-00AA0044DE52}".into()),
        version_major: Some(2),
        version_minor: Some(8),
        lcid: Some(0),
        import_lib: None,
    });
    let mut ws = Workspace::new();
    let project = ws.add_project(manifest).unwrap();
    (ws, project)
}

#[test]
fn a_mismatched_byref_array_selects_the_argument() {
    // Excel 16.0.20625.20174, visible Debug > Compile, smc7 ProbeByRefArray.
    let source = "Option Explicit\n\
                  Private Sub TakeDoubles(ByRef values() As Double)\n\
                  End Sub\n\
                  Public Sub ProbeByRefArray()\n    \
                      Dim values() As Variant\n    \
                      ReDim values(0 To 0)\n    \
                      TakeDoubles values\n\
                  End Sub\n";
    let (ws, project) = one_module("Probe", ModuleKind::Procedural, source);
    assert_eq!(
        compile_error(&ws, project),
        (
            "Type mismatch: array or user-defined type expected".into(),
            7,
            17,
            23,
            "values".into()
        ),
    );
}

#[test]
fn malformed_procedure_sources_match_the_vbe_selection() {
    // Excel 16.0.20625.20174, visible Debug > Compile, smc7 rejected source shapes.
    for (source, message, line, start, end, selected) in [
        (
            "Public Sub ProbeBlock()\n    If True Then\n        Debug.Print 1\nEnd Sub\n",
            "Block If without End If",
            4,
            1,
            8,
            "End Sub",
        ),
        (
            "Public Function ProbeHeader(value Long) As Long\n    ProbeHeader = value\nEnd Function\n",
            "Expected: list separator or )",
            1,
            35,
            39,
            "Long",
        ),
        (
            "Public Sub ProbeIncomplete()\n",
            "Expected End Sub",
            1,
            1,
            27,
            "Public Sub ProbeIncomplete",
        ),
        (
            "Public Sub ProbeFirst()\n    Debug.Print 1\nPublic Sub ProbeSecond()\nEnd Sub\n",
            "Expected End Sub",
            2,
            5,
            10,
            "Debug",
        ),
        (
            "Public Sub ProbeForeignType()\n    Dim result As Object\n    Set result = New com.sun.star.awt.KeyEvent\nEnd Sub\n",
            "User-defined type not defined",
            3,
            18,
            47,
            "New com.sun.star.awt.KeyEvent",
        ),
        (
            "Public Sub ProbeDuplicateLocal()\n    If True Then\n        Dim firstValue As Long\n    Else\n        Dim firstValue As Long\n    End If\nEnd Sub\n",
            "Duplicate declaration in current scope",
            5,
            13,
            31,
            "firstValue As Long",
        ),
    ] {
        let (ws, project) = one_module("Probe", ModuleKind::Procedural, source);
        assert_eq!(
            compile_error(&ws, project),
            (message.into(), line, start, end, selected.into()),
        );
    }
}

#[test]
fn repeated_enum_members_match_the_vbe_selections() {
    let source = "Option Explicit\n\
                  Public Enum FirstMode\n    [_shared] = 4\n    FirstNext\nEnd Enum\n\
                  Public Enum SecondMode\n    [_shared] = 20\n    SecondNext\nEnd Enum\n\
                  Public Sub ProbeEnum()\n    Debug.Print [_shared]; \"|\"; SecondMode.[_shared]\n\
                      Debug.Print FirstNext; \"|\"; SecondNext\nEnd Sub\n";
    for (source, line, start, end, selected) in [
        (source.to_string(), 11, 17, 26, "[_shared]"),
        (
            source.replace("FirstNext\nEnd Enum", "[_shared] = 5\nEnd Enum"),
            3,
            5,
            16,
            "[_shared] =",
        ),
    ] {
        // The VBE selects the first occurrence when both declarations are in one Enum.
        let (ws, project) = one_module("Probe", ModuleKind::Procedural, &source);
        assert_eq!(
            compile_error(&ws, project),
            (
                "Ambiguous name detected: _shared".into(),
                line,
                start,
                end,
                selected.into(),
            )
        );
    }
}

#[test]
fn an_end_if_inside_an_open_with_selects_the_mismatched_closer() {
    // VBE Debug > Compile, smc6 answer 6b.
    let source = "Sub Probe()\n    If True Then\n        With Sheet1.Range(\"A1\")\n            .Value2 = 1\n    End If\n    End With\nEnd Sub\n";
    let (ws, project) = one_module("Probe", ModuleKind::Procedural, source);
    assert_eq!(
        compile_error(&ws, project),
        ("End If without block If".into(), 5, 5, 11, "End If".into()),
    );
}

#[test]
fn excel_range_returning_properties_assign_through_the_default_member() {
    let _offline = calcvba_com::ComPolicyScope::enter(|_, _| Err("offline test".into()));
    // Application.ActiveCell returns a Range. Range's default member without
    // index arguments forwards to Value, including assignments.
    for body in [
        "    ActiveCell = 17",
        "    Application.ActiveCell = 19",
        "    With Application\n        .ActiveCell = 23\n    End With",
    ] {
        let source = format!("Option Explicit\nPublic Sub Probe()\n{body}\nEnd Sub\n");
        let (ws, project) = excel_project(&source);
        compiles(&ws, project);
    }
}

#[test]
fn excel_document_assignments_use_the_enclosing_hosts_property() {
    let _offline = calcvba_com::ComPolicyScope::enter(|_, _| Err("offline test".into()));
    let source = "Option Explicit\nPublic Sub Probe()\n    Name = \"LaneProbe\"\nEnd Sub\n";
    for (name, host) in [
        ("Sheet1", "Excel.Worksheet"),
        ("ThisWorkbook", "Excel.Workbook"),
    ] {
        let (mut ws, project) = excel_project("");
        let mut document = module(name, ModuleKind::Document, source);
        document.attributes.host_document_type = Some(host.into());
        let mut manifest = ws.compiler_manifest(project);
        manifest.modules.push(document);
        ws.close_project(project).unwrap();
        let project = ws.add_project(manifest).unwrap();
        if name == "Sheet1" {
            compiles(&ws, project);
        } else {
            assert_eq!(
                compile_error(&ws, project),
                (
                    "Can't assign to read-only property".into(),
                    3,
                    5,
                    11,
                    "Name =".into()
                ),
            );
        }
    }
}

#[test]
fn excel_set_of_a_read_only_property_depends_on_its_declared_type() {
    let _offline = calcvba_com::ComPolicyScope::enter(|_, _| Err("offline test".into()));
    // VBE Debug > Compile, smc7 ActiveCell probe and the extra Set/Let rows.
    for target in ["ActiveCell", "Application.ActiveCell"] {
        let source = format!(
            "Sub Probe()\n    Set {target} = ThisWorkbook.Worksheets(1).Range(\"A2\")\nEnd Sub\n"
        );
        let (ws, project) = excel_project(&source);
        let (message, _, _, _, selected) = compile_error(&ws, project);
        assert_eq!(message, "Invalid use of property");
        assert_eq!(
            selected,
            format!("{} =", target.trim_start_matches("Application"))
        );
    }
    let (ws, project) = excel_project(
        "Sub Probe()\n    Set Selection = ThisWorkbook.Worksheets(1).Range(\"A2\")\n\
         Set Application.ActiveSheet = ThisWorkbook.Worksheets(1)\n    ActiveWorkbook = 17\n\
         End Sub\n",
    );
    compiles(&ws, project);
}

#[test]
fn repeated_named_arguments_on_a_project_procedure_select_the_callee() {
    // Excel 16.0.20625.20174, visible Debug > Compile, smc7 duplicate argument controls.
    for args in ["a:=1, a:=2", "1, a:=2"] {
        let source = format!(
            "Private Sub T(ByVal a As Long)\nEnd Sub\n\nPublic Sub Probe()\n    T {args}\nEnd Sub\n"
        );
        let (ws, project) = one_module("Probe", ModuleKind::Procedural, &source);
        assert_eq!(
            compile_error(&ws, project),
            (
                "Named argument already specified".into(),
                5,
                5,
                6,
                "T".into()
            ),
        );
    }
}

#[test]
fn vba_functions_with_scalar_results_cannot_be_let_targets() {
    // VBE Debug > Compile, smc7 ProbeVal and MsgBox control.
    for function in ["Val", "MsgBox"] {
        let source = format!("Public Sub Probe()\n    {function} = 17\nEnd Sub\n");
        let (ws, project) = one_module("Probe", ModuleKind::Procedural, &source);
        assert_eq!(
            compile_error(&ws, project),
            (
                "Function call on left-hand side of assignment must return Variant or Object"
                    .into(),
                2,
                5,
                7 + function.len() as u32,
                format!("{function} ="),
            ),
        );
    }
}

#[test]
fn vba_intrinsic_assignment_uses_the_vbe_diagnostic_and_selection() {
    // Excel 16.0.20625.20174, visible Debug > Compile, smc7 assignment controls.
    for (name, message, start, end, selected) in [
        ("Left", "Argument not optional", 5, 11, "Left ="),
        ("Chr", "Argument not optional", 5, 10, "Chr ="),
        ("Len", "Syntax error", 1, 13, "    Len = 17"),
    ] {
        let source =
            format!("Public Sub Probe()\n    {name} = 17\n    Debug.Print {name}\nEnd Sub\n");
        let (ws, project) = one_module("Probe", ModuleKind::Procedural, &source);
        assert_eq!(
            compile_error(&ws, project),
            (message.into(), 2, start, end, selected.into()),
        );
    }
}

#[test]
fn bare_val_requires_an_argument() {
    let source = "Public Sub ProbeVal()\n    Debug.Print Val\nEnd Sub\n";
    let (ws, project) = one_module("Probe", ModuleKind::Procedural, source);
    assert_eq!(
        compile_error(&ws, project),
        ("Argument not optional".into(), 2, 17, 20, "Val".into()),
    );
}

#[test]
fn now_can_be_used_as_a_let_target() {
    let source = "Public Sub Probe()\n    Now = 17\n    Debug.Print Now\nEnd Sub\n";
    let (ws, project) = one_module("Probe", ModuleKind::Procedural, source);
    compiles(&ws, project);
}

#[test]
fn solver_without_a_reference_selects_the_unresolved_procedure() {
    let _offline = calcvba_com::ComPolicyScope::enter(|_, _| Err("offline test".into()));
    let source = "Option Explicit\nPublic Sub ProbeSolver()\n    SolverReset\nEnd Sub\n";
    let (ws, project) = excel_project(source);
    assert_eq!(
        compile_error(&ws, project),
        (
            "Sub or Function not defined".into(),
            3,
            5,
            16,
            "SolverReset".into()
        ),
    );
}

#[test]
fn a_procedure_on_the_left_of_let_still_requires_its_argument() {
    // Excel 16.0.20625.20174, visible Debug > Compile, smc7 calls on the left of Let.
    for (source, line, end, selected) in [
        (
            "Private Function NeedsArg(ByVal n As Long) As Variant\n    NeedsArg = n\nEnd Function\n\nPublic Sub Probe()\n    NeedsArg = 17\nEnd Sub\n",
            6,
            15,
            "NeedsArg =",
        ),
        (
            "Public Sub HasNoResult(ByVal n As Long)\n    HasNoResult = n\nEnd Sub\n",
            2,
            18,
            "HasNoResult =",
        ),
        (
            "Private Sub HasNoResult(ByVal n As Long)\nEnd Sub\n\nPublic Sub Probe()\n    HasNoResult = 17\nEnd Sub\n",
            5,
            18,
            "HasNoResult =",
        ),
    ] {
        let (ws, project) = one_module("Probe", ModuleKind::Procedural, source);
        assert_eq!(
            compile_error(&ws, project),
            (
                "Argument not optional".into(),
                line,
                5,
                end,
                selected.into()
            ),
        );
    }
}

#[test]
fn inches_to_points_without_its_argument_selects_the_member() {
    let _offline = calcvba_com::ComPolicyScope::enter(|_, _| Err("offline test".into()));
    for call in ["Application.InchesToPoints()", "Application.InchesToPoints"] {
        let source = format!("Public Sub Probe()\n    Debug.Print {call}\nEnd Sub\n");
        let (ws, project) = excel_project(&source);
        assert_eq!(
            compile_error(&ws, project),
            (
                "Argument not optional".into(),
                2,
                28,
                43,
                ".InchesToPoints".into()
            ),
        );
    }
}

#[test]
fn excel_legacy_menu_bar_chains_bind_with_the_default_members() {
    let _offline = calcvba_com::ComPolicyScope::enter(|_, _| Err("offline test".into()));
    // Excel 16.0.20625.20174 accepted both forms through visible Debug > Compile.
    for name in ["MenuBars", "Application.MenuBars"] {
        let source = format!(
            "Option Explicit\nPublic Sub ProbeLegacyMenu()\n    \
             {name}(xlWorksheet).Menus(\"Edit\").MenuItems(\"Undo\").MenuItems(1).Caption = \"LaneProbe\"\nEnd Sub\n"
        );
        let (ws, project) = excel_project(&source);
        compiles(&ws, project);
    }
}

#[test]
fn referenced_addin_calls_match_the_vbe_diagnostics() {
    // Excel 16.0.20625.20174, smc8 authored LaneLib.xlam project reference.
    let library = "Public Sub LibNoArgs()\nEnd Sub\n\
                   Public Sub LibOptional(Optional a, Optional b)\nEnd Sub\n\
                   Public Function LibOne(ByVal a As Long) As Long\n    LibOne = a\nEnd Function\n\
                   Public Sub LibTail(ParamArray values() As Variant)\nEnd Sub\n";
    let wrong_count = "Wrong number of arguments or invalid property assignment";
    let mut differences = Vec::new();
    for (statement, expected) in [
        ("LibNoArgs", None),
        ("LibOptional", None),
        ("LibTail", None),
        ("LibNoArgs 1", Some((wrong_count, 5, 14, "LibNoArgs"))),
        ("LibNoArgs 1, 2", Some((wrong_count, 5, 14, "LibNoArgs"))),
        ("LibNoArgs nm:=1", Some((wrong_count, 5, 14, "LibNoArgs"))),
        (
            "LaneLib.LibNoArgs 1",
            Some((wrong_count, 12, 22, ".LibNoArgs")),
        ),
        (
            "LibOptional 1, 2, 3",
            Some((wrong_count, 5, 16, "LibOptional")),
        ),
        (
            "Debug.Print LibOne()",
            Some(("Argument not optional", 17, 23, "LibOne")),
        ),
        (
            "Debug.Print LibOne(1, 2)",
            Some((wrong_count, 17, 23, "LibOne")),
        ),
        ("Debug.Print LibOne(\"a\")", None),
        (
            "LibNoSuchName",
            Some(("Sub or Function not defined", 5, 18, "LibNoSuchName")),
        ),
        (
            "LaneLib.LibNoSuchName",
            Some(("Method or data member not found", 12, 26, ".LibNoSuchName")),
        ),
    ] {
        let mut ws = Workspace::new();
        ws.add_project(project(
            "LaneLib",
            vec![module("LibMod", ModuleKind::Procedural, library)],
            &[],
        ))
        .unwrap();
        let source = format!("Option Explicit\nPublic Sub Probe()\n    {statement}\nEnd Sub\n");
        let caller = ws
            .add_project(project(
                "VBAProject",
                vec![module("Module1", ModuleKind::Procedural, &source)],
                &["LaneLib"],
            ))
            .unwrap();
        let actual: Vec<_> = ws
            .compile_diagnostics(caller)
            .iter()
            .map(|d| selection(&ws, d))
            .collect();
        let expected: Vec<_> = expected
            .into_iter()
            .map(|(message, start, end, selected)| (message.into(), 3, start, end, selected.into()))
            .collect();
        if actual != expected {
            differences.push((statement, expected, actual));
        }
    }
    assert!(differences.is_empty(), "{differences:#?}");
}

#[test]
fn arguments_to_parameterless_functions_follow_the_return_type() {
    // Excel 16.0.20625.20174, smc8 controls for SolverReset.
    let _offline = calcvba_com::ComPolicyScope::enter(|_, _| Err("offline test".into()));
    let wrong_count = "Wrong number of arguments or invalid property assignment";
    let mut differences = Vec::new();
    for (returned, call, diagnostic) in [
        ("Variant", "F 1, 2", None),
        ("Variant", "Call F(1, 2)", None),
        ("Variant", "Debug.Print F(1)", None),
        ("Object", "F 1, 2", None),
        ("Collection", "F 1", None),
        ("Collection", "F 1, 2", Some((wrong_count, "F"))),
        (
            "Excel.Range",
            "F 1, 2",
            Some(("Invalid use of property", "F")),
        ),
        ("Long", "F 1", Some((wrong_count, "F"))),
        ("String", "F 1", Some((wrong_count, "F"))),
        ("Long()", "Debug.Print F(1)", Some((wrong_count, "F"))),
        (
            "Variant",
            "F nm:=1",
            Some(("Named arguments not allowed", "nm:=")),
        ),
    ] {
        for referenced in [false, true] {
            let mut ws = Workspace::new();
            let function = format!("Public Function F() As {returned}\nEnd Function\n");
            let caller = format!("Public Sub Probe()\n    {call}\nEnd Sub\n");
            let mut excel = project(
                "NoArgLib",
                vec![module("LibMod", ModuleKind::Procedural, &function)],
                &[],
            );
            excel.references.push(ProjectReference::TypeLibrary {
                name: "Excel".into(),
                guid: Some("00020813-0000-0000-C000-000000000046".into()),
                version_major: Some(1),
                version_minor: Some(9),
                lcid: None,
                import_lib: None,
            });
            let main = if referenced {
                let excel_reference = excel.references.last().unwrap().clone();
                ws.add_project(excel).unwrap();
                let mut main = project(
                    "VBAProject",
                    vec![module("Module1", ModuleKind::Procedural, &caller)],
                    &["NoArgLib"],
                );
                main.references.push(excel_reference);
                main
            } else {
                excel
                    .modules
                    .push(module("Module1", ModuleKind::Procedural, &caller));
                excel
            };
            let id = ws.add_project(main).unwrap();
            let actual: Vec<_> = ws
                .compile_diagnostics(id)
                .iter()
                .map(|d| {
                    let (message, _, _, _, token) = selection(&ws, d);
                    (message, token)
                })
                .collect();
            let expected: Vec<_> = diagnostic
                .into_iter()
                .map(|(message, token)| (message.into(), token.into()))
                .collect();
            if actual != expected {
                differences.push((returned, call, referenced, expected, actual));
            }
        }
    }
    assert!(differences.is_empty(), "{differences:#?}");
}

#[test]
fn an_excel_range_count_assignment_selects_the_member_and_equal_sign() {
    let _offline = calcvba_com::ComPolicyScope::enter(|_, _| Err("offline test".into()));
    let (ws, project) = excel_project(
        "Option Explicit\nPublic Sub BadEntry()\n    Dim r As Excel.Range\n    r.Count = 23\nEnd Sub\n",
    );
    assert_eq!(
        compile_error(&ws, project),
        (
            "Wrong number of arguments or invalid property assignment".into(),
            4,
            6,
            14,
            ".Count =".into(),
        ),
    );
}

#[test]
fn excel_range_sort_accepts_a_positional_key_repeated_by_name() {
    let _offline = calcvba_com::ComPolicyScope::enter(|_, _| Err("offline test".into()));
    // Excel 16.0.20625.20174 accepted both forms in smc7 and raised no error.
    for (declaration, call) in [
        ("r As Excel.Range", "r.Sort r, Key1:=r"),
        ("o As Object", "o.Sort Key1:=1, Key1:=2"),
    ] {
        let source = format!(
            "Option Explicit\nPublic Sub Probe()\n    Dim {declaration}\n    {call}\nEnd Sub\n"
        );
        let (ws, project) = excel_project(&source);
        compiles(&ws, project);
    }
}

#[test]
fn excel_range_sort_accepts_repeated_constant_order_arguments() {
    let _offline = calcvba_com::ComPolicyScope::enter(|_, _| Err("offline test".into()));
    let source = "Option Explicit\nPublic Sub Probe()\n    Dim r As Excel.Range\n\
                  r.Sort Key1:=r, Order1:=xlAscending, Order1:=xlDescending, \
                  Order2:=xlAscending, Order2:=xlAscending\nEnd Sub\n";
    let (ws, project) = excel_project(source);
    compiles(&ws, project);
}

#[test]
fn saved_excel_references_check_required_arguments_and_read_only_members() {
    let _offline = calcvba_com::ComPolicyScope::enter(|_, _| Err("offline test".into()));
    // Both shapes were refused by Debug > Compile in Excel 16.0.20625.20174.
    for (source, code, message) in [
        (
            "Sub ProbeRange()\n    Range.FormulaR1C1 = \"=1\"\nEnd Sub\n",
            "BIND-E-ARGUMENT-NOT-OPTIONAL",
            "Argument not optional",
        ),
        (
            "Sub ProbeCreator()\n    Dim books As Workbooks\n    Set books = Application.Workbooks\n    With books\n        .Creator = \"Example\"\n    End With\nEnd Sub\n",
            "BIND-E-INVALID-ASSIGNMENT",
            "Can't assign to read-only property",
        ),
    ] {
        let (ws, project) = excel_project(source);
        let diagnostics = ws.compile_diagnostics(project);
        assert_eq!(diagnostics.len(), 1, "{diagnostics:#?}");
        assert_eq!(diagnostics[0].diagnostic.code.as_str(), code);
        assert_eq!(diagnostics[0].diagnostic.message, message);
    }
}

const CONTINUED: &str = "Option Explicit\r\n\
                         Public Sub CheckContinuation()\r\n    \
                         Dim result As Long\r\n    \
                         result = (2 + _\r\n        3)\r\n\
                         End Sub\r\n";

#[test]
fn a_continued_statement_is_one_logical_line_and_compiles() {
    let (ws, project) = one_module("Continued", ModuleKind::Procedural, CONTINUED);
    compiles(&ws, project);
}

/// A line that does not parse is "Syntax error" with the whole line selected,
/// its indent included: the VBE names no token.
#[test]
fn a_line_that_does_not_parse_is_a_syntax_error_on_the_whole_line() {
    let source = "Option Explicit\r\n\
                  Public Sub CheckBoundary()\r\n    \
                  Dim result As Long\r\n    \
                  result = (2 + 3\r\n\
                  End Sub\r\n";
    let (ws, project) = one_module("Broken", ModuleKind::Procedural, source);
    assert_eq!(
        compile_error(&ws, project),
        (
            "Syntax error".into(),
            4,
            1,
            20,
            "    result = (2 + 3".into()
        )
    );
}

/// A module whose lines end in CR alone selects the same whole line, continued
/// or not: not the line before it (cvr1 12:19 finding 10).
#[test]
fn a_cr_only_module_selects_the_line_that_does_not_parse() {
    for (source, line) in [
        (
            "Option Explicit\rPublic Sub CheckBoundary()\r    Dim result As Long\r    result = (2 + 3\rEnd Sub\r",
            "    result = (2 + 3",
        ),
        (
            "Option Explicit\rPublic Sub CheckBoundary()\r    Dim result As Long\r    result = (2 + _\r        3\rEnd Sub\r",
            "    result = (2 + _\r        3",
        ),
    ] {
        let (ws, project) = one_module("Broken", ModuleKind::Procedural, source);
        let found = ws.compile_diagnostics(project);
        assert_eq!(found.len(), 1, "{found:#?}");
        let module = found[0].module.unwrap();
        assert_eq!(found[0].diagnostic.message, "Syntax error");
        assert_eq!(text_of(&ws, module, found[0].range.unwrap()), line);
    }
}

/// Without ` _` the first physical line is a logical line of its own: the
/// compile stops there, at the whole of line 4, and does not reach line 5.
#[test]
fn without_the_underscore_the_first_line_is_the_syntax_error() {
    let source = CONTINUED.replace(" _\r\n", "\r\n");
    let (ws, project) = one_module("Continued", ModuleKind::Procedural, &source);
    let line4 = (
        "Syntax error".to_string(),
        4,
        1,
        18,
        "    result = (2 +".to_string(),
    );
    assert_eq!(compile_error(&ws, project), line4);
    // The editor lists each line that does not parse.
    let editor: Vec<_> = ws
        .diagnostics(project)
        .iter()
        .map(|d| selection(&ws, d))
        .collect();
    assert_eq!(
        editor,
        [
            line4,
            ("Syntax error".into(), 5, 1, 11, "        3)".into())
        ]
    );
}

const PROBE_PANEL: &str = "Option Explicit\r\n\
                           Private total As Long\r\n\
                           Public Function ReadTotal() As Long\r\n    \
                           ReadTotal = Me.total\r\n\
                           End Function\r\n";

/// A form's `Me.` reaches only the form's public interface: a Private
/// module-level variable is not a member.
#[test]
fn userform_me_does_not_reach_a_private_variable() {
    let (ws, project) = one_module("ProbePanel", ModuleKind::Form, PROBE_PANEL);
    assert_eq!(
        compile_error(&ws, project),
        (
            "Method or data member not found".into(),
            4,
            19,
            25,
            ".total".into()
        )
    );
}

#[test]
fn userform_me_reaches_a_public_variable() {
    let source = PROBE_PANEL.replace("Private total", "Public total");
    let (ws, project) = one_module("ProbePanel", ModuleKind::Form, &source);
    compiles(&ws, project);
}

/// Excel's VBE (2026-07-02 rows SCOPING-CLASS-PRIVATE-EXTERNAL and
/// SCOPING-CROSS-QUAL-PRIVATE, VBE Debug > Compile) refuses a class's Private
/// member through a receiver in another module, and a standard module's
/// Private member qualified by the module's name, with "Method or data member
/// not found". (Those rows recorded the message, not the selection.)
#[test]
fn a_private_member_from_another_module_is_not_a_member() {
    for (other, kind, source) in [
        (
            "Widget",
            ModuleKind::Class,
            "Private Function Secret() As Long\r\n    Secret = 29\r\nEnd Function\r\n",
        ),
        (
            "Helpers",
            ModuleKind::Procedural,
            "Private Function Secret() As Long\r\n    Secret = 29\r\nEnd Function\r\n",
        ),
    ] {
        let receiver = if kind == ModuleKind::Class {
            "    Dim w As Widget\r\n    Set w = New Widget\r\n    RunProbe = w.Secret()\r\n"
        } else {
            "    RunProbe = Helpers.Secret()\r\n"
        };
        let main = format!("Public Function RunProbe() As Variant\r\n{receiver}End Function\r\n");
        let mut ws = Workspace::new();
        let project = ws
            .add_project(project(
                "VBAProject",
                vec![
                    module("Main", ModuleKind::Procedural, &main),
                    module(other, kind, source),
                ],
                &[],
            ))
            .unwrap();
        let found = ws.compile_diagnostics(project);
        assert_eq!(found.len(), 1, "{found:#?}");
        assert_eq!(
            found[0].diagnostic.message,
            "Method or data member not found"
        );
        assert_eq!(found[0].module, ws.module_by_name(project, "Main"));
    }
}

#[test]
fn me_in_a_standard_module_is_an_invalid_use_of_me() {
    let (ws, project) = one_module("MeInStandard", ModuleKind::Procedural, PROBE_PANEL);
    assert_eq!(
        compile_error(&ws, project),
        ("Invalid use of Me keyword".into(), 4, 17, 19, "Me".into())
    );
}

const EVENT_SINK: &str = "Option Explicit\r\n\
                          Private WithEvents firstSource As Missing.Zed\r\n\
                          Private WithEvents secondSource As Missing.Able\r\n\
                          Public Function ReadTotal() As Long\r\n    \
                          Dim total As Long\r\n    \
                          total = 5\r\n    \
                          ReadTotal = total\r\n\
                          End Function\r\n";

/// The VBE stops at the first unresolved declaration; the selection runs from
/// `WithEvents` to the end of the type name.
#[test]
fn an_unresolved_withevents_type_is_a_user_defined_type_not_defined() {
    let (ws, project) = one_module("EventSink", ModuleKind::Class, EVENT_SINK);
    let first = (
        "User-defined type not defined".to_string(),
        2,
        9,
        46,
        "WithEvents firstSource As Missing.Zed".to_string(),
    );
    assert_eq!(compile_error(&ws, project), first);
    // The editor lists both declarations in source order.
    let editor: Vec<_> = ws
        .diagnostics(project)
        .iter()
        .map(|d| selection(&ws, d))
        .collect();
    assert_eq!(
        editor,
        [
            first,
            (
                "User-defined type not defined".into(),
                3,
                9,
                48,
                "WithEvents secondSource As Missing.Able".into()
            )
        ]
    );
}

#[test]
fn the_second_unresolved_withevents_type_once_the_first_is_commented_out() {
    let source = EVENT_SINK.replace(
        "Private WithEvents firstSource",
        "'Private WithEvents firstSource",
    );
    let (ws, project) = one_module("EventSink", ModuleKind::Class, &source);
    assert_eq!(
        compile_error(&ws, project),
        (
            "User-defined type not defined".into(),
            3,
            9,
            48,
            "WithEvents secondSource As Missing.Able".into()
        )
    );
}

#[test]
fn contextual_names_in_redim_and_assignment_compile() {
    for (name, source) in [
        (
            "ContextArray",
            "Option Explicit\r\nPublic Sub CheckArrayName()\r\n    Dim Output() As Long\r\n    \
             ReDim Output(1 To 2)\r\n    Output(2) = 17\r\n    ReDim Preserve Output(1 To 3)\r\n\
             End Sub\r\n",
        ),
        (
            "ContextError",
            "Option Explicit\r\nPublic Sub CheckErrorName()\r\n    Dim Error As Long\r\n    \
             Error = 2\r\n    On Error Resume Next\r\n    Error (5)\r\nEnd Sub\r\n",
        ),
        (
            "GlobalName",
            "Option Explicit\r\nGlobal SharedCount As Long\r\nPublic Sub SetCount()\r\n    \
             SharedCount = 8\r\nEnd Sub\r\n",
        ),
    ] {
        let (ws, project) = one_module(name, ModuleKind::Procedural, source);
        compiles(&ws, project);
    }
}

/// `Range("B2") _ / .Font.Bold = True` compiles in Excel. Without Excel's
/// library here `Range` is not defined, but the continued target parses.
#[test]
fn a_target_continued_onto_its_member_parses() {
    let source = "Option Explicit\r\nPublic Sub SetBold()\r\n    Range(\"B2\") _\r\n        \
                  .Font.Bold = True\r\nEnd Sub\r\n";
    let (ws, project) = one_module("ContinuedTarget", ModuleKind::Procedural, source);
    let found = ws.diagnostics(project);
    assert!(
        found
            .iter()
            .all(|d| d.diagnostic.phase != calcvba_diagnostics::DiagnosticPhase::Syntax),
        "{found:#?}"
    );
}
