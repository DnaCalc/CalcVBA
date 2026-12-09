//! The debug runtime against what Excel's VBE showed (Excel 16.0 build 20625, VBE 7.01,
//! observed by lane vbe1 on 2026-12-09 through the visible VBE; answers in
//! `~/codex-runs/jzs1/windows-answers/jzs1-answers.md`). The probe modules are the ones the
//! VBE ran, with their `Attribute VB_Name` line dropped so line numbers are the VBE's.
//! `ThisWorkbook` is replaced by a project object of class `Book`, declared on the probe's
//! blank line 3.

use calcvba_hal::HostPolicy;
use calcvba_hal::adapters::null::NullHostServices;
use calcvba_ir::source_map::{SourceResolution, SourceRevision, UnboundReason};
use calcvba_runtime::Variant;
use calcvba_symbol::manifest::ModuleKind;
use calcvba_vm3::Vm3;
use calcvba_vm3::debug::{CodeLocation, DebugOutcome, DebugStep, DebugStop, StopReason};

use calcvba_vm3::debug::ErrorTrapping;

use calcvba_vm3::debug::DebugResume;

use super::debug_runtime::{Compiled, compile, finished, host, long, printing_host, read, stopped};

/// DbgStep.bas as the VBE showed it (line 1 is `Option Explicit`).
const DBG_STEP: &[&str] = &[
    "Option Explicit",
    "Private counter As Long",
    "Private wb As New Book",
    "Sub StepMain()",
    "    Dim i As Long, x As Long, y As Long",
    "    x = 1: y = 2",
    "    If x Then",
    "        y = 3",
    "    ElseIf y Then",
    "        y = 4",
    "    Else",
    "        y = 5",
    "    End If",
    "    For i = 1 To _",
    "      2",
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
    "    Do While y > 8",
    "        y = y - 1",
    "    Loop",
    "    Do",
    "        y = y + 1",
    "    Loop Until y > 9",
    "    While y > 9",
    "        y = y - 1",
    "    Wend",
    "    With wb",
    "        y = Len(.Name)",
    "    End With",
    "    y = Twice(y) + Twice(1)",
    "    Bump",
    "    Debug.Print y",
    "End Sub",
    "",
    "Function Twice(ByVal v As Long) As Long",
    "    Static calls As Long",
    "    calls = calls + 1",
    "    Twice = v * 2",
    "End Function",
    "",
    "Sub Bump()",
    "    counter = counter + 1",
    "End Sub",
    "",
    "Sub StopProbe()",
    "    Dim a As Long",
    "    a = 1",
    "    Stop",
    "    a = 2",
    "    Debug.Assert a = 3",
    "    a = 4",
    "    Debug.Assert a = 4",
    "    Debug.Print \"StopProbe done\"; a",
    "End Sub",
    "",
    "Sub ErrOuter()",
    "    On Error GoTo h",
    "    ErrInner",
    "    Exit Sub",
    "h:",
    "    Debug.Print \"handled \"; Err.Number",
    "End Sub",
    "",
    "Sub ErrInner()",
    "    Dim z As Long",
    "    z = 1 / 0",
    "    Debug.Print \"after\"; z",
    "End Sub",
    "",
    "Sub ErrUnhandled()",
    "    ErrInner",
    "    Debug.Print \"ErrUnhandled done\"",
    "End Sub",
    "",
    "Sub Recurse(ByVal n As Long)",
    "    If n > 0 Then",
    "        Recurse n - 1",
    "    End If",
    "    Debug.Print \"Recurse\"; n",
    "End Sub",
    "",
    "Sub Pad1()",
    "End Sub",
    "Sub Pad2()",
    "End Sub",
    "",
    "Sub ErrClass(): Dim c As New DbgErrClass: Debug.Print c.Divide(1, 0): End Sub",
    "",
];

/// DbgErrClass.cls (Q5f).
const DBG_ERR_CLASS: &str = "Public Function Divide(a As Long, b As Long) As Long\r\n    Divide = a \\ b\r\nEnd Function\r\n";

fn dbg_step() -> (Compiled, String) {
    let source = DBG_STEP.join("\r\n");
    let compiled = compile(&[
        ("DbgStep", ModuleKind::Procedural, source.as_str()),
        ("Book", ModuleKind::Class, "Public Name As String\r\n"),
        ("DbgErrClass", ModuleKind::Class, DBG_ERR_CLASS),
    ]);
    (compiled, source)
}

/// The line a stop's highlight starts on and the highlighted source text.
fn highlight(compiled: &Compiled, stop: &DebugStop) -> (u32, String) {
    let text = compiled.stop_text(stop);
    let statement = compiled
        .map
        .statement_of_block(stop.at.func, stop.at.block)
        .and_then(|at| compiled.map.statement(at))
        .unwrap();
    let (start, _) = compiled.map.positions(statement.span).unwrap();
    (start.line, text)
}

