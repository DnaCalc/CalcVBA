//! Differential parity tests for Excel host-stub execution and VBA operator precedence.

use calcvba_differential::{
    Canon,
    excel_stub::{ExcelStubTypeLibs, excel_project_reference},
    parity::{compare_entry, compare_entry_with_excel},
};
use calcvba_symbol::manifest::{
    ModuleAttributes, ModuleKind, ModuleUnit, ProjectKind, SymbolProjectManifest,
};
use calcvba_symbol::{CatalogTypeLibResolver, TypeLibResolver};

fn compile_plain(source: &str) -> calcvba_ir::CalcProgram {
    compile(source, Vec::new(), &CatalogTypeLibResolver)
}

fn compile_excel(source: &str) -> calcvba_ir::CalcProgram {
    compile(source, vec![excel_project_reference()], &ExcelStubTypeLibs)
}

fn compile(
    source: &str,
    references: Vec<calcvba_symbol::manifest::ProjectReference>,
    type_libraries: &dyn TypeLibResolver,
) -> calcvba_ir::CalcProgram {
    let manifest = SymbolProjectManifest {
        project_name: "VBAProject".into(),
        project_kind: ProjectKind::Source,
        modules: vec![ModuleUnit {
            module_name: "Probe".into(),
            module_kind: ModuleKind::Procedural,
            attributes: ModuleAttributes::named("Probe"),
            source: source.into(),
        }],
        references,
        reference_projects: Vec::new(),
        conditional_constants: Default::default(),
        conditional_compilation_target: Default::default(),
        codepage: None,
    };
    let core = calcvba_bind::bind_program(&manifest, type_libraries).expect("bind fixture");
    calcvba_ir::elaborate::elaborate(&core).expect("elaborate fixture")
}

#[test]
fn excel_range_sort_evaluates_duplicates_left_to_right_and_uses_the_first() {
    use calcvba_ir::{CalcCallArg, CalcInst, CalcOperand};

    // Excel 16.0.20625.20174, smc7 ProbeSortEvaluation. Use the actual Range
    // descriptor and check the value passed to the host's sort order slot.
    let _offline = calcvba_com::ComPolicyScope::enter(|_, _| Err("offline test".into()));
    for (arguments, trace, order_slot) in [
        (
            r#"Key1:=r, Order1:=MarkOrder("a", xlAscending), Order1:=MarkOrder("d", xlDescending)"#,
            "ad",
            1,
        ),
        (
            r#"r, MarkOrder("a", xlAscending), Order1:=MarkOrder("d", xlDescending)"#,
            "ad",
            1,
        ),
        (
            r#"r, MarkOrder("d", xlDescending), Order1:=MarkOrder("a", xlAscending)"#,
            "da",
            1,
        ),
        (
            r#"Key1:=r, Order1:=MarkOrder("d", xlDescending), Order1:=MarkOrder("a", xlAscending), Order1:=MarkOrder("z", xlAscending)"#,
            "daz",
            1,
        ),
        (
            r#"Key1:=r, Order2:=MarkOrder("a", xlAscending), Order2:=MarkOrder("d", xlDescending)"#,
            "ad",
            4,
        ),
    ] {
        let source = format!(
            r#"
Option Explicit
Public Trace As String

Private Function MarkOrder(ByVal mark As String, ByVal order As XlSortOrder) As XlSortOrder
    Trace = Trace & mark
    MarkOrder = order
End Function

Public Sub Main()
    Dim r As Excel.Range
    On Error Resume Next
    r.Sort {arguments}, Header:=xlNo
End Sub
"#
        );
        let program = compile(
            &source,
            vec![excel_project_reference()],
            &CatalogTypeLibResolver,
        );
        let main = &program.funcs[program.entry.unwrap().0];
        let mut mark_calls = 0;
        let mut first_value_places = Vec::new();
        let mut saw_sort = false;
        for inst in main.blocks.iter().flat_map(|block| &block.instrs) {
            match inst {
                CalcInst::CallProc { dst: Some(dst), .. } => {
                    if mark_calls == 0 {
                        first_value_places.push(*dst);
                    }
                    mark_calls += 1;
                }
                CalcInst::Assign {
                    dst,
                    value: CalcOperand::Use(src),
                }
                | CalcInst::Box {
                    dst,
                    src: CalcOperand::Use(src),
                    ..
                }
                | CalcInst::Coerce {
                    dst,
                    src: CalcOperand::Use(src),
                    ..
                } if first_value_places.contains(src) => {
                    first_value_places.push(*dst);
                }
                CalcInst::ComCallEarly { args, .. } => {
                    assert_eq!(mark_calls, trace.len());
                    assert!(
                        matches!(&args[order_slot], CalcCallArg::Operand(CalcOperand::Use(place))
                        if first_value_places.contains(place))
                    );
                    saw_sort = true;
                }
                _ => {}
            }
        }
        assert!(saw_sort, "{arguments}");

        // The Nothing receiver keeps this test independent of an Excel host.
        // Both engines still run all argument expressions before dispatch.
        let comparison = compare_entry(&[program]);
        assert!(comparison.differences().is_empty(), "{comparison:?}");
        let expected =
            Canon::StringBytes(trace.encode_utf16().flat_map(u16::to_le_bytes).collect());
        for run in [&comparison.vm3, &comparison.jit] {
            assert_eq!(run.outcome.result.as_ref().unwrap()[0], expected, "{run:?}");
        }
    }
}

