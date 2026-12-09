//! Debug compilations: statement spans → breakable CalcVBA IR locations, and the variables each
//! procedure can see.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use calcvba_bind::{bind_program, bind_program_with_source_map};
use calcvba_bundle::coreir::CoreStmt;
use calcvba_ir::elaborate::{ElaborateOptions, elaborate, elaborate_with_source_map};
use calcvba_ir::source_map::{
    SourceMap, SourceResolution, SourceRevision, SourceSlot, SourceVariableKind, StatementKind,
    StatementRef, UnboundReason,
};
use calcvba_ir::{BlockId, CalcInst, CalcProgram, FuncId};
use calcvba_symbol::manifest::{
    ModuleAttributes, ModuleKind, ModuleUnit, ProjectKind, SymbolProjectManifest,
};
use calcvba_symbol::provider::TypeLibResolver;

struct NullTypeLibs;

impl TypeLibResolver for NullTypeLibs {
    fn resolve(
        &self,
        _request: &calcvba_com::TypeLibResolveRequest,
    ) -> Option<calcvba_com::TypeLibMetadataBlob> {
        None
    }
}

fn manifest(modules: &[(&str, ModuleKind, &str)]) -> SymbolProjectManifest {
    let mut conditional_constants = BTreeMap::new();
    conditional_constants.insert("DEBUGGING".to_string(), 0);
    SymbolProjectManifest {
        project_name: "Proj".into(),
        project_kind: ProjectKind::Source,
        modules: modules
            .iter()
            .map(|(name, kind, source)| ModuleUnit {
                module_name: (*name).into(),
                module_kind: *kind,
                attributes: ModuleAttributes::named(*name),
                source: (*source).into(),
            })
            .collect(),
        references: Vec::new(),
        reference_projects: Vec::new(),
        conditional_constants,
        conditional_compilation_target: Default::default(),
        codepage: None,
    }
}

fn compile(modules: &[(&str, ModuleKind, &str)]) -> (CalcProgram, SourceMap) {
    let core = bind_program_with_source_map(&manifest(modules), &NullTypeLibs).expect("bind");
    let (program, map) =
        elaborate_with_source_map(&core, &ElaborateOptions::default()).expect("elaborate");
    (program, map.expect("a debug compilation has a source map"))
}

fn module(source: &str) -> (CalcProgram, SourceMap) {
    compile(&[("Mod1", ModuleKind::Procedural, source)])
}

fn func(program: &CalcProgram, name: &str) -> FuncId {
    FuncId(
        program
            .funcs
            .iter()
            .position(|f| f.name.eq_ignore_ascii_case(name))
            .expect("function"),
    )
}

fn texts(map: &SourceMap, source: &str, func: FuncId) -> Vec<String> {
    map.func(func)
        .expect("source function")
        .statements
        .iter()
        .map(|s| source[s.span.start as usize..s.span.end as usize].to_string())
        .collect()
}

fn bound_text(resolution: SourceResolution, source: &str) -> String {
    match resolution {
        SourceResolution::Bound(bound) => {
            source[bound.span.start as usize..bound.span.end as usize].to_string()
        }
        SourceResolution::Unbound(reason) => panic!("unbound: {reason:?}"),
    }
}

const SAMPLE_LINES: &[&str] = &[
    "Option Explicit",
    "Sub Main()",
    "    Dim i As Long, x As Long, y As Long",
    "    x = 1: y = 2",
    "    If x Then",
    "        y = 3 ' three",
    "    ElseIf y Then",
    "        y = 4",
    "    Else",
    "        y = 5",
    "    End If",
    "    For i = 1 To _",
    "      3",
    "        y = y + i",
    "    Next i",
    "    If x Then y = 6 Else y = 7",
    "10  y = 8",
    "    Select Case x",
    "    Case 1",
    "        y = 9",
    "    Case Else",
    "        y = 10",
    "    End Select",
    "    Do While y > 100",
    "        y = y - 1",
    "    Loop",
    "",
    "End Sub",
    "",
];

static SAMPLE: LazyLock<String> = LazyLock::new(|| SAMPLE_LINES.join("\r\n"));