fn trace(
    compiled: &Compiled,
    vm: &mut Vm3<'_>,
    first: DebugOutcome,
    step: DebugStep,
) -> Vec<(u32, String)> {
    let mut seen = Vec::new();
    let mut outcome = first;
    while let DebugOutcome::Stopped(stop) = outcome {
        seen.push(highlight(compiled, &stop));
        assert!(seen.len() < 200, "runaway trace {seen:?}");
        outcome = vm.debug_resume(step).unwrap();
    }
    seen
}

fn expect(list: &[(u32, &str)]) -> Vec<(u32, String)> {
    list.iter()
        .map(|(line, text)| (*line, text.to_string()))
        .collect()
}

fn line_breakpoint(compiled: &Compiled, source: &str, line: u32) -> CodeLocation {
    match compiled
        .map
        .resolve_line("DbgStep", SourceRevision::of(source), line)
    {
        SourceResolution::Bound(bound) => CodeLocation {
            unit: 0,
            func: bound.at.func,
            block: bound.entry,
        },
        other => panic!("line {line}: {other:?}"),
    }
}

/// Q1: F8 from the caret in StepMain until it ends stops 49 times.
#[test]
fn step_into_stops_where_the_vbe_stops() {
    let (compiled, _) = dbg_step();
    let host = NullHostServices::new(HostPolicy::default());
    let mut vm = Vm3::link(&[&compiled.program], &host).unwrap();
    vm.enable_debugging(&[Some(&compiled.map)]).unwrap();
    let first = vm
        .debug_call(0, compiled.func("StepMain"), Vec::new(), DebugStep::Into)
        .unwrap();
    let twice = [
        (43, "Function Twice(ByVal v As Long) As Long"),
        (45, "calls = calls + 1"),
        (46, "Twice = v * 2"),
        (47, "End Function"),
    ];
    let mut expected = vec![
        (4, "Sub StepMain()"),
        (6, "x = 1"),
        (6, ": y = 2"),
        (7, "If x Then"),
        (8, "y = 3"),
        (13, "End If"),
        (14, "For i = 1 To _\r\n      2"),
        (16, "y = y + i"),
        (17, "Next i"),
        (16, "y = y + i"),
        (17, "Next i"),
        (18, "If x Then"),
        (18, "y = 6 Else"),
        (19, "10  y = 8"),
        (20, "Select Case x"),
        (21, "Case 1"),
        (22, "y = 9"),
        (25, "End Select"),
        (26, "Do While y > 8"),
        (27, "y = y - 1"),
        (28, "Loop"),
        (26, "Do While y > 8"),
        (29, "Do"),
        (30, "y = y + 1"),
        (31, "Loop Until y > 9"),
        (30, "y = y + 1"),
        (31, "Loop Until y > 9"),
        (32, "While y > 9"),
        (33, "y = y - 1"),
        (34, "Wend"),
        (32, "While y > 9"),
        (35, "With wb"),
        (36, "y = Len(.Name)"),
        (37, "End With"),
        (38, "y = Twice(y) + Twice(1)"),
    ];
    expected.extend(twice);
    expected.extend(twice);
    expected.extend([
        (39, "Bump"),
        (49, "Sub Bump()"),
        (50, "counter = counter + 1"),
        (51, "End Sub"),
        (40, "Debug.Print y"),
        (41, "End Sub"),
    ]);
    assert_eq!(expected.len(), 49);
    assert_eq!(
        trace(&compiled, &mut vm, first, DebugStep::Into),
        expect(&expected)
    );
}

/// Q2a and Q2b: Step Over from the two-call line, and Step Out of the first call.
#[test]
fn step_over_and_step_out_land_where_the_vbe_lands() {
    let (compiled, source) = dbg_step();
    let host = NullHostServices::new(HostPolicy::default());
    let mut vm = Vm3::link(&[&compiled.program], &host).unwrap();
    vm.enable_debugging(&[Some(&compiled.map)]).unwrap();
    assert!(vm.set_breakpoint(line_breakpoint(&compiled, &source, 38)));
    let main = compiled.func("StepMain");

    let stop = stopped(
        vm.debug_call(0, main, Vec::new(), DebugStep::Continue)
            .unwrap(),
    );
    assert_eq!(
        highlight(&compiled, &stop),
        (38, "y = Twice(y) + Twice(1)".into())
    );
    let stop = stopped(vm.debug_resume(DebugStep::Over).unwrap());
    assert_eq!(highlight(&compiled, &stop), (39, "Bump".into()));
    let stop = stopped(vm.debug_resume(DebugStep::Over).unwrap());
    assert_eq!(highlight(&compiled, &stop), (40, "Debug.Print y".into()));
    finished(vm.debug_resume(DebugStep::Continue).unwrap());

    stopped(
        vm.debug_call(0, main, Vec::new(), DebugStep::Continue)
            .unwrap(),
    );
    let mut into = Vec::new();
    for _ in 0..3 {
        let stop = stopped(vm.debug_resume(DebugStep::Into).unwrap());
        into.push(highlight(&compiled, &stop));
    }
    assert_eq!(
        into,
        expect(&[
            (43, "Function Twice(ByVal v As Long) As Long"),
            (45, "calls = calls + 1"),
            (46, "Twice = v * 2"),
        ])
    );
    // The rest of line 38, the second call included, runs without stopping.
    let out = vm.debug_resume(DebugStep::Out).unwrap();
    assert_eq!(
        trace(&compiled, &mut vm, out, DebugStep::Into),
        expect(&[
            (39, "Bump"),
            (49, "Sub Bump()"),
            (50, "counter = counter + 1"),
            (51, "End Sub"),
            (40, "Debug.Print y"),
            (41, "End Sub"),
        ])
    );
}