#[test]
fn enum_qualification_keeps_each_repeated_member_value() {
    // Excel 16.0.20625.20174, smc7 ProbeEnum. SecondMode can be Public or Private.
    for visibility in ["Public", "Private"] {
        let source = format!(
            r#"Option Explicit
Public Enum FirstMode
    [_shared] = 4
    FirstNext
End Enum
{visibility} Enum SecondMode
    [_shared] = 20
    SecondNext
End Enum
Public Observed As String
Public Sub Main()
    Observed = FirstMode.[_shared] & "|" & SecondMode.[_shared]
    Observed = Observed & "|" & FirstNext & "|" & SecondNext
End Sub
"#
        );
        let comparison = compare_entry(&[compile_plain(&source)]);
        assert!(comparison.differences().is_empty(), "{comparison:?}");
        let expected = Canon::StringBytes(
            "4|20|5|21"
                .encode_utf16()
                .flat_map(u16::to_le_bytes)
                .collect(),
        );
        for run in [&comparison.vm3, &comparison.jit] {
            assert_eq!(run.outcome.result.as_ref().unwrap()[0], expected, "{run:?}");
        }
    }
}

#[test]
fn let_assigns_through_a_variant_function_result() {
    // Excel 16.0.20625.20174, smc7 AssignVariant and NeedsArg(3) controls.
    let programs = [compile_excel(
        r#"
Option Explicit
Public Observed As String

Private Function NeedsArg(ByVal n As Long) As Variant
    NeedsArg = n
End Function

Private Function ValueResult() As Variant
    ValueResult = 1
End Function

Private Function ObjectResult() As Variant
    Set ObjectResult = ThisWorkbook.Worksheets(1).Range("A1")
End Function

Public Sub Main()
    On Error Resume Next
    ValueResult = 17
    Observed = CStr(Err.Number)
    Err.Clear
    ObjectResult = 19
    Observed = Observed & "|" & Err.Number
    Observed = Observed & "|" & ThisWorkbook.Worksheets(1).Range("A1").Value2
    NeedsArg(3) = 17
    Observed = Observed & "|" & Err.Number
End Sub
"#,
    )];
    let comparison = compare_entry_with_excel(&programs);
    assert!(comparison.differences().is_empty(), "{comparison:?}");
    let expected = Canon::StringBytes(
        "424|0|19|424"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect(),
    );
    for run in [&comparison.vm3, &comparison.jit] {
        assert_eq!(run.outcome.result.as_ref().unwrap()[0], expected, "{run:?}");
    }
}

