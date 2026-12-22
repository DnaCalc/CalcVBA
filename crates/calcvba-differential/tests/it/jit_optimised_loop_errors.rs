//! Errors raised inside loops the JIT keeps in registers: the same error, `Err` state, `Erl`
//! and variable values as VM3, at the same statement. Each case checks both engines against the
//! expected text and compares their whole outcome (every variable of `Main` included).

use calcvba_differential::{Canon, Executor, canon, run};
use calcvba_runtime::Variant;

/// Run `source` (its first Public variable `r` holds the answer) on both engines.
fn check(label: &str, source: &str, expected: &str) {
    let vm3 = run(Executor::Vm3, source);
    let jit = run(Executor::Jit, source);
    for (engine, outcome) in [("vm3", &vm3), ("jit", &jit)] {
        assert!(
            outcome.unsupported.is_none(),
            "{label} on {engine}: {:?}",
            outcome.unsupported
        );
        let values = outcome
            .result
            .as_ref()
            .unwrap_or_else(|error| panic!("{label} on {engine}: {error}"));
        let want: Canon = canon(&Variant::from_string(expected));
        assert_eq!(values.first(), Some(&want), "{label} on {engine}");
    }
    assert_eq!(vm3.result, jit.result, "{label}: variables");
    assert_eq!(vm3.err, jit.err, "{label}: Err");
}

/// Run a source whose `Main` ends in an unhandled error on both engines.
fn check_unhandled(label: &str, source: &str, number: i32) {
    let vm3 = run(Executor::Vm3, source);
    let jit = run(Executor::Jit, source);
    for (engine, outcome) in [("vm3", &vm3), ("jit", &jit)] {
        assert!(outcome.unsupported.is_none(), "{label} on {engine}");
        assert!(outcome.result.is_err(), "{label} on {engine} finished");
        assert_eq!(outcome.err.number, number, "{label} on {engine}");
    }
    assert_eq!(vm3.err, jit.err, "{label}: Err");
}

#[test]
fn overflow_reaches_the_handler_with_the_loop_variables_and_line() {
    check(
        "Long sum",
        "\
Public r As String
Sub Main()
    Dim i As Long, acc As Long, hits As Long
    On Error GoTo Failed
10  acc = 2147483600
20  For i = 1 To 20
30      acc = acc + i
40      hits = hits + 1
50  Next i
    r = r & \"|end \" & i & \" \" & acc & \" \" & hits
    Exit Sub
Failed:
    r = r & Err.Number & \" \" & Err.Description & \" at \" & Erl & \" i=\" & i & \" acc=\" & acc
    acc = 0
    Resume Next
End Sub
",
        "6 Overflow at 30 i=10 acc=2147483645|end 21 155 20",
    );
}

#[test]
fn resume_next_keeps_the_target_of_a_failed_assignment() {
    check(
        "Integer product",
        "\
Public r As String
Sub Main()
    Dim i As Integer, p As Integer, fails As Integer
    On Error Resume Next
    p = 1
    For i = 1 To 10
        p = p * i
        If Err.Number <> 0 Then
            fails = fails + 1
            r = r & Err.Number & \"@\" & i & \";\"
            Err.Clear
        End If
    Next i
    r = r & p & \" \" & fails & \" \" & i
End Sub
",
        "6@8;6@9;6@10;5040 3 11",
    );
}

#[test]
fn division_and_mod_faults_in_a_loop() {
    check(
        "division",
        "\
Public r As String
Sub Main()
    Dim i As Long, q As Long, low As Long
    On Error GoTo Failed
    low = -2147483647 - 1
    For i = -2 To 1
100     q = 1000 \\ i
110     q = q + 1000 Mod i
120     q = low \\ i
130     q = low Mod i
    Next i
    r = r & \"q=\" & q
    Exit Sub
Failed:
    r = r & Err.Number & \"@\" & Erl & \" i=\" & i & \" q=\" & q & \";\"
    Resume Next
End Sub
",
        "6@120 i=-1 q=-1000;6@130 i=-1 q=-1000;11@100 i=0 q=-1000;11@110 i=0 q=-1000;\
         11@120 i=0 q=-1000;11@130 i=0 q=-1000;q=0",
    );
}