/// Q2c: Step Out of the innermost recursion stops on the caller's `End If`.
#[test]
fn step_out_of_a_recursive_call_stops_on_the_callers_next_line() {
    let (compiled, source) = dbg_step();
    let host = NullHostServices::new(HostPolicy::default());
    let mut vm = Vm3::link(&[&compiled.program], &host).unwrap();
    vm.enable_debugging(&[Some(&compiled.map)]).unwrap();
    assert!(vm.set_breakpoint(line_breakpoint(&compiled, &source, 87)));
    let recurse = compiled.func("Recurse");
    let n = |vm: &Vm3<'_>| long(read(vm, &compiled, &vm.debug_frames()[0], "n"));

    let stop = stopped(
        vm.debug_call(0, recurse, vec![Variant::from_i32(2)], DebugStep::Continue)
            .unwrap(),
    );
    assert_eq!(highlight(&compiled, &stop).0, 87);
    assert_eq!(n(&vm), 0);
    let stop = stopped(vm.debug_resume(DebugStep::Out).unwrap());
    assert_eq!(highlight(&compiled, &stop), (86, "End If".into()));
    assert_eq!(n(&vm), 1);
    let stop = stopped(vm.debug_resume(DebugStep::Over).unwrap());
    assert_eq!(
        highlight(&compiled, &stop),
        (87, "Debug.Print \"Recurse\"; n".into())
    );
    assert_eq!(n(&vm), 1);
    let stop = stopped(vm.debug_resume(DebugStep::Over).unwrap());
    assert_eq!(highlight(&compiled, &stop), (88, "End Sub".into()));
    assert_eq!(n(&vm), 1);
    vm.debug_abandon();
}

/// Q3: F9 is refused on declarations and accepted on every other line of the procedure; the
/// two lines of a continued statement are one breakpoint.
#[test]
fn breakpoints_go_on_the_lines_the_vbe_accepts() {
    let (compiled, source) = dbg_step();
    let revision = SourceRevision::of(&source);
    let resolve = |line| compiled.map.resolve_line("DbgStep", revision, line);
    for refused in [1, 2, 3, 5, 44] {
        assert_eq!(
            resolve(refused),
            SourceResolution::Unbound(UnboundReason::NoExecutableStatement),
            "line {refused}"
        );
    }
    for accepted in (4..=41).filter(|&line| line != 5) {
        assert!(
            matches!(resolve(accepted), SourceResolution::Bound(_)),
            "line {accepted}: {:?}",
            resolve(accepted)
        );
    }
    assert_eq!(resolve(14), resolve(15));
}

/// Q3: a run with breakpoints on lines 6, 17, 21, 31 and 41 (F5 at each stop).
#[test]
fn line_breakpoints_stop_where_the_vbe_stops() {
    let (compiled, source) = dbg_step();
    let host = NullHostServices::new(HostPolicy::default());
    let mut vm = Vm3::link(&[&compiled.program], &host).unwrap();
    vm.enable_debugging(&[Some(&compiled.map)]).unwrap();
    for line in [6, 17, 21, 31, 41] {
        assert!(vm.set_breakpoint(line_breakpoint(&compiled, &source, line)));
    }
    let first = vm
        .debug_call(
            0,
            compiled.func("StepMain"),
            Vec::new(),
            DebugStep::Continue,
        )
        .unwrap();
    assert_eq!(
        trace(&compiled, &mut vm, first, DebugStep::Continue),
        expect(&[
            (6, "x = 1"),
            (17, "Next i"),
            (17, "Next i"),
            (21, "Case 1"),
            (31, "Loop Until y > 9"),
            (31, "Loop Until y > 9"),
            (41, "End Sub"),
        ])
    );
}