#[test]
fn now_assignment_calls_now_and_raises_object_required() {
    // Excel 16.0.20625.20174, smc8 Now assignment capture.
    for options in ["", "Option Explicit\n"] {
        let programs = [compile_plain(&format!(
            r#"{options}
Public Observed As String
Public Sub Main()
    On Error Resume Next
    Now = 17
    Observed = CStr(Err.Number) & "|" & Err.Description & "|" & TypeName(Now)
    Err.Clear
    Now() = 17
    Observed = Observed & "|" & Err.Number
    Err.Clear
    Set Now = Nothing
    Observed = Observed & "|" & Err.Number
End Sub
"#,
        ))];
        let comparison = compare_entry(&programs);
        assert!(comparison.differences().is_empty(), "{comparison:?}");
        let expected = Canon::StringBytes(
            "424|Object required|Date|424|424"
                .encode_utf16()
                .flat_map(u16::to_le_bytes)
                .collect(),
        );
        for run in [&comparison.vm3, &comparison.jit] {
            assert_eq!(run.outcome.result.as_ref().unwrap()[0], expected, "{run:?}");
        }
    }
}

#[test]
fn date_statement_reports_permission_denied() {
    // Excel 16.0.20625.20174, smc8 Date = Date capture.
    let program = compile_plain(
        r#"Option Explicit
Public Observed As String
Public Sub Main()
    On Error Resume Next
    Date = Date
    Observed = CStr(Err.Number) & "|" & Err.Description
End Sub
"#,
    );
    let comparison = compare_entry(&[program]);
    assert!(comparison.differences().is_empty(), "{comparison:?}");
    let expected = Canon::StringBytes(
        "70|Permission denied"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect(),
    );
    for run in [&comparison.vm3, &comparison.jit] {
        assert_eq!(run.outcome.result.as_ref().unwrap()[0], expected, "{run:?}");
    }
}

#[test]
fn power_operator_is_left_associative_like_excel_vba() {
    let programs = [compile_plain(
        r#"
Public A As Double
Public B As Double
Public C As Double
Public D As Double
Sub Main()
    A = -2 ^ 2
    B = (-2) ^ 2
    C = 2 ^ 3 ^ 2
    D = 2 ^ -2
End Sub
"#,
    )];
    let comparison = compare_entry(&programs);
    assert!(comparison.differences().is_empty(), "{comparison:?}");
    let expected = [
        Canon::Raw {
            tag: 5,
            bytes: (-4.0_f64).to_ne_bytes(),
            reserved: [0, 0, 0],
        },
        Canon::Raw {
            tag: 5,
            bytes: (4.0_f64).to_ne_bytes(),
            reserved: [0, 0, 0],
        },
        Canon::Raw {
            tag: 5,
            bytes: (64.0_f64).to_ne_bytes(),
            reserved: [0, 0, 0],
        },
        Canon::Raw {
            tag: 5,
            bytes: (0.25_f64).to_ne_bytes(),
            reserved: [0, 0, 0],
        },
    ];
    for run in [&comparison.vm3, &comparison.jit] {
        let values = run.outcome.result.as_ref().expect("completed run");
        assert_eq!(values.as_slice(), &expected, "{run:?}");
    }
}