#[test]
fn a_debug_compilation_lowers_the_same_program() {
    let modules = [
        ("Mod1", ModuleKind::Procedural, SAMPLE.as_str()),
        (
            "Class1",
            ModuleKind::Class,
            "Private n As Long\r\nPublic Function Bump(ByVal by As Long) As Long\r\n    Static calls As Long\r\n    calls = calls + 1\r\n    n = n + by\r\n    Bump = n\r\nEnd Function\r\n",
        ),
    ];
    let ordinary = elaborate(&bind_program(&manifest(&modules), &NullTypeLibs).unwrap()).unwrap();
    let (debug, map) = compile(&modules);
    assert_ne!(ordinary, debug);
    assert_eq!(map.funcs.len(), debug.funcs.len());
    assert_eq!(map.unit_name, "Proj");
    // Without the effect-free statements of the lines the VBE stops on, it is the same.
    let mut core = bind_program_with_source_map(&manifest(&modules), &NullTypeLibs).unwrap();
    for proc in &mut core.procs {
        strip_line_stops(&mut proc.body);
    }
    core.source_map = None;
    assert_eq!(ordinary, elaborate(&core).unwrap());
}

/// Drop each `Line` source mark with the effect-free statement after it.
fn strip_line_stops(body: &mut Vec<CoreStmt>) {
    let mut kept = Vec::with_capacity(body.len());
    let mut stmts = std::mem::take(body).into_iter();
    while let Some(mut stmt) = stmts.next() {
        if let CoreStmt::Source(mark) = &stmt
            && mark.kind == StatementKind::Line
        {
            assert!(matches!(stmts.next(), Some(CoreStmt::Eval(_))));
            continue;
        }
        match &mut stmt {
            CoreStmt::If { arms, else_body } => {
                for arm in arms {
                    strip_line_stops(&mut arm.body);
                }
                strip_line_stops(else_body);
            }
            CoreStmt::DoLoop { body, .. }
            | CoreStmt::ForRange { body, .. }
            | CoreStmt::ForEach { body, .. }
            | CoreStmt::With { body, .. } => strip_line_stops(body),
            CoreStmt::Select {
                cases, case_else, ..
            } => {
                for case in cases {
                    strip_line_stops(&mut case.body);
                }
                strip_line_stops(case_else);
            }
            _ => {}
        }
        kept.push(stmt);
    }
    *body = kept;
}

#[test]
fn ordinary_compilations_have_no_source_map() {
    let core = bind_program(
        &manifest(&[("Mod1", ModuleKind::Procedural, SAMPLE.as_str())]),
        &NullTypeLibs,
    )
    .unwrap();
    assert!(core.source_map.is_none());
    let (_, map) = elaborate_with_source_map(&core, &ElaborateOptions::default()).unwrap();
    assert!(map.is_none());
}

#[test]
fn statements_show_their_first_line_and_skip_declarations() {
    // Each stop's span is the text the VBE highlights there: a statement after a colon starts
    // at the colon, one after a line label at the label, and a single-line If's then-part runs
    // to its `Else`.
    let (program, map) = module(SAMPLE.as_str());
    assert_eq!(
        texts(&map, SAMPLE.as_str(), func(&program, "Main")),
        [
            "Sub Main()",
            "x = 1",
            ": y = 2",
            "If x Then",
            "y = 3",
            "ElseIf y Then",
            "y = 4",
            "Else",
            "y = 5",
            "End If",
            "For i = 1 To _\r\n      3",
            "y = y + i",
            "Next i",
            "If x Then",
            "y = 6 Else",
            "y = 7",
            "10  y = 8",
            "Select Case x",
            "Case 1",
            "y = 9",
            "Case Else",
            "y = 10",
            "End Select",
            "Do While y > 100",
            "y = y - 1",
            "Loop",
            "Do While y > 100",
            "End Sub",
        ]
    );
}