/// Q3b supplement: F8 through loops whose body has no statement.
#[test]
fn stepping_through_loops_without_statements() {
    let source = [
        "Private n As Long",
        "Sub SpinA()",
        "    Do While n = 0",
        "    Loop",
        "End Sub",
        "Sub SpinB()",
        "    Do",
        "    Loop Until n = 1",
        "End Sub",
        "Sub SpinC()",
        "    While n = 0",
        "    Wend",
        "End Sub",
        "Sub SpinD()",
        "    Dim i As Long",
        "    For i = 1 To 2000000000",
        "    Next i",
        "End Sub",
    ]
    .join("\r\n");
    let compiled = compile(&[("DbgSpin", ModuleKind::Procedural, source.as_str())]);
    let host = NullHostServices::new(HostPolicy::default());
    let mut vm = Vm3::link(&[&compiled.program], &host).unwrap();
    vm.enable_debugging(&[Some(&compiled.map)]).unwrap();
    let mut first_five = |name: &str| {
        let mut seen = Vec::new();
        let mut stop = stopped(
            vm.debug_call(0, compiled.func(name), Vec::new(), DebugStep::Into)
                .unwrap(),
        );
        for _ in 0..5 {
            seen.push(highlight(&compiled, &stop).1);
            stop = stopped(vm.debug_resume(DebugStep::Into).unwrap());
        }
        vm.debug_abandon();
        seen
    };
    assert_eq!(
        first_five("SpinA"),
        [
            "Sub SpinA()",
            "Do While n = 0",
            "Loop",
            "Do While n = 0",
            "Loop"
        ]
    );
    assert_eq!(
        first_five("SpinB"),
        [
            "Sub SpinB()",
            "Do",
            "Loop Until n = 1",
            "Loop Until n = 1",
            "Loop Until n = 1"
        ]
    );
    assert_eq!(
        first_five("SpinC"),
        ["Sub SpinC()", "While n = 0", "Wend", "While n = 0", "Wend"]
    );
    assert_eq!(
        first_five("SpinD"),
        [
            "Sub SpinD()",
            "For i = 1 To 2000000000",
            "Next i",
            "Next i",
            "Next i"
        ]
    );
}

#[test]
fn a_breakpoint_on_a_pre_test_loop_stops_at_each_test() {
    let (compiled, source) = dbg_step();
    let host = NullHostServices::new(HostPolicy::default());
    let mut vm = Vm3::link(&[&compiled.program], &host).unwrap();
    vm.enable_debugging(&[Some(&compiled.map)]).unwrap();
    assert!(vm.set_breakpoint(line_breakpoint(&compiled, &source, 26)));
    // A breakpoint on a pre-test loop's line stops at each test of its condition.
    let first = vm
        .debug_call(
            0,
            compiled.func("StepMain"),
            Vec::new(),
            DebugStep::Continue,
        )
        .unwrap();
    let mut reasons = Vec::new();
    let mut outcome = first;
    while let DebugOutcome::Stopped(stop) = outcome {
        reasons.push((stop.reason, highlight(&compiled, &stop).0));
        outcome = vm.debug_resume(DebugStep::Continue).unwrap();
    }
    assert_eq!(
        reasons,
        [(StopReason::Breakpoint, 26), (StopReason::Breakpoint, 26)]
    );
}

/// The value of watch `expression` in the top frame of the stop.
fn top_watch(compiled: &Compiled, vm: &mut Vm3<'_>, expression: &str) -> Variant {
    let frame = vm.debug_frames()[0];
    compiled.watch(vm, &frame, expression)
}

fn string(value: Variant) -> String {
    String::from_utf16(&value.string_units().expect("a String")).unwrap()
}

/// Q5b, Q5d: Break on Unhandled Errors stops where the error was raised, with Err set; F5 or
/// F8 runs that line again and the error comes straight back.
#[test]
fn an_unhandled_error_stops_with_err_set_and_resuming_runs_the_line_again() {
    let (compiled, _) = dbg_step();
    let host = NullHostServices::new(HostPolicy::default());
    let mut vm = Vm3::link(&[&compiled.program], &host).unwrap();
    vm.enable_debugging(&[Some(&compiled.map)]).unwrap();
    vm.set_error_trapping(ErrorTrapping::BreakOnUnhandledErrors)
        .unwrap();
    let stop = stopped(
        vm.debug_call(
            0,
            compiled.func("ErrUnhandled"),
            Vec::new(),
            DebugStep::Continue,
        )
        .unwrap(),
    );
    assert_eq!(stop.reason, StopReason::Error);
    assert_eq!(highlight(&compiled, &stop), (74, "z = 1 / 0".into()));
    assert_eq!(vm.debug_frames().len(), 2);
    assert_eq!(
        top_watch(&compiled, &mut vm, "Err.Number").as_i32(),
        Some(11)
    );
    assert_eq!(
        string(top_watch(&compiled, &mut vm, "Err.Description")),
        "Division by zero"
    );
    for step in [DebugStep::Continue, DebugStep::Into] {
        let again = stopped(vm.debug_resume(step).unwrap());
        assert_eq!(again.reason, StopReason::Error);
        assert_eq!(again.at, stop.at);
    }
    vm.debug_abandon();
}