#[test]
fn power_operator_chains_match_excel_vba_across_const_and_runtime() {
    let programs = [compile_plain(
        r#"
#Const CC_POW = 2 ^ 3 ^ 2
#If CC_POW = 64 And 2 ^ 2 ^ 10 = 1048576 Then
Public CondCompOk As Double
#End If

Public Const CONST_CHAIN = 2 ^ 3 ^ 2
Public Const CONST_FOUR = 2 ^ 3 ^ 2 ^ 2
Public Const CONST_NO_OVERFLOW = 2 ^ 2 ^ 10
Public Const CONST_NEG_BASE_SQRT = (-4) ^ 2 ^ 0.5
Public Const CONST_NEG_LEADING = -2 ^ 3 ^ 2
Public Const CONST_NEG_TRAILING = 2 ^ 3 ^ -2
Public Const CONST_PAREN = 2 ^ (3 ^ 2)

Public Enum PowEnum
    EnumChain = 2 ^ 3 ^ 2
End Enum

Public LitFour As Double
Public LitNoOverflow As Double
Public LitNegBaseSqrt As Double
Public LitNegBase As Double
Public LitNegLeading As Double
Public LitNegTrailing As Double
Public LitParen As Double
Public TypedVars As Double
Public VariantVars As Double
Public IdentNoSpace As Double
Public ConstSum As Double
Public EnumVal As Double
Public OptDefault As Double
Public ArrayUpper As Double
Public SideEffectVal As Double
Public SideEffectLog As String
Public NullPropagates As Boolean

Private Function StepVal(ByVal tag As String, ByVal v As Double) As Double
    SideEffectLog = SideEffectLog & tag
    StepVal = v
End Function

Private Function WithOpt(Optional ByVal x As Double = 2 ^ 3 ^ 2) As Double
    WithOpt = x
End Function

Sub Main()
    Dim a As Long, b As Long, c As Long
    Dim v1 As Variant, v2 As Variant, v3 As Variant, vn As Variant
    Dim y As Long, z As Long, w As Long
    Dim arr(1 To 2 ^ 3 ^ 2) As Long

    CondCompOk = 1
    LitFour = 2 ^ 3 ^ 2 ^ 2
    LitNoOverflow = 2 ^ 2 ^ 10
    LitNegBaseSqrt = (-4) ^ 2 ^ 0.5
    LitNegBase = (-2) ^ 3 ^ 2
    LitNegLeading = -2 ^ 3 ^ 2
    LitNegTrailing = 2 ^ 3 ^ -2
    LitParen = 2 ^ (3 ^ 2)

    a = 2: b = 3: c = 2
    TypedVars = a ^ b ^ c

    v1 = 2: v2 = 3: v3 = 2
    VariantVars = v1 ^ v2 ^ v3

    y = 2: z = 3: w = 2
    IdentNoSpace = y^z^w

    ConstSum = CONST_CHAIN + CONST_FOUR + CONST_NO_OVERFLOW + CONST_NEG_BASE_SQRT + CONST_NEG_LEADING + CONST_NEG_TRAILING + CONST_PAREN
    EnumVal = EnumChain
    OptDefault = WithOpt()
    ArrayUpper = UBound(arr)

    SideEffectLog = ""
    SideEffectVal = StepVal("a", 2) ^ StepVal("b", 3) ^ StepVal("c", 2)

    vn = 2 ^ Null ^ 2
    NullPropagates = IsNull(vn)
End Sub
"#,
    )];
    let comparison = compare_entry(&programs);
    assert!(comparison.differences().is_empty(), "{comparison:?}");
    let f64_canon = |v: f64| Canon::Raw {
        tag: 5,
        bytes: v.to_ne_bytes(),
        reserved: [0, 0, 0],
    };
    let expected_const_sum = 64.0 + 4096.0 + 1_048_576.0 + 4.0 - 64.0 + 0.015625 + 512.0;
    let expected = [
        f64_canon(1.0),
        f64_canon(4096.0),
        f64_canon(1_048_576.0),
        f64_canon(4.0),
        f64_canon(64.0),
        f64_canon(-64.0),
        f64_canon(0.015625),
        f64_canon(512.0),
        f64_canon(64.0),
        f64_canon(64.0),
        f64_canon(64.0),
        f64_canon(expected_const_sum),
        f64_canon(64.0),
        f64_canon(64.0),
        f64_canon(64.0),
        f64_canon(64.0),
        // Excel's Calls.pow.3 (extended-precision/order-excel.tsv).
        Canon::StringBytes("bca".encode_utf16().flat_map(u16::to_le_bytes).collect()),
        Canon::Raw {
            tag: 11,
            bytes: [255, 255, 0, 0, 0, 0, 0, 0],
            reserved: [0, 0, 0],
        },
    ];
    for run in [&comparison.vm3, &comparison.jit] {
        let values = run.outcome.result.as_ref().expect("completed run");
        assert_eq!(&values[..expected.len()], &expected, "{run:?}");
    }
}