#[test]
fn each_statement_entry_is_the_block_its_stmt_boundary_begins() {
    let (program, map) = module(SAMPLE.as_str());
    let main = func(&program, "Main");
    let source = map.func(main).unwrap();
    for (index, statement) in source.statements.iter().enumerate() {
        let block = &program.funcs[main.0].blocks[statement.entry.0];
        assert!(
            matches!(block.instrs.first(), Some(CalcInst::StmtBoundary { .. })),
            "statement {index} entry {:?} starts with {:?}",
            statement.entry,
            block.instrs.first()
        );
        assert_eq!(
            map.statement_entered_at(main, statement.entry),
            Some(StatementRef {
                func: main,
                statement: index as u32
            })
        );
    }
    // The epilogue (block 1) and the entry block hold no source statement.
    assert_eq!(map.statement_of_block(main, BlockId(1)), None);
    assert_eq!(map.statement_entered_at(main, BlockId(0)), None);
}

#[test]
fn compiler_generated_procedures_and_prologues_are_not_breakable() {
    let source = "Dim g(1 To 3) As Long\r\nSub Main()\r\n    Dim a(1 To 2) As Long\r\n    a(1) = 5\r\nEnd Sub\r\n";
    let (program, map) = module(source);
    let main = func(&program, "Main");
    assert_eq!(
        texts(&map, source, main),
        ["Sub Main()", "a(1) = 5", "End Sub"]
    );
    let init = program.global_initializer.expect("global initializer");
    assert!(map.func(init).is_none());
    // The prologue allocation of `a` runs before the first statement and belongs to none.
    let first = map.func(main).unwrap().statements[0].entry;
    let prologue_blocks: Vec<_> = (0..program.funcs[main.0].blocks.len())
        .filter(|&b| b != first.0 && map.statement_of_block(main, BlockId(b)).is_none())
        .collect();
    assert!(!prologue_blocks.is_empty());
}

#[test]
fn a_call_site_block_belongs_to_the_calling_statement() {
    let source = "Sub Main()\r\n    Dim r As Long\r\n    r = 1\r\n    r = Twice(r) + 1\r\nEnd Sub\r\nFunction Twice(ByVal v As Long) As Long\r\n    Twice = v * 2\r\nEnd Function\r\n";
    let (program, map) = module(source);
    let main = func(&program, "Main");
    let twice = func(&program, "Twice");
    let call_blocks: Vec<BlockId> = program.funcs[main.0]
        .blocks
        .iter()
        .filter(|b| {
            b.instrs
                .iter()
                .any(|i| matches!(i, CalcInst::CallProc { proc, .. } if *proc == twice))
        })
        .map(|b| b.id)
        .collect();
    assert_eq!(call_blocks.len(), 1);
    let at = map.statement_of_block(main, call_blocks[0]).unwrap();
    let span = map.statement(at).unwrap().span;
    assert_eq!(
        &source[span.start as usize..span.end as usize],
        "r = Twice(r) + 1"
    );
    let (start, end) = map.positions(span).unwrap();
    assert_eq!((start.line, start.column, end.line), (4, 5, 4));
}