/// Q5a, Q5c: a handled error does not stop under Break on Unhandled Errors; under Break on All
/// Errors it stops, and F5 runs the line again, so the handler does not run.
#[test]
fn break_on_all_errors_runs_a_handled_errors_line_again() {
    let (compiled, _) = dbg_step();
    let (services, printed) = printing_host();
    let mut vm = Vm3::link(&[&compiled.program], &*services).unwrap();
    vm.enable_debugging(&[Some(&compiled.map)]).unwrap();
    let outer = compiled.func("ErrOuter");
    vm.set_error_trapping(ErrorTrapping::BreakOnUnhandledErrors)
        .unwrap();
    finished(
        vm.debug_call(0, outer, Vec::new(), DebugStep::Continue)
            .unwrap(),
    );
    assert!(printed.take().concat().starts_with("handled"));

    vm.set_error_trapping(ErrorTrapping::BreakOnAllErrors)
        .unwrap();
    let stop = stopped(
        vm.debug_call(0, outer, Vec::new(), DebugStep::Continue)
            .unwrap(),
    );
    assert_eq!(stop.reason, StopReason::Error);
    assert_eq!(highlight(&compiled, &stop), (74, "z = 1 / 0".into()));
    assert_eq!(vm.debug_frames().len(), 2);
    let again = stopped(vm.debug_resume(DebugStep::Continue).unwrap());
    assert_eq!((again.reason, again.at), (StopReason::Error, stop.at));
    vm.debug_abandon();
    assert!(printed.take().is_empty());
}

/// Q5f: an error in a class module stops in the class under Break on All Errors and Break in
/// Class Module; under Break on Unhandled Errors at the caller's statement, the class frame gone.
#[test]
fn a_class_module_error_stops_where_the_error_trapping_option_says() {
    let (compiled, _) = dbg_step();
    let services = NullHostServices::new(HostPolicy::default());
    let run = |trapping| {
        let mut vm = Vm3::link(&[&compiled.program], &services).unwrap();
        vm.enable_debugging(&[Some(&compiled.map)]).unwrap();
        vm.set_error_trapping(trapping).unwrap();
        let (front, log) = host(&compiled, vec![DebugResume::Terminate]);
        vm.set_debug_host(Some(front)).unwrap();
        let _ = vm.invoke_function_values(compiled.func("ErrClass"), Vec::new());
        assert!(vm.debug_take_terminated());
        log.take()
    };
    for trapping in [
        ErrorTrapping::BreakOnAllErrors,
        ErrorTrapping::BreakInClassModule,
    ] {
        assert_eq!(run(trapping), ["Error Divide = a \\ b !11 [2]"]);
    }
    assert_eq!(
        run(ErrorTrapping::BreakOnUnhandledErrors),
        ["Error : Debug.Print c.Divide(1, 0) !11 [1]"]
    );
}

/// Q7f: in a procedure on one line, the `End Sub` stop starts at the colon before it.
#[test]
fn a_one_line_procedures_end_starts_at_its_colon() {
    let (compiled, _) = dbg_step();
    let host = NullHostServices::new(HostPolicy::default());
    let mut vm = Vm3::link(&[&compiled.program], &host).unwrap();
    vm.enable_debugging(&[Some(&compiled.map)]).unwrap();
    let first = vm
        .debug_call(0, compiled.func("Pad1"), Vec::new(), DebugStep::Into)
        .unwrap();
    assert_eq!(
        trace(&compiled, &mut vm, first, DebugStep::Into),
        expect(&[(90, "Sub Pad1()"), (91, "End Sub")])
    );
    let source = "Private other As Long\r\nSub Bump2(): other = other + 1: End Sub\r\n";
    let compiled = compile(&[("DbgWatch2", ModuleKind::Procedural, source)]);
    let mut vm = Vm3::link(&[&compiled.program], &host).unwrap();
    vm.enable_debugging(&[Some(&compiled.map)]).unwrap();
    let first = vm
        .debug_call(0, compiled.func("Bump2"), Vec::new(), DebugStep::Into)
        .unwrap();
    assert_eq!(
        trace(&compiled, &mut vm, first, DebugStep::Into),
        expect(&[
            (2, "Sub Bump2()"),
            (2, ": other = other + 1"),
            (2, ": End Sub")
        ])
    );
}