#[test]
fn resume_repeats_the_statement_after_the_handler_changes_a_variable() {
    check(
        "Resume",
        "\
Public r As String
Sub Main()
    Dim i As Long, d As Long, total As Long
    On Error GoTo Failed
    For i = 1 To 5
        d = i - 3
        total = total + 60 \\ d
    Next i
    r = r & total
    Exit Sub
Failed:
    r = r & Err.Number & \" i=\" & i & \" d=\" & d & \" t=\" & total & \";\"
    d = 60
    Resume
End Sub
",
        "11 i=3 d=0 t=-90;1",
    );
}

#[test]
fn each_integer_type_overflows_at_its_own_bounds() {
    check(
        "bounds",
        "\
Public r As String
Sub Main()
    Dim i As Long, n As Integer, l As Long, b As Byte, w As LongLong
    On Error Resume Next
    n = 32766: l = -2147483647: b = 253: w = 9223372036854775806^
    For i = 1 To 3
        n = n + 1
        r = r & n & \":\" & Err.Number & \" \": Err.Clear
        l = l - 1
        r = r & l & \":\" & Err.Number & \" \": Err.Clear
        b = b + 1
        r = r & b & \":\" & Err.Number & \" \": Err.Clear
        w = w + 1
        r = r & w & \":\" & Err.Number & \";\": Err.Clear
    Next i
    n = -32768: n = -n: r = r & n & \":\" & Err.Number & \" \": Err.Clear
    b = 0: b = b - 1: r = r & b & \":\" & Err.Number & \" \": Err.Clear
    w = 4611686018427387904^: w = w * 2: r = r & w & \":\" & Err.Number: Err.Clear
End Sub
",
        "32767:0 -2147483648:0 254:0 9223372036854775807:0;\
         32767:6 -2147483648:6 255:0 9223372036854775807:6;\
         32767:6 -2147483648:6 255:6 9223372036854775807:6;\
         -32768:6 0:6 4611686018427387904:6",
    );
}

#[test]
fn a_counter_that_overflows_reaches_the_handler_at_its_last_value() {
    check(
        "For increment",
        "\
Public r As String
Sub Main()
    Dim i As Integer, n As Long
    On Error GoTo Failed
10  For i = 32765 To 32767
20      n = n + i
30  Next i
    r = r & \"not reached\"
    Exit Sub
Failed:
    r = r & Err.Number & \" i=\" & i & \" n=\" & n
End Sub
",
        "6 i=32767 n=98298",
    );
}

#[test]
fn callee_errors_and_byref_writes_are_seen_by_the_loop() {
    check(
        "callee",
        "\
Public r As String
Private calls As Long
Private Function Halve(ByRef v As Long, ByVal d As Long) As Long
    calls = calls + 1
    v = v + 1
    Halve = v \\ d
End Function
Sub Main()
    Dim i As Long, v As Long, h As Long, acc As Long
    On Error GoTo Failed
    For i = 1 To 6
        h = Halve(v, i Mod 3)
        acc = acc + h + v * 10 + calls * 100
    Next i
    r = r & acc & \" v=\" & v & \" h=\" & h & \" calls=\" & calls
    Exit Sub
Failed:
    r = r & Err.Number & \" i=\" & i & \" v=\" & v & \" h=\" & h & \" calls=\" & calls & \";\"
    Resume Next
End Sub
",
        "11 i=3 v=3 h=1 calls=3;11 i=6 v=6 h=2 calls=6;2321 v=6 h=2 calls=6",
    );
}

#[test]
fn unhandled_errors_leave_a_loop_of_calls() {
    check(
        "propagation",
        "\
Public r As String
Private Function Inner(ByVal n As Long) As Long
    Dim i As Long, t As Integer
    For i = 1 To n
        t = t + 10000
    Next i
    Inner = t
End Function
Private Function Outer(ByVal n As Long) As Long
    Dim k As Long
    For k = 1 To n
        Outer = Outer + Inner(k)
    Next k
End Function
Sub Main()
    Dim got As Long
    got = -1
    On Error Resume Next
    got = Outer(3)
    r = got & \" \" & Err.Number
    Err.Clear
    got = Outer(4)
    r = r & \" \" & got & \" \" & Err.Number & \" \" & Err.Description
End Sub
",
        "60000 0 60000 6 Overflow",
    );
    check_unhandled(
        "unhandled",
        "\
Public r As String
Sub Main()
    Dim i As Long, t As Long
10  For i = 10 To 0 Step -1
20      t = t + 100 \\ i
30  Next i
End Sub
",
        11,
    );
}