#[test]
fn excel_stub_compares_range_worksheet_and_worksheetfunction_on_vm3_and_jit() {
    let programs = [compile_excel(
        r#"
Public AddrR1C1 As String
Public IntersectNothing As Boolean
Public AreasCount As Long
Public FirstAreaCols As Long
Public ResizedAddr As String
Public FoundAddr As String
Public Rounded As Double
Public ValueVarType As Long
Public Value2VarType As Long

Sub Main()
    Dim ws As Worksheet
    Dim r As Range
    Dim u As Range
    Dim hit As Range

    Set ws = ThisWorkbook.Worksheets(1)
    AddrR1C1 = ws.Range("D5").Address(False, False, xlR1C1, False, ws.Range("B2"))
    IntersectNothing = (Application.Intersect(ws.Range("A1:B2"), ws.Range("D4:E5")) Is Nothing)
    Set u = Union(ws.Range("A1:B2"), ws.Range("D1:F2"))
    AreasCount = u.Areas.Count
    FirstAreaCols = u.Columns.Count
    ResizedAddr = ws.Range("B2:D4").Resize(ColumnSize:=1).Address(False, False)

    ws.Range("A1").Value2 = "x"
    ws.Range("A2").Value2 = "y"
    Set r = ws.Range("A1:A2")
    Set hit = r.Find(What:="x", After:=ws.Range("A1"), LookIn:=xlValues, LookAt:=xlWhole, SearchOrder:=xlByRows, SearchDirection:=xlNext, MatchCase:=False)
    FoundAddr = hit.Address(False, False)

    Rounded = Application.WorksheetFunction.Round(2.5, 0)

    ws.Range("C1").Value2 = 45000
    ws.Range("C1").NumberFormat = "yyyy-mm-dd"
    ValueVarType = VarType(ws.Range("C1").Value)
    Value2VarType = VarType(ws.Range("C1").Value2)
End Sub
"#,
    )];
    let comparison = compare_entry_with_excel(&programs);
    assert!(comparison.differences().is_empty(), "{comparison:?}");
    for run in [&comparison.vm3, &comparison.jit] {
        assert!(run.outcome.unsupported.is_none(), "{run:?}");
        assert!(run.outcome.result.is_ok(), "{run:?}");
        assert_eq!(run.outcome.err.number, 0, "{run:?}");
        let values = run.outcome.result.as_ref().unwrap();
        assert_eq!(
            values[0],
            Canon::StringBytes(
                "R[3]C[2]"
                    .encode_utf16()
                    .flat_map(u16::to_le_bytes)
                    .collect()
            )
        );
        assert_eq!(
            values[1],
            Canon::Raw {
                tag: 11,
                bytes: [255, 255, 0, 0, 0, 0, 0, 0],
                reserved: [0, 0, 0],
            }
        );
        assert_eq!(
            values[2],
            Canon::Raw {
                tag: 3,
                bytes: 2_i32
                    .to_ne_bytes()
                    .into_iter()
                    .chain([0; 4])
                    .collect::<Vec<_>>()
                    .try_into()
                    .unwrap(),
                reserved: [0, 0, 0],
            }
        );
        assert_eq!(
            values[3],
            Canon::Raw {
                tag: 3,
                bytes: 2_i32
                    .to_ne_bytes()
                    .into_iter()
                    .chain([0; 4])
                    .collect::<Vec<_>>()
                    .try_into()
                    .unwrap(),
                reserved: [0, 0, 0],
            }
        );
        assert_eq!(
            values[4],
            Canon::StringBytes("B2:B4".encode_utf16().flat_map(u16::to_le_bytes).collect())
        );
        assert_eq!(
            values[5],
            Canon::StringBytes("A1".encode_utf16().flat_map(u16::to_le_bytes).collect())
        );
        assert_eq!(
            values[6],
            Canon::Raw {
                tag: 5,
                bytes: 3.0_f64.to_ne_bytes(),
                reserved: [0, 0, 0],
            }
        );
        assert_eq!(
            values[7],
            Canon::Raw {
                tag: 3,
                bytes: 7_i32
                    .to_ne_bytes()
                    .into_iter()
                    .chain([0; 4])
                    .collect::<Vec<_>>()
                    .try_into()
                    .unwrap(),
                reserved: [0, 0, 0],
            }
        );
        assert_eq!(
            values[8],
            Canon::Raw {
                tag: 3,
                bytes: 5_i32
                    .to_ne_bytes()
                    .into_iter()
                    .chain([0; 4])
                    .collect::<Vec<_>>()
                    .try_into()
                    .unwrap(),
                reserved: [0, 0, 0],
            }
        );
    }
}