/// Q4: `Stop`, then a failed `Debug.Assert`; continuing past the Assert does not run it again.
#[test]
fn stop_and_a_failed_assert_stop_as_in_the_vbe() {
    let (compiled, source) = dbg_step();
    let (services, printed) = printing_host();
    let mut vm = Vm3::link(&[&compiled.program], &*services).unwrap();
    vm.enable_debugging(&[Some(&compiled.map)]).unwrap();
    let probe = compiled.func("StopProbe");
    let run = |vm: &mut Vm3<'_>, step: DebugStep| {
        let mut seen = Vec::new();
        let mut outcome = vm
            .debug_call(0, probe, Vec::new(), DebugStep::Continue)
            .unwrap();
        while let DebugOutcome::Stopped(stop) = outcome {
            let (line, text) = highlight(&compiled, &stop);
            seen.push(format!("{:?} {line} {text}", stop.reason));
            // After the first stop, `step` each time.
            outcome = vm
                .debug_resume(if seen.len() == 1 {
                    DebugStep::Continue
                } else {
                    step
                })
                .unwrap();
            if seen.len() > 6 {
                break;
            }
        }
        seen
    };
    assert_eq!(
        run(&mut vm, DebugStep::Continue),
        ["StopStatement 56 Stop", "Assert 58 Debug.Assert a = 3"]
    );
    assert_eq!(printed.take().concat(), "StopProbe done 4 ");
    // F8 after the Assert stop goes to the next line.
    let first = vm
        .debug_call(0, probe, Vec::new(), DebugStep::Continue)
        .unwrap();
    let stop = stopped(first);
    assert_eq!(stop.reason, StopReason::StopStatement);
    let stop = stopped(vm.debug_resume(DebugStep::Continue).unwrap());
    assert_eq!(stop.reason, StopReason::Assert);
    let stop = stopped(vm.debug_resume(DebugStep::Into).unwrap());
    assert_eq!(highlight(&compiled, &stop), (59, "a = 4".into()));
    vm.debug_abandon();

    // A breakpoint on the Assert line stops before it runs, then the failed Assert stops on it.
    assert!(vm.set_breakpoint(line_breakpoint(&compiled, &source, 58)));
    let reasons = |vm: &mut Vm3<'_>, step: DebugStep| {
        let mut seen = Vec::new();
        stopped(
            vm.debug_call(0, probe, Vec::new(), DebugStep::Continue)
                .unwrap(),
        );
        let mut outcome = vm.debug_resume(DebugStep::Continue).unwrap();
        while let DebugOutcome::Stopped(stop) = outcome {
            let (line, _) = highlight(&compiled, &stop);
            seen.push((stop.reason, line));
            if seen.len() == 3 {
                vm.debug_abandon();
                break;
            }
            outcome = vm.debug_resume(step).unwrap();
        }
        seen
    };
    assert_eq!(
        reasons(&mut vm, DebugStep::Continue),
        [(StopReason::Breakpoint, 58), (StopReason::Assert, 58)]
    );
    assert_eq!(
        reasons(&mut vm, DebugStep::Into),
        [
            (StopReason::Breakpoint, 58),
            (StopReason::Assert, 58),
            (StopReason::Step, 59)
        ]
    );
}

/// Q4b: how `Debug.Assert` takes a value that is not Boolean.
#[test]
fn debug_assert_takes_its_argument_as_the_vbe_does() {
    let services = NullHostServices::new(HostPolicy::default());
    for (argument, expected) in [
        ("Null", "stop"),
        ("Empty", "stop"),
        ("0", "stop"),
        ("2", "runs on"),
        ("\"False\"", "stop"),
        ("\"abc\"", "error 13"),
    ] {
        let source = format!(
            "Public after As Long\r\nSub AssertProbe()\r\n    Debug.Assert {argument}\r\n    after = 1\r\nEnd Sub\r\n"
        );
        let compiled = compile(&[("Mod1", ModuleKind::Procedural, source.as_str())]);
        let mut vm = Vm3::link(&[&compiled.program], &services).unwrap();
        vm.enable_debugging(&[Some(&compiled.map)]).unwrap();
        vm.set_error_trapping(ErrorTrapping::BreakOnUnhandledErrors)
            .unwrap();
        let outcome = vm
            .debug_call(
                0,
                compiled.func("AssertProbe"),
                Vec::new(),
                DebugStep::Continue,
            )
            .unwrap();
        let seen = match outcome {
            DebugOutcome::Stopped(stop) if stop.reason == StopReason::Assert => {
                assert_eq!(
                    compiled.stop_text(&stop),
                    format!("Debug.Assert {argument}")
                );
                "stop".to_string()
            }
            DebugOutcome::Stopped(stop) if stop.reason == StopReason::Error => {
                format!("error {}", vm.debug_error().unwrap().code)
            }
            DebugOutcome::Stopped(stop) => panic!("{argument}: {stop:?}"),
            DebugOutcome::Finished(_) => {
                assert_eq!(vm.slot(0).and_then(|v| v.as_i32()), Some(1));
                "runs on".to_string()
            }
        };
        assert_eq!(seen, expected, "Debug.Assert {argument}");
        vm.debug_abandon();
    }
    // `Debug.Assert Nothing` does not compile.
    let manifest = super::debug_runtime::manifest(&[(
        "Mod1",
        ModuleKind::Procedural,
        "Sub AssertProbe()\r\n    Debug.Assert Nothing\r\nEnd Sub\r\n",
    )]);
    let error =
        calcvba_bind::bind_program_with_source_map(&manifest, &super::debug_runtime::NullTypeLibs)
            .unwrap_err();
    assert_eq!(error.to_string(), "Invalid use of object");
}

/// RUN-ON-WINDOWS Q6 (jzs1): the VBE's DbgLocals probe, and a module with a Private variable.
const DBG_LOCALS: &str = "Option Explicit\r\nPrivate modArr(1 To 2) As Variant\r\nPublic modObj As Collection\r\n\r\nSub LocalsProbe()\r\n    Dim v As Variant, s As String, d As Double, arr(0 To 2) As Long, c As Collection, e As Variant\r\n    Dim dt As Date, cur As Currency, b As Boolean, o As Object, nc As New Collection\r\n    v = 1.5: s = \"abc\": d = 2.25: arr(1) = 7\r\n    Set c = New Collection: c.Add 1: c.Add \"two\"\r\n    e = Empty\r\n    dt = #1/2/2003#\r\n    cur = 1.2345\r\n    b = True\r\n    modArr(1) = \"m\"\r\n    Set modObj = c\r\n    Debug.Print LocalsInner(5, s); s\r\nEnd Sub\r\n\r\nFunction LocalsInner(ByVal n As Long, ByRef t As String) As Long\r\n    Static hits As Long\r\n    hits = hits + 1\r\n    t = t & \"!\"\r\n    LocalsInner = n + hits\r\n    Debug.Print \"err:\"; Err.Number; \" n:\"; n\r\nEnd Function\r\n";
const DBG_OTHER: &str = "Option Explicit\r\nPrivate counter As Long\r\n\r\nSub SetCounter()\r\n    counter = 7\r\nEnd Sub\r\n";