#[test]
fn line_breakpoints_resolve_to_a_statement_or_say_why_not() {
    let (_, map) = module(SAMPLE.as_str());
    let revision = SourceRevision::of(SAMPLE.as_str());
    let line = |n| map.resolve_line("mod1", revision, n);
    // Two statements on one line: the first.
    assert_eq!(bound_text(line(4), SAMPLE.as_str()), "x = 1");
    // A block header, a statement with a trailing comment, a continued line.
    assert_eq!(bound_text(line(5), SAMPLE.as_str()), "If x Then");
    assert_eq!(bound_text(line(6), SAMPLE.as_str()), "y = 3");
    assert_eq!(
        bound_text(line(13), SAMPLE.as_str()),
        "For i = 1 To _\r\n      3"
    );
    // A single-line If: its header.
    assert_eq!(bound_text(line(16), SAMPLE.as_str()), "If x Then");
    // A line label with a statement: the VBE highlights the label too.
    assert_eq!(bound_text(line(17), SAMPLE.as_str()), "10  y = 8");
    // The lines the VBE stops on that run nothing themselves.
    for (n, text) in [
        (2, "Sub Main()"),
        (7, "ElseIf y Then"),
        (9, "Else"),
        (11, "End If"),
        (15, "Next i"),
        (19, "Case 1"),
        (21, "Case Else"),
        (23, "End Select"),
        (26, "Loop"),
        (28, "End Sub"),
    ] {
        assert_eq!(bound_text(line(n), SAMPLE.as_str()), text, "line {n}");
    }
    for unbound in [1, 3, 27] {
        assert_eq!(
            line(unbound),
            SourceResolution::Unbound(UnboundReason::NoExecutableStatement),
            "line {unbound}"
        );
    }
    assert_eq!(
        line(0),
        SourceResolution::Unbound(UnboundReason::LineOutOfRange { lines: 29 })
    );
    assert_eq!(
        line(30),
        SourceResolution::Unbound(UnboundReason::LineOutOfRange { lines: 29 })
    );
    assert_eq!(
        map.resolve_line("Mod2", revision, 4),
        SourceResolution::Unbound(UnboundReason::UnknownModule)
    );
    let edited = SAMPLE.replace("y = 3", "y = 4");
    assert_eq!(
        map.resolve_line("Mod1", SourceRevision::of(&edited), 4),
        SourceResolution::Unbound(UnboundReason::RevisionMismatch { compiled: revision })
    );
    match line(4) {
        SourceResolution::Bound(bound) => {
            assert_eq!((bound.start.line, bound.start.column), (4, 5));
            assert_eq!((bound.end.line, bound.end.column), (4, 10));
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_statement_breakpoint_picks_one_of_several_statements_on_a_line() {
    let (_, map) = module(SAMPLE.as_str());
    let revision = SourceRevision::of(SAMPLE.as_str());
    let second = SAMPLE.find("y = 2").unwrap() as u32;
    assert_eq!(
        bound_text(
            map.resolve_offset("Mod1", revision, second + 2),
            SAMPLE.as_str()
        ),
        ": y = 2"
    );
    let inner = SAMPLE.find("y = 7").unwrap() as u32;
    assert_eq!(
        bound_text(map.resolve_offset("Mod1", revision, inner), SAMPLE.as_str()),
        "y = 7"
    );
    // The colon before a statement is the start of its highlight.
    let colon = SAMPLE.find(": y = 2").unwrap() as u32;
    assert_eq!(
        bound_text(map.resolve_offset("Mod1", revision, colon), SAMPLE.as_str()),
        ": y = 2"
    );
    let indent = SAMPLE.find("    x = 1").unwrap() as u32;
    assert_eq!(
        map.resolve_offset("Mod1", revision, indent),
        SourceResolution::Unbound(UnboundReason::NoExecutableStatement)
    );
}

#[test]
fn inactive_conditional_branches_are_reported_as_inactive() {
    let source = "Sub Main()\r\n    Dim x As Long\r\n#If DEBUGGING Then\r\n    x = 1\r\n#Else\r\n    x = 2\r\n#End If\r\nEnd Sub\r\n";
    let (program, map) = module(source);
    assert_eq!(
        texts(&map, source, func(&program, "Main")),
        ["Sub Main()", "x = 2", "End Sub"]
    );
    let revision = SourceRevision::of(source);
    for line in [3, 4, 5, 7] {
        assert_eq!(
            map.resolve_line("Mod1", revision, line),
            SourceResolution::Unbound(UnboundReason::InactiveCode),
            "line {line}"
        );
    }
    assert_eq!(
        bound_text(map.resolve_line("Mod1", revision, 6), source),
        "x = 2"
    );
}

#[test]
fn procedures_record_their_spans_and_visible_variables() {
    let module_source = "Public total As Long\r\nPrivate hidden As String\r\nConst LIMIT = 3\r\n\r\nPublic Function Grow(ByVal by As Long, Optional label As String) As Long\r\n    Dim i As Long\r\n    Static calls As Long\r\n    calls = calls + 1\r\n    undeclared = by\r\n    Grow = by + undeclared\r\nEnd Function\r\n";
    let class_source =
        "Private n As Long\r\nPublic Sub Add(ByVal by As Long)\r\n    n = n + by\r\nEnd Sub\r\n";
    let modules = [
        ("Mod1", ModuleKind::Procedural, module_source),
        ("Class1", ModuleKind::Class, class_source),
    ];
    let (program, map) = compile(&modules);
    let grow = map.func(func(&program, "Grow")).unwrap();
    let span = grow.proc.header;
    assert_eq!(
        &module_source[span.start as usize..span.end as usize],
        "Public Function Grow(ByVal by As Long, Optional label As String) As Long"
    );
    let end = grow.proc.end.unwrap();
    assert_eq!(
        &module_source[end.start as usize..end.end as usize],
        "End Function"
    );
    let variables: Vec<(&str, SourceVariableKind)> = grow
        .proc
        .variables
        .iter()
        .map(|v| (v.name.as_str(), v.kind))
        .collect();
    assert_eq!(
        variables,
        [
            ("by", SourceVariableKind::Parameter),
            ("label", SourceVariableKind::Parameter),
            ("i", SourceVariableKind::Local),
            ("undeclared", SourceVariableKind::Implicit),
            ("calls", SourceVariableKind::Static),
            ("Grow", SourceVariableKind::Result),
        ]
    );
    let grow_func = &program.funcs[func(&program, "Grow").0];
    for variable in &grow.proc.variables {
        match variable.slot {
            SourceSlot::Local(local) => {
                assert!(local < grow_func.locals.len(), "{variable:?}")
            }
            SourceSlot::Global(global) => {
                assert!(program.globals[global].name.ends_with("#calls"))
            }
        }
    }
    assert_eq!(
        grow_func.return_local.map(|l| SourceSlot::Local(l.0)),
        Some(grow.proc.variables[5].slot)
    );

    let add = map.func(func(&program, "Add")).unwrap();
    let variables: Vec<(&str, SourceVariableKind)> = add
        .proc
        .variables
        .iter()
        .map(|v| (v.name.as_str(), v.kind))
        .collect();
    assert_eq!(
        variables,
        [
            ("Me", SourceVariableKind::Me),
            ("by", SourceVariableKind::Parameter)
        ]
    );
    assert_eq!(map.func(func(&program, "Add")).unwrap().module(), 1);

    let module_variables: Vec<(u32, &str)> = map
        .module_variables
        .iter()
        .map(|(module, v)| (*module, v.name.as_str()))
        .collect();
    assert_eq!(module_variables, [(0, "total"), (0, "hidden")]);
    for (_, variable) in &map.module_variables {
        let SourceSlot::Global(global) = variable.slot else {
            panic!("{variable:?}")
        };
        assert!(
            program.globals[global]
                .name
                .eq_ignore_ascii_case(&variable.name)
        );
    }
    assert_eq!(map.modules[0].revision, SourceRevision::of(module_source));
    assert_eq!(map.modules[1].name, "Class1");
}

#[test]
fn a_module_renamed_by_its_vb_name_keeps_its_own_text_revision() {
    // cvr1 finding 8: the module's text, not the compiler's preprocessed copy, gives the
    // revision a breakpoint request carries.
    let source = "Attribute VB_Name = \"LogicalName\"\r\nSub Main()\r\n    Dim x As Long\r\n#If DEBUGGING Then\r\n    x = 1\r\n#Else\r\n    x = 2\r\n#End If\r\nEnd Sub\r\n";
    let (_, map) = compile(&[("FileName", ModuleKind::Procedural, source)]);
    let revision = SourceRevision::of(source);
    assert_eq!(map.modules[0].revision, revision);
    let name = map.modules[0].name.clone();
    assert_eq!(
        bound_text(map.resolve_line(&name, revision, 7), source),
        "x = 2"
    );
}

#[test]
fn a_module_the_compiler_rewrites_keeps_its_own_text_in_the_map() {
    // The compiler's own Scripting.Dictionary rewrite must not leak into the module's revision
    // or its statement spans.
    let source = "Sub Main()\r\n    Dim d As Object\r\n    Set d = CreateObject(\"Scripting.Dictionary\")\r\n    d.Add \"k\", 1\r\nEnd Sub\r\n";
    let (program, map) = module(source);
    assert_eq!(map.modules[0].revision, SourceRevision::of(source));
    assert_eq!(
        texts(&map, source, func(&program, "Main")),
        [
            "Sub Main()",
            "Set d = CreateObject(\"Scripting.Dictionary\")",
            "d.Add \"k\", 1",
            "End Sub"
        ]
    );
}