#[test]
fn jumps_around_a_loop_keep_vm3_values() {
    check(
        "GoTo and GoSub",
        "\
Public r As String
Sub Main()
    Dim i As Long, j As Long, n As Long, up As Boolean
    For i = 1 To 4
        For j = i To 1 Step -1
            If (i + j) Mod 5 = 0 Then GoTo NextI
            GoSub Add
            up = Not up Xor (j And 1) = 1
        Next j
NextI:
        r = r & i & \",\" & j & \",\" & n & \",\" & up & \";\"
    Next i
    Exit Sub
Add:
    n = n + i * j
    Return
End Sub
",
        "1,0,1,False;2,0,7,True;3,2,16,True;4,1,52,True;",
    );
}

#[test]
fn a_loop_entered_by_resume_next_from_its_own_header() {
    // The header fails, so `Resume Next` continues in the body without the loop's limit.
    let source = "\
Public r As String
Sub Main()
    Dim i As Long, k As Long, zero As Long, n As Long
    On Error Resume Next
    For k = 1 To 2
        For i = 1 To 6 \\ zero
            n = n + 1
            If n > 20 Then Exit For
        Next i
        zero = zero + 2
    Next k
    r = n & \" \" & i & \" \" & k & \" \" & Err.Number
End Sub
";
    let vm3 = run(Executor::Vm3, source);
    let jit = run(Executor::Jit, source);
    assert!(vm3.unsupported.is_none() && jit.unsupported.is_none());
    assert_eq!(vm3.result, jit.result);
    assert_eq!(vm3.err, jit.err);
}

#[test]
fn array_faults_in_a_loop() {
    check(
        "subscripts",
        "\
Public r As String
Sub Main()
    Dim a() As Long, b(1 To 3) As Integer, i As Long, t As Long
    On Error GoTo Failed
10  t = a(1)
    ReDim a(2 To 4)
    For i = 1 To 5
20      a(i) = (5 - i) * 20000
30      b(i) = a(i)
40      t = t + b(i)
    Next i
    r = r & \"t=\" & t & \" a4=\" & a(4) & \" b3=\" & b(3)
    Exit Sub
Failed:
    r = r & Err.Number & \"@\" & Erl & \"/\" & i & \";\"
    Resume Next
End Sub
",
        "9@10/0;9@20/1;9@30/1;6@30/2;6@30/3;9@30/4;9@40/4;9@20/5;9@30/5;9@40/5;t=0 a4=20000 b3=0",
    );
}

#[test]
fn a_host_budget_runs_out_after_the_same_number_of_blocks() {
    use calcvba_host::{Backend, Module, ProcedureKind};
    const SOURCE: &str = "\
Private Function Half(ByVal n As Long) As Long
    If n Mod 2 = 1 Then Err.Raise 5
    Half = n \\ 2
End Function
Public Function Work(ByVal n As Long) As Long
    Dim i As Long, v As Variant
    On Error Resume Next
    For i = 1 To n
        Work = Work + Half(i)
        v = i & \"\"
        If i Mod 3 = 0 Then Work = Work \\ (i - 3)
    Next i
End Function
";
    let module = Module::load("Budget", SOURCE).expect("compile");
    let [vm3, jit] = [Backend::Interpreter, Backend::Jit].map(|backend| {
        let session = module.prepare(backend).expect("prepare");
        let work = session
            .bind("Budget", "Work", ProcedureKind::Function)
            .expect("bind");
        let args = [Variant::from_i32(9)];
        let run = |steps| session.call_bound(&work, &args, steps).ok();
        let answer = run(1_000_000).expect("enough budget").as_i32();
        let (mut short, mut enough) = (0, 1_000_000);
        while enough - short > 1 {
            let middle = (short + enough) / 2;
            match run(middle) {
                Some(value) => {
                    assert_eq!(value.as_i32(), answer);
                    enough = middle;
                }
                None => short = middle,
            }
        }
        (answer, enough)
    });
    assert_eq!(vm3, jit);
}