/// The Q6 break: a breakpoint on L23 `LocalsInner = n + hits`, LocalsProbe run.
fn locals_break<'h>(
    compiled: &'h Compiled,
    services: &'h dyn calcvba_hal::HostServices,
) -> (Vm3<'h>, calcvba_vm3::debug::DebugFrame) {
    let mut vm = Vm3::link(&[&compiled.program], services).unwrap();
    vm.enable_debugging(&[Some(&compiled.map)]).unwrap();
    let at = match compiled
        .map
        .resolve_line("DbgLocals", SourceRevision::of(DBG_LOCALS), 23)
    {
        SourceResolution::Bound(bound) => CodeLocation {
            unit: 0,
            func: bound.at.func,
            block: bound.entry,
        },
        other => panic!("{other:?}"),
    };
    assert!(vm.set_breakpoint(at));
    vm.debug_call(
        0,
        compiled.func("SetCounter"),
        Vec::new(),
        DebugStep::Continue,
    )
    .unwrap();
    let stop = stopped(
        vm.debug_call(
            0,
            compiled.func("LocalsProbe"),
            Vec::new(),
            DebugStep::Continue,
        )
        .unwrap(),
    );
    assert_eq!(compiled.stop_text(&stop), "LocalsInner = n + hits");
    let frame = vm.debug_frames()[0];
    (vm, frame)
}

fn dbg_locals() -> Compiled {
    compile(&[
        ("DbgLocals", ModuleKind::Procedural, DBG_LOCALS),
        ("DbgOther", ModuleKind::Procedural, DBG_OTHER),
    ])
}

/// Q7a-b: what the Immediate window takes at a break, and what it leaves behind.
#[test]
fn the_immediate_window_follows_the_vbe_rules() {
    use calcvba_bind::frame_code::{FrameCompileError, FrameInput};
    let compiled = dbg_locals();
    let (services, printed) = printing_host();
    let (mut vm, frame) = locals_break(&compiled, &*services);
    let run = |vm: &mut Vm3<'_>, line: &str| -> Vec<String> {
        compiled.immediate(vm, &frame, line).unwrap();
        printed.take()
    };
    assert_eq!(run(&mut vm, "? n + 1"), [" 6 "]);
    assert_eq!(run(&mut vm, "? t"), ["abc!"]);
    assert_eq!(run(&mut vm, "? hits"), [" 1 "]);
    // Option Explicit is not applied to Immediate input: a name not in scope (a local of
    // another procedure, another module's Private) is an implicit Empty.
    assert_eq!(run(&mut vm, "? s"), [""]);
    assert_eq!(run(&mut vm, "? counter"), [""]);
    assert_eq!(run(&mut vm, "? modArr(1)"), ["m"]);
    assert_eq!(run(&mut vm, "? n: ? n + 1"), [" 5 ", " 6 "]);
    assert_eq!(run(&mut vm, "n = 10"), Vec::<String>::new());
    assert_eq!(run(&mut vm, "? n"), [" 10 "]);
    // Declarations and Debug.Assert are refused.
    for line in [
        "Dim q As Long",
        "Debug.Assert n = 0",
        "n = 1: Dim q As Long",
    ] {
        match compiled.in_frame(&frame, FrameInput::Immediate(line)) {
            Err(FrameCompileError::Compile(error)) => {
                assert_eq!(error.message, "Invalid in Immediate pane", "{line}");
            }
            other => panic!("{line}: {other:?}"),
        }
    }
    // A failed line prints nothing and leaves its error in Err, for the procedure too.
    let failed = compiled.immediate(&mut vm, &frame, "? 1 / 0").unwrap_err();
    assert!(failed.to_string().contains("11"), "{failed}");
    assert_eq!(printed.take(), Vec::<String>::new());
    assert_eq!(run(&mut vm, "? Err.Number"), [" 11 "]);
    finished(vm.debug_resume(DebugStep::Continue).unwrap());
    assert_eq!(printed.take(), ["err: 11  n: 10 ", " 11 abc!"]);
}