#[test]
fn record_element_faults_leave_the_other_fields_alone() {
    check(
        "UDT array",
        "\
Public r As String
Private Type Item
    Count As Integer
    Total As Long
    Label As String
    Rate As Double
End Type
Sub Main()
    Dim a() As Item, i As Long, v As Variant
    On Error GoTo Failed
    ReDim a(1 To 3)
    For i = 1 To 4
10      a(i).Count = (i Mod 4) * 15000
20      a(i).Total = a(i).Total + a(i).Count
30      a(i).Label = a(i).Label & \"#\" & i
40      v = a(i).Label
50      a(i).Rate = i / 4
    Next i
    For i = 1 To 3
        r = r & a(i).Count & \",\" & a(i).Total & \",\" & a(i).Label & \",\" & a(i).Rate & \"|\"
    Next i
    r = r & v
    Exit Sub
Failed:
    r = r & Err.Number & \"@\" & Erl & \"/\" & i & \";\"
    Resume Next
End Sub
",
        "6@10/3;9@10/4;9@20/4;9@30/4;9@40/4;9@50/4;\
         15000,15000,#1,0.25|30000,30000,#2,0.5|0,0,#3,0.75|#3",
    );
}

#[test]
fn collection_and_variant_faults_in_a_loop() {
    check(
        "Collection",
        "\
Public r As String
Sub Main()
    Dim c As New Collection, i As Long, v As Variant, w As Variant, total As Double
    On Error GoTo Failed
    For i = 1 To 4
10      c.Add i * 10, \"k\" & (i Mod 3)
20      v = c(\"k\" & i)
30      w = IIf(i = 3, \"x\", i)
40      total = total + v * w
50      If w > 3 Then c.Remove 9
    Next i
    r = r & c.Count & \" \" & total
    Exit Sub
Failed:
    r = r & Err.Number & \"@\" & Erl & \"/\" & i & \";\"
    Resume Next
End Sub
",
        "5@20/3;13@40/3;9@50/3;457@10/4;5@20/4;9@50/4;3 130",
    );
}

#[test]
fn an_object_among_the_operands_takes_the_general_path() {
    check(
        "objects and Null",
        "\
Public r As String
Private Function Describe(ByVal v As Variant, ByVal o As Object, ByRef n As Long) As String
    n = n + 1
    Describe = TypeName(v) & \"/\" & TypeName(o)
End Function
Sub Main()
    Dim c As New Collection, i As Long, n As Long, v As Variant, s As String
    On Error Resume Next
    c.Add 5
    For i = 1 To 4
        Select Case i
            Case 1: v = Null
            Case 2: Set v = c
            Case 3: v = \"7\"
            Case 4: v = Array(1, 2)
        End Select
        r = r & Describe(v, c, n) & \" \"
        s = \"\"
        s = v & \"!\"
        r = r & s & Err.Number & \" \": Err.Clear
        s = \"\"
        s = v + 1
        r = r & s & Err.Number & \";\": Err.Clear
    Next i
    r = r & n
End Sub
",
        "Null/Collection !0 94;Collection/Collection 450 450;\
         String/Collection 7!0 80;Variant()/Collection 13 13;4",
    );
}

#[test]
fn numbers_assigned_over_strings_release_them() {
    use calcvba_runtime::HandleBalance;
    let source = "\
Public r As String
Sub Main()
    Dim i As Long, v As Variant, w As Variant, d As Double
    For i = 1 To 50
        v = \"text\" & i
        v = i
        w = \"more\" & i
        w = i / 4
        v = \"again\" & i
        v = i Mod 7
        v = \"last\" & i
        d = i
        v = d * 2
    Next i
    r = v & \" \" & w
End Sub
";
    for engine in [Executor::Vm3, Executor::Jit] {
        let outcome = run(engine, source);
        let values = outcome.result.expect("run");
        assert_eq!(
            values.first(),
            Some(&canon(&Variant::from_string("100 12.5")))
        );
        let balance = outcome.handle_balance;
        assert!(
            balance.is_some_and(HandleBalance::is_zero),
            "{engine:?}: {balance:?}"
        );
    }
}