/// Q7b: `End` in the Immediate window ends the run at once. (The VBE resets the project too:
/// the host's reset, as for Terminate; dc-gp951 owns `End`'s reset in the VM.)
#[test]
fn end_in_the_immediate_window_ends_the_run() {
    let compiled = dbg_locals();
    let (services, printed) = printing_host();
    let (mut vm, frame) = locals_break(&compiled, &*services);
    let ended = compiled.immediate(&mut vm, &frame, "End").unwrap_err();
    assert!(matches!(ended, calcvba_vm3::Vm3Error::Halted), "{ended}");
    assert!(vm.debug_stopped().is_none());
    assert!(vm.debug_take_terminated());
    // Nothing after the stop ran.
    assert_eq!(printed.take(), Vec::<String>::new());
    let (vm2, frame) = locals_break(&compiled, &*services);
    let mut vm = vm2;
    // A called procedure's `End` ends it too.
    compiled
        .immediate(&mut vm, &frame, "SetCounter: End: ? 1")
        .unwrap_err();
    assert!(vm.debug_stopped().is_none());
    assert_eq!(printed.take(), Vec::<String>::new());
}

/// DbgWatch.bas (Q7e).
const DBG_WATCH: &str = "Public total As Long\r\nSub WatchMain()\r\n    Dim i As Long\r\n    For i = 1 To 5\r\n        total = total + i\r\n    Next i\r\n    total = total * 2\r\nEnd Sub\r\n";

/// Q7 after Reset, in design mode: the Immediate window runs input in no procedure. A Public
/// procedure runs (`? Twice(2)` prints ` 4`); DbgStep's Private `counter`, even with DbgStep's
/// pane active, and LocalsInner's Static `hits` are implicit Empty (`? counter` and `? hits`
/// print an empty line, `? Len(counter)` prints ` 0`). Q7f: a watch on the Public `total` reads
/// `0 | Long` in design mode and the value a finished run left. Q2c: `Recurse 2` typed in the
/// Immediate window stops at Recurse's breakpoint, the input's own frame below it.
#[test]
fn the_immediate_window_and_watches_run_in_design_mode() {
    use calcvba_bind::frame_code::{FrameCompileError, FrameInput};
    let source = DBG_STEP.join("\r\n");
    let compiled = compile(&[
        ("DbgStep", ModuleKind::Procedural, source.as_str()),
        ("Book", ModuleKind::Class, "Public Name As String\r\n"),
        ("DbgErrClass", ModuleKind::Class, DBG_ERR_CLASS),
        ("DbgLocals", ModuleKind::Procedural, DBG_LOCALS),
        ("DbgWatch", ModuleKind::Procedural, DBG_WATCH),
    ]);
    let (services, printed) = printing_host();
    let mut vm = Vm3::link(&[&compiled.program], &*services).unwrap();
    vm.enable_debugging(&[Some(&compiled.map)]).unwrap();
    let run = |vm: &mut Vm3<'_>, line: &str| -> Vec<String> {
        let code = compiled
            .in_project(FrameInput::Immediate(line))
            .unwrap_or_else(|error| panic!("{line}: {error:?}"));
        assert!(vm.debug_execute_idle(0, code, None).unwrap().is_none());
        printed.take()
    };
    assert_eq!(run(&mut vm, "? Twice(2)"), [" 4 "]);
    assert_eq!(run(&mut vm, "? counter"), [""]);
    assert_eq!(run(&mut vm, "? hits"), [""]);
    assert_eq!(run(&mut vm, "? Len(counter)"), [" 0 "]);
    assert_eq!(run(&mut vm, "? modObj Is Nothing"), ["True"]);
    match compiled.in_project(FrameInput::Immediate("Dim q As Long")) {
        Err(FrameCompileError::Compile(error)) => {
            assert_eq!(error.message, "Invalid in Immediate pane");
        }
        other => panic!("{other:?}"),
    }
    let watch = |vm: &mut Vm3<'_>| -> Variant {
        let code = compiled.in_project(FrameInput::Watch("total")).unwrap();
        vm.debug_execute_idle(0, code, None)
            .unwrap()
            .expect("a watch value")
    };
    let total = watch(&mut vm);
    assert_eq!(total.vtype(), calcvba_runtime::variant::VarType::Long);
    assert_eq!(total.as_i32(), Some(0));
    assert_eq!(run(&mut vm, "WatchMain"), Vec::<String>::new());
    assert_eq!(watch(&mut vm).as_i32(), Some(30));
    // Q2c from the Immediate window in design mode: Recurse stops at its breakpoint at each
    // depth, over Recurse's frames and the input's.
    assert!(vm.set_breakpoint(line_breakpoint(&compiled, &source, 87)));
    let (front, log) = host(&compiled, Vec::new());
    let code = compiled
        .in_project(FrameInput::Immediate("Recurse 2"))
        .unwrap();
    assert!(
        vm.debug_execute_idle(0, code, Some(front))
            .unwrap()
            .is_none()
    );
    assert_eq!(
        *log.borrow(),
        [
            "Breakpoint Debug.Print \"Recurse\"; n [4]",
            "Breakpoint Debug.Print \"Recurse\"; n [3]",
            "Breakpoint Debug.Print \"Recurse\"; n [2]",
        ]
    );
    assert_eq!(printed.take(), ["Recurse 0 ", "Recurse 1 ", "Recurse 2 "]);
    // Without a front end nothing stops.
    assert_eq!(run(&mut vm, "Recurse 0"), ["Recurse 0 "]);
}
